//! Socket-level adversarial tests for the faucet's transport.
//!
//! The faucet already had socket-level tests — 39 of them, covering attribution,
//! cooldowns and rate limiting — and they pass unchanged against this transport.
//! These add only what they did not cover: what an attacker can do to the
//! *reading* of a request, as opposed to what a client can ask the faucet to do.

use super::*;
use crate::econ_faucet::{Faucet, FaucetConfig};
use crate::econ_rpc::transport::Bounds;
use std::io::{Read as _, Write as _};
use std::time::Duration;

fn disposable_faucet() -> Arc<Mutex<Faucet>> {
    use crate::econ_node::{Node, NodeConfig};
    let dir = std::env::temp_dir().join(format!(
        "veltris-faucet-transport-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fixture dir");

    let (mut cfg, _addr, _created) =
        Node::init(&dir, Some(crate::econ_node::WalletEncryption::None)).expect("node init");
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = false;
    cfg.hardening = crate::econ_node::config::HardeningSettings::testing();
    cfg.save(&NodeConfig::path_in(&dir))
        .expect("save node config");

    std::fs::write(
        dir.join("faucet.key"),
        hex::encode(crate::econ_node::testnet::faucet_secret()),
    )
    .expect("write the key file");

    let mut fcfg = FaucetConfig::default();
    fcfg.limits.payout_stardust = 1_000;
    fcfg.limits.per_request_max_stardust = 1_000;
    fcfg.save(&FaucetConfig::path_in(&dir))
        .expect("save faucet config");

    let mut faucet = Faucet::open(&dir).expect("open the faucet");
    faucet.refresh_readiness();
    Arc::new(Mutex::new(faucet))
}

fn serve(bounds: Bounds) -> (FaucetServer, SocketAddr) {
    let hardening = crate::net_hardening::Hardening::shared(
        crate::net_hardening::ServiceKind::JsonRpc,
        crate::net_hardening::HardeningLimits::testing(),
    )
    .expect("hardening");
    let s = FaucetServer::bind_with_bounds(
        disposable_faucet(),
        "127.0.0.1:0",
        2,
        hardening,
        SourcePolicy::direct(),
        bounds,
    )
    .expect("bind the faucet");
    let a = s.addr();
    (s, a)
}

fn raw(addr: SocketAddr, bytes: &[u8]) -> String {
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(10))).ok();
    let _ = c.write_all(bytes);
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    out
}

#[test]
fn the_read_endpoints_still_answer_over_a_socket() {
    // Pinned before the attacks: the swap must not change what a monitoring
    // client sees.
    let (s, addr) = serve(FaucetServer::bounds());
    for path in ["/health", "/status", "/metrics"] {
        let r = raw(
            addr,
            format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes(),
        );
        assert!(r.starts_with("HTTP/1.1 200 OK"), "{path} gave {r:?}");
    }
    s.shutdown();
}

#[test]
fn a_huge_declared_length_is_refused_before_a_body_byte_is_read() {
    // Under tiny_http this was charged twice over: the parse allocated for the
    // declared length, and the 429 path then dropped the Request unread, which
    // made EqualReader::drop allocate the remainder on the way out.
    let (s, addr) = serve(FaucetServer::bounds());
    let started = std::time::Instant::now();
    let r = raw(
        addr,
        b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 1500000000\r\n\r\n",
    );
    assert!(
        r.starts_with("HTTP/1.1 413"),
        "a 1.5 GB declaration must be refused: {r:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "took {:?}, which suggests an allocation or a drain",
        started.elapsed()
    );
    s.shutdown();
}

#[test]
fn a_declaration_just_over_the_cap_is_refused_and_one_at_the_cap_is_not() {
    // The boundary, in both directions, so the test cannot pass by refusing
    // everything.
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_millis(300),
        ..FaucetServer::bounds()
    });
    let over = raw(
        addr,
        format!(
            "POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        )
        .as_bytes(),
    );
    assert!(over.starts_with("HTTP/1.1 413"), "over the cap: {over:?}");

    // At the cap the transport accepts the declaration and waits for the body;
    // sending a short one is a client fault, not a refusal of the length.
    let at_cap = raw(
        addr,
        format!(
            "POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES
        )
        .as_bytes(),
    );
    assert!(
        !at_cap.starts_with("HTTP/1.1 413"),
        "a body exactly at the cap must not be refused as too large: {at_cap:?}"
    );
    s.shutdown();
}

#[test]
fn a_stalled_body_does_not_hold_a_worker() {
    let (s, addr) = serve(Bounds {
        read_deadline: Duration::from_millis(300),
        ..FaucetServer::bounds()
    });
    let started = std::time::Instant::now();
    let mut c = std::net::TcpStream::connect(addr).expect("connect");
    c.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let _ = c.write_all(b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 400\r\n\r\n");
    let _ = c.write_all(b"{\"address\":\"");
    // Then nothing. 400 declared, 12 sent.
    let mut out = String::new();
    let _ = c.read_to_string(&mut out);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the worker was held for {:?}",
        started.elapsed()
    );
    // And the faucet still serves.
    let good = raw(addr, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n");
    assert!(
        good.starts_with("HTTP/1.1 200 OK"),
        "the faucet stopped serving: {good:?}"
    );
    s.shutdown();
}

#[test]
fn a_rejected_request_is_not_drained() {
    // The specific 429 defect: a rate-limited caller declaring a large body was
    // answered 429 and then had its declared length allocated by the Request's
    // Drop. Here the refusal happens before the body is read at all, so the
    // declared length costs nothing even when the caller is refused.
    let hardening = crate::net_hardening::Hardening::shared(
        crate::net_hardening::ServiceKind::JsonRpc,
        crate::net_hardening::HardeningLimits {
            request_burst: 1,
            requests_per_sec: 1,
            ..crate::net_hardening::HardeningLimits::testing()
        },
    )
    .expect("hardening");
    let s = FaucetServer::bind_with_bounds(
        disposable_faucet(),
        "127.0.0.1:0",
        2,
        hardening,
        SourcePolicy::direct(),
        FaucetServer::bounds(),
    )
    .expect("bind");
    let addr = s.addr();

    // Spend the burst.
    let _ = raw(addr, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n");
    let _ = raw(addr, b"GET /health HTTP/1.1\r\nHost: x\r\n\r\n");

    // Now a refused caller declaring a huge body.
    let started = std::time::Instant::now();
    let r = raw(
        addr,
        format!(
            "POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES
        )
        .as_bytes(),
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "a refused caller cost {:?}",
        started.elapsed()
    );
    // Either refused for rate (429) or for size — never served, never drained.
    assert!(
        r.starts_with("HTTP/1.1 429") || r.starts_with("HTTP/1.1 408") || r.is_empty(),
        "unexpected answer to a refused oversized caller: {r:?}"
    );
    s.shutdown();
}

#[test]
fn an_unsupported_verb_and_a_transfer_encoding_are_refused() {
    let (s, addr) = serve(FaucetServer::bounds());
    let put = raw(
        addr,
        b"PUT /request HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n",
    );
    assert!(put.starts_with("HTTP/1.1 405"), "PUT gave {put:?}");
    let te = raw(
        addr,
        b"POST /request HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    assert!(te.starts_with("HTTP/1.1 501"), "chunked gave {te:?}");
    s.shutdown();
}

#[test]
fn two_content_lengths_are_refused_as_smuggling() {
    let (s, addr) = serve(FaucetServer::bounds());
    let r = raw(
        addr,
        b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 90\r\n\r\nhello",
    );
    assert!(r.starts_with("HTTP/1.1 400"), "got {r:?}");
    s.shutdown();
}

#[test]
fn shutdown_returns_without_a_poke_and_releases_the_port() {
    let (s, addr) = serve(FaucetServer::bounds());
    let started = std::time::Instant::now();
    s.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "shutdown took {:?}",
        started.elapsed()
    );
    assert!(
        std::net::TcpListener::bind(addr).is_ok(),
        "the port was still held after shutdown"
    );
}

#[test]
fn control_the_faucet_profile_matches_what_route_actually_answers() {
    // If `route` grows a verb or the cap moves, this fails rather than letting
    // the transport silently refuse something the service means to serve.
    let b = FaucetServer::bounds();
    assert_eq!(b.methods, &["GET", "HEAD", "POST"]);
    assert_eq!(b.max_body, MAX_BODY_BYTES);
    assert!(
        !b.require_content_length,
        "the three read endpoints carry no body"
    );
}
