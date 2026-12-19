//! `veltris-ops multihost --scenario clean-join` against real processes (M4
//! preparation, G4).
//!
//! An established `veltris-node` builds a fixed chain to height 5 and then runs
//! without mining, so the target cannot move. The harness starts a clean node
//! in a new directory, allowed exactly one peer, and watches it catch up — or,
//! with a dead peer, not catch up. A second established node still at genesis
//! checks that agreeing with a network that has nothing is never a pass.
//!
//! Everything here is on loopback, and the report says what that means: clean
//! synchronization mechanics, not synchronization across a network.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use veltris::econ_node::NodeConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_ops::{Deadlines, Fleet, Host, Inventory, JoinSpec, Outcome, Role, Scenario};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a spare port"))
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

/// An established node: its directory, and its p2p and observe ports.
struct Established {
    dir: PathBuf,
    p2p: u16,
    observe: u16,
}

impl Established {
    fn new(root: &Path, name: &str) -> Established {
        let dir = root.join(name);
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
            .unwrap();
        assert!(
            out.status.success(),
            "init: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let p = free_ports(3);
        let path = NodeConfig::path_in(&dir);
        let mut cfg = NodeConfig::load(&path).unwrap();
        cfg.services.p2p_port = p[0];
        cfg.services.relay_port = p[1];
        cfg.services.observe_port = p[2];
        cfg.services.observe_enabled = true;
        cfg.services.observe_bind = "127.0.0.1".into();
        cfg.services.bind_address = "127.0.0.1".into();
        cfg.hardening = HardeningSettings::testing();
        cfg.mining.enabled = false;
        cfg.save(&path).unwrap();
        Established {
            dir,
            p2p: p[0],
            observe: p[2],
        }
    }

    fn start(&self) -> Child {
        let log = std::fs::File::create(self.dir.join("node.log")).unwrap();
        Command::new(NODE)
            .args(["start", "--dir"])
            .arg(&self.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .unwrap()
    }

    fn host(&self, name: &str, p2p: u16) -> Host {
        Host {
            name: name.into(),
            role: Role::Seed,
            observe: format!("http://127.0.0.1:{}", self.observe),
            p2p: Some(format!("127.0.0.1:{p2p}")),
            relay: None,
            dir: None,
            control: None,
            local_commands: None,
            faucet: None,
        }
    }
}

/// Set by the main test's `Cleanup` once it has killed what it started and
/// dealt with its directory, whether that test passed or panicked.
/// `nothing_is_left_behind` waits for it rather than for the directory, which
/// does not exist yet when the main test has not started.
static FINISHED: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// Kills what the test started and removes its directory, including the
/// joiners' kept directories, however the test ends; kept on failure.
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
        let (done, signal) = &FINISHED;
        *done.lock().unwrap_or_else(PoisonError::into_inner) = true;
        signal.notify_all();
    }
}

fn inventory(host: Host, root: &Path, join_secs: u64) -> Inventory {
    Inventory {
        network: veltris::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 2,
            converge_secs: 30,
            restart_secs: 30,
            progress_secs: 5,
            control_secs: 10,
            relay_secs: 10,
            join_secs,
        },
        join: Some(JoinSpec {
            peer: host.name.clone(),
            min_height: 1,
            root: Some(root.to_path_buf()),
        }),
        hosts: vec![host],
    }
}

/// Processes whose command line mentions `needle`.
fn processes_mentioning(needle: &str) -> Vec<String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(cmd) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let cmd = String::from_utf8_lossy(&cmd).replace('\0', " ");
        if cmd.contains(needle) && cmd.contains("veltris-node") {
            out.push(cmd);
        }
    }
    out
}

#[test]
fn a_clean_node_joins_only_through_its_one_peer_and_only_past_genesis() {
    let root = std::env::temp_dir().join(format!("veltris-mh-cleanjoin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut cleanup = Cleanup {
        children: Vec::new(),
        root: root.clone(),
    };
    let joins = root.join("joins");

    // A fixed chain: mine exactly five blocks, then run without mining.
    let seed = Established::new(&root, "seed-1");
    let built = Command::new(NODE)
        .args(["start", "--mine", "--blocks", "5", "--dir"])
        .arg(&seed.dir)
        .stdin(Stdio::null())
        .output()
        .expect("mine five blocks");
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    cleanup.children.push(seed.start());
    // And a second established node that never leaves genesis.
    let fresh = Established::new(&root, "fresh-1");
    cleanup.children.push(fresh.start());

    let began = Instant::now();
    let seed_tip = loop {
        let r = Fleet::attach(inventory(seed.host("seed-1", seed.p2p), &joins, 60)).probe_all();
        let f = Fleet::attach(inventory(fresh.host("fresh-1", fresh.p2p), &joins, 60)).probe_all();
        if r[0].usable() && r[0].height == Some(5) && f[0].usable() {
            break r[0].tip.clone().unwrap();
        }
        assert!(
            began.elapsed() < Duration::from_secs(90),
            "established nodes never ready: {r:?}"
        );
        std::thread::sleep(Duration::from_millis(300));
    };

    // 1. Positive: a clean node, one peer, catches up 0 -> 5 on the same tip.
    let run = Fleet::attach(inventory(seed.host("seed-1", seed.p2p), &joins, 120))
        .run(&[Scenario::CleanJoin], "clean-join.toml");
    print!("{}", run.to_text());
    let rec = &run.scenarios[0];
    assert_eq!(
        rec.outcome,
        Outcome::Pass,
        "{} {:?}",
        rec.detail,
        rec.errors
    );
    let ev = rec.join.as_ref().expect("evidence");
    assert_eq!(ev.mode, "harness-started (authoritative)");
    let start = ev.start_line.as_deref().expect("the node's own start line");
    assert!(start.starts_with("chain     height 0 tip "), "{start}");
    assert!(start.ends_with(ev.genesis.as_deref().unwrap()), "{start}");
    let cfg = ev.config_readback.as_ref().expect("config read back");
    assert!(cfg.seeds.is_empty());
    assert_eq!(cfg.peers, [format!("127.0.0.1:{}", seed.p2p)]);
    assert_eq!(ev.peers_configured, Some(1));
    assert_eq!(ev.baseline_height, Some(5));
    assert_eq!(ev.agreed_height, Some(5));
    assert_eq!(ev.agreed_tip.as_deref(), Some(seed_tip.as_str()));
    assert!(
        ev.established.iter().all(|e| e.verdict == "unchanged"),
        "{:?}",
        ev.established
    );
    assert!(
        rec.detail
            .contains("does not prove synchronization across a network"),
        "{}",
        rec.detail
    );
    assert!(run.to_text().contains("nothing here crossed a network"));
    let kept = PathBuf::from(ev.directory.as_deref().unwrap());
    assert!(
        kept.join("node.toml").is_file(),
        "the join directory is kept as evidence"
    );
    assert!(kept.join("harness.log").is_file());

    // 2. Negative: the one peer is a dead port. The clean node stays at genesis.
    let dead = free_ports(1)[0];
    let run = Fleet::attach(inventory(seed.host("seed-1", dead), &joins, 10))
        .run(&[Scenario::CleanJoin], "clean-join-dead.toml");
    print!("{}", run.to_text());
    let rec = &run.scenarios[0];
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(rec.detail.contains("never left genesis"), "{}", rec.detail);
    let ev = rec.join.as_ref().unwrap();
    assert!(ev.agreed_height.is_none());
    assert!(
        ev.timeline.iter().all(|t| t.height == Some(0)),
        "{:?}",
        ev.timeline
    );

    // 3. The genesis trap: a network at height 0 is skipped, never passed, and
    // nothing is created for it.
    let before: Vec<_> = std::fs::read_dir(&joins).unwrap().flatten().collect();
    let run = Fleet::attach(inventory(fresh.host("fresh-1", fresh.p2p), &joins, 10))
        .run(&[Scenario::CleanJoin], "clean-join-genesis.toml");
    let rec = &run.scenarios[0];
    assert_eq!(rec.outcome, Outcome::Skipped, "{}", rec.detail);
    assert!(
        rec.detail.contains("below join.min_height"),
        "{}",
        rec.detail
    );
    let after: Vec<_> = std::fs::read_dir(&joins).unwrap().flatten().collect();
    assert_eq!(
        before.len(),
        after.len(),
        "no join directory for a network at genesis"
    );

    // No clean node outlived its scenario.
    let left = processes_mentioning(&joins.display().to_string());
    assert!(left.is_empty(), "clean nodes still running: {left:?}");
}

#[test]
fn nothing_is_left_behind() {
    // Runs after (or alongside) the test above; its own check is that no
    // process from any clean-join root in this test binary's temp area remains
    // once that test has finished. Kept separate so a failure above does not
    // hide a leak.
    //
    // It waits for that test's `Cleanup` to signal, not for the root to go
    // away: started first, it once saw no root yet, scanned at once, and caught
    // the other test's own `veltris-node init`. Past the deadline (or run on its
    // own) it scans anyway, as before.
    let pid_root = format!("veltris-mh-cleanjoin-{}", std::process::id());
    let (done, signal) = &FINISHED;
    let finished = signal
        .wait_timeout_while(
            done.lock().unwrap_or_else(PoisonError::into_inner),
            Duration::from_secs(300),
            |finished| !*finished,
        )
        .unwrap_or_else(PoisonError::into_inner);
    drop(finished);
    assert!(processes_mentioning(&pid_root).is_empty());
}
