//! Synchronization that never holds the chain lock across network I/O
//! (Phase 123, finding F-1).
//!
//! # The defect this module exists to remove
//!
//! A node serves peers from the same `Mutex<EconomicChain>` it advances. Until
//! now `sync_once` took that lock **once**, for the whole round, and did every
//! socket connect, write, and blocking read inside it:
//!
//! ```text
//!   lock ──► connect ──► write ──► read (up to io_timeout) ──► apply ──► unlock
//!                        └──────── the listener needs this lock ────────┘
//! ```
//!
//! A listener thread answering `GetHeaders` calls
//! [`crate::body_net::ChainSource::with_chain`], which wants the same lock. So
//! while one node was pulling from another it could not answer anything — and
//! when two nodes pulled from each other at the same moment, each held the lock
//! the other needed. Neither could answer until its socket timed out
//! (`NetLimits::io_timeout`, 30 s). Measured on a three-node mesh: two sync
//! iterations in 400 seconds, with followers still at height 0.
//!
//! # The discipline this module keeps
//!
//! ```text
//!   lock ─► read locator ─► unlock
//!                            connect, write, read          (no lock held)
//!                                                lock ─► apply ─► unlock
//! ```
//!
//! Every network operation happens with the mutex released. The lock is taken
//! only to read a locator, to plan requests, and to hand bytes to the coordinator
//! — microseconds each, and [`LockStats`] measures it so the claim is checked
//! rather than asserted.
//!
//! # What is deliberately unchanged
//!
//! The protocol, the frames, the bounds, and the entry points. Headers still
//! enter through [`EconomicChain::add_header`] and bodies still go through the
//! Phase-110 [`BodyDownloader`] into `add_body`. This module reorders *when the
//! lock is held*, and nothing else: the same peers are asked for the same things
//! in the same order, and the same coordinator decides what is accepted.

use super::peer_transport::PeerTarget;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
#[cfg(test)]
use std::net::SocketAddr;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::block_body::Transaction;
use crate::block_validation::header_pow_hash;
use crate::body_net::BodyNetConfig;
use crate::body_p2p::{
    BodyDownloader, BodySyncReport, DeliverOutcome, FRAME_PREFIX_LEN as BODY_PREFIX_LEN,
    Message as BodyMessage, decode_message as decode_body, encode_message as encode_body,
    frame_total_len as body_frame_total_len,
};
use crate::econ_chain::{EconomicChain, HeaderBodyStatus};
use crate::econ_mempool::{Mempool, Txid};
use crate::tx_net::TxRelayConfig;
use crate::tx_p2p::{
    FRAME_PREFIX_LEN as TX_PREFIX_LEN, Message as TxMessage, RelayOutcome, TxRelayState,
    decode_message as decode_tx, encode_message as encode_tx,
    frame_total_len as tx_frame_total_len,
};
use crate::veltrishash::VeltrisHashParams;

use super::NodeError;
use super::push::{AnnounceLedger, BLOCK_OFFERS_PER_ROUND, plan_block_push};

/// How long the chain mutex was actually held during a synchronization round.
///
/// The point of the measurement is the maximum: a round that did network I/O
/// under the lock shows a hold on the order of a socket timeout, while a round
/// that kept the discipline shows one on the order of a chain operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct LockStats {
    /// How many times the chain mutex was taken.
    pub holds: u64,
    /// Total time it was held, in microseconds.
    pub total_micros: u64,
    /// The longest single hold, in microseconds.
    pub max_micros: u64,
}

impl LockStats {
    /// Record one hold.
    fn note(&mut self, micros: u64) {
        self.holds += 1;
        self.total_micros = self.total_micros.saturating_add(micros);
        self.max_micros = self.max_micros.max(micros);
    }

    /// Record a hold that started at `held`, measured to now.
    ///
    /// The caller times the hold itself because only it knows where the guard
    /// was acquired; this keeps the "how long did we make others wait"
    /// bookkeeping in one place instead of scattered subtraction.
    pub fn note_hold(&mut self, held: Instant) {
        self.note_took(held.elapsed());
    }

    /// Record a hold of a known duration.
    pub fn note_took(&mut self, took: std::time::Duration) {
        self.note(took.as_micros().min(u64::MAX as u128) as u64);
    }

    /// Fold another round's measurements into this one.
    pub fn merge(&mut self, other: LockStats) {
        self.holds += other.holds;
        self.total_micros = self.total_micros.saturating_add(other.total_micros);
        self.max_micros = self.max_micros.max(other.max_micros);
    }
}

/// Take a lock, run `f`, release it, and record how long it was held.
///
/// The timer starts **after** acquisition on purpose: what matters is the time
/// this thread makes others wait, not the time it waited itself.
fn with_locked<L, T>(
    lock: &Arc<Mutex<L>>,
    stats: &mut LockStats,
    f: impl FnOnce(&mut L) -> T,
) -> Result<T, NodeError> {
    let mut guard = lock.lock().map_err(|_| NodeError::Unavailable)?;
    let held = Instant::now();
    let out = f(&mut guard);
    let micros = held.elapsed().as_micros().min(u64::MAX as u128) as u64;
    drop(guard);
    stats.note(micros);
    Ok(out)
}

/// Why one peer's round ended.
enum PeerStop {
    /// This peer failed; others are still worth trying.
    Transport,
    /// The chain lock is poisoned; nothing is worth trying.
    Unavailable,
}

// ---------------------------------------------------------------------------
// Bounded peer sessions (H-5)
// ---------------------------------------------------------------------------
//
// Every outbound exchange runs on the node's one loop thread, and a socket
// timeout bounds only a single read or write: a peer sending a byte before each
// timeout kept a read alive indefinitely, and with it the loop — pushed blocks
// and transactions, local sends, mining and shutdown all waited.
//
// A *session* is one call that talks to one configured peer: `pull_headers`,
// `sync_bodies_with_peer` (with its block offers), or `relay_with_peer`. It
// begins before the connection attempt and ends when that call returns. Every
// connect, read and write in it is bounded by the time left to one absolute
// deadline, re-checked before each system call, so partial progress never buys
// more time. No lock is held while waiting; that is unchanged.

/// The longest one session with one configured peer may last (H-5).
pub(super) const PEER_SESSION: Duration = Duration::from_secs(30);

/// How long an operation skips a peer whose session with it failed (H-5).
/// Retry scheduling only: nothing is scored or banned, and nothing persists.
pub(super) const PEER_COOLDOWN: Duration = Duration::from_secs(60);

/// A further request is started only while this much of a session is left
/// (or a quarter of a shorter session). A session that runs short between
/// requests ends normally, not as a failure — the peer answered everything it
/// was asked.
const MIN_EXCHANGE: Duration = Duration::from_secs(5);

/// One peer session's absolute deadline, on the monotonic clock.
pub(super) struct Session {
    deadline: Instant,
    /// Time a new exchange needs left to begin.
    floor: Duration,
}

impl Session {
    /// A session that ends `span` from now.
    pub(super) fn new(span: Duration) -> Session {
        Session {
            deadline: Instant::now() + span,
            floor: MIN_EXCHANGE.min(span / 4),
        }
    }

    /// Time left, or `None` once the deadline has passed.
    fn remaining(&self) -> Option<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    }

    /// An operation's own timeout, capped by the time left. Never zero, which a
    /// socket would read as "no timeout"; an expired session is a failure.
    fn bounded(&self, op: Duration) -> Result<Duration, PeerStop> {
        let left = self.remaining().ok_or(PeerStop::Transport)?;
        Ok(op.min(left).max(Duration::from_millis(1)))
    }

    /// Whether another request/response exchange may begin.
    fn room_for_exchange(&self) -> bool {
        self.remaining().is_some_and(|d| d >= self.floor)
    }

    /// Connect within `min(connect_timeout, time left)`.
    fn connect(&self, addr: &PeerTarget, connect_timeout: Duration) -> Result<TcpStream, PeerStop> {
        let stream = addr
            .connect(self.bounded(connect_timeout)?, self.deadline)
            .map_err(|e| {
                #[cfg(test)]
                eprintln!("PathB session connect: {e}");
                let _ = e;
                PeerStop::Transport
            })?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    /// Fill `buf`, re-bounding the socket timeout before every read so the whole
    /// read ends by the deadline however slowly the bytes arrive.
    fn read_exact(
        &self,
        s: &mut TcpStream,
        mut buf: &mut [u8],
        io: Duration,
    ) -> Result<(), PeerStop> {
        while !buf.is_empty() {
            s.set_read_timeout(Some(self.bounded(io)?))
                .map_err(|_| PeerStop::Transport)?;
            match s.read(buf) {
                Ok(0) => {
                    #[cfg(test)]
                    eprintln!("PathB session read EOF");
                    return Err(PeerStop::Transport);
                }
                Ok(n) => buf = &mut buf[n..],
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Err(PeerStop::Transport),
            }
        }
        Ok(())
    }

    /// Send `buf`, bounded the same way.
    fn write_all(&self, s: &mut TcpStream, mut buf: &[u8], io: Duration) -> Result<(), PeerStop> {
        while !buf.is_empty() {
            s.set_write_timeout(Some(self.bounded(io)?))
                .map_err(|_| PeerStop::Transport)?;
            match s.write(buf) {
                Ok(0) => return Err(PeerStop::Transport),
                Ok(n) => buf = &buf[n..],
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return Err(PeerStop::Transport),
            }
        }
        Ok(())
    }

    /// [`Session::bounded`], for tests: the timeout an operation would get.
    #[cfg(test)]
    pub(super) fn bounded_for_test(&self, op: Duration) -> Option<Duration> {
        self.bounded(op).ok()
    }

    /// [`Session::connect`] with the production connect timeout, for tests.
    #[cfg(test)]
    pub(super) fn connect_for_test(&self, addr: &SocketAddr) -> Result<TcpStream, ()> {
        self.connect(
            &PeerTarget::Direct(*addr),
            crate::frozen_net::NetLimits::default().connect_timeout,
        )
        .map_err(|_| ())
    }

    /// [`Session::write_all`] with the production write timeout, for tests.
    #[cfg(test)]
    pub(super) fn write_all_for_test(&self, s: &mut TcpStream, buf: &[u8]) -> Result<(), ()> {
        self.write_all(s, buf, crate::frozen_net::NetLimits::default().io_timeout)
            .map_err(|_| ())
    }

    /// [`Session::read_exact`] with the production read timeout, for tests.
    #[cfg(test)]
    pub(super) fn read_exact_for_test(&self, s: &mut TcpStream, buf: &mut [u8]) -> Result<(), ()> {
        self.read_exact(s, buf, crate::frozen_net::NetLimits::default().io_timeout)
            .map_err(|_| ())
    }

    /// Read one frame: its fixed prefix, then the declared length — bounded by
    /// `max` before anything is allocated.
    fn read_frame(
        &self,
        s: &mut TcpStream,
        prefix_len: usize,
        total_len: impl Fn(&[u8]) -> Option<usize>,
        max: usize,
        io: Duration,
    ) -> Result<Vec<u8>, PeerStop> {
        let mut prefix = vec![0u8; prefix_len];
        self.read_exact(s, &mut prefix, io)?;
        let total = total_len(&prefix).ok_or(PeerStop::Transport)?;
        if total > max || total < prefix_len {
            return Err(PeerStop::Transport);
        }
        let mut frame = vec![0u8; total];
        frame[..prefix_len].copy_from_slice(&prefix);
        self.read_exact(s, &mut frame[prefix_len..], io)?;
        Ok(frame)
    }
}

/// Which configured peers one outbound operation is skipping, and until when
/// (H-5). Only configured addresses ever enter it, so it holds no more entries
/// than the operator configured. In memory only.
#[derive(Clone, Debug)]
pub(super) struct PeerSchedule {
    /// Each session's deadline.
    pub(super) session: Duration,
    /// How long a peer is skipped after a failed session.
    pub(super) cooldown: Duration,
    until: BTreeMap<PeerTarget, Instant>,
    poll_after: BTreeMap<PeerTarget, Instant>,
    cursors: BTreeMap<PeerTarget, [u8; 32]>,
}

impl PeerSchedule {
    /// A schedule with these bounds.
    pub(super) fn new(session: Duration, cooldown: Duration) -> PeerSchedule {
        PeerSchedule {
            session,
            cooldown,
            until: BTreeMap::new(),
            poll_after: BTreeMap::new(),
            cursors: BTreeMap::new(),
        }
    }

    /// Whether `addr` is cooling down: skip it, without waiting.
    pub(super) fn cooling<T: Copy + Into<PeerTarget>>(&self, addr: &T) -> bool {
        let addr = (*addr).into();
        self.until.get(&addr).is_some_and(|t| Instant::now() < *t)
    }

    /// Fresh onion sessions consume the shared connector/proof verification
    /// budget. Defer successful polls without sleeping on the mining thread.
    /// This is a client cadence, not a change to inbound or failure budgets.
    pub(super) fn waiting(&self, addr: &PeerTarget) -> bool {
        self.cooling(addr)
            || self
                .poll_after
                .get(addr)
                .is_some_and(|t| Instant::now() < *t)
    }

    fn cursor(&self, addr: PeerTarget) -> Option<[u8; 32]> {
        self.cursors.get(&addr).copied()
    }
    fn advance(&mut self, addr: PeerTarget, next: Option<[u8; 32]>) {
        if addr.anonymous() {
            if let Some(cursor) = next {
                self.cursors.insert(addr, cursor);
            } else {
                self.cursors.remove(&addr);
            }
        }
    }

    /// Record how a session with `addr` ended. A failure starts its cooldown now;
    /// a session that completed without one clears it.
    pub(super) fn record(&mut self, addr: impl Into<PeerTarget>, failed: bool) {
        let addr = addr.into();
        #[cfg(test)]
        eprintln!(
            "PathB session result anonymous={} failed={failed}",
            addr.anonymous()
        );
        if failed {
            self.poll_after.remove(&addr);
            self.cursors.remove(&addr);
            self.until.insert(addr, Instant::now() + self.cooldown);
        } else {
            self.until.remove(&addr);
            if addr.anonymous() {
                self.poll_after
                    .insert(addr, Instant::now() + Duration::from_secs(10));
            }
        }
    }
}

impl Default for PeerSchedule {
    fn default() -> PeerSchedule {
        PeerSchedule::new(PEER_SESSION, PEER_COOLDOWN)
    }
}

// ---------------------------------------------------------------------------
// Headers
// ---------------------------------------------------------------------------

/// A block locator: the tip, then exponentially older identities, always ending
/// at genesis. Purely a hint for the responder — it decides what to send, and
/// the coordinator decides what to accept.
fn locator_for(chain: &crate::frozen_chain::FrozenChain, max: usize) -> Vec<[u8; 32]> {
    let hashes = chain.block_hashes();
    let mut out = Vec::new();
    if hashes.is_empty() || max == 0 {
        return out;
    }
    let mut i = hashes.len() - 1;
    let mut step = 1usize;
    let mut dense = 0usize;
    loop {
        out.push(hashes[i]);
        if out.len() >= max || i == 0 {
            break;
        }
        dense += 1;
        if dense > 10 {
            step = step.saturating_mul(2);
        }
        i = i.saturating_sub(step);
    }
    if out.len() < max && *out.last().unwrap_or(&hashes[0]) != hashes[0] {
        out.push(hashes[0]);
    }
    out
}

/// Reports how many headers the coordinator accepted, whether the peer actually
/// **answered** — sent a well-formed `Headers` reply, even an empty one; a
/// connection that is accepted and then goes quiet is not an answer — and
/// whether the session **failed** (H-5): it could not connect, timed out, ran
/// past its deadline mid-exchange, or broke the protocol, including by sending
/// more headers than were asked for.
pub(super) struct HeaderPull {
    pub(super) accepted: usize,
    pub(super) answered: bool,
    pub(super) failed: bool,
}

/// What one relay sweep achieved.
///
/// `gained` and `sessions_completed` are independent, and the distinction is
/// the whole point of this type. A session with a peer that has nothing to
/// offer is a *successful* session that gains no transaction: at height 0
/// with an empty mempool `gained` is 0 on success and on failure alike, and
/// `gained` is carried out of the transport-failure arm too. So `gained` must
/// never be read as evidence that relay works. `sessions_completed` is that
/// evidence.
///
/// Both describe one sweep only. A sweep that aborts with
/// `NodeError::Unavailable` returns `Err` and reports neither, so a caller
/// accumulating `sessions_completed` can undercount but never overcount.
pub(super) struct RelayRound {
    /// Transactions admitted from peers during the sweep.
    pub(super) gained: usize,
    /// Peer sessions that completed without a transport failure.
    pub(super) sessions_completed: u64,
    /// Peer sessions that ended in a transport failure. Each one starts a
    /// [`PEER_COOLDOWN`] during which that peer is skipped without being
    /// dialled, so this is the number that explains a silent node.
    pub(super) sessions_failed: u64,
    /// Configured peers this sweep skipped because they were still cooling
    /// down. Counted once per sweep, not once per retry round, so it is a
    /// count of PEERS and never exceeds `peers.len()`.
    pub(super) peers_cooling: u64,
}

/// Pull headers from one peer and feed each through the coordinator, holding the
/// chain lock only to read a locator and to apply what arrived.
///
/// The frozen header client ([`crate::frozen_net::connect_and_sync`]) drives a
/// `FrozenChain` directly, which a node cannot hand out: its chain is owned by
/// the coordinator, and **`EconomicChain::add_header` is the only way a header
/// may enter**. So this speaks the same unchanged protocol — the same frames,
/// the same locator, the same bounds — and hands every returned header to the
/// coordinator, which validates it exactly as it always has. Nothing about
/// header validation is duplicated here; this is transport only.
///
/// One session with `peer`, bounded by `span` (H-5).
pub(super) fn pull_headers_target(
    chain: &Arc<Mutex<EconomicChain>>,
    peer: PeerTarget,
    stats: &mut LockStats,
    span: Duration,
) -> Result<HeaderPull, NodeError> {
    use crate::frozen_net::NetLimits;
    use crate::frozen_p2p::{
        FRAME_PREFIX_LEN, Limits, Message, decode_message, encode_message, frame_total_len,
    };

    let net = NetLimits::default();
    let limits = Limits::default();
    let session = Session::new(span);
    let mut out = HeaderPull {
        accepted: 0,
        answered: false,
        failed: false,
    };
    let mut stream = match session.connect(&peer, net.connect_timeout) {
        Ok(s) => s,
        Err(_) => {
            out.failed = true;
            return Ok(out);
        }
    };

    // Ask repeatedly: a peer answers at most `batch` headers per request, so a
    // long gap takes several rounds — all inside this one session.
    for _ in 0..limits.batch.max(1) {
        if !session.room_for_exchange() {
            break;
        }
        let locator = with_locked(chain, stats, |c| {
            locator_for(c.frozen_chain(), limits.max_locator as usize)
        })?;
        let request = encode_message(&Message::GetHeaders {
            max: limits.batch,
            locator,
        });
        let frame = session
            .write_all(&mut stream, &request, net.io_timeout)
            .and_then(|()| {
                session.read_frame(
                    &mut stream,
                    FRAME_PREFIX_LEN,
                    |p| frame_total_len(p).ok(),
                    net.max_frame_bytes,
                    net.io_timeout,
                )
            });
        let headers = match frame.ok().and_then(|f| decode_message(&f).ok()) {
            Some(Message::Headers(hs)) => hs,
            _ => {
                out.failed = true;
                break;
            }
        };
        // More headers than were asked for is not an answer to the request
        // (H-5): refused before any of them reaches the coordinator.
        if headers.len() > limits.batch as usize {
            out.failed = true;
            break;
        }
        out.answered = true;
        if headers.is_empty() {
            break;
        }
        // Everything above happened with the lock released; only the handoff to
        // the coordinator takes it back.
        let gained = with_locked(chain, stats, |c| {
            let mut gained = 0usize;
            for h in &headers {
                // The coordinator decides: a duplicate or an unknown parent is a
                // normal answer here, not an error. A header accepted but not
                // retained under the side-state budget (H-7) is no gain, so a
                // peer resending side state that never fits ends the session.
                if let Ok(id) = c.add_header(h) {
                    if c.block_status(&id).is_some() {
                        gained += 1;
                    }
                }
            }
            gained
        })?;
        out.accepted += gained;
        if gained == 0 {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
    Ok(out)
}

// ---------------------------------------------------------------------------
// Bodies
// ---------------------------------------------------------------------------

/// What one peer contributed.
struct PeerOutcome {
    next_cursor: Option<[u8; 32]>,
    delivered: usize,
    reorged: bool,
    not_found: usize,
    /// The session failed (H-5): no connection, a timeout, the deadline passed
    /// mid-exchange, or a protocol violation.
    failed: bool,
}

/// One request, one response, inside `session` — with no lock held.
fn body_rpc(
    session: &Session,
    stream: &mut TcpStream,
    request: &[u8],
    cfg: &BodyNetConfig,
) -> Result<Vec<u8>, PeerStop> {
    session.write_all(stream, request, cfg.net.io_timeout)?;
    session.read_frame(
        stream,
        BODY_PREFIX_LEN,
        |p| body_frame_total_len(p).ok(),
        cfg.net.max_frame_bytes,
        cfg.net.io_timeout,
    )
}

/// Synchronize bodies from one peer over one connection, driving the shared
/// [`BodyDownloader`]. The plan is computed under the lock, the fetch happens
/// with it released, and each delivery takes it back for one `add_body`.
#[allow(clippy::too_many_arguments)]
fn sync_bodies_with_peer(
    peer: u64,
    addr: PeerTarget,
    chain: &Arc<Mutex<EconomicChain>>,
    dl: &mut BodyDownloader,
    cfg: &BodyNetConfig,
    magic: u32,
    pow: &VeltrisHashParams,
    stats: &mut LockStats,
    offer: Option<&mut AnnounceLedger>,
    span: Duration,
    cursor: Option<[u8; 32]>,
) -> Result<PeerOutcome, PeerStop> {
    let mut out = PeerOutcome {
        next_cursor: None,
        delivered: 0,
        reorged: false,
        not_found: 0,
        failed: false,
    };
    // One session for everything this call says to this peer (H-5).
    let session = Session::new(span);
    let mut stream = match session.connect(&addr, cfg.net.connect_timeout) {
        Ok(s) => s,
        Err(_) => {
            out.failed = true;
            return Ok(out);
        }
    };

    let result = (|| -> Result<(), PeerStop> {
        // Capability: an inventory request. A body-capable peer answers with an
        // inventory; a header-only peer rejects the body-magic frame, which is a
        // benign "no body support" rather than a fault.
        let inv = if let Some((ids, next)) = anonymous_inventory(
            &session,
            &mut stream,
            addr,
            cursor,
            false,
            cfg.net.io_timeout,
        )? {
            out.next_cursor = next;
            ids
        } else {
            let inv_resp = body_rpc(
                &session,
                &mut stream,
                &encode_body(&BodyMessage::InventoryBodies(Vec::new())),
                cfg,
            )?;
            match decode_body(&inv_resp).map_err(|_| PeerStop::Transport)? {
                BodyMessage::InventoryBodies(hs) => hs,
                _ => return Err(PeerStop::Transport),
            }
        };
        for h in inv {
            dl.note_available(peer, h);
        }

        'session: loop {
            if !session.room_for_exchange() {
                break;
            }
            let plan = with_locked(chain, stats, |c| {
                dl.plan_for_peer(c, peer, cfg.max_requests_per_peer)
            })
            .map_err(|_| PeerStop::Unavailable)?;
            if plan.is_empty() {
                break;
            }
            let mut progressed = false;
            for hash in plan {
                // Out of time between requests: end normally. Requests planned
                // but not sent are released by `on_disconnect` below.
                if !session.room_for_exchange() {
                    break 'session;
                }
                let resp = match body_rpc(
                    &session,
                    &mut stream,
                    &encode_body(&BodyMessage::RequestBodies(vec![hash])),
                    cfg,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        // The socket failed mid-request: release the in-flight
                        // entry so another peer can serve this body next round.
                        dl.cancel(&hash);
                        return Err(e);
                    }
                };
                match decode_body(&resp).map_err(|_| PeerStop::Transport)? {
                    BodyMessage::BlockBody { header, body } => {
                        // Bind the response to the request: the delivered
                        // header's identity must equal the hash we asked for.
                        // Pure computation — deliberately not under the lock.
                        if header_pow_hash(magic, &header, pow) != hash {
                            dl.cancel(&hash);
                            return Err(PeerStop::Transport);
                        }
                        let (outcome, dropped) = with_locked(chain, stats, |c| {
                            let o = dl.deliver(c, &header, &body);
                            // Stored, then at once dropped by the side-state
                            // budget (H-7): not asked again from this peer in
                            // this round, or the round would fetch it forever.
                            let kept = matches!(
                                c.block_status(&hash),
                                Some(s) if s != HeaderBodyStatus::HeaderOnly
                            );
                            (o, !kept)
                        })
                        .map_err(|_| PeerStop::Unavailable)?;
                        if dropped && matches!(outcome, Ok(DeliverOutcome::Stored)) {
                            dl.mark_failed(hash, peer);
                        }
                        match outcome {
                            Ok(DeliverOutcome::Advanced { .. }) => {
                                out.delivered += 1;
                                progressed = true;
                            }
                            Ok(DeliverOutcome::Reorged { .. }) => {
                                out.delivered += 1;
                                out.reorged = true;
                                progressed = true;
                            }
                            Ok(DeliverOutcome::Stored | DeliverOutcome::Orphan) => {
                                out.delivered += 1;
                                progressed = true;
                            }
                            Ok(DeliverOutcome::Duplicate) => {}
                            Err(_) => {
                                // A bad body from this peer: do not re-request it
                                // from the same peer; another may still serve it.
                                dl.mark_failed(hash, peer);
                            }
                        }
                    }
                    BodyMessage::BodyNotFound(_) => {
                        dl.on_not_found(&hash);
                        out.not_found += 1;
                    }
                    BodyMessage::RejectBody { .. } => {
                        dl.cancel(&hash);
                    }
                    _ => {
                        dl.cancel(&hash);
                        return Err(PeerStop::Transport);
                    }
                }
            }
            if !progressed {
                break;
            }
        }

        // C-1a (P2P-2): bring this peer up to this node's active tip, over the
        // connection this node opened, so a node nobody dials still gets its
        // blocks out.
        if let Some(ledger) = offer {
            if session.room_for_exchange() {
                offer_blocks(&session, &mut stream, addr, chain, ledger, cfg, stats)?;
            }
        }
        Ok(())
    })();

    let _ = stream.shutdown(Shutdown::Both);
    // Release this peer's in-flight requests so a disconnect never strands them;
    // the next round re-fetches its inventory.
    dl.on_disconnect(peer);
    match result {
        Ok(()) => Ok(out),
        // A peer that failed after delivering something still delivered it.
        Err(PeerStop::Transport) => {
            out.failed = true;
            Ok(out)
        }
        Err(PeerStop::Unavailable) => Err(PeerStop::Unavailable),
    }
}

/// Offer one peer the active blocks it lacks (C-1a, P2P-2), on a body
/// connection already open to it.
///
/// Its tip comes from the existing header `Tip` request — the port routes frames
/// by magic, so the header responder answers on this connection. What to offer is
/// planned under the chain lock ([`plan_block_push`]); every read and write
/// happens with it released. The chain lock is taken again only to copy a block's
/// bytes out.
fn offer_blocks(
    session: &Session,
    stream: &mut TcpStream,
    addr: PeerTarget,
    chain: &Arc<Mutex<EconomicChain>>,
    ledger: &mut AnnounceLedger,
    cfg: &BodyNetConfig,
    stats: &mut LockStats,
) -> Result<(), PeerStop> {
    use crate::frozen_p2p::{
        FRAME_PREFIX_LEN as HEADER_PREFIX_LEN, Message as HeaderMessage,
        decode_message as decode_header, encode_message as encode_header,
        frame_total_len as header_frame_total_len,
    };
    if !ledger.push_allowed_target(addr, Instant::now()) {
        return Ok(());
    }
    let ours = with_locked(chain, stats, |c| {
        let t = c.economic_tip();
        (t.height, t.hash)
    })
    .map_err(|_| PeerStop::Unavailable)?;
    session.write_all(
        stream,
        &encode_header(&HeaderMessage::Tip {
            height: ours.0,
            hash: ours.1,
        }),
        cfg.net.io_timeout,
    )?;
    let frame = session.read_frame(
        stream,
        HEADER_PREFIX_LEN,
        |p| header_frame_total_len(p).ok(),
        cfg.net.max_frame_bytes,
        cfg.net.io_timeout,
    )?;
    let peer_tip = match decode_header(&frame) {
        Ok(HeaderMessage::Tip { height, hash }) => (height, hash),
        _ => return Ok(()),
    };

    let planned = with_locked(chain, stats, |c| {
        plan_block_push(c, peer_tip, BLOCK_OFFERS_PER_ROUND)
    })
    .map_err(|_| PeerStop::Unavailable)?;
    let offer = ledger.plan_target(addr, &planned, &BTreeSet::new(), Instant::now());
    for id in offer {
        if !session.room_for_exchange() {
            break;
        }
        let resp = body_rpc(
            session,
            stream,
            &encode_body(&BodyMessage::BodyAnnouncement(id)),
            cfg,
        )?;
        match decode_body(&resp).map_err(|_| PeerStop::Transport)? {
            BodyMessage::RequestBodies(ids) if ids == [id] => {
                ledger.mark_target(addr, id, Instant::now());
                let block = with_locked(chain, stats, |c| {
                    c.header_by_hash(&id)
                        .zip(c.body_by_hash(&id))
                        .map(|(h, b)| (h.serialize(), b.serialize()))
                })
                .map_err(|_| PeerStop::Unavailable)?;
                // Gone since it was planned (a reorganization): the next offer
                // replaces the peer's request.
                let Some((header, body)) = block else {
                    continue;
                };
                let resp = body_rpc(
                    session,
                    stream,
                    &encode_body(&BodyMessage::BlockBody { header, body }),
                    cfg,
                )?;
                match decode_body(&resp).map_err(|_| PeerStop::Transport)? {
                    // Received by the peer — no more. Its node judges it.
                    BodyMessage::InventoryBodies(_) | BodyMessage::RejectBody { .. } => {}
                    _ => return Err(PeerStop::Transport),
                }
            }
            // Already known, queued, or not now.
            BodyMessage::InventoryBodies(_) => ledger.mark_target(addr, id, Instant::now()),
            // An older node that serves only pulls answers any offer with a
            // rejection, which costs nobody any score.
            BodyMessage::RejectBody { .. } => {
                ledger.mark_no_push_target(addr, Instant::now());
                break;
            }
            _ => return Err(PeerStop::Transport),
        }
    }
    Ok(())
}

/// Synchronize bodies from a set of peers, never holding the chain lock across
/// network I/O. Retries across peers for up to `cfg.max_rounds`; header-only and
/// unreachable peers are skipped benignly. In the first round, each peer is also
/// offered the active blocks it lacks ([`offer_blocks`], C-1a).
pub(super) fn sync_bodies_targets(
    chain: &Arc<Mutex<EconomicChain>>,
    peers: &[(u64, PeerTarget)],
    cfg: &BodyNetConfig,
    stats: &mut LockStats,
    ledger: &mut AnnounceLedger,
    schedule: &mut PeerSchedule,
) -> Result<BodySyncReport, NodeError> {
    let (magic, pow, mut dl, start_height) = with_locked(chain, stats, |c| {
        (
            c.network_magic(),
            c.pow_params(),
            BodyDownloader::for_chain(c, cfg.download),
            c.economic_tip().height,
        )
    })?;
    let mut report = BodySyncReport {
        delivered: 0,
        advanced_to: start_height,
        reorged: false,
        not_found: 0,
    };

    for round in 0..cfg.max_rounds {
        let (before_tip, before_h) = with_locked(chain, stats, |c| {
            let t = c.economic_tip();
            (t.hash, t.height)
        })?;
        let mut progressed = false;
        for (pid, addr) in peers {
            // A peer whose last session failed is skipped, without waiting (H-5).
            if schedule.waiting(addr) {
                continue;
            }
            // Offers ride the first round's connection only: one catch-up per
            // peer per call, never one per retry round.
            let offer = if round == 0 { Some(&mut *ledger) } else { None };
            let span = schedule.session;
            match sync_bodies_with_peer(
                *pid,
                *addr,
                chain,
                &mut dl,
                cfg,
                magic,
                &pow,
                stats,
                offer,
                span,
                schedule.cursor(*addr),
            ) {
                Ok(o) => {
                    schedule.record(*addr, o.failed);
                    if !o.failed {
                        schedule.advance(*addr, o.next_cursor);
                    }
                    report.delivered += o.delivered;
                    report.not_found += o.not_found;
                    report.reorged = report.reorged || o.reorged;
                    if o.delivered > 0 {
                        progressed = true;
                    }
                }
                Err(PeerStop::Unavailable) => return Err(NodeError::Unavailable),
                Err(PeerStop::Transport) => {}
            }
        }
        let (after_tip, after_h) = with_locked(chain, stats, |c| {
            let t = c.economic_tip();
            (t.hash, t.height)
        })?;
        if !progressed && after_tip == before_tip && after_h == before_h {
            break;
        }
    }

    report.advanced_to = with_locked(chain, stats, |c| c.economic_tip().height)?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// Transactions
// ---------------------------------------------------------------------------

/// Pull relayable transactions from one peer, holding the mempool lock only to
/// plan and to admit.
///
/// The same defect the chain had, in the same shape: the relay listener answers
/// from `Arc<Mutex<Mempool>>`, so a relay round that held that lock across a
/// socket read stopped the node answering relay requests for as long as the read
/// took. Admission is unchanged — [`Mempool::admit`], through
/// [`TxRelayState::deliver`], remains the sole authority.
fn relay_with_peer(
    peer: u64,
    addr: PeerTarget,
    mempool: &Arc<Mutex<Mempool>>,
    state: &mut TxRelayState,
    ledger: &mut AnnounceLedger,
    cfg: &TxRelayConfig,
    stats: &mut LockStats,
    span: Duration,
    cursor: Option<[u8; 32]>,
) -> Result<(usize, bool, Option<[u8; 32]>), PeerStop> {
    // One session for everything this call says to this peer (H-5).
    let session = Session::new(span);
    let Ok(mut stream) = session.connect(&addr, cfg.net.connect_timeout) else {
        return Ok((0, true, None));
    };

    let mut next_cursor = None;
    let mut accepted = 0usize;
    let result = (|| -> Result<(), PeerStop> {
        let inv = if let Some((ids, next)) = anonymous_inventory(
            &session,
            &mut stream,
            addr,
            cursor,
            true,
            cfg.net.io_timeout,
        )? {
            next_cursor = next;
            ids
        } else {
            let inv_resp = tx_rpc(
                &session,
                &mut stream,
                &encode_tx(&TxMessage::InventoryTx(Vec::new())),
                cfg,
            )?;
            match decode_tx(&inv_resp).map_err(|_| PeerStop::Transport)? {
                TxMessage::InventoryTx(ids) => ids,
                _ => return Err(PeerStop::Transport),
            }
        };
        let advertised: BTreeSet<Txid> = inv.iter().copied().collect();
        for id in inv {
            state.note_available(peer, id);
        }

        'session: loop {
            if !session.room_for_exchange() {
                break;
            }
            let plan = with_locked(mempool, stats, |m| {
                state.plan_for_peer(m, peer, cfg.max_requests_per_peer)
            })
            .map_err(|_| PeerStop::Unavailable)?;
            if plan.is_empty() {
                break;
            }
            let mut progressed = false;
            for req in plan {
                // Out of time between requests: end normally. Requests planned
                // but not sent are released by `on_disconnect` below.
                if !session.room_for_exchange() {
                    break 'session;
                }
                let resp = match tx_rpc(
                    &session,
                    &mut stream,
                    &encode_tx(&TxMessage::RequestTx(vec![req.txid])),
                    cfg,
                ) {
                    Ok(r) => r,
                    Err(e) => {
                        state.cancel(&req.txid);
                        return Err(e);
                    }
                };
                match decode_tx(&resp).map_err(|_| PeerStop::Transport)? {
                    TxMessage::Transaction(bytes) => {
                        // Deserialization and the identity check are pure
                        // computation, and stay outside the lock.
                        let tx = match Transaction::deserialize(&bytes) {
                            Ok(t) => t,
                            Err(_) => {
                                state.mark_failed(req.txid, peer);
                                continue;
                            }
                        };
                        if tx.txid() != req.txid {
                            state.cancel(&req.txid);
                            return Err(PeerStop::Transport);
                        }
                        let outcome = with_locked(mempool, stats, |m| state.deliver(m, tx))
                            .map_err(|_| PeerStop::Unavailable)?;
                        match outcome {
                            RelayOutcome::Accepted { .. } => {
                                accepted += 1;
                                progressed = true;
                            }
                            RelayOutcome::Orphan { .. } => progressed = true,
                            RelayOutcome::Duplicate { .. } | RelayOutcome::Rejected { .. } => {}
                        }
                    }
                    TxMessage::TransactionNotFound(_) => {
                        state.on_not_found(&req.txid);
                    }
                    TxMessage::RejectTransaction { .. } => {
                        state.cancel(&req.txid);
                    }
                    _ => {
                        state.cancel(&req.txid);
                        return Err(PeerStop::Transport);
                    }
                }
            }
            if !progressed {
                break;
            }
        }

        // C-1a: offer this peer what this node holds and the peer did not just
        // advertise, so a node nobody dials still gets its transactions out. The
        // mempool lock is taken to plan and to read bytes, never across I/O.
        let now = Instant::now();
        if ledger.push_allowed_target(addr, now) {
            let candidates = with_locked(mempool, stats, |m| m.pending_relay().txids)
                .map_err(|_| PeerStop::Unavailable)?;
            let offer = ledger.plan_target(addr, &candidates, &advertised, now);
            for txid in offer {
                if !session.room_for_exchange() {
                    break;
                }
                let resp = tx_rpc(
                    &session,
                    &mut stream,
                    &encode_tx(&TxMessage::Announcement(txid)),
                    cfg,
                )?;
                match decode_tx(&resp).map_err(|_| PeerStop::Transport)? {
                    TxMessage::RequestTx(ids) if ids == [txid] => {
                        ledger.mark_target(addr, txid, Instant::now());
                        let bytes =
                            with_locked(mempool, stats, |m| m.get(&txid).map(|t| t.serialize()))
                                .map_err(|_| PeerStop::Unavailable)?;
                        // Gone since it was planned (mined, or evicted): the next
                        // offer replaces the peer's request.
                        let Some(bytes) = bytes else { continue };
                        let resp = tx_rpc(
                            &session,
                            &mut stream,
                            &encode_tx(&TxMessage::Transaction(bytes)),
                            cfg,
                        )?;
                        match decode_tx(&resp).map_err(|_| PeerStop::Transport)? {
                            // Received by the peer; whether it is admissible is
                            // its node's decision, taken later.
                            TxMessage::InventoryTx(_) | TxMessage::RejectTransaction { .. } => {}
                            _ => return Err(PeerStop::Transport),
                        }
                    }
                    // Already held, queued, or not now.
                    TxMessage::InventoryTx(_) => ledger.mark_target(addr, txid, Instant::now()),
                    // An older node that serves only pulls: it answers any offer
                    // with a rejection, which costs nobody any score.
                    TxMessage::RejectTransaction { .. } => {
                        ledger.mark_no_push_target(addr, Instant::now());
                        break;
                    }
                    _ => return Err(PeerStop::Transport),
                }
            }
        }
        Ok(())
    })();

    let _ = stream.shutdown(Shutdown::Both);
    state.on_disconnect(peer);
    match result {
        Ok(()) => Ok((accepted, false, next_cursor)),
        // What was admitted before the failure stays admitted.
        Err(PeerStop::Transport) => Ok((accepted, true, None)),
        Err(PeerStop::Unavailable) => Err(PeerStop::Unavailable),
    }
}

/// One request, one response, on the transaction transport, inside `session` —
/// with no lock held.
fn tx_rpc(
    session: &Session,
    stream: &mut TcpStream,
    request: &[u8],
    cfg: &TxRelayConfig,
) -> Result<Vec<u8>, PeerStop> {
    session.write_all(stream, request, cfg.net.io_timeout)?;
    session.read_frame(
        stream,
        TX_PREFIX_LEN,
        |p| tx_frame_total_len(p).ok(),
        cfg.net.max_frame_bytes,
        cfg.net.io_timeout,
    )
}

/// Pull relayable transactions from every peer, never holding the mempool lock
/// across network I/O. Returns how many were admitted.
pub(super) fn relay_transactions_targets(
    mempool: &Arc<Mutex<Mempool>>,
    state: &mut TxRelayState,
    ledger: &mut AnnounceLedger,
    peers: &[(u64, PeerTarget)],
    cfg: &TxRelayConfig,
    stats: &mut LockStats,
    schedule: &mut PeerSchedule,
) -> Result<RelayRound, NodeError> {
    let mut total = 0usize;
    let mut sessions_completed = 0u64;
    let mut sessions_failed = 0u64;
    // Counted on the FIRST retry round only: a peer cooling for the whole sweep
    // would otherwise be counted `max_rounds` times and the gauge would exceed
    // the number of peers that exist.
    let mut peers_cooling = 0u64;
    for round_index in 0..cfg.max_rounds {
        let mut progressed = false;
        for (pid, addr) in peers {
            // A peer whose last session failed is skipped, without waiting (H-5).
            if schedule.waiting(addr) {
                if round_index == 0 {
                    peers_cooling += 1;
                }
                continue;
            }
            let span = schedule.session;
            match relay_with_peer(
                *pid,
                *addr,
                mempool,
                state,
                ledger,
                cfg,
                stats,
                span,
                schedule.cursor(*addr),
            ) {
                Ok((n, failed, next)) => {
                    schedule.record(*addr, failed);
                    if !failed {
                        schedule.advance(*addr, next);
                        // `failed == false` is the relay success condition: connect, the
                        // inventory request and every `tx_rpc` round-trip completed. It is
                        // deliberately not `n > 0`; see `RelayRound`.
                        sessions_completed += 1;
                    } else {
                        sessions_failed += 1;
                    }
                    total += n;
                    if n > 0 {
                        progressed = true;
                    }
                }
                Err(PeerStop::Unavailable) => return Err(NodeError::Unavailable),
                Err(PeerStop::Transport) => {}
            }
        }
        if !progressed {
            break;
        }
    }
    Ok(RelayRound {
        gained: total,
        sessions_completed,
        sessions_failed,
        peers_cooling,
    })
}

/// One bounded AP1 page; native direct protocol is untouched. Cursors are
/// configured-endpoint state, never source identity or evidence of uniqueness.
fn anonymous_inventory(
    session: &Session,
    stream: &mut TcpStream,
    addr: PeerTarget,
    cursor: Option<[u8; 32]>,
    relay: bool,
    timeout: Duration,
) -> Result<Option<(Vec<[u8; 32]>, Option<[u8; 32]>)>, PeerStop> {
    #[cfg(feature = "experimental-ap1")]
    if addr.anonymous() {
        use crate::anonymous_admission::{Service, paging};
        let service = if relay {
            Service::Transactions
        } else {
            Service::Blocks
        };
        let request = paging::encode(&paging::Message::Request { service, cursor })
            .map_err(|_| PeerStop::Transport)?;
        session.write_all(stream, &request, timeout)?;
        let frame = session.read_frame(
            stream,
            9,
            |p| paging::frame_len(p).ok(),
            paging::MAX,
            timeout,
        )?;
        let paging::Message::Response {
            service: got,
            next,
            done,
            ids,
        } = paging::decode(&frame).map_err(|_| PeerStop::Transport)?
        else {
            return Err(PeerStop::Transport);
        };
        if service != got || (!done && (next.is_none() || next == cursor)) {
            return Err(PeerStop::Transport);
        }
        return Ok(Some((ids, if done { None } else { next })));
    }
    let _ = (session, stream, addr, cursor, relay, timeout);
    Ok(None)
}

#[cfg(test)]
pub(super) fn pull_headers(
    chain: &Arc<Mutex<EconomicChain>>,
    peer: SocketAddr,
    stats: &mut LockStats,
    span: Duration,
) -> Result<HeaderPull, NodeError> {
    pull_headers_target(chain, peer.into(), stats, span)
}

#[cfg(all(test, feature = "experimental-ap1"))]
mod path_b_unit {
    use super::*;
    use crate::{
        anonymous_admission::{Service, paging},
        econ_node::peer_transport::TorDial,
    };
    fn peer(relay: bool) -> PeerTarget {
        PeerTarget::Onion {
            host: *b"vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion",
            port: 29444,
            relay,
            dial: TorDial {
                socks5: "127.0.0.1:9050".parse().unwrap(),
                max_difficulty: 0,
                max_attempts: 1,
                timeout_seconds: 2,
            },
        }
    }
    #[test]
    fn path_b_success_poll_is_nonblocking_and_separate_from_failure_cooldown() {
        let a = peer(false);
        let b = peer(true);
        let direct = PeerTarget::Direct("127.0.0.1:29444".parse().unwrap());
        let mut s = PeerSchedule::default();
        s.record(a, false);
        assert!(s.waiting(&a));
        assert!(!s.cooling(&a));
        assert!(!s.waiting(&b));
        assert!(
            s.poll_after[&a].saturating_duration_since(Instant::now()) <= Duration::from_secs(10)
        );
        s.poll_after
            .insert(a, Instant::now() - Duration::from_secs(1));
        assert!(!s.waiting(&a));
        s.record(direct, false);
        assert!(!s.waiting(&direct));
        s.advance(a, Some([7; 32]));
        assert_eq!(s.cursor(a), Some([7; 32]));
        assert_eq!(s.cursor(b), None);
        s.record(a, true);
        assert!(s.cooling(&a));
        assert!(s.waiting(&a));
        assert_eq!(s.cursor(a), None);
        assert_eq!(s.cooldown, Duration::from_secs(60));
        assert!(!s.poll_after.contains_key(&a));
        let mut ledger = AnnounceLedger::new(super::super::push::AnnounceLimits::default());
        let now = Instant::now();
        ledger.mark_target(a, [1; 32], now);
        assert!(
            ledger
                .plan_target(a, &[[1; 32]], &BTreeSet::new(), now)
                .is_empty()
        );
        assert_eq!(
            ledger.plan_target(b, &[[1; 32]], &BTreeSet::new(), now),
            vec![[1; 32]]
        );
        ledger.mark_no_push_target(a, now);
        assert!(!ledger.push_allowed_target(a, now));
        assert!(ledger.push_allowed_target(b, now));
    }
    #[test]
    fn path_b_outbound_pages_require_service_progress_and_bound_response() {
        for (service, next, done, valid) in [
            (Service::Blocks, Some([2; 32]), false, true),
            (Service::Blocks, None, true, true),
            (Service::Transactions, Some([2; 32]), false, false),
            (Service::Blocks, Some([1; 32]), false, false),
        ] {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let mut c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let (mut server, _) = l.accept().unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let worker = std::thread::spawn(move || {
                let mut prefix = [0; 9];
                server.read_exact(&mut prefix).unwrap();
                let mut tail = vec![0; paging::frame_len(&prefix).unwrap() - 9];
                server.read_exact(&mut tail).unwrap();
                let f = paging::encode(&paging::Message::Response {
                    service,
                    next,
                    done,
                    ids: vec![],
                })
                .unwrap();
                server.write_all(&f).unwrap();
            });
            let r = anonymous_inventory(
                &Session::new(Duration::from_secs(2)),
                &mut c,
                peer(false),
                Some([1; 32]),
                false,
                Duration::from_secs(2),
            );
            assert_eq!(r.is_ok(), valid);
            if valid {
                assert_eq!(
                    r.ok().unwrap(),
                    Some((vec![], if done { None } else { next }))
                );
            }
            worker.join().unwrap();
        }
        // Prefix length is rejected before allocating an attacker-selected body.
        let mut p = *b"VAP1\x02\xff\xff\xff\x7f";
        assert!(paging::frame_len(&p).is_err());
        p[0] = 0;
        assert!(paging::frame_len(&p).is_err());
    }
}
