//! `clean-join --seed-list`: a clean node given only the published seed list,
//! against real processes (Phase 127 M4 preparation, G6).
//!
//! **LOOPBACK MECHANISM EVIDENCE ONLY.** Every node here is on this machine. The
//! test shows that the harness configures its clean node with a published list
//! exactly as `Static-Bootstrap-Policy.md` P-2 says, that the node itself judges
//! that configuration, and that the join passes only when blocks **and**
//! transaction relay both come through the list. It shows nothing about separate
//! machines, networks, operators, or the internet, and its reports say so.
//!
//! A bare entry means "this node's own default ports" (28444 blocks, 28445
//! relay), so the seeds and the clean node all run the defaults, each on its own
//! loopback address — 127.0.0.6 to .8 the seeds, .9 the clean node — which keeps
//! them off any node on 127.0.0.1 and off the seed-format test's addresses.
//! **Those ports are required**, for the reason `multihost_seed_format.rs` gives:
//! anything already holding them on these addresses makes this test fail, never
//! skip and never pass.
//!
//! * **(a) bare list** — `seeds = [".6", ".7", ".8"]`: `check` reports 3 for
//!   blocks and 3 for relay, the clean node says the same when it starts,
//!   reaches the seeds' chain from genesis, and serves the faucet's transaction.
//! * **(b) pinned list** — the same seeds with `:28444`: the node's own
//!   pinned-port warning fails the join before it starts; no payout is asked.
//! * **(c) relay through the list, dead** — `seeds` pinned, `relay_peers` naming
//!   ports nothing listens on: `check` is clean and blocks synchronize, but the
//!   clean node never pulls the transaction, and the join fails on relay.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::NodeConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_ops::multihost::{AddrClass, Fleet, JoinSpec, PeerCounts};
use veltris::econ_ops::{Deadlines, Host, Inventory, Outcome, Role, Scenario};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const FAUCET: &str = env!("CARGO_BIN_EXE_veltris-faucet");
const SEEDS: [&str; 3] = ["127.0.0.6", "127.0.0.7", "127.0.0.8"];
const JOIN_BIND: &str = "127.0.0.9";

/// Ports nothing is using: all bound at once so no two are the same, then freed.
fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a spare port"))
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

/// A seed on `ip` at the default ports, every other seed as a bare peer, and its
/// operator surface on a spare port.
fn init(dir: &Path, ip: &str, observe: u16) {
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
        "init: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let path = NodeConfig::path_in(dir);
    let mut cfg = NodeConfig::load(&path).unwrap();
    cfg.services.bind_address = ip.to_string();
    cfg.services.p2p_port = 28444;
    cfg.services.relay_port = 28445;
    cfg.services.relay_enabled = true;
    cfg.services.observe_enabled = true;
    cfg.services.observe_bind = "127.0.0.1".into();
    cfg.services.observe_port = observe;
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.peers = SEEDS
        .iter()
        .filter(|s| **s != ip)
        .map(|s| s.to_string())
        .collect();
    cfg.seeds = Vec::new();
    cfg.relay_peers = Vec::new();
    cfg.save(&path).unwrap();
}

fn spawn(program: &str, args: &[&str], dir: &Path) -> Child {
    let log = std::fs::File::create(dir.join("process.log")).unwrap();
    Command::new(program)
        .args(args)
        .arg("--dir")
        .arg(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone().unwrap()))
        .stderr(Stdio::from(log))
        .spawn()
        .unwrap()
}

/// Kills everything the test started; removes its directory unless it failed.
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

fn host(i: usize, observe: u16, faucet: Option<u16>) -> Host {
    Host {
        name: format!("seed-{}", 6 + i),
        role: if faucet.is_some() {
            Role::Faucet
        } else {
            Role::Seed
        },
        observe: format!("http://127.0.0.1:{observe}"),
        p2p: Some(format!("{}:28444", SEEDS[i])),
        relay: Some(format!("{}:28445", SEEDS[i])),
        dir: None,
        control: None,
        local_commands: None,
        faucet: faucet.map(|p| format!("http://127.0.0.1:{p}")),
    }
}

fn inventory(hosts: Vec<Host>, joins: &Path) -> Inventory {
    Inventory {
        network: veltris::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 2,
            converge_secs: 60,
            restart_secs: 30,
            progress_secs: 5,
            control_secs: 10,
            relay_secs: 45,
            join_secs: 90,
        },
        hosts,
        join: Some(JoinSpec {
            peer: "seed-6".into(),
            min_height: 1,
            root: Some(joins.to_path_buf()),
        }),
    }
}

/// Write `body` as a published list, give it to a fleet, and run clean-join.
fn join_with(
    inv: &Inventory,
    root: &Path,
    name: &str,
    body: &str,
) -> (veltris::econ_ops::multihost::Run, String) {
    let path = root.join(name);
    std::fs::write(&path, body).unwrap();
    let mut fleet = Fleet::attach(inv.clone());
    fleet.set_seed_list(&path, JOIN_BIND).expect("a valid list");
    let run = fleet.run(&[Scenario::CleanJoin], name);
    let text = run.to_text();
    print!("{text}");
    (run, text)
}

#[test]
fn a_clean_node_joins_from_the_published_list_and_only_when_blocks_and_relay_both_arrive() {
    let root = std::env::temp_dir().join(format!("veltris-mh-seedlist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mut cleanup = Cleanup {
        children: Vec::new(),
        root: root.clone(),
    };
    println!(
        "LOOPBACK MECHANISM EVIDENCE ONLY: every node is on this machine; nothing here shows \
         separate machines, a network, operators, or the internet."
    );

    // The seeds: seed-6 is a faucet, which is a node, with a few blocks of its
    // own chain; seed-7 and seed-8 are ordinary nodes. A full mesh, bare.
    let p = free_ports(4);
    let (obs, f_port) = ([p[0], p[1], p[2]], p[3]);
    let dirs: Vec<PathBuf> = (0..3)
        .map(|i| root.join(format!("seed-{}", 6 + i)))
        .collect();
    for i in 0..3 {
        init(&dirs[i], SEEDS[i], obs[i]);
    }
    let built = Command::new(NODE)
        .args(["start", "--mine", "--blocks", "3", "--dir"])
        .arg(&dirs[0])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let out = Command::new(FAUCET)
        .args(["init", "--dir"])
        .arg(&dirs[0])
        .output()
        .unwrap();
    assert!(out.status.success());
    let ft = dirs[0].join("faucet.toml");
    let text = std::fs::read_to_string(&ft)
        .unwrap()
        .replace("port = 28450", &format!("port = {f_port}"))
        .replace("per_ip_cooldown_secs = 3600", "per_ip_cooldown_secs = 0");
    std::fs::write(&ft, text).unwrap();
    std::fs::write(
        dirs[0].join("faucet.key"),
        hex::encode(veltris::econ_node::testnet::faucet_secret()),
    )
    .unwrap();
    cleanup.children.push(spawn(FAUCET, &["serve"], &dirs[0]));
    for dir in &dirs[1..] {
        cleanup.children.push(spawn(NODE, &["start"], dir));
    }
    let hosts = vec![
        host(0, obs[0], Some(f_port)),
        host(1, obs[1], None),
        host(2, obs[2], None),
    ];
    let joins = root.join("joins");
    let inv = inventory(hosts, &joins);

    // Every seed on one chain past genesis before anything is measured.
    let began = Instant::now();
    loop {
        let r = Fleet::attach(inv.clone()).probe_all();
        if r.iter().all(|x| x.usable())
            && r[0].height.unwrap_or(0) >= 1
            && r.iter()
                .all(|x| x.height == r[0].height && x.tip == r[0].tip)
        {
            break;
        }
        assert!(
            began.elapsed() < Duration::from_secs(120),
            "the seeds never agreed: {r:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    // ---- (a) the published form: bare addresses ------------------------------
    let bare = format!(
        "network = \"{}\"\nlast_verified = \"2026-09-27\"\nseeds = [\"{}\", \"{}\", \"{}\"]\n",
        veltris::econ_node::testnet::NETWORK_ID,
        SEEDS[0],
        SEEDS[1],
        SEEDS[2]
    );
    let (run, text) = join_with(&inv, &root, "bare.toml", &bare);
    let rec = &run.scenarios[0];
    assert_eq!(
        rec.outcome,
        Outcome::Pass,
        "{} {:?}",
        rec.detail,
        rec.errors
    );
    let ev = rec.join.as_ref().expect("join evidence");
    let sl = ev.seed_list.as_ref().expect("seed-list evidence");
    assert_eq!(sl.seeds, SEEDS);
    assert!(sl.relay_peers.is_empty());
    assert_eq!(sl.sha256.len(), 64);
    let cfg = ev.config_readback.as_ref().unwrap();
    assert!(cfg.peers.is_empty(), "no single-peer shortcut");
    assert_eq!(cfg.seeds, SEEDS);
    assert_eq!((cfg.p2p_port, cfg.relay_port), (Some(28444), Some(28445)));
    let three = Some(PeerCounts {
        blocks: 3,
        relay: 3,
    });
    assert_eq!(sl.check_peers, three, "{:?}", sl.check);
    assert_eq!(sl.start_peers, three);
    assert!(
        !sl.check
            .iter()
            .any(|l| l.contains("not for transaction relay"))
    );
    assert_eq!(ev.peers_configured, Some(3));
    let start = ev.start_line.as_deref().expect("the node's own start line");
    assert!(start.starts_with("chain     height 0 tip "), "{start}");
    assert!(ev.agreed_height.unwrap_or(0) >= 1);
    assert!(sl.entries.iter().all(|e| e.class == AddrClass::Loopback));
    assert!(
        ev.scope_statement.contains("mechanics only"),
        "{}",
        ev.scope_statement
    );
    let relay = rec.relay.as_ref().expect("relay evidence");
    let joined = relay
        .receivers
        .iter()
        .find(|r| r.host == "clean-joiner")
        .expect("the clean node was a receiver");
    assert!(
        joined.observed && joined.last_answer == "found",
        "{joined:?}"
    );
    assert!(
        PathBuf::from(ev.directory.as_deref().unwrap())
            .join("node.toml")
            .is_file(),
        "the join directory is kept as evidence"
    );
    assert!(run.all_loopback);
    assert!(text.contains("nothing here crossed a network"));

    // ---- (b) a pinned list: blocks only, refused by the node's own warning ---
    let pinned = format!(
        "network = \"{}\"\nseeds = [\"{}:28444\", \"{}:28444\", \"{}:28444\"]\n",
        veltris::econ_node::testnet::NETWORK_ID,
        SEEDS[0],
        SEEDS[1],
        SEEDS[2]
    );
    let (run, _) = join_with(&inv, &root, "pinned.toml", &pinned);
    let rec = &run.scenarios[0];
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(rec.detail.contains("pins a block port"), "{}", rec.detail);
    assert!(
        rec.relay.is_none(),
        "no payout for a join that never started"
    );
    let sl = rec.join.as_ref().unwrap().seed_list.as_ref().unwrap();
    assert!(
        sl.check
            .iter()
            .any(|l| l.contains("not for transaction relay"))
    );

    // ---- (c) relay named through the list, and dead --------------------------
    let dead: Vec<String> = SEEDS
        .iter()
        .map(|ip| {
            let l = TcpListener::bind((*ip, 0)).unwrap();
            l.local_addr().unwrap().to_string()
        })
        .collect();
    let explicit = format!(
        "{pinned}relay_peers = [\"{}\", \"{}\", \"{}\"]\n",
        dead[0], dead[1], dead[2]
    );
    let (run, _) = join_with(&inv, &root, "dead-relay.toml", &explicit);
    let rec = &run.scenarios[0];
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(
        rec.detail.contains("transaction relay did not"),
        "{}",
        rec.detail
    );
    let ev = rec.join.as_ref().unwrap();
    assert!(ev.agreed_height.is_some(), "blocks came through the list");
    let sl = ev.seed_list.as_ref().unwrap();
    assert_eq!(sl.relay_peers, dead);
    assert_eq!(sl.check_peers, three, "{:?}", sl.check);
    let relay = rec.relay.as_ref().expect("relay evidence");
    let joined = relay
        .receivers
        .iter()
        .find(|r| r.host == "clean-joiner")
        .unwrap();
    assert!(!joined.observed);
    assert_eq!(joined.last_answer, "not-found");
}
