//! The JSON-RPC HTTP transport (Phase 116).
//!
//! A small worker pool over one listener. Each worker accepts a connection, reads
//! a bounded request with [`transport`](super::transport), authorizes it with
//! [`policy`](super::policy), hands the body to [`handle_body`], writes the
//! response and closes.
//!
//! # Why the transport is this project's own
//!
//! It used to be `tiny_http`. Two defects in that crate could not be fixed from
//! outside it -- a cleanup allocation sized by the client's declared
//! `Content-Length`, and no read deadline on an already-accepted request -- and
//! both have one cause: the crate owned the socket. [`transport`](super::transport)
//! owns it instead, and documents each defect against the vendored source.
//!
//! # Thread model
//!
//! Workers run concurrently, so a slow client never blocks another connection from
//! being served *and closed*. All shared state sits behind one
//! [`SharedNode`](super::SharedNode) mutex which a handler holds for the whole
//! call, so **no interleaving of concurrent requests can leave the wallet, the
//! mempool, or the chain inconsistent**: mutation is serialized even though I/O is
//! not. A poisoned lock (a previous handler panicked) is reported as
//! [`NODE_UNAVAILABLE`](super::errors::NODE_UNAVAILABLE) rather than propagating a
//! panic.
//!
//! # Shutdown
//!
//! `stop` sets the node's stop flag, which a worker observes between accepts. The
//! accept poll is short, so [`RpcServer::shutdown`] only sets a flag and joins --
//! no worker has to be woken with a fake request, as the old transport required.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use serde_json::Value;

use super::methods;
use super::policy;
use super::transport;
use super::types::{
    Incoming, RpcRequest, failure, invalid_request_response, parse_error_response, parse_incoming,
    success,
};
use crate::net_hardening::SharedHardening;

use super::{SharedNode, errors::RpcError};

/// Default number of request workers.
pub const DEFAULT_WORKERS: usize = 4;

/// Execute one request body. Returns `None` when there is nothing to send back —
/// a notification, or a batch consisting only of notifications (JSON-RPC 2.0 §4.1,
/// §6). Never panics, whatever the body contains.
pub fn handle_body(node: &SharedNode, body: &str) -> Option<String> {
    let value = match parse_incoming(body) {
        Incoming::ParseError => Some(parse_error_response()),
        Incoming::InvalidRequest => Some(invalid_request_response()),
        Incoming::Single(one) => handle_one(node, one),
        Incoming::Batch(items) => {
            let responses: Vec<Value> = items
                .into_iter()
                .filter_map(|item| handle_one(node, item))
                .collect();
            if responses.is_empty() {
                None
            } else {
                Some(Value::Array(responses))
            }
        }
    };
    value.map(|v| v.to_string())
}

/// Execute one parsed element, honouring notification semantics.
fn handle_one(
    node: &SharedNode,
    parsed: Result<RpcRequest, (Option<Value>, RpcError)>,
) -> Option<Value> {
    match parsed {
        // A malformed element still answers, unless its id was absent/unusable in
        // a way that makes it indistinguishable from a notification.
        Err((id, e)) => Some(failure(id.unwrap_or(Value::Null), &e)),
        Ok(req) => {
            let outcome = methods::dispatch(node, &req.method, &req.params);
            match req.id {
                // Notification: executed, nothing returned — not even an error.
                None => None,
                Some(id) => Some(match outcome {
                    Ok(result) => success(id, result),
                    Err(e) => failure(id, &e),
                }),
            }
        }
    }
}

/// A running JSON-RPC server.
pub struct RpcServer {
    addr: SocketAddr,
    listener: Arc<std::net::TcpListener>,
    shutdown: Arc<AtomicBool>,
    workers: Vec<JoinHandle<()>>,
    hardening: Option<SharedHardening>,
    live: Arc<std::sync::atomic::AtomicUsize>,
}

impl RpcServer {
    /// Bind on `addr` (port `0` lets the OS choose) and start `workers` threads.
    pub fn bind(node: SharedNode, addr: &str, workers: usize) -> io::Result<RpcServer> {
        RpcServer::bind_inner(node, addr, workers, None)
    }

    /// Bind with a Phase-119 hardening context in front of the dispatcher.
    ///
    /// **Admission only — the JSON-RPC behaviour is untouched.** Every method,
    /// every result, and every error code is exactly what
    /// [`bind`](RpcServer::bind) produces. What the context adds is *whether a
    /// request is served at all*: a per-address token bucket, temporary bans, and
    /// counters. HTTP is request-scoped rather than session-scoped, so the limit
    /// is applied per request; an over-limit request is answered with HTTP 429
    /// and an empty body, never with a JSON-RPC error object (inventing one would
    /// be a protocol change).
    ///
    /// Since the transport replacement the 429 is decided **from the peer address
    /// alone, before one byte is read**. That is both cheaper and the fix for a
    /// real defect: under `tiny_http` this path responded without reading the
    /// body, which left the whole declared `Content-Length` for `EqualReader`'s
    /// `Drop` to allocate — so rate-limiting a caller made the charge *cheaper*
    /// to trigger.
    pub fn bind_hardened(
        node: SharedNode,
        addr: &str,
        workers: usize,
        hardening: SharedHardening,
    ) -> io::Result<RpcServer> {
        RpcServer::bind_inner(node, addr, workers, Some(hardening))
    }

    /// Bind with an explicit access policy and an optional credential.
    ///
    /// `credential` is the shared secret a caller must present to be
    /// authenticated. `None` means no credential is configured, which is not
    /// "everyone is authenticated" but its opposite: every class that requires
    /// one is refused, so the service is read-only. See
    /// [`policy`](super::policy).
    pub fn bind_with_policy(
        node: SharedNode,
        addr: &str,
        workers: usize,
        access: policy::AccessPolicy,
        credential: Option<String>,
    ) -> io::Result<RpcServer> {
        RpcServer::bind_full(
            node,
            addr,
            workers,
            None,
            access,
            credential,
            transport::Bounds::default(),
        )
    }

    /// Bind with explicit transport bounds, for tests that need a short deadline
    /// or a small occupancy limit.
    pub fn bind_with_bounds(
        node: SharedNode,
        addr: &str,
        workers: usize,
        access: policy::AccessPolicy,
        credential: Option<String>,
        bounds: transport::Bounds,
    ) -> io::Result<RpcServer> {
        RpcServer::bind_full(node, addr, workers, None, access, credential, bounds)
    }

    fn bind_inner(
        node: SharedNode,
        addr: &str,
        workers: usize,
        hardening: Option<SharedHardening>,
    ) -> io::Result<RpcServer> {
        // No credential configured: fail closed, as `bind_with_policy`'s own
        // documentation sets out. A caller that wants wallet methods served
        // must supply one.
        RpcServer::bind_full(
            node,
            addr,
            workers,
            hardening,
            policy::AccessPolicy::default(),
            None,
            transport::Bounds::default(),
        )
    }

    fn bind_full(
        node: SharedNode,
        addr: &str,
        workers: usize,
        hardening: Option<SharedHardening>,
        access: policy::AccessPolicy,
        credential: Option<String>,
        bounds: transport::Bounds,
    ) -> io::Result<RpcServer> {
        let listener = std::net::TcpListener::bind(addr)?;
        let bound = listener.local_addr()?;
        let listener = Arc::new(listener);
        let shutdown = Arc::new(AtomicBool::new(false));
        let live = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let node_stop = node
            .lock()
            .map(|n| Arc::clone(&n.stop))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner().stop));

        let mut handles = Vec::with_capacity(workers.max(1));
        for _ in 0..workers.max(1) {
            let listener = Arc::clone(&listener);
            let node = Arc::clone(&node);
            let shutdown = Arc::clone(&shutdown);
            let node_stop = Arc::clone(&node_stop);
            let live = Arc::clone(&live);
            let hardening = hardening.clone();
            let access = access;
            let credential = credential.clone();
            handles.push(std::thread::spawn(move || {
                if let Some(h) = &hardening {
                    h.counters().worker_started();
                }
                // The accept loop polls rather than blocking, so both stop flags
                // are noticed without a connection having to arrive. That is why
                // shutdown no longer needs to wake a parked worker with a fake
                // request, which is what made the old shutdown unverifiable.
                let stop_both = Arc::clone(&shutdown);
                let _ = transport::accept_loop(
                    &listener,
                    &stop_both,
                    bounds.max_live,
                    &live,
                    |stream, peer, permit| {
                        if node_stop.load(Ordering::Relaxed) {
                            shutdown.store(true, Ordering::Relaxed);
                            transport::close(&stream);
                            drop(permit);
                            return;
                        }
                        serve_connection(
                            stream,
                            peer,
                            &node,
                            hardening.as_ref(),
                            access,
                            credential.as_deref(),
                            bounds,
                        );
                        drop(permit);
                    },
                );
                if let Some(h) = &hardening {
                    h.counters().worker_exited();
                }
            }));
        }
        Ok(RpcServer {
            addr: bound,
            listener,
            shutdown,
            workers: handles,
            hardening,
            live,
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
    /// How many connections are being served right now.
    pub fn live_connections(&self) -> usize {
        transport::Permit::live(&self.live)
    }

    /// Whether a `stop` request (or [`RpcServer::shutdown`]) has been observed.
    pub fn is_stopping(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    /// Stop accepting and join every worker.
    ///
    /// No poke, and no `unblock`. Each worker polls its accept with a short
    /// timeout, so setting the flag is sufficient and the join is bounded by one
    /// poll interval. The old transport needed a fake request per worker because
    /// a parked `recv` was not reliably released — and a shutdown that depends on
    /// a request being served is a shutdown that cannot be tested.
    pub fn shutdown(self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(h) = &self.hardening {
            h.shutdown().request_stop();
        }
        for h in self.workers {
            let _ = h.join();
        }
        drop(self.listener);
    }
}

/// Serve one connection, from bounded read to response, then close.
///
/// Ordering matters and is deliberate:
///
/// 1. **Rate limit, from the peer address alone** — before a single byte is
///    read, so a limited caller cannot make the server do any work at all.
/// 2. **Bounded read** — head and body, under one absolute deadline.
/// 3. **Per-method authorization** — before the dispatcher and before any wallet
///    lock. Reading a bounded body is not acting on it.
/// 4. **Dispatch**, only then.
fn serve_connection(
    mut stream: std::net::TcpStream,
    peer: SocketAddr,
    node: &SharedNode,
    hardening: Option<&SharedHardening>,
    access: policy::AccessPolicy,
    credential: Option<&str>,
    bounds: transport::Bounds,
) {
    let started = std::time::Instant::now();

    // 1. Admission, before any read.
    if let Some(h) = hardening {
        if h.allow_request(peer.ip(), h.now_ms(), 1).is_err() {
            h.counters().note_dropped_request();
            let _ = transport::respond(&mut stream, 429, "Too Many Requests", None, &[], bounds);
            transport::close(&stream);
            return;
        }
    }

    // 2. Bounded read.
    let request = match transport::read_request(&mut stream, bounds) {
        Ok(r) => r,
        Err(refusal) => {
            if let Some(h) = hardening {
                h.counters().note_dropped_request();
            }
            transport::respond_refusal(&mut stream, refusal, bounds);
            transport::close(&stream);
            return;
        }
    };

    // The total budget covers reading AND dispatch. A dispatch already over
    // budget is not started: the work it would do cannot be interrupted once
    // begun, so the only place to refuse it is before it starts.
    if started.elapsed() >= bounds.total_deadline {
        transport::respond_refusal(&mut stream, transport::TransportRefusal::Timeout, bounds);
        transport::close(&stream);
        return;
    }

    // A body that is not UTF-8 is not JSON. Answered by the parser's own route
    // rather than invented here, so the error a client sees is unchanged.
    let body = String::from_utf8_lossy(&request.body).into_owned();

    // 3. M-14: PER-METHOD AUTHORIZATION, before the dispatcher and before any
    // wallet lock.
    //
    // Fails closed. `token_configured` is false until an operator supplies a
    // credential through `bind_with_policy`, and with no credential configured
    // every wallet, admin and unknown method is refused — the service is
    // read-only rather than open. A refusal is answered as a JSON-RPC error with
    // HTTP 200, because inventing an HTTP status for a protocol-level decision
    // is a protocol change (the same reason the 429 path sends no JSON-RPC body).
    let caller = policy::Caller {
        loopback: peer.ip().is_loopback(),
        authenticated: credential.is_some_and(|expected| {
            presented_credential(&request)
                .is_some_and(|got| constant_time_eq(got.as_bytes(), expected.as_bytes()))
        }),
        token_configured: credential.is_some(),
    };
    if let Err(refusal) = policy::authorize_body(&body, &caller, &access) {
        if let Some(h) = hardening {
            h.counters().note_dropped_request();
        }
        let _ = transport::respond(
            &mut stream,
            200,
            "OK",
            Some("application/json"),
            policy::refusal_response(refusal).as_bytes(),
            bounds,
        );
        transport::close(&stream);
        return;
    }

    // 4. Dispatch.
    match handle_body(node, &body) {
        Some(text) => {
            let _ = transport::respond(
                &mut stream,
                200,
                "OK",
                Some("application/json"),
                text.as_bytes(),
                bounds,
            );
        }
        // A notification gets 204 No Content, not an empty object.
        None => {
            let _ = transport::respond(
                &mut stream,
                204,
                "No Content",
                Some("application/json"),
                &[],
                bounds,
            );
        }
    }
    transport::close(&stream);
}

/// The credential a request presented, if any.
///
/// Accepts `Authorization: Bearer <token>` and the bare `X-Veltris-Token:
/// <token>` form. Header names arrive already lower-cased from the transport,
/// because HTTP says they are case-insensitive and a client that sends
/// `authorization` should not be treated as anonymous.
fn presented_credential(request: &transport::BoundedRequest) -> Option<String> {
    // Only Bearer. Basic would put the token in a base64 blob that every proxy
    // log knows how to decode.
    if let Some(v) = request.header("authorization") {
        if let Some(rest) = v.strip_prefix("Bearer ") {
            let t = rest.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    if let Some(v) = request.header("x-veltris-token") {
        let t = v.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

/// Compare two byte strings without returning early on the first difference.
///
/// A `==` on the credential leaks its length and its matching prefix through
/// timing. This is not a defence against a local attacker with a profiler, and
/// it is not meant to be: it removes the cheapest remote oracle, which is the
/// one that matters for a token presented over a socket.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    // The length difference is itself folded in rather than returned on, so a
    // wrong-length guess costs the same as a wrong-value one.
    let mut diff = (a.len() ^ b.len()) as u8;
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}
