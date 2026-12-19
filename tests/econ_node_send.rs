//! `veltris-node send` against real processes (Phase 127).
//!
//! The CLI never opens the wallet: it queues a request in the data directory
//! and the running node plans, signs, and submits. These tests drive the real
//! binary — a stopped node, refusals made before anything is queued, and a
//! running node that answers, with the exit codes an operator's script sees.
//! Loopback and spare ports only; mechanism evidence, not a network test.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::config::HardeningSettings;
use veltris::econ_node::{NodeConfig, send};
use veltris::econ_wallet::Wallet;

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vltr_send_cli_{tag}_{}_{}",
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

fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a spare port"))
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

fn node(args: &[&str], dir: &Path) -> Output {
    Command::new(NODE)
        .args(args)
        .arg("--dir")
        .arg(dir)
        .output()
        .expect("run veltris-node")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Initialize `dir` on spare loopback ports, with these peers, not mining.
fn init(dir: &Path, p2p: u16, relay: u16, observe: u16, peers: &[(u16, u16)]) -> NodeConfig {
    // PINNED TO THE PRIVATE TESTNET (Cycle 28). `init` without `--network` now
    // chooses the PUBLIC testnet, because `NetworkProfile::default_for_init`
    // switches once the build carries the launch values -- which it does again
    // as of the Decision 1 restoration. On the public testnet `same-account`
    // signing trust is REFUSED AT STARTUP rather than downgraded
    // (CYCLE-19-SIGNING-TRUST.md), so this node signs nothing and `send` fails
    // with "unauthorized" instead of a readiness refusal. That protection is
    // correct; this test is about send exit codes and relay on a development
    // network, so it names that network instead of inheriting a default.
    let out = node(
        &[
            "init",
            "--network",
            "veltris-private-testnet-1",
            "--wallet-encryption",
            "none",
        ],
        dir,
    );
    assert!(out.status.success(), "init: {}", text(&out.stderr));
    let path = NodeConfig::path_in(dir);
    let mut cfg = NodeConfig::load(&path).unwrap();
    cfg.services.p2p_port = p2p;
    cfg.services.relay_port = relay;
    cfg.services.relay_enabled = true;
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.services.observe_enabled = true;
    cfg.services.observe_port = observe;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.seeds.clear();
    cfg.peers = peers
        .iter()
        .map(|(p, _)| format!("127.0.0.1:{p}"))
        .collect();
    cfg.relay_peers = peers
        .iter()
        .map(|(_, r)| format!("127.0.0.1:{r}"))
        .collect();
    cfg.save(&path).unwrap();
    cfg
}

fn address_of(dir: &Path) -> String {
    let out = node(&["address"], dir);
    assert!(out.status.success());
    text(&out.stdout).trim().to_string()
}

/// Give a stopped node's wallet the published private-testnet fixture key, so
/// its genesis allocation can pay. Done before the node starts; never while it
/// runs.
fn fund(cfg: &NodeConfig) {
    let profile = cfg.profile().unwrap();
    let mut w = Wallet::open(
        &cfg.wallet_path(),
        profile.address_network,
        profile.chain_id,
    )
    .expect("the node is stopped");
    w.import_private_key(veltris::econ_node::testnet::faucet_secret(), "faucet")
        .unwrap();
    w.save().unwrap();
}

struct Running {
    children: Vec<Child>,
    root: PathBuf,
}
impl Drop for Running {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
        if std::thread::panicking() {
            eprintln!("kept for inspection: {}", self.root.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn start(dir: &Path) -> Child {
    let log = std::fs::File::create(dir.join("node.log")).unwrap();
    Command::new(NODE)
        .args(["start", "--dir"])
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .expect("start")
}

fn mempool_txs(observe: u16) -> Option<u64> {
    let mut s = TcpStream::connect(("127.0.0.1", observe)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.write_all(b"GET /status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut body = String::new();
    s.read_to_string(&mut body).ok()?;
    let at = body.find("\"mempool_txs\":")? + "\"mempool_txs\":".len();
    body[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

#[test]
fn send_to_a_stopped_node_is_refused_and_queues_nothing() {
    let root = scratch("stopped");
    let a = root.join("a");
    let other = root.join("other");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    init(&a, 0, 0, 0, &[]);
    init(&other, 0, 0, 0, &[]);
    let to = address_of(&other);

    let out = node(&["send", "--to", &to, "--amount", "1"], &a);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("not running"),
        "{}",
        text(&out.stderr)
    );
    assert!(!send::send_dir(&a).exists(), "nothing was queued");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_input_is_refused_before_anything_is_queued() {
    let root = scratch("invalid");
    let a = root.join("a");
    let other = root.join("other");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    init(&a, 0, 0, 0, &[]);
    init(&other, 0, 0, 0, &[]);
    let to = address_of(&other);
    let cases: [(&[&str], &str); 6] = [
        (
            &["send", "--to", "tvltr1nope", "--amount", "1"],
            "invalid-address",
        ),
        (&["send", "--to", &to, "--amount", "0"], "invalid-amount"),
        (
            &["send", "--to", &to, "--amount", "0.000000001"],
            "invalid-amount",
        ),
        (
            &["send", "--to", &to, "--amount", "1", "--fee", "2"],
            "fee-too-high",
        ),
        (&["send", "--amount", "1"], "--to"),
        (&["send", "--to", &to], "--amount"),
    ];
    for (args, expect) in cases {
        let out = node(args, &a);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            text(&out.stderr).contains(expect),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
    assert!(!send::send_dir(&a).exists(), "nothing was queued");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_running_node_answers_send_with_the_right_exit_codes_and_relays_it() {
    let root = scratch("live");
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let p = free_ports(6);
    // A dials B; nobody dials A.
    init(&b, p[0], p[1], p[2], &[]);
    let cfg_a = init(&a, p[3], p[4], p[5], &[(p[0], p[1])]);
    fund(&cfg_a);
    let to = address_of(&b);
    let mut running = Running {
        children: Vec::new(),
        root: root.clone(),
    };
    running.children.push(start(&b));
    running.children.push(start(&a));

    // Until A has heard from B it refuses, with the reason, and exits 1.
    let deadline = Instant::now() + Duration::from_secs(60);
    let sent = loop {
        let out = node(
            &["send", "--to", &to, "--amount", "2.5", "--wait", "20"],
            &a,
        );
        if out.status.code() == Some(0) {
            break out;
        }
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(
            err.contains("not-synchronized") || err.contains("not running"),
            "only readiness may refuse this: {err}"
        );
        assert!(Instant::now() < deadline, "A never became ready: {err}");
        std::thread::sleep(Duration::from_millis(500));
    };
    let stdout = text(&sent.stdout);
    assert!(stdout.contains("sent      2.5 VLTR"), "{stdout}");
    assert!(stdout.contains("txid"), "{stdout}");

    // Out through the connection A opened, into B's mempool.
    let deadline = Instant::now() + Duration::from_secs(60);
    while mempool_txs(p[2]).unwrap_or(0) < 1 {
        assert!(Instant::now() < deadline, "B never received the payment");
        std::thread::sleep(Duration::from_millis(250));
    }

    // A refusal is exit 1 with its class.
    let out = node(
        &["send", "--to", &to, "--amount", "1000000", "--wait", "20"],
        &a,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("insufficient-funds"),
        "{}",
        text(&out.stderr)
    );

    // Not waiting is not failing: exit 2, the id, and the answer arrives later.
    let out = node(&["send", "--to", &to, "--amount", "1", "--wait", "0"], &a);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let queued = text(&out.stdout);
    let id = queued
        .split_whitespace()
        .find(|w| send::is_request_id(w))
        .expect("the request id is printed")
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(30);
    // `read_result` reports FOUR outcomes, not two (cycle 16, the correction
    // `query::QueryReply` received in cycle 14). `NotYet` is the old `None` and
    // is the only one worth polling through. `Unusable` and `Unresolved` were
    // previously indistinguishable from silence -- or, worse, from an answer --
    // and in this test exactly one request is outstanding, so either of them is
    // a defect rather than something to wait out. They fail here instead.
    let result = loop {
        match send::read_result(&a, &id) {
            send::SendReply::Answer(r) => break *r,
            send::SendReply::NotYet => {}
            other => panic!("the answer to {id} was neither pending nor usable: {other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "the queued request was never answered"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(result.status, send::SendStatus::Submitted, "{result:?}");
}
