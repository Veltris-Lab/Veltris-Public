//! Frozen-header P2P protocol and in-process header-first synchronization
//! (Phase 99c). **Additive and in-process only** — it opens no sockets, uses no
//! async runtime, holds no global state, and touches no legacy p2p, no live node,
//! and no frozen consensus.
//!
//! # What this is
//!
//! A network-agnostic, deterministic protocol for synchronizing
//! [`crate::frozen_chain::FrozenChain`] instances by exchanging **canonical
//! 92-byte headers**. It defines an explicit binary wire format, a peer-identity
//! negotiation that separates networks and genesis anchors, and a header-first
//! sync state machine. It synchronizes **headers only** — there is no block-body
//! or transaction protocol yet (a later rung).
//!
//! # Validation boundary (important)
//!
//! This module never re-implements consensus. Every received header is accepted
//! **only** through [`FrozenChain::append_at`], so PoW, ASERT difficulty, MTP,
//! ancestry, and chain work are decided by the frozen §17 pipeline. A remote's
//! claimed height or tip is treated as an untrusted hint; **locally recomputed
//! chain work is authoritative**.
//!
//! # Fork limitation
//!
//! [`FrozenChain`] is append-only and tracks one accepted chain. This phase
//! synchronizes only when the remote extends a locally-known header. A remote
//! chain that builds on a known ancestor other than the local tip is **classified
//! as a competing fork** ([`SyncOutcome::ForkDeferred`]) — it is never adopted on
//! the basis of remote height or claimed work. Reorg handling is deliberately
//! deferred to a later phase.
//!
//! # Not wired to sockets or the live node
//!
//! P99c is in-process simulation only. It is not connected to public sockets, the
//! legacy p2p layer, or the running node.

use std::collections::HashMap;

use crate::frozen_chain::{AppendError, FrozenChain};
use crate::header::{CanonicalHeader, HEADER_LEN, HeaderError};

// ---------------------------------------------------------------------------
// Protocol constants and bounds
// ---------------------------------------------------------------------------

/// Frozen-header protocol version. Bumped on any wire-incompatible change.
pub const FROZEN_PROTOCOL_VERSION: u32 = 1;
/// Frozen-header protocol/consensus identifier. A peer presenting any other id is
/// speaking a different protocol (e.g. the legacy p2p) and is incompatible.
pub const FROZEN_PROTOCOL_ID: &[u8] = b"veltris-frozen-headers/1";

/// Frame magic prefixed to every message.
const FRAME_MAGIC: [u8; 4] = *b"VFP1"; // Veltris Frozen P2p v1

/// Hard cap on a single encoded message (frame) in bytes.
pub const MAX_MESSAGE_SIZE: usize = 4 * 1024 * 1024;
/// Hard cap on headers carried in one `Headers` message.
pub const MAX_HEADERS_PER_MSG: usize = 2000;
/// Hard cap on locator hashes in one `GetHeaders` message.
pub const MAX_LOCATOR_ENTRIES: usize = 64;
/// Hard cap on a `Reject` reason string, in bytes.
pub const MAX_REJECT_REASON_LEN: usize = 256;
/// Hard cap on the protocol-id byte string.
pub const MAX_PROTOCOL_ID_LEN: usize = 64;

// Message type tags (wire).
const MSG_HELLO: u8 = 1;
const MSG_TIP: u8 = 2;
const MSG_GET_HEADERS: u8 = 3;
const MSG_HEADERS: u8 = 4;
const MSG_REJECT: u8 = 5;

// ---------------------------------------------------------------------------
// Peer identity
// ---------------------------------------------------------------------------

/// The immutable identity two frozen-header peers must agree on before syncing.
/// Compatibility requires **every** field to match — network magic alone is not
/// sufficient (a matching magic with a different genesis, or a legacy peer with a
/// different protocol id, is rejected).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FrozenIdentity {
    /// Protocol version ([`FROZEN_PROTOCOL_VERSION`]).
    pub protocol_version: u32,
    /// Protocol/consensus identifier ([`FROZEN_PROTOCOL_ID`]).
    pub protocol_id: Vec<u8>,
    /// Network magic (VLTT for the frozen testnet).
    pub network_magic: u32,
    /// Canonical genesis identity — separates chains that share a magic.
    pub genesis_hash: [u8; 32],
    /// Canonical header length in bytes (always [`HEADER_LEN`] = 92).
    pub header_len: u32,
}

/// The specific identity field that made two peers incompatible.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum IdentityMismatch {
    /// Different protocol version.
    ProtocolVersion { local: u32, remote: u32 },
    /// Different protocol/consensus identifier (e.g. a legacy peer).
    ProtocolId,
    /// Different network magic (e.g. testnet vs mainnet).
    NetworkMagic { local: u32, remote: u32 },
    /// Same magic but a different genesis (a different chain).
    GenesisHash,
    /// Different header encoding length.
    HeaderLen { local: u32, remote: u32 },
}

impl FrozenIdentity {
    /// The identity a node advertises for `chain`.
    pub fn for_chain(chain: &FrozenChain) -> FrozenIdentity {
        FrozenIdentity {
            protocol_version: FROZEN_PROTOCOL_VERSION,
            protocol_id: FROZEN_PROTOCOL_ID.to_vec(),
            network_magic: chain.params().network_magic(),
            genesis_hash: chain.genesis_hash(),
            header_len: HEADER_LEN as u32,
        }
    }

    /// `Ok(())` iff `self` and `other` are compatible; otherwise the first
    /// mismatching field. All required fields are checked; magic alone never
    /// admits a peer.
    pub fn compatible_with(&self, other: &FrozenIdentity) -> Result<(), IdentityMismatch> {
        if self.protocol_version != other.protocol_version {
            return Err(IdentityMismatch::ProtocolVersion {
                local: self.protocol_version,
                remote: other.protocol_version,
            });
        }
        if self.protocol_id != other.protocol_id {
            return Err(IdentityMismatch::ProtocolId);
        }
        if self.network_magic != other.network_magic {
            return Err(IdentityMismatch::NetworkMagic {
                local: self.network_magic,
                remote: other.network_magic,
            });
        }
        if self.genesis_hash != other.genesis_hash {
            return Err(IdentityMismatch::GenesisHash);
        }
        if self.header_len != other.header_len {
            return Err(IdentityMismatch::HeaderLen {
                local: self.header_len,
                remote: other.header_len,
            });
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// A reason a peer rejected a request or a frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RejectCode {
    /// The frame could not be decoded.
    Malformed,
    /// The peer's identity was incompatible.
    Incompatible,
    /// A message arrived out of the expected order.
    Unexpected,
    /// A `GetHeaders` locator shared no ancestor with this chain.
    UnknownChain,
}

impl RejectCode {
    fn tag(self) -> u8 {
        match self {
            RejectCode::Malformed => 1,
            RejectCode::Incompatible => 2,
            RejectCode::Unexpected => 3,
            RejectCode::UnknownChain => 4,
        }
    }
    fn from_tag(t: u8) -> Option<RejectCode> {
        match t {
            1 => Some(RejectCode::Malformed),
            2 => Some(RejectCode::Incompatible),
            3 => Some(RejectCode::Unexpected),
            4 => Some(RejectCode::UnknownChain),
            _ => None,
        }
    }
}

/// A protocol message. Encoded with [`encode_message`]; decoded with
/// [`decode_message`]. The wire contract is the explicit byte layout below, never
/// a Rust/`bincode` struct layout.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// Identity announcement / handshake.
    Hello(FrozenIdentity),
    /// A tip announcement: height and identity. Untrusted — a hint only.
    Tip { height: u64, hash: [u8; 32] },
    /// A request for headers after the highest locator hash the responder knows,
    /// up to `max` (bounded by [`MAX_HEADERS_PER_MSG`]).
    GetHeaders { max: u32, locator: Vec<[u8; 32]> },
    /// An ordered, internally-contiguous batch of canonical 92-byte headers.
    Headers(Vec<[u8; HEADER_LEN]>),
    /// A rejection with a bounded reason.
    Reject { code: RejectCode, reason: String },
}

/// Why a frame or message could not be decoded (structural errors only; consensus
/// is decided later by [`FrozenChain`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum WireError {
    /// The buffer ended before a field could be read.
    Truncated,
    /// Extra bytes remained after the message.
    TrailingBytes,
    /// The frame did not start with the protocol magic.
    BadFrameMagic,
    /// The frame CRC did not match.
    BadCrc,
    /// The frame exceeded [`MAX_MESSAGE_SIZE`].
    Oversized,
    /// The message type tag is unknown.
    UnknownMessageType(u8),
    /// More headers than [`MAX_HEADERS_PER_MSG`].
    TooManyHeaders,
    /// More locator entries than [`MAX_LOCATOR_ENTRIES`].
    TooManyLocators,
    /// A protocol id longer than [`MAX_PROTOCOL_ID_LEN`].
    ProtocolIdTooLong,
    /// A reject reason longer than [`MAX_REJECT_REASON_LEN`], or invalid UTF-8.
    BadReason,
    /// A reject code tag was not recognized.
    BadRejectCode(u8),
    /// Two headers in one `Headers` message were byte-identical.
    DuplicateHeaders,
    /// Headers in one message were not strictly ascending by height.
    NonContiguousHeaders,
    /// A stored/received header was not a canonical 92-byte header.
    BadHeader(HeaderError),
}

// ---------------------------------------------------------------------------
// CRC-32C (Castagnoli) — matches the repo storage/framing convention
// ---------------------------------------------------------------------------

fn crc32c(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        let mut i = 0usize;
        while i < 256 {
            let mut crc = i as u32;
            let mut j = 0;
            while j < 8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0x82F6_3B78
                } else {
                    crc >> 1
                };
                j += 1;
            }
            t[i] = crc;
            i += 1;
        }
        t
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = (crc >> 8) ^ table[((crc ^ b as u32) & 0xFF) as usize];
    }
    crc ^ 0xFFFF_FFFF
}

// ---------------------------------------------------------------------------
// Wire encode / decode
// ---------------------------------------------------------------------------

fn put_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_le_bytes());
}

/// Encode a message as a framed, CRC-protected byte string.
pub fn encode_message(msg: &Message) -> Vec<u8> {
    let (tag, payload) = match msg {
        Message::Hello(id) => {
            let mut p = Vec::new();
            put_u32(&mut p, id.protocol_version);
            put_u16(&mut p, id.protocol_id.len() as u16);
            p.extend_from_slice(&id.protocol_id);
            put_u32(&mut p, id.network_magic);
            p.extend_from_slice(&id.genesis_hash);
            put_u32(&mut p, id.header_len);
            (MSG_HELLO, p)
        }
        Message::Tip { height, hash } => {
            let mut p = Vec::new();
            put_u64(&mut p, *height);
            p.extend_from_slice(hash);
            (MSG_TIP, p)
        }
        Message::GetHeaders { max, locator } => {
            let mut p = Vec::new();
            put_u32(&mut p, *max);
            put_u32(&mut p, locator.len() as u32);
            for h in locator {
                p.extend_from_slice(h);
            }
            (MSG_GET_HEADERS, p)
        }
        Message::Headers(headers) => {
            let mut p = Vec::new();
            put_u32(&mut p, headers.len() as u32);
            for h in headers {
                p.extend_from_slice(h);
            }
            (MSG_HEADERS, p)
        }
        Message::Reject { code, reason } => {
            let mut p = Vec::new();
            p.push(code.tag());
            let bytes = reason.as_bytes();
            put_u16(&mut p, bytes.len() as u16);
            p.extend_from_slice(bytes);
            (MSG_REJECT, p)
        }
    };

    let mut frame = Vec::with_capacity(4 + 1 + 4 + payload.len() + 4);
    frame.extend_from_slice(&FRAME_MAGIC);
    frame.push(tag);
    put_u32(&mut frame, payload.len() as u32);
    frame.extend_from_slice(&payload);
    let crc = crc32c(&frame[4..]); // over tag + len + payload
    put_u32(&mut frame, crc);
    frame
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let end = self.pos.checked_add(n).ok_or(WireError::Truncated)?;
        if end > self.buf.len() {
            return Err(WireError::Truncated);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u16(&mut self) -> Result<u16, WireError> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, WireError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, WireError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn hash(&mut self) -> Result<[u8; 32], WireError> {
        let s = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn done(&self) -> bool {
        self.pos == self.buf.len()
    }
}

/// Bytes in a frame prefix: frame magic (4) + type tag (1) + payload length (4).
/// A streaming transport reads this many bytes first to learn the frame length.
pub const FRAME_PREFIX_LEN: usize = 9;

/// Given at least the first [`FRAME_PREFIX_LEN`] bytes of a frame, return the
/// total on-wire length of that frame (prefix + payload + 4-byte CRC).
///
/// This lets a streaming transport (Phase 99d2 sockets) read exactly one frame
/// using the frame's **own** explicit length field — without duplicating the
/// layout, the magic, or the size bound. It does not change the wire format and
/// does not decode the message; [`decode_message`] still performs full
/// structural validation on the assembled frame.
///
/// Returns [`WireError::Truncated`] if fewer than [`FRAME_PREFIX_LEN`] bytes are
/// supplied, [`WireError::BadFrameMagic`] on a bad prefix, and
/// [`WireError::Oversized`] if the declared frame would exceed
/// [`MAX_MESSAGE_SIZE`].
pub fn frame_total_len(prefix: &[u8]) -> Result<usize, WireError> {
    if prefix.len() < FRAME_PREFIX_LEN {
        return Err(WireError::Truncated);
    }
    if prefix[0..4] != FRAME_MAGIC {
        return Err(WireError::BadFrameMagic);
    }
    let payload_len = u32::from_le_bytes([prefix[5], prefix[6], prefix[7], prefix[8]]) as usize;
    let total = FRAME_PREFIX_LEN
        .checked_add(payload_len)
        .and_then(|v| v.checked_add(4))
        .ok_or(WireError::Oversized)?;
    if total > MAX_MESSAGE_SIZE {
        return Err(WireError::Oversized);
    }
    Ok(total)
}

/// Decode a framed message, enforcing every structural bound. Never trusts
/// lengths blindly and never panics.
pub fn decode_message(frame: &[u8]) -> Result<Message, WireError> {
    if frame.len() > MAX_MESSAGE_SIZE {
        return Err(WireError::Oversized);
    }
    if frame.len() < 4 + 1 + 4 + 4 {
        return Err(WireError::Truncated);
    }
    if frame[0..4] != FRAME_MAGIC {
        return Err(WireError::BadFrameMagic);
    }
    let tag = frame[4];
    let payload_len = u32::from_le_bytes([frame[5], frame[6], frame[7], frame[8]]) as usize;
    let payload_start = 9usize;
    let payload_end = payload_start
        .checked_add(payload_len)
        .ok_or(WireError::Truncated)?;
    let crc_end = payload_end.checked_add(4).ok_or(WireError::Truncated)?;
    if crc_end != frame.len() {
        // Any trailing bytes or a short frame is rejected.
        if crc_end < frame.len() {
            return Err(WireError::TrailingBytes);
        }
        return Err(WireError::Truncated);
    }
    let stored_crc = u32::from_le_bytes([
        frame[payload_end],
        frame[payload_end + 1],
        frame[payload_end + 2],
        frame[payload_end + 3],
    ]);
    if crc32c(&frame[4..payload_end]) != stored_crc {
        return Err(WireError::BadCrc);
    }
    let payload = &frame[payload_start..payload_end];
    let mut r = Reader::new(payload);

    let msg = match tag {
        MSG_HELLO => {
            let protocol_version = r.u32()?;
            let id_len = r.u16()? as usize;
            if id_len > MAX_PROTOCOL_ID_LEN {
                return Err(WireError::ProtocolIdTooLong);
            }
            let protocol_id = r.take(id_len)?.to_vec();
            let network_magic = r.u32()?;
            let genesis_hash = r.hash()?;
            let header_len = r.u32()?;
            Message::Hello(FrozenIdentity {
                protocol_version,
                protocol_id,
                network_magic,
                genesis_hash,
                header_len,
            })
        }
        MSG_TIP => {
            let height = r.u64()?;
            let hash = r.hash()?;
            Message::Tip { height, hash }
        }
        MSG_GET_HEADERS => {
            let max = r.u32()?;
            let count = r.u32()? as usize;
            if count > MAX_LOCATOR_ENTRIES {
                return Err(WireError::TooManyLocators);
            }
            let mut locator = Vec::with_capacity(count);
            for _ in 0..count {
                locator.push(r.hash()?);
            }
            Message::GetHeaders { max, locator }
        }
        MSG_HEADERS => {
            let count = r.u32()? as usize;
            if count > MAX_HEADERS_PER_MSG {
                return Err(WireError::TooManyHeaders);
            }
            let mut headers: Vec<[u8; HEADER_LEN]> = Vec::with_capacity(count);
            let mut last_height: Option<u64> = None;
            for _ in 0..count {
                let s = r.take(HEADER_LEN)?;
                // Must be a canonical header.
                let parsed = CanonicalHeader::deserialize(s).map_err(WireError::BadHeader)?;
                let mut arr = [0u8; HEADER_LEN];
                arr.copy_from_slice(s);
                // Reject byte-identical duplicates first (a repeat also shares a
                // height, so this must precede the ascending-height check to be
                // classified as a duplicate rather than a gap).
                if headers.iter().any(|h| h == &arr) {
                    return Err(WireError::DuplicateHeaders);
                }
                // Strictly ascending heights (cheap non-contiguity guard; the
                // cryptographic prev-linkage is enforced later by FrozenChain).
                if let Some(prev) = last_height {
                    if parsed.height != prev.saturating_add(1) {
                        return Err(WireError::NonContiguousHeaders);
                    }
                }
                last_height = Some(parsed.height);
                headers.push(arr);
            }
            Message::Headers(headers)
        }
        MSG_REJECT => {
            let code_tag = r.take(1)?[0];
            let code = RejectCode::from_tag(code_tag).ok_or(WireError::BadRejectCode(code_tag))?;
            let rlen = r.u16()? as usize;
            if rlen > MAX_REJECT_REASON_LEN {
                return Err(WireError::BadReason);
            }
            let bytes = r.take(rlen)?;
            let reason = String::from_utf8(bytes.to_vec()).map_err(|_| WireError::BadReason)?;
            Message::Reject { code, reason }
        }
        other => return Err(WireError::UnknownMessageType(other)),
    };
    if !r.done() {
        return Err(WireError::TrailingBytes);
    }
    Ok(msg)
}

// ---------------------------------------------------------------------------
// Per-peer limits and misbehaviour
// ---------------------------------------------------------------------------

/// Deterministic per-peer resource limits for a sync session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    /// Headers requested (and accepted) per batch. Bounded by [`MAX_HEADERS_PER_MSG`].
    pub batch: u32,
    /// Locator entries a requester includes. Bounded by [`MAX_LOCATOR_ENTRIES`].
    pub max_locator: usize,
    /// Maximum requests in one sync session (a logical epoch) before giving up.
    pub max_requests: u32,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            batch: 512,
            max_locator: 32,
            max_requests: 10_000,
        }
    }
}

impl Limits {
    /// Small batch to exercise multi-batch sync in tests.
    pub fn testing() -> Limits {
        Limits {
            batch: 4,
            max_locator: 32,
            max_requests: 10_000,
        }
    }
}

/// A classified peer/protocol fault. Every fault is typed; none is silent.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Rejection {
    /// The peer's identity was incompatible.
    IncompatibleIdentity(IdentityMismatch),
    /// A frame failed to decode.
    MalformedFrame(WireError),
    /// A message arrived where a different one was expected.
    UnexpectedMessage,
    /// A returned header failed consensus (bad PoW/difficulty/timestamp/shape).
    InvalidHeader,
    /// Proof of work was insufficient.
    InvalidPow,
    /// Difficulty (ASERT-required nBits) was wrong.
    InvalidDifficulty,
    /// Timestamp violated the median-time rule.
    InvalidTimestamp,
    /// The batch did not anchor to (or extend) the local chain.
    NonContiguousResponse,
    /// A response was not solicited by the current request.
    UnsolicitedResponse,
    /// The responder shared no known ancestor with the locator.
    RequestOutsideKnownChain,
    /// The requester exceeded its request budget.
    ExcessiveRequests,
    /// The remote returned an explicit reject.
    RemoteReject(RejectCode),
}

/// The result of a sync session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SyncOutcome {
    /// Local and remote tips agree; every synced header passed frozen validation.
    Synced,
    /// The remote chain is a competing fork (builds on a known ancestor other than
    /// the local tip). Not adopted — reorg handling is deferred to a later phase.
    ForkDeferred,
    /// The peer or protocol misbehaved; classified reason attached.
    Rejected(Rejection),
}

// ---------------------------------------------------------------------------
// Responder (server side)
// ---------------------------------------------------------------------------

/// Answer one decoded request against `server` (a serving node's chain and
/// identity). Pure: no I/O, no mutation. Returns the response message.
pub fn respond(
    server: &FrozenChain,
    server_identity: &FrozenIdentity,
    request: &Message,
) -> Message {
    match request {
        Message::Hello(_) => Message::Hello(server_identity.clone()),
        Message::Tip { .. } => Message::Tip {
            height: server.tip().height,
            hash: server.tip().hash,
        },
        Message::GetHeaders { max, locator } => {
            let hashes = server.block_hashes();
            let mut index: HashMap<[u8; 32], u64> = HashMap::with_capacity(hashes.len());
            for (i, h) in hashes.iter().enumerate() {
                index.insert(*h, i as u64);
            }
            // Highest common ancestor: the first locator hash the server knows.
            let start = locator.iter().find_map(|h| index.get(h).copied());
            match start {
                None => Message::Reject {
                    code: RejectCode::UnknownChain,
                    reason: "no common ancestor in locator".to_string(),
                },
                Some(h) => {
                    let all = server.headers();
                    let cap = (*max as usize).min(MAX_HEADERS_PER_MSG);
                    let mut out = Vec::new();
                    let first = (h as usize).saturating_add(1);
                    for header in all.iter().skip(first).take(cap) {
                        out.push(header.serialize());
                    }
                    Message::Headers(out)
                }
            }
        }
        // A well-behaved client never sends Headers/Reject as a request.
        _ => Message::Reject {
            code: RejectCode::Unexpected,
            reason: "unexpected request".to_string(),
        },
    }
}

/// Encode-decode wrapper: decode `request_bytes`, [`respond`], re-encode. This is
/// the byte-level server used by the in-process transport, so the wire format is
/// exercised on every exchange.
pub fn respond_bytes(
    server: &FrozenChain,
    server_identity: &FrozenIdentity,
    request_bytes: &[u8],
) -> Vec<u8> {
    match decode_message(request_bytes) {
        Ok(req) => encode_message(&respond(server, server_identity, &req)),
        Err(_) => encode_message(&Message::Reject {
            code: RejectCode::Malformed,
            reason: "undecodable request".to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Requester (client side) — header-first sync state machine
// ---------------------------------------------------------------------------

/// Build a block locator for `chain`: recent hashes densely, then exponentially
/// spaced back to (and including) the genesis. Bounded by `max`.
fn build_locator(chain: &FrozenChain, max: usize) -> Vec<[u8; 32]> {
    let hashes = chain.block_hashes(); // index == height
    let mut loc = Vec::new();
    if hashes.is_empty() || max == 0 {
        return loc;
    }
    let mut i = hashes.len() - 1; // tip
    let mut step = 1usize;
    let mut dense = 0;
    loop {
        loc.push(hashes[i]);
        if loc.len() >= max || i == 0 {
            break;
        }
        dense += 1;
        if dense > 10 {
            step = step.saturating_mul(2);
        }
        i = i.saturating_sub(step);
    }
    // Always include genesis if there is room and it isn't already last.
    if hashes[0] != *loc.last().unwrap_or(&hashes[0]) && loc.len() < max {
        loc.push(hashes[0]);
    }
    loc
}

fn map_append_error(e: AppendError) -> Rejection {
    use crate::block_validation::ConsensusError as C;
    match e {
        AppendError::Rejected(C::InsufficientPow) => Rejection::InvalidPow,
        AppendError::Rejected(C::WrongDifficulty { .. }) => Rejection::InvalidDifficulty,
        AppendError::Rejected(C::TimestampTooOld { .. }) => Rejection::InvalidTimestamp,
        AppendError::Rejected(C::WrongPrevHash) | AppendError::Rejected(C::WrongHeight { .. }) => {
            Rejection::NonContiguousResponse
        }
        AppendError::Rejected(_) => Rejection::InvalidHeader,
        // now = None never defers.
        AppendError::Deferred(_) => Rejection::InvalidHeader,
    }
}

/// Run a deterministic header-first sync of `local` against a remote reached
/// through `transport` (which sends an encoded request and returns the encoded
/// response). The transport is the only coupling to a "network"; in-process it
/// wraps [`respond_bytes`]. Local validation via [`FrozenChain::append_at`] is
/// authoritative; the remote's claimed tip/height is only a hint.
pub fn sync<T: FnMut(&[u8]) -> Vec<u8>>(
    local: &mut FrozenChain,
    limits: &Limits,
    transport: &mut T,
) -> SyncOutcome {
    // A node advertises the identity of its own chain.
    let local_identity = FrozenIdentity::for_chain(local);

    // 1. Handshake.
    let hello = transport(&encode_message(&Message::Hello(local_identity.clone())));
    let remote_id = match decode_message(&hello) {
        Ok(Message::Hello(id)) => id,
        Ok(_) => return SyncOutcome::Rejected(Rejection::UnexpectedMessage),
        Err(e) => return SyncOutcome::Rejected(Rejection::MalformedFrame(e)),
    };
    if let Err(m) = local_identity.compatible_with(&remote_id) {
        return SyncOutcome::Rejected(Rejection::IncompatibleIdentity(m));
    }

    // 2. Tip comparison (untrusted hint).
    let tip_resp = transport(&encode_message(&Message::Tip {
        height: local.tip().height,
        hash: local.tip().hash,
    }));
    let remote_tip_hash = match decode_message(&tip_resp) {
        Ok(Message::Tip { hash, .. }) => hash,
        Ok(Message::Reject { code, .. }) => {
            return SyncOutcome::Rejected(Rejection::RemoteReject(code));
        }
        Ok(_) => return SyncOutcome::Rejected(Rejection::UnexpectedMessage),
        Err(e) => return SyncOutcome::Rejected(Rejection::MalformedFrame(e)),
    };
    if remote_tip_hash == local.tip().hash {
        return SyncOutcome::Synced;
    }

    // 3. Header-first sync loop.
    let batch = (limits.batch as usize).min(MAX_HEADERS_PER_MSG).max(1);
    let mut requests = 0u32;
    loop {
        requests += 1;
        if requests > limits.max_requests {
            return SyncOutcome::Rejected(Rejection::ExcessiveRequests);
        }
        let locator = build_locator(local, limits.max_locator.min(MAX_LOCATOR_ENTRIES));
        let req = Message::GetHeaders {
            max: batch as u32,
            locator,
        };
        let resp = transport(&encode_message(&req));
        let headers = match decode_message(&resp) {
            Ok(Message::Headers(h)) => h,
            Ok(Message::Reject { code, .. }) => {
                return SyncOutcome::Rejected(match code {
                    RejectCode::UnknownChain => Rejection::RequestOutsideKnownChain,
                    other => Rejection::RemoteReject(other),
                });
            }
            Ok(_) => return SyncOutcome::Rejected(Rejection::UnsolicitedResponse),
            Err(e) => return SyncOutcome::Rejected(Rejection::MalformedFrame(e)),
        };

        if headers.is_empty() {
            // Nothing after the common ancestor: we are at or ahead of the remote.
            return SyncOutcome::Synced;
        }
        if headers.len() > batch {
            // The responder ignored our bound.
            return SyncOutcome::Rejected(Rejection::NonContiguousResponse);
        }

        // Anchor check: the batch must extend our tip, else classify.
        let first = match CanonicalHeader::deserialize(&headers[0]) {
            Ok(h) => h,
            Err(_) => return SyncOutcome::Rejected(Rejection::InvalidHeader),
        };
        if first.prev_hash != local.tip().hash {
            // Does it build on a block we know (a fork) or on nothing we know?
            let known: std::collections::HashSet<[u8; 32]> =
                local.block_hashes().into_iter().collect();
            if known.contains(&first.prev_hash) {
                return SyncOutcome::ForkDeferred;
            }
            return SyncOutcome::Rejected(Rejection::NonContiguousResponse);
        }

        // Append each header through the frozen pipeline (authoritative).
        for h in &headers {
            if let Err(e) = local.append_at(h, None) {
                return SyncOutcome::Rejected(map_append_error(e));
            }
        }

        // A short batch means the remote had nothing more.
        if headers.len() < batch {
            return SyncOutcome::Synced;
        }
    }
}

/// Convenience in-process transport: sync `local` directly against `server`
/// (both a chain and its advertised identity), routing every exchange through the
/// wire codec. Returns the outcome; `local` is advanced in place.
pub fn sync_in_process(
    local: &mut FrozenChain,
    server: &FrozenChain,
    server_identity: &FrozenIdentity,
    limits: &Limits,
) -> SyncOutcome {
    let mut transport = |req: &[u8]| respond_bytes(server, server_identity, req);
    sync(local, limits, &mut transport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asert::asert_next_target;
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::frozen_chain::{FrozenChain, GenesisSpec};
    use crate::pow_compare::hash_meets_target;
    use crate::types::median_time_past;
    use crate::u256::U256;
    use crate::veltrishash::VeltrisHashParams;

    fn cheap() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }
    const SYN_MAGIC: u32 = 0x5445_5354;
    const SYN_POW_LIMIT: U256 = U256::pow2(255);
    const T0: u64 = 1_700_000_000;

    fn syn_nbits() -> u32 {
        encode_compact_target(U256::pow2(254)).unwrap()
    }
    fn grind_genesis(magic: u32, params: &VeltrisHashParams) -> CanonicalHeader {
        let nbits = syn_nbits();
        let target = decode_compact_target(nbits, SYN_POW_LIMIT).unwrap();
        let mut nonce = 0u64;
        loop {
            let h = CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp: T0,
                nbits,
                nonce,
            };
            if hash_meets_target(&header_pow_hash(magic, &h.serialize(), params), target) {
                return h;
            }
            nonce += 1;
        }
    }
    fn mine_child(chain: &FrozenChain, timestamp: u64) -> [u8; HEADER_LEN] {
        let params = chain.params();
        let anchor = params.anchor();
        let tip = chain.tip();
        let mtp = median_time_past(&chain.ancestor_timestamps());
        let expected = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            tip.height,
            mtp as i64,
            params.pow_limit(),
        );
        let nbits = encode_compact_target(expected).unwrap();
        let target = decode_compact_target(nbits, params.pow_limit()).unwrap();
        let mut nonce = 0u64;
        loop {
            let h = CanonicalHeader {
                height: tip.height + 1,
                prev_hash: tip.hash,
                merkle_root: [0u8; 32],
                timestamp,
                nbits,
                nonce,
            };
            let s = h.serialize();
            if hash_meets_target(
                &header_pow_hash(params.network_magic(), &s, chain.pow_params()),
                target,
            ) {
                return s;
            }
            nonce += 1;
        }
    }
    fn syn_chain(magic: u32, children: usize) -> FrozenChain {
        let params = cheap();
        let g = grind_genesis(magic, &params);
        let spec = GenesisSpec::from_header(g, magic, SYN_POW_LIMIT, params).unwrap();
        let mut c = FrozenChain::new(spec).unwrap();
        let mut t = T0 + 600;
        for _ in 0..children {
            let child = mine_child(&c, t);
            c.append(&child).unwrap();
            t += 600;
        }
        c
    }
    fn id_of(chain: &FrozenChain) -> FrozenIdentity {
        FrozenIdentity::for_chain(chain)
    }

    // ---- identity ----

    #[test]
    fn identity_encode_round_trip() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let id = id_of(&chain);
        let msg = Message::Hello(id.clone());
        let back = decode_message(&encode_message(&msg)).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn identity_mismatch_matrix() {
        let base = id_of(&syn_chain(SYN_MAGIC, 1));
        // version
        let mut v = base.clone();
        v.protocol_version += 1;
        assert!(matches!(
            base.compatible_with(&v),
            Err(IdentityMismatch::ProtocolVersion { .. })
        ));
        // protocol id (legacy peer)
        let mut pid = base.clone();
        pid.protocol_id = b"legacy-p2p/1".to_vec();
        assert_eq!(
            base.compatible_with(&pid),
            Err(IdentityMismatch::ProtocolId)
        );
        // magic (testnet vs mainnet)
        let mut mg = base.clone();
        mg.network_magic = 0x564C_544D; // mainnet
        assert!(matches!(
            base.compatible_with(&mg),
            Err(IdentityMismatch::NetworkMagic { .. })
        ));
        // genesis (same magic, different chain)
        let mut gh = base.clone();
        gh.genesis_hash[0] ^= 0xFF;
        assert_eq!(
            base.compatible_with(&gh),
            Err(IdentityMismatch::GenesisHash)
        );
        // header len (incompatible encoding)
        let mut hl = base.clone();
        hl.header_len = 80;
        assert!(matches!(
            base.compatible_with(&hl),
            Err(IdentityMismatch::HeaderLen { .. })
        ));
        // all-equal is compatible
        assert_eq!(base.compatible_with(&base.clone()), Ok(()));
    }

    #[test]
    fn published_testnet_identity_is_encoded_and_compared() {
        let chain = crate::frozen_chain::testnet().expect("published genesis valid");
        let id = id_of(&chain);
        assert_eq!(id.network_magic, 0x564C_5454); // VLTT
        assert_eq!(id.header_len, 92);
        assert_eq!(id.protocol_id, FROZEN_PROTOCOL_ID);
        let hex: String = id.genesis_hash.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, crate::frozen_chain::TESTNET_GENESIS_HASH_HEX);
        // Round-trips on the wire.
        assert_eq!(
            decode_message(&encode_message(&Message::Hello(id.clone()))).unwrap(),
            Message::Hello(id)
        );
    }

    // ---- wire format ----

    #[test]
    fn deterministic_message_serialization() {
        let chain = syn_chain(SYN_MAGIC, 3);
        let headers: Vec<[u8; HEADER_LEN]> =
            chain.headers().iter().map(|h| h.serialize()).collect();
        let msg = Message::Headers(headers);
        assert_eq!(encode_message(&msg), encode_message(&msg));
        assert_eq!(decode_message(&encode_message(&msg)).unwrap(), msg);
    }

    #[test]
    fn canonical_header_transport_is_92_bytes() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let hs: Vec<[u8; HEADER_LEN]> = chain.headers().iter().map(|h| h.serialize()).collect();
        for h in &hs {
            assert_eq!(h.len(), 92);
        }
        let round = decode_message(&encode_message(&Message::Headers(hs.clone()))).unwrap();
        assert_eq!(round, Message::Headers(hs));
    }

    #[test]
    fn malformed_frames_are_rejected() {
        let good = encode_message(&Message::Tip {
            height: 1,
            hash: [7u8; 32],
        });
        // bad magic
        let mut m = good.clone();
        m[0] = b'X';
        assert_eq!(decode_message(&m), Err(WireError::BadFrameMagic));
        // truncated
        assert_eq!(
            decode_message(&good[..good.len() - 1]),
            Err(WireError::Truncated)
        );
        // trailing bytes
        let mut t = good.clone();
        t.push(0);
        assert_eq!(decode_message(&t), Err(WireError::TrailingBytes));
        // bad crc
        let mut c = good.clone();
        let n = c.len();
        c[n - 1] ^= 0xFF;
        assert_eq!(decode_message(&c), Err(WireError::BadCrc));
    }

    #[test]
    fn oversized_frame_is_rejected() {
        let huge = vec![0u8; MAX_MESSAGE_SIZE + 1];
        assert_eq!(decode_message(&huge), Err(WireError::Oversized));
    }

    #[test]
    fn unknown_message_type_is_rejected() {
        // Craft a frame with type tag 99 and empty payload.
        let mut frame = Vec::new();
        frame.extend_from_slice(&FRAME_MAGIC);
        frame.push(99);
        frame.extend_from_slice(&0u32.to_le_bytes());
        let crc = crc32c(&frame[4..]);
        frame.extend_from_slice(&crc.to_le_bytes());
        assert_eq!(
            decode_message(&frame),
            Err(WireError::UnknownMessageType(99))
        );
    }

    #[test]
    fn duplicate_and_noncontiguous_headers_are_rejected() {
        let chain = syn_chain(SYN_MAGIC, 3);
        let hs: Vec<[u8; HEADER_LEN]> = chain.headers().iter().map(|h| h.serialize()).collect();
        // duplicate: repeat header[1]
        let dup = vec![hs[1], hs[1]];
        assert_eq!(
            decode_message(&encode_message(&Message::Headers(dup))),
            Err(WireError::DuplicateHeaders)
        );
        // non-contiguous by height: header[1] (h1) then header[3] (h3)
        let gap = vec![hs[1], hs[3]];
        assert_eq!(
            decode_message(&encode_message(&Message::Headers(gap))),
            Err(WireError::NonContiguousHeaders)
        );
    }

    #[test]
    fn oversized_counts_are_rejected() {
        // Too many locators.
        let loc = vec![[0u8; 32]; MAX_LOCATOR_ENTRIES + 1];
        let m = Message::GetHeaders {
            max: 1,
            locator: loc,
        };
        assert_eq!(
            decode_message(&encode_message(&m)),
            Err(WireError::TooManyLocators)
        );
    }

    // ---- handshake ----

    #[test]
    fn handshake_success_and_rejection() {
        let a = syn_chain(SYN_MAGIC, 3);
        let mut b = syn_chain(SYN_MAGIC, 0);
        // Compatible: sync succeeds (also exercises handshake).
        let out = sync_in_process(&mut b, &a, &id_of(&a), &Limits::testing());
        assert_eq!(out, SyncOutcome::Synced);
        // Incompatible identity: a mainnet-magic server.
        let mut b2 = syn_chain(SYN_MAGIC, 0);
        let mut wrong = id_of(&a);
        wrong.network_magic = 0x564C_544D;
        let mut transport = |req: &[u8]| respond_bytes(&a, &wrong, req);
        let out = sync(&mut b2, &Limits::testing(), &mut transport);
        assert!(matches!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(
                IdentityMismatch::NetworkMagic { .. }
            ))
        ));
    }

    // ---- sync ----

    #[test]
    fn genesis_only_syncs_to_a_longer_chain() {
        let a = syn_chain(SYN_MAGIC, 5);
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = sync_in_process(&mut b, &a, &id_of(&a), &Limits::testing());
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.tip().hash, a.tip().hash);
        assert_eq!(b.total_work(), a.total_work());
        assert_eq!(b.height(), 5);
    }

    #[test]
    fn multi_batch_synchronization() {
        // 11 children with a batch of 4 forces three request rounds.
        let a = syn_chain(SYN_MAGIC, 11);
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = sync_in_process(&mut b, &a, &id_of(&a), &Limits::testing());
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.tip().hash, a.tip().hash);
        assert_eq!(b.total_work(), a.total_work());
    }

    #[test]
    fn already_in_sync_is_a_noop() {
        let a = syn_chain(SYN_MAGIC, 3);
        let mut b = a.clone();
        let out = sync_in_process(&mut b, &a, &id_of(&a), &Limits::testing());
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.height(), 3);
    }

    // ---- three-node convergence (A full, B genesis, C intermediate) ----

    #[test]
    fn three_node_convergence() {
        // Build one authoritative chain A, and derive B (genesis) and C (prefix)
        // from the SAME genesis so identities match.
        let params = cheap();
        let g = grind_genesis(SYN_MAGIC, &params);
        let build = || {
            let spec = GenesisSpec::from_header(g, SYN_MAGIC, SYN_POW_LIMIT, params).unwrap();
            FrozenChain::new(spec).unwrap()
        };
        // A: genesis + 8 children.
        let mut a = build();
        let mut t = T0 + 600;
        let mut a_children = Vec::new();
        for _ in 0..8 {
            let child = mine_child(&a, t);
            a.append(&child).unwrap();
            a_children.push(child);
            t += 600;
        }
        // C: intermediate prefix (first 3 of A's children) — identical headers.
        let mut c = build();
        for child in a_children.iter().take(3) {
            c.append(child).unwrap();
        }
        // B: genesis only.
        let mut b = build();

        let lim = Limits::testing();
        assert_eq!(
            sync_in_process(&mut b, &a, &id_of(&a), &lim),
            SyncOutcome::Synced
        );
        assert_eq!(
            sync_in_process(&mut c, &a, &id_of(&a), &lim),
            SyncOutcome::Synced
        );

        // All three converge to identical tip and work.
        assert_eq!(a.tip().hash, b.tip().hash);
        assert_eq!(b.tip().hash, c.tip().hash);
        assert_eq!(a.total_work(), b.total_work());
        assert_eq!(b.total_work(), c.total_work());
        assert_eq!(a.height(), 8);
    }

    // ---- restart from FrozenStore then resume ----

    #[test]
    fn restart_from_store_then_resumes() {
        use crate::frozen_store;
        let a = syn_chain(SYN_MAGIC, 6);
        let mut b = syn_chain(SYN_MAGIC, 0);
        let lim = Limits::testing();
        // First sync a few, then persist and reload (simulated restart).
        assert_eq!(
            sync_in_process(&mut b, &a, &id_of(&a), &lim),
            SyncOutcome::Synced
        );

        let dir = std::env::temp_dir().join(format!("vltr_fp2p_{}_{}", std::process::id(), T0));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("b.vfcs");
        frozen_store::save(&path, &b).unwrap();
        let mut b_reloaded = frozen_store::load(&path).unwrap();
        assert_eq!(b_reloaded.tip().hash, a.tip().hash);
        // Resuming sync is a no-op (already in sync).
        assert_eq!(
            sync_in_process(&mut b_reloaded, &a, &id_of(&a), &lim),
            SyncOutcome::Synced
        );
        assert_eq!(b_reloaded.total_work(), a.total_work());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- rejection matrix (adversarial transports) ----

    #[test]
    fn wrong_network_peer_is_rejected() {
        // Server on a different magic (its own genesis) — identity mismatch.
        let server = syn_chain(0x564C_5444, 3); // "VLTD"
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = sync_in_process(&mut b, &server, &id_of(&server), &Limits::testing());
        assert!(matches!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(_))
        ));
        assert_eq!(b.height(), 0);
    }

    #[test]
    fn alternate_genesis_peer_is_rejected() {
        // Same magic, different genesis (different timestamp via extra child? No —
        // craft an identity with a flipped genesis hash).
        let a = syn_chain(SYN_MAGIC, 3);
        let mut b = syn_chain(SYN_MAGIC, 0);
        let mut alt = id_of(&a);
        alt.genesis_hash[0] ^= 0xFF;
        let mut transport = |req: &[u8]| respond_bytes(&a, &alt, req);
        let out = sync(&mut b, &Limits::testing(), &mut transport);
        assert_eq!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(
                IdentityMismatch::GenesisHash
            ))
        );
    }

    #[test]
    fn legacy_identity_peer_is_rejected() {
        let a = syn_chain(SYN_MAGIC, 3);
        let mut b = syn_chain(SYN_MAGIC, 0);
        let mut legacy = id_of(&a);
        legacy.protocol_id = b"veltris-legacy/1".to_vec();
        let mut transport = |req: &[u8]| respond_bytes(&a, &legacy, req);
        let out = sync(&mut b, &Limits::testing(), &mut transport);
        assert_eq!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(
                IdentityMismatch::ProtocolId
            ))
        );
    }

    #[test]
    fn invalid_header_from_peer_is_rejected() {
        let a = syn_chain(SYN_MAGIC, 3);
        let a_headers: Vec<[u8; HEADER_LEN]> = a.headers().iter().map(|h| h.serialize()).collect();
        let good_id = id_of(&a);
        let mut b = syn_chain(SYN_MAGIC, 0);
        // Adversarial server: valid handshake/tip, but returns a header with broken PoW.
        let mut transport = |req: &[u8]| -> Vec<u8> {
            match decode_message(req).unwrap() {
                Message::Hello(_) => encode_message(&Message::Hello(good_id.clone())),
                Message::Tip { .. } => encode_message(&Message::Tip {
                    height: 3,
                    hash: a.tip().hash,
                }),
                Message::GetHeaders { .. } => {
                    // child 1 with a tampered nonce (PoW fails).
                    let mut h = CanonicalHeader::deserialize(&a_headers[1]).unwrap();
                    h.nonce = h.nonce.wrapping_add(1);
                    encode_message(&Message::Headers(vec![h.serialize()]))
                }
                _ => encode_message(&Message::Reject {
                    code: RejectCode::Unexpected,
                    reason: String::new(),
                }),
            }
        };
        let out = sync(&mut b, &Limits::testing(), &mut transport);
        assert_eq!(out, SyncOutcome::Rejected(Rejection::InvalidPow));
        assert_eq!(b.height(), 0);
    }

    #[test]
    fn unsolicited_response_is_rejected() {
        let a = syn_chain(SYN_MAGIC, 3);
        let good_id = id_of(&a);
        let mut b = syn_chain(SYN_MAGIC, 0);
        // Server returns Headers when a Hello is expected.
        let mut first = true;
        let mut transport = |_req: &[u8]| -> Vec<u8> {
            if first {
                first = false;
                encode_message(&Message::Headers(vec![]))
            } else {
                encode_message(&Message::Hello(good_id.clone()))
            }
        };
        let out = sync(&mut b, &Limits::testing(), &mut transport);
        assert_eq!(out, SyncOutcome::Rejected(Rejection::UnexpectedMessage));
    }

    #[test]
    fn competing_fork_is_classified_not_adopted() {
        // Two chains sharing the SAME genesis but diverging at height 1.
        let params = cheap();
        let g = grind_genesis(SYN_MAGIC, &params);
        let build = || {
            let spec = GenesisSpec::from_header(g, SYN_MAGIC, SYN_POW_LIMIT, params).unwrap();
            FrozenChain::new(spec).unwrap()
        };
        // Chain A: genesis + child at t=T0+600.
        let mut a = build();
        let ca = mine_child(&a, T0 + 600);
        a.append(&ca).unwrap();
        // Chain B: genesis + a DIFFERENT child at t=T0+900 (different timestamp =>
        // different header/identity at height 1).
        let mut b = build();
        let cb = mine_child(&b, T0 + 900);
        b.append(&cb).unwrap();
        assert_ne!(a.tip().hash, b.tip().hash);

        // B syncs from A: A's child builds on the shared genesis, which B knows but
        // is not B's tip => competing fork, classified and not adopted.
        let out = sync_in_process(&mut b, &a, &id_of(&a), &Limits::testing());
        assert_eq!(out, SyncOutcome::ForkDeferred);
        assert_eq!(b.tip().hash, cb_hash(&cb), "B tip unchanged");
    }

    fn cb_hash(child: &[u8; HEADER_LEN]) -> [u8; 32] {
        header_pow_hash(SYN_MAGIC, child, &cheap())
    }

    // ---- determinism ----

    #[test]
    fn deterministic_replay_of_the_same_schedule() {
        // Two identical simulations produce identical message byte logs and states.
        let run = || {
            let a = syn_chain(SYN_MAGIC, 7);
            let mut b = syn_chain(SYN_MAGIC, 0);
            let mut log: Vec<Vec<u8>> = Vec::new();
            let mut transport = |req: &[u8]| {
                log.push(req.to_vec());
                let resp = respond_bytes(&a, &id_of(&a), req);
                log.push(resp.clone());
                resp
            };
            let out = sync(&mut b, &Limits::testing(), &mut transport);
            (out, b.tip().hash, b.total_work(), log)
        };
        let (o1, tip1, w1, log1) = run();
        let (o2, tip2, w2, log2) = run();
        assert_eq!(o1, o2);
        assert_eq!(tip1, tip2);
        assert_eq!(w1, w2);
        assert_eq!(log1, log2);
        assert_eq!(o1, SyncOutcome::Synced);
    }

    #[test]
    fn frame_total_len_matches_encoded_frames() {
        // The helper's total length equals the real encoded frame length for
        // every message kind, so a stream reader assembles exactly one frame.
        let chain = syn_chain(SYN_MAGIC, 2);
        let hs: Vec<[u8; HEADER_LEN]> = chain.headers().iter().map(|h| h.serialize()).collect();
        let msgs = [
            Message::Hello(id_of(&chain)),
            Message::Tip {
                height: 2,
                hash: [9u8; 32],
            },
            Message::GetHeaders {
                max: 8,
                locator: vec![[1u8; 32], [2u8; 32]],
            },
            Message::Headers(hs),
            Message::Reject {
                code: RejectCode::UnknownChain,
                reason: "x".to_string(),
            },
        ];
        for m in &msgs {
            let frame = encode_message(m);
            assert_eq!(
                frame_total_len(&frame[..FRAME_PREFIX_LEN]).unwrap(),
                frame.len()
            );
        }
        // Bad magic and short prefix are typed errors, not panics.
        assert_eq!(
            frame_total_len(&[0u8; FRAME_PREFIX_LEN]),
            Err(WireError::BadFrameMagic)
        );
        assert_eq!(frame_total_len(&[0u8; 4]), Err(WireError::Truncated));
        // A declared payload beyond the cap is Oversized.
        let mut huge = FRAME_MAGIC.to_vec();
        huge.push(MSG_TIP);
        huge.extend_from_slice(&(MAX_MESSAGE_SIZE as u32).to_le_bytes());
        assert_eq!(frame_total_len(&huge), Err(WireError::Oversized));
    }

    #[test]
    fn crc32c_known_vector() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }
}
