//! One failed relay session silences a peer for `PEER_COOLDOWN`, and the node
//! now says so (the `multihost_tx_relay` intermittent, diagnosed 2027-01-02).
//!
//! WHAT THIS PINS, AND WHY IT EXISTS.
//!
//! `multihost_tx_relay::a_real_transaction_is_seen_only_where_relay_actually_carried_it`
//! failed on hosted ubuntu in run 51988259720 and passed in the three runs
//! before it and six local runs after. The failure log showed a faucet that
//! granted in 0.0s, an origin node that held the transaction, two nodes agreeing
//! on the tip, and a receiver whose own relay listener answered all 120 polls
//! over 60 seconds with `not-found`. Nothing anywhere said why.
//!
//! The mechanism:
//!
//!   1. `relay_with_peer` returns `Ok((0, true, None))` when the connect fails —
//!      a FAILED session, not a transport error.
//!   2. `relay_transactions_targets` calls `PeerSchedule::record(addr, true)`,
//!      which sets `until[addr] = now + PEER_COOLDOWN`. PEER_COOLDOWN is 60s.
//!   3. Every later sweep hits `if schedule.waiting(addr) { continue; }` — no
//!      dial, no error, nothing logged.
//!   4. `relay_once` returns `Ok(0)`, which is also what it returns when there
//!      is simply nothing to relay, and `veltris-node start` discarded even that
//!      with `unwrap_or(0)`.
//!
//! So a node that loses one startup race relays nothing for a minute while
//! looking perfectly healthy. The harness's relay window is also 60 seconds,
//! which is why the test was a coin flip rather than a steady failure.
//!
//! The two assertions below are the whole mechanism, and they need no sleep and
//! no second process. The decisive one is the SECOND sweep: `sessions_failed`
//! must stay at 1 while `peers_cooling` becomes 1. A second failure would mean
//! the peer was dialled again; staying at 1 proves it was skipped untouched.
//!
//! Deadlines are not involved and none is changed here. This test would have
//! passed before the cooldown was observable too — it could just never have been
//! written, because there was nothing to read.

use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::config::HardeningSettings;
use veltris::econ_node::{Node, NodeConfig};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vltr_relay_cooldown_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A port nothing is listening on: bound to learn the number, then released.
/// Connecting to it is refused immediately on loopback, which is the fast,
/// deterministic version of the startup race that caused the intermittent.
fn dead_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("a spare port");
    let p = l.local_addr().unwrap().port();
    drop(l);
    p
}

#[test]
fn a_failed_relay_session_skips_the_peer_without_dialling_it_again() {
    let dir = scratch();
    let out = Command::new(NODE)
        .args([
            "init",
            "--network",
            "veltris-private-testnet-1",
            "--wallet-encryption",
            "none",
            "--dir",
        ])
        .arg(&dir)
        .output()
        .expect("init");
    assert!(
        out.status.success(),
        "init: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let path = NodeConfig::path_in(&dir);
    let mut cfg = NodeConfig::load(&path).expect("load node.toml");
    // No listeners are started and nothing is mined: this exercises the relay
    // CLIENT only, which is where the cooldown lives.
    cfg.services.relay_enabled = false;
    cfg.services.observe_enabled = false;
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.seeds.clear();
    cfg.peers.clear();
    let dead = format!("127.0.0.1:{}", dead_port());
    cfg.relay_peers = vec![dead.clone()];
    cfg.save(&path).expect("save node.toml");

    let mut node = Node::open(NodeConfig::load(&path).expect("reload")).expect("open");

    // Nothing has been attempted yet.
    assert_eq!(
        node.relay_health(),
        (0, 0),
        "a node that has not swept yet reports no failures and nothing cooling"
    );

    // Sweep one: the peer is dialled, the connect is refused, the session fails.
    // `peers_cooling` is 0 for THIS sweep because the peer was not skipped in
    // it — it was tried.
    let gained = node
        .relay_once()
        .expect("a refused peer is not a node error");
    assert_eq!(gained, 0, "nothing can be gained from a peer that refused");
    assert_eq!(
        node.relay_health(),
        (1, 0),
        "one failed session, and the peer was tried rather than skipped in the \
         sweep that failed"
    );

    // Sweep two: the cooldown is in force. The peer must be SKIPPED, not
    // retried — so the failure count must not move.
    let gained = node
        .relay_once()
        .expect("a cooling peer is not a node error");
    assert_eq!(gained, 0, "a skipped peer delivers nothing");
    let (failed, cooling) = node.relay_health();
    assert_eq!(
        failed, 1,
        "the peer must not have been dialled a second time: a second failure \
         here would mean the cooldown did not hold"
    );
    assert_eq!(
        cooling, 1,
        "the one configured relay peer must be reported as cooling, which is \
         the state that was previously invisible"
    );

    // That these same two numbers reach `/status` and the Prometheus text is
    // asserted where an `Observation` can be built without a running listener:
    // `econ_node::tests::relay_cooldown_is_reported_by_status`.

    drop(node);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same condition, in a real `veltris-node start` process: the operator must
/// be TOLD.
///
/// The mechanism above was invisible in three places at once -- the schedule
/// skipped silently, `relay_once` returned `Ok(0)`, and the run loop discarded
/// even that with `unwrap_or(0)`. Fixing the first two without the third would
/// leave an operator exactly where run 51988259720 left its investigators: a
/// node that looks healthy and moves no transactions. So the message itself is
/// asserted, not just the numbers behind it.
#[test]
fn a_running_node_says_when_its_relay_peers_are_being_skipped() {
    let dir = scratch();
    let out = Command::new(NODE)
        .args([
            "init",
            "--network",
            "veltris-private-testnet-1",
            "--wallet-encryption",
            "none",
            "--dir",
        ])
        .arg(&dir)
        .output()
        .expect("init");
    assert!(
        out.status.success(),
        "init: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let path = NodeConfig::path_in(&dir);
    let mut cfg = NodeConfig::load(&path).expect("load node.toml");
    cfg.services.relay_enabled = false;
    cfg.services.observe_enabled = false;
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.seeds.clear();
    cfg.peers.clear();
    cfg.relay_peers = vec![format!("127.0.0.1:{}", dead_port())];
    cfg.save(&path).expect("save node.toml");

    let log_path = dir.join("node.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let mut child = Command::new(NODE)
        .args(["start", "--dir"])
        .arg(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .expect("start");

    // Two loop iterations is all it takes: one to fail the session, one to skip
    // the cooling peer. The loop runs every 500 ms, so 20 s is generous and is a
    // bound on the wait, not a threshold anything is judged against.
    let began = Instant::now();
    let mut seen = String::new();
    let said = loop {
        seen = std::fs::read_to_string(&log_path).unwrap_or_default();
        if seen.contains("relay peer(s) are being skipped after a failed session") {
            break true;
        }
        if began.elapsed() > Duration::from_secs(20) {
            break false;
        }
        std::thread::sleep(Duration::from_millis(250));
    };

    let _ = child.kill();
    let _ = child.wait();
    assert!(
        said,
        "a node whose only relay peer refused must say so. Log was:\n{seen}"
    );
    assert!(
        seen.contains("transactions will not move to or from them"),
        "and it must say what that costs, not just that it happened:\n{seen}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
