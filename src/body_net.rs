//! Real TCP transport for the Phase-110 block-body protocol (Phase 111).
//! **Transport integration only** — it moves the *existing* body-exchange frames over
//! sockets and adds nothing to consensus, framing, the Phase-110 message encoding, or
//! the download/validation algorithm.
//!
//! # What this is
//!
//! It binds [`crate::body_p2p`] to the same real-socket machinery the frozen header
//! network uses ([`crate::frozen_net`]), **reusing** without duplicating:
//! - [`crate::body_p2p::BodyDownloader`] — dedup, in-flight bounds, timeouts, retries,
//!   orphan buffering;
//! - [`crate::body_p2p::deliver`](crate::body_p2p::BodyDownloader::deliver) →
//!   [`crate::econ_chain::EconomicChain::add_body`] — the sole persistence/activation
//!   path (economics, including any Phase-107 reorg, happens there, never here);
//! - [`crate::body_p2p::encode_message`] / `decode_message` — the frozen wire format;
//! - the frame framing, connection caps, read/write timeouts, and shutdown behavior of
//!   [`crate::frozen_net`] (via [`crate::frozen_net::NetLimits`]).
//!
//! # Multiplexing
//!
//! Body frames carry their own frame magic (`VBP1`), distinct from header frames
//! (`VFP1`). [`BodyNetService`] serves **both families on one connection**: it peeks a
//! frame's magic and routes header frames to the frozen responder
//! ([`crate::frozen_p2p::respond_bytes`]) and body frames to the body responder
//! ([`crate::body_p2p::respond`]). Existing header-network behavior is unchanged, and a
//! header-only peer that does not speak the body family is **not** treated as
//! malicious — it simply closes body frames, which the client classifies as
//! `UnsupportedCapability`.
//!
//! # Capability
//!
//! A client discovers body support by sending an inventory request: a peer that
//! answers with `InventoryBodies` is body-capable; one that closes the (body-magic)
//! frame is header-only (benign).

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::block_body::MAX_BLOCK_BODY_BYTES;
use crate::block_validation::header_pow_hash;
use crate::body_p2p::{
    BodyDownloader, BodyNetError, BodySyncReport, DeliverOutcome, DownloadOpts, FRAME_PREFIX_LEN,
    MAX_HASHES_PER_MSG, Message, PeerId, RejectCode, WireError, decode_message, encode_message,
    frame_total_len,
};
use crate::econ_chain::{EconomicChain, HeaderId};
use crate::frozen_net::NetLimits;
use crate::frozen_p2p::FrozenIdentity;
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::net_hardening::{
    ConnectionGuard, InboundDeadlines, Offence, SharedHardening, release_connection,
};

/// The frozen-header protocol frame magic (`VFP1`).
const FROZEN_MAGIC: [u8; 4] = *b"VFP1";
/// The body-protocol frame magic (`VBP1`).
const BODY_MAGIC: [u8; 4] = *b"VBP1";

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// A body-transport failure. Consensus/validation outcomes are surfaced through
/// [`BodyNetEvent`]/[`BodyNetError`]; this type covers the socket and session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BodyTransportError {
    /// The peer does not support the block-body family (header-only; benign).
    UnsupportedCapability,
    /// A frame failed to decode structurally.
    MalformedFrame(WireError),
    /// A frame declared a length beyond the size bound (never allocated).
    OversizedFrame,
    /// A frame ended before it was complete (partial frame / mid-frame EOF).
    PartialFrame,
    /// A read or write exceeded the configured timeout.
    Timeout,
    /// The peer closed the connection.
    Disconnected,
    /// A response did not correspond to the outstanding request.
    RequestMismatch,
    /// A duplicate response arrived for an already-answered request.
    DuplicateResponse,
    /// A requested body was not held by the peer.
    MissingBody(HeaderId),
    /// A body was delivered for a header this node does not know.
    MissingHeader(HeaderId),
    /// A delivered body failed Phase-110 validation.
    ValidationRejected(BodyNetError),
    /// A storage failure while persisting.
    Storage(String),
    /// Economic activation rejected the body.
    EconomicActivationFailed(String),
    /// The service is shutting down; the request was cancelled.
    ShutdownCancelled,
    /// The connection was refused by the server's connection cap.
    ConnectionLimit,
    /// A connection could not be established.
    Connect(String),
    /// A generic socket I/O error.
    Io(String),
}

impl core::fmt::Display for BodyTransportError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for BodyTransportError {}

fn map_io(e: std::io::Error) -> BodyTransportError {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::BrokenPipe => BodyTransportError::Disconnected,
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
            BodyTransportError::Timeout
        }
        _ => BodyTransportError::Io(e.to_string()),
    }
}

fn map_wire(e: WireError) -> BodyTransportError {
    match e {
        WireError::Oversized => BodyTransportError::OversizedFrame,
        WireError::BadFrameMagic => BodyTransportError::MalformedFrame(e),
        WireError::Truncated => BodyTransportError::PartialFrame,
        other => BodyTransportError::MalformedFrame(other),
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Configuration for the body transport. Reuses [`NetLimits`] (timeouts, connection
/// caps, per-frame and per-connection bounds) and the Phase-110 [`DownloadOpts`].
#[derive(Clone, Copy, Debug)]
pub struct BodyNetConfig {
    /// Socket-level limits (shared with the frozen header transport).
    pub net: NetLimits,
    /// Phase-110 download-manager bounds (in-flight, timeout, orphans, …).
    pub download: DownloadOpts,
    /// Maximum requests planned to a single peer per round.
    pub max_requests_per_peer: usize,
    /// Maximum body identities advertised in one inventory response (bounded policy).
    pub max_advertised: usize,
    /// Maximum orchestrator retry rounds across the peer set.
    pub max_rounds: usize,
}

impl Default for BodyNetConfig {
    fn default() -> BodyNetConfig {
        BodyNetConfig {
            net: NetLimits::default(),
            download: DownloadOpts::default(),
            max_requests_per_peer: 64,
            max_advertised: MAX_HASHES_PER_MSG,
            max_rounds: 8,
        }
    }
}

impl BodyNetConfig {
    /// Short timeouts / small bounds for tests.
    pub fn testing() -> BodyNetConfig {
        BodyNetConfig {
            net: NetLimits {
                connect_timeout: Duration::from_secs(3),
                io_timeout: Duration::from_secs(5),
                ..NetLimits::testing()
            },
            download: DownloadOpts::testing(),
            max_requests_per_peer: 8,
            max_advertised: MAX_HASHES_PER_MSG,
            max_rounds: 8,
        }
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// A structured, bounded internal event. Carries no private-key or wallet data.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BodyNetEvent {
    /// A peer answered the body inventory request (supports the body family).
    PeerBodyCapable { peer: PeerId },
    /// An inventory of `count` body identities was received.
    InventoryReceived { peer: PeerId, count: usize },
    /// A body was requested from a peer.
    BodyRequested { peer: PeerId, hash: HeaderId },
    /// A body was received from a peer.
    BodyReceived { peer: PeerId, hash: HeaderId },
    /// A body passed validation and was accepted by the coordinator.
    BodyAccepted { hash: HeaderId },
    /// A body was rejected (validation or peer refusal).
    BodyRejected { hash: HeaderId, reason: String },
    /// A peer reported it did not have a requested body.
    BodyNotFound { peer: PeerId, hash: HeaderId },
    /// A request timed out.
    RequestTimedOut { peer: PeerId, hash: HeaderId },
    /// A request was retried against another peer.
    RequestRetried { peer: PeerId, hash: HeaderId },
    /// A peer session ended.
    PeerDisconnected { peer: PeerId },
    /// The economic chain advanced to `height`.
    EconomicAdvanced { height: u64 },
    /// An automatic reorganization moved the economic tip to `height`.
    ReorganizationTriggered { height: u64 },
}

/// A sink for [`BodyNetEvent`]s.
pub type EventSink<'a> = dyn FnMut(BodyNetEvent) + 'a;

fn emit(sink: &mut Option<&mut EventSink>, ev: BodyNetEvent) {
    if let Some(s) = sink {
        s(ev);
    }
}

// ---------------------------------------------------------------------------
// Frame I/O (reuses the frozen framing shape; bounds length before allocation)
// ---------------------------------------------------------------------------

fn write_frame(w: &mut impl Write, frame: &[u8]) -> Result<(), BodyTransportError> {
    w.write_all(frame).map_err(map_io)?;
    w.flush().map_err(map_io)
}

/// Read exactly one body frame, using the frame's own explicit length field. Bounds
/// the declared length **before** allocating.
fn read_body_frame(r: &mut impl Read, max: usize) -> Result<Vec<u8>, BodyTransportError> {
    let mut prefix = [0u8; FRAME_PREFIX_LEN];
    r.read_exact(&mut prefix).map_err(map_io)?;
    let total = frame_total_len(&prefix).map_err(map_wire)?;
    if total > max {
        return Err(BodyTransportError::OversizedFrame);
    }
    let mut frame = vec![0u8; total];
    frame[..FRAME_PREFIX_LEN].copy_from_slice(&prefix);
    r.read_exact(&mut frame[FRAME_PREFIX_LEN..])
        .map_err(map_io)?;
    Ok(frame)
}

/// The message family a frame belongs to (by frame magic).
enum Family {
    Header,
    Body,
}

/// Read exactly one frame of **either** family, dispatching by frame magic. Bounds
/// the length before allocating; an unknown magic is a malformed frame.
fn read_dispatch_frame(
    r: &mut impl Read,
    max: usize,
) -> Result<(Family, Vec<u8>), BodyTransportError> {
    let mut prefix = [0u8; FRAME_PREFIX_LEN];
    r.read_exact(&mut prefix).map_err(map_io)?;
    let (family, total) = if prefix[0..4] == FROZEN_MAGIC {
        // The frozen header protocol has its own (distinct) WireError type; map its
        // length errors coarsely to the transport error classes.
        let t = crate::frozen_p2p::frame_total_len(&prefix).map_err(|e| match e {
            crate::frozen_p2p::WireError::Oversized => BodyTransportError::OversizedFrame,
            crate::frozen_p2p::WireError::BadFrameMagic => {
                BodyTransportError::MalformedFrame(WireError::BadFrameMagic)
            }
            _ => BodyTransportError::PartialFrame,
        })?;
        (Family::Header, t)
    } else if prefix[0..4] == BODY_MAGIC {
        (Family::Body, frame_total_len(&prefix).map_err(map_wire)?)
    } else {
        return Err(BodyTransportError::MalformedFrame(WireError::BadFrameMagic));
    };
    if total > max {
        return Err(BodyTransportError::OversizedFrame);
    }
    let mut frame = vec![0u8; total];
    frame[..FRAME_PREFIX_LEN].copy_from_slice(&prefix);
    r.read_exact(&mut frame[FRAME_PREFIX_LEN..])
        .map_err(map_io)?;
    Ok((family, frame))
}

fn body_rpc_once(
    stream: &mut TcpStream,
    req: &[u8],
    net: &NetLimits,
) -> Result<Vec<u8>, BodyTransportError> {
    write_frame(stream, req)?;
    read_body_frame(stream, net.max_frame_bytes)
}

// ---------------------------------------------------------------------------
// Client — drive the Phase-110 BodyDownloader over sockets
// ---------------------------------------------------------------------------

struct PeerOutcome {
    delivered: usize,
    reorged: bool,
    not_found: usize,
}

/// Synchronize bodies from a single peer over one TCP connection, driving the shared
/// [`BodyDownloader`]. Discovers capability, requests missing bodies this peer
/// advertised, and delivers each through the Phase-110 path (never bypassing the
/// downloader or the coordinator). The peer's in-flight requests are released on exit.
fn sync_bodies_with_peer(
    peer: PeerId,
    addr: SocketAddr,
    local: &mut EconomicChain,
    dl: &mut BodyDownloader,
    cfg: &BodyNetConfig,
    sink: &mut Option<&mut EventSink>,
) -> Result<PeerOutcome, BodyTransportError> {
    let mut stream = TcpStream::connect_timeout(&addr, cfg.net.connect_timeout)
        .map_err(|e| BodyTransportError::Connect(e.to_string()))?;
    stream
        .set_read_timeout(Some(cfg.net.io_timeout))
        .map_err(map_io)?;
    stream
        .set_write_timeout(Some(cfg.net.io_timeout))
        .map_err(map_io)?;
    let _ = stream.set_nodelay(true);

    let magic = local.network_magic();
    let pow = local.pow_params();

    let result = {
        let mut run = || -> Result<PeerOutcome, BodyTransportError> {
            // Capability: an inventory request. A body-capable peer answers with an
            // inventory; a header-only peer closes the (body-magic) frame.
            let inv_resp = body_rpc_once(
                &mut stream,
                &encode_message(&Message::InventoryBodies(Vec::new())),
                &cfg.net,
            )
            .map_err(|e| match e {
                // A header-only peer rejects the VBP1 frame at framing → treat as
                // "no body support", not malicious.
                BodyTransportError::Disconnected
                | BodyTransportError::MalformedFrame(_)
                | BodyTransportError::PartialFrame => BodyTransportError::UnsupportedCapability,
                other => other,
            })?;
            let inv = match decode_message(&inv_resp).map_err(map_wire)? {
                Message::InventoryBodies(hs) => hs,
                Message::RejectBody { .. } => {
                    return Err(BodyTransportError::UnsupportedCapability);
                }
                _ => return Err(BodyTransportError::RequestMismatch),
            };
            emit(sink, BodyNetEvent::PeerBodyCapable { peer });
            emit(
                sink,
                BodyNetEvent::InventoryReceived {
                    peer,
                    count: inv.len(),
                },
            );
            for h in inv {
                dl.note_available(peer, h);
            }

            let mut out = PeerOutcome {
                delivered: 0,
                reorged: false,
                not_found: 0,
            };
            loop {
                let plan = dl.plan_for_peer(local, peer, cfg.max_requests_per_peer);
                if plan.is_empty() {
                    break;
                }
                let mut progressed = false;
                for hash in plan {
                    emit(sink, BodyNetEvent::BodyRequested { peer, hash });
                    let resp = body_rpc_once(
                        &mut stream,
                        &encode_message(&Message::RequestBodies(vec![hash])),
                        &cfg.net,
                    )
                    .inspect_err(|_| {
                        // A socket failure mid-request: this request is no longer in
                        // flight; the timeout/disconnect propagates to the caller.
                        emit(sink, BodyNetEvent::RequestTimedOut { peer, hash });
                    })?;
                    match decode_message(&resp).map_err(map_wire)? {
                        Message::BlockBody { header, body } => {
                            // Bind the response to the request: the delivered header's
                            // identity must equal the hash we asked for.
                            let got = header_pow_hash(magic, &header, &pow);
                            if got != hash {
                                dl.cancel(&hash);
                                return Err(BodyTransportError::RequestMismatch);
                            }
                            emit(sink, BodyNetEvent::BodyReceived { peer, hash });
                            match dl.deliver(local, &header, &body) {
                                Ok(DeliverOutcome::Advanced { new_height }) => {
                                    out.delivered += 1;
                                    progressed = true;
                                    emit(sink, BodyNetEvent::BodyAccepted { hash });
                                    emit(
                                        sink,
                                        BodyNetEvent::EconomicAdvanced { height: new_height },
                                    );
                                }
                                Ok(DeliverOutcome::Reorged { new_height }) => {
                                    out.delivered += 1;
                                    out.reorged = true;
                                    progressed = true;
                                    emit(sink, BodyNetEvent::BodyAccepted { hash });
                                    emit(
                                        sink,
                                        BodyNetEvent::ReorganizationTriggered {
                                            height: new_height,
                                        },
                                    );
                                }
                                Ok(DeliverOutcome::Stored | DeliverOutcome::Orphan) => {
                                    out.delivered += 1;
                                    progressed = true;
                                    emit(sink, BodyNetEvent::BodyAccepted { hash });
                                }
                                Ok(DeliverOutcome::Duplicate) => {}
                                Err(e) => {
                                    // A bad body from this peer: do not re-request it from
                                    // the same peer (another peer may still serve it).
                                    dl.mark_failed(hash, peer);
                                    emit(
                                        sink,
                                        BodyNetEvent::BodyRejected {
                                            hash,
                                            reason: format!("{e:?}"),
                                        },
                                    );
                                }
                            }
                        }
                        Message::BodyNotFound(_) => {
                            dl.on_not_found(&hash);
                            out.not_found += 1;
                            emit(sink, BodyNetEvent::BodyNotFound { peer, hash });
                        }
                        Message::RejectBody { .. } => {
                            dl.cancel(&hash);
                            emit(
                                sink,
                                BodyNetEvent::BodyRejected {
                                    hash,
                                    reason: "peer reject".into(),
                                },
                            );
                        }
                        _ => {
                            dl.cancel(&hash);
                            return Err(BodyTransportError::RequestMismatch);
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }
            Ok(out)
        };
        run()
    };
    let _ = stream.shutdown(Shutdown::Both);
    // Release this peer's in-flight requests so a disconnect never strands them; the
    // next round re-fetches its inventory.
    dl.on_disconnect(peer);
    emit(sink, BodyNetEvent::PeerDisconnected { peer });
    result
}

/// Synchronize bodies of `local` from a set of peers over real sockets, driving the
/// Phase-110 [`BodyDownloader`] and delivering through
/// [`EconomicChain::add_body`] (which persists and activates; a heavier complete
/// branch reorganizes automatically). Retries across peers for up to
/// `cfg.max_rounds`. Header-only peers are skipped benignly.
pub fn sync_bodies_from_peers(
    local: &mut EconomicChain,
    peers: &[(PeerId, SocketAddr)],
    cfg: &BodyNetConfig,
    mut sink: Option<&mut EventSink>,
) -> BodySyncReport {
    let mut dl = BodyDownloader::for_chain(local, cfg.download);
    let mut report = BodySyncReport {
        delivered: 0,
        advanced_to: local.economic_tip().height,
        reorged: false,
        not_found: 0,
    };
    for _round in 0..cfg.max_rounds {
        let before_tip = local.economic_tip().hash;
        let before_h = local.economic_tip().height;
        let mut progressed = false;
        for (pid, addr) in peers {
            match sync_bodies_with_peer(*pid, *addr, local, &mut dl, cfg, &mut sink) {
                Ok(o) => {
                    report.delivered += o.delivered;
                    report.not_found += o.not_found;
                    report.reorged = report.reorged || o.reorged;
                    if o.delivered > 0 {
                        progressed = true;
                    }
                }
                // A header-only peer or a transport error with one peer: try the next.
                Err(_) => {}
            }
        }
        let after = local.economic_tip();
        if !progressed && after.hash == before_tip && after.height == before_h {
            break;
        }
    }
    report.advanced_to = local.economic_tip().height;
    report
}

// ---------------------------------------------------------------------------
// Block push inbox (Phase 127 C-1a, P2P-2)
// ---------------------------------------------------------------------------

/// Bounds on blocks a server accepts from the clients that dial it. Blocks cost a
/// memory-hard hash to judge, so these are deliberately small.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BlockPushLimits {
    /// Blocks held for the node at once, across every connection.
    pub max_blocks: usize,
    /// Header and body bytes held for the node at once, across every connection.
    pub max_bytes: usize,
    /// Announcements answered on one connection; later ones are declined.
    pub max_announcements_per_conn: usize,
    /// Per-address request allowance one announcement costs, when hardened.
    pub announce_cost: u64,
}

impl Default for BlockPushLimits {
    fn default() -> BlockPushLimits {
        BlockPushLimits {
            max_blocks: 8,
            max_bytes: 8 * 1024 * 1024,
            max_announcements_per_conn: 64,
            announce_cost: 4,
        }
    }
}

/// A block a client delivered after announcing it. **Received — not validated,
/// not accepted, not relayable.** `claimed` is the identity the client announced,
/// untrusted: the node recomputes the real one before anything is stored.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PushedBlock {
    /// The identity the client announced (untrusted).
    pub claimed: HeaderId,
    /// The canonical header bytes as delivered.
    pub header: [u8; HEADER_LEN],
    /// The serialized body as delivered.
    pub body: Vec<u8>,
    /// The address it came from, so an invalid block can be scored.
    pub source: std::net::IpAddr,
}

impl PushedBlock {
    fn size(&self) -> usize {
        HEADER_LEN + self.body.len()
    }
}

/// Why [`BlockInbox::try_push`] refused a block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlockPushRefused {
    /// A block with the same announced identity is already waiting.
    AlreadyQueued,
    /// Another would exceed the block or byte bound.
    Full,
}

#[derive(Default)]
struct BlockInboxState {
    queue: std::collections::VecDeque<PushedBlock>,
    ids: std::collections::BTreeSet<HeaderId>,
    bytes: usize,
}

/// The bounded hand-off between the block listener's connection threads and the
/// node that owns the chain. One inbox is shared by every connection, so no
/// number of simultaneous connections can hold more than its bounds. The
/// listener only ever **queues**; validation stays on the node's thread.
pub struct BlockInbox {
    limits: BlockPushLimits,
    state: std::sync::Mutex<BlockInboxState>,
}

impl BlockInbox {
    /// An empty inbox with these bounds.
    pub fn new(limits: BlockPushLimits) -> BlockInbox {
        BlockInbox {
            limits,
            state: std::sync::Mutex::new(BlockInboxState::default()),
        }
    }

    /// The bounds it enforces.
    pub fn limits(&self) -> BlockPushLimits {
        self.limits
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BlockInboxState> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Whether a block announced as `id` is waiting for the node.
    pub fn contains(&self, id: &HeaderId) -> bool {
        self.lock().ids.contains(id)
    }

    /// Blocks waiting, and their total bytes.
    pub fn depth(&self) -> (usize, usize) {
        let s = self.lock();
        (s.queue.len(), s.bytes)
    }

    /// Whether one more block of `bytes` would fit.
    pub fn has_room(&self, bytes: usize) -> bool {
        let s = self.lock();
        s.queue.len() < self.limits.max_blocks
            && s.bytes.saturating_add(bytes) <= self.limits.max_bytes
    }

    /// Queue a delivered block. Refused, without side effects, when a block with
    /// the same announced identity is waiting or either bound would be exceeded.
    pub fn try_push(&self, item: PushedBlock) -> Result<(), BlockPushRefused> {
        let size = item.size();
        let mut s = self.lock();
        if s.ids.contains(&item.claimed) {
            return Err(BlockPushRefused::AlreadyQueued);
        }
        if s.queue.len() >= self.limits.max_blocks
            || s.bytes.saturating_add(size) > self.limits.max_bytes
        {
            return Err(BlockPushRefused::Full);
        }
        s.bytes += size;
        s.ids.insert(item.claimed);
        s.queue.push_back(item);
        Ok(())
    }

    /// Take up to `max` waiting blocks, oldest first — so a parent delivered
    /// before its child is judged before it.
    pub fn drain(&self, max: usize) -> Vec<PushedBlock> {
        let mut s = self.lock();
        let n = max.min(s.queue.len());
        let out: Vec<PushedBlock> = s.queue.drain(..n).collect();
        for b in &out {
            s.bytes -= b.size();
            s.ids.remove(&b.claimed);
        }
        out
    }
}

/// Per-connection block-push state: what this client was asked to deliver.
#[derive(Default)]
struct BlockPushSession {
    awaiting: Option<HeaderId>,
    announcements: usize,
}

/// Whether the served chain already knows `id`, and whether it knows `parent`.
/// A read of the chain's own index: no hash is computed and nothing changes.
/// `None` when the chain is unavailable.
fn chain_knows(
    econ: &dyn ChainSource,
    id: &HeaderId,
    parent: Option<&HeaderId>,
) -> Option<(bool, bool)> {
    let facts = econ.with_chain(&mut |c: &EconomicChain| {
        vec![
            u8::from(c.block_status(id).is_some()),
            u8::from(parent.is_none_or(|p| c.block_status(p).is_some())),
        ]
    })?;
    Some((facts[0] == 1, facts[1] == 1))
}

/// Answer a client-originated `BodyAnnouncement` or `BlockBody` (C-1a, P2P-2), or
/// return `None` to leave the frame to the unchanged responder. Only existing
/// message types are sent back, and only cheap checks run here: no proof-of-work
/// hash, no validation, no chain mutation. `Some(None)` means the chain is
/// unavailable and the connection should close, as the responder would.
fn block_push_respond(
    msg: &Message,
    econ: &dyn ChainSource,
    inbox: &BlockInbox,
    session: &mut BlockPushSession,
    source: std::net::IpAddr,
    guard: Option<&ConnectionGuard>,
) -> Option<Option<Message>> {
    match msg {
        Message::BodyAnnouncement(id) => {
            // Anything other than a request is "not now". Never a Reject, which a
            // new client reads as "this peer does not accept pushes".
            let decline = Message::InventoryBodies(vec![*id]);
            // One request outstanding per connection: a new offer replaces it.
            session.awaiting = None;
            session.announcements += 1;
            if session.announcements > inbox.limits.max_announcements_per_conn {
                return Some(Some(decline));
            }
            if let Some(g) = guard {
                let h = g.hardening();
                if h.allow_request(g.ip(), h.now_ms(), inbox.limits.announce_cost)
                    .is_err()
                {
                    g.note(Offence::RateAbuse);
                    return Some(Some(decline));
                }
            }
            let Some((known, _)) = chain_knows(econ, id, None) else {
                return Some(None);
            };
            if known || inbox.contains(id) || !inbox.has_room(0) {
                return Some(Some(decline));
            }
            session.awaiting = Some(*id);
            Some(Some(Message::RequestBodies(vec![*id])))
        }
        Message::BlockBody { header, body } => {
            let reject = |code, reason: &str| {
                Some(Some(Message::RejectBody {
                    code,
                    reason: reason.to_string(),
                }))
            };
            let Some(claimed) = session.awaiting.take() else {
                if let Some(g) = guard {
                    g.note(Offence::InvalidOrdering);
                }
                return reject(RejectCode::Unexpected, "unsolicited block");
            };
            if body.len() > MAX_BLOCK_BODY_BYTES {
                if let Some(g) = guard {
                    g.note(Offence::OversizedPacket);
                }
                return reject(RejectCode::Malformed, "oversized block body");
            }
            let Ok(parsed) = CanonicalHeader::deserialize(header) else {
                if let Some(g) = guard {
                    g.note(Offence::MalformedPacket);
                }
                return reject(RejectCode::Malformed, "undecodable header");
            };
            // The parent must be known — to the chain, or queued ahead of this
            // block — or the node could not judge it. Not scored: arriving
            // before its parent is an ordinary race.
            let Some((_, parent_known)) = chain_knows(econ, &claimed, Some(&parsed.prev_hash))
            else {
                return Some(None);
            };
            if !parent_known && !inbox.contains(&parsed.prev_hash) {
                return reject(RejectCode::Unexpected, "unknown parent");
            }
            let item = PushedBlock {
                claimed,
                header: *header,
                body: body.clone(),
                source,
            };
            match inbox.try_push(item) {
                // Received only. Whether it is valid, accepted, or ever relayed is
                // decided later, by the node, through the ordinary chain path.
                Ok(()) | Err(BlockPushRefused::AlreadyQueued) => {
                    Some(Some(Message::InventoryBodies(vec![claimed])))
                }
                Err(BlockPushRefused::Full) => reject(RejectCode::Unexpected, "inbox full"),
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Server — a unified header+body responder over one Arc<EconomicChain>
// ---------------------------------------------------------------------------

/// A running body (and header) service. Serves both families from one
/// `Arc<EconomicChain>` over TCP: header frames via the frozen responder, body frames
/// via the body responder. Read-only — it never mutates economic state while serving.
/// Dropping or [`shutdown`](BodyNetService::shutdown)ing it stops the accept loop.
/// WHY INBOUND CONNECTIONS WERE CLOSED WITHOUT A REPLY.
///
/// ============ CYCLE 19, PRIORITY 4. ============
///
/// `accept_loop` had two places that closed a freshly accepted connection and
/// said nothing about it, and one of them wrote the reason into `_`:
///
/// ```text
///     Err(_) => { let _ = stream.shutdown(Shutdown::Both); continue; }
/// ```
///
/// A client on the other end of that sees its handshake read return zero
/// bytes, which `read_exact` reports as `UnexpectedEof: failed to fill whole
/// buffer`. That is the exact failure the cycle-18 review asks to attribute,
/// in both of its forms: "the immediate loopback EOF" in
/// `path_b_tests.rs` and `ap1_transport_tests::phase3_exchange`, of which it
/// says "The captured logs do not attribute that specific close to any
/// branch".
///
/// THEY COULD NOT. `AdmitError::reason()` has existed the whole time and
/// returns a fixed string -- never a path, a credential or peer text -- and
/// the accept loop discarded it. An error that is thrown away cannot be
/// correlated with anything later, and four cycles of looking for this one
/// were looking for a value the code deleted.
///
/// WHAT THIS IS NOT. It is not a retry, a longer timeout or a weakened
/// limit. The refusals are CORRECT -- the default per-address cap is eight
/// connections and the default per-source accept rate is eight a second,
/// every connection in the Path B fixture arrives from loopback, and a
/// fixture that opens more than that is being refused on purpose. This
/// records which rule fired so that a refusal can be told from a defect.
#[derive(Debug, Default)]
pub struct InboundRefusals {
    /// One counter per `AdmitError::reason()`, plus the connection cap the
    /// accept loop applies itself.
    by_reason: std::sync::Mutex<std::collections::BTreeMap<&'static str, usize>>,
    /// The most recent refusals, newest last, bounded. Each carries the
    /// CONNECTION IDENTITY the review asks for: the sequence number this
    /// listener gave the accept, and the peer address it came from.
    recent: std::sync::Mutex<std::collections::VecDeque<String>>,
    /// Every refusal, so a caller can tell "none recorded" from "not read".
    total: AtomicUsize,
    /// ===== THE OTHER HALF OF AN ACCEPT'S DISPOSITION. CYCLE 20, PRIORITY 3.
    ///
    /// The directive asks that a failure be attributed to "an observed
    /// boundary rather than an inferred cause", and names NODE ADMISSION
    /// among the events to record. Cycle 19 recorded only refusals, and the
    /// asymmetry is not cosmetic: when the proxy holds a record for a
    /// connection and this node holds none, two completely different worlds
    /// produce that same silence --
    ///
    ///   * the connection never arrived here at all, so the boundary that
    ///     ended it is upstream of this listener; or
    ///   * it arrived, was ADMITTED, and whatever went wrong happened after
    ///     admission, downstream of this point.
    ///
    /// Absence of a refusal cannot tell those apart, so the cause had to be
    /// inferred -- which is exactly what the directive forbids. An admission
    /// record turns the silence into a fact in one direction or the other.
    ///
    /// KEYED IDENTICALLY TO A REFUSAL, `conn#<seq> from <peer>`, because the
    /// join is the whole purpose: the proxy records the local address of its
    /// onward socket, which is the `peer` this listener sees, so one proxy
    /// record and one record here describe the same TCP connection from both
    /// ends.
    admitted_recent: std::sync::Mutex<std::collections::VecDeque<String>>,
    /// Admissions since bind, so "none recorded" is distinguishable from
    /// "not read" on this side too.
    admitted_total: AtomicUsize,
}

impl InboundRefusals {
    /// How many of the last refusals are kept. Small on purpose: this is a
    /// diagnostic, not a log, and it must not grow under a flood.
    const KEEP: usize = 32;

    /// `pub(crate)` SINCE CYCLE 22: the TRANSACTION-RELAY listener records
    /// through this same type, so that one correlation can cover both
    /// listeners and a reviewer does not have to compare two shapes. See
    /// `tx_net::accept_loop`.
    pub(crate) fn record(
        &self,
        seq: usize,
        peer: SocketAddr,
        reason: &'static str,
        detail: String,
    ) {
        self.total.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut m) = self.by_reason.lock() {
            *m.entry(reason).or_insert(0) += 1;
        }
        if let Ok(mut q) = self.recent.lock() {
            if q.len() == Self::KEEP {
                q.pop_front();
            }
            q.push_back(format!("conn#{seq} from {peer}: {reason}{detail}"));
        }
    }

    /// Total refusals since bind.
    pub fn total(&self) -> usize {
        self.total.load(Ordering::SeqCst)
    }

    /// How many refusals carried each reason.
    pub fn by_reason(&self) -> std::collections::BTreeMap<&'static str, usize> {
        self.by_reason.lock().map(|m| m.clone()).unwrap_or_default()
    }

    /// The most recent refusals, newest last.
    pub fn recent(&self) -> Vec<String> {
        self.recent
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// An accept this listener ADMITTED. CYCLE 20, PRIORITY 3.
    ///
    /// Called once per connection that passes every gate, on the accept
    /// thread, before the connection is handed to a worker -- so an admission
    /// is recorded even if the worker then dies.
    ///
    /// A POISONED LOCK IS NOT ALLOWED TO END AN ACCEPT. Every lock here is
    /// handled rather than unwrapped, exactly as the refusal path does it: a
    /// diagnostic that can panic the accept loop would be a worse defect than
    /// the gap it was added to close.
    pub fn record_admitted(&self, seq: usize, peer: SocketAddr) {
        self.admitted_total.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut q) = self.admitted_recent.lock() {
            if q.len() == Self::KEEP {
                q.pop_front();
            }
            q.push_back(format!("conn#{seq} from {peer}: admitted"));
        }
    }

    /// Admissions since bind.
    pub fn admitted_total(&self) -> usize {
        self.admitted_total.load(Ordering::SeqCst)
    }

    /// The most recent admissions, newest last.
    pub fn recent_admitted(&self) -> Vec<String> {
        self.admitted_recent
            .lock()
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default()
    }
}

pub struct BodyNetService {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    refusals: Arc<InboundRefusals>,
    handle: Option<JoinHandle<()>>,
    hardening: Option<SharedHardening>,
}

impl BodyNetService {
    /// Bind and start serving `econ`'s headers and bodies. Call after the coordinator
    /// has been opened (which verifies storage on startup).
    pub fn bind(
        econ: Arc<EconomicChain>,
        addr: impl ToSocketAddrs,
        cfg: BodyNetConfig,
    ) -> Result<BodyNetService, BodyTransportError> {
        BodyNetService::bind_inner(econ, addr, cfg, None)
    }

    /// Bind with a Phase-119 hardening context in front of the accept loop.
    ///
    /// **Transport admission only.** Body synchronization, the download manager,
    /// and the delivery path into `add_body` are untouched: an admitted
    /// connection is served by exactly the same code
    /// [`bind`](BodyNetService::bind) serves it with.
    pub fn bind_hardened(
        econ: Arc<EconomicChain>,
        addr: impl ToSocketAddrs,
        cfg: BodyNetConfig,
        hardening: SharedHardening,
    ) -> Result<BodyNetService, BodyTransportError> {
        BodyNetService::bind_inner(econ, addr, cfg, Some(hardening))
    }

    /// Bind over a [`ChainSource`] the caller still owns and advances.
    ///
    /// **The serving path is identical** — the same responders answer the same
    /// frames; only where the chain lives differs. This is what lets one process
    /// serve peers while mining and syncing over the same chain.
    pub fn bind_source_hardened(
        source: Arc<dyn ChainSource>,
        identity: FrozenIdentity,
        addr: impl ToSocketAddrs,
        cfg: BodyNetConfig,
        hardening: SharedHardening,
    ) -> Result<BodyNetService, BodyTransportError> {
        BodyNetService::bind_from_source(source, identity, addr, cfg, Some(hardening), None)
    }

    /// Bind a service that also takes blocks from the clients that dial it
    /// (Phase 127 C-1a, P2P-2): a `BodyAnnouncement` is answered `RequestBodies`
    /// or declined, and the delivered `BlockBody` is queued in `inbox` for the
    /// node to judge. Everything else is served exactly as
    /// [`bind_source_hardened`](BodyNetService::bind_source_hardened) serves it.
    pub fn bind_source_with_push(
        source: Arc<dyn ChainSource>,
        identity: FrozenIdentity,
        addr: impl ToSocketAddrs,
        cfg: BodyNetConfig,
        hardening: Option<SharedHardening>,
        inbox: Arc<BlockInbox>,
    ) -> Result<BodyNetService, BodyTransportError> {
        BodyNetService::bind_from_source(source, identity, addr, cfg, hardening, Some(inbox))
    }

    fn bind_inner(
        econ: Arc<EconomicChain>,
        addr: impl ToSocketAddrs,
        cfg: BodyNetConfig,
        hardening: Option<SharedHardening>,
    ) -> Result<BodyNetService, BodyTransportError> {
        let identity = FrozenIdentity::for_chain(econ.frozen_chain());
        BodyNetService::bind_from_source(Arc::new(econ), identity, addr, cfg, hardening, None)
    }

    fn bind_from_source(
        econ: Arc<dyn ChainSource>,
        identity: FrozenIdentity,
        addr: impl ToSocketAddrs,
        cfg: BodyNetConfig,
        hardening: Option<SharedHardening>,
        push: Option<Arc<BlockInbox>>,
    ) -> Result<BodyNetService, BodyTransportError> {
        let identity = Arc::new(identity);
        let listener =
            TcpListener::bind(addr).map_err(|e| BodyTransportError::Io(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| BodyTransportError::Io(e.to_string()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| BodyTransportError::Io(e.to_string()))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::new(AtomicUsize::new(0));
        let refusals = Arc::new(InboundRefusals::default());

        let handle = {
            let shutdown = Arc::clone(&shutdown);
            let active = Arc::clone(&active);
            let accepted = Arc::clone(&accepted);
            let refusals = Arc::clone(&refusals);
            let hardening = hardening.clone();
            std::thread::spawn(move || {
                accept_loop(
                    listener, econ, identity, cfg, shutdown, active, accepted, hardening, push,
                    refusals,
                );
            })
        };

        Ok(BodyNetService {
            local_addr,
            shutdown,
            active,
            accepted,
            refusals,
            handle: Some(handle),
            hardening,
        })
    }

    /// The bound local address.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }
    /// The hardening context, when this service was bound with one.
    pub fn hardening(&self) -> Option<&SharedHardening> {
        self.hardening.as_ref()
    }
    /// Currently open inbound connections.
    pub fn active_connections(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
    /// Total inbound connections accepted since bind.
    pub fn accepted_connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
    /// Why inbound connections were closed without a reply. CYCLE 19,
    /// PRIORITY 4: the record that makes an `UnexpectedEof` at the other end
    /// attributable to the rule that caused it.
    pub fn inbound_refusals(&self) -> &Arc<InboundRefusals> {
        &self.refusals
    }
    /// Stop the accept loop and join the accept thread. Handler threads finish on
    /// their own (bounded by `io_timeout`).
    pub fn shutdown(mut self) {
        self.stop();
    }
    fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // With a hardening context, force registered sockets closed so a handler
        // parked in a blocking read returns at once. Without one, unchanged.
        if let Some(h) = &self.hardening {
            h.shutdown().request_stop();
            h.shutdown().close_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for BodyNetService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn accept_loop(
    listener: TcpListener,
    econ: Arc<dyn ChainSource>,
    identity: Arc<FrozenIdentity>,
    cfg: BodyNetConfig,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    hardening: Option<SharedHardening>,
    push: Option<Arc<BlockInbox>>,
    refusals: Arc<InboundRefusals>,
) {
    // ACCEPTS SEEN ON THIS LISTENER, counted whether or not they are served.
    // It is the connection identity a refusal is recorded against.
    let mut seen: usize = 0;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                // Phase-119 admission, when configured: bans, accept throttle,
                // global and per-address caps. A refused connection never
                // reaches a thread.
                // THE CONNECTION'S IDENTITY, BEFORE ANY DECISION ABOUT IT.
                // One number per accept on this listener, so a refusal below
                // can be correlated with the accept it belongs to rather
                // than with a peer address that every loopback connection
                // shares.
                let seq = seen;
                seen += 1;
                let guard = match &hardening {
                    None => None,
                    Some(h) => match h.admit(peer.ip(), h.now_ms()) {
                        Ok(g) => Some(g),
                        // THE REASON IS RECORDED, NOT DISCARDED. CYCLE 19,
                        // PRIORITY 4. This was `Err(_)`. See
                        // `InboundRefusals`.
                        Err(why) => {
                            refusals.record(
                                seq,
                                peer,
                                why.reason(),
                                match why.retry_after_ms() {
                                    Some(ms) => format!(" (retry after {ms} ms)"),
                                    None => String::new(),
                                },
                            );
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        }
                    },
                };
                let open = active.load(Ordering::SeqCst);
                if open >= cfg.net.max_connections {
                    // Over the connection cap: refuse immediately without
                    // servicing -- and say so, for the same reason as above.
                    // This cap is the accept loop's own and is applied after
                    // the hardening gate, so it needs its own label: a
                    // refusal here is not a `global_cap` refusal.
                    refusals.record(
                        seq,
                        peer,
                        "listener_connection_cap",
                        format!(" ({open} open, cap {})", cfg.net.max_connections),
                    );
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                let ticket = hardening
                    .as_ref()
                    .and_then(|h| h.shutdown().register(&stream));
                // ADMITTED, AND RECORDED AS SUCH. CYCLE 20, PRIORITY 3.
                //
                // Every gate above has passed, and the connection has not yet
                // been handed to a worker -- so this is the last point at
                // which the accept loop itself can speak for it, and an
                // admission is on the record even if the worker thread then
                // fails. `accepted` already counts this; a counter cannot be
                // correlated with one connection, which is the whole reason
                // the refusal path carries `seq` and `peer`.
                refusals.record_admitted(seq, peer);
                accepted.fetch_add(1, Ordering::SeqCst);
                active.fetch_add(1, Ordering::SeqCst);
                let econ = Arc::clone(&econ);
                let identity = Arc::clone(&identity);
                let shutdown = Arc::clone(&shutdown);
                let active_h = Arc::clone(&active);
                let hardening_h = hardening.clone();
                let push = push.clone();
                std::thread::spawn(move || {
                    handle_conn(
                        stream,
                        peer.ip(),
                        econ.as_ref(),
                        &identity,
                        cfg,
                        &shutdown,
                        guard.as_ref(),
                        push.as_deref(),
                    );
                    release_connection(hardening_h, ticket, guard);
                    active_h.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_conn(
    mut stream: TcpStream,
    source: std::net::IpAddr,
    econ: &dyn ChainSource,
    identity: &FrozenIdentity,
    cfg: BodyNetConfig,
    shutdown: &AtomicBool,
    guard: Option<&ConnectionGuard>,
    push: Option<&BlockInbox>,
) {
    let mut session = BlockPushSession::default();
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(cfg.net.io_timeout));
    let _ = stream.set_write_timeout(Some(cfg.net.io_timeout));
    let _ = stream.set_nodelay(true);
    // Absolute deadlines (M-3): partial progress never extends them.
    let mut deadlines = InboundDeadlines::for_connection(guard, cfg.net.io_timeout);

    let mut frames = 0u32;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let read = read_dispatch_frame(&mut deadlines.io(&mut stream), cfg.net.max_frame_bytes);
        let (family, frame) = match read {
            Ok(x) => x,
            // The connection ends either way; with a hardening context the class
            // of failure is also scored against the peer.
            Err(e) => {
                if let Some(g) = guard {
                    match e {
                        BodyTransportError::OversizedFrame => {
                            g.note(Offence::OversizedPacket);
                        }
                        BodyTransportError::MalformedFrame(_)
                        | BodyTransportError::PartialFrame => {
                            g.note(Offence::MalformedPacket);
                        }
                        BodyTransportError::Timeout => {
                            deadlines.note_timeout(Some(g));
                        }
                        _ => {}
                    }
                }
                break;
            }
        };
        frames += 1;
        if frames > cfg.net.max_frames_per_conn {
            break;
        }
        // C-1a (P2P-2): with an inbox, a client may offer a block on the body
        // family. Without one, or for any other frame, the unchanged responder
        // answers.
        let pushed = match (push, &family) {
            (Some(inbox), Family::Body) => decode_message(&frame)
                .ok()
                .and_then(|msg| block_push_respond(&msg, econ, inbox, &mut session, source, guard)),
            _ => None,
        };
        let resp = match pushed {
            Some(Some(m)) => encode_message(&m),
            // The chain is unavailable: close, as the responder would.
            Some(None) => break,
            None => match serve_frame(
                econ,
                identity,
                matches!(family, Family::Header),
                &frame,
                cfg.max_advertised,
            ) {
                Some(r) => r,
                // The chain is unavailable (a poisoned lock): close rather than
                // answer from nothing.
                None => break,
            },
        };
        if write_frame(&mut deadlines.io(&mut stream), &resp).is_err() {
            break;
        }
        deadlines.answered();
    }
    let _ = stream.shutdown(Shutdown::Both);
}

// ---------------------------------------------------------------------------
// Shared-chain serving (Phase 121)
// ---------------------------------------------------------------------------

/// A source of read access to the chain a service serves.
///
/// **An ownership seam, not a semantic change.** `bind` takes
/// `Arc<EconomicChain>`, which serves a chain nobody can advance — fine for a
/// pure seed, useless for a node that also mines and syncs. This trait lets the
/// same, unchanged responders read a chain the node still owns mutably (behind
/// its own lock), so one process can serve peers *and* make progress. What is
/// answered, and how, is identical: [`serve_body_frame`] and
/// [`crate::frozen_p2p::respond_bytes`] are the same functions either way.
pub trait ChainSource: Send + Sync {
    /// Run `f` against the chain, or return `None` if it is unavailable (a
    /// poisoned lock). Serving is read-only; a source must never hand out
    /// mutable access.
    fn with_chain(&self, f: &mut dyn FnMut(&EconomicChain) -> Vec<u8>) -> Option<Vec<u8>>;
}

/// A chain nothing else can advance — the original `bind` behaviour.
impl ChainSource for Arc<EconomicChain> {
    fn with_chain(&self, f: &mut dyn FnMut(&EconomicChain) -> Vec<u8>) -> Option<Vec<u8>> {
        Some(f(self))
    }
}

/// A chain the owner still advances between requests.
impl ChainSource for std::sync::Mutex<EconomicChain> {
    fn with_chain(&self, f: &mut dyn FnMut(&EconomicChain) -> Vec<u8>) -> Option<Vec<u8>> {
        let guard = self.lock().ok()?;
        Some(f(&guard))
    }
}

/// Answer one frame of either family from a [`ChainSource`]. Exactly the
/// dispatch [`handle_conn`] performs, lifted so a shared source can use it.
pub fn serve_frame(
    source: &dyn ChainSource,
    identity: &FrozenIdentity,
    family_is_header: bool,
    frame: &[u8],
    max_advertised: usize,
) -> Option<Vec<u8>> {
    let mut answer = |econ: &EconomicChain| -> Vec<u8> {
        if family_is_header {
            crate::frozen_p2p::respond_bytes(econ.frozen_chain(), identity, frame)
        } else {
            body_respond_bounded(econ, frame, max_advertised)
        }
    };
    source.with_chain(&mut answer)
}

/// Answer one body-family request, bounding the advertised inventory. Serving is
/// read-only — it never mutates economic state.
fn body_respond_bounded(econ: &EconomicChain, frame: &[u8], max_advertised: usize) -> Vec<u8> {
    match decode_message(frame) {
        Ok(Message::InventoryBodies(_)) => {
            let mut inv = econ.available_body_hashes();
            inv.truncate(max_advertised.min(MAX_HASHES_PER_MSG));
            encode_message(&Message::InventoryBodies(inv))
        }
        Ok(req) => encode_message(&crate::body_p2p::respond(econ, &req)),
        Err(_) => encode_message(&Message::RejectBody {
            code: RejectCode::Malformed,
            reason: "undecodable request".to_string(),
        }),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    include!("body_net_tests.rs");
}
