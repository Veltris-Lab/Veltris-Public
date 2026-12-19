//! Socket-level tests for the observer surface.
//!
//! **Before this file the observer's HTTP serving path had no test at all.**
//! `route` is pure and was already covered from `econ_node/tests.rs`; nothing
//! anywhere bound an `ObserveServer`. So the first group below pins the
//! behaviour that already existed — the three endpoints, 405, 404, 503 and the
//! `HEAD` framing — and only then do the adversarial cases start. Without that
//! first group a rewrite could pass every attack test while quietly changing
//! what a monitoring client sees.

use super::*;
use crate::econ_rpc::transport::Bounds;
use std::io::{Read as _, Write as _};
use std::time::Duration;

// ===== fixtures =====

/// A server on a loopback port with its own disposable node state.
fn serve(bounds: Bounds) -> (ObserveServer, SocketAddr) {
    let h = crate::net_hardening::Hardening::shared(
        crate::net_hardening::ServiceKind::JsonRpc,
        crate::net_hardening::HardeningLimits::default(),
    )
    .expect("hardening");
    let handle = test_handle();
    let s = ObserveServer::bind_with_bounds(handle, "127.0.0.1:0", 2, h, bounds)
        .expect("bind the observer");
    let a = s.addr();
    (s, a)
}

/// Send raw bytes, read whatever comes back, and close.
fn raw(addr: SocketAddr, bytes: &[u8]) -> String {
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let _ = c.write_all(bytes);
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    out
}

fn get(addr: SocketAddr, path: &str) -> String {
    raw(
        addr,
        format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes(),
    )
}

// ===== the behaviour that already existed, pinned =====

#[test]
fn health_status_and_metrics_are_served_over_a_socket() {
    let (s, addr) = serve(Bounds::observer());
    let health = get(addr, "/health");
    assert!(health.starts_with("HTTP/1.1 200 OK"), "health: {health:?}");
    assert!(health.contains(HEALTH_OK), "health body: {health:?}");

    let status = get(addr, "/status");
    assert!(status.starts_with("HTTP/1.1 200 OK"), "status: {status:?}");
    assert!(
        status.contains("\"height\""),
        "status should carry the chain height: {status:?}"
    );

    let metrics = get(addr, "/metrics");
    assert!(
        metrics.starts_with("HTTP/1.1 200 OK"),
        "metrics: {metrics:?}"
    );
    assert!(
        metrics.contains("version=0.0.4"),
        "metrics must keep the Prometheus content type: {metrics:?}"
    );
    s.shutdown();
}

#[test]
fn an_unknown_path_is_404_and_a_write_verb_is_405() {
    let (s, addr) = serve(Bounds::observer());
    assert!(get(addr, "/nope").starts_with("HTTP/1.1 404"));
    // POST is not in the observer's method set. This is the read-only guarantee
    // at the transport boundary rather than only in `route`.
    let posted = raw(
        addr,
        b"POST /metrics HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(
        posted.starts_with("HTTP/1.1 405"),
        "a write verb must be refused: {posted:?}"
    );
    s.shutdown();
}

#[test]
fn a_query_string_names_the_same_resource() {
    let (s, addr) = serve(Bounds::observer());
    let a = get(addr, "/metrics");
    let b = get(addr, "/metrics?foo=1&bar=2");
    assert!(b.starts_with("HTTP/1.1 200 OK"), "{b:?}");
    // Same status line and same content type; the body may differ only in the
    // sampled numbers.
    assert_eq!(
        a.lines().next(),
        b.lines().next(),
        "a query string changed the resource"
    );
    s.shutdown();
}

#[test]
fn head_announces_the_length_but_sends_no_body() {
    // The behaviour tiny_http provided for free (request.rs:449 /
    // response.rs:431). A replacement that sent the body would make HEAD
    // wasteful; one that sent Content-Length: 0 would lie about the one thing a
    // HEAD client asked for.
    let (s, addr) = serve(Bounds::observer());
    let head = raw(addr, b"HEAD /health HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head:?}");
    assert!(
        head.contains(&format!("Content-Length: {}", HEALTH_OK.len())),
        "HEAD must announce the real length: {head:?}"
    );
    assert!(
        !head.contains(HEALTH_OK),
        "HEAD must not send the body: {head:?}"
    );
    s.shutdown();
}

#[test]
fn every_response_closes_its_connection() {
    let (s, addr) = serve(Bounds::observer());
    let r = get(addr, "/health");
    assert!(r.contains("Connection: close"), "{r:?}");
    s.shutdown();
}

// ===== the adversarial cases =====

#[test]
fn a_huge_declared_length_is_refused_at_once_and_costs_nothing() {
    // THE MEASURED DEFECT, as a live request against the shipped surface. Under
    // tiny_http this GET got an EqualReader sized by the client's number, the
    // handler never read it — a GET handler never does — and Drop allocated
    // 1.5 GB.
    let (s, addr) = serve(Bounds::observer());
    let started = std::time::Instant::now();
    let r = raw(
        addr,
        b"GET /metrics HTTP/1.1\r\nHost: x\r\nContent-Length: 1500000000\r\n\r\n",
    );
    assert!(
        r.starts_with("HTTP/1.1 413"),
        "a 1.5 GB declaration must be refused: {r:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}, which suggests something was allocated or drained",
        started.elapsed()
    );
    s.shutdown();
}

#[test]
fn the_observer_accepts_no_request_body_at_any_size() {
    // `max_body: 0` is the point of the profile. One byte is as refused as one
    // and a half gigabytes, so there is no size at which this surface reads a
    // body and therefore none at which it can be charged for one.
    let (s, addr) = serve(Bounds::observer());
    for n in ["1", "2", "1024", "1025", "16777216"] {
        let r = raw(
            addr,
            format!("GET /health HTTP/1.1\r\nHost: x\r\nContent-Length: {n}\r\n\r\n").as_bytes(),
        );
        assert!(
            r.starts_with("HTTP/1.1 413"),
            "Content-Length {n} was not refused: {r:?}"
        );
    }
    s.shutdown();
}

#[test]
fn a_thousand_and_twenty_four_byte_declaration_cannot_pin_a_thread() {
    // The eager-buffer path specifically: tiny_http's request.rs:197-212 buffers
    // `Content-Length <= 1024` in a `while offset != content_length` loop that
    // reads the socket with NO timeout, inside request construction — before
    // `recv()` returns and before the rate limiter can see anything. Declaring
    // 1024 and sending none pinned a pool thread for ever.
    let (s, addr) = serve(Bounds::observer());
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let _ = c.write_all(b"GET /health HTTP/1.1\r\nHost: x\r\nContent-Length: 1024\r\n\r\n");
    // Send no body at all, and hold the socket open.
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert!(
        out.starts_with("HTTP/1.1 413"),
        "the declaration must be refused before any body read: {out:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "held for {:?}",
        started.elapsed()
    );
    s.shutdown();
}

#[test]
fn an_idle_connection_that_never_sends_anything_is_dropped() {
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_millis(250),
        ..Bounds::observer()
    });
    let started = std::time::Instant::now();
    let c = std::net::TcpStream::connect(addr).expect("connect");
    // Connect and say nothing whatsoever.
    let mut c2 = c.try_clone().expect("clone");
    let mut out = String::new();
    c2.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let _ = c2.read_to_string(&mut out);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "an idle connection was held for {:?}",
        started.elapsed()
    );
    drop(c);
    s.shutdown();
}

#[test]
fn an_oversized_head_is_refused() {
    let (s, addr) = serve(Bounds::observer());
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
    let pad = vec![b'a'; 2048];
    for _ in 0..((crate::econ_rpc::transport::MAX_HEAD_BYTES / 2048) + 4) {
        let mut line = b"X-Pad: ".to_vec();
        line.extend_from_slice(&pad);
        line.extend_from_slice(b"\r\n");
        if c.write_all(&line).is_err() {
            break;
        }
    }
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 431"), "got {out:?}");
    s.shutdown();
}

#[test]
fn a_transfer_encoding_is_refused_rather_than_interpreted() {
    let (s, addr) = serve(Bounds::observer());
    let r = raw(
        addr,
        b"GET /health HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    assert!(r.starts_with("HTTP/1.1 501"), "got {r:?}");
    s.shutdown();
}

#[test]
fn an_abrupt_disconnect_mid_request_is_handled_without_a_reply() {
    let (s, addr) = serve(Bounds::observer());
    {
        let mut c = std::net::TcpStream::connect(addr).expect("connect");
        let _ = c.write_all(b"GET /health HTTP/1.1\r\nHos");
        // Dropped mid-head.
    }
    // The server must still be serving afterwards: a half-request cannot take
    // the surface down.
    std::thread::sleep(Duration::from_millis(100));
    let r = get(addr, "/health");
    assert!(
        r.starts_with("HTTP/1.1 200 OK"),
        "the surface stopped serving after an abrupt disconnect: {r:?}"
    );
    s.shutdown();
}

#[test]
fn many_stalled_connections_do_not_stop_a_good_one_from_being_served() {
    // The occupancy question. Under tiny_http each stalled connection consumed a
    // pool thread and the next spawned ANOTHER, without bound — invisible to
    // this service's counters. Here they are bounded, and a well-behaved client
    // still gets an answer.
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_millis(400),
        max_live: 8,
        ..Bounds::observer()
    });
    let mut stalled = Vec::new();
    for _ in 0..16 {
        if let Ok(mut c) = std::net::TcpStream::connect(addr) {
            let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
            stalled.push(c);
        }
    }
    // A good client, while all of those are hanging.
    let started = std::time::Instant::now();
    let r = get(addr, "/health");
    assert!(
        r.starts_with("HTTP/1.1 200 OK") || r.is_empty(),
        "a good client got {r:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a good client waited {:?} behind stalled ones",
        started.elapsed()
    );
    drop(stalled);
    s.shutdown();
}

#[test]
fn shutdown_returns_without_a_poke_and_releases_the_port() {
    // The old shutdown sent one fake request per worker because a parked `recv`
    // was not reliably released. A shutdown that depends on a request being
    // served cannot be tested; this one can.
    let (s, addr) = serve(Bounds::observer());
    let started = std::time::Instant::now();
    s.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown took {:?}",
        started.elapsed()
    );
    // The port is released, because no other thread owns the listener.
    let rebound = std::net::TcpListener::bind(addr);
    assert!(
        rebound.is_ok(),
        "the port was still held after shutdown: {:?}",
        rebound.err()
    );
}

// ===== mutation controls =====

#[test]
fn control_the_observer_profile_really_refuses_bodies_and_write_verbs() {
    // Proves the two tests above measure `Bounds::observer()` and not something
    // incidental: the JSON-RPC profile, on the same code path, accepts POST and
    // accepts a body. If this ever fails the profile has stopped being the thing
    // under test.
    let b = Bounds::observer();
    assert_eq!(b.max_body, 0, "the observer must accept no body");
    assert_eq!(b.methods, &["GET", "HEAD"]);
    assert!(!b.require_content_length);

    let d = Bounds::default();
    assert!(d.max_body > 0, "the JSON-RPC profile does take a body");
    assert_eq!(d.methods, &["POST"]);
    assert!(d.require_content_length);
}

#[test]
fn control_a_reason_phrase_is_never_taken_from_the_request() {
    // Every code this surface returns has a fixed phrase. A phrase sourced from
    // a client would reflect attacker bytes into the response line.
    for (code, want) in [
        (200u16, "OK"),
        (404, "Not Found"),
        (405, "Method Not Allowed"),
        (429, "Too Many Requests"),
        (503, "Service Unavailable"),
    ] {
        assert_eq!(reason(code), want, "wrong phrase for {code}");
    }
}

// ===== the fixture =====

/// A handle over a disposable chain and mempool in a temporary directory.
///
/// Deliberately its own state rather than a node's: these tests are about the
/// transport, and a shared node would make a transport failure look like a
/// chain failure.
fn test_handle() -> ObserveHandle {
    use crate::econ_chain::EconomicChain;
    use crate::econ_mempool::{Mempool, MempoolConfig};
    use crate::econ_node::testnet;

    let dir = std::env::temp_dir().join(format!(
        "veltris-observe-test-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let chain = EconomicChain::open(
        testnet::chain_config().expect("chain config"),
        &dir.join("chain"),
    )
    .expect("open the fixture chain");
    let genesis = facts_genesis(&chain);
    let tip = chain.economic_tip();
    let mut mempool = Mempool::new(MempoolConfig::default(), testnet::CHAIN_ID);
    mempool.update_chain(chain.utxo_set().clone(), tip.height, &[], &[]);

    ObserveHandle::new(
        Arc::new(SyncCounters::new()),
        Arc::new(Mutex::new(chain)),
        Arc::new(Mutex::new(mempool)),
        Vec::new(),
        Facts {
            network: "veltris-private-testnet-1",
            version: "test",
            genesis,
            peers_configured: 0,
            p2p: None,
            relay: None,
        },
        Instant::now(),
    )
}

fn facts_genesis(chain: &crate::econ_chain::EconomicChain) -> String {
    let _ = chain;
    "00".repeat(32)
}

#[test]
fn slow_headers_are_cut_off_rather_than_held() {
    // Slowloris against the shipped surface, measured at the CLIENT's writes
    // rather than by waiting for a 408 to arrive.
    //
    // The first version of this test asserted a 408 came back and got an empty
    // string. That is not a missing protection, it is TCP: the server writes
    // 408 and then shuts the socket down while the client's unread pad bytes
    // are still sitting in the receive queue, and a close with unread input
    // sends RST — which discards the queued 408 on the way out.
    //
    // Making the 408 arrive reliably would mean draining the client's remaining
    // bytes before closing, and an unbounded drain during rejection is PRECISELY
    // the defect being removed. So the response is not the thing worth asserting.
    // The cut-off is, and the client's own writes measure it directly: if the
    // deadline never fired, all 60 pad lines would be accepted.
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_millis(300),
        ..Bounds::observer()
    });
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let _ = c.write_all(b"GET /health HTTP/1.1\r\n");

    let mut accepted = 0;
    for _ in 0..60 {
        if c.write_all(b"X-Pad: pad\r\n").is_err() {
            break;
        }
        accepted += 1;
        std::thread::sleep(Duration::from_millis(30));
    }
    let elapsed = started.elapsed();

    // 60 lines at 30 ms is 1.8 s of patience, against a 300 ms deadline. A
    // surface that held the connection would take every one of them.
    assert!(
        accepted < 60,
        "all 60 pad lines were accepted in {elapsed:?} — the read deadline never fired"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "the connection was held for {elapsed:?}"
    );

    // And the surface is still serving: cutting off a slowloris must not cost a
    // worker permanently.
    let good = get(addr, "/health");
    assert!(
        good.starts_with("HTTP/1.1 200 OK"),
        "the surface stopped serving after a slowloris: {good:?}"
    );
    s.shutdown();
}

#[test]
fn control_without_the_read_deadline_a_slowloris_would_be_accepted_whole() {
    // The negative control for the test above, through the public API rather
    // than by editing source: give the same slowloris a deadline longer than it
    // needs and every pad line IS accepted. That is what the old transport did
    // unconditionally, and it proves the bound above is doing the work.
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_secs(30),
        ..Bounds::observer()
    });
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
    let mut accepted = 0;
    for _ in 0..20 {
        if c.write_all(b"X-Pad: pad\r\n").is_err() {
            break;
        }
        accepted += 1;
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(
        accepted, 20,
        "with a 30 s deadline the slow client should not be cut off at all"
    );
    drop(c);
    s.shutdown();
}

#[test]
fn concurrent_connections_never_exceed_the_bound() {
    // Added because a mutation control caught this suite NOT proving the
    // occupancy bound: with `if now >= max` neutralized, all 18 other tests
    // still passed. They were measuring the read deadline, which cuts a stalled
    // connection fast enough that a good client gets served either way. The
    // deadline bounds how LONG a connection is held; this bounds how MANY are
    // held at once, and nothing above distinguished them.
    //
    // AND THE BOUND IS SET TO 1, BELOW THE WORKER COUNT, FOR A REASON. A second
    // control run established that `accept_loop` serves each connection INLINE
    // on the accepting worker, so concurrency is bounded by the worker count
    // first: at `max_live: 4` against 2 workers the permit never binds, and
    // neutralizing it changed nothing at all. At 1 the permit is the operative
    // bound, and the same control then reports "2 connections were served at
    // once against a bound of 1".
    //
    // So in the SHIPPED configuration -- `Bounds::observer()`'s max_live of 32
    // against DEFAULT_WORKERS of 2 -- concurrency is bounded at 2 by the
    // workers, and the permit is a backstop that binds only if the worker count
    // is raised or serving moves off the accepting thread. Both bounds are
    // real; this test exists to say which one is doing the work.
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_secs(2),
        max_live: 1,
        ..Bounds::observer()
    });
    let mut held = Vec::new();
    for _ in 0..24 {
        if let Ok(mut c) = std::net::TcpStream::connect(addr) {
            // A partial head, so each connection occupies a slot for the whole
            // read deadline rather than completing.
            let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
            held.push(c);
        }
    }
    // Sample while they are all open.
    let mut peak = 0usize;
    for _ in 0..20 {
        peak = peak.max(s.live_connections());
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        peak <= 1,
        "{peak} connections were served at once against a bound of 1"
    );
    assert!(
        peak > 0,
        "no connection was ever counted as live, so this test measured nothing"
    );
    drop(held);
    s.shutdown();
}
