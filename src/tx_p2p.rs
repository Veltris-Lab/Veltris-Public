//! Deterministic transaction-relay protocol (Phase 113).
//!
//! **Networking only — no consensus change.** Peers advertise, request, and transfer
//! transactions, and every received transaction is submitted to the Phase-112
//! [`crate::econ_mempool::Mempool`] for admission. The relay layer **never validates
//! independently beyond that admission** — consensus and mempool policy remain the sole
//! authority. It changes no consensus rule, no serialization, no `txid`/`wtxid`, no
//! mempool validation logic, and does not touch the body-networking stack.
//!
//! # Framework reuse
//!
//! The wire layer mirrors the frozen/body protocols ([`crate::frozen_p2p`],
//! [`crate::body_p2p`]) exactly in style: an explicit little-endian framing
//! (`magic "VTP1" ‖ tag ‖ len ‖ payload ‖ CRC-32C`), a pure `respond`/`respond_bytes`
//! responder, and a synchronous request→response transport. The transport is not
//! redesigned.
//!
//! # Flow
//!
//! ```text
//! peer announces tx (InventoryTx / Announcement)
//!   → receiver lacks it (not in mempool, not confirmed, not downloading, not rejected)
//!   → RequestTx(txid)
//!   → Transaction(bytes)
//!   → submit to Mempool::admit
//!   → accepted ⇒ eligible to announce to remaining peers
//! ```
//!
//! Rejected transactions are cached (bounded, with expiry) and never re-requested or
//! re-announced; orphans are held by the mempool and become relay-eligible only once a
//! parent arrives and they are promoted.
//!
//! # Rejection identity (H-3)
//!
//! A `txid` deliberately excludes signatures, so transactions differing only in
//! signature bytes share it. A rejection is therefore remembered under the
//! identity it is true of ([`reject_scope`]): by `txid` only when it holds for
//! every transaction with that `txid`, by `wtxid` when it depends on the signature
//! bytes, and not at all when it depends on mempool or chain state that changes.
//! A bad signature can never stop a correctly signed transaction with the same
//! `txid` from being requested or admitted.

use std::collections::{BTreeMap, BTreeSet};

use crate::block_body::{BodyError, MAX_BLOCK_BODY_BYTES, Transaction};
use crate::econ_mempool::{Mempool, MempoolError, TxAdmissionResult, Txid};

// ---------------------------------------------------------------------------
// Protocol constants & bounds
// ---------------------------------------------------------------------------

/// Transaction-relay protocol version.
pub const TX_PROTOCOL_VERSION: u32 = 1;

/// Frame magic prefixed to every transaction-relay message.
const FRAME_MAGIC: [u8; 4] = *b"VTP1"; // Veltris Tx P2p v1

/// Hard cap on a single encoded frame in bytes.
pub const MAX_MESSAGE_SIZE: usize = 4 * 1024 * 1024;
/// Hard cap on transaction ids carried in one inventory/request/not-found message.
pub const MAX_TXIDS_PER_MSG: usize = 16_384;
/// Hard cap on a serialized transaction carried in a `Transaction` message.
pub const MAX_TX_WIRE_BYTES: usize = MAX_BLOCK_BODY_BYTES;
/// Hard cap on a reject-reason string, in bytes.
pub const MAX_REJECT_REASON_LEN: usize = 256;

// Message type tags (wire).
const MSG_INVENTORY: u8 = 1;
const MSG_REQUEST: u8 = 2;
const MSG_TX: u8 = 3;
const MSG_NOT_FOUND: u8 = 4;
const MSG_REJECT: u8 = 5;
const MSG_ANNOUNCE: u8 = 6;

/// A peer identifier (opaque to this layer).
pub type PeerId = u64;

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// Why a peer rejected a request or frame.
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

/// A transaction-relay message. The wire contract is the explicit byte layout in
/// [`encode_message`], never a Rust struct layout.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Message {
    /// Advertise / respond with a set of transaction ids the peer can serve.
    InventoryTx(Vec<Txid>),
    /// Request these transaction ids (bounded).
    RequestTx(Vec<Txid>),
    /// Deliver one serialized transaction.
    Transaction(Vec<u8>),
    /// The peer does not hold these requested transaction ids.
    TransactionNotFound(Vec<Txid>),
    /// A bounded rejection.
    RejectTransaction { code: RejectCode, reason: String },
    /// Announce a single newly-available transaction id.
    Announcement(Txid),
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
    /// More transaction ids than [`MAX_TXIDS_PER_MSG`].
    TooManyTxids,
    /// A declared transaction length exceeded [`MAX_TX_WIRE_BYTES`].
    TxTooLarge,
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
fn put_txids(buf: &mut Vec<u8>, ids: &[Txid]) {
    put_u32(buf, ids.len() as u32);
    for h in ids {
        buf.extend_from_slice(h);
    }
}

/// Encode a message as a framed, CRC-protected byte string. Deterministic.
pub fn encode_message(msg: &Message) -> Vec<u8> {
    let (tag, payload) = match msg {
        Message::InventoryTx(ids) => {
            let mut p = Vec::new();
            put_txids(&mut p, ids);
            (MSG_INVENTORY, p)
        }
        Message::RequestTx(ids) => {
            let mut p = Vec::new();
            put_txids(&mut p, ids);
            (MSG_REQUEST, p)
        }
        Message::Transaction(bytes) => {
            let mut p = Vec::new();
            put_u32(&mut p, bytes.len() as u32);
            p.extend_from_slice(bytes);
            (MSG_TX, p)
        }
        Message::TransactionNotFound(ids) => {
            let mut p = Vec::new();
            put_txids(&mut p, ids);
            (MSG_NOT_FOUND, p)
        }
        Message::RejectTransaction { code, reason } => {
            let mut p = Vec::new();
            p.push(code.tag());
            let bytes = reason.as_bytes();
            put_u16(&mut p, bytes.len() as u16);
            p.extend_from_slice(bytes);
            (MSG_REJECT, p)
        }
        Message::Announcement(id) => (MSG_ANNOUNCE, id.to_vec()),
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
    fn txid(&mut self) -> Result<Txid, WireError> {
        let s = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn txids(&mut self) -> Result<Vec<Txid>, WireError> {
        let count = self.u32()? as usize;
        if count > MAX_TXIDS_PER_MSG {
            return Err(WireError::TooManyTxids);
        }
        let mut out = Vec::with_capacity(count.min(1024));
        for _ in 0..count {
            out.push(self.txid()?);
        }
        Ok(out)
    }
    fn done(&self) -> bool {
        self.pos == self.buf.len()
    }
}

/// Bytes in a frame prefix: frame magic (4) + type tag (1) + payload length (4).
pub const FRAME_PREFIX_LEN: usize = 9;

/// Total on-wire length of a frame from its first [`FRAME_PREFIX_LEN`] bytes, using
/// its own explicit length field. Bounds the size before allocation; does not decode.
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

/// Decode a framed message, enforcing every structural bound. Never panics.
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
        MSG_INVENTORY => Message::InventoryTx(r.txids()?),
        MSG_REQUEST => Message::RequestTx(r.txids()?),
        MSG_TX => {
            let len = r.u32()? as usize;
            if len > MAX_TX_WIRE_BYTES {
                return Err(WireError::TxTooLarge);
            }
            Message::Transaction(r.take(len)?.to_vec())
        }
        MSG_NOT_FOUND => Message::TransactionNotFound(r.txids()?),
        MSG_REJECT => {
            let code_tag = r.take(1)?[0];
            let code = RejectCode::from_tag(code_tag).ok_or(WireError::BadRejectCode(code_tag))?;
            let rlen = r.u16()? as usize;
            if rlen > MAX_REJECT_REASON_LEN {
                return Err(WireError::BadReason);
            }
            let bytes = r.take(rlen)?;
            let reason = String::from_utf8(bytes.to_vec()).map_err(|_| WireError::BadReason)?;
            Message::RejectTransaction { code, reason }
        }
        MSG_ANNOUNCE => Message::Announcement(r.txid()?),
        other => return Err(WireError::UnknownMessageType(other)),
    };
    if !r.done() {
        return Err(WireError::TrailingBytes);
    }
    Ok(msg)
}

// ---------------------------------------------------------------------------
// Source (server side)
// ---------------------------------------------------------------------------

/// A read-only view a serving node exposes to the relay protocol: which relayable
/// transactions it holds, and how to fetch one. Implemented by
/// [`crate::econ_mempool::Mempool`].
pub trait TxSource {
    /// The transaction ids this node can serve (relay-eligible mempool entries).
    fn tx_inventory(&self) -> Vec<Txid>;
    /// The transaction for `txid`, if this node holds it.
    fn get_tx(&self, txid: &Txid) -> Option<Transaction>;
}

impl TxSource for Mempool {
    fn tx_inventory(&self) -> Vec<Txid> {
        self.pending_relay().txids
    }
    fn get_tx(&self, txid: &Txid) -> Option<Transaction> {
        self.get(txid).cloned()
    }
}

/// Answer one decoded request against a [`TxSource`]. Pure: no I/O, no mutation.
pub fn respond<S: TxSource>(source: &S, request: &Message) -> Message {
    match request {
        Message::InventoryTx(_) => Message::InventoryTx(source.tx_inventory()),
        Message::RequestTx(ids) => {
            for id in ids {
                if let Some(tx) = source.get_tx(id) {
                    return Message::Transaction(tx.serialize());
                }
            }
            Message::TransactionNotFound(ids.clone())
        }
        _ => Message::RejectTransaction {
            code: RejectCode::Unexpected,
            reason: "unexpected request".to_string(),
        },
    }
}

/// Encode-decode wrapper: decode `request_bytes`, [`respond`], re-encode.
pub fn respond_bytes<S: TxSource>(source: &S, request_bytes: &[u8]) -> Vec<u8> {
    match decode_message(request_bytes) {
        Ok(req) => encode_message(&respond(source, &req)),
        Err(_) => encode_message(&Message::RejectTransaction {
            code: RejectCode::Malformed,
            reason: "undecodable request".to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Relay errors & outcomes
// ---------------------------------------------------------------------------

/// A classified relay failure. Every class is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TxRelayError {
    /// A requested transaction was not held by the peer.
    MissingTransaction(Txid),
    /// The transaction payload was not a canonical transaction.
    MalformedPayload(BodyError),
    /// The transaction payload exceeded the size bound.
    Oversized,
    /// The transaction was rejected by mempool policy (fee/size/ancestor/descendant).
    PolicyRejection(MempoolError),
    /// The transaction was rejected by mempool admission (double-spend, authorization,
    /// economic validity, …).
    AdmissionRejection(MempoolError),
}

/// The identity under which a mempool rejection is remembered (H-3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RejectScope {
    /// True of every transaction sharing the `txid`: remembered by `txid`, and
    /// consulted before requesting by `txid`.
    Txid,
    /// Depends on the signature bytes: remembered by `wtxid` only, so it never
    /// suppresses another transaction with the same `txid`.
    Variant,
    /// Depends on mempool or chain state that changes: not remembered.
    Transient,
}

/// Classify a mempool rejection by what it is true of. Exhaustive on purpose: a new
/// [`MempoolError`] must be classified here, never defaulted into a `txid` cache.
pub fn reject_scope(reason: &MempoolError) -> RejectScope {
    match reason {
        // Coinbase-ness is decided by the inputs, which the id serialization
        // covers. Size: every signature is exactly 64 bytes, so all transactions
        // sharing a `txid` serialize to the same length, and the bound is fixed.
        MempoolError::IsCoinbase | MempoolError::Oversized { .. } => RejectScope::Txid,
        // Signature verification, and the canonical round trip of the full bytes.
        MempoolError::InvalidAuthorization | MempoolError::NonCanonical => RejectScope::Variant,
        // Spent, missing or immature inputs, fee floors, package limits and
        // capacity all change with the mempool and the chain.
        MempoolError::Duplicate
        | MempoolError::DoubleSpend { .. }
        | MempoolError::MissingInputs
        | MempoolError::InsufficientFee { .. }
        | MempoolError::TooManyAncestors { .. }
        | MempoolError::TooManyDescendants { .. }
        | MempoolError::EconomicallyInvalid(_)
        | MempoolError::ResourceLimit(_)
        | MempoolError::Cycle => RejectScope::Transient,
    }
}

/// The result of delivering a received transaction to the mempool.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RelayOutcome {
    /// Admitted; `relay` lists the transaction ids now eligible to announce (the
    /// transaction itself plus any orphans it promoted).
    Accepted { txid: Txid, relay: Vec<Txid> },
    /// Buffered as a mempool orphan; not relayed until a parent arrives.
    Orphan { txid: Txid },
    /// Already held; a harmless no-op.
    Duplicate { txid: Txid },
    /// Rejected by the mempool; cached so it is not re-requested or re-announced.
    Rejected { txid: Txid, reason: MempoolError },
}

// ---------------------------------------------------------------------------
// Relay state (client side)
// ---------------------------------------------------------------------------

/// Deterministic limits for the relay manager.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxRelayOpts {
    /// Maximum concurrent outstanding (in-flight) requests.
    pub max_inflight: usize,
    /// Ticks after which an in-flight request is considered timed out.
    pub request_timeout: u64,
    /// Maximum requests planned to a single peer per round.
    pub max_requests_per_peer: usize,
    /// Ticks a rejected transaction stays cached (not re-requested).
    pub rejected_ttl: u64,
    /// Maximum cached rejections (`txid` and `wtxid` entries together), and
    /// separately maximum cached confirmed transaction ids.
    pub max_cache: usize,
    /// Maximum tracked (txid → peers) availability entries.
    pub max_availability: usize,
}

impl Default for TxRelayOpts {
    fn default() -> TxRelayOpts {
        TxRelayOpts {
            max_inflight: 64,
            request_timeout: 30,
            max_requests_per_peer: 64,
            rejected_ttl: 600,
            max_cache: 100_000,
            max_availability: 200_000,
        }
    }
}

impl TxRelayOpts {
    /// Small bounds for tests.
    pub fn testing() -> TxRelayOpts {
        TxRelayOpts {
            max_inflight: 4,
            request_timeout: 5,
            max_requests_per_peer: 8,
            rejected_ttl: 10,
            max_cache: 1024,
            max_availability: 1024,
        }
    }
}

/// A remembered rejection: when it expires, its insertion order (eviction tie-break)
/// and the reason, returned again when the same identity is delivered again.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Rejection {
    expires: u64,
    seq: u64,
    reason: MempoolError,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Inflight {
    peer: PeerId,
    deadline: u64,
}

/// A request the manager decided to issue.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PlannedTxRequest {
    /// Peer to ask.
    pub peer: PeerId,
    /// Transaction id to request.
    pub txid: Txid,
}

/// The transaction-relay manager: deduplicates, bounds outstanding requests, times out
/// and retries against other peers, and caches recently-rejected and confirmed ids so
/// they are never re-requested. It never validates transactions itself — accepted ones
/// are submitted to [`Mempool::admit`], which is the sole authority.
#[derive(Debug)]
pub struct TxRelayState {
    opts: TxRelayOpts,
    tick: u64,
    inflight: BTreeMap<Txid, Inflight>,
    availability: BTreeMap<Txid, BTreeSet<PeerId>>,
    failed: BTreeMap<Txid, BTreeSet<PeerId>>,
    /// Rejections true of every transaction with the `txid` ([`RejectScope::Txid`]).
    rejected: BTreeMap<Txid, Rejection>,
    /// Rejections of one exact transaction, by `wtxid` ([`RejectScope::Variant`]).
    rejected_variants: BTreeMap<[u8; 32], Rejection>,
    /// Insertion counter for rejections: oldest-first eviction among equal expiries.
    next_seq: u64,
    /// Recently-confirmed transaction ids (do not re-request), with expiry ticks.
    confirmed: BTreeMap<Txid, u64>,
}

impl TxRelayState {
    /// A new relay manager.
    pub fn new(opts: TxRelayOpts) -> TxRelayState {
        TxRelayState {
            opts,
            tick: 0,
            inflight: BTreeMap::new(),
            availability: BTreeMap::new(),
            failed: BTreeMap::new(),
            rejected: BTreeMap::new(),
            rejected_variants: BTreeMap::new(),
            next_seq: 0,
            confirmed: BTreeMap::new(),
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
    /// Whether a transaction is currently being requested.
    pub fn is_downloading(&self, txid: &Txid) -> bool {
        self.inflight.contains_key(txid)
    }
    /// Whether every transaction with this id was recently rejected: only a
    /// [`RejectScope::Txid`] rejection counts. A bad signature never does.
    pub fn is_recently_rejected(&self, txid: &Txid) -> bool {
        self.rejected
            .get(txid)
            .is_some_and(|r| r.expires >= self.tick)
    }

    /// Whether this exact transaction (by `wtxid`) was recently rejected.
    pub fn is_variant_rejected(&self, wtxid: &[u8; 32]) -> bool {
        self.rejected_variants
            .get(wtxid)
            .is_some_and(|r| r.expires >= self.tick)
    }

    /// The live rejection that already decides `tx`, if any.
    fn known_rejection(&self, txid: &Txid, wtxid: &[u8; 32]) -> Option<MempoolError> {
        let live = |r: &Rejection| r.expires >= self.tick;
        self.rejected
            .get(txid)
            .filter(|r| live(r))
            .or_else(|| self.rejected_variants.get(wtxid).filter(|r| live(r)))
            .map(|r| r.reason.clone())
    }

    /// Record that `peer` can serve `txid`. Bounded by `max_availability`.
    pub fn note_available(&mut self, peer: PeerId, txid: Txid) {
        if self.availability.len() >= self.opts.max_availability
            && !self.availability.contains_key(&txid)
        {
            return;
        }
        self.availability.entry(txid).or_default().insert(peer);
    }

    /// Record that transactions were confirmed on-chain (do not re-request them).
    pub fn note_confirmed(&mut self, txids: &[Txid]) {
        for t in txids {
            self.confirmed
                .insert(*t, self.tick.saturating_add(self.opts.rejected_ttl));
            self.availability.remove(t);
            self.inflight.remove(t);
        }
        self.bound_caches();
    }

    /// Remember a rejection under the identity it is true of ([`reject_scope`]).
    /// The advertisement is dropped either way, so it is not re-requested until a
    /// peer advertises it again.
    fn record_rejected(&mut self, txid: Txid, wtxid: [u8; 32], reason: MempoolError) {
        self.availability.remove(&txid);
        let entry = Rejection {
            expires: self.tick.saturating_add(self.opts.rejected_ttl),
            seq: self.next_seq,
            reason: reason.clone(),
        };
        match reject_scope(&reason) {
            RejectScope::Txid => {
                self.rejected.insert(txid, entry);
            }
            RejectScope::Variant => {
                self.rejected_variants.insert(wtxid, entry);
            }
            RejectScope::Transient => return,
        }
        self.next_seq = self.next_seq.wrapping_add(1);
        self.bound_caches();
    }

    fn bound_caches(&mut self) {
        // One bound for both rejection maps; evict the oldest entry overall.
        let key = |r: &Rejection| (r.expires, r.seq);
        while self.rejected.len() + self.rejected_variants.len() > self.opts.max_cache {
            let a = self.rejected.iter().min_by_key(|(_, r)| key(r));
            let b = self.rejected_variants.iter().min_by_key(|(_, r)| key(r));
            match (a, b) {
                (Some((ka, ra)), Some((_, rb))) if key(ra) <= key(rb) => {
                    let k = *ka;
                    self.rejected.remove(&k);
                }
                (_, Some((kb, _))) => {
                    let k = *kb;
                    self.rejected_variants.remove(&k);
                }
                (Some((ka, _)), None) => {
                    let k = *ka;
                    self.rejected.remove(&k);
                }
                (None, None) => break,
            }
        }
        while self.confirmed.len() > self.opts.max_cache {
            if let Some((k, _)) = self
                .confirmed
                .iter()
                .min_by_key(|(_, v)| **v)
                .map(|(k, v)| (*k, *v))
            {
                self.confirmed.remove(&k);
            } else {
                break;
            }
        }
    }

    fn requestable(&self, mempool: &Mempool, txid: &Txid) -> bool {
        !mempool.contains(txid)
            && !mempool.contains_orphan(txid)
            && !self.inflight.contains_key(txid)
            && !self.is_recently_rejected(txid)
            && !self.confirmed.contains_key(txid)
    }

    /// Plan up to `max` requests to one peer: transaction ids it advertised that are
    /// requestable and that it has not already failed. Registers each in-flight.
    pub fn plan_for_peer(
        &mut self,
        mempool: &Mempool,
        peer: PeerId,
        max: usize,
    ) -> Vec<PlannedTxRequest> {
        let mut plan = Vec::new();
        if self.inflight.len() >= self.opts.max_inflight {
            return plan;
        }
        let mut candidates: Vec<Txid> = self
            .availability
            .iter()
            .filter(|(_, peers)| peers.contains(&peer))
            .map(|(t, _)| *t)
            .filter(|t| self.requestable(mempool, t))
            .filter(|t| {
                self.failed
                    .get(t)
                    .map(|f| !f.contains(&peer))
                    .unwrap_or(true)
            })
            .collect();
        candidates.sort_unstable();
        for txid in candidates {
            if plan.len() >= max || self.inflight.len() >= self.opts.max_inflight {
                break;
            }
            self.inflight.insert(
                txid,
                Inflight {
                    peer,
                    deadline: self.tick + self.opts.request_timeout,
                },
            );
            plan.push(PlannedTxRequest { peer, txid });
        }
        plan
    }

    /// Submit a received transaction to the mempool. The relay layer performs no
    /// validation of its own — [`Mempool::admit`] is the sole authority. Clears the
    /// in-flight entry, and caches a rejected transaction so it is not re-requested.
    pub fn deliver(&mut self, mempool: &mut Mempool, tx: Transaction) -> RelayOutcome {
        let txid = tx.txid();
        let wtxid = tx.wtxid();
        self.clear_pending(&txid);
        if mempool.contains(&txid) {
            return RelayOutcome::Duplicate { txid };
        }
        // Already decided: the same exact transaction, or a rejection true of
        // every transaction with this id. Not judged again.
        if let Some(reason) = self.known_rejection(&txid, &wtxid) {
            return RelayOutcome::Rejected { txid, reason };
        }
        match mempool.admit(tx) {
            Ok(TxAdmissionResult::Accepted {
                txid, mut promoted, ..
            }) => {
                let mut relay = Vec::with_capacity(promoted.len() + 1);
                relay.push(txid);
                relay.append(&mut promoted);
                RelayOutcome::Accepted { txid, relay }
            }
            Ok(TxAdmissionResult::Orphan { txid, .. }) => RelayOutcome::Orphan { txid },
            Err(MempoolError::Duplicate) => RelayOutcome::Duplicate { txid },
            Err(reason) => {
                self.record_rejected(txid, wtxid, reason.clone());
                RelayOutcome::Rejected { txid, reason }
            }
        }
    }

    /// A requested transaction the peer reported it does not have.
    pub fn on_not_found(&mut self, txid: &Txid) -> TxRelayError {
        if let Some(f) = self.inflight.remove(txid) {
            self.failed.entry(*txid).or_default().insert(f.peer);
        }
        TxRelayError::MissingTransaction(*txid)
    }

    /// Advance the clock to `now` and expire overdue in-flight requests (marking their
    /// peers failed so a retry uses another peer). Returns the expired ids.
    /// Expired rejections are dropped here too.
    pub fn on_tick(&mut self, now: u64) -> Vec<Txid> {
        self.tick = now;
        self.rejected.retain(|_, r| r.expires >= now);
        self.rejected_variants.retain(|_, r| r.expires >= now);
        let expired: Vec<(Txid, PeerId)> = self
            .inflight
            .iter()
            .filter(|(_, f)| f.deadline <= now)
            .map(|(t, f)| (*t, f.peer))
            .collect();
        for (txid, peer) in &expired {
            self.inflight.remove(txid);
            self.failed.entry(*txid).or_default().insert(*peer);
        }
        expired.into_iter().map(|(t, _)| t).collect()
    }

    /// Cancel any in-flight request for `txid`.
    pub fn cancel(&mut self, txid: &Txid) {
        self.inflight.remove(txid);
    }

    /// Mark `peer` unable to serve `txid` (retry from another peer).
    pub fn mark_failed(&mut self, txid: Txid, peer: PeerId) {
        self.failed.entry(txid).or_default().insert(peer);
    }

    /// Drop a disconnected peer: remove it from availability, cancel its in-flight
    /// requests, and forget its failures. Returns the cancelled ids.
    pub fn on_disconnect(&mut self, peer: PeerId) -> Vec<Txid> {
        let cancelled: Vec<Txid> = self
            .inflight
            .iter()
            .filter(|(_, f)| f.peer == peer)
            .map(|(t, _)| *t)
            .collect();
        for t in &cancelled {
            self.inflight.remove(t);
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

    fn clear_pending(&mut self, txid: &Txid) {
        self.inflight.remove(txid);
        self.failed.remove(txid);
    }
}

// ---------------------------------------------------------------------------
// In-process relay driver (mirrors body_p2p::sync_bodies_in_process)
// ---------------------------------------------------------------------------

/// Pull relayable transactions from a single `source` into `local` through the wire
/// codec, driving `state`. Returns the transaction ids accepted (eligible for onward
/// announcement). Deterministic. `local` is admitted-to in place; the relay layer never
/// validates beyond [`Mempool::admit`].
pub fn pull_from_source_in_process<S: TxSource>(
    local: &mut Mempool,
    state: &mut TxRelayState,
    source: &S,
    peer: PeerId,
    max_requests_per_peer: usize,
) -> Vec<Txid> {
    let transport = |req: &[u8]| respond_bytes(source, req);
    let mut accepted = Vec::new();

    // Learn the source's inventory.
    if let Ok(Message::InventoryTx(ids)) = decode_message(&transport(&encode_message(
        &Message::InventoryTx(Vec::new()),
    ))) {
        for id in ids {
            state.note_available(peer, id);
        }
    }

    loop {
        let plan = state.plan_for_peer(local, peer, max_requests_per_peer);
        if plan.is_empty() {
            break;
        }
        let mut progressed = false;
        for req in plan {
            let resp = transport(&encode_message(&Message::RequestTx(vec![req.txid])));
            match decode_message(&resp) {
                Ok(Message::Transaction(bytes)) => match Transaction::deserialize(&bytes) {
                    Ok(tx) if tx.txid() == req.txid => match state.deliver(local, tx) {
                        RelayOutcome::Accepted { mut relay, .. } => {
                            accepted.append(&mut relay);
                            progressed = true;
                        }
                        RelayOutcome::Orphan { .. } => {
                            progressed = true;
                        }
                        _ => {}
                    },
                    _ => {
                        state.cancel(&req.txid);
                    }
                },
                Ok(Message::TransactionNotFound(_)) => {
                    state.on_not_found(&req.txid);
                }
                _ => {
                    state.cancel(&req.txid);
                }
            }
        }
        if !progressed {
            break;
        }
    }
    accepted.sort_unstable();
    accepted.dedup();
    accepted
}

#[cfg(test)]
mod tests {
    include!("tx_p2p_tests.rs");
}
