//! The published seed-list format, followed exactly, against real processes
//! (Phase 127 M4 preparation, G5).
//!
//! **LOOPBACK MECHANISM EVIDENCE ONLY.** Every node here is on this machine. The
//! test shows that a node configured the way `Static-Bootstrap-Policy.md` §1.2
//! says — a bare IPv4 seed, default ports — both synchronizes blocks and relays
//! transactions, and that the one form that looks almost the same does not. It
//! shows nothing about separate machines, networks, operators, or the internet,
//! and its reports say so.
//!
//! A bare entry means "this node's own default ports" (28444 blocks, 28445
//! relay), so every node here runs the defaults, each on its own loopback
//! address — 127.0.0.2 the seed, 127.0.0.3 and .4 the joiners — which keeps them
//! off any node already bound to 127.0.0.1.
//!
//! **The default ports are the point, so they are required.** Moving the
//! block and relay listeners to spare ports would stop testing what a bare seed
//! entry means. The test therefore needs 28444 and 28445 free on 127.0.0.2–.4:
//! a node on this machine bound to `127.0.0.1` is fine, but one bound to
//! `0.0.0.0` (or anything else already holding those ports on those addresses)
//! makes it **fail** — a node cannot bind, or a joiner never reaches its seed.
//! That is an environment failure to fix before rerunning; it is never a skip
//! and never a pass. Only the operator surfaces and the faucet use spare ports.
//!
//! * **Positive** — `seeds = ["127.0.0.2"]`: the joiner starts at genesis,
//!   reaches the seed's height and tip over the block transport, and serves a
//!   transaction the seed's faucet created, pulled over the relay transport.
//! * **Negative** — `seeds = ["127.0.0.2:28444"]`, a pinned block port with no
//!   `relay_peers`: `veltris-node check` warns, the joiner still synchronizes
//!   blocks, and `tx-relay` **fails** because it never learns the transaction.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::NodeConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_ops::{Deadlines, Fleet, Host, Inventory, Outcome, Role, Scenario};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const FAUCET: &str = env!("CARGO_BIN_EXE_veltris-faucet");
const SEED_IP: &str = "127.0.0.2";

/// Ports nothing is using: all bound at once so no two are the same, then freed.
fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a spare port"))
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

/// A node directory on `ip`, default block and relay ports, its operator
/// surface on a spare port, and exactly the given seeds.
fn init(dir: &Path, ip: &str, seeds: &[&str], observe: u16) {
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
    cfg.seeds = seeds.iter().map(|s| s.to_string()).collect();
    cfg.peers = Vec::new();
    cfg.relay_peers = Vec::new();
    cfg.save(&path).unwrap();
}

/// `veltris-node check`'s whole answer for a directory.
fn check(dir: &Path) -> (bool, String) {
    let out = Command::new(NODE)
        .args(["check", "--dir"])
        .arg(dir)
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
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

fn host(name: &str, role: Role, ip: &str, observe: u16, faucet: Option<u16>) -> Host {
    Host {
        name: name.into(),
        role,
        observe: format!("http://127.0.0.1:{observe}"),
        p2p: Some(format!("{ip}:28444")),
        relay: Some(format!("{ip}:28445")),
        dir: None,
        control: None,
        local_commands: None,
        faucet: faucet.map(|p| format!("http://127.0.0.1:{p}")),
    }
}

fn inventory(hosts: Vec<Host>) -> Inventory {
    Inventory {
        network: veltris::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 2,
            converge_secs: 60,
            restart_secs: 30,
            progress_secs: 5,
            control_secs: 10,
            relay_secs: 45,
            join_secs: 60,
        },
        hosts,
        join: None,
    }
}

/// The node's own statement of where it started, from its log.
fn start_line(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("process.log"))
        .unwrap_or_default()
        .lines()
        .find(|l| l.contains("chain     height "))
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// Wait until `joiner` reports the seed's height and tip at the same moment.
fn wait_synced(seed: &Host, joiner: &Host) -> (u64, String) {
    let began = Instant::now();
    loop {
        let r = Fleet::attach(inventory(vec![seed.clone(), joiner.clone()])).probe_all();
        if r.iter().all(|x| x.usable())
            && r[0].height.unwrap_or(0) >= 1
            && r[0].height == r[1].height
            && r[0].tip == r[1].tip
        {
            return (r[1].height.unwrap(), r[1].tip.clone().unwrap());
        }
        assert!(
            began.elapsed() < Duration::from_secs(120),
            "{} never reached the seed: {r:?}",
            joiner.name
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[test]
fn the_published_format_gives_blocks_and_relay_and_a_pinned_port_gives_blocks_only() {
    let root = std::env::temp_dir().join(format!("veltris-mh-seedformat-{}", std::process::id()));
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

    // The spare ports: seed operator surface, faucet, and the two joiners'
    // operator surfaces. Block and relay stay on the defaults (see above).
    let p = free_ports(4);
    let (s_obs, f_port, j_obs, p_obs) = (p[0], p[1], p[2], p[3]);

    // The seed: a faucet, which is a node, with a few blocks of its own chain.
    let sdir = root.join("seed");
    init(&sdir, SEED_IP, &["127.0.0.3"], s_obs);
    let built = Command::new(NODE)
        .args(["start", "--mine", "--blocks", "3", "--dir"])
        .arg(&sdir)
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
        .arg(&sdir)
        .output()
        .unwrap();
    assert!(out.status.success());
    let ft = sdir.join("faucet.toml");
    let text = std::fs::read_to_string(&ft)
        .unwrap()
        .replace("port = 28450", &format!("port = {f_port}"))
        .replace("per_ip_cooldown_secs = 3600", "per_ip_cooldown_secs = 0");
    std::fs::write(&ft, text).unwrap();
    std::fs::write(
        sdir.join("faucet.key"),
        hex::encode(veltris::econ_node::testnet::faucet_secret()),
    )
    .unwrap();
    cleanup.children.push(spawn(FAUCET, &["serve"], &sdir));
    let seed = host("seed", Role::Faucet, SEED_IP, s_obs, Some(f_port));

    // ---- positive: exactly the published form ------------------------------
    let jdir = root.join("joiner-bare");
    init(&jdir, "127.0.0.3", &[SEED_IP], j_obs);
    let (ok, said) = check(&jdir);
    assert!(ok, "the published form must be valid: {said}");
    assert!(
        !said.contains("not for transaction relay"),
        "the published form must reach relay: {said}"
    );
    cleanup.children.push(spawn(NODE, &["start"], &jdir));
    let joiner = host("joiner-bare", Role::Follower, "127.0.0.3", j_obs, None);

    let (h, tip) = wait_synced(&seed, &joiner);
    let start = start_line(&jdir);
    assert!(start.starts_with("chain     height 0 tip "), "{start}");
    println!("positive: block sync from genesis to height {h} tip {tip} ({start})");

    let run = Fleet::attach(inventory(vec![seed.clone(), joiner.clone()]))
        .run(&[Scenario::TxRelay], "seed-format-bare.toml");
    print!("{}", run.to_text());
    let rec = &run.scenarios[0];
    assert_eq!(
        rec.outcome,
        Outcome::Pass,
        "{} {:?}",
        rec.detail,
        rec.errors
    );
    assert!(run.all_loopback);
    assert!(run.to_text().contains("nothing here crossed a network"));

    // ---- negative: a pinned block port and no relay_peers --------------------
    let pdir = root.join("joiner-pinned");
    let pinned = format!("{SEED_IP}:28444");
    init(&pdir, "127.0.0.4", &[pinned.as_str()], p_obs);
    let (ok, said) = check(&pdir);
    assert!(ok, "a pinned port is valid configuration: {said}");
    assert!(
        said.contains("dialled for blocks but not for transaction relay"),
        "the node must warn about it: {said}"
    );
    cleanup.children.push(spawn(NODE, &["start"], &pdir));
    let blocks_only = host("joiner-pinned", Role::Follower, "127.0.0.4", p_obs, None);

    // It synchronizes blocks...
    let (h, _) = wait_synced(&seed, &blocks_only);
    println!("negative: block sync still reaches height {h}");
    // ...and never learns a transaction, which tx-relay must say.
    let run = Fleet::attach(inventory(vec![seed, blocks_only]))
        .run(&[Scenario::TxRelay], "seed-format-pinned.toml");
    print!("{}", run.to_text());
    let rec = &run.scenarios[0];
    assert_eq!(
        rec.outcome,
        Outcome::Fail,
        "a blocks-only configuration must not pass tx-relay: {}",
        rec.detail
    );
    let ev = rec.relay.as_ref().expect("relay evidence");
    assert!(
        ev.origin_held_after_secs.is_some(),
        "the seed held the transaction"
    );
    assert_eq!(ev.receivers[0].host, "joiner-pinned");
    assert!(!ev.receivers[0].observed);
    assert_eq!(ev.receivers[0].last_answer, "not-found");
    assert!(run.all_loopback);
}
