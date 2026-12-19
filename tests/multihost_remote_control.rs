//! `veltris-ops multihost` stopping and starting real nodes through the remote
//! control path — the path an SSH + systemd host takes — rather than as child
//! processes of the harness (M4 preparation, G1).
//!
//! Two real `veltris-node` processes on this machine: a miner, and a follower
//! the harness may only reach through stop and start commands. The commands are
//! two small scripts that start the node detached and stop it with SIGINT,
//! which is what `systemctl start` and `systemctl stop` do to the unit. The
//! harness never holds either node as a child, so nothing here can pass by the
//! old local path.

// Unix only: the control commands are POSIX `sh` scripts that model systemd
// (a detached start, a SIGINT stop, `pkill` cleanup). Windows has no SIGINT for
// another process and no `sh`, so the scenario cannot be expressed there.
#![cfg(unix)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use veltris::econ_node::NodeConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_ops::{
    ControlCommands, Deadlines, Fleet, Host, Inventory, Outcome, Role, Scenario,
};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

/// Ports nothing is using: all bound at once so no two are the same, then freed.
fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").expect("a spare port"))
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

struct TestNode {
    name: &'static str,
    dir: PathBuf,
    observe: u16,
    p2p: u16,
    control: ControlCommands,
}

impl TestNode {
    fn new(
        root: &Path,
        name: &'static str,
        ports: &[u16],
        peer: Option<u16>,
        mine: bool,
    ) -> TestNode {
        let dir = root.join(name);
        let out = Command::new(NODE)
            .args(["init", "--wallet-encryption", "none", "--dir"])
            .arg(&dir)
            .output()
            .expect("run veltris-node init");
        assert!(
            out.status.success(),
            "init: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let path = NodeConfig::path_in(&dir);
        let mut cfg = NodeConfig::load(&path).expect("load node.toml");
        cfg.services.p2p_port = ports[0];
        cfg.services.relay_port = ports[1];
        cfg.services.observe_port = ports[2];
        cfg.services.observe_enabled = true;
        cfg.services.observe_bind = "127.0.0.1".to_string();
        cfg.services.bind_address = "127.0.0.1".to_string();
        cfg.hardening = HardeningSettings::testing();
        cfg.peers = peer
            .map(|p| vec![format!("127.0.0.1:{p}")])
            .unwrap_or_default();
        // Slow the miner right down. At testnet difficulty it finds a block every
        // second or two, and a debug-build follower syncs more slowly than that:
        // in runs that went long the miner reached 124–288 while the follower,
        // restarted twice, stalled far behind and never matched the tip at the
        // same instant. A few blocks are enough to make the catch-up real, and
        // the scenario says in a warning whether it was a catch-up or a rejoin.
        cfg.mining.max_hashes_per_round = 2_000;
        cfg.save(&path).expect("save node.toml");

        let d = dir.display().to_string();
        let mine = if mine { " --mine" } else { "" };
        // What systemd does to a unit, as two scripts: start it detached with
        // its output in a file, and stop it with SIGINT and wait until it is gone.
        // Idempotent, as `systemctl start` is: starting a node that is already
        // running does nothing, rather than a second process failing on the lock
        // and overwriting the pid of the one that is actually running.
        let start = format!(
            "if [ -f '{d}/pid' ] && kill -0 \"$(cat '{d}/pid')\" 2>/dev/null; then exit 0; fi; \
             {NODE} start --dir '{d}'{mine} >> '{d}/node.log' 2>&1 < /dev/null & echo $! > '{d}/pid'"
        );
        let stop = format!(
            "pid=$(cat '{d}/pid') || exit 1; kill -INT \"$pid\" 2>/dev/null; \
             while kill -0 \"$pid\" 2>/dev/null; do sleep 0.1; done"
        );
        TestNode {
            name,
            dir,
            observe: ports[2],
            p2p: ports[0],
            control: ControlCommands {
                stop: vec!["sh".into(), "-c".into(), stop],
                start: vec!["sh".into(), "-c".into(), start],
            },
        }
    }

    fn run(&self, argv: &[String]) {
        let st = Command::new(&argv[0])
            .args(&argv[1..])
            .status()
            .expect("control script");
        assert!(st.success(), "{} control script failed", self.name);
    }

    fn host(&self, role: Role, commanded: bool) -> Host {
        Host {
            name: self.name.to_string(),
            role,
            observe: format!("http://127.0.0.1:{}", self.observe),
            p2p: Some(format!("127.0.0.1:{}", self.p2p)),
            relay: None,
            dir: None,
            control: None,
            local_commands: commanded.then(|| self.control.clone()),
            faucet: None,
        }
    }
}

/// Stops both nodes however the test ends — pass or panic — and only then
/// removes their directories: the stop script reads each node's pid from its
/// directory, so deleting first would leave the nodes running. Anything still
/// running on one of those directories afterwards is killed outright, and on a
/// failure the directories are kept, with the node logs, as evidence.
struct Cleanup<'a> {
    nodes: &'a [&'a TestNode],
    root: &'a Path,
}
impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        for n in self.nodes {
            let _ = Command::new(&n.control.stop[0])
                .args(&n.control.stop[1..])
                .status();
            let _ = Command::new("pkill")
                .args([
                    "-KILL",
                    "-f",
                    &format!("^{NODE} start --dir {}( |$)", n.dir.display()),
                ])
                .status();
        }
        if std::thread::panicking() {
            eprintln!("kept for inspection: {}", self.root.display());
        } else {
            let _ = std::fs::remove_dir_all(self.root);
        }
    }
}

#[test]
fn real_nodes_are_restarted_and_taken_away_through_remote_control_only() {
    let root = std::env::temp_dir().join(format!("veltris-mh-remote-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    let ports = free_ports(6);
    let miner = TestNode::new(&root, "miner-1", &ports[0..3], None, true);
    let follower = TestNode::new(&root, "follower-1", &ports[3..6], Some(miner.p2p), false);
    let _cleanup = Cleanup {
        nodes: &[&miner, &follower],
        root: &root,
    };
    miner.run(&miner.control.start);
    follower.run(&follower.control.start);

    let inventory = Inventory {
        network: veltris::econ_node::testnet::NETWORK_ID.to_string(),
        // A debug build stops slowly while it is catching up — up to 15 s was
        // measured, against under 1 s for a release build — so the stop budget
        // is systemd's own for the unit, TimeoutStopSec=90.
        deadlines: Deadlines {
            probe_secs: 2,
            converge_secs: 120,
            restart_secs: 90,
            progress_secs: 20,
            control_secs: 90,
            relay_secs: 5,
            join_secs: 5,
        },
        hosts: vec![
            // The miner is watched only. The follower is controlled only through
            // its commands: the harness holds no child process for either.
            miner.host(Role::Miner, false),
            follower.host(Role::Follower, true),
        ],
        join: None,
    };
    inventory.validate().expect("valid inventory");

    let mut fleet = Fleet::attach(inventory);
    // Both readable before anything is measured. Not "at height 1 or more":
    // how soon the miner finds a block is luck, and neither scenario needs it —
    // peer loss says in a warning whether the survivors got ahead.
    let began = Instant::now();
    loop {
        let r = fleet.probe_all();
        if r.iter().all(|x| x.usable()) {
            break;
        }
        assert!(
            began.elapsed() < Duration::from_secs(90),
            "fleet never came up: {r:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }

    // Without --allow-control: skipped, and nothing touched.
    let run = fleet.run(&[Scenario::RestartRecovery], "remote.toml");
    assert_eq!(
        run.scenarios[0].outcome,
        Outcome::Skipped,
        "{}",
        run.scenarios[0].detail
    );
    assert!(run.scenarios[0].actions.is_empty());

    fleet.allow_control(true);
    fleet
        .set_targets(&["follower-1".to_string()])
        .expect("a controllable target");
    let run = fleet.run(
        &[Scenario::RestartRecovery, Scenario::PeerLossAndCatchUp],
        "remote.toml",
    );
    print!("{}", run.to_text());
    assert!(run.control_allowed);

    for s in &run.scenarios {
        assert_eq!(
            s.outcome,
            Outcome::Pass,
            "{}: {} {:?}",
            s.scenario,
            s.detail,
            s.errors
        );
        assert!(
            s.actions
                .iter()
                .any(|a| a.starts_with("stop follower-1:") && a.contains("exit 0")),
            "{}: {:?}",
            s.scenario,
            s.actions
        );
        assert!(
            s.actions
                .iter()
                .any(|a| a.starts_with("start follower-1:") && a.contains("exit 0")),
            "{}: {:?}",
            s.scenario,
            s.actions
        );
        assert!(
            !s.actions.iter().any(|a| a.contains("miner-1")),
            "the miner was never a target: {:?}",
            s.actions
        );
        // Resources stay unmeasured for a host this harness did not start.
        assert!(s.readings.iter().all(|r| r.rss_bytes.is_none()));
    }
    let restart = &run.scenarios[0];
    assert!(
        restart.detail.contains("follower-1 answered again"),
        "{}",
        restart.detail
    );
    // The rejoin is proved by the node that left, not by the one that stayed:
    // the scenario's closing readings must have follower-1 readable and agreeing.
    let loss = &run.scenarios[1];
    let back = loss
        .readings
        .iter()
        .find(|r| r.host == "follower-1")
        .expect("a reading");
    assert!(
        back.usable(),
        "peer-loss passed without follower-1 readable: {back:?}"
    );
    assert_eq!(back.height, loss.agreed_height, "{back:?}");

    // Nothing is left stopped, and the follower is serving again.
    assert!(fleet.restore_stopped().is_empty());
    let after = fleet.probe_all();
    assert!(after.iter().all(|r| r.usable()), "{after:?}");
    drop(fleet);
}
