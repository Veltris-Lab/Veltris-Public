//! Phase 122 operational validation, at the sizes and across the process
//! boundaries a unit test cannot reach.
//!
//! Two things live here rather than in `src/econ_ops/tests.rs`:
//!
//! - the **3- and 5-node** topologies, which are slow enough that keeping them
//!   out of the fast unit battery is worth the split;
//! - the **real multi-process** fleet, which needs `CARGO_BIN_EXE_veltris-ops`
//!   — an integration test can name the binary, a unit test cannot.
//!
//! The process tests are the ones that make "the node died" mean an actual
//! `TerminateProcess`, rather than a model of one.

use std::path::Path;
use std::time::Duration;

use veltris::econ_ops::{FleetOptions, FleetTopology, ProcessCluster, checks};

/// Blocks a mining child produces before going quiet. A fleet that is still
/// mining has no settled tip to agree on, so every convergence check here waits
/// on a *bounded* target.
const MINED: u64 = 3;

/// Debug-profile VeltrisHash is slow on purpose (it is memory-hard, and this is
/// an unoptimized build), so these deadlines are generous. They bound a hang,
/// they are not a performance expectation.
const PATIENCE: Duration = Duration::from_secs(300);

/// How long a child gets to notice the stop file and shut down. A mining round
/// is not interruptible part-way, so a worker can legitimately take one round to
/// answer.
const STOP_PATIENCE: Duration = Duration::from_secs(180);

const OPS: &str = env!("CARGO_BIN_EXE_veltris-ops");

fn root(tag: &str) -> std::path::PathBuf {
    veltris::econ_ops::unique_root(tag)
}

// ============================== in-process topologies ==============================

/// The standard pass at the topologies the phase names. Two nodes are covered
/// by the unit battery; three and five are covered here.
fn topology(n: usize) {
    let result = checks::validate_cluster(n, Some(root(&format!("topology{n}"))))
        .expect("the validation pass runs");
    for check in &result.checks {
        assert!(check.passed, "{n} nodes — {}: {}", check.name, check.detail);
    }
    assert!(result.passed(), "{}", result.to_text());
    assert_eq!(result.nodes, n);
    assert_eq!(result.metrics.verification_failures, 0);
}

#[test]
fn three_nodes_pass_the_standard_validation() {
    topology(3);
}

#[test]
fn five_nodes_pass_the_standard_validation() {
    topology(5);
}

// ============================== real processes ==============================

/// Three independent `veltris-ops node` processes start, bind, report, and stop
/// cleanly. **No mining**, so this belongs in the routine battery.
///
/// Mining a Veltris block in an unoptimized build costs seconds of one core, and
/// `cargo test` runs suites in parallel — a mining fleet in the battery competes
/// with every other test for the CPU it needs, which is how this suite first
/// managed to mine one block in five minutes. The tests that mine are therefore
/// `#[ignore]`d and run explicitly, exactly as `frozen_net_multiprocess` does.
#[test]
fn a_process_fleet_starts_reports_and_stops_cleanly() {
    let root = root("procfleet");
    let mut options = FleetOptions::new(3, 0, 600);
    options.mining_nodes = 0;
    let mut fleet =
        ProcessCluster::launch(Path::new(OPS), &root, &options).expect("three processes start");

    // Every child is a real process with a real pid, and they are all distinct.
    let mut pids: Vec<u32> = fleet.nodes.iter().filter_map(|n| n.pid()).collect();
    assert_eq!(pids.len(), 3, "every child reported a pid");
    pids.sort_unstable();
    pids.dedup();
    assert_eq!(pids.len(), 3, "three distinct processes");

    // Each child reports through its own status file, without the parent ever
    // opening the data directory it holds locked.
    assert!(
        fleet.wait_converged(PATIENCE),
        "the fleet never reported a common tip"
    );
    for i in 0..3 {
        let s = fleet.status(i).expect("a child reports");
        assert_eq!(
            s.tip,
            veltris::econ_node::testnet::GENESIS_HASH_HEX,
            "node{i} is on this network's genesis"
        );
        assert_eq!(s.mined, 0, "nobody was told to mine");
        // A mesh — the default since Phase 123, and the shape that found F-1.
        assert_eq!(s.peers, 2, "node{i} is wired to both of the others");
        assert!(fleet.nodes[i].dir.join("ops.log").is_file(), "node{i} logs");
    }

    let codes = fleet
        .stop_all(STOP_PATIENCE)
        .expect("every worker stops when asked");
    assert_eq!(codes, vec![Some(0), Some(0), Some(0)], "clean exits");

    // A clean stop means the directories reopen, which is the real proof that
    // shutdown released and persisted what it was supposed to.
    for i in 0..3 {
        let node = veltris::econ_node::Node::open_dir(&fleet.nodes[i].dir)
            .expect("the directory reopens after a clean stop");
        node.shutdown().expect("clean shutdown");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The same fleet, mining: node 0 produces a bounded number of blocks and goes
/// quiet, and the followers must reach its tip over real sockets.
///
/// Parameterized by topology because that is the Phase-123 question. A **mesh**
/// is the shape where every node synchronizes from every other at the same
/// moment — the shape that used to make each node hold the chain lock the others
/// needed, so that three meshed children managed two loop iterations in four
/// hundred seconds and never converged. Both shapes must now converge.
///
/// `#[ignore]`d for CPU cost — run them explicitly.
fn a_mining_fleet_converges(tag: &str, n: usize, topology: FleetTopology) {
    let root = root(tag);
    let options = FleetOptions {
        topology,
        ..FleetOptions::new(n, MINED, 900)
    };
    let mut fleet =
        ProcessCluster::launch(Path::new(OPS), &root, &options).expect("the processes start");

    assert!(
        fleet.wait_height(MINED, PATIENCE),
        "the fleet never reached height {MINED}: {:?}",
        (0..n).map(|i| fleet.status(i)).collect::<Vec<_>>()
    );
    assert!(
        fleet.wait_converged(PATIENCE),
        "the {topology:?} fleet never agreed on a tip: {:?}",
        (0..n).map(|i| fleet.status(i)).collect::<Vec<_>>()
    );

    let first = fleet.status(0).expect("node 0 reports");
    assert_eq!(first.mined, MINED, "the miner stopped at its bound");
    for i in 1..n {
        let s = fleet.status(i).expect("a follower reports");
        assert_eq!(s.tip, first.tip, "node{i} agrees on the tip");
        assert_eq!(s.mined, 0, "only node 0 was told to mine");
    }

    let codes = fleet
        .stop_all(STOP_PATIENCE)
        .expect("every worker stops when asked");
    assert!(
        codes.iter().all(|c| *c == Some(0)),
        "clean exits: {codes:?}"
    );

    for i in 0..n {
        let node = veltris::econ_node::Node::open_dir(&fleet.nodes[i].dir).expect("reopen");
        assert!(
            node.status().expect("status").height >= MINED,
            "node{i} kept its chain"
        );
        node.shutdown().expect("clean shutdown");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
#[ignore = "mines real blocks in an unoptimized build; run explicitly"]
fn a_mining_process_fleet_converges_on_one_tip() {
    a_mining_fleet_converges("procstar", 3, FleetTopology::Star);
}

#[test]
#[ignore = "mines real blocks in an unoptimized build; run explicitly"]
fn a_three_node_mesh_converges_without_starvation() {
    a_mining_fleet_converges("procmesh3", 3, FleetTopology::Mesh);
}

#[test]
#[ignore = "mines real blocks in an unoptimized build; run explicitly"]
fn a_five_node_mesh_converges_without_starvation() {
    a_mining_fleet_converges("procmesh5", 5, FleetTopology::Mesh);
}

/// Kill a worker outright — no stop file, no shutdown, no chance to write
/// anything — and require the directory to come back.
///
/// This is the one scenario the in-process fault injector genuinely cannot run:
/// there, "unexpected termination" is a node dropped without `shutdown`, which
/// is the same *consequence* but not the same *event*. Here the operating
/// system removes the process mid-flight.
#[test]
#[ignore = "mines real blocks in an unoptimized build; run explicitly"]
fn killing_a_worker_loses_nothing_that_was_durable() {
    let root = root("prockill");
    let mut fleet =
        ProcessCluster::launch(Path::new(OPS), &root, &FleetOptions::new(2, MINED, 900))
            .expect("two worker processes start");

    assert!(
        fleet.wait_height(MINED, PATIENCE),
        "the fleet never got going"
    );
    let before = fleet.status(0).expect("node 0 reports");

    // Kill it. No warning, no stop file, no clean shutdown.
    fleet.kill(0).expect("the process is killed");
    assert!(!fleet.nodes[0].is_running(), "it is gone");

    // The survivor keeps going against a peer that no longer answers.
    let survivor = fleet.status(1).expect("node 1 reports");
    assert!(survivor.height > 0, "the survivor has a chain");

    // The killed node comes back on the same directory and the same ports.
    // It comes back as a follower: mining again would move the target it is
    // supposed to catch up to.
    fleet
        .restart(0, false, 0, 900, Duration::from_secs(120))
        .expect("it restarts");
    assert!(
        fleet.wait_height(before.height, PATIENCE),
        "the restarted node did not get back to height {}",
        before.height
    );
    assert!(
        fleet.wait_converged(PATIENCE),
        "the fleet did not reconverge after the kill"
    );

    let codes = fleet
        .stop_all(STOP_PATIENCE)
        .expect("both workers stop when asked");
    assert!(
        codes.iter().all(|c| *c == Some(0)),
        "clean exits after a kill and a restart: {codes:?}"
    );

    // And the once-killed directory is fully consistent: a complete replay from
    // genesis, not just a plausible-looking tip.
    let node = veltris::econ_node::Node::open_dir(&fleet.nodes[0].dir).expect("reopen");
    node.chain()
        .lock()
        .expect("the chain lock")
        .verify_replay()
        .expect("the killed node's chain replays from genesis");
    node.shutdown().expect("clean shutdown");
    let _ = std::fs::remove_dir_all(&root);
}

/// The binary answers `--help` and refuses nonsense, so a broken command line is
/// a message rather than a hang.
#[test]
fn the_ops_binary_has_a_usable_command_line() {
    let help = std::process::Command::new(OPS)
        .arg("--help")
        .output()
        .expect("the binary runs");
    assert!(help.status.success());
    let text = String::from_utf8_lossy(&help.stdout);
    for verb in ["cluster", "soak", "bench", "faults", "metrics", "node"] {
        assert!(
            text.contains(verb),
            "`{verb}` is not documented in the usage"
        );
    }

    let bad = std::process::Command::new(OPS)
        .arg("wat")
        .output()
        .expect("the binary runs");
    assert!(!bad.status.success(), "an unknown command must fail");
    assert!(String::from_utf8_lossy(&bad.stderr).contains("unknown command"));

    // `metrics` says whether it can measure anything, and never claims it can
    // when it cannot.
    let metrics = std::process::Command::new(OPS)
        .arg("metrics")
        .output()
        .expect("the binary runs");
    assert!(metrics.status.success());
    let text = String::from_utf8_lossy(&metrics.stdout);
    assert!(text.contains("supported"));
    assert!(text.contains("source"));
    if text.contains("supported  no") {
        assert!(text.contains("n/a"), "an unmeasurable value must print n/a");
    }
}
