//! A node with no outbound peers still judges what is pushed to it (P2P-1/P2P-2
//! run-loop regression).
//!
//! Clients push transactions and blocks to a node's listeners (Phase 127 C-1a),
//! and the node judges them in its run loop — pushed blocks in `sync_once`,
//! pushed transactions in `relay_once`. The loop used to skip both when the
//! node had no peers of its own, so a receiver nobody told to dial out (a first
//! seed, a hub) took every push into its inbox and never admitted any of it.
//!
//! B here is a real `veltris-node start` process with no peers and no seeds.
//! A, in this process, dials B and pushes a transaction and then a block; the
//! test never drives B, it only reads B's `/status`. C, a real process with B as
//! its peer, shows the configured-peer path still works. Loopback and spare
//! ports only.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::config::HardeningSettings;
use veltris::econ_node::{Node, NodeConfig, testnet};
use veltris::econ_wallet::SpendRequest;

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vltr_peerless_{}_{}",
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

/// Initialize `dir` with the binary, then set loopback ports, peers, no mining.
fn init(dir: &Path, p2p: u16, relay: u16, observe: u16, peers: Vec<String>) -> NodeConfig {
    std::fs::create_dir_all(dir).unwrap();
    let out = Command::new(NODE)
        .args([
            "init",
            "--network",
            "veltris-private-testnet-1",
            "--wallet-encryption",
            "none",
            "--dir",
        ])
        .arg(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = NodeConfig::path_in(dir);
    let mut cfg = NodeConfig::load(&path).unwrap();
    cfg.services.p2p_port = p2p;
    cfg.services.relay_port = relay;
    cfg.services.relay_enabled = true;
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.services.observe_enabled = observe != 0;
    cfg.services.observe_port = observe;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.seeds.clear();
    cfg.peers = peers;
    cfg.relay_peers.clear();
    cfg.save(&path).unwrap();
    cfg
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
        .unwrap()
}

struct Cleanup {
    children: Vec<Child>,
    root: PathBuf,
}
impl Drop for Cleanup {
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

/// One numeric field of a node's `/status`.
fn status(observe: u16, field: &str) -> Option<u64> {
    let mut s = TcpStream::connect(("127.0.0.1", observe)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.write_all(b"GET /status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut body = String::new();
    s.read_to_string(&mut body).ok()?;
    let key = format!("\"{field}\":");
    let at = body.find(&key)? + key.len();
    body[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

fn wait_for(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// CPU time a process has used, in clock ticks (Linux).
#[cfg(target_os = "linux")]
fn cpu_ticks(pid: u32) -> u64 {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    // Fields after the parenthesised name; utime and stime are 14 and 15.
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
}

#[test]
fn a_peerless_node_admits_pushed_transactions_and_blocks_in_its_own_run_loop() {
    let root = scratch();
    let p = free_ports(5);
    let (b_dir, a_dir, c_dir) = (root.join("b"), root.join("a"), root.join("c"));
    let (b_p2p, b_relay, b_observe, c_observe) = (p[0], p[1], p[2], p[3]);
    init(&b_dir, b_p2p, b_relay, b_observe, Vec::new());
    let b_address = {
        let out = Command::new(NODE)
            .args(["address", "--dir"])
            .arg(&b_dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let mut cleanup = Cleanup {
        children: vec![start(&b_dir)],
        root: root.clone(),
    };
    wait_for("B to answer", 30, || status(b_observe, "height").is_some());
    assert_eq!(
        status(b_observe, "peers_configured"),
        Some(0),
        "B dials nobody"
    );

    // A: in this process, dialling only B, funded by the published fixture key.
    let a_cfg = init(&a_dir, 0, 0, 0, vec![format!("127.0.0.1:{b_p2p}")]);
    let mut a_cfg = a_cfg;
    a_cfg.relay_peers = vec![format!("127.0.0.1:{b_relay}")];
    let mut a = Node::open(a_cfg).unwrap();
    a.start().unwrap();
    a.wallet_mut()
        .import_private_key(testnet::faucet_secret(), "faucet")
        .unwrap();
    {
        let chain = a.chain().clone();
        let guard = chain.lock().unwrap();
        a.wallet_mut().sync_from_chain_state(&guard);
    }
    let to = veltris::econ_address::Address::decode_for(&b_address, a.wallet().network()).unwrap();
    let (_, tx) = a
        .wallet()
        .create_transaction(&SpendRequest::pay(&to, 3 * veltris::STARDUST_PER_VLTR))
        .unwrap();
    {
        let mempool = a.mempool().clone();
        let mut guard = mempool.lock().unwrap();
        a.wallet_mut().submit(&mut guard, &tx).unwrap();
    }

    // P2P-1: A pushes; B's own loop admits.
    a.relay_once().unwrap();
    wait_for("B to admit the pushed transaction", 30, || {
        status(b_observe, "mempool_txs") == Some(1)
    });

    // P2P-2: A mines it into a block and pushes that; B's own loop adopts it.
    let mined = a
        .mine_block(testnet::GENESIS_TIMESTAMP + 600)
        .unwrap()
        .expect("the testnet target is reachable");
    assert!(
        mined
            .body
            .transactions
            .iter()
            .any(|t| t.txid() == tx.txid())
    );
    a.sync_once().unwrap();
    wait_for("B to adopt the pushed block", 30, || {
        status(b_observe, "height") == Some(1)
    });
    wait_for("B's mempool to clear", 30, || {
        status(b_observe, "mempool_txs") == Some(0)
    });
    assert_eq!(a.p2p_inbound_accepted(), Some(0), "B never dialled A");
    assert_eq!(status(b_observe, "peers_configured"), Some(0));

    // The configured-peer path is unchanged: C, a real process, pulls from B.
    init(
        &c_dir,
        p[4],
        0,
        c_observe,
        vec![format!("127.0.0.1:{b_p2p}")],
    );
    cleanup.children.push(start(&c_dir));
    wait_for("C to sync from B", 60, || {
        status(c_observe, "height") == Some(1)
    });

    // Idle and peerless: not a busy loop.
    #[cfg(target_os = "linux")]
    {
        let pid = cleanup.children[0].id();
        let before = cpu_ticks(pid);
        std::thread::sleep(Duration::from_secs(3));
        let used = cpu_ticks(pid) - before;
        assert!(used < 100, "B used {used} ticks of CPU in 3s while idle");
    }

    // Clean shutdown, and nothing in the log blames the absence of peers.
    #[cfg(unix)]
    {
        let b = &mut cleanup.children[0];
        let pid = b.id().to_string();
        assert!(
            Command::new("kill")
                .args(["-INT", &pid])
                .status()
                .unwrap()
                .success()
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        let exit = loop {
            if let Some(s) = b.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < deadline, "B did not stop");
            std::thread::sleep(Duration::from_millis(100));
        };
        assert!(exit.success(), "{exit:?}");
        let log = std::fs::read_to_string(b_dir.join("node.log")).unwrap();
        assert!(log.contains("stopped cleanly"), "{log}");
        assert!(!log.contains("synchronization is failing"), "{log}");
        assert!(!log.contains("error"), "{log}");
        assert!(log.lines().count() < 60, "{log}");
    }

    a.shutdown().unwrap();
}
