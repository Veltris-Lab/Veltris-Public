//! `veltris-ops multihost --scenario tx-relay` against real processes (M4
//! preparation, G3).
//!
//! A real faucet (`veltris-faucet serve`, a full node with the published
//! private-testnet fixture key, so its genesis allocation can pay) and real
//! `veltris-node` followers. One follower pulls transactions from the faucet's
//! relay listener; another has no relay path to anyone. The harness asks the
//! faucet for one payout and then asks each follower, through the relay
//! protocol, whether it holds that transaction.
//!
//! Nothing mines: a block carrying the transaction would take it out of the
//! mempools before the followers were asked, and block propagation is not what
//! is being measured.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::NodeConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_ops::{AddrClass, Deadlines, Fleet, Host, Inventory, Outcome, Role, Scenario};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const FAUCET: &str = env!("CARGO_BIN_EXE_veltris-faucet");

fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a spare port"))
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

/// Ports for one node: p2p, relay, observe.
struct Ports {
    p2p: u16,
    relay: u16,
    observe: u16,
}

fn init(dir: &Path, ports: &Ports, peers: Vec<String>, relay_peers: Vec<String>) {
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
        .expect("init");
    assert!(
        out.status.success(),
        "init: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = NodeConfig::path_in(dir);
    let mut cfg = NodeConfig::load(&path).expect("load node.toml");
    cfg.services.p2p_port = ports.p2p;
    cfg.services.relay_port = ports.relay;
    cfg.services.relay_enabled = true;
    cfg.services.observe_port = ports.observe;
    cfg.services.observe_enabled = true;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.peers = peers;
    cfg.relay_peers = relay_peers;
    cfg.save(&path).expect("save node.toml");
}

/// Every process this test started is killed however the test ends; the
/// directory is kept, with the logs, when it fails.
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

fn spawn(program: &str, args: &[&str], dir: &Path, log: &str) -> Child {
    let out = std::fs::File::create(dir.join(log)).unwrap();
    let err = out.try_clone().unwrap();
    Command::new(program)
        .args(args)
        .arg("--dir")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn")
}

fn host(name: &str, role: Role, p: &Ports, faucet: Option<u16>) -> Host {
    Host {
        name: name.to_string(),
        role,
        observe: format!("http://127.0.0.1:{}", p.observe),
        p2p: Some(format!("127.0.0.1:{}", p.p2p)),
        relay: Some(format!("127.0.0.1:{}", p.relay)),
        dir: None,
        control: None,
        local_commands: None,
        faucet: faucet.map(|f| format!("http://127.0.0.1:{f}")),
    }
}

fn inventory(hosts: Vec<Host>) -> Inventory {
    Inventory {
        network: veltris::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 2,
            converge_secs: 30,
            restart_secs: 30,
            progress_secs: 5,
            control_secs: 10,
            relay_secs: 60,
            join_secs: 5,
        },
        hosts,
        join: None,
    }
}

#[test]
fn a_real_transaction_is_seen_only_where_relay_actually_carried_it() {
    let root = std::env::temp_dir().join(format!("veltris-mh-txrelay-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut cleanup = Cleanup {
        children: Vec::new(),
        root: root.clone(),
    };

    let p = free_ports(10);
    let (fp, rp, cp) = (
        Ports {
            p2p: p[0],
            relay: p[1],
            observe: p[2],
        },
        Ports {
            p2p: p[3],
            relay: p[4],
            observe: p[5],
        },
        Ports {
            p2p: p[6],
            relay: p[7],
            observe: p[8],
        },
    );
    let faucet_port = p[9];
    let dead = format!("127.0.0.1:{}", free_ports(1)[0]);

    // The faucet: a node, then its faucet config, the fixture key, and relaxed
    // limits so the test's two requests from 127.0.0.1 are both paid.
    let fdir = root.join("faucet-1");
    init(&fdir, &fp, vec![format!("127.0.0.1:{}", rp.p2p)], vec![]);
    let out = Command::new(FAUCET)
        .args(["init", "--dir"])
        .arg(&fdir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "faucet init: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ftoml = fdir.join("faucet.toml");
    let text = std::fs::read_to_string(&ftoml)
        .unwrap()
        .replace("port = 28450", &format!("port = {faucet_port}"))
        .replace("per_ip_cooldown_secs = 3600", "per_ip_cooldown_secs = 0");
    std::fs::write(&ftoml, text).unwrap();
    std::fs::write(
        fdir.join("faucet.key"),
        hex::encode(veltris::econ_node::testnet::faucet_secret()),
    )
    .unwrap();

    // A follower that pulls transactions from the faucet's relay listener, and
    // one with no relay path to anyone.
    let rdir = root.join("relayed");
    init(
        &rdir,
        &rp,
        vec![format!("127.0.0.1:{}", fp.p2p)],
        vec![format!("127.0.0.1:{}", fp.relay)],
    );
    let cdir = root.join("cut-off");
    init(&cdir, &cp, vec![dead.clone()], vec![dead]);

    cleanup
        .children
        .push(spawn(FAUCET, &["serve"], &fdir, "faucet.log"));
    cleanup
        .children
        .push(spawn(NODE, &["start"], &rdir, "node.log"));
    cleanup
        .children
        .push(spawn(NODE, &["start"], &cdir, "node.log"));

    let faucet_host = host("faucet-1", Role::Faucet, &fp, Some(faucet_port));
    let relayed = host("relayed", Role::Follower, &rp, None);
    let cut_off = host("cut-off", Role::Follower, &cp, None);

    // Everything readable, the faucet willing to pay, AND the relay path
    // actually established, before measuring.
    //
    // WHY THE RELAY PATH IS PART OF READINESS. Without it this test was a coin
    // flip, and run 51988259720 is what losing looks like: the faucet granted in
    // 0.0s, the origin held the transaction, both nodes agreed on the tip, the
    // `relayed` node's own relay listener answered all 120 polls -- and it
    // answered `not-found` every time, for the full 60s window, with nothing
    // anywhere saying why.
    //
    // The mechanism. The nodes are spawned together, and `relayed`'s loop calls
    // `relay_once` every 500 ms from the moment it starts, so its first dial to
    // the faucet's relay listener can arrive before that listener is bound. A
    // refused connect is `Ok((0, true, None))` in `relay_with_peer`, which is a
    // FAILED session, and `PeerSchedule::record` then sets
    // `until[peer] = now + PEER_COOLDOWN`. PEER_COOLDOWN is 60 seconds (H-5).
    // `relay_secs` here is also 60 seconds. So one lost startup race silences
    // the only relay path for exactly as long as the harness spends measuring
    // it, and `relay_transactions_targets` skips a cooling peer with a bare
    // `continue` -- no dial, no error, `relay_once` returns `Ok(0)`, and the
    // node's loop discards even that with `unwrap_or(0)`.
    //
    // The fix is not a longer deadline. `relay_secs` and PEER_COOLDOWN both stay
    // where they are; what changes is that the window no longer starts against a
    // peer that has never once been talked to. `relay_sessions_completed` is the
    // node's own count of sessions that finished -- connect, inventory, and every
    // round-trip -- and it was already in `/status`. Same shape as S-38, where
    // `connections` was the wrong signal and the node's own `synchronized` was
    // the right one, already present and unread.
    //
    // `cut-off` is deliberately excluded: its only relay peer is a dead port, so
    // it can never complete a session, and requiring one would hang forever.
    let fleet = Fleet::attach(inventory(vec![
        faucet_host.clone(),
        relayed.clone(),
        cut_off.clone(),
    ]));
    let began = Instant::now();
    loop {
        let readings = fleet.probe_all();
        let up = readings.iter().all(|r| r.usable());
        let linked = readings
            .iter()
            .find(|r| r.host == "relayed")
            .and_then(|r| r.relay_sessions)
            .unwrap_or(0)
            >= 1;
        let paying = std::net::TcpStream::connect(("127.0.0.1", faucet_port))
            .ok()
            .and_then(|mut s| {
                use std::io::{Read, Write};
                s.set_read_timeout(Some(Duration::from_secs(2))).ok();
                write!(
                    s,
                    "GET /status HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n"
                )
                .ok()?;
                let mut b = String::new();
                s.read_to_string(&mut b).ok()?;
                Some(b.contains("\"paying\":true"))
            })
            .unwrap_or(false);
        if up && paying && linked {
            break;
        }
        // 180s, not 120s: a lost startup race costs a 60s cooldown before the
        // first session can succeed, and that is the state this gate exists to
        // wait out rather than measure through. It bounds SETUP. No measurement
        // deadline, threshold or assertion below is touched.
        assert!(
            began.elapsed() < Duration::from_secs(180),
            "the fleet never became ready (up {up}, paying {paying}, relay session completed \
             {linked}); a `relayed` that is up and never completes a relay session is the \
             failure this gate is for, not a slow start"
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    // 1. The follower with a relay path: PASS, from its own mempool.
    let mut fleet = Fleet::attach(inventory(vec![faucet_host.clone(), relayed.clone()]));
    let run = fleet.run(&[Scenario::TxRelay], "tx-relay-linked.toml");
    print!("{}", run.to_text());
    let rec = &run.scenarios[0];
    assert_eq!(
        rec.outcome,
        Outcome::Pass,
        "{} {:?}",
        rec.detail,
        rec.errors
    );
    let ev = rec.relay.as_ref().expect("evidence");
    assert_eq!(ev.faucet_status, "granted");
    assert_eq!(ev.txid.len(), 64);
    assert!(ev.origin_held_after_secs.is_some());
    assert_eq!(ev.receivers.len(), 1);
    assert!(ev.receivers[0].observed && ev.receivers[0].last_answer == "found");
    // Honest scope: this all ran on loopback, and the report says so.
    assert!(run.all_loopback);
    assert!(run.to_text().contains("nothing here crossed a network"));
    assert_eq!(ev.receivers[0].class, Some(AddrClass::Loopback));
    assert!(
        rec.detail.contains("0 of them on a non-loopback"),
        "{}",
        rec.detail
    );
    let first_txid = ev.txid.clone();

    // 2. Add the follower with no relay path. The origin holds the new
    // transaction, the linked follower serves it, and the cut-off one never can:
    // the scenario FAILS, and names it.
    let mut fleet = Fleet::attach(inventory(vec![faucet_host, relayed, cut_off]));
    let run = fleet.run(&[Scenario::TxRelay], "tx-relay-cut.toml");
    print!("{}", run.to_text());
    let rec = &run.scenarios[0];
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    let ev = rec.relay.as_ref().expect("evidence");
    assert_ne!(ev.txid, first_txid, "a second, distinct transaction");
    assert!(ev.origin_held_after_secs.is_some(), "the origin held it");
    let linked = ev.receivers.iter().find(|r| r.host == "relayed").unwrap();
    let alone = ev.receivers.iter().find(|r| r.host == "cut-off").unwrap();
    assert!(linked.observed, "{linked:?}");
    assert!(!alone.observed);
    assert_eq!(alone.last_answer, "not-found");
    assert!(
        rec.errors
            .iter()
            .any(|e| e.starts_with("cut-off never served it")),
        "{:?}",
        rec.errors
    );
}
