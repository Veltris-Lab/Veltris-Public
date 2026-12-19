//! Real TCP transport for the transaction-relay protocol (Phase 113).
//! **Transport integration only** — it moves the *existing* [`crate::tx_p2p`] frames
//! over sockets and adds nothing to consensus, framing, the relay algorithm, or the
//! mempool validation. It reuses the same real-socket machinery as the header/body
//! networks ([`crate::frozen_net`], [`crate::body_net`]) via
//! [`crate::frozen_net::NetLimits`].
//!
//! # Boundaries
//!
//! - The **server** ([`TxRelayService`]) serves relay-eligible transactions from a
//!   shared `Arc<Mutex<Mempool>>` — read-only while serving. Bound with
//!   [`TxRelayService::bind_with_push`] (Phase 127 C-1a), it also takes a
//!   transaction a client announces and delivers, into a bounded [`PushInbox`]:
//!   a receipt, never an admission — the node admits it later through
//!   [`crate::econ_mempool::Mempool::admit`], like any pulled transaction.
//! - The **client** ([`relay_from_peers`]) pulls advertised transactions a peer holds
//!   and submits each to [`crate::econ_mempool::Mempool::admit`] (the sole authority;
//!   the relay layer performs no independent validation).
//!
//! Transaction frames carry their own frame magic (`VTP1`), distinct from header
//! (`VFP1`) and body (`VBP1`) frames, so a peer that does not speak the transaction
//! family is discovered benignly (`UnsupportedCapability`), never treated as malicious.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::block_body::Transaction;
use crate::econ_mempool::{Mempool, Txid};
use crate::frozen_net::NetLimits;
use crate::net_hardening::{
    ConnectionGuard, InboundDeadlines, Offence, SharedHardening, release_connection,
};
use crate::tx_p2p::{
    FRAME_PREFIX_LEN, MAX_TXIDS_PER_MSG, Message, PeerId, RejectCode, RelayOutcome, TxRelayOpts,
    TxRelayState, WireError, decode_message, encode_message, frame_total_len,
};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// A transaction-relay transport failure. Relay outcomes (accept/orphan/reject) are
/// surfaced through [`TxRelayEvent`]; this type covers the socket and session.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TxRelayError {
    /// The peer does not support the transaction-relay family (benign).
    UnsupportedCapability,
    /// A frame failed to decode structurally.
    MalformedFrame(WireError),
    /// A frame declared a length beyond the size bound (never allocated).
    OversizedFrame,
    /// A frame ended before it was complete.
    PartialFrame,
    /// A read or write exceeded the configured timeout.
    Timeout,
    /// The peer closed the connection.
    Disconnected,
    /// A response did not correspond to the outstanding request.
    RequestMismatch,
    /// A duplicate response arrived for an already-answered request.
    DuplicateResponse,
    /// A requested transaction was not held by the peer.
    MissingTransaction(Txid),
    /// A transaction was rejected by mempool policy.
    PolicyRejection,
    /// A transaction was rejected by mempool admission.
    AdmissionRejection,
    /// The service is shutting down; the request was cancelled.
    ShutdownCancelled,
    /// The connection was refused by the server's connection cap.
    ConnectionLimit,
    /// A connection could not be established.
    Connect(String),
    /// A generic socket I/O error.
    Io(String),
}

impl core::fmt::Display for TxRelayError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for TxRelayError {}

fn map_io(e: std::io::Error) -> TxRelayError {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::BrokenPipe => TxRelayError::Disconnected,
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => TxRelayError::Timeout,
        _ => TxRelayError::Io(e.to_string()),
    }
}

fn map_wire(e: WireError) -> TxRelayError {
    match e {
        WireError::Oversized => TxRelayError::OversizedFrame,
        WireError::BadFrameMagic => TxRelayError::MalformedFrame(e),
        WireError::Truncated => TxRelayError::PartialFrame,
        other => TxRelayError::MalformedFrame(other),
    }
}

// ---------------------------------------------------------------------------
// Configuration & events
// ---------------------------------------------------------------------------

/// Configuration for the transaction-relay transport.
#[derive(Clone, Copy, Debug)]
pub struct TxRelayConfig {
    /// Socket-level limits (shared with the header/body transports).
    pub net: NetLimits,
    /// Relay-manager bounds.
    pub relay: TxRelayOpts,
    /// Maximum requests planned to a single peer per round.
    pub max_requests_per_peer: usize,
    /// Maximum transaction ids advertised in one inventory response.
    pub max_advertised: usize,
    /// Maximum orchestrator retry rounds across the peer set.
    pub max_rounds: usize,
}

impl Default for TxRelayConfig {
    fn default() -> TxRelayConfig {
        TxRelayConfig {
            net: NetLimits::default(),
            relay: TxRelayOpts::default(),
            max_requests_per_peer: 64,
            max_advertised: MAX_TXIDS_PER_MSG,
            max_rounds: 8,
        }
    }
}

impl TxRelayConfig {
    /// Short timeouts / small bounds for tests.
    pub fn testing() -> TxRelayConfig {
        TxRelayConfig {
            net: NetLimits {
                connect_timeout: Duration::from_secs(3),
                io_timeout: Duration::from_secs(5),
                ..NetLimits::testing()
            },
            relay: TxRelayOpts::testing(),
            max_requests_per_peer: 8,
            max_advertised: MAX_TXIDS_PER_MSG,
            max_rounds: 8,
        }
    }
}

/// A structured, bounded relay event. Carries no private-key or wallet data.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TxRelayEvent {
    /// A peer answered the inventory request (supports the transaction family).
    PeerTxCapable { peer: PeerId },
    /// An inventory of `count` transaction ids was received.
    InventoryReceived { peer: PeerId, count: usize },
    /// A transaction was requested from a peer.
    TxRequested { peer: PeerId, txid: Txid },
    /// A transaction was received from a peer.
    TxReceived { peer: PeerId, txid: Txid },
    /// A transaction was admitted to the mempool.
    TxAccepted { txid: Txid },
    /// A transaction was rejected by the mempool.
    TxRejected { txid: Txid, reason: String },
    /// A transaction was buffered as a mempool orphan (not relayed).
    OrphanBuffered { txid: Txid },
    /// A peer reported it did not have a requested transaction.
    TxNotFound { peer: PeerId, txid: Txid },
    /// A request timed out.
    RequestTimedOut { peer: PeerId, txid: Txid },
    /// A peer session ended.
    PeerDisconnected { peer: PeerId },
}

/// A sink for [`TxRelayEvent`]s.
pub type EventSink<'a> = dyn FnMut(TxRelayEvent) + 'a;

fn emit(sink: &mut Option<&mut EventSink>, ev: TxRelayEvent) {
    if let Some(s) = sink {
        s(ev);
    }
}

// ---------------------------------------------------------------------------
// Frame I/O
// ---------------------------------------------------------------------------

fn write_frame(w: &mut impl Write, frame: &[u8]) -> Result<(), TxRelayError> {
    w.write_all(frame).map_err(map_io)?;
    w.flush().map_err(map_io)
}

fn read_tx_frame(r: &mut impl Read, max: usize) -> Result<Vec<u8>, TxRelayError> {
    let mut prefix = [0u8; FRAME_PREFIX_LEN];
    r.read_exact(&mut prefix).map_err(map_io)?;
    let total = frame_total_len(&prefix).map_err(map_wire)?;
    if total > max {
        return Err(TxRelayError::OversizedFrame);
    }
    let mut frame = vec![0u8; total];
    frame[..FRAME_PREFIX_LEN].copy_from_slice(&prefix);
    r.read_exact(&mut frame[FRAME_PREFIX_LEN..])
        .map_err(map_io)?;
    Ok(frame)
}

fn tx_rpc_once(
    stream: &mut TcpStream,
    req: &[u8],
    net: &NetLimits,
) -> Result<Vec<u8>, TxRelayError> {
    write_frame(stream, req)?;
    read_tx_frame(stream, net.max_frame_bytes)
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Relay from a single peer over one TCP connection, driving the shared relay
/// `state` and submitting accepted transactions to `mempool`. Returns the number of
/// transactions accepted. Releases the peer's in-flight requests on exit.
fn relay_with_peer(
    peer: PeerId,
    addr: SocketAddr,
    mempool: &mut Mempool,
    state: &mut TxRelayState,
    cfg: &TxRelayConfig,
    sink: &mut Option<&mut EventSink>,
) -> Result<usize, TxRelayError> {
    let mut stream = TcpStream::connect_timeout(&addr, cfg.net.connect_timeout)
        .map_err(|e| TxRelayError::Connect(e.to_string()))?;
    stream
        .set_read_timeout(Some(cfg.net.io_timeout))
        .map_err(map_io)?;
    stream
        .set_write_timeout(Some(cfg.net.io_timeout))
        .map_err(map_io)?;
    let _ = stream.set_nodelay(true);

    let result = {
        let mut run = || -> Result<usize, TxRelayError> {
            // Capability: an inventory request. A peer that does not speak the
            // transaction family closes the (VTP1) frame → benign UnsupportedCapability.
            let inv_resp = tx_rpc_once(
                &mut stream,
                &encode_message(&Message::InventoryTx(Vec::new())),
                &cfg.net,
            )
            .map_err(|e| match e {
                TxRelayError::Disconnected
                | TxRelayError::MalformedFrame(_)
                | TxRelayError::PartialFrame => TxRelayError::UnsupportedCapability,
                other => other,
            })?;
            let inv = match decode_message(&inv_resp).map_err(map_wire)? {
                Message::InventoryTx(ids) => ids,
                Message::RejectTransaction { .. } => {
                    return Err(TxRelayError::UnsupportedCapability);
                }
                _ => return Err(TxRelayError::RequestMismatch),
            };
            emit(sink, TxRelayEvent::PeerTxCapable { peer });
            emit(
                sink,
                TxRelayEvent::InventoryReceived {
                    peer,
                    count: inv.len(),
                },
            );
            for id in inv {
                state.note_available(peer, id);
            }

            let mut accepted = 0usize;
            loop {
                let plan = state.plan_for_peer(mempool, peer, cfg.max_requests_per_peer);
                if plan.is_empty() {
                    break;
                }
                let mut progressed = false;
                for req in plan {
                    emit(
                        sink,
                        TxRelayEvent::TxRequested {
                            peer,
                            txid: req.txid,
                        },
                    );
                    let resp = tx_rpc_once(
                        &mut stream,
                        &encode_message(&Message::RequestTx(vec![req.txid])),
                        &cfg.net,
                    )
                    .inspect_err(|_| {
                        emit(
                            sink,
                            TxRelayEvent::RequestTimedOut {
                                peer,
                                txid: req.txid,
                            },
                        );
                    })?;
                    match decode_message(&resp).map_err(map_wire)? {
                        Message::Transaction(bytes) => {
                            let tx = match Transaction::deserialize(&bytes) {
                                Ok(t) => t,
                                Err(e) => {
                                    state.mark_failed(req.txid, peer);
                                    emit(
                                        sink,
                                        TxRelayEvent::TxRejected {
                                            txid: req.txid,
                                            reason: format!("{e:?}"),
                                        },
                                    );
                                    continue;
                                }
                            };
                            if tx.txid() != req.txid {
                                state.cancel(&req.txid);
                                return Err(TxRelayError::RequestMismatch);
                            }
                            emit(
                                sink,
                                TxRelayEvent::TxReceived {
                                    peer,
                                    txid: req.txid,
                                },
                            );
                            match state.deliver(mempool, tx) {
                                RelayOutcome::Accepted { txid, .. } => {
                                    accepted += 1;
                                    progressed = true;
                                    emit(sink, TxRelayEvent::TxAccepted { txid });
                                }
                                RelayOutcome::Orphan { txid } => {
                                    progressed = true;
                                    emit(sink, TxRelayEvent::OrphanBuffered { txid });
                                }
                                RelayOutcome::Duplicate { .. } => {}
                                RelayOutcome::Rejected { txid, reason } => {
                                    emit(
                                        sink,
                                        TxRelayEvent::TxRejected {
                                            txid,
                                            reason: format!("{reason:?}"),
                                        },
                                    );
                                }
                            }
                        }
                        Message::TransactionNotFound(_) => {
                            state.on_not_found(&req.txid);
                            emit(
                                sink,
                                TxRelayEvent::TxNotFound {
                                    peer,
                                    txid: req.txid,
                                },
                            );
                        }
                        Message::RejectTransaction { .. } => {
                            state.cancel(&req.txid);
                        }
                        _ => {
                            state.cancel(&req.txid);
                            return Err(TxRelayError::RequestMismatch);
                        }
                    }
                }
                if !progressed {
                    break;
                }
            }
            Ok(accepted)
        };
        run()
    };
    let _ = stream.shutdown(Shutdown::Both);
    state.on_disconnect(peer);
    emit(sink, TxRelayEvent::PeerDisconnected { peer });
    result
}

/// Relay transactions into `mempool` from a set of peers over real sockets, driving
/// the relay `state`. Each accepted transaction is submitted to
/// [`Mempool::admit`] (the sole authority). Retries across peers for up to
/// `cfg.max_rounds`. Peers that do not speak the family are skipped benignly. Returns
/// the total number of transactions accepted.
pub fn relay_from_peers(
    mempool: &mut Mempool,
    state: &mut TxRelayState,
    peers: &[(PeerId, SocketAddr)],
    cfg: &TxRelayConfig,
    mut sink: Option<&mut EventSink>,
) -> usize {
    let mut total = 0usize;
    for _round in 0..cfg.max_rounds {
        let mut progressed = false;
        for (pid, addr) in peers {
            match relay_with_peer(*pid, *addr, mempool, state, cfg, &mut sink) {
                Ok(n) => {
                    total += n;
                    if n > 0 {
                        progressed = true;
                    }
                }
                Err(_) => {}
            }
        }
        if !progressed {
            break;
        }
    }
    total
}

// ---------------------------------------------------------------------------
// Push inbox (Phase 127 C-1a, P2P-1)
// ---------------------------------------------------------------------------

/// Bounds on transactions a server accepts from the clients that dial it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PushLimits {
    /// Transactions held for the node at once.
    pub max_items: usize,
    /// Serialized bytes held for the node at once.
    pub max_bytes: usize,
    /// Announcements answered on one connection; later ones are declined.
    pub max_announcements_per_conn: usize,
    /// Per-address request allowance one announcement costs, when hardened.
    pub announce_cost: u64,
}

impl Default for PushLimits {
    fn default() -> PushLimits {
        PushLimits {
            max_items: 1_024,
            max_bytes: 4 * 1024 * 1024,
            max_announcements_per_conn: 256,
            announce_cost: 1,
        }
    }
}

/// A transaction a client delivered after announcing it. **Received, not
/// accepted**: it reaches the mempool only through the node's own
/// [`Mempool::admit`], later, on the node's thread.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PushedTx {
    /// Its identity, recomputed from the bytes on receipt.
    pub txid: Txid,
    /// The transaction.
    pub tx: Transaction,
    /// Its serialized size, counted against [`PushLimits::max_bytes`].
    pub bytes: usize,
    /// The address it came from, so an invalid one can be scored.
    pub source: std::net::IpAddr,
}

/// Why [`PushInbox::try_push`] refused a transaction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PushRefused {
    /// The same transaction, byte for byte (by `wtxid`), is already waiting.
    AlreadyQueued,
    /// Another would exceed the item or byte bound.
    Full,
}

#[derive(Default)]
struct InboxState {
    queue: std::collections::VecDeque<PushedTx>,
    /// The `wtxid`s waiting. Keyed by full identity, not `txid`: a queued
    /// transaction with a bad signature must not keep out a correctly signed one
    /// with the same `txid` (H-3).
    wtxids: std::collections::BTreeSet<[u8; 32]>,
    bytes: usize,
}

/// The bounded hand-off between the relay listener's connection threads and the
/// node that owns the mempool. The listener only ever **queues**; admission stays
/// on the node's thread, through the same path a pulled transaction takes.
pub struct PushInbox {
    limits: PushLimits,
    state: Mutex<InboxState>,
}

impl PushInbox {
    /// An empty inbox with these bounds.
    pub fn new(limits: PushLimits) -> PushInbox {
        PushInbox {
            limits,
            state: Mutex::new(InboxState::default()),
        }
    }

    /// The bounds it enforces.
    pub fn limits(&self) -> PushLimits {
        self.limits
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, InboxState> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Whether a transaction with `txid` is waiting for the node.
    pub fn contains(&self, txid: &Txid) -> bool {
        self.lock().queue.iter().any(|p| p.txid == *txid)
    }

    /// Transactions waiting, and their total serialized bytes.
    pub fn depth(&self) -> (usize, usize) {
        let s = self.lock();
        (s.queue.len(), s.bytes)
    }

    /// Whether one more transaction of `bytes` would fit.
    pub fn has_room(&self, bytes: usize) -> bool {
        let s = self.lock();
        s.queue.len() < self.limits.max_items
            && s.bytes.saturating_add(bytes) <= self.limits.max_bytes
    }

    /// Queue a delivered transaction. Refused, without side effects, when the
    /// same transaction is already waiting or either bound would be exceeded.
    pub fn try_push(&self, item: PushedTx) -> Result<(), PushRefused> {
        let wtxid = item.tx.wtxid();
        let mut s = self.lock();
        if s.wtxids.contains(&wtxid) {
            return Err(PushRefused::AlreadyQueued);
        }
        if s.queue.len() >= self.limits.max_items
            || s.bytes.saturating_add(item.bytes) > self.limits.max_bytes
        {
            return Err(PushRefused::Full);
        }
        s.bytes += item.bytes;
        s.wtxids.insert(wtxid);
        s.queue.push_back(item);
        Ok(())
    }

    /// Take up to `max` waiting transactions, oldest first.
    pub fn drain(&self, max: usize) -> Vec<PushedTx> {
        let mut s = self.lock();
        let n = max.min(s.queue.len());
        let out: Vec<PushedTx> = s.queue.drain(..n).collect();
        for p in &out {
            s.bytes -= p.bytes;
            s.wtxids.remove(&p.tx.wtxid());
        }
        out
    }
}

/// Per-connection push state: what this client was asked to deliver.
#[derive(Default)]
struct PushSession {
    awaiting: Option<Txid>,
    announcements: usize,
}

/// Answer a client-originated `Announcement` or `Transaction` (C-1a), or return
/// `None` to leave the frame to the unchanged responder. Only existing message
/// types are sent back. The mempool lock is held only for a membership check;
/// no lock is held while the caller writes the reply.
fn push_respond(
    msg: &Message,
    mempool: &Mutex<Mempool>,
    inbox: &PushInbox,
    session: &mut PushSession,
    source: std::net::IpAddr,
    guard: Option<&ConnectionGuard>,
) -> Option<Message> {
    match msg {
        Message::Announcement(txid) => {
            // Anything other than a request is "not now": already held, queued,
            // over a bound, or rate-limited. Never a Reject, which a new client
            // reads as "this peer does not accept pushes".
            let decline = Message::InventoryTx(vec![*txid]);
            // One request outstanding per connection: a new offer replaces it.
            session.awaiting = None;
            session.announcements += 1;
            if session.announcements > inbox.limits.max_announcements_per_conn {
                return Some(decline);
            }
            if let Some(g) = guard {
                let h = g.hardening();
                if h.allow_request(g.ip(), h.now_ms(), inbox.limits.announce_cost)
                    .is_err()
                {
                    g.note(Offence::RateAbuse);
                    return Some(decline);
                }
            }
            let held = match mempool.lock() {
                Ok(m) => m.contains(txid),
                Err(p) => p.into_inner().contains(txid),
            };
            // Not declined merely because a transaction with this `txid` is
            // queued: that one may carry a bad signature (H-3). An exact copy is
            // recognised by `wtxid` when it is delivered.
            if held || !inbox.has_room(1) {
                return Some(decline);
            }
            session.awaiting = Some(*txid);
            Some(Message::RequestTx(vec![*txid]))
        }
        Message::Transaction(bytes) => {
            let reject = |code, reason: &str| Message::RejectTransaction {
                code,
                reason: reason.to_string(),
            };
            let Some(expected) = session.awaiting.take() else {
                if let Some(g) = guard {
                    g.note(Offence::InvalidOrdering);
                }
                return Some(reject(RejectCode::Unexpected, "unsolicited transaction"));
            };
            let tx = match Transaction::deserialize(bytes) {
                Ok(t) => t,
                Err(_) => {
                    if let Some(g) = guard {
                        g.note(Offence::MalformedPacket);
                    }
                    return Some(reject(RejectCode::Malformed, "undecodable transaction"));
                }
            };
            let txid = tx.txid();
            if txid != expected {
                if let Some(g) = guard {
                    g.note(Offence::InvalidOrdering);
                }
                return Some(reject(
                    RejectCode::Unexpected,
                    "not the transaction requested",
                ));
            }
            let item = PushedTx {
                txid,
                tx,
                bytes: bytes.len(),
                source,
            };
            match inbox.try_push(item) {
                // Receipt only: whether it is admissible is decided later. Queued
                // meanwhile by another connection is the same receipt.
                Ok(()) | Err(PushRefused::AlreadyQueued) => Some(Message::InventoryTx(vec![txid])),
                Err(PushRefused::Full) => Some(reject(RejectCode::Unexpected, "inbox full")),
            }
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// A running transaction-relay service. Serves relay-eligible transactions from a
/// shared `Arc<Mutex<Mempool>>` over TCP — read-only while serving. Dropping or
/// [`shutdown`](TxRelayService::shutdown)ing it stops the accept loop.
pub struct TxRelayService {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    /// ===== CYCLE 22, PRIORITY 5 =====
    ///
    /// WHAT THE SUPPLIED CYCLE 21 FINDING SAYS, verbatim: "Codex
    /// independently confirmed that the transaction-relay listener is
    /// missing from the correlation coverage."
    ///
    /// IT WAS. This service counted `accepted` and `active` and nothing
    /// else: two integers, which cannot be correlated with one connection.
    /// Its three dispositions -- a hardening refusal, its own
    /// connection-cap refusal, and an admission -- were all SILENT, so a
    /// Path B connection that ended at this listener produced the same
    /// evidence as one that never arrived: nothing. `attribute_boundaries`
    /// then called it `no_node_record`, whose own documentation says "never
    /// read this as the node was fine" -- correct, and no help at all.
    ///
    /// THE SAME TYPE AS THE P2P LISTENER, ON PURPOSE. One shape, one join
    /// key (`conn#<seq> from <peer>`), so the correlation covers both paths
    /// with one piece of code and a reviewer compares like with like. The
    /// listener each record came from travels beside it in the report.
    refusals: Arc<crate::body_net::InboundRefusals>,
    handle: Option<JoinHandle<()>>,
    hardening: Option<SharedHardening>,
}

impl TxRelayService {
    /// Bind and start serving `mempool`'s relayable transactions.
    pub fn bind(
        mempool: Arc<Mutex<Mempool>>,
        addr: impl ToSocketAddrs,
        cfg: TxRelayConfig,
    ) -> Result<TxRelayService, TxRelayError> {
        TxRelayService::bind_inner(mempool, addr, cfg, None, None)
    }

    /// Bind with a Phase-119 hardening context in front of the accept loop.
    ///
    /// **Transport admission only.** Relay semantics — what is advertised, what
    /// is served, and the fact that `Mempool::admit` remains the sole authority —
    /// are untouched: an admitted connection is served by exactly the same code
    /// [`bind`](TxRelayService::bind) serves it with.
    pub fn bind_hardened(
        mempool: Arc<Mutex<Mempool>>,
        addr: impl ToSocketAddrs,
        cfg: TxRelayConfig,
        hardening: SharedHardening,
    ) -> Result<TxRelayService, TxRelayError> {
        TxRelayService::bind_inner(mempool, addr, cfg, Some(hardening), None)
    }

    /// Bind a service that also takes transactions from the clients that dial it
    /// (Phase 127 C-1a): an `Announcement` is answered `RequestTx` or declined,
    /// and the delivered `Transaction` is queued in `inbox` for the node to admit.
    /// Everything else is served exactly as [`bind`](TxRelayService::bind) serves
    /// it.
    pub fn bind_with_push(
        mempool: Arc<Mutex<Mempool>>,
        addr: impl ToSocketAddrs,
        cfg: TxRelayConfig,
        hardening: Option<SharedHardening>,
        inbox: Arc<PushInbox>,
    ) -> Result<TxRelayService, TxRelayError> {
        TxRelayService::bind_inner(mempool, addr, cfg, hardening, Some(inbox))
    }

    fn bind_inner(
        mempool: Arc<Mutex<Mempool>>,
        addr: impl ToSocketAddrs,
        cfg: TxRelayConfig,
        hardening: Option<SharedHardening>,
        push: Option<Arc<PushInbox>>,
    ) -> Result<TxRelayService, TxRelayError> {
        let listener = TcpListener::bind(addr).map_err(|e| TxRelayError::Io(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| TxRelayError::Io(e.to_string()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| TxRelayError::Io(e.to_string()))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::new(AtomicUsize::new(0));
        let refusals = Arc::new(crate::body_net::InboundRefusals::default());

        let handle = {
            let shutdown = Arc::clone(&shutdown);
            let active = Arc::clone(&active);
            let accepted = Arc::clone(&accepted);
            let refusals = Arc::clone(&refusals);
            let hardening = hardening.clone();
            std::thread::spawn(move || {
                accept_loop(
                    listener, mempool, cfg, shutdown, active, accepted, refusals, hardening, push,
                );
            })
        };

        Ok(TxRelayService {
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
    /// PER-CONNECTION DISPOSITIONS FOR THIS LISTENER. CYCLE 22, PRIORITY 5.
    /// See the field for what was missing and what it cost.
    pub fn inbound_refusals(&self) -> &Arc<crate::body_net::InboundRefusals> {
        &self.refusals
    }
    /// Stop the accept loop and join the accept thread.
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

impl Drop for TxRelayService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn accept_loop(
    listener: TcpListener,
    mempool: Arc<Mutex<Mempool>>,
    cfg: TxRelayConfig,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    refusals: Arc<crate::body_net::InboundRefusals>,
    hardening: Option<SharedHardening>,
    push: Option<Arc<PushInbox>>,
) {
    // ONE SEQUENCE NUMBER PER ACCEPT, INCLUDING THE REFUSED ONES. CYCLE 22,
    // PRIORITY 5. `accepted` counts only admissions, so it cannot name a
    // connection this loop turned away -- and those are the ones a Path B
    // EOF is about. The same counter shape the body listener uses.
    let mut seq = 0usize;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                seq += 1;
                // Phase-119 admission, when configured: bans, accept throttle,
                // global and per-address caps. A refused connection never
                // reaches a thread.
                let guard = match &hardening {
                    None => None,
                    Some(h) => match h.admit(peer.ip(), h.now_ms()) {
                        Ok(g) => Some(g),
                        // THE REASON IS RECORDED, NOT DISCARDED. CYCLE 22,
                        // PRIORITY 5. This was `Err(_)`, which is the same
                        // defect cycle 19 corrected on the body listener and
                        // nobody carried across to this one.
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
                    // This loop's own cap, applied after the hardening gate,
                    // so it carries its own label exactly as the body
                    // listener's does: a refusal here is not a `global_cap`
                    // refusal and must not be counted as one.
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
                // ADMITTED, AND RECORDED AS SUCH -- the fact that turns a
                // silence at this listener into evidence in one direction or
                // the other.
                refusals.record_admitted(seq, peer);
                accepted.fetch_add(1, Ordering::SeqCst);
                active.fetch_add(1, Ordering::SeqCst);
                let mempool = Arc::clone(&mempool);
                let shutdown = Arc::clone(&shutdown);
                let active_h = Arc::clone(&active);
                let hardening_h = hardening.clone();
                let push = push.clone();
                std::thread::spawn(move || {
                    handle_conn(
                        stream,
                        peer.ip(),
                        &mempool,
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

fn handle_conn(
    mut stream: TcpStream,
    source: std::net::IpAddr,
    mempool: &Mutex<Mempool>,
    cfg: TxRelayConfig,
    shutdown: &AtomicBool,
    guard: Option<&ConnectionGuard>,
    push: Option<&PushInbox>,
) {
    // WHY THIS CONNECTION ENDS, RECORDED RATHER THAN INFERRED (cycle 16,
    // Priority 3). Compiles to nothing outside a test build; see
    // `crate::conn_trace`. It decides nothing -- every branch below is
    // exactly the branch that was there before.
    let mut trace =
        crate::conn_trace::Conn::accepted(stream.local_addr().ok(), stream.peer_addr().ok());
    trace.worker_entered();
    let mut session = PushSession::default();
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(cfg.net.io_timeout));
    let _ = stream.set_write_timeout(Some(cfg.net.io_timeout));
    let _ = stream.set_nodelay(true);
    // Absolute deadlines (M-3): partial progress never extends them.
    let mut deadlines = InboundDeadlines::for_connection(guard, cfg.net.io_timeout);

    let mut frames = 0u32;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            trace.ending(crate::conn_trace::Terminal::ShutdownFlag, &deadlines, guard);
            trace.ended(guard);
            break;
        }
        let frame = match read_tx_frame(&mut deadlines.io(&mut stream), cfg.net.max_frame_bytes) {
            Ok(f) => f,
            // The connection ends either way; with a hardening context the class
            // of failure is also scored against the peer.
            Err(e) => {
                // BEFORE the classification, so the counters below are the
                // ones this connection's own classification moved -- or did
                // not. A snapshot taken at the end of a test cannot tell
                // "never incremented" from "incremented by someone else".
                trace.ending(
                    match e {
                        TxRelayError::OversizedFrame => crate::conn_trace::Terminal::FrameOversized,
                        TxRelayError::MalformedFrame(_) => {
                            crate::conn_trace::Terminal::FrameMalformed
                        }
                        TxRelayError::PartialFrame => crate::conn_trace::Terminal::FramePartial,
                        TxRelayError::Timeout => crate::conn_trace::Terminal::FrameTimeout,
                        _ => crate::conn_trace::Terminal::FrameOther,
                    },
                    &deadlines,
                    guard,
                );
                if let Some(g) = guard {
                    match e {
                        TxRelayError::OversizedFrame => {
                            g.note(Offence::OversizedPacket);
                        }
                        TxRelayError::MalformedFrame(_) | TxRelayError::PartialFrame => {
                            g.note(Offence::MalformedPacket);
                        }
                        TxRelayError::Timeout => {
                            deadlines.note_timeout(Some(g));
                        }
                        _ => {}
                    }
                }
                trace.ended(guard);
                break;
            }
        };
        frames += 1;
        trace.frame_done(frames);
        if frames > cfg.net.max_frames_per_conn {
            trace.ending(crate::conn_trace::Terminal::FrameLimit, &deadlines, guard);
            trace.ended(guard);
            break;
        }
        // C-1a: with an inbox, a client may offer what it holds. Without one, or
        // for any other request, the unchanged responder answers.
        let pushed = push.and_then(|inbox| {
            let msg = decode_message(&frame).ok()?;
            push_respond(&msg, mempool, inbox, &mut session, source, guard)
        });
        let resp = match pushed {
            Some(m) => encode_message(&m),
            None => tx_respond_bounded(mempool, &frame, cfg.max_advertised),
        };
        if write_frame(&mut deadlines.io(&mut stream), &resp).is_err() {
            trace.ending(crate::conn_trace::Terminal::WriteFailed, &deadlines, guard);
            trace.ended(guard);
            break;
        }
        deadlines.answered();
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// Answer one transaction-family request from the locked mempool, bounding the
/// advertised inventory. Read-only — it never mutates the mempool.
fn tx_respond_bounded(mempool: &Mutex<Mempool>, frame: &[u8], max_advertised: usize) -> Vec<u8> {
    let msg = match decode_message(frame) {
        Ok(m) => m,
        Err(_) => {
            return encode_message(&Message::RejectTransaction {
                code: RejectCode::Malformed,
                reason: "undecodable request".to_string(),
            });
        }
    };
    let guard = match mempool.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    };
    match msg {
        Message::InventoryTx(_) => {
            let mut inv = guard.pending_relay().txids;
            inv.truncate(max_advertised.min(MAX_TXIDS_PER_MSG));
            encode_message(&Message::InventoryTx(inv))
        }
        req => encode_message(&crate::tx_p2p::respond(&*guard, &req)),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    include!("tx_net_tests.rs");
}
