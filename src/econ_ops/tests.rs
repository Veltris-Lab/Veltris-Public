// Tests for the operational validation tooling (Phase 122).
//
// These test the *harness*: that it measures what it says it measures, that it
// refuses to invent numbers it cannot take, and that the scenarios it scripts
// really do put the system through what they claim. The chain behaviour they
// lean on is already tested in `econ_node`, `econ_chain`, and the rest.

use super::*;

use std::time::Duration;

// ============================== resources ==============================

#[test]
fn resource_sampling_is_either_real_or_honestly_absent() {
    let mut meter = ResourceMeter::new();
    let first = meter.sample();
    // Burn a little CPU so the second sample has something to report.
    let mut acc = 0u64;
    for i in 0..2_000_000u64 {
        acc = acc.wrapping_add(i).rotate_left(3);
    }
    assert!(acc != 1); // keep the loop
    std::thread::sleep(Duration::from_millis(30));
    let second = meter.sample();

    if resources::sampling_supported() {
        let rss = second.rss_bytes.expect("memory is measurable here");
        assert!(rss > 0, "a running process occupies memory");
        assert!(
            rss < 64 * 1024 * 1024 * 1024,
            "and not sixty-four gigabytes"
        );
        let a = first.cpu_micros.expect("cpu is measurable here");
        let b = second.cpu_micros.expect("cpu is measurable here");
        assert!(b >= a, "cpu time never goes backwards");
        // The first sample has no interval, the second does.
        assert!(first.cpu_percent.is_none() || second.cpu_percent.is_some());
        assert!(second.cpu_percent.expect("a rate over an interval") >= 0.0);
    } else {
        assert_eq!(second.rss_bytes, None);
        assert_eq!(second.cpu_micros, None);
        assert_eq!(second.cpu_percent, None);
    }
    assert!(!resources::sampling_source().is_empty());
}

// ============================== metrics ==============================

#[test]
fn metrics_count_what_happened_and_never_print_a_zero_they_did_not_measure() {
    let mut m = OpsMetrics::new();
    m.topology(3, 2);
    m.mined(4);
    m.transaction_submitted();
    m.transactions_confirmed(2);
    m.relayed(5);
    m.restarted();
    m.crashed();
    m.disconnected();
    m.reconnected();
    m.synced(Duration::from_millis(10));
    m.synced(Duration::from_millis(30));
    m.verified(true);
    m.verified(false);

    let s = m.snapshot();
    assert_eq!(s.nodes, 3);
    assert_eq!(s.peer_count, 2);
    assert_eq!(s.blocks_mined, 4);
    assert_eq!(s.transactions_submitted, 1);
    assert_eq!(s.transactions_confirmed, 2);
    assert_eq!(s.transactions_relayed, 5);
    assert_eq!(s.restart_count, 1);
    assert_eq!(s.crash_count, 1);
    assert_eq!(s.disconnect_count, 1);
    assert_eq!(s.reconnect_count, 1);
    assert_eq!(s.sync_rounds, 2);
    assert_eq!(s.sync_micros_max, 30_000);
    assert_eq!(s.sync_micros_mean(), 20_000);
    assert_eq!(s.verifications, 2);
    assert_eq!(s.verification_failures, 1);

    // No sample was taken, so every resource field is absent — not zero.
    assert_eq!(s.rss_bytes, None);
    assert_eq!(s.peak_rss_bytes, None);
    assert_eq!(s.cpu_percent, None);
    assert_eq!(s.resource_samples, 0);
    let text = s.to_text();
    assert!(
        text.contains("n/a"),
        "an unmeasured value prints n/a: {text}"
    );

    // The CSV row has exactly as many fields as the header names.
    let header = MetricsSnapshot::csv_header();
    let row = s.to_csv_row();
    assert_eq!(
        header.split(',').count(),
        row.split(',').count(),
        "header {header}\nrow    {row}"
    );
    // And an absent value is an empty field, never a fabricated zero.
    assert!(
        row.ends_with(",,,,"),
        "trailing resource fields empty: {row}"
    );

    // Once a sample is taken the count moves, whatever the platform can read.
    let mut m = m;
    m.sample_resources();
    assert_eq!(m.snapshot().resource_samples, 1);
}

// ============================== logs ==============================

#[test]
fn the_log_is_bounded_and_says_what_it_dropped() {
    let mut log = LogCollector::new(4);
    for i in 0..10 {
        log.info(Some(i), format!("line {i}"));
    }
    assert_eq!(log.len(), 4);
    assert_eq!(log.dropped(), 6);
    let lines = log.lines();
    assert!(lines[0].message.contains('6'), "the oldest kept is line 6");
    assert!(lines[3].message.contains('9'), "the newest is line 9");
    assert!(log.render().contains("6 earlier line(s) dropped"));
}

#[test]
fn a_log_line_can_never_carry_a_path_or_a_credential() {
    let mut log = LogCollector::new(16);
    log.error(None, r"failed at C:\Users\someone\wallet.vwlt");
    log.error(
        None,
        "token=abcd1234 secret='hunter2' at /home/me/.veltris/key",
    );
    for line in log.lines() {
        for c in ['\\', '/', ':', '=', '"', '\''] {
            assert!(
                !line.message.contains(c),
                "`{c}` survived sanitizing: {}",
                line.message
            );
        }
    }
    // Chain data is public and stays readable.
    log.info(None, "tip 00613eb91ddcd943 at height 42");
    let last = log.lines().pop().unwrap();
    assert!(last.message.contains("00613eb91ddcd943"));
    assert!(last.message.contains("42"));
}

#[test]
fn the_level_filter_keeps_the_counts_even_when_it_drops_the_line() {
    let mut log = LogCollector::new(64).with_level(Level::Warn);
    log.info(None, "quiet");
    log.debug(None, "quieter");
    log.warn(None, "loud");
    log.error(None, "louder");
    assert_eq!(log.len(), 2, "info and debug were filtered out");
    assert_eq!(log.errors(), 1);
    assert_eq!(log.warnings(), 1);
    assert_eq!(Level::parse("ERROR"), Level::Error);
    assert_eq!(Level::parse("nonsense"), Level::Info);
}

#[test]
fn a_log_file_mirrors_the_lines() {
    let root = unique_root("logfile");
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("run.log");
    let mut log = LogCollector::new(2).with_file(&path).unwrap();
    for i in 0..5 {
        log.info(None, format!("event {i}"));
    }
    log.flush();
    let text = std::fs::read_to_string(&path).unwrap();
    // The file keeps everything even though memory keeps two.
    for i in 0..5 {
        assert!(text.contains(&format!("event {i}")), "missing event {i}");
    }
    assert_eq!(log.len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}

// ============================== cluster ==============================

#[test]
fn a_cluster_gives_every_node_its_own_directory_and_its_own_ports() {
    let cluster = Cluster::launch(ClusterConfig::new(3)).expect("launch");
    let mut dirs = Vec::new();
    let mut ports = Vec::new();
    for i in 0..cluster.len() {
        let dir = cluster.dir(i).expect("a directory").to_path_buf();
        assert!(dir.join("node.toml").exists(), "node{i} has a config");
        assert!(dir.join("wallet.vwlt").exists(), "node{i} has a wallet");
        dirs.push(dir);
        let st = cluster.status(i).expect("status");
        assert_eq!(st.network, crate::econ_node::testnet::NETWORK_ID);
        assert_eq!(st.height, 0);
        assert!(st.hardened, "listeners are hardened by default");
        ports.push(st.p2p.clone().expect("a bound p2p listener"));
        ports.push(st.relay.clone().expect("a bound relay listener"));
    }
    dirs.sort();
    dirs.dedup();
    assert_eq!(dirs.len(), 3, "no two nodes share a directory");
    ports.sort();
    ports.dedup();
    assert_eq!(ports.len(), 6, "no two listeners share an address");
    cluster.shutdown().expect("clean shutdown");
}

#[test]
fn reserved_ports_are_distinct_because_they_are_held_together() {
    // One node needs two listener ports; a process cluster needs two per node.
    // Reserving them one at a time could repeat a port the kernel had just
    // released, which a node's configuration check refuses.
    let ports = super::cluster::reserve_ports(64).expect("reserve");
    assert_eq!(ports.len(), 64);
    assert!(ports.iter().all(|p| *p != 0));
    let mut distinct = ports.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(distinct.len(), 64, "no port is handed out twice");
}

#[test]
fn a_cluster_mines_synchronizes_verifies_and_stops_cleanly() {
    let mut cluster = Cluster::launch(ClusterConfig::new(2)).expect("launch");
    cluster.mine_on(0, 3).expect("mine");
    assert!(
        cluster.converge(40).expect("converge"),
        "{:?}",
        cluster.heights()
    );
    assert_eq!(cluster.heights(), vec![3, 3]);
    let tips = cluster.tips();
    assert_eq!(tips[0], tips[1]);
    cluster.verify().expect("both nodes are consistent");

    let s = cluster.snapshot();
    assert_eq!(s.blocks_mined, 3);
    assert!(s.sync_rounds > 0);
    assert_eq!(s.verifications, 1);
    assert_eq!(s.verification_failures, 0);
    cluster.shutdown().expect("clean shutdown");
}

#[test]
fn restarting_a_node_keeps_its_address_and_its_chain() {
    let mut cluster = Cluster::launch(ClusterConfig::new(2)).expect("launch");
    cluster.mine_on(0, 2).expect("mine");
    cluster.converge(40).expect("converge");
    let before = cluster.status(0).expect("status");

    cluster.restart(0).expect("restart");
    let after = cluster.status(0).expect("status");
    assert_eq!(after.height, before.height);
    assert_eq!(after.tip, before.tip);
    assert_eq!(after.indexed_height, before.indexed_height);
    // The pinned port is what makes the peers' configuration still valid.
    assert_eq!(after.p2p, before.p2p);
    assert_eq!(after.relay, before.relay);
    assert_eq!(cluster.snapshot().restart_count, 1);

    // And it still takes part: mine on the other node and watch it follow.
    cluster.mine_on(1, 1).expect("mine");
    assert!(cluster.converge(40).expect("converge"));
    cluster.verify().expect("consistent after a restart");
    cluster.shutdown().expect("clean shutdown");
}

#[test]
fn a_cluster_refuses_to_be_empty() {
    let mut config = ClusterConfig::new(0);
    config.nodes = 0;
    assert!(matches!(Cluster::launch(config), Err(OpsError::Invalid(_))));
}

// ============================== the standard pass ==============================

#[test]
fn the_standard_validation_pass_holds_for_two_nodes() {
    let result = validate_cluster(2, None).expect("the pass runs");
    for check in &result.checks {
        assert!(check.passed, "{}: {}", check.name, check.detail);
    }
    // Every named step really ran.
    let names: Vec<&str> = result.checks.iter().map(|c| c.name).collect();
    for expected in [
        "startup",
        "mining",
        "synchronization",
        "transaction relay",
        "restart",
        "reconnect",
        "reorganization",
        "verification",
        "clean shutdown",
    ] {
        assert!(
            names.contains(&expected),
            "{expected} did not run: {names:?}"
        );
    }
    assert!(result.passed());
    assert!(result.failures().is_empty());
    assert!(result.to_text().contains("RESULT: PASS"));
    assert_eq!(result.metrics.verification_failures, 0);
}

// ============================== soak ==============================

#[test]
fn a_soak_configuration_is_checked_before_anything_starts() {
    let mut c = SoakConfig::quick(2, 1);
    assert!(c.validate().is_ok());
    c.nodes = 0;
    assert!(c.validate().is_err());
    c = SoakConfig::quick(2, 1);
    c.duration = Duration::ZERO;
    assert!(c.validate().is_err());
    c = SoakConfig::quick(2, 1);
    c.sample_every = Duration::ZERO;
    assert!(c.validate().is_err());
    c = SoakConfig::quick(1, 1);
    c.transactions = true;
    assert!(c.validate().is_err(), "one node has nobody to pay");
    assert!(SoakConfig::quick(3, 5).summary().contains("3 node(s)"));
}

#[test]
fn a_short_soak_runs_verifies_and_reports() {
    let mut config = SoakConfig::quick(2, 4);
    config.csv_file = Some(config.root.join("metrics.csv"));
    let csv = config.csv_file.clone().unwrap();
    let report = run_soak(config).expect("the soak runs");

    assert!(report.passed(), "{}", report.to_text());
    assert!(report.iterations > 0);
    assert!(report.converged);
    assert!(report.final_tip.is_some());
    assert_eq!(report.final_heights.len(), 2);
    assert_eq!(report.final_heights[0], report.final_heights[1]);
    assert!(report.metrics.blocks_mined > 0, "it mined something");
    assert!(report.metrics.verifications > 0, "it verified something");
    assert_eq!(report.metrics.verification_failures, 0);
    assert!(report.metrics.restart_count > 0, "it restarted something");
    assert!(!report.samples.is_empty(), "it sampled resources");
    assert!(report.to_text().contains("RESULT: PASS"));

    // The CSV was written and has one header plus at least one row.
    let text = std::fs::read_to_string(&csv).expect("the csv exists");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], MetricsSnapshot::csv_header());
    assert!(lines.len() > 1);
    // And the samples render too.
    assert!(report.samples_csv().starts_with("at_secs,"));
}

#[test]
fn a_soak_stops_when_it_is_asked_to() {
    // A ten-minute soak that is stopped immediately must still shut down
    // cleanly and still produce a report.
    let config = SoakConfig {
        duration: Duration::from_secs(600),
        ..SoakConfig::quick(2, 600)
    };
    let stop = StopSignal::new();
    stop.stop();
    assert!(stop.stopped());
    let report = soak::run_soak_until(config, &stop).expect("the soak runs");
    assert!(report.stopped_early);
    assert!(
        report.ran_secs < 120,
        "it stopped early, not after ten minutes"
    );
    assert!(report.passed(), "{}", report.to_text());
}

// ============================== benchmarks ==============================

#[test]
fn measurement_statistics_are_consistent() {
    let m = Measurement {
        name: "test",
        unit: "one thing",
        samples_us: vec![50, 10, 40, 20, 30],
        note: String::new(),
    };
    assert_eq!(m.count(), 5);
    assert_eq!(m.min_us(), 10);
    assert_eq!(m.max_us(), 50);
    assert_eq!(m.mean_us(), 30);
    assert_eq!(m.median_us(), 30);
    assert_eq!(m.percentile_us(100), 50);
    assert!(m.min_us() <= m.median_us());
    assert!(m.median_us() <= m.percentile_us(95));
    assert!(m.percentile_us(95) <= m.max_us());
    assert!(m.to_line().contains("test"));

    // An empty measurement reports zeroes rather than panicking.
    let empty = Measurement {
        name: "none",
        unit: "nothing",
        samples_us: Vec::new(),
        note: String::new(),
    };
    assert_eq!(empty.median_us(), 0);
    assert_eq!(empty.mean_us(), 0);
}

#[test]
fn every_benchmark_produces_measurements() {
    let report = bench::run_all(&BenchConfig::quick()).expect("the benchmarks run");
    assert_eq!(report.measurements.len(), 9);
    for m in &report.measurements {
        assert!(
            m.count() > 0,
            "{} produced no samples — a benchmark that cannot run is a failure",
            m.name
        );
        assert!(m.max_us() >= m.min_us());
    }
    let names: Vec<&str> = report.measurements.iter().map(|m| m.name).collect();
    assert_eq!(
        names,
        vec![
            "block template",
            "wallet rescan",
            "explorer rebuild",
            "block propagation",
            "synchronization",
            "rpc request latency",
            "shutdown latency",
            "node restart",
            "peer recovery",
        ]
    );
    let text = report.to_text();
    assert!(text.contains("median"));
    let csv = report.to_csv();
    assert_eq!(csv.lines().count(), 10, "a header and nine rows");
}

// ============================== faults ==============================

#[test]
fn fault_names_round_trip() {
    for f in Fault::all() {
        assert_eq!(Fault::parse(f.name()), Some(f));
    }
    assert_eq!(Fault::parse("not-a-fault"), None);
    assert_eq!(Fault::all().len(), 6);
}

#[test]
fn every_injected_fault_recovers() {
    let outcomes = faults::run_all(None);
    assert_eq!(outcomes.len(), 6);
    for o in &outcomes {
        assert!(o.recovered, "{}: {}", o.fault.name(), o.detail);
        assert!(
            !o.detail.is_empty(),
            "{} reported no evidence",
            o.fault.name()
        );
    }
    let text = faults::render(&outcomes);
    assert!(text.contains("6 of 6 recovered"), "{text}");
}

// ============================== process cluster ==============================

#[test]
fn a_worker_runs_a_node_and_stops_when_asked() {
    // The worker body is exercised here in-process; the real multi-process fleet
    // is `tests/operational_validation.rs`, which can find the binary.
    let root = unique_root("worker");
    let dir = root.join("node-0");
    let mut options = WorkerOptions::new(&dir);
    options.mine = true;
    options.blocks = 2;
    options.run_secs = 30;

    // Stop it from another thread once it has reported ready.
    let watch = dir.clone();
    let stopper = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !watch.join(process::READY_FILE).is_file() {
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Let it get some work done before asking it to stop.
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(watch.join(process::STOP_FILE), b"stop").is_ok()
    });

    let summary = process::run_worker(&options).expect("the worker runs");
    assert!(stopper.join().unwrap(), "the stop file was written");
    assert!(summary.asked_to_stop, "it noticed the stop file");
    assert!(dir.join(process::READY_FILE).is_file());

    // Its status file describes what it did, and the parent can read it without
    // touching the locked data directory.
    let text = std::fs::read_to_string(dir.join(process::STATUS_FILE)).expect("a status file");
    assert!(text.contains("height="));
    assert!(text.contains("tip="));
    assert!(text.contains(&format!("mined={}", summary.mined)));

    // And the directory reopens cleanly afterwards, so the shutdown really was
    // clean.
    let reopened = crate::econ_node::Node::open_dir(&dir).expect("reopen");
    assert_eq!(reopened.status().unwrap().height, summary.height);
    reopened.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn locating_the_binary_never_guesses() {
    // It either finds a real file or says nothing — it must never hand back a
    // path that does not exist.
    if let Some(path) = ProcessCluster::locate_binary() {
        assert!(path.is_file(), "{path:?} was reported but is not a file");
    }
}
