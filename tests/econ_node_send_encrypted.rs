//! `veltris-node send` from an **encrypted** wallet (M-13 §19, "`send` after
//! unlock"), against real processes. In its own test binary: the unlock runs a
//! full Argon2 derivation, and cargo runs test binaries one at a time, so it
//! never competes with `econ_node_send`'s timing-bounded tests.
//!
//! Unix only: the encrypted wallet is created and unlocked through
//! `--passphrase-fd`, which Windows does not have yet (OPEN-6).
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::NodeConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_wallet::Wallet;

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

/// THE NETWORK THIS TEST MUST RUN ON, AND WHY IT IS NOT A RELAXATION.
///
/// This test used to call `init` with no `--network`, which takes
/// `default_for_init()` -- the PUBLIC testnet. Two things were wrong with that
/// at once, and the suite failed on the second:
///
///   1. It imports `testnet::faucet_secret()`, which is one of the private
///      testnet's eight genesis-allocated keys (`econ_node::testnet`: "genesis
///      allocation | 8 x 1000 VLTR | a premine -- testnet only"). On the public
///      testnet, whose genesis allocates nothing, that key holds no coins, so
///      there was nothing to send even if signing had been permitted.
///   2. `SigningTrust::default_when_unset` returns `SameAccount` only on the
///      development network and `Disabled` everywhere else, and an explicit
///      `same-account` on a participant network is REFUSED at startup rather
///      than downgraded (`is_development_network`, CYCLE 19 priority 2). So the
///      node correctly refused to sign, and the test read that refusal as a
///      failure.
///
/// Naming the development network here does not weaken anything: it is the one
/// network where this configuration is authorized, and it is the network whose
/// key the test already uses. The participant-network refusal is asserted
/// separately, on BOTH platforms, by
/// `sq805_participant_networks_refuse_to_sign_whatever_the_config_says` in
/// `tests/public_release_cli.rs`, so correcting this fixture cannot quietly
/// remove the boundary: deleting the boundary would fail that test.
const NETWORK: &str = veltris::econ_node::testnet::NETWORK_ID;
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vltr_send_enc_{tag}_{}_{}",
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
    let out = node(
        &["init", "--network", NETWORK, "--wallet-encryption", "none"],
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

/// M-13 §19, "`send` after unlock": node A's wallet is encrypted, unlocked at
/// `start` from the systemd credential (the service path), and `send` — the
/// CLI that only queues a request — is signed by that running node and
/// relayed to B. The passphrase and the key appear in no output or log, and
/// the wallet stays encrypted.
#[test]
fn an_encrypted_wallet_unlocked_at_start_signs_and_relays_a_send() {
    use veltris::econ_wallet_store::Passphrase;
    const PASS: &str = "synthetic-send-passphrase";
    let root = scratch("encrypted");
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir_all(&b).unwrap();
    let p = free_ports(6);
    init(&b, p[0], p[1], p[2], &[]);
    // A: created encrypted, then given the test-network fixture key while
    // stopped, with the same passphrase.
    let created = Command::new(NODE)
        .args([
            "init",
            "--network",
            NETWORK,
            "--wallet-encryption",
            "passphrase",
            "--passphrase-fd",
            "0",
            "--dir",
        ])
        .arg(&a)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().unwrap().write_all(PASS.as_bytes())?;
            c.wait_with_output()
        })
        .unwrap();
    assert!(created.status.success(), "{}", text(&created.stderr));
    let path = NodeConfig::path_in(&a);
    let mut cfg_a = NodeConfig::load(&path).unwrap();
    cfg_a.data_dir = a.clone();
    cfg_a.services.p2p_port = p[3];
    cfg_a.services.relay_port = p[4];
    cfg_a.services.relay_enabled = true;
    cfg_a.services.bind_address = "127.0.0.1".to_string();
    cfg_a.services.observe_enabled = true;
    cfg_a.services.observe_port = p[5];
    cfg_a.services.observe_bind = "127.0.0.1".to_string();
    cfg_a.hardening = HardeningSettings::testing();
    cfg_a.mining.enabled = false;
    cfg_a.seeds.clear();
    cfg_a.peers = vec![format!("127.0.0.1:{}", p[0])];
    cfg_a.relay_peers = vec![format!("127.0.0.1:{}", p[1])];
    cfg_a.save(&path).unwrap();
    {
        let profile = cfg_a.profile().unwrap();
        let mut w = Wallet::open_encrypted(
            &cfg_a.wallet_path(),
            profile.address_network,
            profile.chain_id,
            Passphrase::for_unlock(PASS.as_bytes().to_vec()).unwrap(),
        )
        .expect("the node is stopped; the passphrase opens it");
        w.import_private_key(veltris::econ_node::testnet::faucet_secret(), "faucet")
            .unwrap();
        w.save().unwrap();
    }
    let to = address_of(&b);
    let creds = root.join("creds");
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(creds.join("veltris-wallet-passphrase"), PASS).unwrap();
    let mut running = Running {
        children: Vec::new(),
        root: root.clone(),
    };
    running.children.push(start(&b));
    let log = std::fs::File::create(a.join("node.log")).unwrap();
    running.children.push(
        Command::new(NODE)
            .args(["start", "--dir"])
            .arg(&a)
            .env("CREDENTIALS_DIRECTORY", &creds)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start A"),
    );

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
    let deadline = Instant::now() + Duration::from_secs(60);
    while mempool_txs(p[2]).unwrap_or(0) < 1 {
        assert!(Instant::now() < deadline, "B never received the payment");
        std::thread::sleep(Duration::from_millis(250));
    }
    // Nothing secret in what the operator or the journal sees.
    let key_hex = hex::encode(veltris::econ_node::testnet::faucet_secret());
    let log = std::fs::read_to_string(a.join("node.log")).unwrap();
    for shown in [stdout.as_str(), log.as_str()] {
        assert!(!shown.contains(PASS), "{shown}");
        assert!(!shown.contains(&key_hex), "{shown}");
    }
    let raw = std::fs::read(a.join("wallet.vwlt")).unwrap();
    assert_eq!(raw[9] & 1, 1, "the wallet is still encrypted");
}
