//! Real TCP transport for the frozen runtime (Phase 99d2). **Transport only** —
//! it moves the *existing* frozen-header protocol frames over sockets and adds
//! nothing to consensus, framing, or the synchronization algorithm.
//!
//! # What this is (and is not)
//!
//! This module lets multiple independent [`crate::frozen_runtime::FrozenRuntime`]
//! processes synchronize over real `TcpStream`s. It **reuses**, without
//! duplicating:
//! - [`crate::frozen_p2p::sync`] — the header-first client state machine;
//! - [`crate::frozen_p2p::respond_bytes`] — the pure request responder;
//! - [`crate::frozen_p2p::FrozenIdentity`] — the handshake identity;
//! - the explicit CRC-protected, length-delimited wire frames
//!   ([`crate::frozen_p2p::encode_message`] / `decode_message`).
//!
//! Consensus validation stays entirely inside [`crate::frozen_chain::FrozenChain`]:
//! every received header is accepted **only** through `FrozenChain::append_at`.
//! The socket layer never inspects work, never trusts a remote's claimed tip, and
//! never bypasses validation.
//!
//! # Boundaries
//!
//! No peer discovery, no UPnP, no NAT traversal. Peers are supplied explicitly by
//! address. There is no block-body/transaction protocol (a later, separate
//! design). A server serves a fixed chain snapshot for the duration of a sync
//! session.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::frozen_chain::FrozenChain;
use crate::frozen_p2p::{
    FRAME_PREFIX_LEN, FrozenIdentity, Limits, MAX_MESSAGE_SIZE, SyncOutcome, WireError,
    frame_total_len, respond_bytes, sync,
};
use crate::frozen_runtime::FrozenRuntime;
use crate::frozen_store;
use crate::net_hardening::{ConnectionGuard, Offence, SharedHardening, release_connection};

// ---------------------------------------------------------------------------
// Errors and limits
// ---------------------------------------------------------------------------

/// A transport-level failure. Consensus/peer-misbehaviour outcomes are reported
/// through [`SyncOutcome`] instead; this type only covers the socket itself.
#[derive(Debug)]
pub enum NetError {
    /// A connection could not be established.
    Connect(String),
    /// A generic socket I/O error.
    Io(String),
    /// A read or write exceeded the configured timeout.
    Timeout,
    /// The peer closed the connection (EOF / reset) mid-exchange.
    Disconnected,
    /// A frame declared a length beyond [`NetLimits::max_frame_bytes`] /
    /// [`MAX_MESSAGE_SIZE`]. The oversized buffer is never allocated.
    OversizedFrame,
    /// A frame did not begin with the protocol frame magic.
    BadFrameMagic,
}

impl core::fmt::Display for NetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NetError::Connect(m) => write!(f, "connect failed: {m}"),
            NetError::Io(m) => write!(f, "socket io error: {m}"),
            NetError::Timeout => write!(f, "socket timed out"),
            NetError::Disconnected => write!(f, "peer disconnected"),
            NetError::OversizedFrame => write!(f, "frame exceeds the size bound"),
            NetError::BadFrameMagic => write!(f, "bad frame magic"),
        }
    }
}

impl std::error::Error for NetError {}

/// Deterministic transport limits: timeouts and per-connection bounds. These are
/// socket-level guards; the header-batch/locator/request bounds live in
/// [`Limits`].
#[derive(Clone, Copy, Debug)]
pub struct NetLimits {
    /// Maximum time to establish an outbound connection.
    pub connect_timeout: Duration,
    /// Maximum idle time on any single read or write.
    pub io_timeout: Duration,
    /// Hard cap on a single frame in bytes (never above [`MAX_MESSAGE_SIZE`]).
    pub max_frame_bytes: usize,
    /// Maximum concurrent inbound connections a server will service.
    pub max_connections: usize,
    /// Maximum frames one inbound connection may send before it is closed.
    pub max_frames_per_conn: u32,
}

impl Default for NetLimits {
    fn default() -> NetLimits {
        NetLimits {
            connect_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(30),
            max_frame_bytes: MAX_MESSAGE_SIZE,
            max_connections: 64,
            max_frames_per_conn: 100_000,
        }
    }
}

impl NetLimits {
    /// Short timeouts for tests.
    pub fn testing() -> NetLimits {
        NetLimits {
            connect_timeout: Duration::from_secs(2),
            io_timeout: Duration::from_secs(2),
            max_frame_bytes: MAX_MESSAGE_SIZE,
            max_connections: 16,
            max_frames_per_conn: 10_000,
        }
    }
}

// ---------------------------------------------------------------------------
// Frame stream I/O (reads/writes exactly one existing frame)
// ---------------------------------------------------------------------------

fn map_io(e: std::io::Error) -> NetError {
    match e.kind() {
        std::io::ErrorKind::UnexpectedEof
        | std::io::ErrorKind::ConnectionReset
        | std::io::ErrorKind::ConnectionAborted
        | std::io::ErrorKind::BrokenPipe => NetError::Disconnected,
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => NetError::Timeout,
        _ => NetError::Io(e.to_string()),
    }
}

/// Write one complete, already-encoded frame. `write_all` handles partial writes.
fn write_frame(w: &mut impl Write, frame: &[u8]) -> Result<(), NetError> {
    w.write_all(frame).map_err(map_io)?;
    w.flush().map_err(map_io)
}

/// Read exactly one frame from a stream, using the frame's own explicit length
/// field. `read_exact` transparently assembles partial reads; a mid-frame EOF is
/// [`NetError::Disconnected`] and an idle stall is [`NetError::Timeout`]. The
/// declared length is bounded **before** any large buffer is allocated.
fn read_frame(r: &mut impl Read, max: usize) -> Result<Vec<u8>, NetError> {
    let mut prefix = [0u8; FRAME_PREFIX_LEN];
    r.read_exact(&mut prefix).map_err(map_io)?;
    let total = frame_total_len(&prefix).map_err(|e| match e {
        WireError::Oversized => NetError::OversizedFrame,
        WireError::BadFrameMagic => NetError::BadFrameMagic,
        _ => NetError::Disconnected,
    })?;
    if total > max {
        return Err(NetError::OversizedFrame);
    }
    let mut frame = vec![0u8; total];
    frame[..FRAME_PREFIX_LEN].copy_from_slice(&prefix);
    r.read_exact(&mut frame[FRAME_PREFIX_LEN..])
        .map_err(map_io)?;
    Ok(frame)
}

/// One request/response exchange on a connected stream: write the request frame,
/// read exactly one response frame.
fn rpc_once(stream: &mut TcpStream, req: &[u8], net: &NetLimits) -> Result<Vec<u8>, NetError> {
    write_frame(stream, req)?;
    read_frame(stream, net.max_frame_bytes)
}

// ---------------------------------------------------------------------------
// Client — connect + reuse the frozen sync state machine
// ---------------------------------------------------------------------------

/// Connect to `peer` and run the frozen header-first sync against it, advancing
/// `local` in place. The socket is the only new element: the handshake, tip
/// comparison, header requests, and per-header validation are all
/// [`crate::frozen_p2p::sync`] unchanged, so every accepted header passes through
/// `FrozenChain::append_at`. Remote work/tip claims are never trusted.
///
/// Returns the frozen [`SyncOutcome`] on a completed exchange; a socket failure
/// (timeout, disconnect, oversized/garbled frame) is a typed [`NetError`] and is
/// kept distinct from a peer-misbehaviour [`SyncOutcome::Rejected`].
pub fn connect_and_sync(
    peer: SocketAddr,
    local: &mut FrozenChain,
    limits: &Limits,
    net: &NetLimits,
) -> Result<SyncOutcome, NetError> {
    let mut stream = TcpStream::connect_timeout(&peer, net.connect_timeout)
        .map_err(|e| NetError::Connect(e.to_string()))?;
    stream
        .set_read_timeout(Some(net.io_timeout))
        .map_err(map_io)?;
    stream
        .set_write_timeout(Some(net.io_timeout))
        .map_err(map_io)?;
    let _ = stream.set_nodelay(true);

    // The sync state machine drives an abstract request/response transport; here
    // it is one persistent TCP connection. A socket failure inside the closure is
    // captured and surfaced as a NetError (overriding any decode-derived outcome).
    let mut net_err: Option<NetError> = None;
    let outcome = {
        let mut transport = |req: &[u8]| -> Vec<u8> {
            if net_err.is_some() {
                return Vec::new();
            }
            match rpc_once(&mut stream, req, net) {
                Ok(resp) => resp,
                Err(e) => {
                    net_err = Some(e);
                    Vec::new()
                }
            }
        };
        sync(local, limits, &mut transport)
    };

    let _ = stream.shutdown(Shutdown::Both);
    if let Some(e) = net_err {
        return Err(e);
    }
    Ok(outcome)
}

/// Connect to `peer`, sync a [`FrozenRuntime`]'s chain, and persist any advance
/// through [`frozen_store`]. The runtime keeps its single-writer data-directory
/// lock throughout; consensus stays inside `FrozenChain`.
pub fn connect_and_sync_runtime(
    rt: &mut FrozenRuntime,
    peer: SocketAddr,
    limits: &Limits,
    net: &NetLimits,
) -> Result<SyncOutcome, NetError> {
    let outcome = connect_and_sync(peer, rt.chain_mut(), limits, net)?;
    // Persist whatever valid prefix was accepted (every appended header already
    // passed the frozen pipeline), regardless of the classified outcome.
    frozen_store::save(rt.store_path(), rt.chain())
        .map_err(|e| NetError::Io(format!("persist failed: {e}")))?;
    Ok(outcome)
}

// ---------------------------------------------------------------------------
// Server — accept connections and reuse the pure responder
// ---------------------------------------------------------------------------

/// A running frozen-header server. Serves a fixed chain snapshot over TCP by
/// answering each request with [`respond_bytes`] (the pure frozen responder).
/// Dropping or [`shutdown`](FrozenServer::shutdown)ing it stops the accept loop
/// and joins the accept thread.
pub struct FrozenServer {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    handle: Option<JoinHandle<()>>,
    hardening: Option<SharedHardening>,
}

impl FrozenServer {
    /// Bind and start serving `chain`, advertising the identity derived from it.
    pub fn bind(
        addr: impl ToSocketAddrs,
        chain: Arc<FrozenChain>,
        net: NetLimits,
    ) -> Result<FrozenServer, NetError> {
        let identity = FrozenIdentity::for_chain(&chain);
        FrozenServer::bind_with_identity(addr, chain, identity, net)
    }

    /// Bind with a Phase-119 hardening context in front of the accept loop.
    ///
    /// **Transport admission only.** The header protocol, the responder, and the
    /// synchronization algorithm are untouched; a connection that is admitted is
    /// served by exactly the same code [`bind`](FrozenServer::bind) serves it
    /// with. What the context adds is a per-address cap, an accept throttle,
    /// temporary bans, counters, and socket registration for shutdown.
    pub fn bind_hardened(
        addr: impl ToSocketAddrs,
        chain: Arc<FrozenChain>,
        net: NetLimits,
        hardening: SharedHardening,
    ) -> Result<FrozenServer, NetError> {
        let identity = FrozenIdentity::for_chain(&chain);
        FrozenServer::bind_inner(addr, chain, identity, net, Some(hardening))
    }

    /// Bind and start serving `chain` while advertising a caller-supplied
    /// `identity`. Used to model peers that announce a specific (or deliberately
    /// mismatched) identity; the requester still enforces compatibility.
    pub fn bind_with_identity(
        addr: impl ToSocketAddrs,
        chain: Arc<FrozenChain>,
        identity: FrozenIdentity,
        net: NetLimits,
    ) -> Result<FrozenServer, NetError> {
        FrozenServer::bind_inner(addr, chain, identity, net, None)
    }

    fn bind_inner(
        addr: impl ToSocketAddrs,
        chain: Arc<FrozenChain>,
        identity: FrozenIdentity,
        net: NetLimits,
        hardening: Option<SharedHardening>,
    ) -> Result<FrozenServer, NetError> {
        let listener = TcpListener::bind(addr).map_err(|e| NetError::Io(e.to_string()))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| NetError::Io(e.to_string()))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| NetError::Io(e.to_string()))?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::new(AtomicUsize::new(0));
        let identity = Arc::new(identity);

        let handle = {
            let shutdown = Arc::clone(&shutdown);
            let active = Arc::clone(&active);
            let accepted = Arc::clone(&accepted);
            let hardening = hardening.clone();
            std::thread::spawn(move || {
                accept_loop(
                    listener, chain, identity, net, shutdown, active, accepted, hardening,
                );
            })
        };

        Ok(FrozenServer {
            local_addr,
            shutdown,
            active,
            accepted,
            handle: Some(handle),
            hardening,
        })
    }

    /// The hardening context, when this server was bound with one.
    pub fn hardening(&self) -> Option<&SharedHardening> {
        self.hardening.as_ref()
    }

    /// The bound local address (with the concrete port when `:0` was requested).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Currently open inbound connections.
    pub fn active_connections(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    /// Total inbound connections accepted since bind.
    pub fn accepted_connections(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    /// Stop the accept loop and join the accept thread. Handler threads finish on
    /// their own (bounded by `io_timeout`).
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // With a hardening context, force every registered socket closed so a
        // handler parked in a blocking read returns at once instead of waiting
        // out its timeout. Without one, behaviour is exactly as before.
        if let Some(h) = &self.hardening {
            h.shutdown().request_stop();
            h.shutdown().close_all();
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for FrozenServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn accept_loop(
    listener: TcpListener,
    chain: Arc<FrozenChain>,
    identity: Arc<FrozenIdentity>,
    net: NetLimits,
    shutdown: Arc<AtomicBool>,
    active: Arc<AtomicUsize>,
    accepted: Arc<AtomicUsize>,
    hardening: Option<SharedHardening>,
) {
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                // Phase-119 admission, when configured: bans, accept throttle,
                // global and per-address caps. Refused connections never reach a
                // thread, so a flood costs one accept and nothing more.
                let guard = match &hardening {
                    None => None,
                    Some(h) => match h.admit(peer.ip(), h.now_ms()) {
                        Ok(g) => Some(g),
                        Err(_) => {
                            let _ = stream.shutdown(Shutdown::Both);
                            continue;
                        }
                    },
                };
                if active.load(Ordering::SeqCst) >= net.max_connections {
                    // Over capacity: refuse immediately without servicing.
                    let _ = stream.shutdown(Shutdown::Both);
                    continue;
                }
                let ticket = hardening
                    .as_ref()
                    .and_then(|h| h.shutdown().register(&stream));
                accepted.fetch_add(1, Ordering::SeqCst);
                active.fetch_add(1, Ordering::SeqCst);
                let chain = Arc::clone(&chain);
                let identity = Arc::clone(&identity);
                let shutdown = Arc::clone(&shutdown);
                let active_h = Arc::clone(&active);
                let hardening_h = hardening.clone();
                std::thread::spawn(move || {
                    handle_conn(stream, &chain, &identity, net, &shutdown, guard.as_ref());
                    release_connection(hardening_h, ticket, guard);
                    active_h.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                // Transient accept error; back off briefly and keep serving.
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    chain: &FrozenChain,
    identity: &FrozenIdentity,
    net: NetLimits,
    shutdown: &AtomicBool,
    guard: Option<&ConnectionGuard>,
) {
    // The stream was accepted from a non-blocking listener and inherits that
    // mode; restore blocking so the timeouts below govern reads/writes.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(net.io_timeout));
    let _ = stream.set_write_timeout(Some(net.io_timeout));
    let _ = stream.set_nodelay(true);

    let mut frames = 0u32;
    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        let frame = match read_frame(&mut stream, net.max_frame_bytes) {
            Ok(f) => f,
            // Disconnect, idle timeout, oversized, or garbled framing: close the
            // connection. Never panics; the server keeps accepting. When a
            // hardening context is present the class of failure is also scored
            // against the peer — observation only, the connection ends either way.
            Err(e) => {
                if let Some(g) = guard {
                    match e {
                        NetError::OversizedFrame => {
                            g.note(Offence::OversizedPacket);
                        }
                        NetError::BadFrameMagic => {
                            g.note(Offence::MalformedPacket);
                        }
                        NetError::Timeout => {
                            g.note(Offence::Timeout);
                        }
                        _ => {}
                    }
                }
                break;
            }
        };
        frames += 1;
        if frames > net.max_frames_per_conn {
            break;
        }
        // The pure frozen responder: decodes, answers, and returns a Reject frame
        // for an undecodable request. No consensus logic is duplicated here.
        let resp = respond_bytes(chain, identity, &frame);
        if write_frame(&mut stream, &resp).is_err() {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asert::asert_next_target;
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::frozen_chain::GenesisSpec;
    use crate::frozen_p2p::{
        IdentityMismatch, Message, RejectCode, Rejection, decode_message, encode_message,
    };
    use crate::header::{CanonicalHeader, HEADER_LEN};
    use crate::pow_compare::hash_meets_target;
    use crate::types::median_time_past;
    use crate::u256::U256;
    use crate::veltrishash::VeltrisHashParams;
    use std::time::Instant;

    // ---- cheap synthetic chains (fast grinding) ----

    fn cheap() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }
    const SYN_MAGIC: u32 = 0x5445_5354; // "TEST"
    const SYN_MAGIC_B: u32 = 0x564C_5444; // "VLTD"
    const MAINNET_MAGIC: u32 = 0x564C_544D;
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

    // A generous NetLimits for functional tests (no spurious timeouts).
    fn net_ok() -> NetLimits {
        NetLimits {
            connect_timeout: Duration::from_secs(3),
            io_timeout: Duration::from_secs(5),
            ..NetLimits::testing()
        }
    }

    // A raw listener that hands each accepted stream to `handler`. Serves exactly
    // `conns` connections then exits (dropping the listener).
    fn spawn_raw<F>(conns: usize, handler: F) -> SocketAddr
    where
        F: Fn(TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut served = 0;
            for incoming in listener.incoming() {
                if let Ok(stream) = incoming {
                    handler(stream);
                }
                served += 1;
                if served >= conns {
                    break;
                }
            }
        });
        addr
    }

    // A raw server that performs a valid handshake/tip, but answers GetHeaders
    // with a single caller-tampered header (drives the client's append_at to the
    // corresponding rejection over a real socket).
    fn spawn_tampering_server(base: &FrozenChain, tamper: fn(&mut CanonicalHeader)) -> SocketAddr {
        let good_id = id_of(base);
        let tip_hash = base.tip().hash;
        let child1 = base.headers()[1].serialize();
        spawn_raw(1, move |mut s| {
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
            loop {
                let frame = match read_frame(&mut s, MAX_MESSAGE_SIZE) {
                    Ok(f) => f,
                    Err(_) => break,
                };
                let reply = match decode_message(&frame) {
                    Ok(Message::Hello(_)) => encode_message(&Message::Hello(good_id.clone())),
                    Ok(Message::Tip { .. }) => encode_message(&Message::Tip {
                        height: 1,
                        hash: tip_hash,
                    }),
                    Ok(Message::GetHeaders { .. }) => {
                        let mut h = CanonicalHeader::deserialize(&child1).unwrap();
                        tamper(&mut h);
                        encode_message(&Message::Headers(vec![h.serialize()]))
                    }
                    _ => encode_message(&Message::Reject {
                        code: RejectCode::Unexpected,
                        reason: String::new(),
                    }),
                };
                if write_frame(&mut s, &reply).is_err() {
                    break;
                }
            }
        })
    }

    fn poll_until<F: Fn() -> bool>(cond: F, within: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < within {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        cond()
    }

    // ---- positive: real-socket synchronization ----

    #[test]
    fn genesis_only_peer_syncs_a_full_chain_over_tcp() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 5));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.tip().hash, a.tip().hash);
        assert_eq!(b.total_work(), a.total_work());
        assert_eq!(b.height(), 5);
        server.shutdown();
    }

    #[test]
    fn multi_batch_sync_over_tcp() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 11));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let mut b = syn_chain(SYN_MAGIC, 0);
        // Limits::testing() batch = 4 => several request rounds on one connection.
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.tip().hash, a.tip().hash);
        assert_eq!(b.height(), 11);
        server.shutdown();
    }

    #[test]
    fn three_nodes_converge_over_tcp() {
        // A full; B genesis-only; C an intermediate prefix — all from one genesis.
        let params = cheap();
        let g = grind_genesis(SYN_MAGIC, &params);
        let build = || {
            let spec = GenesisSpec::from_header(g, SYN_MAGIC, SYN_POW_LIMIT, params).unwrap();
            FrozenChain::new(spec).unwrap()
        };
        let mut a = build();
        let mut kids = Vec::new();
        let mut t = T0 + 600;
        for _ in 0..8 {
            let child = mine_child(&a, t);
            a.append(&child).unwrap();
            kids.push(child);
            t += 600;
        }
        let mut c = build();
        for child in kids.iter().take(3) {
            c.append(child).unwrap();
        }
        let mut b = build();

        let a = Arc::new(a);
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let addr = server.local_addr();
        assert_eq!(
            connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap(),
            SyncOutcome::Synced
        );
        assert_eq!(
            connect_and_sync(addr, &mut c, &Limits::testing(), &net_ok()).unwrap(),
            SyncOutcome::Synced
        );
        assert_eq!(a.tip().hash, b.tip().hash);
        assert_eq!(b.tip().hash, c.tip().hash);
        assert_eq!(a.total_work(), b.total_work());
        assert_eq!(b.total_work(), c.total_work());
        server.shutdown();
    }

    #[test]
    fn restart_from_store_then_reconnect_is_a_noop() {
        use crate::frozen_store;
        let a = Arc::new(syn_chain(SYN_MAGIC, 6));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let addr = server.local_addr();

        let mut b = syn_chain(SYN_MAGIC, 0);
        assert_eq!(
            connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap(),
            SyncOutcome::Synced
        );
        // Persist B, reload it ("restart"), reconnect -> already in sync.
        let dir = std::env::temp_dir().join(format!(
            "vltr_fnet_restart_{}_{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("b.vfcs");
        frozen_store::save(&path, &b).unwrap();
        let mut reloaded = frozen_store::load(&path).unwrap();
        assert_eq!(reloaded.tip().hash, a.tip().hash);
        assert_eq!(
            connect_and_sync(addr, &mut reloaded, &Limits::testing(), &net_ok()).unwrap(),
            SyncOutcome::Synced
        );
        assert_eq!(reloaded.total_work(), a.total_work());
        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- negative: identity / framing / consensus rejections ----

    #[test]
    fn wrong_genesis_peer_is_rejected_at_handshake() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 3));
        let mut alt = id_of(&a);
        alt.genesis_hash[0] ^= 0xFF; // same magic, different genesis
        let server =
            FrozenServer::bind_with_identity("127.0.0.1:0", Arc::clone(&a), alt, net_ok()).unwrap();
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(
                IdentityMismatch::GenesisHash
            ))
        );
        assert_eq!(b.height(), 0);
        server.shutdown();
    }

    #[test]
    fn wrong_network_peer_is_rejected_at_handshake() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 3));
        let mut alt = id_of(&a);
        alt.network_magic = MAINNET_MAGIC;
        let server =
            FrozenServer::bind_with_identity("127.0.0.1:0", Arc::clone(&a), alt, net_ok()).unwrap();
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert!(matches!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(
                IdentityMismatch::NetworkMagic { .. }
            ))
        ));
        server.shutdown();
    }

    #[test]
    fn legacy_protocol_peer_is_rejected_at_handshake() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 3));
        let mut alt = id_of(&a);
        alt.protocol_id = b"veltris-legacy/1".to_vec();
        let server =
            FrozenServer::bind_with_identity("127.0.0.1:0", Arc::clone(&a), alt, net_ok()).unwrap();
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(
                IdentityMismatch::ProtocolId
            ))
        );
        server.shutdown();
    }

    #[test]
    fn wrong_network_by_true_chain_is_rejected() {
        // A genuinely different-network server (its own magic + genesis).
        let a = Arc::new(syn_chain(SYN_MAGIC_B, 3));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert!(matches!(
            out,
            SyncOutcome::Rejected(Rejection::IncompatibleIdentity(_))
        ));
        assert_eq!(b.height(), 0);
        server.shutdown();
    }

    #[test]
    fn invalid_pow_header_from_peer_is_rejected_over_tcp() {
        let base = syn_chain(SYN_MAGIC, 3);
        let addr = spawn_tampering_server(&base, |h| h.nonce = h.nonce.wrapping_add(1));
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::Rejected(Rejection::InvalidPow));
        assert_eq!(b.height(), 0);
    }

    #[test]
    fn invalid_asert_difficulty_from_peer_is_rejected_over_tcp() {
        let base = syn_chain(SYN_MAGIC, 3);
        // Halve the target (still canonical) so nBits != ASERT-expected.
        let addr = spawn_tampering_server(&base, |h| {
            let bumped = decode_compact_target(h.nbits, SYN_POW_LIMIT)
                .unwrap()
                .shr(1);
            h.nbits = encode_compact_target(bumped).unwrap();
        });
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::Rejected(Rejection::InvalidDifficulty));
    }

    #[test]
    fn invalid_timestamp_from_peer_is_rejected_over_tcp() {
        let base = syn_chain(SYN_MAGIC, 3);
        let addr = spawn_tampering_server(&base, |h| h.timestamp = T0); // == genesis time
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::Rejected(Rejection::InvalidTimestamp));
    }

    #[test]
    fn duplicate_headers_from_peer_are_rejected_over_tcp() {
        let base = syn_chain(SYN_MAGIC, 3);
        let good_id = id_of(&base);
        let tip_hash = base.tip().hash;
        let child1 = base.headers()[1].serialize();
        let addr = spawn_raw(1, move |mut s| {
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            loop {
                let frame = match read_frame(&mut s, MAX_MESSAGE_SIZE) {
                    Ok(f) => f,
                    Err(_) => break,
                };
                let reply = match decode_message(&frame) {
                    Ok(Message::Hello(_)) => encode_message(&Message::Hello(good_id.clone())),
                    Ok(Message::Tip { .. }) => encode_message(&Message::Tip {
                        height: 1,
                        hash: tip_hash,
                    }),
                    // A batch with a byte-identical duplicate: decode rejects it.
                    Ok(Message::GetHeaders { .. }) => {
                        encode_message(&Message::Headers(vec![child1, child1]))
                    }
                    _ => encode_message(&Message::Reject {
                        code: RejectCode::Unexpected,
                        reason: String::new(),
                    }),
                };
                if write_frame(&mut s, &reply).is_err() {
                    break;
                }
            }
        });
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert!(matches!(
            out,
            SyncOutcome::Rejected(Rejection::MalformedFrame(WireError::DuplicateHeaders))
        ));
    }

    #[test]
    fn competing_fork_is_deferred_over_tcp() {
        let params = cheap();
        let g = grind_genesis(SYN_MAGIC, &params);
        let build = || {
            let spec = GenesisSpec::from_header(g, SYN_MAGIC, SYN_POW_LIMIT, params).unwrap();
            FrozenChain::new(spec).unwrap()
        };
        let mut a = build();
        let ca = mine_child(&a, T0 + 600);
        a.append(&ca).unwrap();
        let mut b = build();
        let cb = mine_child(&b, T0 + 900); // different timestamp => different fork
        b.append(&cb).unwrap();
        let b_tip = b.tip().hash;

        let a = Arc::new(a);
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let out =
            connect_and_sync(server.local_addr(), &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::ForkDeferred);
        assert_eq!(b.tip().hash, b_tip, "fork not adopted");
        server.shutdown();
    }

    #[test]
    fn server_survives_malformed_and_oversized_frames() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 4));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let addr = server.local_addr();

        // (1) Garbage that is not a frame at all.
        {
            let mut s = TcpStream::connect(addr).unwrap();
            let _ = s.write_all(b"this is not a valid frame prefix!!");
            let _ = s.flush();
            // Server closes this connection; give it a moment.
        }
        // (2) A valid frame magic but an absurd declared length (never allocated).
        {
            let mut s = TcpStream::connect(addr).unwrap();
            let mut oversized = Vec::new();
            oversized.extend_from_slice(b"VFP1");
            oversized.push(2); // MSG_TIP
            oversized.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
            let _ = s.write_all(&oversized);
            let _ = s.flush();
        }

        // The server is unharmed: a normal client still syncs fully.
        let mut b = syn_chain(SYN_MAGIC, 0);
        let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap();
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.height(), 4);
        server.shutdown();
    }

    // ---- stability: disconnect / timeout / partial reads / reconnect / leaks ----

    #[test]
    fn peer_disconnect_mid_session_is_a_typed_error() {
        let a = syn_chain(SYN_MAGIC, 3);
        let good_id = id_of(&a);
        // Reply to the Hello, then drop the connection before the tip step.
        let addr = spawn_raw(1, move |mut s| {
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            if let Ok(frame) = read_frame(&mut s, MAX_MESSAGE_SIZE) {
                if matches!(decode_message(&frame), Ok(Message::Hello(_))) {
                    let _ = write_frame(&mut s, &encode_message(&Message::Hello(good_id.clone())));
                }
            }
            // stream dropped here -> peer disconnects
        });
        let mut b = syn_chain(SYN_MAGIC, 0);
        let res = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok());
        assert!(res.is_err(), "expected a transport error, got {res:?}");
        assert_eq!(b.height(), 0);
    }

    #[test]
    fn idle_peer_triggers_a_read_timeout() {
        // Accept, read the Hello, then never reply. The connection stays open
        // until the client gives up and closes it, so the client's own read
        // timeout is the only thing that can end the exchange; the long read
        // timeout here only bounds the thread's lifetime.
        let addr = spawn_raw(1, move |mut s| {
            let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
            let _ = read_frame(&mut s, MAX_MESSAGE_SIZE);
            let _ = s.read(&mut [0u8; 1]);
        });
        let mut b = syn_chain(SYN_MAGIC, 0);
        let net = NetLimits {
            io_timeout: Duration::from_millis(300),
            ..NetLimits::testing()
        };
        let res = connect_and_sync(addr, &mut b, &Limits::testing(), &net);
        assert!(matches!(res, Err(NetError::Timeout)), "got {res:?}");
    }

    #[test]
    fn dribbled_partial_writes_are_reassembled() {
        // A server that replies one byte at a time still yields whole frames.
        let a = syn_chain(SYN_MAGIC, 0); // genesis-only: handshake + tip => Synced
        let good_id = id_of(&a);
        let tip_hash = a.tip().hash;
        let addr = spawn_raw(1, move |mut s| {
            let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
            let dribble = |s: &mut TcpStream, bytes: &[u8]| {
                for b in bytes {
                    if s.write_all(&[*b]).is_err() {
                        return;
                    }
                    let _ = s.flush();
                    std::thread::sleep(Duration::from_millis(2));
                }
            };
            loop {
                let frame = match read_frame(&mut s, MAX_MESSAGE_SIZE) {
                    Ok(f) => f,
                    Err(_) => break,
                };
                let reply = match decode_message(&frame) {
                    Ok(Message::Hello(_)) => encode_message(&Message::Hello(good_id.clone())),
                    Ok(Message::Tip { .. }) => encode_message(&Message::Tip {
                        height: 0,
                        hash: tip_hash,
                    }),
                    _ => encode_message(&Message::Reject {
                        code: RejectCode::Unexpected,
                        reason: String::new(),
                    }),
                };
                dribble(&mut s, &reply);
            }
        });
        let mut b = syn_chain(SYN_MAGIC, 0);
        let net = NetLimits {
            io_timeout: Duration::from_secs(3),
            ..NetLimits::testing()
        };
        let out = connect_and_sync(addr, &mut b, &Limits::testing(), &net).unwrap();
        assert_eq!(out, SyncOutcome::Synced);
    }

    #[test]
    fn reconnect_after_a_completed_sync_works() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 3));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let addr = server.local_addr();
        let mut b = syn_chain(SYN_MAGIC, 0);
        assert_eq!(
            connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap(),
            SyncOutcome::Synced
        );
        // A second, independent connection to the same server (now already synced).
        assert_eq!(
            connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap(),
            SyncOutcome::Synced
        );
        assert!(server.accepted_connections() >= 2);
        server.shutdown();
    }

    #[test]
    fn connections_drain_after_clients_leave() {
        let a = Arc::new(syn_chain(SYN_MAGIC, 2));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let addr = server.local_addr();
        {
            let mut b = syn_chain(SYN_MAGIC, 0);
            connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()).unwrap();
        }
        // After the client disconnects, the handler exits and active drops to 0.
        assert!(
            poll_until(|| server.active_connections() == 0, Duration::from_secs(3)),
            "connections did not drain"
        );
        server.shutdown();
    }

    #[test]
    fn connect_to_a_dead_address_is_a_typed_error() {
        // Reserve a port, then drop the listener so nothing is listening.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let mut b = syn_chain(SYN_MAGIC, 0);
        let res = connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok());
        assert!(res.is_err(), "expected a connect error, got {res:?}");
    }

    // ---- Phase 100 security/abuse review: bounded connections ----

    #[test]
    fn server_caps_concurrent_connections() {
        use std::io::Read;
        // A server with a cap of 2 never services more than 2 concurrent peers and
        // deterministically closes the excess connection.
        let a = Arc::new(syn_chain(SYN_MAGIC, 2));
        let net = NetLimits {
            max_connections: 2,
            io_timeout: Duration::from_secs(3),
            ..NetLimits::testing()
        };
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net).unwrap();
        let addr = server.local_addr();

        // Hold two connections open (each occupies a handler blocked on read).
        let held: Vec<TcpStream> = (0..2).map(|_| TcpStream::connect(addr).unwrap()).collect();
        assert!(
            poll_until(|| server.active_connections() >= 2, Duration::from_secs(2)),
            "handlers did not start"
        );

        // A third connection is accepted at TCP level then immediately closed by
        // the server (read returns EOF), and the active count never exceeds 2.
        let mut over = TcpStream::connect(addr).unwrap();
        let _ = over.set_read_timeout(Some(Duration::from_secs(1)));
        let mut buf = [0u8; 1];
        let n = over.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "over-cap connection should be closed by the server");
        assert!(
            server.active_connections() <= 2,
            "connection cap exceeded: {}",
            server.active_connections()
        );

        drop(held);
        drop(over);
        server.shutdown();
    }

    #[test]
    fn connection_churn_does_not_break_the_server() {
        // Rapid open/close churn leaves the server serving and leaks nothing.
        let a = Arc::new(syn_chain(SYN_MAGIC, 3));
        let server = FrozenServer::bind("127.0.0.1:0", Arc::clone(&a), net_ok()).unwrap();
        let addr = server.local_addr();
        for _ in 0..60 {
            if let Ok(s) = TcpStream::connect(addr) {
                drop(s);
            }
        }
        // 60 connections exceed `max_connections`, so while churned handlers are
        // still live the server correctly refuses new connections (the client
        // sees `Disconnected`). Wait for them to finish before syncing; a leaked
        // handler fails here.
        assert!(
            poll_until(|| server.active_connections() == 0, Duration::from_secs(5)),
            "churned connections did not drain: {} active",
            server.active_connections()
        );
        // A normal sync still completes to the tip. Churned connections still in
        // the listen backlog can briefly refill the cap, so only that refusal
        // (`Disconnected`) is retried, within a bounded window; any other error,
        // or a refusal that persists, fails the test.
        let mut b = syn_chain(SYN_MAGIC, 0);
        let deadline = Instant::now() + Duration::from_secs(5);
        let out = loop {
            match connect_and_sync(addr, &mut b, &Limits::testing(), &net_ok()) {
                Err(NetError::Disconnected) if Instant::now() < deadline => {
                    assert!(
                        poll_until(|| server.active_connections() == 0, Duration::from_secs(5)),
                        "connections did not drain between sync attempts"
                    );
                }
                res => break res.unwrap(),
            }
        };
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(b.tip().hash, a.tip().hash);
        // Connections drain back to zero.
        assert!(
            poll_until(|| server.active_connections() == 0, Duration::from_secs(3)),
            "connections did not drain after churn"
        );
        server.shutdown();
    }
}
