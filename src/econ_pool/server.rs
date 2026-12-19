//! The pool TCP server (Phase 118).
//!
//! # Thread model
//!
//! One accept thread and one thread per live session, both bounded: the accept
//! loop refuses a connection once the session cap is reached, so the number of
//! threads is bounded by `max_sessions` and never by how fast a peer can dial.
//!
//! A session thread owns its socket and nothing else. All shared state lives
//! behind the single [`SharedPool`] mutex, taken for the duration of one message,
//! so concurrent clients can interleave freely at the socket level while state
//! changes stay strictly serialized — no interleaving can corrupt the chain, the
//! mempool, the job table, or the accounting.
//!
//! # Why a polling read
//!
//! The socket read timeout is short ([`PoolLimits::poll_interval`]), and a
//! timeout is not an error: [`FrameReader`] keeps any partial frame and reports
//! idle. Each idle tick is where the session flushes server-initiated pushes,
//! refreshes jobs, enforces the handshake and idle deadlines, and observes
//! shutdown. That gives prompt job delivery and prompt shutdown with **one**
//! thread per session and no unbounded queue.
//!
//! # Shutdown
//!
//! [`PoolServer::shutdown`] sets the flag, force-closes every registered socket
//! so a blocked read returns immediately, then joins the accept thread and every
//! session thread. No worker can block shutdown indefinitely: a read is bounded
//! by the poll interval, a write by the I/O timeout.
//!
//! # Not exposed here
//!
//! The Phase-116 JSON-RPC surface is **not** reachable through this listener. The
//! pool speaks one protocol on one port, and that protocol has six client verbs.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::net_hardening::{
    AdmitError, ConnectionGuard, Offence, SharedHardening, release_connection,
};

use super::errors::{PoolError, RejectReason};
use super::protocol::{FrameReader, Message, ReadStep, decode, encode, target_bytes};
use super::{Pool, SharedPool, lock, unix_now};

/// What one inbound message produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Handled {
    /// Frames to send back, in order.
    pub responses: Vec<Message>,
    /// Whether the session must be closed afterwards.
    pub disconnect: bool,
}

impl Handled {
    fn reply(msg: Message) -> Handled {
        Handled {
            responses: vec![msg],
            disconnect: false,
        }
    }
    fn fatal(msg: Message) -> Handled {
        Handled {
            responses: vec![msg],
            disconnect: true,
        }
    }
}

fn notice(reason: RejectReason) -> Message {
    Message::ServerNotice {
        code: reason.code(),
        message: reason.phrase().to_string(),
    }
}

/// The pool reject code a Phase-119 admission failure is reported as. The client
/// still only ever sees a stable pool code and its fixed phrase.
fn admit_reason(e: AdmitError) -> RejectReason {
    match e {
        AdmitError::ShuttingDown => RejectReason::ShuttingDown,
        AdmitError::Banned { .. } => RejectReason::TooManyAuthFailures,
        _ => RejectReason::ResourceLimit,
    }
}

/// Score a session-level failure against the peer, when hardening is enabled.
/// Observation only — the session ends on its own terms either way.
fn note_offence(guard: Option<&ConnectionGuard>, reason: RejectReason) {
    let Some(g) = guard else { return };
    match reason {
        RejectReason::Malformed => {
            g.note(Offence::MalformedPacket);
        }
        RejectReason::ProtocolMismatch => {
            g.note(Offence::ProtocolMismatch);
        }
        RejectReason::ResourceLimit => {
            g.note(Offence::OversizedPacket);
        }
        RejectReason::NotSubscribed | RejectReason::Unauthorized => {
            g.note(Offence::InvalidOrdering);
        }
        _ => {}
    }
}

/// Handle one decoded client message against the shared pool.
///
/// Every failure is answered with a **stable code and its fixed phrase**; an
/// internal error is never formatted into a client-visible string.
pub fn handle_message(pool: &SharedPool, session: u64, msg: &Message, now: u64) -> Handled {
    let mut guard = match lock(pool) {
        Ok(g) => g,
        Err(_) => return Handled::fatal(notice(RejectReason::InternalError)),
    };
    let p: &mut Pool = &mut guard;

    if p.is_stopping() {
        return Handled::fatal(notice(RejectReason::ShuttingDown));
    }
    if let Err(e) = p.note_request(session, now) {
        return Handled::fatal(notice(e.reason()));
    }

    let mut out = match msg {
        Message::Hello { agent, .. } => match p.hello(session, agent, now) {
            Ok(ack) => Handled::reply(ack),
            Err(e) => Handled::fatal(notice(e.reason())),
        },
        Message::AuthorizeWorker { worker, credential } => {
            match p.authorize(session, worker, credential, now) {
                Ok(_) => Handled::reply(Message::AuthorizationResult {
                    authorized: true,
                    code: 0,
                    message: "authorized".to_string(),
                }),
                Err(e) => {
                    let reason = e.reason();
                    let disconnect = matches!(
                        reason,
                        RejectReason::TooManyAuthFailures | RejectReason::DuplicateSession
                    );
                    Handled {
                        responses: vec![Message::AuthorizationResult {
                            authorized: false,
                            code: reason.code(),
                            message: reason.phrase().to_string(),
                        }],
                        disconnect,
                    }
                }
            }
        }
        Message::Subscribe => match p.subscribe(session, now) {
            Err(e) => Handled::reply(notice(e.reason())),
            Ok(part) => {
                let mut responses = Vec::with_capacity(2);
                match p.next_job(session, now) {
                    Ok(job) => {
                        responses.push(Message::SubscriptionResult {
                            partition: part.index,
                            partitions: part.count,
                            nonce_start: part.start,
                            nonce_end: part.end,
                            share_target: target_bytes(job.share_target),
                        });
                        responses.push(p.job_message(&job));
                    }
                    Err(e) => {
                        responses.push(Message::SubscriptionResult {
                            partition: part.index,
                            partitions: part.count,
                            nonce_start: part.start,
                            nonce_end: part.end,
                            share_target: target_bytes(
                                p.sessions()
                                    .get(session)
                                    .map(|s| s.share_target)
                                    .unwrap_or(crate::u256::U256::ZERO),
                            ),
                        });
                        responses.push(notice(e.reason()));
                    }
                }
                Handled {
                    responses,
                    disconnect: false,
                }
            }
        },
        Message::SubmitShare {
            job_id,
            partition,
            nonce,
        } => {
            let mut responses = Vec::with_capacity(2);
            match p.submit_share(session, *job_id, *partition, *nonce, now) {
                Ok(outcome) => {
                    let (work, accepted) = match &outcome {
                        super::ShareOutcome::Share { work, accepted }
                        | super::ShareOutcome::Block { work, accepted, .. }
                        | super::ShareOutcome::BlockRefused { work, accepted, .. } => {
                            (*work, *accepted)
                        }
                    };
                    responses.push(Message::ShareAccepted {
                        job_id: *job_id,
                        nonce: *nonce,
                        accepted,
                        work: target_bytes(work),
                    });
                    match &outcome {
                        super::ShareOutcome::Block { height, hash, .. } => {
                            responses.push(Message::BlockAccepted {
                                job_id: *job_id,
                                height: *height,
                                hash: *hash,
                            });
                        }
                        super::ShareOutcome::BlockRefused { .. } => {
                            responses.push(Message::BlockRejected {
                                job_id: *job_id,
                                code: RejectReason::BlockRejected.code(),
                                message: RejectReason::BlockRejected.phrase().to_string(),
                            });
                        }
                        super::ShareOutcome::Share { .. } => {}
                    }
                }
                Err(e) => {
                    let reason = e.reason();
                    responses.push(Message::ShareRejected {
                        job_id: *job_id,
                        nonce: *nonce,
                        code: reason.code(),
                        message: reason.phrase().to_string(),
                    });
                }
            }
            Handled {
                responses,
                disconnect: false,
            }
        }
        Message::Ping { token } => Handled::reply(Message::Pong { token: *token }),
        Message::Disconnect { .. } => Handled {
            responses: Vec::new(),
            disconnect: true,
        },
        // A server-only message arriving from a client is a protocol violation.
        _ => Handled::fatal(notice(RejectReason::Malformed)),
    };

    // Anything queued for this session rides along with the answer.
    if let Some(s) = p.sessions.get_mut(session) {
        out.responses.extend(s.drain_outbound());
    }
    out
}

// ---------------------------------------------------------------------------
// Server
// ---------------------------------------------------------------------------

/// A running pool server.
pub struct PoolServer {
    addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    conns: Arc<Mutex<BTreeMap<u64, TcpStream>>>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    refused: Arc<AtomicUsize>,
    accept: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    hardening: Option<SharedHardening>,
}

impl PoolServer {
    /// Bind on `addr` (port `0` lets the OS choose) and start serving.
    pub fn bind(pool: SharedPool, addr: impl ToSocketAddrs) -> Result<PoolServer, PoolError> {
        PoolServer::bind_inner(pool, addr, None)
    }

    /// Bind with a Phase-119 hardening context in front of the accept loop.
    ///
    /// **Transport admission only.** The pool protocol, the job model, share
    /// validation, and the accounting are untouched: an admitted connection is
    /// served by exactly the same code [`bind`](PoolServer::bind) serves it
    /// with. The context adds an accept throttle, a per-address cap, temporary
    /// bans fed by the malformed/oversized/protocol classifications the
    /// dispatcher already produces, and counters.
    pub fn bind_hardened(
        pool: SharedPool,
        addr: impl ToSocketAddrs,
        hardening: SharedHardening,
    ) -> Result<PoolServer, PoolError> {
        PoolServer::bind_inner(pool, addr, Some(hardening))
    }

    fn bind_inner(
        pool: SharedPool,
        addr: impl ToSocketAddrs,
        hardening: Option<SharedHardening>,
    ) -> Result<PoolServer, PoolError> {
        let listener = TcpListener::bind(addr).map_err(|_| PoolError::Io("bind pool listener"))?;
        let local = listener
            .local_addr()
            .map_err(|_| PoolError::Io("read listener address"))?;
        listener
            .set_nonblocking(true)
            .map_err(|_| PoolError::Io("configure listener"))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let conns: Arc<Mutex<BTreeMap<u64, TcpStream>>> = Arc::new(Mutex::new(BTreeMap::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(AtomicUsize::new(0));
        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));

        let accept = {
            let pool = Arc::clone(&pool);
            let shutdown = Arc::clone(&shutdown);
            let conns = Arc::clone(&conns);
            let active = Arc::clone(&active);
            let accepted = Arc::clone(&accepted);
            let refused = Arc::clone(&refused);
            let workers = Arc::clone(&workers);
            let hardening = hardening.clone();
            std::thread::spawn(move || {
                accept_loop(
                    listener, pool, shutdown, conns, active, accepted, refused, workers, hardening,
                );
            })
        };

        Ok(PoolServer {
            addr: local,
            shutdown,
            conns,
            active,
            accepted,
            refused,
            accept: Some(accept),
            workers,
            hardening,
        })
    }

    /// The bound address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
    /// The hardening context, when this server was bound with one.
    pub fn hardening(&self) -> Option<&SharedHardening> {
        self.hardening.as_ref()
    }
    /// Live sessions.
    pub fn active_connections(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }
    /// Connections accepted since bind.
    pub fn accepted_connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
    /// Connections refused by the session cap since bind.
    pub fn refused_connections(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }
    /// Whether a shutdown has been requested.
    pub fn is_stopping(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Stop accepting, release every session, and join every thread.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Force-close live sockets so a blocked read returns at once instead of
        // waiting out its timeout.
        if let Ok(map) = self.conns.lock() {
            for s in map.values() {
                let _ = s.shutdown(Shutdown::Both);
            }
        }
        if let Some(h) = self.accept.take() {
            let _ = h.join();
        }
        let handles: Vec<JoinHandle<()>> = match self.workers.lock() {
            Ok(mut w) => w.drain(..).collect(),
            Err(_) => Vec::new(),
        };
        for h in handles {
            let _ = h.join();
        }
    }
}

impl Drop for PoolServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn accept_loop(
    listener: TcpListener,
    pool: SharedPool,
    shutdown: Arc<AtomicBool>,
    conns: Arc<Mutex<BTreeMap<u64, TcpStream>>>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    refused: Arc<AtomicUsize>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
    hardening: Option<SharedHardening>,
) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                // Phase-119 admission, when configured. It runs before the
                // pool's own session cap, so a flood or a banned peer is refused
                // without ever consuming a session slot.
                let guard = match &hardening {
                    None => None,
                    Some(h) => match h.admit(peer.ip(), h.now_ms()) {
                        Ok(g) => Some(g),
                        Err(e) => {
                            refused.fetch_add(1, Ordering::SeqCst);
                            let mut s = stream;
                            let _ = write_msg(&mut s, &notice(admit_reason(e)));
                            let _ = s.shutdown(Shutdown::Both);
                            continue;
                        }
                    },
                };
                let cap = match lock(&pool) {
                    Ok(p) => p.limits().max_sessions,
                    Err(_) => 0,
                };
                if active.load(Ordering::SeqCst) >= cap {
                    // Over the cap: say so, then close. No thread is spawned.
                    refused.fetch_add(1, Ordering::SeqCst);
                    let mut s = stream;
                    let _ = write_msg(&mut s, &notice(RejectReason::ResourceLimit));
                    let _ = s.shutdown(Shutdown::Both);
                    continue;
                }
                accepted.fetch_add(1, Ordering::SeqCst);
                active.fetch_add(1, Ordering::SeqCst);
                let pool = Arc::clone(&pool);
                let shutdown = Arc::clone(&shutdown);
                let conns = Arc::clone(&conns);
                let active_h = Arc::clone(&active);
                let hardening_h = hardening.clone();
                let handle = std::thread::spawn(move || {
                    if let Some(h) = &hardening_h {
                        h.counters().worker_started();
                    }
                    serve_session(stream, peer, &pool, &shutdown, &conns, guard.as_ref());
                    if let Some(h) = &hardening_h {
                        h.counters().worker_exited();
                    }
                    release_connection(hardening_h, None, guard);
                    active_h.fetch_sub(1, Ordering::SeqCst);
                });
                if let Ok(mut w) = workers.lock() {
                    w.push(handle);
                    // Reap finished threads so the vector cannot grow without
                    // bound over a long run.
                    w.retain(|h| !h.is_finished());
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn write_msg(stream: &mut TcpStream, msg: &Message) -> std::io::Result<()> {
    let frame = encode(msg);
    stream.write_all(&frame)?;
    stream.flush()
}

fn serve_session(
    mut stream: TcpStream,
    peer: SocketAddr,
    pool: &SharedPool,
    shutdown: &AtomicBool,
    conns: &Arc<Mutex<BTreeMap<u64, TcpStream>>>,
    guard: Option<&ConnectionGuard>,
) {
    let (poll, io_timeout) = match lock(pool) {
        Ok(p) => (p.limits().poll_interval, p.limits().io_timeout),
        Err(_) => return,
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(poll));
    let _ = stream.set_write_timeout(Some(io_timeout));
    let _ = stream.set_nodelay(true);

    let addr = peer.ip().to_string();
    let now = unix_now();
    let session = match lock(pool).and_then(|mut p| p.open_session(&addr, now)) {
        Ok(id) => id,
        Err(e) => {
            let _ = write_msg(&mut stream, &notice(e.reason()));
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    };
    if let (Ok(mut map), Ok(clone)) = (conns.lock(), stream.try_clone()) {
        map.insert(session, clone);
    }

    let mut reader = FrameReader::new();
    loop {
        if shutdown.load(Ordering::SeqCst) {
            let _ = write_msg(&mut stream, &notice(RejectReason::ShuttingDown));
            break;
        }
        match reader.step(&mut stream) {
            Err(e) => {
                let err: PoolError = e.into();
                note_offence(guard, err.reason());
                let _ = write_msg(&mut stream, &notice(err.reason()));
                break;
            }
            Ok(ReadStep::Eof) => break,
            Ok(ReadStep::Idle) => {
                if !session_tick(pool, session, &mut stream) {
                    break;
                }
            }
            Ok(ReadStep::Frame(frame)) => {
                let now = unix_now();
                let handled = match decode(&frame) {
                    Err(e) => {
                        let err: PoolError = e.into();
                        note_offence(guard, err.reason());
                        Handled::fatal(notice(err.reason()))
                    }
                    Ok(msg) if !msg.is_client_message() => {
                        note_offence(guard, RejectReason::Malformed);
                        Handled::fatal(notice(RejectReason::Malformed))
                    }
                    Ok(msg) => handle_message(pool, session, &msg, now),
                };
                let mut failed = false;
                for m in &handled.responses {
                    if write_msg(&mut stream, m).is_err() {
                        failed = true;
                        break;
                    }
                }
                if failed || handled.disconnect {
                    break;
                }
            }
        }
    }

    if let Ok(mut p) = lock(pool) {
        p.close_session(session);
    }
    if let Ok(mut map) = conns.lock() {
        map.remove(&session);
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// One idle tick: enforce deadlines, refresh jobs, flush pushes. Returns whether
/// the session survives.
fn session_tick(pool: &SharedPool, session: u64, stream: &mut TcpStream) -> bool {
    let now = unix_now();
    let queued = {
        let mut p = match lock(pool) {
            Ok(p) => p,
            Err(_) => return false,
        };
        if p.is_stopping() {
            return false;
        }
        // Deadlines first: an unauthenticated or silent session is closed here.
        let expired = p.expire_sessions(now);
        if expired.iter().any(|(id, _)| *id == session) {
            return false;
        }
        // A moved tip or a changed mempool cuts a fresh generation and queues a
        // job for every subscribed session.
        let overflowed = p.broadcast_jobs(now).unwrap_or_default();
        if overflowed.contains(&session) {
            return false;
        }
        match p.sessions.get_mut(session) {
            Some(s) => s.drain_outbound(),
            None => return false,
        }
    };
    for m in &queued {
        if write_msg(stream, m).is_err() {
            return false;
        }
    }
    true
}
