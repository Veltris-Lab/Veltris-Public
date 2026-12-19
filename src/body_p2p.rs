//! Public P2P protocol for **block-body exchange** (Phase 110).
//!
//! **Networking only — no consensus change.** This module lets peers advertise,
//! request, transfer, and (locally) validate block bodies, then hands each accepted
//! body to [`crate::econ_chain::EconomicChain`], which performs *all* activation
//! (persistence, economic advancement, and any Phase-107 reorganization). The
//! networking layer never advances economics itself; it only delivers bodies. Every
//! consensus decision, the canonical serialization, `txid`/`wtxid`, Merkle,
//! authorization, UTXO/subsidy/issuance, the body-store format, and reorganization
//! are all only *used*, never modified.
//!
//! # Framework reuse
//!
//! The wire layer mirrors the frozen-header protocol ([`crate::frozen_p2p`]) exactly
//! in style: an explicit little-endian binary framing (`magic ‖ tag ‖ len ‖ payload
//! ‖ CRC-32C`), a pure `respond`/`respond_bytes` responder, and a synchronous
//! request→response transport (`FnMut(&[u8]) -> Vec<u8>`). The transport layer is not
//! redesigned.
//!
//! # Flow
//!
//! ```text
//! peer announces body (InventoryBodies / BodyAnnouncement)
//!   → receiver checks it lacks the body and knows the header
//!   → RequestBodies(hash)
//!   → BlockBody{header, body}
//!   → verify canonical serialization + Merkle root + header hash
//!   → EconomicChain::add_body  (persist + activate; reorg is automatic)
//! ```
//!
//! # Boundaries
//!
//! - **Deduplication**: a body already persisted, in-flight, or buffered as an orphan
//!   is never requested again; outstanding requests are bounded.
//! - **Timeouts / retry**: in-flight requests expire on a logical clock and are
//!   retried against a different peer; late and duplicate arrivals are harmless.
//! - **Orphans**: a body received before its header is buffered (bounded) and retried
//!   once the header is known.
//! - **Restart**: outstanding downloads are in-memory only and may be discarded;
//!   persisted bodies survive via the body store, so a restart resumes normally.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::block_body::{BlockBody, BodyError, MAX_BLOCK_BODY_BYTES};
use crate::block_validation::header_pow_hash;
use crate::econ_chain::{
    ChainIntegrationError, ConnectOutcome, EconomicChain, HeaderBodyStatus, HeaderId,
};
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::veltrishash::VeltrisHashParams;

// ---------------------------------------------------------------------------
// Protocol constants & bounds
// ---------------------------------------------------------------------------

/// Body-exchange protocol version. Bumped on any wire-incompatible change.
pub const BODY_PROTOCOL_VERSION: u32 = 1;

/// Frame magic prefixed to every body-protocol message.
const FRAME_MAGIC: [u8; 4] = *b"VBP1"; // Veltris Body P2p v1

/// Hard cap on a single encoded frame in bytes (a body ≤ 1 MiB plus framing).
pub const MAX_MESSAGE_SIZE: usize = 4 * 1024 * 1024;
/// Hard cap on body hashes carried in one inventory/request/not-found message.
pub const MAX_HASHES_PER_MSG: usize = 16_384;
/// Hard cap on a reject-reason string, in bytes.
pub const MAX_REJECT_REASON_LEN: usize = 256;

// Message type tags (wire).
const MSG_INVENTORY: u8 = 1;
const MSG_REQUEST: u8 = 2;
const MSG_BODY: u8 = 3;
const MSG_NOT_FOUND: u8 = 4;
const MSG_REJECT: u8 = 5;
const MSG_ANNOUNCE: u8 = 6;

/// A peer identifier (opaque to this layer).
pub type PeerId = u64;

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// Why a peer rejected a body request or frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RejectCode {
    /// The frame could not be decoded.
    Malformed,
    /// A message arrived where a different one was expected.
    Unexpected,
}

impl RejectCode {
    fn tag(self) -> u8 {
        match self {
            RejectCode::Malformed => 1,
            RejectCode::Unexpected => 2,
        }
    }
    fn from_tag(t: u8) -> Option<RejectCode> {
        match t {
            1 => Some(RejectCode::Malformed),
            2 => Some(RejectCode::Unexpected),
            _ => None,
        }
    }
}

/// A body-protocol message. The wire contract is the explicit byte layout in
/// [`encode_message`], never a Rust struct layout.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// Advertise / respond with the set of body identities a peer can serve.
    InventoryBodies(Vec<HeaderId>),
    /// Request these body identities (bounded).
    RequestBodies(Vec<HeaderId>),
    /// Deliver one block body together with its canonical 92-byte header (so the
    /// receiver can bind the body to its header and identity independently).
    BlockBody {
        /// The canonical 92-byte header.
        header: [u8; HEADER_LEN],
        /// The serialized [`BlockBody`].
        body: Vec<u8>,
    },
    /// The peer does not hold these requested body identities.
    BodyNotFound(Vec<HeaderId>),
    /// A bounded rejection.
    RejectBody { code: RejectCode, reason: String },
    /// Announce a single newly-available body identity.
    BodyAnnouncement(HeaderId),
}

/// Why a frame or message could not be decoded (structural only).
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
    /// More hashes than [`MAX_HASHES_PER_MSG`].
    TooManyHashes,
    /// A declared body length exceeded [`MAX_BLOCK_BODY_BYTES`].
    BodyTooLarge,
    /// A reject reason longer than [`MAX_REJECT_REASON_LEN`], or invalid UTF-8.
    BadReason,
    /// A reject code tag was not recognized.
    BadRejectCode(u8),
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

fn put_hashes(buf: &mut Vec<u8>, hs: &[HeaderId]) {
    put_u32(buf, hs.len() as u32);
    for h in hs {
        buf.extend_from_slice(h);
    }
}

/// Encode a message as a framed, CRC-protected byte string. Deterministic.
pub fn encode_message(msg: &Message) -> Vec<u8> {
    let (tag, payload) = match msg {
        Message::InventoryBodies(hs) => {
            let mut p = Vec::new();
            put_hashes(&mut p, hs);
            (MSG_INVENTORY, p)
        }
        Message::RequestBodies(hs) => {
            let mut p = Vec::new();
            put_hashes(&mut p, hs);
            (MSG_REQUEST, p)
        }
        Message::BlockBody { header, body } => {
            let mut p = Vec::new();
            p.extend_from_slice(header);
            put_u32(&mut p, body.len() as u32);
            p.extend_from_slice(body);
            (MSG_BODY, p)
        }
        Message::BodyNotFound(hs) => {
            let mut p = Vec::new();
            put_hashes(&mut p, hs);
            (MSG_NOT_FOUND, p)
        }
        Message::RejectBody { code, reason } => {
            let mut p = Vec::new();
            p.push(code.tag());
            let bytes = reason.as_bytes();
            put_u16(&mut p, bytes.len() as u16);
            p.extend_from_slice(bytes);
            (MSG_REJECT, p)
        }
        Message::BodyAnnouncement(h) => (MSG_ANNOUNCE, h.to_vec()),
    };

    let mut frame = Vec::with_capacity(9 + payload.len() + 4);
    frame.extend_from_slice(&FRAME_MAGIC);
    frame.push(tag);
    put_u32(&mut frame, payload.len() as u32);
    frame.extend_from_slice(&payload);
    let crc = crc32c(&frame[4..]); // over tag + len + payload
    put_u32(&mut frame, crc);
    frame
}

/// Bytes in a frame prefix: frame magic (4) + type tag (1) + payload length (4). A
/// streaming transport reads this many bytes first to learn the frame length.
pub const FRAME_PREFIX_LEN: usize = 9;

/// Given at least the first [`FRAME_PREFIX_LEN`] bytes of a frame, return its total
/// on-wire length (prefix + payload + 4-byte CRC), using the frame's **own** explicit
/// length field. This lets a real-socket transport read exactly one body frame
/// without duplicating the layout or size bound; it does not change the wire format
/// and does not decode the message (that stays [`decode_message`]). Mirrors
/// [`crate::frozen_p2p::frame_total_len`] for the body-protocol frame magic.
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
    fn hash(&mut self) -> Result<HeaderId, WireError> {
        let s = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn hashes(&mut self) -> Result<Vec<HeaderId>, WireError> {
        let count = self.u32()? as usize;
        if count > MAX_HASHES_PER_MSG {
            return Err(WireError::TooManyHashes);
        }
        let mut out = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            out.push(self.hash()?);
        }
        Ok(out)
    }
    fn done(&self) -> bool {
        self.pos == self.buf.len()
    }
}

/// Decode a framed message, enforcing every structural bound. Never panics and
/// never trusts a length blindly.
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
        MSG_INVENTORY => Message::InventoryBodies(r.hashes()?),
        MSG_REQUEST => Message::RequestBodies(r.hashes()?),
        MSG_BODY => {
            let header_bytes = r.take(HEADER_LEN)?;
            let mut header = [0u8; HEADER_LEN];
            header.copy_from_slice(header_bytes);
            let body_len = r.u32()? as usize;
            if body_len > MAX_BLOCK_BODY_BYTES {
                return Err(WireError::BodyTooLarge);
            }
            let body = r.take(body_len)?.to_vec();
            Message::BlockBody { header, body }
        }
        MSG_NOT_FOUND => Message::BodyNotFound(r.hashes()?),
        MSG_REJECT => {
            let code_tag = r.take(1)?[0];
            let code = RejectCode::from_tag(code_tag).ok_or(WireError::BadRejectCode(code_tag))?;
            let rlen = r.u16()? as usize;
            if rlen > MAX_REJECT_REASON_LEN {
                return Err(WireError::BadReason);
            }
            let bytes = r.take(rlen)?;
            let reason = String::from_utf8(bytes.to_vec()).map_err(|_| WireError::BadReason)?;
            Message::RejectBody { code, reason }
        }
        MSG_ANNOUNCE => Message::BodyAnnouncement(r.hash()?),
        other => return Err(WireError::UnknownMessageType(other)),
    };
    if !r.done() {
        return Err(WireError::TrailingBytes);
    }
    Ok(msg)
}

// ---------------------------------------------------------------------------
// Provider (server side)
// ---------------------------------------------------------------------------

/// A read-only view a serving node exposes to the body protocol: what bodies it can
/// serve, and how to fetch one with its header. Implemented by
/// [`crate::econ_chain::EconomicChain`].
pub trait BodyProvider {
    /// The identities of every body this node can serve.
    fn provider_body_inventory(&self) -> Vec<HeaderId>;
    /// The header + body for `hash`, if this node can serve it.
    fn provider_get_block(&self, hash: &HeaderId) -> Option<(CanonicalHeader, BlockBody)>;
}

impl BodyProvider for EconomicChain {
    fn provider_body_inventory(&self) -> Vec<HeaderId> {
        self.available_body_hashes()
    }
    fn provider_get_block(&self, hash: &HeaderId) -> Option<(CanonicalHeader, BlockBody)> {
        match (self.header_by_hash(hash), self.body_by_hash(hash)) {
            (Some(h), Some(b)) => Some((h, b)),
            _ => None,
        }
    }
}

/// Answer one decoded request against a [`BodyProvider`]. Pure: no I/O, no mutation.
pub fn respond<P: BodyProvider>(provider: &P, request: &Message) -> Message {
    match request {
        // An inventory message (from a peer) is answered with our inventory.
        Message::InventoryBodies(_) => Message::InventoryBodies(provider.provider_body_inventory()),
        Message::RequestBodies(hashes) => {
            for h in hashes {
                if let Some((header, body)) = provider.provider_get_block(h) {
                    return Message::BlockBody {
                        header: header.serialize(),
                        body: body.serialize(),
                    };
                }
            }
            Message::BodyNotFound(hashes.clone())
        }
        // A well-behaved client never sends these as a request.
        _ => Message::RejectBody {
            code: RejectCode::Unexpected,
            reason: "unexpected request".to_string(),
        },
    }
}

/// Encode-decode wrapper: decode `request_bytes`, [`respond`], re-encode. The
/// byte-level server used by the in-process transport, so the wire format is
/// exercised on every exchange.
pub fn respond_bytes<P: BodyProvider>(provider: &P, request_bytes: &[u8]) -> Vec<u8> {
    match decode_message(request_bytes) {
        Ok(req) => encode_message(&respond(provider, &req)),
        Err(_) => encode_message(&Message::RejectBody {
            code: RejectCode::Malformed,
            reason: "undecodable request".to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Downloader errors & outcomes
// ---------------------------------------------------------------------------

/// A classified body-networking failure. Every class is distinct; none is silent.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BodyNetError {
    /// A body was delivered for a header this node does not know (and could not be
    /// buffered as an orphan).
    MissingHeader(HeaderId),
    /// A requested body was not held by the peer.
    MissingBody(HeaderId),
    /// An in-flight request expired.
    Timeout(HeaderId),
    /// A body already held was delivered again.
    Duplicate(HeaderId),
    /// The body payload was not a canonical block body.
    MalformedPayload(BodyError),
    /// The body's Merkle root did not match its header.
    MerkleMismatch {
        hash: HeaderId,
        header_root: [u8; 32],
        body_root: [u8; 32],
    },
    /// The delivered header bytes were not a canonical 92-byte header, or the body's
    /// non-canonical bytes did not round-trip.
    WrongHeader,
    /// The body was economically invalid (rejected by [`EconomicChain::add_body`]).
    EconomicallyInvalid(HeaderId),
    /// A storage or integration failure.
    Storage(ChainIntegrationError),
    /// A peer disconnected.
    PeerDisconnected(PeerId),
    /// A request was cancelled.
    Cancelled(HeaderId),
    /// A frame failed to decode.
    Wire(WireError),
}

/// What happened when a body was delivered to the coordinator.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DeliverOutcome {
    /// The economic chain advanced along the active chain.
    Advanced { new_height: u64 },
    /// A heavier complete branch triggered an automatic reorganization.
    Reorged { new_height: u64 },
    /// The body was stored (side branch or waiting on a gap); active state unchanged.
    Stored,
    /// The body was already held; delivery was a harmless no-op.
    Duplicate,
    /// The header is unknown yet; the body was buffered as an orphan.
    Orphan,
}

// ---------------------------------------------------------------------------
// Download manager (client side)
// ---------------------------------------------------------------------------

/// Deterministic limits for the download manager.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DownloadOpts {
    /// Maximum concurrent outstanding (in-flight) requests.
    pub max_inflight: usize,
    /// Ticks after which an in-flight request is considered timed out.
    pub request_timeout: u64,
    /// Maximum attempts per body before giving up on this cycle.
    pub max_attempts: u32,
    /// Maximum buffered orphan bodies (received before their header).
    pub max_orphans: usize,
    /// Maximum tracked (hash → peers) availability entries.
    pub max_availability: usize,
}

impl Default for DownloadOpts {
    fn default() -> DownloadOpts {
        DownloadOpts {
            max_inflight: 16,
            request_timeout: 30,
            max_attempts: 5,
            max_orphans: 4096,
            max_availability: 100_000,
        }
    }
}

impl DownloadOpts {
    /// Small bounds for exercising limits in tests.
    pub fn testing() -> DownloadOpts {
        DownloadOpts {
            max_inflight: 2,
            request_timeout: 5,
            max_attempts: 3,
            max_orphans: 16,
            max_availability: 1024,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Inflight {
    peer: PeerId,
    deadline: u64,
    attempts: u32,
}

/// A request the manager decided to issue.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlannedRequest {
    /// Peer to ask.
    pub peer: PeerId,
    /// Body identity to request.
    pub hash: HeaderId,
}

/// The block-body download manager: deduplicates, bounds outstanding requests,
/// times out and retries against other peers, and buffers orphan bodies. It never
/// activates economics — accepted bodies are handed to
/// [`EconomicChain::add_body`], which performs activation.
#[derive(Debug)]
pub struct BodyDownloader {
    opts: DownloadOpts,
    network_magic: u32,
    pow_params: VeltrisHashParams,
    tick: u64,
    inflight: HashMap<HeaderId, Inflight>,
    availability: HashMap<HeaderId, BTreeSet<PeerId>>,
    failed: HashMap<HeaderId, HashSet<PeerId>>,
    orphans: HashMap<HeaderId, (CanonicalHeader, BlockBody)>,
}

impl BodyDownloader {
    /// A manager configured for `chain`'s network identity.
    pub fn for_chain(chain: &EconomicChain, opts: DownloadOpts) -> BodyDownloader {
        BodyDownloader {
            opts,
            network_magic: chain.network_magic(),
            pow_params: chain.pow_params(),
            tick: 0,
            inflight: HashMap::new(),
            availability: HashMap::new(),
            failed: HashMap::new(),
            orphans: HashMap::new(),
        }
    }

    /// The current logical clock.
    pub fn tick(&self) -> u64 {
        self.tick
    }
    /// Number of in-flight requests.
    pub fn inflight_count(&self) -> usize {
        self.inflight.len()
    }
    /// Whether a body is currently being downloaded.
    pub fn is_downloading(&self, hash: &HeaderId) -> bool {
        self.inflight.contains_key(hash)
    }
    /// Number of buffered orphan bodies.
    pub fn orphan_count(&self) -> usize {
        self.orphans.len()
    }
    /// Whether a body is buffered as an orphan.
    pub fn has_orphan(&self, hash: &HeaderId) -> bool {
        self.orphans.contains_key(hash)
    }

    /// Record that `peer` can serve the body for `hash` (from an inventory or an
    /// announcement). Idempotent; bounded by `max_availability`.
    pub fn note_available(&mut self, peer: PeerId, hash: HeaderId) {
        if self.availability.len() >= self.opts.max_availability
            && !self.availability.contains_key(&hash)
        {
            return; // bound reached; drop unknown-hash advertisements
        }
        self.availability.entry(hash).or_default().insert(peer);
    }

    /// Whether `hash` should be requested now: the node must know the header but not
    /// yet hold the body (status `HeaderOnly`), not already be downloading it, and not
    /// hold it as an orphan. A body already present in any form — persisted, buffered
    /// on a side branch, or awaiting a gap — is `BodyAvailable`/`Active`/etc. and is
    /// therefore never re-requested.
    fn requestable(&self, chain: &EconomicChain, hash: &HeaderId) -> bool {
        matches!(chain.block_status(hash), Some(HeaderBodyStatus::HeaderOnly))
            && !self.inflight.contains_key(hash)
            && !self.orphans.contains_key(hash)
    }

    /// Plan the next batch of requests, deduplicated and bounded by `max_inflight`.
    /// Registers each planned request as in-flight (with a timeout deadline).
    pub fn plan_requests(&mut self, chain: &EconomicChain) -> Vec<PlannedRequest> {
        let mut plan = Vec::new();
        if self.inflight.len() >= self.opts.max_inflight {
            return plan;
        }
        // Deterministic order: sort candidate hashes.
        let mut candidates: Vec<HeaderId> = self
            .availability
            .keys()
            .copied()
            .filter(|h| self.requestable(chain, h))
            .collect();
        candidates.sort_unstable();
        for hash in candidates {
            if self.inflight.len() >= self.opts.max_inflight {
                break;
            }
            // Pick the lowest-id peer that has it and has not failed it this cycle.
            let failed = self.failed.get(&hash);
            let peer = self.availability.get(&hash).and_then(|peers| {
                peers
                    .iter()
                    .find(|p| failed.map(|f| !f.contains(p)).unwrap_or(true))
                    .copied()
            });
            let Some(peer) = peer else { continue };
            self.inflight.insert(
                hash,
                Inflight {
                    peer,
                    deadline: self.tick + self.opts.request_timeout,
                    attempts: 1,
                },
            );
            plan.push(PlannedRequest { peer, hash });
        }
        plan
    }

    /// Plan up to `max` requests to send to **one specific peer** over an established
    /// connection: identities that `peer` advertised, are requestable (header known,
    /// body absent, not in-flight, not orphaned), and that `peer` has not already
    /// failed. Each is registered in-flight for `peer`. Used by the real-socket
    /// transport, where each connection can only fetch from the peer it is connected
    /// to. Deterministic (hash-sorted) and bounded by `max` and `max_inflight`.
    pub fn plan_for_peer(
        &mut self,
        chain: &EconomicChain,
        peer: PeerId,
        max: usize,
    ) -> Vec<HeaderId> {
        let mut out = Vec::new();
        if self.inflight.len() >= self.opts.max_inflight {
            return out;
        }
        let mut candidates: Vec<HeaderId> = self
            .availability
            .iter()
            .filter(|(_, peers)| peers.contains(&peer))
            .map(|(h, _)| *h)
            .filter(|h| self.requestable(chain, h))
            .filter(|h| {
                self.failed
                    .get(h)
                    .map(|f| !f.contains(&peer))
                    .unwrap_or(true)
            })
            .collect();
        candidates.sort_unstable();
        for hash in candidates {
            if out.len() >= max || self.inflight.len() >= self.opts.max_inflight {
                break;
            }
            self.inflight.insert(
                hash,
                Inflight {
                    peer,
                    deadline: self.tick + self.opts.request_timeout,
                    attempts: 1,
                },
            );
            out.push(hash);
        }
        out
    }

    /// Deliver a received body (its wire header bytes + serialized body bytes) to the
    /// coordinator. Validates canonical serialization, the Merkle root, and the
    /// header→identity binding, then hands it to [`EconomicChain::add_body`] (which
    /// persists and activates). Clears the in-flight entry for the body.
    pub fn deliver(
        &mut self,
        chain: &mut EconomicChain,
        header_bytes: &[u8],
        body_bytes: &[u8],
    ) -> Result<DeliverOutcome, BodyNetError> {
        // Header must be a canonical 92-byte header.
        let header =
            CanonicalHeader::deserialize(header_bytes).map_err(|_| BodyNetError::WrongHeader)?;
        let hash = header_pow_hash(self.network_magic, &header.serialize(), &self.pow_params);

        // Body must be a canonical block body (deserialize + exact round-trip).
        let body = BlockBody::deserialize(body_bytes).map_err(BodyNetError::MalformedPayload)?;
        if body.serialize() != body_bytes {
            return Err(BodyNetError::WrongHeader);
        }
        // Merkle binding: the header must commit exactly this body.
        let body_root = body.merkle_root();
        if body_root != header.merkle_root {
            self.clear_pending(&hash);
            return Err(BodyNetError::MerkleMismatch {
                hash,
                header_root: header.merkle_root,
                body_root,
            });
        }

        // The download (if any) is now resolved regardless of the placement result.
        self.clear_pending(&hash);

        if chain.has_persisted_body(&hash) {
            return Ok(DeliverOutcome::Duplicate);
        }
        if chain.block_status(&hash).is_none() {
            // Orphan: buffer until the header is known (bounded).
            if self.orphans.len() >= self.opts.max_orphans && !self.orphans.contains_key(&hash) {
                return Err(BodyNetError::MissingHeader(hash));
            }
            self.orphans.insert(hash, (header, body));
            return Ok(DeliverOutcome::Orphan);
        }
        self.place(chain, hash, body)
    }

    /// Hand a validated body whose header is known to the coordinator, mapping the
    /// activation outcome.
    fn place(
        &mut self,
        chain: &mut EconomicChain,
        hash: HeaderId,
        body: BlockBody,
    ) -> Result<DeliverOutcome, BodyNetError> {
        match chain.add_body(hash, body) {
            Ok(ConnectOutcome::Extended { new_height }) => {
                Ok(DeliverOutcome::Advanced { new_height })
            }
            Ok(ConnectOutcome::Reorganized { new_height, .. }) => {
                Ok(DeliverOutcome::Reorged { new_height })
            }
            Ok(ConnectOutcome::BodyStored)
            | Ok(ConnectOutcome::SideBranch)
            | Ok(ConnectOutcome::HeaderStored) => Ok(DeliverOutcome::Stored),
            Err(ChainIntegrationError::MerkleMismatch {
                header_root,
                body_root,
                ..
            }) => Err(BodyNetError::MerkleMismatch {
                hash,
                header_root,
                body_root,
            }),
            Err(ChainIntegrationError::EconomicallyInvalidBody { .. }) => {
                Err(BodyNetError::EconomicallyInvalid(hash))
            }
            Err(e) => Err(BodyNetError::Storage(e)),
        }
    }

    /// Retry every buffered orphan whose header is now known. Returns the outcomes.
    pub fn retry_orphans(
        &mut self,
        chain: &mut EconomicChain,
    ) -> Vec<(HeaderId, Result<DeliverOutcome, BodyNetError>)> {
        let ready: Vec<HeaderId> = self
            .orphans
            .keys()
            .copied()
            .filter(|h| chain.block_status(h).is_some())
            .collect();
        let mut ordered = ready;
        ordered.sort_unstable();
        let mut out = Vec::new();
        for hash in ordered {
            let (_, body) = self.orphans.remove(&hash).unwrap();
            out.push((hash, self.place(chain, hash, body)));
        }
        out
    }

    /// A requested body the peer reported it does not have. Frees the in-flight slot
    /// (marking that peer as unable), enabling retry against another peer.
    pub fn on_not_found(&mut self, hash: &HeaderId) -> BodyNetError {
        if let Some(f) = self.inflight.remove(hash) {
            self.failed.entry(*hash).or_default().insert(f.peer);
        }
        BodyNetError::MissingBody(*hash)
    }

    /// Mark `peer` as unable to serve `hash` this cycle (e.g. it delivered an invalid
    /// body), so it is not re-requested from that peer; another peer may still serve
    /// it. Used by the real-socket transport after a validation rejection.
    pub fn mark_failed(&mut self, hash: HeaderId, peer: PeerId) {
        self.failed.entry(hash).or_default().insert(peer);
    }

    /// Advance the logical clock to `now` and expire overdue in-flight requests
    /// (marking their peers failed so a retry uses another peer). Returns the expired
    /// identities.
    pub fn on_tick(&mut self, now: u64) -> Vec<(HeaderId, BodyNetError)> {
        self.tick = now;
        let expired: Vec<(HeaderId, PeerId)> = self
            .inflight
            .iter()
            .filter(|(_, f)| f.deadline <= now)
            .map(|(h, f)| (*h, f.peer))
            .collect();
        let mut out = Vec::new();
        for (hash, peer) in expired {
            self.inflight.remove(&hash);
            self.failed.entry(hash).or_default().insert(peer);
            out.push((hash, BodyNetError::Timeout(hash)));
        }
        out
    }

    /// Cancel any in-flight request for `hash`.
    pub fn cancel(&mut self, hash: &HeaderId) -> BodyNetError {
        self.inflight.remove(hash);
        BodyNetError::Cancelled(*hash)
    }

    /// Drop a disconnected peer: remove it from availability, cancel its in-flight
    /// requests (making them re-requestable), and forget its failures. Returns the
    /// identities whose in-flight request was cancelled.
    pub fn on_disconnect(&mut self, peer: PeerId) -> Vec<HeaderId> {
        let cancelled: Vec<HeaderId> = self
            .inflight
            .iter()
            .filter(|(_, f)| f.peer == peer)
            .map(|(h, _)| *h)
            .collect();
        for h in &cancelled {
            self.inflight.remove(h);
        }
        for peers in self.availability.values_mut() {
            peers.remove(&peer);
        }
        self.availability.retain(|_, peers| !peers.is_empty());
        for peers in self.failed.values_mut() {
            peers.remove(&peer);
        }
        cancelled
    }

    fn clear_pending(&mut self, hash: &HeaderId) {
        self.inflight.remove(hash);
        self.failed.remove(hash);
    }
}

// ---------------------------------------------------------------------------
// In-process driver (mirrors frozen_p2p::sync_in_process)
// ---------------------------------------------------------------------------

/// A summary of an in-process body sync.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BodySyncReport {
    /// Bodies delivered that changed local state.
    pub delivered: usize,
    /// The economic height after syncing.
    pub advanced_to: u64,
    /// Whether an automatic reorganization occurred.
    pub reorged: bool,
    /// Requested identities the server did not have.
    pub not_found: usize,
}

/// Synchronize block bodies of `local` from a `server` provider through the wire
/// codec (learn inventory → request missing → deliver → the coordinator activates).
/// Deterministic. `local` is advanced in place; reorganization, if any, happens
/// automatically inside [`EconomicChain::add_body`].
pub fn sync_bodies_in_process<P: BodyProvider>(
    local: &mut EconomicChain,
    server: &P,
    opts: DownloadOpts,
) -> BodySyncReport {
    const SERVER: PeerId = 1;
    let mut dl = BodyDownloader::for_chain(local, opts);
    let transport = |req: &[u8]| respond_bytes(server, req);

    // 1. Learn the server's inventory.
    if let Ok(Message::InventoryBodies(hs)) = decode_message(&transport(&encode_message(
        &Message::InventoryBodies(Vec::new()),
    ))) {
        for h in hs {
            dl.note_available(SERVER, h);
        }
    }

    let mut report = BodySyncReport {
        delivered: 0,
        advanced_to: local.economic_tip().height,
        reorged: false,
        not_found: 0,
    };

    // 2. Request → deliver until no further progress.
    loop {
        let plan = dl.plan_requests(local);
        if plan.is_empty() {
            break;
        }
        let mut progressed = false;
        for req in plan {
            let resp = transport(&encode_message(&Message::RequestBodies(vec![req.hash])));
            match decode_message(&resp) {
                Ok(Message::BlockBody { header, body }) => {
                    match dl.deliver(local, &header, &body) {
                        Ok(DeliverOutcome::Advanced { new_height }) => {
                            report.delivered += 1;
                            report.advanced_to = new_height;
                            progressed = true;
                        }
                        Ok(DeliverOutcome::Reorged { new_height }) => {
                            report.delivered += 1;
                            report.advanced_to = new_height;
                            report.reorged = true;
                            progressed = true;
                        }
                        Ok(DeliverOutcome::Stored | DeliverOutcome::Orphan) => {
                            report.delivered += 1;
                            progressed = true;
                        }
                        Ok(DeliverOutcome::Duplicate) => {}
                        Err(_) => {
                            dl.cancel(&req.hash);
                        }
                    }
                }
                Ok(Message::BodyNotFound(_)) => {
                    dl.on_not_found(&req.hash);
                    report.not_found += 1;
                }
                _ => {
                    dl.cancel(&req.hash);
                }
            }
        }
        report.advanced_to = local.economic_tip().height;
        if !progressed {
            break;
        }
    }
    report.advanced_to = local.economic_tip().height;
    report
}

#[cfg(test)]
mod tests {
    include!("body_p2p_tests.rs");
}
