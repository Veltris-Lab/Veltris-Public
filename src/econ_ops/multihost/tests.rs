// Tests for the multi-host validation harness (Phase 126, milestone 5).
//
// What matters here is not that the harness can reach a node — `econ_node`
// already tests the operator surface — but that it never reports a number it
// did not take, and that a scenario it could not run says so rather than
// passing. A harness that flatters itself is worse than none.

use super::*;
use crate::econ_ops::unique_root;

fn sample_inventory() -> Inventory {
    Inventory {
        network: crate::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines::default(),
        hosts: vec![
            Host {
                name: "seed-1".into(),
                role: Role::Seed,
                observe: "http://127.0.0.1:28446".into(),
                p2p: Some("127.0.0.1:28444".into()),
                relay: Some("127.0.0.1:28445".into()),
                dir: None,
                control: None,
                local_commands: None,
                faucet: None,
            },
            Host {
                name: "miner-1".into(),
                role: Role::Miner,
                observe: "http://10.0.0.9:28446".into(),
                p2p: None,
                relay: None,
                dir: Some(PathBuf::from("miner")),
                control: None,
                local_commands: None,
                faucet: None,
            },
        ],
        join: None,
    }
}

#[test]
fn an_inventory_round_trips_through_toml() {
    let inv = sample_inventory();
    let text = inv.to_toml().expect("render");
    let back = Inventory::from_toml(&text).expect("parse what we just wrote");
    assert_eq!(inv, back);
    // The table is spelled `[[host]]` in the file, because that is what an
    // operator writes; `hosts` is the field name in code only.
    assert!(text.contains("[[host]]"), "{text}");
}

#[test]
fn an_inventory_the_harness_cannot_act_on_is_refused_by_reason() {
    let mut empty = sample_inventory();
    empty.hosts.clear();
    let err = empty.validate().expect_err("no hosts is not a fleet");
    assert!(err.contains("no hosts"), "{err}");

    let mut duplicate = sample_inventory();
    duplicate.hosts[1].name = "seed-1".into();
    let err = duplicate.validate().expect_err("two hosts, one name");
    assert!(err.contains("seed-1"), "{err}");

    // An address the harness cannot dial is caught at load, not at the first
    // probe: a typo must not be reported as an unreachable host.
    for bad in ["127.0.0.1:28446", "https://x:1", "http://noport"] {
        let mut inv = sample_inventory();
        inv.hosts[0].observe = bad.into();
        let err = inv.validate().expect_err("refused");
        assert!(err.contains("observe"), "{bad} gave {err}");
    }
}

#[test]
fn controllability_is_exactly_having_a_data_directory() {
    let inv = sample_inventory();
    assert!(!inv.hosts[0].controllable(), "no dir, so read-only");
    assert!(inv.hosts[1].controllable(), "has a dir, so startable");
    assert_eq!(inv.controllable(), 1);
    // seed-1's p2p is loopback; miner-1 has no p2p, so it is judged from its
    // surface on 10.0.0.9 — a private address, so not a loopback-only fleet.
    let t = Duration::from_secs(2);
    let scope = compute_scope(&inv, t, &system_resolver());
    assert!(!scope.all_loopback());
    assert_eq!(scope.hosts[1].basis, ScopeBasis::Observe);
    assert_eq!(scope.hosts[1].class, AddrClass::Private);

    let mut local = sample_inventory();
    local.hosts[1].observe = "http://127.0.0.1:28456".into();
    assert!(
        compute_scope(&local, t, &system_resolver()).all_loopback(),
        "a fleet entirely on 127.x must be reported as proving nothing about a network"
    );
}

/// A run with one reading of each kind, for exercising the report formats.
fn sample_run() -> Run {
    let measured = ScenarioRecord {
        scenario: "convergence",
        outcome: Outcome::Pass,
        detail: "agreed at height 7".into(),
        duration_ms: 1200,
        sync_secs: Some(1.25),
        agreed_height: Some(7),
        agreed_tip: Some("00aabb".into()),
        warnings: vec!["one peer only".into()],
        errors: Vec::new(),
        actions: Vec::new(),
        relay: None,
        join: None,
        readings: vec![
            HostReading {
                host: "started-here".into(),
                role: Role::Miner,
                state: HostState::Up,
                probe_ms: 3,
                version: Some("0.1.37".into()),
                network: Some("veltris-private-testnet-1".into()),
                genesis: Some("00613eb9".into()),
                height: Some(7),
                tip: Some("00aabb".into()),
                issuance: Some(70),
                mempool_txs: Some(0),
                peers_configured: Some(2),
                connections: Some(1),
                relay_sessions: Some(4),
                uptime_secs: Some(9),
                p2p_listen: None,
                rss_bytes: Some(10 * 1024 * 1024),
                cpu_micros: Some(1_500_000),
                error: None,
            },
            HostReading {
                host: "attached-only".into(),
                role: Role::Seed,
                state: HostState::Up,
                probe_ms: 41,
                version: Some("0.1.37".into()),
                network: Some("veltris-private-testnet-1".into()),
                genesis: Some("00613eb9".into()),
                height: Some(7),
                tip: Some("00aabb".into()),
                issuance: Some(70),
                mempool_txs: Some(0),
                peers_configured: Some(2),
                connections: Some(1),
                relay_sessions: Some(0),
                uptime_secs: Some(400),
                p2p_listen: None,
                // The point of this fixture: a host the harness did not start.
                rss_bytes: None,
                cpu_micros: None,
                error: None,
            },
        ],
    };
    Run {
        schema: REPORT_SCHEMA,
        version: crate::BUILD_VERSION,
        started_unix: 1_785_196_800,
        inventory: "fleet.toml".into(),
        network: "veltris-private-testnet-1".into(),
        hosts: 2,
        controllable_hosts: 1,
        all_loopback: true,
        scope: Scope::default(),
        control_allowed: false,
        resource_sampling: true,
        resource_source: "test",
        scenarios: vec![
            measured,
            ScenarioRecord {
                scenario: "restart-recovery",
                outcome: Outcome::Skipped,
                detail: "no host was started by this harness".into(),
                duration_ms: 0,
                sync_secs: None,
                agreed_height: None,
                agreed_tip: None,
                warnings: Vec::new(),
                errors: Vec::new(),
                actions: Vec::new(),
                relay: None,
                join: None,
                readings: Vec::new(),
            },
        ],
    }
}

#[test]
fn an_unmeasured_number_is_never_reported_as_zero() {
    let run = sample_run();

    // CSV: the cell for a host whose memory could not be read is EMPTY. A zero
    // there would be averaged by a spreadsheet as if it had been observed.
    let csv = run.to_csv();
    let header: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    let rss = header.iter().position(|h| *h == "rss_bytes").unwrap();
    let cpu = header.iter().position(|h| *h == "cpu_micros").unwrap();

    // Every row has exactly as many cells as the header has columns. The header
    // and both row formats are three separate string literals, so adding a
    // column means editing three places and a spreadsheet silently misaligns if
    // one is missed -- which is a defect no existing assertion would have
    // caught, and nearly shipped when `relay_sessions` was added.
    for line in csv.lines().skip(1) {
        assert_eq!(
            line.split(',').count(),
            header.len(),
            "row has {} cell(s) against {} header column(s): {line}",
            line.split(',').count(),
            header.len()
        );
    }
    // And a row with readings must carry the relay column as a number, not a
    // blank, so the guard above cannot be satisfied by an always-empty cell.
    let relay = header.iter().position(|h| *h == "relay_sessions").unwrap();

    let row = csv
        .lines()
        .find(|l| l.contains("attached-only"))
        .expect("the attached host has a row");
    let cells: Vec<&str> = row.split(',').collect();
    assert_eq!(cells[rss], "", "rss must be blank, not 0: {row}");
    assert_eq!(cells[cpu], "", "cpu must be blank, not 0: {row}");

    // And the host that WAS started reports real numbers, so the blank above is
    // meaningful rather than a formatter that always blanks.
    let started = csv.lines().find(|l| l.contains("started-here")).unwrap();
    let started_cells: Vec<&str> = started.split(',').collect();
    assert_eq!(started_cells[rss], (10 * 1024 * 1024).to_string());
    assert_eq!(
        started_cells[relay], "4",
        "the relay session count must reach the CSV: {started}"
    );
    assert_eq!(
        cells[relay], "0",
        "and a node that has completed none must read 0, not blank: {row}"
    );

    // JSON: null, for the same reason.
    let json = run.to_json();
    assert!(json.contains("\"rss_bytes\": null"), "{json}");

    // Text: n/a, which a reader cannot mistake for a measurement.
    let text = run.to_text();
    assert!(text.contains("n/a"), "{text}");
}

#[test]
fn a_skipped_scenario_is_not_a_pass_and_does_not_fail_the_run() {
    let run = sample_run();
    assert_eq!(run.tally(), (1, 0, 1));
    assert!(run.passed(), "a skip is a gap to read, not a failure");
    // But it is visible, with its reason, in every format.
    let text = run.to_text();
    assert!(text.contains("[SKIP]"), "{text}");
    assert!(text.contains("no host was started"), "{text}");
    assert!(run.to_json().contains("\"outcome\": \"skipped\""));
    assert!(run.to_csv().contains("restart-recovery,SKIP"));
}

#[test]
fn a_single_host_run_says_so_in_every_format() {
    // The whole point of `host_summary`: a rehearsal on one machine must never
    // be readable as a distributed result.
    let run = sample_run();
    let summary = run.host_summary();
    assert!(summary.contains("2 host(s)"), "{summary}");
    assert!(
        summary.contains("nothing here crossed a network"),
        "{summary}"
    );
    assert!(run.to_text().contains("nothing here crossed a network"));
    assert!(run.to_json().contains("\"all_loopback\": true"));
}

#[test]
fn the_csv_has_one_row_per_host_per_scenario_and_a_stable_header() {
    let run = sample_run();
    let csv = run.to_csv();
    let lines: Vec<&str> = csv.lines().collect();
    // Header, two readings for convergence, one placeholder row for the skip.
    assert_eq!(lines.len(), 4, "{csv}");
    let header = lines[0];
    for column in [
        "scenario",
        "outcome",
        "sync_secs",
        "agreed_height",
        "agreed_tip",
        "host",
        "role",
        "height",
        "tip",
        "connections",
        "rss_bytes",
        "cpu_micros",
        "warnings",
        "errors",
    ] {
        assert!(
            header.contains(column),
            "the header lost `{column}`: {header}"
        );
    }
    // Every row has the same number of cells as the header, or a spreadsheet
    // silently shifts columns.
    let want = header.split(',').count();
    for l in &lines[1..] {
        assert_eq!(l.split(',').count(), want, "ragged row: {l}");
    }
}

#[test]
fn every_scenario_name_round_trips() {
    for s in Scenario::all() {
        assert_eq!(Scenario::parse(s.name()), Some(*s), "{}", s.name());
    }
    assert_eq!(Scenario::parse("no-such-scenario"), None);
    // The two that touch a process are the two that can be skipped for want of
    // one, and nothing else should claim to need control.
    let needing: Vec<&str> = Scenario::all()
        .iter()
        .filter(|s| s.needs_control())
        .map(|s| s.name())
        .collect();
    assert_eq!(needing, vec!["restart-recovery", "peer-loss-and-catch-up"]);
}

#[test]
fn the_status_readers_do_not_guess() {
    // The hand-rolled JSON readers are strict on purpose: a field they cannot
    // find is None. A reader that fell back to 0 would turn a surface change
    // into a fleet that silently looks like it is at genesis.
    let body = "{\"network\":\"veltris-private-testnet-1\",\"version\":\"0.1.37\",\
                \"height\":42,\"tip\":\"00ab\",\"connections\":0,\"uptime_secs\":7}";
    assert_eq!(json_u64(body, "height"), Some(42));
    assert_eq!(json_u64(body, "connections"), Some(0));
    assert_eq!(json_str(body, "tip").as_deref(), Some("00ab"));
    assert_eq!(json_str(body, "version").as_deref(), Some("0.1.37"));

    // Absent is None, not zero and not empty-string.
    assert_eq!(json_u64(body, "issuance"), None);
    assert_eq!(json_str(body, "genesis"), None);
    // A string field asked for as a number is None rather than a parse of its
    // first characters.
    assert_eq!(json_u64(body, "tip"), None);
    // Garbage in, None out.
    assert_eq!(json_u64("not json at all", "height"), None);
    assert_eq!(json_str("", "tip"), None);
}

#[test]
fn csv_fields_that_could_break_the_format_are_quoted() {
    assert_eq!(csv(Some("plain")), "plain");
    assert_eq!(csv(None), "");
    assert_eq!(csv(Some("a,b")), "\"a,b\"");
    assert_eq!(csv(Some("say \"hi\"")), "\"say \"\"hi\"\"\"");
    assert_eq!(csv(Some("two\nlines")), "\"two\nlines\"");
    // A detail field carrying a comma is the realistic case: it comes from a
    // message the harness composed, and an unquoted comma would shift every
    // column after it.
    assert!(csv(Some("agreed at height 7, tip 00ab")).starts_with('"'));
}

#[test]
fn an_unreachable_fleet_fails_without_inventing_readings() {
    // Nothing serves these ports. Every scenario must reach a verdict, and none
    // may report a height for a host that never answered.
    let inv = Inventory {
        network: crate::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 1,
            converge_secs: 2,
            restart_secs: 2,
            progress_secs: 2,
            control_secs: 5,
            relay_secs: 5,
            join_secs: 5,
        },
        hosts: vec![Host {
            name: "absent".into(),
            role: Role::Miner,
            // Port 9 is discard; nothing here answers HTTP.
            observe: "http://127.0.0.1:9".into(),
            p2p: None,
            relay: None,
            dir: None,
            control: None,
            local_commands: None,
            faucet: None,
        }],
        join: None,
    };
    let mut fleet = Fleet::attach(inv);
    let run = fleet.run(Scenario::all(), "unreachable.toml");

    assert!(!run.passed(), "an unreachable fleet must not pass");
    let reachability = run
        .scenarios
        .iter()
        .find(|s| s.scenario == "reachability")
        .expect("reachability ran");
    assert_eq!(reachability.outcome, Outcome::Fail);
    assert!(!reachability.errors.is_empty(), "it must say why");

    // Health has nothing to assess, and says that rather than passing on an
    // empty set — but it must not double-count the silence as its own error.
    let health = run
        .scenarios
        .iter()
        .find(|s| s.scenario == "health")
        .expect("health ran");
    assert_eq!(health.outcome, Outcome::Fail);
    assert!(
        health.detail.contains("no host answered"),
        "{}",
        health.detail
    );
    assert!(
        health.errors.is_empty(),
        "a host that never answered is reachability's finding: {:?}",
        health.errors
    );

    for s in &run.scenarios {
        for r in &s.readings {
            // Specifically unreachable, not unhealthy: nothing answered at all,
            // and the two must never be substituted for one another.
            assert_eq!(
                r.state,
                HostState::Unreachable,
                "{} misclassified a silent host",
                s.scenario
            );
            assert!(!r.answered(), "{} claimed an answer", s.scenario);
            assert!(!r.usable(), "{} claimed a readable host", s.scenario);
            assert_eq!(r.height, None, "a height was invented for an absent host");
            assert_eq!(r.tip, None);
            assert_eq!(r.rss_bytes, None);
            assert!(
                r.error.is_some(),
                "an unreachable reading must carry a reason"
            );
        }
    }

    // The scenarios needing a process skip rather than fail: nothing is wrong
    // with the software, only with what this inventory offers.
    for name in ["restart-recovery", "peer-loss-and-catch-up"] {
        let s = run
            .scenarios
            .iter()
            .find(|s| s.scenario == name)
            .expect("ran");
        assert_eq!(s.outcome, Outcome::Skipped, "{name}: {}", s.detail);
        assert!(!s.detail.is_empty(), "{name} skipped without a reason");
    }
}

/// A socket that answers every request with one canned HTTP response.
///
/// A node cannot be asked to poison its own lock on demand, and the interesting
/// question is not how the node reaches its unhealthy state but what the harness
/// does with the answer. So the answer is served directly, over a real socket,
/// through the harness's real HTTP path.
///
/// The thread is not joined: it is parked in `accept` and ends with the test
/// process. That is deliberate — a test that shut it down cleanly would need to
/// know how many probes the scenarios take, which is exactly the kind of coupling
/// that makes a test fail when a scenario is added.
fn canned_server(response: &'static str) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind a spare port");
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            // Drain the request so the client's write cannot fail on a closed peer.
            let mut buf = [0u8; 2048];
            let mut req = Vec::new();
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        req.extend_from_slice(&buf[..n]);
                        if req.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            let _ = s.write_all(response.as_bytes());
            let _ = s.flush();
            let _ = s.shutdown(std::net::Shutdown::Write);
        }
    });
    port
}

fn one_host_on(port: u16) -> Inventory {
    Inventory {
        network: crate::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 2,
            converge_secs: 2,
            restart_secs: 2,
            progress_secs: 2,
            control_secs: 5,
            relay_secs: 5,
            join_secs: 5,
        },
        hosts: vec![Host {
            name: "answering".into(),
            role: Role::Follower,
            observe: format!("http://127.0.0.1:{port}"),
            p2p: None,
            relay: None,
            dir: None,
            control: None,
            local_commands: None,
            faucet: None,
        }],
        join: None,
    }
}

#[test]
fn a_node_that_reports_itself_unavailable_is_unhealthy_and_not_unreachable() {
    // The state this distinction exists for. A node whose lock is poisoned
    // answers exactly this, so the harness is fed the node's own bytes.
    let port = canned_server(concat!(
        "HTTP/1.1 503 Service Unavailable\r\n",
        "Content-Type: application/json\r\n",
        "Connection: close\r\n\r\n",
        "{\"status\":\"unavailable\"}"
    ));
    let mut fleet = Fleet::attach(one_host_on(port));
    let run = fleet.run(
        &[Scenario::Reachability, Scenario::Health],
        "unhealthy.toml",
    );

    // Reachability PASSES: communication worked. Anything else would send an
    // operator to look at a firewall for a fault inside the node.
    let reach = &run.scenarios[0];
    assert_eq!(
        reach.outcome,
        Outcome::Pass,
        "the host answered: {}",
        reach.detail
    );
    // And it still cannot be read as "everything is fine".
    assert!(
        reach.detail.contains("unhealthy"),
        "reachability must name the unhealthy answer: {}",
        reach.detail
    );

    // Health FAILS, with the node's own explanation.
    let health = &run.scenarios[1];
    assert_eq!(health.outcome, Outcome::Fail, "{}", health.detail);
    assert!(
        health.errors.iter().any(|e| e.contains("unavailable")),
        "the reason must be recorded: {:?}",
        health.errors
    );
    assert!(!run.passed(), "an unhealthy fleet must not pass overall");

    let r = &health.readings[0];
    assert_eq!(r.state, HostState::Unhealthy);
    assert!(r.answered(), "it answered");
    assert!(!r.usable(), "and there was nothing to read");
    // No numbers invented for a host that gave none.
    assert_eq!(r.height, None);
    assert_eq!(r.tip, None);
    assert!(r.error.is_some());

    // Machine-readable: the state is a value, not an inference from a null.
    assert!(
        run.to_json().contains("\"state\": \"unhealthy\""),
        "{}",
        run.to_json()
    );
    let csv = run.to_csv();
    let header: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    let state = header.iter().position(|h| *h == "state").unwrap();
    let row = csv.lines().find(|l| l.contains("answering")).unwrap();
    assert_eq!(row.split(',').collect::<Vec<_>>()[state], "unhealthy");
    // Human-readable: the word appears in the host table, not only in prose.
    assert!(run.to_text().contains("unhealthy"), "{}", run.to_text());
}

#[test]
fn an_answer_that_is_not_a_node_status_is_unhealthy_rather_than_up() {
    // A wrong port, a proxy's own page, or a surface this harness does not
    // understand. Calling any of them `up` would count a host as healthy on the
    // strength of it having answered *something*.
    for (label, response) in [
        (
            "a 200 that is not a status",
            concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n",
                "<html><body>nginx</body></html>"
            ),
        ),
        (
            "a 404",
            concat!(
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\n",
                "Connection: close\r\n\r\n{\"error\":\"not found\"}"
            ),
        ),
    ] {
        let port = canned_server(response);
        let mut fleet = Fleet::attach(one_host_on(port));
        let run = fleet.run(&[Scenario::Reachability, Scenario::Health], "odd.toml");

        assert_eq!(run.scenarios[0].outcome, Outcome::Pass, "{label} answered");
        let health = &run.scenarios[1];
        assert_eq!(health.outcome, Outcome::Fail, "{label}: {}", health.detail);
        let r = &health.readings[0];
        assert_eq!(r.state, HostState::Unhealthy, "{label}");
        assert_eq!(r.height, None, "{label} produced a height");
        // The error carries enough of the answer to recognise the mistake by.
        let e = r.error.as_deref().unwrap_or("");
        assert!(
            e.contains("not a node status"),
            "{label} gave an unhelpful reason: {e}"
        );
    }
}

#[test]
fn the_three_states_are_three_distinct_words_in_every_format() {
    let inv = sample_inventory();
    let mut healthy = sample_run().scenarios[0].readings[0].clone();
    healthy.host = "healthy".into();
    let unhealthy = HostReading::unhealthy(&inv.hosts[0], 7, "reports itself unavailable".into());
    let gone = HostReading::unreachable(&inv.hosts[1], 2049, "connection refused".into());

    let mut run = sample_run();
    run.scenarios = vec![ScenarioRecord {
        scenario: "health",
        outcome: Outcome::Fail,
        detail: "1 of 2 host(s) that answered are healthy".into(),
        duration_ms: 12,
        sync_secs: None,
        agreed_height: None,
        agreed_tip: None,
        warnings: Vec::new(),
        errors: Vec::new(),
        actions: Vec::new(),
        relay: None,
        join: None,
        readings: vec![healthy, unhealthy, gone],
    }];

    let csv = run.to_csv();
    let header: Vec<&str> = csv.lines().next().unwrap().split(',').collect();
    let state = header.iter().position(|h| *h == "state").unwrap();
    let height = header.iter().position(|h| *h == "height").unwrap();
    let cell = |host: &str, col: usize| -> String {
        let row = csv
            .lines()
            .find(|l| l.starts_with("health,") && l.contains(host))
            .unwrap_or_else(|| panic!("no row for {host} in {csv}"));
        row.split(',').collect::<Vec<_>>()[col].to_string()
    };
    assert_eq!(cell("healthy", state), "up");
    assert_eq!(cell("seed-1", state), "unhealthy");
    assert_eq!(cell("miner-1", state), "unreachable");
    // Three states, and only one of them has numbers.
    assert_eq!(cell("healthy", height), "7");
    assert_eq!(cell("seed-1", height), "");
    assert_eq!(cell("miner-1", height), "");

    let json = run.to_json();
    for word in ["\"up\"", "\"unhealthy\"", "\"unreachable\""] {
        assert!(json.contains(word), "{word} missing from {json}");
    }
    let text = run.to_text();
    for word in ["up", "unhealthy", "unreachable"] {
        assert!(
            text.contains(word),
            "{word} missing from the text report:\n{text}"
        );
    }
}

#[test]
fn a_generated_inventory_parses() {
    // An operator's first command must produce a file that loads, not a
    // template they have to debug.
    let dir = unique_root("mh_generated");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("inventory.toml");
    let inv = example_inventory(&dir, 28446);
    inv.save(&path).expect("write");
    let loaded = Inventory::load(&path).expect("the generated inventory must load");
    assert_eq!(loaded, inv);
    assert_eq!(loaded.controllable(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_live_node_is_measured_end_to_end() {
    // The one test here that talks to a real node: it starts one in-process with
    // the operator surface on an OS-assigned port, points an inventory at it,
    // and checks that the read-only scenarios agree with the node's own status.
    //
    // Resources are NOT expected: this node was not started by the harness as a
    // child process, so `rss_bytes` must be None — which is exactly the
    // distinction the module promises to keep visible.
    use crate::econ_node::{Node, NodeConfig};

    let dir = unique_root("mh_live");
    std::fs::create_dir_all(&dir).unwrap();
    let (mut cfg, _addr, _created) =
        Node::init(&dir, Some(crate::econ_node::WalletEncryption::None)).expect("init");
    cfg.services.p2p_port = 0;
    cfg.services.relay_port = 0;
    cfg.services.observe_enabled = true;
    cfg.services.observe_port = 0;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.hardening = crate::econ_node::config::HardeningSettings::testing();
    cfg.save(&NodeConfig::path_in(&dir)).unwrap();

    let mut node = Node::open(cfg).expect("open");
    node.start().expect("start");
    let observe = node.observe_addr().expect("the surface is bound");
    let status = node.status().expect("status");

    let inv = Inventory {
        network: crate::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: Deadlines {
            probe_secs: 5,
            converge_secs: 10,
            restart_secs: 10,
            progress_secs: 3,
            control_secs: 5,
            relay_secs: 5,
            join_secs: 5,
        },
        hosts: vec![Host {
            name: "live".into(),
            role: Role::Follower,
            observe: format!("http://{observe}"),
            p2p: None,
            relay: None,
            // No dir: this node is attached to, not started by, the harness.
            dir: None,
            control: None,
            local_commands: None,
            faucet: None,
        }],
        join: None,
    };
    let mut fleet = Fleet::attach(inv);
    let run = fleet.run(
        &[
            Scenario::Reachability,
            Scenario::Identity,
            Scenario::BuildUniformity,
            Scenario::Convergence,
        ],
        "live.toml",
    );

    for s in &run.scenarios {
        assert_eq!(
            s.outcome,
            Outcome::Pass,
            "{} failed: {} {:?}",
            s.scenario,
            s.detail,
            s.errors
        );
    }

    let reading = &run.scenarios[0].readings[0];
    assert!(reading.usable(), "{:?}", reading.state);
    assert_eq!(reading.height, Some(status.height));
    assert_eq!(reading.tip.as_deref(), Some(status.tip.as_str()));
    assert_eq!(reading.version.as_deref(), Some(crate::BUILD_VERSION));
    assert_eq!(
        reading.network.as_deref(),
        Some(crate::econ_node::testnet::NETWORK_ID)
    );
    // The honesty rule, against a real node: attached, so no resource numbers.
    assert_eq!(
        reading.rss_bytes, None,
        "a node the harness did not start must not report memory"
    );
    assert_eq!(reading.cpu_micros, None);

    // A one-host fleet trivially converges, and the harness must say so with a
    // real measurement rather than skipping it.
    let convergence = run
        .scenarios
        .iter()
        .find(|s| s.scenario == "convergence")
        .unwrap();
    assert_eq!(convergence.agreed_height, Some(status.height));
    assert!(convergence.sync_secs.is_some());

    // And a fleet with no miner reports chain progress as skipped, not failed:
    // nothing here was ever going to produce a block.
    let progress = fleet.run(&[Scenario::ChainProgress], "live.toml");
    assert_eq!(progress.scenarios[0].outcome, Outcome::Skipped);
    assert!(
        progress.scenarios[0].detail.contains("miner"),
        "{}",
        progress.scenarios[0].detail
    );

    node.shutdown().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Remote control (M4 preparation, G1)
// ---------------------------------------------------------------------------

/// A node that answers but is not fit to read: enough for a host to count as
/// "still answering" after a stop, and it never has to exist.
const ANSWERING: &str = concat!(
    "HTTP/1.1 503 Service Unavailable\r\n",
    "Content-Type: application/json\r\n",
    "Connection: close\r\n\r\n",
    "{\"status\":\"unavailable\"}"
);

/// A port nothing listens on: bound, then released.
fn dead_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// A host stopped and started by local commands — the path a remote host takes.
fn commanded_host(name: &str, role: Role, port: u16, stop: &[String], start: &[String]) -> Host {
    Host {
        name: name.into(),
        role,
        observe: format!("http://127.0.0.1:{port}"),
        p2p: None,
        relay: None,
        dir: None,
        control: None,
        local_commands: Some(ControlCommands {
            stop: stop.to_vec(),
            start: start.to_vec(),
        }),
        faucet: None,
    }
}

// Portable stand-ins for the Unix commands these tests drive. Each is a plain
// argv, run without a shell exactly as `run_control` runs every command; on
// Unix they are the very commands the tests always used.

fn to_argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|s| s.to_string()).collect()
}

/// Succeeds and does nothing: `true`.
fn ok_cmd() -> Vec<String> {
    if cfg!(windows) {
        to_argv(&["cmd", "/C", "exit 0"])
    } else {
        to_argv(&["true"])
    }
}

/// Creates an empty file at `path`: `touch`.
fn touch_cmd(path: &Path) -> Vec<String> {
    let path = path.display().to_string();
    if cfg!(windows) {
        to_argv(&["cmd", "/C", "type", "nul", ">", &path])
    } else {
        to_argv(&["touch", &path])
    }
}

/// Writes `msg` to stderr, then exits with `code`. `msg` must not contain
/// shell metacharacters.
fn fail_cmd(msg: &str, code: u8) -> Vec<String> {
    if cfg!(windows) {
        to_argv(&["cmd", "/C", &format!("echo {msg}>&2& exit /b {code}")])
    } else {
        to_argv(&["sh", "-c", &format!("echo '{msg}' >&2; exit {code}")])
    }
}

/// Runs for about thirty seconds, without depending on network/ICMP access.
fn hang_cmd() -> Vec<String> {
    if cfg!(windows) {
        to_argv(&[
            "powershell",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 30",
        ])
    } else {
        to_argv(&["sleep", "30"])
    }
}

fn fast_deadlines() -> Deadlines {
    Deadlines {
        probe_secs: 1,
        converge_secs: 2,
        restart_secs: 2,
        progress_secs: 1,
        control_secs: 5,
        relay_secs: 5,
        join_secs: 5,
    }
}

fn fleet_of(hosts: Vec<Host>) -> Inventory {
    Inventory {
        network: crate::econ_node::testnet::NETWORK_ID.to_string(),
        deadlines: fast_deadlines(),
        hosts,
        join: None,
    }
}

const SSH_INVENTORY: &str = r#"
network = "veltris-private-testnet-1"

[[host]]
name = "seed-1"
role = "seed"
observe = "http://127.0.0.1:38446"
p2p = "seed-1.example.org:28444"

[host.control]
ssh = "admin@seed-1.example.org"
port = 2222

[[host]]
name = "seed-2"
role = "seed"
observe = "http://127.0.0.1:38447"

[host.control]
ssh = "seed-2.example.org"
unit = "veltris-node@b.service"
"#;

#[test]
fn an_inventory_with_remote_control_parses_and_round_trips() {
    let inv = Inventory::from_toml(SSH_INVENTORY).expect("parses");
    let c1 = inv.hosts[0].control.as_ref().expect("seed-1 has control");
    assert_eq!(c1.ssh, "admin@seed-1.example.org");
    assert_eq!(c1.unit, "veltris-node", "the unit defaults to veltris-node");
    assert_eq!(c1.port, Some(2222));
    let c2 = inv.hosts[1].control.as_ref().expect("seed-2 has control");
    assert_eq!(c2.unit, "veltris-node@b.service");
    assert_eq!(c2.port, None);
    // The deadline is new; an inventory that does not mention it gets the default.
    assert_eq!(inv.deadlines.control_secs, 60);
    assert!(
        inv.hosts
            .iter()
            .all(|h| h.controllable() && h.remote_controllable())
    );
    assert_eq!(inv.controllable(), 2);

    let again = Inventory::from_toml(&inv.to_toml().unwrap()).expect("round-trips");
    assert_eq!(again, inv);
}

#[test]
fn an_inventory_cannot_name_a_program_to_run() {
    // Only `ssh`, `unit` and `port` exist. A command list — or the in-code-only
    // field under its Rust name — is an unknown key, refused by the parser.
    for extra in [
        "stop = [\"rm\", \"-rf\", \"/\"]",
        "start = [\"sh\", \"-c\", \"anything\"]",
        "command = \"reboot\"",
    ] {
        let text = format!(
            "network = \"n\"\n[[host]]\nname = \"a\"\nrole = \"seed\"\nobserve = \"http://127.0.0.1:1\"\n\
             [host.control]\nssh = \"a@b\"\n{extra}\n"
        );
        let err = Inventory::from_toml(&text).expect_err(extra);
        assert!(err.contains("unknown field"), "{extra}: {err}");
    }
    let text = "network = \"n\"\n[[host]]\nname = \"a\"\nrole = \"seed\"\n\
                observe = \"http://127.0.0.1:1\"\nlocal_commands = { stop = [\"x\"] }\n";
    let err = Inventory::from_toml(text).expect_err("local_commands is not an inventory key");
    assert!(err.contains("unknown field"), "{err}");
}

#[test]
fn remote_control_values_are_refused_by_reason() {
    let bad_ssh = [
        ("", "is empty"),
        ("-oProxyCommand=sh", "starts with `-`"),
        ("admin@-oProxyCommand=sh", "starts with `-`"),
        ("-x@host", "starts with `-`"),
        ("@host", "empty user"),
        ("admin@", "has no host"),
        ("seed 1", "outside"),
        ("host;reboot", "outside"),
        ("$(id)@host", "outside"),
        ("a@b@c", "outside"),
        ("host/../x", "outside"),
    ];
    for (ssh, why) in bad_ssh {
        let c = Control {
            ssh: ssh.into(),
            unit: "veltris-node".into(),
            port: None,
        };
        let err = c.validate().expect_err(ssh);
        assert!(err.contains(why), "ssh `{ssh}`: {err}");
    }
    let bad_unit = [
        ("", "is empty"),
        ("-x", "starts with `-`"),
        ("veltris node", "outside"),
        ("veltris-node;reboot", "outside"),
        ("$(id)", "outside"),
        ("a/b", "outside"),
        ("a\nb", "outside"),
    ];
    for (unit, why) in bad_unit {
        let c = Control {
            ssh: "admin@seed".into(),
            unit: unit.into(),
            port: None,
        };
        let err = c.validate().expect_err(unit);
        assert!(err.contains(why), "unit `{unit}`: {err}");
    }
    let c = Control {
        ssh: "admin@seed".into(),
        unit: "veltris-node".into(),
        port: Some(0),
    };
    assert!(c.validate().unwrap_err().contains("port"));

    // Accepted: users, hostnames, IPv4, IPv6, templated units.
    for ssh in [
        "seed",
        "admin@seed-1.example.org",
        "a_b.c-d@10.0.0.1",
        "root@fe80::1",
    ] {
        let c = Control {
            ssh: ssh.into(),
            unit: "veltris-node@a.service".into(),
            port: Some(22),
        };
        c.validate()
            .unwrap_or_else(|e| panic!("`{ssh}` should be accepted: {e}"));
    }

    // Validation runs as part of parsing, naming the host.
    let text = SSH_INVENTORY.replace("admin@seed-1.example.org", "-oProxyCommand=x");
    let err = Inventory::from_toml(&text).expect_err("a bad target in a file");
    assert!(
        err.contains("seed-1") && err.contains("starts with `-`"),
        "{err}"
    );

    // A host is started here or controlled remotely, never both.
    let mut inv = Inventory::from_toml(SSH_INVENTORY).unwrap();
    inv.hosts[0].dir = Some(PathBuf::from("x"));
    let err = inv.validate().expect_err("dir and control together");
    assert!(err.contains("both `dir` and `control`"), "{err}");

    let mut inv = fleet_of(vec![commanded_host("a", Role::Seed, 1, &[], &ok_cmd())]);
    assert!(inv.validate().unwrap_err().contains("empty stop or start"));
    inv.deadlines.control_secs = 0;
    inv.hosts[0].local_commands = None;
    assert!(inv.validate().unwrap_err().contains("control_secs"));
}

#[test]
fn the_ssh_command_is_a_fixed_argv_that_cannot_prompt() {
    let c = Control {
        ssh: "admin@seed-1.example.org".into(),
        unit: "veltris-node".into(),
        port: None,
    };
    assert_eq!(
        c.stop_argv(),
        [
            "ssh",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "admin@seed-1.example.org",
            "sudo",
            "-n",
            "systemctl",
            "stop",
            "veltris-node"
        ]
    );
    let c = Control {
        port: Some(2222),
        ..c
    };
    assert_eq!(
        c.start_argv(),
        [
            "ssh",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-p",
            "2222",
            "admin@seed-1.example.org",
            "sudo",
            "-n",
            "systemctl",
            "start",
            "veltris-node"
        ]
    );
}

#[test]
fn without_allow_control_no_remote_command_ever_runs() {
    let root = unique_root("mh_noallow");
    std::fs::create_dir_all(&root).unwrap();
    let stopped = root.join("stopped");
    let started = root.join("started");
    let stop = touch_cmd(&stopped);
    let start = touch_cmd(&started);
    let a = canned_server(ANSWERING);
    let b = canned_server(ANSWERING);
    let inv = fleet_of(vec![
        commanded_host("seed-1", Role::Seed, a, &stop, &start),
        commanded_host("seed-2", Role::Seed, b, &stop, &start),
    ]);

    let mut fleet = Fleet::attach(inv);
    let run = fleet.run(
        &[Scenario::RestartRecovery, Scenario::PeerLossAndCatchUp],
        "noallow.toml",
    );
    assert!(!run.control_allowed);
    for s in &run.scenarios {
        assert_eq!(s.outcome, Outcome::Skipped, "{}: {}", s.scenario, s.detail);
        assert!(s.detail.contains("--allow-control"), "{}", s.detail);
        assert!(s.actions.is_empty(), "{:?}", s.actions);
    }
    // And the direct paths refuse too, before running anything.
    assert!(
        fleet
            .stop_host("seed-1")
            .unwrap_err()
            .to_string()
            .contains("--allow-control")
    );
    assert!(
        fleet
            .start_host("seed-1")
            .unwrap_err()
            .to_string()
            .contains("--allow-control")
    );
    drop(fleet);
    assert!(
        !stopped.exists(),
        "a stop command ran without --allow-control"
    );
    assert!(
        !started.exists(),
        "a start command ran without --allow-control"
    );
}

#[test]
fn a_command_that_hangs_is_killed_at_its_deadline() {
    let began = Instant::now();
    let err = run_control(&hang_cmd(), Duration::from_secs(1))
        .expect_err("a 30s command cannot finish in 1s");
    assert!(err.contains("timed out after 1s"), "{err}");
    assert!(
        began.elapsed() < Duration::from_secs(10),
        "the hung command was not killed: {:?}",
        began.elapsed()
    );
}

#[test]
fn a_failed_command_reports_its_status_and_its_own_words() {
    let argv = fail_cmd("admin@seed-1: Permission denied (publickey).", 255);
    let err = run_control(&argv, Duration::from_secs(5)).expect_err("exit 255");
    assert!(err.contains("255"), "{err}");
    assert!(err.contains("Permission denied (publickey)"), "{err}");

    let err = run_control(
        &["/nonexistent/veltris-ctl".to_string()],
        Duration::from_secs(5),
    )
    .expect_err("no such program");
    assert!(err.contains("could not run"), "{err}");
    assert!(run_control(&[], Duration::from_secs(1)).is_err());
    assert!(run_control(&ok_cmd(), Duration::from_secs(5)).is_ok());
}

#[test]
fn a_failed_command_fails_the_scenario_and_is_recorded() {
    let root = unique_root("mh_failcmd");
    std::fs::create_dir_all(&root).unwrap();
    let started = root.join("started");
    let port = canned_server(ANSWERING);
    let inv = fleet_of(vec![commanded_host(
        "seed-1",
        Role::Seed,
        port,
        &fail_cmd("sudo: a password is required", 1),
        &touch_cmd(&started),
    )]);
    let mut fleet = Fleet::attach(inv);
    fleet.allow_control(true);
    let run = fleet.run(&[Scenario::RestartRecovery], "failcmd.toml");
    let s = &run.scenarios[0];
    assert!(run.control_allowed);
    assert_eq!(s.outcome, Outcome::Fail, "{}", s.detail);
    assert!(s.detail.contains("could not be restarted"), "{}", s.detail);
    assert!(
        s.errors
            .iter()
            .any(|e| e.contains("a password is required")),
        "{:?}",
        s.errors
    );
    // Evidence of every action, the failed one included — and the host, which
    // may have been stopped before the command failed, is started again.
    assert!(
        s.actions
            .iter()
            .any(|a| a.starts_with("stop seed-1:") && a.contains("failed")),
        "{:?}",
        s.actions
    );
    assert!(
        s.actions
            .iter()
            .any(|a| a.starts_with("start seed-1:") && a.contains("exit 0")),
        "{:?}",
        s.actions
    );
    assert!(started.exists(), "the host was not restored");
    assert!(run.to_text().contains("action   stop seed-1:"));
    assert!(run.to_json().contains("\"actions\""));
}

#[test]
fn a_stop_that_leaves_the_node_answering_fails_and_the_node_is_restored() {
    // `true` exits 0 and stops nothing; the surface keeps answering. Reporting
    // that as a stop would make every later measurement one of a fleet that
    // never lost the node.
    let root = unique_root("mh_stillup");
    std::fs::create_dir_all(&root).unwrap();
    let started = root.join("started");
    let port = canned_server(ANSWERING);
    let inv = fleet_of(vec![commanded_host(
        "seed-1",
        Role::Seed,
        port,
        &ok_cmd(),
        &touch_cmd(&started),
    )]);
    let mut fleet = Fleet::attach(inv);
    fleet.allow_control(true);
    let run = fleet.run(&[Scenario::RestartRecovery], "stillup.toml");
    let s = &run.scenarios[0];
    assert_eq!(s.outcome, Outcome::Fail, "{}", s.detail);
    assert!(
        s.errors.iter().any(|e| e.contains("still answering")),
        "{:?}",
        s.errors
    );
    assert!(
        s.errors
            .iter()
            .any(|e| e.contains("left stopped") && e.contains("restoring")),
        "{:?}",
        s.errors
    );
    assert!(started.exists(), "the host was not started again");
    assert!(fleet.stopped_remote.is_empty());
}

#[test]
fn a_host_left_stopped_is_started_again_when_the_harness_goes_away() {
    let root = unique_root("mh_drop");
    std::fs::create_dir_all(&root).unwrap();
    let started = root.join("started");
    let inv = fleet_of(vec![commanded_host(
        "seed-1",
        Role::Seed,
        dead_port(),
        &ok_cmd(),
        &touch_cmd(&started),
    )]);
    let mut fleet = Fleet::attach(inv);
    fleet.allow_control(true);
    // Nothing answers on that port, so the stop is confirmed at once.
    fleet.stop_host("seed-1").expect("stopped");
    assert!(fleet.stopped_remote.contains("seed-1"));
    assert!(!started.exists());
    drop(fleet);
    assert!(
        started.exists(),
        "Drop did not start the host it had stopped"
    );
}

#[test]
fn restore_starts_only_what_the_harness_stopped() {
    let root = unique_root("mh_restore");
    std::fs::create_dir_all(&root).unwrap();
    let a_started = root.join("a");
    let b_started = root.join("b");
    let inv = fleet_of(vec![
        commanded_host(
            "a",
            Role::Seed,
            dead_port(),
            &ok_cmd(),
            &touch_cmd(&a_started),
        ),
        commanded_host(
            "b",
            Role::Seed,
            dead_port(),
            &ok_cmd(),
            &touch_cmd(&b_started),
        ),
    ]);
    let mut fleet = Fleet::attach(inv);
    fleet.allow_control(true);
    fleet.stop_host("a").unwrap();
    let lines = fleet.restore_stopped();
    assert!(a_started.exists());
    assert!(
        !b_started.exists(),
        "b was never stopped, so it must not be started"
    );
    assert!(lines.iter().any(|l| l.starts_with("stop a:")), "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("start a:")), "{lines:?}");
    assert!(
        fleet.restore_stopped().is_empty(),
        "a second restore has nothing to do"
    );
}

#[test]
fn targets_choose_the_host_and_are_refused_when_they_cannot_be_acted_on() {
    let mut inv = fleet_of(vec![
        commanded_host("miner-1", Role::Miner, dead_port(), &ok_cmd(), &ok_cmd()),
        commanded_host("seed-1", Role::Seed, dead_port(), &ok_cmd(), &ok_cmd()),
        commanded_host("seed-2", Role::Seed, dead_port(), &ok_cmd(), &ok_cmd()),
    ]);
    inv.hosts.push(Host {
        name: "watch-only".into(),
        role: Role::Follower,
        observe: "http://127.0.0.1:1".into(),
        p2p: None,
        relay: None,
        dir: None,
        control: None,
        local_commands: None,
        faucet: None,
    });
    let mut fleet = Fleet::attach(inv);

    let err = fleet.set_targets(&["nope".into()]).unwrap_err().to_string();
    assert!(err.contains("no such host"), "{err}");
    let err = fleet
        .set_targets(&["watch-only".into()])
        .unwrap_err()
        .to_string();
    assert!(err.contains("cannot be stopped or started"), "{err}");

    // Without a target: the first actionable host restarts, and a non-miner is
    // the one taken away.
    fleet.allow_control(true);
    assert_eq!(fleet.first_started().as_deref(), Some("miner-1"));
    assert_eq!(fleet.best_to_remove().as_deref(), Some("seed-1"));

    // With one: exactly that host, even a miner, because the operator chose it.
    fleet.set_targets(&["seed-2".into()]).unwrap();
    assert_eq!(fleet.first_started().as_deref(), Some("seed-2"));
    assert_eq!(fleet.best_to_remove().as_deref(), Some("seed-2"));
    fleet.set_targets(&["miner-1".into()]).unwrap();
    assert_eq!(fleet.best_to_remove().as_deref(), Some("miner-1"));

    // A valid target is still not acted on without --allow-control, and the
    // reason names both.
    fleet.allow_control(false);
    assert_eq!(fleet.first_started(), None);
    let why = fleet.why_none_actionable();
    assert!(
        why.contains("miner-1") && why.contains("--allow-control"),
        "{why}"
    );
}

#[test]
fn default_behaviour_is_unchanged_for_inventories_without_control() {
    // The inventory every earlier version wrote: no control, no control_secs.
    let text = "network = \"veltris-private-testnet-1\"\n\
                [deadlines]\nprobe_secs = 5\nconverge_secs = 120\nrestart_secs = 60\nprogress_secs = 90\n\
                [[host]]\nname = \"a\"\nrole = \"miner\"\nobserve = \"http://127.0.0.1:28446\"\n";
    let inv = Inventory::from_toml(text).expect("an old inventory still parses");
    assert_eq!(inv.deadlines.control_secs, 60);
    assert_eq!(inv.controllable(), 0);
    assert!(
        !inv.to_toml().unwrap().contains("control ="),
        "no control is written back"
    );
    let mut fleet = Fleet::attach(inv);
    fleet.allow_control(true);
    let run = fleet.run(&[Scenario::RestartRecovery], "old.toml");
    assert_eq!(run.scenarios[0].outcome, Outcome::Skipped);
    assert!(run.scenarios[0].actions.is_empty());
}

// Unix only: the process-group kill it proves exists only on Unix, and it
// looks for survivors with `pgrep`.
#[cfg(unix)]
#[test]
fn the_deadline_holds_even_when_the_command_left_a_child_behind() {
    // `sleep 31.713 &` outlives the shell and holds its stderr. Killing only the
    // shell would leave that child and then wait on its pipe past the deadline;
    // the whole process group is killed instead.
    let marker = "31.713";
    let argv: Vec<String> = ["sh", "-c", &format!("sleep {marker} & sleep {marker}")]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let began = Instant::now();
    let err = run_control(&argv, Duration::from_secs(1)).expect_err("cannot finish in 1s");
    assert!(err.contains("timed out after 1s"), "{err}");
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "the deadline slipped to {:?}",
        began.elapsed()
    );
    std::thread::sleep(Duration::from_millis(300));
    let left = Command::new("pgrep")
        // Anchored: only a process whose whole command line IS this sleep, not a
        // shell whose command line merely mentions it.
        .args(["-f", &format!("^sleep {marker}$")])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    assert!(
        left.is_empty(),
        "a child outlived the deadline: pids {left}"
    );
}

#[test]
fn commands_run_without_a_shell_so_metacharacters_are_literal() {
    // Through a shell, `touch DIR/a;b` would create `a` and then try to run a
    // command called `b`. With no shell, touch receives one argument and
    // creates a single file whose name contains the semicolon. Unix only:
    // Windows has no native file-creating program that runs without a shell.
    #[cfg(unix)]
    {
        let root = unique_root("mh_noshell");
        std::fs::create_dir_all(&root).unwrap();
        let literal = root.join("a;b");
        let split = root.join("a");
        run_control(
            &["touch".to_string(), literal.display().to_string()],
            Duration::from_secs(5),
        )
        .expect("touch runs");
        assert!(literal.exists(), "the argument was not passed literally");
        assert!(!split.exists(), "a shell split the argument at `;`");
    }

    // And an SSH target or unit that would carry a shell word is refused
    // before any command could be built from it.
    for (ssh, unit) in [
        ("host", "u;reboot"),
        ("host;reboot", "u"),
        ("host", "$(id)"),
    ] {
        let c = Control {
            ssh: ssh.into(),
            unit: unit.into(),
            port: None,
        };
        assert!(c.validate().is_err(), "`{ssh}` / `{unit}` was accepted");
    }
}

// ---------------------------------------------------------------------------
// Scope from p2p addresses (M4 preparation, G2)
// ---------------------------------------------------------------------------

/// A host read through `observe` with peers reaching it at `p2p`.
fn placed(name: &str, observe: &str, p2p: Option<&str>) -> Host {
    Host {
        name: name.into(),
        role: Role::Seed,
        observe: observe.into(),
        p2p: p2p.map(|s| s.to_string()),
        relay: None,
        dir: None,
        control: None,
        local_commands: None,
        faucet: None,
    }
}

/// A resolver that knows a fixed table and nothing else — no network.
fn table_resolver(table: &'static [(&'static str, &'static str)]) -> Resolver {
    std::sync::Arc::new(move |q: &str| {
        let name = q.rsplit_once(':').map(|(n, _)| n).unwrap_or(q);
        table
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, ip)| ip.parse::<IpAddr>().map_err(std::io::Error::other))
            .collect::<std::io::Result<Vec<IpAddr>>>()
            .and_then(|v| {
                if v.is_empty() {
                    Err(std::io::Error::other(format!("no such host {name}")))
                } else {
                    Ok(v)
                }
            })
    })
}

fn scope_of(hosts: Vec<Host>, resolver: &Resolver) -> Scope {
    compute_scope(&fleet_of(hosts), Duration::from_secs(2), resolver)
}

#[test]
fn scope_is_decided_from_p2p_not_from_the_surface() {
    // All p2p on loopback: the run proves nothing about a network, whatever the
    // surface URLs say (one here is on a private address).
    let r = system_resolver();
    let sc = scope_of(
        vec![
            placed("a", "http://127.0.0.1:1", Some("127.0.0.1:28444")),
            placed("b", "http://10.0.0.5:28446", Some("127.0.0.1:28544")),
        ],
        &r,
    );
    assert!(sc.all_loopback(), "{sc:?}");
    assert!(sc.hosts.iter().all(|h| h.basis == ScopeBasis::P2p));
    assert_eq!(sc.loopback_hosts, 2);
}

#[test]
fn a_fleet_read_through_local_tunnels_is_not_called_local() {
    // The M4 shape: every surface on 127.0.0.1 through an SSH tunnel, every node
    // somewhere else. Schema 1 called this "nothing crossed a network".
    let port = canned_server(ANSWERING);
    let obs = format!("http://127.0.0.1:{port}");
    let inv = fleet_of(vec![
        placed("seed-1", &obs, Some("203.0.113.4:28444")),
        placed("seed-2", &obs, Some("203.0.113.5:28444")),
        placed("seed-3", &obs, Some("198.51.100.7:28444")),
    ]);
    let mut fleet = Fleet::attach(inv);
    let run = fleet.run(&[Scenario::Reachability], "tunnels.toml");
    assert_eq!(run.schema, 2);
    assert!(!run.all_loopback);
    assert_eq!(run.scope.distinct_addresses, 3);
    assert_eq!(run.scope.observe_tunnelled, 3);
    assert_eq!(run.scope.loopback_hosts, 0);
    assert!(run.scope.hosts.iter().all(|h| h.class == AddrClass::Public));
    let text = run.to_text();
    assert!(!text.contains("nothing here crossed a network"), "{text}");
    assert!(text.contains("p2p on 3 distinct address(es)"), "{text}");
    assert!(
        text.contains("3 operator surface(s) read through local tunnels"),
        "{text}"
    );
    let json = run.to_json();
    assert!(json.contains("\"all_loopback\": false"), "{json}");
    assert!(json.contains("\"observe_tunnelled\": true"), "{json}");
    assert!(json.contains("\"schema\": 2"), "{json}");
    // The CSV is per scenario and host. Its columns are APPEND-ONLY: every one
    // that existed keeps the index it had, because REPORT_SCHEMA is not bumped
    // for an added field and a reader indexing by column has nothing else to go
    // on. `relay_sessions` was added on the end for that reason, not beside
    // `connections` where it belongs by meaning.
    assert!(run.to_csv().starts_with(
        "scenario,outcome,duration_ms,sync_secs,agreed_height,agreed_tip,\
         host,role,state,probe_ms,version,network,genesis,height,tip,issuance,\
         mempool_txs,peers_configured,connections,uptime_secs,rss_bytes,cpu_micros,\
         warnings,errors,error,relay_sessions\n"
    ));
}

#[test]
fn a_mixed_fleet_names_the_hosts_that_are_on_this_machine() {
    let port = canned_server(ANSWERING);
    let obs = format!("http://127.0.0.1:{port}");
    let mut fleet = Fleet::attach(fleet_of(vec![
        placed("local-miner", &obs, Some("127.0.0.1:28444")),
        placed("seed-1", &obs, Some("203.0.113.4:28444")),
        placed("seed-2", &obs, Some("10.1.2.3:28444")),
    ]));
    let run = fleet.run(&[Scenario::Reachability], "mixed.toml");
    let sc = &run.scope;
    assert!(!run.all_loopback);
    assert_eq!(sc.loopback_hosts, 1);
    assert_eq!(sc.distinct_addresses, 3);
    assert_eq!(sc.hosts[1].class, AddrClass::Public);
    assert_eq!(sc.hosts[2].class, AddrClass::Private);
    let summary = run.host_summary();
    assert!(summary.contains("(1 loopback, 0 unresolved)"), "{summary}");
    assert!(
        summary.contains("on this machine: local-miner"),
        "{summary}"
    );
}

#[test]
fn hosts_on_one_ip_are_one_machine() {
    let r = system_resolver();
    let sc = scope_of(
        vec![
            placed("a", "http://127.0.0.1:1", Some("203.0.113.4:28444")),
            placed("b", "http://127.0.0.1:2", Some("203.0.113.4:28544")),
        ],
        &r,
    );
    assert_eq!(sc.distinct_addresses, 1);
    assert_eq!(sc.shared(), 1);
    let run = Run {
        hosts: 2,
        all_loopback: sc.all_loopback(),
        scope: sc,
        ..sample_run()
    };
    assert!(
        run.host_summary()
            .contains("1 host(s) share an address with another"),
        "{}",
        run.host_summary()
    );
}

#[test]
fn unresolved_hosts_are_never_counted_as_remote() {
    let r = table_resolver(&[("seed-1.example.org", "203.0.113.4")]);
    let sc = scope_of(
        vec![
            placed(
                "known",
                "http://127.0.0.1:1",
                Some("seed-1.example.org:28444"),
            ),
            placed(
                "unknown",
                "http://127.0.0.1:2",
                Some("seed-9.invalid:28444"),
            ),
        ],
        &r,
    );
    assert_eq!(sc.hosts[0].class, AddrClass::Public);
    assert_eq!(sc.hosts[0].resolved, ["203.0.113.4"]);
    assert_eq!(sc.hosts[1].class, AddrClass::Unresolved);
    assert!(sc.hosts[1].resolved.is_empty());
    assert_eq!(sc.unresolved_hosts, 1);
    assert_eq!(sc.distinct_addresses, 1, "only the resolved host counts");
    assert!(
        sc.warnings
            .iter()
            .any(|w| w.contains("seed-9.invalid") && w.contains("not counted")),
        "{:?}",
        sc.warnings
    );
    // An all-unresolved fleet is not "all loopback" either: it is unknown.
    let sc = scope_of(
        vec![placed("u", "http://127.0.0.1:1", Some("x.invalid:1"))],
        &r,
    );
    assert!(!sc.all_loopback());
    assert_eq!(sc.distinct_addresses, 0);
}

#[test]
fn a_slow_lookup_is_abandoned_at_the_deadline() {
    let slow: Resolver = std::sync::Arc::new(|_q: &str| {
        std::thread::sleep(Duration::from_secs(5));
        Ok(vec!["203.0.113.4".parse().unwrap()])
    });
    let began = Instant::now();
    let sc = compute_scope(
        &fleet_of(vec![placed(
            "slow",
            "http://127.0.0.1:1",
            Some("slow.example.org:28444"),
        )]),
        Duration::from_secs(1),
        &slow,
    );
    assert_eq!(sc.hosts[0].class, AddrClass::Unresolved);
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "the run waited {:?} for DNS",
        began.elapsed()
    );
}

#[test]
fn a_bind_address_is_unusable_not_remote() {
    let r = system_resolver();
    let sc = scope_of(
        vec![
            placed("v4", "http://127.0.0.1:1", Some("0.0.0.0:28444")),
            placed("v6", "http://127.0.0.1:2", Some("[::]:28444")),
        ],
        &r,
    );
    assert!(
        sc.hosts.iter().all(|h| h.class == AddrClass::Unusable),
        "{sc:?}"
    );
    assert_eq!(sc.unusable_hosts, 2);
    assert_eq!(sc.distinct_addresses, 0);
    assert!(!sc.all_loopback());
    assert!(
        sc.warnings.iter().all(|w| w.contains("bind address")),
        "{:?}",
        sc.warnings
    );
}

#[test]
fn addresses_are_classified_without_guessing() {
    for (addr, class) in [
        ("127.0.0.1:1", AddrClass::Loopback),
        ("127.8.9.10:1", AddrClass::Loopback),
        ("[::1]:1", AddrClass::Loopback),
        ("10.0.0.1:1", AddrClass::Private),
        ("172.16.5.4:1", AddrClass::Private),
        ("192.168.1.2:1", AddrClass::Private),
        ("169.254.1.1:1", AddrClass::Private),
        ("[fd00::1]:1", AddrClass::Private),
        ("fe80::1", AddrClass::Private),
        ("203.0.113.4:1", AddrClass::Public),
        ("[2001:db8::1]:1", AddrClass::Public),
        ("0.0.0.0:1", AddrClass::Unusable),
    ] {
        let ips = resolve_with(addr, Duration::from_secs(1), &system_resolver())
            .unwrap_or_else(|| panic!("{addr} is a literal and needs no lookup"));
        assert_eq!(classify(&ips), class, "{addr}");
    }
    // `localhost` is a name, resolved from the hosts file.
    let ips = resolve_with(
        "localhost:28444",
        Duration::from_secs(5),
        &system_resolver(),
    )
    .expect("localhost resolves");
    assert_eq!(classify(&ips), AddrClass::Loopback);
}

#[test]
fn without_p2p_the_surface_is_used_and_the_report_says_so() {
    let r = system_resolver();
    let sc = scope_of(vec![placed("a", "http://203.0.113.9:28446", None)], &r);
    assert_eq!(sc.hosts[0].basis, ScopeBasis::Observe);
    assert_eq!(sc.hosts[0].class, AddrClass::Public);
    assert!(!sc.hosts[0].observe_tunnelled);
    assert!(
        sc.warnings
            .iter()
            .any(|w| w.contains("no `p2p`") && w.contains("tunnel")),
        "{:?}",
        sc.warnings
    );
}

/// A readable `/status` whose node reports its p2p listener at `listen`.
fn status_listening_on(listen: &'static str) -> u16 {
    let body: &'static str = Box::leak(
        format!(
            "{{\"network\":\"veltris-private-testnet-1\",\"version\":\"0.1.37\",\
             \"genesis\":\"00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df\",\
             \"height\":3,\"tip\":\"00aa\",\"p2p\":\"{listen}\",\"connections\":0}}"
        )
        .into_boxed_str(),
    );
    let response: &'static str = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_boxed_str(),
    );
    canned_server(response)
}

#[test]
fn a_node_listening_on_loopback_behind_a_public_address_is_flagged() {
    let loop_port = status_listening_on("127.0.0.1:28444");
    let open_port = status_listening_on("0.0.0.0:28444");
    let mut fleet = Fleet::attach(fleet_of(vec![
        placed(
            "closed",
            &format!("http://127.0.0.1:{loop_port}"),
            Some("203.0.113.4:28444"),
        ),
        placed(
            "open",
            &format!("http://127.0.0.1:{open_port}"),
            Some("203.0.113.5:28444"),
        ),
    ]));
    let run = fleet.run(&[Scenario::Reachability], "listen.toml");
    let readings = &run.scenarios[0].readings;
    assert_eq!(readings[0].p2p_listen.as_deref(), Some("127.0.0.1:28444"));
    assert_eq!(readings[1].p2p_listen.as_deref(), Some("0.0.0.0:28444"));
    let flagged: Vec<&String> = run
        .scope
        .warnings
        .iter()
        .filter(|w| w.contains("cannot reach it"))
        .collect();
    assert_eq!(flagged.len(), 1, "{:?}", run.scope.warnings);
    assert!(flagged[0].starts_with("closed:"), "{}", flagged[0]);
    assert!(flagged[0].contains("127.0.0.1:28444") && flagged[0].contains("203.0.113.4"));
    // A warning, not a verdict: the scenario outcome is untouched.
    assert_eq!(
        run.scenarios[0].outcome,
        Outcome::Pass,
        "{}",
        run.scenarios[0].detail
    );
    assert!(run.to_text().contains("warning  closed:"));
    assert!(
        run.to_json()
            .contains("\"p2p_listen\": \"127.0.0.1:28444\"")
    );

    // A loopback node that the inventory also places on loopback is consistent.
    let mut fleet = Fleet::attach(fleet_of(vec![placed(
        "local",
        &format!("http://127.0.0.1:{loop_port}"),
        Some("127.0.0.1:28444"),
    )]));
    let run = fleet.run(&[Scenario::Reachability], "local.toml");
    assert!(run.scope.warnings.is_empty(), "{:?}", run.scope.warnings);
}

// ---------------------------------------------------------------------------
// tx-relay (M4 preparation, G3)
// ---------------------------------------------------------------------------

use crate::block_body::{Transaction, TxInput, TxOutput};
use crate::tx_p2p::{FRAME_PREFIX_LEN, Message, decode_message, encode_message, frame_total_len};
use std::sync::{Arc, Mutex};

/// A structurally valid transaction; `seed` makes each one different.
fn sample_tx(seed: u8) -> Transaction {
    Transaction {
        version: 1,
        inputs: vec![TxInput {
            prev_txid: [seed; 32],
            prev_index: 0,
            pubkey: [2; 32],
            signature: [3; 64],
            sequence: 0,
        }],
        outputs: vec![TxOutput {
            amount: 1_000,
            output_type: 0,
            pkh: [4; 32],
        }],
        locktime: 0,
    }
}

/// How a fake relay listener answers `RequestTx`, given how many requests it has
/// had so far (1-based).
type Behaviour = Arc<dyn Fn(u32) -> Message + Send + Sync>;

/// A relay listener speaking the real VTP1 codec. Every frame it receives is
/// decoded and kept, so a test can check that the harness only ever asked.
fn fake_relay(behaviour: Behaviour) -> (u16, Arc<Mutex<Vec<Message>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Arc<Mutex<Vec<Message>>> = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    std::thread::spawn(move || {
        let mut n = 0u32;
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut frame = vec![0u8; FRAME_PREFIX_LEN];
            if s.read_exact(&mut frame).is_err() {
                continue;
            }
            let Ok(total) = frame_total_len(&frame) else {
                continue;
            };
            frame.resize(total, 0);
            if s.read_exact(&mut frame[FRAME_PREFIX_LEN..]).is_err() {
                continue;
            }
            let Ok(msg) = decode_message(&frame) else {
                continue;
            };
            log.lock().unwrap().push(msg);
            n += 1;
            let _ = s.write_all(&encode_message(&behaviour(n)));
        }
    });
    (port, seen)
}

fn serves(tx: Transaction) -> Behaviour {
    let bytes = tx.serialize();
    Arc::new(move |_| Message::Transaction(bytes.clone()))
}

fn never_holds() -> Behaviour {
    Arc::new(|_| Message::TransactionNotFound(vec![[0; 32]]))
}

/// A faucet front door: `/status` answers `status`, `/request` answers
/// `request`. It counts the payout requests it is sent. A `request` of `DROP`
/// reads the POST and closes the connection without a word.
fn fake_faucet(status: String, request: String) -> (u16, Arc<Mutex<u32>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let posts = Arc::new(Mutex::new(0u32));
    let count = Arc::clone(&posts);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            // Headers, then as much body as Content-Length says.
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw);
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    if raw.len() >= end + 4 + len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&raw).to_string();
            let (code, body) = if text.starts_with("POST /request") {
                *count.lock().unwrap() += 1;
                if request == "DROP" {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                    continue;
                }
                let code = request
                    .split_once(' ')
                    .map(|(c, _)| c.to_string())
                    .unwrap_or_default();
                (
                    code,
                    request
                        .split_once(' ')
                        .map(|(_, b)| b.to_string())
                        .unwrap_or_default(),
                )
            } else {
                ("200".to_string(), status.clone())
            };
            let _ = write!(
                s,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (port, posts)
}

const READY: &str = "{\"state\":\"ready\",\"detail\":\"\",\"paying\":true,\"dry_run\":false}";

fn granted(tx: &Transaction) -> String {
    format!(
        "200 {{\"status\":\"granted\",\"txid\":\"{}\",\"amount_stardust\":1000000000}}",
        hex::encode(tx.txid())
    )
}

/// A faucet host and receivers, each a fake relay listener.
fn relay_fleet(faucet: u16, origin_relay: Option<u16>, receivers: &[u16]) -> Inventory {
    let obs = format!("http://127.0.0.1:{}", dead_port());
    let mut hosts = vec![Host {
        name: "faucet-1".into(),
        role: Role::Faucet,
        observe: obs.clone(),
        p2p: Some("127.0.0.1:28444".into()),
        relay: origin_relay.map(|p| format!("127.0.0.1:{p}")),
        dir: None,
        control: None,
        local_commands: None,
        faucet: Some(format!("http://127.0.0.1:{faucet}")),
    }];
    for (i, port) in receivers.iter().enumerate() {
        hosts.push(Host {
            name: format!("seed-{}", i + 1),
            role: Role::Seed,
            observe: obs.clone(),
            p2p: Some(format!("127.0.0.1:{}", 28544 + i)),
            relay: Some(format!("127.0.0.1:{port}")),
            dir: None,
            control: None,
            local_commands: None,
            faucet: None,
        });
    }
    let mut inv = fleet_of(hosts);
    inv.deadlines.relay_secs = 3;
    inv
}

fn run_tx_relay(inv: Inventory) -> ScenarioRecord {
    let mut fleet = Fleet::attach(inv);
    fleet
        .run(&[Scenario::TxRelay], "tx-relay.toml")
        .scenarios
        .remove(0)
}

#[test]
fn tx_relay_is_opt_in_and_old_inventories_are_unchanged() {
    assert!(
        !Scenario::all().contains(&Scenario::TxRelay),
        "never in the default set"
    );
    assert_eq!(Scenario::all().len(), 9);
    assert_eq!(Scenario::parse("tx-relay"), Some(Scenario::TxRelay));
    assert!(Scenario::known().contains(&Scenario::TxRelay));

    // A default run against a fleet WITH a faucet never asks it for anything.
    let tx = sample_tx(1);
    let (faucet, posts) = fake_faucet(READY.into(), granted(&tx));
    let (origin, origin_seen) = fake_relay(serves(tx));
    let mut fleet = Fleet::attach(relay_fleet(faucet, Some(origin), &[]));
    let run = fleet.run(Scenario::all(), "default.toml");
    assert!(run.scenarios.iter().all(|s| s.scenario != "tx-relay"));
    assert_eq!(
        *posts.lock().unwrap(),
        0,
        "a default run requested a payout"
    );
    assert!(origin_seen.lock().unwrap().is_empty());

    // An inventory without `faucet` or `relay_secs` parses as before.
    let text = "network = \"n\"\n[deadlines]\nprobe_secs = 5\nconverge_secs = 1\n\
                restart_secs = 1\nprogress_secs = 1\n[[host]]\nname = \"a\"\nrole = \"seed\"\n\
                observe = \"http://127.0.0.1:1\"\n";
    let inv = Inventory::from_toml(text).unwrap();
    assert_eq!(inv.deadlines.relay_secs, 60);
    assert!(inv.hosts[0].faucet.is_none());
    // And a bad `faucet` URL is refused by name.
    let bad = format!("{text}faucet = \"127.0.0.1:1\"\n");
    assert!(Inventory::from_toml(&bad).unwrap_err().contains("faucet"));
}

#[test]
fn tx_relay_passes_when_every_receiver_serves_the_origins_transaction() {
    let tx = sample_tx(1);
    let (faucet, posts) = fake_faucet(READY.into(), granted(&tx));
    let (origin, _) = fake_relay(serves(tx.clone()));
    let (r1, seen1) = fake_relay(serves(tx.clone()));
    // The second receiver only learns it on its third request.
    let bytes = tx.serialize();
    let (r2, _) = fake_relay(Arc::new(move |n| {
        if n < 3 {
            Message::TransactionNotFound(vec![[0; 32]])
        } else {
            Message::Transaction(bytes.clone())
        }
    }));
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[r1, r2]));
    assert_eq!(
        rec.outcome,
        Outcome::Pass,
        "{} {:?}",
        rec.detail,
        rec.errors
    );
    assert_eq!(*posts.lock().unwrap(), 1, "exactly one payout request");
    let ev = rec.relay.as_ref().expect("evidence");
    assert_eq!(ev.txid, hex::encode(tx.txid()));
    assert_eq!(ev.faucet_status, "granted");
    assert!(ev.origin_held_after_secs.is_some());
    assert!(ev.recipient.starts_with("tvltr1"), "{}", ev.recipient);
    assert_eq!(ev.receivers.len(), 2);
    assert!(
        ev.receivers
            .iter()
            .all(|r| r.observed && r.last_answer == "found")
    );
    assert_eq!(ev.receivers[1].polls, 3);
    assert!(ev.receivers.iter().all(|r| r.method == RELAY_METHOD));
    assert!(
        ev.receivers
            .iter()
            .all(|r| r.class == Some(AddrClass::Loopback))
    );
    assert!(rec.detail.contains("held by 2 of 2"), "{}", rec.detail);
    assert!(
        rec.detail.contains("0 of them on a non-loopback"),
        "{}",
        rec.detail
    );
    assert!(
        rec.actions
            .iter()
            .any(|a| a.contains("request payout from faucet-1"))
    );
    // The harness only ever asked.
    assert!(
        seen1
            .lock()
            .unwrap()
            .iter()
            .all(|m| matches!(m, Message::RequestTx(ids) if ids == &vec![tx.txid()]))
    );
}

#[test]
fn tx_relay_fails_when_a_receiver_never_learns_the_transaction() {
    // THE negative case: the origin holds it, a receiver with no relay path
    // answers not-found every time. That must be a failure, never a pass.
    let tx = sample_tx(1);
    let (faucet, _) = fake_faucet(READY.into(), granted(&tx));
    let (origin, _) = fake_relay(serves(tx.clone()));
    let (good, _) = fake_relay(serves(tx.clone()));
    let (cut_off, seen) = fake_relay(never_holds());
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[good, cut_off]));
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(rec.detail.contains("only 1 of 2"), "{}", rec.detail);
    let ev = rec.relay.as_ref().unwrap();
    assert!(ev.receivers[0].observed);
    assert!(!ev.receivers[1].observed);
    assert_eq!(ev.receivers[1].last_answer, "not-found");
    assert!(
        ev.receivers[1].polls >= 2,
        "asked repeatedly until the deadline"
    );
    assert!(
        rec.errors
            .iter()
            .any(|e| e.starts_with("seed-2 never served it")),
        "{:?}",
        rec.errors
    );
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .all(|m| matches!(m, Message::RequestTx(_))),
        "the harness sent the receiver something other than a request"
    );
}

#[test]
fn a_receiver_serving_other_bytes_is_a_mismatch_not_a_pass() {
    let tx = sample_tx(1);
    let (faucet, _) = fake_faucet(READY.into(), granted(&tx));
    let (origin, _) = fake_relay(serves(tx.clone()));
    // A different transaction altogether.
    let (other, _) = fake_relay(serves(sample_tx(9)));
    // The same txid (signatures are not in it) but different bytes.
    let mut resigned = tx.clone();
    resigned.inputs[0].signature = [7; 64];
    assert_eq!(resigned.txid(), tx.txid());
    let (same_id, _) = fake_relay(serves(resigned));
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[other, same_id]));
    assert_eq!(rec.outcome, Outcome::Fail);
    let ev = rec.relay.as_ref().unwrap();
    assert!(ev.receivers.iter().all(|r| !r.observed));
    assert!(
        ev.receivers[0].last_answer.starts_with("mismatch"),
        "{}",
        ev.receivers[0].last_answer
    );
    assert!(
        ev.receivers[1]
            .last_answer
            .contains("same txid, different bytes"),
        "{}",
        ev.receivers[1].last_answer
    );
}

#[test]
fn if_the_origin_never_held_it_no_receiver_can_pass() {
    let tx = sample_tx(1);
    let (faucet, _) = fake_faucet(READY.into(), granted(&tx));
    let (origin, _) = fake_relay(never_holds());
    let (r1, seen) = fake_relay(serves(tx));
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[r1]));
    assert_eq!(rec.outcome, Outcome::Fail);
    assert!(rec.detail.contains("never held it"), "{}", rec.detail);
    assert!(
        seen.lock().unwrap().is_empty(),
        "receivers are not asked without an origin copy"
    );
}

#[test]
fn an_unreachable_receiver_is_unreachable_not_not_found() {
    let tx = sample_tx(1);
    let (faucet, _) = fake_faucet(READY.into(), granted(&tx));
    let (origin, _) = fake_relay(serves(tx));
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[dead_port()]));
    assert_eq!(rec.outcome, Outcome::Fail);
    let last = &rec.relay.as_ref().unwrap().receivers[0].last_answer;
    assert!(last.starts_with("unreachable"), "{last}");
}

#[test]
fn a_faucet_that_cannot_pay_is_skipped_and_nothing_is_asked() {
    let tx = sample_tx(1);
    for (status, request, why) in [
        (
            "{\"state\":\"disabled\",\"detail\":\"payouts are switched off\",\"paying\":false,\"dry_run\":false}".to_string(),
            granted(&tx),
            "not paying",
        ),
        (
            "{\"state\":\"ready\",\"paying\":true,\"dry_run\":true}".to_string(),
            granted(&tx),
            "dry-run",
        ),
        (
            READY.to_string(),
            "429 {\"status\":\"refused\",\"reason\":\"ip-cooldown\",\"message\":\"this source was paid recently\",\"retry_after_secs\":3500}".to_string(),
            "refused (ip-cooldown)",
        ),
        (
            READY.to_string(),
            "503 {\"status\":\"unavailable\",\"state\":\"synchronizing\",\"detail\":\"not synced\"}".to_string(),
            "unavailable (synchronizing)",
        ),
        (
            READY.to_string(),
            "200 {\"status\":\"dry-run\",\"txid\":\"00\",\"submitted\":false}".to_string(),
            "dry-run",
        ),
    ] {
        let (faucet, _) = fake_faucet(status, request);
        let (origin, origin_seen) = fake_relay(serves(tx.clone()));
        let (r1, seen) = fake_relay(serves(tx.clone()));
        let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[r1]));
        assert_eq!(rec.outcome, Outcome::Skipped, "{why}: {}", rec.detail);
        assert!(rec.detail.contains(why), "{why}: {}", rec.detail);
        assert!(origin_seen.lock().unwrap().is_empty() && seen.lock().unwrap().is_empty());
    }
}

#[test]
fn a_broken_faucet_endpoint_fails() {
    let tx = sample_tx(1);
    // Nothing listens there.
    let mut inv = relay_fleet(dead_port(), None, &[]);
    let (origin, _) = fake_relay(serves(tx.clone()));
    let (r1, _) = fake_relay(serves(tx.clone()));
    inv.hosts[0].relay = Some(format!("127.0.0.1:{origin}"));
    inv.hosts.push(relay_fleet(1, None, &[r1]).hosts.remove(1));
    let rec = run_tx_relay(inv);
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(rec.detail.contains("did not answer"), "{}", rec.detail);

    // Something that is not a faucet reply.
    let (faucet, _) = fake_faucet(READY.into(), "200 <html>proxy error</html>".into());
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[r1]));
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(rec.detail.contains("not a faucet reply"), "{}", rec.detail);
}

#[test]
fn tx_relay_is_skipped_without_an_origin_or_receivers() {
    let tx = sample_tx(1);
    let (faucet, _) = fake_faucet(READY.into(), granted(&tx));
    let (origin, _) = fake_relay(serves(tx));

    let mut no_url = relay_fleet(faucet, Some(origin), &[dead_port()]);
    no_url.hosts[0].faucet = None;
    let rec = run_tx_relay(no_url);
    assert_eq!(rec.outcome, Outcome::Skipped);
    assert!(
        rec.detail.contains("no host has role `faucet`"),
        "{}",
        rec.detail
    );

    let rec = run_tx_relay(relay_fleet(faucet, None, &[dead_port()]));
    assert_eq!(rec.outcome, Outcome::Skipped);
    assert!(rec.detail.contains("no `relay` address"), "{}", rec.detail);

    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[]));
    assert_eq!(rec.outcome, Outcome::Skipped);
    assert!(rec.detail.contains("no other host"), "{}", rec.detail);
}

#[test]
fn the_payout_address_is_unspendable_and_unique_per_run() {
    let net = crate::econ_node::testnet::ADDRESS_NETWORK;
    let a = unspendable_address(net, &run_id());
    let b = unspendable_address(net, &run_id());
    assert_ne!(a, b);
    assert!(
        crate::econ_address::Address::decode_for(&a, net).is_ok(),
        "{a}"
    );
    assert_eq!(parse_txid(&"ab".repeat(32)), Some([0xab; 32]));
    assert_eq!(parse_txid("abcd"), None);
}

#[test]
fn a_post_that_gets_no_answer_fails_and_keeps_its_evidence() {
    // The faucet can pay, takes the POST, and hangs up without answering.
    let tx = sample_tx(1);
    let (faucet, posts) = fake_faucet(READY.into(), "DROP".into());
    let (origin, origin_seen) = fake_relay(serves(tx.clone()));
    let (r1, seen) = fake_relay(serves(tx));
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[r1]));

    assert_eq!(*posts.lock().unwrap(), 1, "exactly one POST was attempted");
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(
        rec.detail.contains("did not answer the request"),
        "{}",
        rec.detail
    );
    // The attempt survives into the final record...
    assert_eq!(rec.actions.len(), 1, "{:?}", rec.actions);
    assert!(
        rec.actions[0].starts_with("request payout from faucet-1: POST /request ->")
            && rec.actions[0].contains("did not answer with a status line"),
        "{:?}",
        rec.actions
    );
    // ...and so does the reason, as an error.
    assert!(
        rec.errors
            .iter()
            .any(|e| e.starts_with("POST /request to faucet-1's faucet:")
                && e.contains("did not answer with a status line")),
        "{:?}",
        rec.errors
    );
    // Nobody is credited with anything: no evidence block, and no relay
    // listener was even asked.
    assert!(rec.relay.is_none());
    assert!(origin_seen.lock().unwrap().is_empty() && seen.lock().unwrap().is_empty());
}

#[test]
fn a_slow_origin_does_not_use_up_the_receivers_window() {
    // relay_secs is 3. The origin only holds the transaction on its eleventh
    // ask — about 2.5 s after the grant — and the receiver only on its fourth,
    // about 1.5 s after that: 4 s from the grant, past a window shared with the
    // origin, well inside one of its own.
    let tx = sample_tx(1);
    let (faucet, posts) = fake_faucet(READY.into(), granted(&tx));
    let late = |after: u32, bytes: Vec<u8>| -> Behaviour {
        Arc::new(move |n| {
            if n < after {
                Message::TransactionNotFound(vec![[0; 32]])
            } else {
                Message::Transaction(bytes.clone())
            }
        })
    };
    let (origin, _) = fake_relay(late(11, tx.serialize()));
    let (r1, _) = fake_relay(late(4, tx.serialize()));
    let rec = run_tx_relay(relay_fleet(faucet, Some(origin), &[r1]));
    assert_eq!(
        rec.outcome,
        Outcome::Pass,
        "{} {:?}",
        rec.detail,
        rec.errors
    );
    assert_eq!(*posts.lock().unwrap(), 1);
    let ev = rec.relay.as_ref().unwrap();
    let origin_after = ev.origin_held_after_secs.unwrap();
    let r = &ev.receivers[0];
    assert!(
        origin_after >= 2.0,
        "the origin was not slow: {origin_after}"
    );
    assert!(r.observed && r.polls == 4, "{r:?}");
    // Reported from the grant: past the 3 s a shared window would have allowed.
    assert!(r.after_secs.unwrap() > 3.0, "{r:?}");
    // The receiver's success conditions are unchanged: same bytes, same txid.
    assert_eq!(r.last_answer, "found");

    // And the origin's own window is still bounded by relay_secs.
    let (faucet, _) = fake_faucet(READY.into(), granted(&tx));
    let (never, _) = fake_relay(never_holds());
    let (r2, seen) = fake_relay(serves(tx.clone()));
    let began = Instant::now();
    let rec = run_tx_relay(relay_fleet(faucet, Some(never), &[r2]));
    assert_eq!(rec.outcome, Outcome::Fail);
    assert!(
        rec.detail.contains("never held it within 3s"),
        "{}",
        rec.detail
    );
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "{:?}",
        began.elapsed()
    );
    assert!(seen.lock().unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// clean-join (M4 preparation, G4)
// ---------------------------------------------------------------------------

const G: &str = "00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df";

/// A `/status` endpoint whose answer is scripted by how many times it has been
/// asked: (height, tip, uptime_secs, peers_configured).
fn scripted_status(script: Arc<dyn Fn(u32) -> (u64, String, u64, u64) + Send + Sync>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut n = 0u32;
        for stream in listener.incoming() {
            let Ok(mut s) = stream else { continue };
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            n += 1;
            let (h, tip, up, peers) = script(n);
            let body = format!(
                "{{\"network\":\"veltris-private-testnet-1\",\"version\":\"0.1.37\",\
                 \"genesis\":\"{G}\",\"height\":{h},\"tip\":\"{tip}\",\"peers_configured\":{peers},\
                 \"connections\":0,\"uptime_secs\":{up}}}"
            );
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\
                 Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

fn fixed(h: u64, tip: &str) -> u16 {
    let tip = tip.to_string();
    scripted_status(Arc::new(move |n| (h, tip.clone(), 1000 + n as u64, 1)))
}

fn join_fleet(peer_port: u16, peer_p2p: &str, root: &Path) -> Inventory {
    let mut inv = fleet_of(vec![Host {
        name: "seed-1".into(),
        role: Role::Seed,
        observe: format!("http://127.0.0.1:{peer_port}"),
        p2p: Some(peer_p2p.into()),
        relay: None,
        dir: None,
        control: None,
        local_commands: None,
        faucet: None,
    }]);
    inv.join = Some(JoinSpec {
        peer: "seed-1".into(),
        min_height: 1,
        root: Some(root.to_path_buf()),
    });
    inv.deadlines.join_secs = 3;
    inv
}

fn run_clean_join(inv: Inventory) -> ScenarioRecord {
    Fleet::attach(inv)
        .run(&[Scenario::CleanJoin], "join.toml")
        .scenarios
        .remove(0)
}

#[test]
fn clean_join_is_opt_in_and_a_default_run_never_creates_a_joiner() {
    assert!(!Scenario::all().contains(&Scenario::CleanJoin));
    assert_eq!(Scenario::all().len(), 9);
    assert!(Scenario::known().contains(&Scenario::CleanJoin));
    assert_eq!(Scenario::parse("clean-join"), Some(Scenario::CleanJoin));

    let root = unique_root("mh_join_default");
    let peer = fixed(5, "aa");
    let mut fleet = Fleet::attach(join_fleet(peer, "127.0.0.1:1", &root));
    let run = fleet.run(Scenario::all(), "default.toml");
    assert!(run.scenarios.iter().all(|s| s.scenario != "clean-join"));
    assert!(fleet.started.is_empty(), "a default run started a process");
    assert!(!root.exists(), "a default run created a join directory");
}

#[test]
fn old_inventories_parse_and_a_join_section_is_validated() {
    let base = "network = \"veltris-private-testnet-1\"\n[[host]]\nname = \"seed-1\"\nrole = \"seed\"\n\
                observe = \"http://127.0.0.1:1\"\np2p = \"10.0.0.1:28444\"\n";
    let old = Inventory::from_toml(base).unwrap();
    assert!(old.join.is_none());
    assert_eq!(old.deadlines.join_secs, 300);

    let ok = Inventory::from_toml(&format!("{base}[join]\npeer = \"seed-1\"\n")).unwrap();
    assert_eq!(
        ok.join.as_ref().unwrap().min_height,
        1,
        "min_height defaults to 1"
    );
    assert_eq!(Inventory::from_toml(&ok.to_toml().unwrap()).unwrap(), ok);

    for (extra, why) in [
        ("[join]\npeer = \"nope\"\n", "not a host"),
        ("[join]\npeer = \"seed-1\"\nmin_height = 0\n", "at least 1"),
        (
            "[join]\npeer = \"seed-1\"\nseeds = [\"x\"]\n",
            "unknown field",
        ),
    ] {
        let err = Inventory::from_toml(&format!("{base}{extra}")).unwrap_err();
        assert!(err.contains(why), "{extra}: {err}");
    }
    let no_p2p = base.replace("p2p = \"10.0.0.1:28444\"\n", "");
    let err = Inventory::from_toml(&format!("{no_p2p}[join]\npeer = \"seed-1\"\n")).unwrap_err();
    assert!(err.contains("no `p2p`"), "{err}");
    let joiner = base.replace("role = \"seed\"", "role = \"joiner\"");
    let err = Inventory::from_toml(&format!("{joiner}[join]\npeer = \"seed-1\"\n")).unwrap_err();
    assert!(err.contains("itself a joiner"), "{err}");
}

#[test]
fn agreement_needs_the_same_tip_at_the_same_height_and_the_baseline() {
    let mut history: JoinHistory = BTreeMap::new();
    history.entry(3).or_default().insert("t3".into());
    history.entry(5).or_default().insert("t5".into());
    history.entry(7).or_default().insert("t7".into());
    // Same height, different tip: never agreement.
    assert_eq!(
        judge_join_point(5, "other", 5, &history),
        JoinPoint::Mismatch
    );
    // Right tip, but below the baseline H0: not yet.
    assert_eq!(judge_join_point(3, "t3", 5, &history), JoinPoint::Behind);
    // Right tip at the baseline.
    assert_eq!(judge_join_point(5, "t5", 5, &history), JoinPoint::Agreed);
    // A moving network: the joiner matches a pair recorded earlier, above H0,
    // even though the network has since moved on.
    assert_eq!(judge_join_point(7, "t7", 5, &history), JoinPoint::Agreed);
    // A height nobody reported: cannot be judged.
    assert_eq!(judge_join_point(6, "t6", 5, &history), JoinPoint::Behind);
    // Genesis never counts, whatever the baseline.
    history.entry(0).or_default().insert(G.into());
    assert_eq!(judge_join_point(0, G, 0, &history), JoinPoint::Behind);
}

#[test]
fn an_established_node_that_restarted_or_rewound_is_caught() {
    assert!(integrity_verdict(Some(100), Some(5), Some(160), Some(5), 60).is_ok());
    let e = integrity_verdict(Some(100), Some(5), Some(3), Some(5), 60).unwrap_err();
    assert!(e.contains("restarted"), "{e}");
    let e = integrity_verdict(Some(100), Some(5), Some(160), Some(4), 60).unwrap_err();
    assert!(e.contains("backwards"), "{e}");
    assert!(
        integrity_verdict(Some(100), Some(5), None, None, 60)
            .unwrap_err()
            .contains("after")
    );
    assert!(
        integrity_verdict(None, None, Some(1), Some(1), 60)
            .unwrap_err()
            .contains("before")
    );
}

#[test]
fn an_existing_directory_is_refused() {
    let root = unique_root("mh_join_dir");
    let made = create_join_dir(&root, "j").expect("a new directory");
    assert!(made.is_dir());
    let err = create_join_dir(&root, "j").unwrap_err();
    assert!(
        err.contains("refusing") && err.contains("already exists"),
        "{err}"
    );
}

#[test]
fn the_joiner_config_is_isolated_to_one_peer_and_no_seeds() {
    use crate::econ_node::{Node, NodeConfig};
    let dir = unique_root("mh_join_cfg");
    Node::init(&dir, Some(crate::econ_node::WalletEncryption::None)).expect("init");
    // Whatever the directory held — seeds, other peers, relay peers — none of it
    // may survive into the clean node's configuration.
    let path = NodeConfig::path_in(&dir);
    let mut cfg = NodeConfig::load(&path).unwrap();
    cfg.seeds = vec!["10.9.9.9:28444".into()];
    cfg.peers = vec!["10.9.9.1:28444".into(), "10.9.9.2:28444".into()];
    cfg.relay_peers = vec!["10.9.9.1:28445".into()];
    cfg.save(&path).unwrap();

    let back = write_joiner_config(&dir, "10.0.0.1:28444", (38001, 38002, 38003)).unwrap();
    assert_eq!(back.peers, ["10.0.0.1:28444"]);
    assert!(back.seeds.is_empty());
    assert!(back.relay_peers.is_empty());
    let cfg = NodeConfig::load(&path).unwrap();
    assert_eq!(
        cfg.all_peers(),
        ["10.0.0.1:28444"],
        "exactly one address can ever be dialled"
    );
    assert!(!cfg.mining.enabled);
    assert!(cfg.services.observe_enabled);
}

#[test]
fn the_nodes_own_start_line_is_parsed() {
    let log = format!(
        "veltris-node 0.1.37 — veltris-private-testnet-1\ngenesis   {G}\nchain     height 0 tip {G}\n\
         2026-09-27 01:00:00Z  sync    height 3 (+3)\n2026-09-27 01:00:01Z  sync    height 5 (+2)\n"
    );
    let (line, h, tip) = parse_start_line(&log).unwrap();
    assert_eq!((h, tip.as_str()), (0, G));
    assert!(line.starts_with("chain     height 0"));
    assert!(parse_start_line("no such line").is_none());
    let ex = sync_log_excerpt(&log);
    assert_eq!(ex.len(), 2, "{ex:?}");
    assert!(ex[1].contains("height 5"));
}

#[test]
fn a_network_at_genesis_is_skipped_and_nothing_is_started() {
    let root = unique_root("mh_join_genesis");
    let peer = fixed(0, G);
    let rec = run_clean_join(join_fleet(peer, "127.0.0.1:1", &root));
    assert_eq!(rec.outcome, Outcome::Skipped, "{}", rec.detail);
    assert!(
        rec.detail.contains("below join.min_height 1"),
        "{}",
        rec.detail
    );
    assert!(
        !root.exists(),
        "nothing may be created for a network at genesis"
    );
}

#[test]
fn a_join_peer_on_another_network_fails() {
    let root = unique_root("mh_join_net");
    let peer = fixed(5, "aa");
    let mut inv = join_fleet(peer, "127.0.0.1:1", &root);
    inv.network = "some-other-network".into();
    let rec = run_clean_join(inv);
    assert_eq!(rec.outcome, Outcome::Fail, "{}", rec.detail);
    assert!(rec.detail.contains("reports network"), "{}", rec.detail);
    assert!(!root.exists());
}

#[test]
fn observed_joiners_are_secondary_and_never_the_proof() {
    // An established node at 5, and two joiners someone else started: one first
    // seen at genesis that catches up, one already at 5 when first seen.
    let seed = fixed(5, "t5");
    let catching_up = scripted_status(Arc::new(|n| {
        if n < 2 {
            (0, G.to_string(), 5, 1)
        } else {
            (5, "t5".to_string(), 5 + n as u64, 1)
        }
    }));
    let already = fixed(5, "t5");
    let joiner = |name: &str, port: u16| Host {
        name: name.into(),
        role: Role::Joiner,
        observe: format!("http://127.0.0.1:{port}"),
        p2p: None,
        relay: None,
        dir: None,
        control: None,
        local_commands: None,
        faucet: None,
    };
    let mut inv = fleet_of(vec![
        Host {
            name: "seed-1".into(),
            role: Role::Seed,
            observe: format!("http://127.0.0.1:{seed}"),
            p2p: Some("127.0.0.1:1".into()),
            relay: None,
            dir: None,
            control: None,
            local_commands: None,
            faucet: None,
        },
        joiner("community-1", catching_up),
        joiner("community-2", already),
    ]);
    inv.deadlines.join_secs = 4;
    let rec = run_clean_join(inv);
    assert_eq!(
        rec.outcome,
        Outcome::Skipped,
        "observed joiners alone never PASS: {}",
        rec.detail
    );
    assert!(
        rec.detail.contains("secondary evidence only"),
        "{}",
        rec.detail
    );
    let ev = rec.join.unwrap();
    assert_eq!(ev.mode, "observed only (secondary)");
    let c1 = ev
        .observed
        .iter()
        .find(|o| o.host == "community-1")
        .unwrap();
    let c2 = ev
        .observed
        .iter()
        .find(|o| o.host == "community-2")
        .unwrap();
    assert!(c1.agreed && c2.agreed);
    assert!(
        c1.note.contains("an empty start is not established"),
        "{}",
        c1.note
    );
    assert!(c2.note.contains("not a clean start"), "{}", c2.note);
}

#[test]
fn the_scope_statement_claims_no_more_than_the_address_shows() {
    let lo = join_scope_statement(Some(AddrClass::Loopback));
    assert!(
        lo.contains("mechanics only")
            && lo.contains("does not prove synchronization across a network")
    );
    for c in [AddrClass::Private, AddrClass::Public] {
        let s = join_scope_statement(Some(c));
        assert!(s.contains(c.name()), "{s}");
        assert!(s.contains("classification alone does not establish"), "{s}");
        for concept in [
            "a separate machine",
            "an independent operator",
            "community participation",
            "the internet",
        ] {
            assert!(s.contains(concept), "{c:?} must disclaim {concept}: {s}");
        }
    }
    // The same disclaimer, word for word, whichever non-loopback class it is.
    assert_eq!(
        join_scope_statement(Some(AddrClass::Private)).replace("private", "X"),
        join_scope_statement(Some(AddrClass::Public)).replace("public", "X")
    );
    assert!(join_scope_statement(None).contains("nothing is claimed"));
}

#[test]
fn a_hostname_join_peer_is_skipped_because_the_node_only_accepts_ip_peers() {
    // The node's own configuration rule: a peer must parse as an IP address
    // (node.toml `peers`). The harness says so rather than quietly resolving
    // the name, and creates nothing.
    let root = unique_root("mh_join_host");
    let peer = fixed(5, "t5");
    let rec = run_clean_join(join_fleet(peer, "seed-1.example.org:28444", &root));
    assert_eq!(rec.outcome, Outcome::Skipped, "{}", rec.detail);
    assert!(
        rec.detail.contains("only IP-address peers"),
        "{}",
        rec.detail
    );
    assert!(!root.exists());
}

// ---- G6: clean-join from the published seed list ----------------------------

/// A two-seed inventory whose `[join].peer` is seed-1, and a list file.
fn list_fleet(peer_port: u16, root: &Path) -> Inventory {
    let mut inv = join_fleet(peer_port, "203.0.113.4:28444", root);
    inv.hosts.push(Host {
        name: "seed-2".into(),
        role: Role::Seed,
        observe: "http://127.0.0.1:1".into(),
        p2p: Some("198.51.100.7:28444".into()),
        relay: None,
        dir: None,
        control: None,
        local_commands: None,
        faucet: None,
    });
    inv
}

fn list_file(root: &Path, body: &str) -> PathBuf {
    std::fs::create_dir_all(root).unwrap();
    let path = root.join("published-seeds.toml");
    std::fs::write(&path, body).unwrap();
    path
}

const LIST: &str = "network = \"veltris-private-testnet-1\"\n\
                    last_verified = \"2026-09-27\"\n\
                    seeds = [\"203.0.113.4\", \"198.51.100.7\"]\n";

#[test]
fn a_published_list_is_taken_verbatim_with_its_hash_and_extra_keys_ignored() {
    let root = unique_root("mh_list_ok");
    let path = list_file(&root, LIST);
    let mut fleet = Fleet::attach(list_fleet(fixed(5, "t5"), &root.join("joins")));
    fleet
        .set_seed_list(&path, DEFAULT_JOIN_BIND)
        .expect("a valid list");
    let list = fleet.seed_list.as_ref().unwrap();
    assert_eq!(list.seeds, ["203.0.113.4", "198.51.100.7"]);
    assert!(list.relay_peers.is_empty());
    assert_eq!(
        list.hosts,
        [
            ("203.0.113.4".to_string(), "seed-1".to_string()),
            ("198.51.100.7".to_string(), "seed-2".to_string())
        ]
    );
    // The hash is of the file's bytes, `last_verified` and all.
    assert_eq!(
        list.sha256,
        hex::encode(Sha256::digest(std::fs::read(&path).unwrap()))
    );
    assert_eq!(list.bind.to_string(), "127.0.0.2");
}

#[test]
fn a_published_list_the_harness_cannot_judge_is_refused_before_anything_runs() {
    let root = unique_root("mh_list_refused");
    let refused = |body: &str, bind: &str, join: bool| -> String {
        let path = list_file(&root, body);
        let mut inv = list_fleet(fixed(5, "t5"), &root.join("joins"));
        if !join {
            inv.join = None;
        }
        let err = Fleet::attach(inv)
            .set_seed_list(&path, bind)
            .expect_err("must be refused");
        err.to_string()
    };
    let other_net = LIST.replace("veltris-private-testnet-1", "veltris-testnet-9");
    let cases = [
        (other_net.as_str(), "127.0.0.2", true, "is for network"),
        (
            "network = \"veltris-private-testnet-1\"\nseeds = []\n",
            "127.0.0.2",
            true,
            "names no seeds",
        ),
        (
            "network = \"veltris-private-testnet-1\"\nseeds = [\"seed-a.example.org\"]\n",
            "127.0.0.2",
            true,
            "not an IP address",
        ),
        (
            "network = \"veltris-private-testnet-1\"\nseeds = [\"203.0.113.4\", \"192.0.2.99\"]\n",
            "127.0.0.2",
            true,
            "not the p2p address of any established host",
        ),
        (
            "network = \"veltris-private-testnet-1\"\nseeds = [\"198.51.100.7\"]\n",
            "127.0.0.2",
            true,
            "is not one of the listed seeds",
        ),
        (LIST, "127.0.0.2", false, "needs a `[join]` section"),
        (
            LIST,
            "localhost",
            true,
            "--join-bind localhost: not an IP address",
        ),
        ("seeds = [", "127.0.0.2", true, "--seed-list"),
    ];
    for (body, bind, join, want) in cases {
        let err = refused(body, bind, join);
        assert!(err.contains(want), "{body:?}: wanted `{want}` in: {err}");
    }
}

#[test]
fn the_list_config_is_the_list_verbatim_on_the_default_ports_and_nothing_else() {
    use crate::econ_node::{Node, NodeConfig};
    let dir = unique_root("mh_list_cfg");
    Node::init(&dir, Some(crate::econ_node::WalletEncryption::None)).expect("init");
    let path = NodeConfig::path_in(&dir);
    let mut cfg = NodeConfig::load(&path).unwrap();
    cfg.peers = vec!["10.9.9.1:28444".into()];
    cfg.seeds = vec!["10.9.9.9".into()];
    cfg.relay_peers = vec!["10.9.9.1:28445".into()];
    cfg.services.p2p_port = 39000;
    cfg.save(&path).unwrap();

    let list = SeedList {
        path: PathBuf::from("published-seeds.toml"),
        sha256: String::new(),
        network: crate::econ_node::testnet::NETWORK_ID.into(),
        seeds: vec!["203.0.113.4".into(), "198.51.100.7".into()],
        relay_peers: vec![],
        hosts: vec![],
        bind: "127.0.0.2".parse().unwrap(),
    };
    let back = write_joiner_list_config(&dir, &list, 38003).unwrap();
    assert!(back.peers.is_empty(), "no hand-picked peer survives");
    assert_eq!(back.seeds, list.seeds);
    assert!(back.relay_peers.is_empty());
    assert_eq!(
        (back.p2p_port, back.relay_port),
        (Some(DEFAULT_P2P_PORT), Some(DEFAULT_RELAY_PORT))
    );
    let cfg = NodeConfig::load(&path).unwrap();
    assert_eq!(cfg.all_peers(), list.seeds, "the list, and only the list");
    assert_eq!(cfg.services.bind_address, "127.0.0.2");
    assert!(!cfg.mining.enabled);

    // Judged before `check` is ever run: anything but the list verbatim on the
    // default ports is refused, whatever binary would have been asked.
    let nowhere = Path::new("/nonexistent/veltris-node");
    let mut ev_back = back.clone();
    ev_back.peers = vec!["203.0.113.4:28444".into()];
    let mut ev = dummy_join_evidence();
    let why = judge_list_config(nowhere, &dir, &ev_back, &list, &mut ev).unwrap();
    assert!(why.contains("not the published list verbatim"), "{why}");
    let mut ports = back.clone();
    ports.p2p_port = Some(39000);
    let why = judge_list_config(nowhere, &dir, &ports, &list, &mut ev).unwrap();
    assert!(why.contains("not the defaults"), "{why}");
    let why = judge_list_config(nowhere, &dir, &back, &list, &mut ev).unwrap();
    assert!(why.contains("could not run veltris-node check"), "{why}");
}

fn dummy_join_evidence() -> JoinEvidence {
    JoinEvidence {
        mode: String::new(),
        joiner: String::new(),
        join_peer: String::new(),
        peer_address: String::new(),
        peer_class: None,
        directory: None,
        config_readback: None,
        start_line: None,
        peers_configured: None,
        first: None,
        genesis: None,
        baseline_height: None,
        baseline_tip: None,
        min_height: 1,
        timeline: Vec::new(),
        agreed_height: None,
        agreed_tip: None,
        agreed_after_secs: None,
        established: Vec::new(),
        log_excerpt: Vec::new(),
        scope_statement: String::new(),
        observed: Vec::new(),
        seed_list: None,
    }
}

#[test]
fn the_nodes_own_peer_counts_are_parsed_from_check_and_from_its_log() {
    let check = "listeners blocks + relay on 127.0.0.1\npeers     3 for blocks, 3 for relay\n\
                 node.toml is valid.\n";
    assert_eq!(
        parse_peer_counts(check),
        Some(PeerCounts {
            blocks: 3,
            relay: 3
        })
    );
    let log = "2026-09-27 01:00:00Z  info  peers     2 for blocks, 0 for relay\n\
               warning   2 peer(s) pin a block port and are not dialled for relay\n";
    assert_eq!(
        parse_peer_counts(log),
        Some(PeerCounts {
            blocks: 2,
            relay: 0
        })
    );
    assert_eq!(
        parse_peer_counts("peers_configured 3\nno counts here"),
        None
    );

    let mut sl = SeedListEvidence {
        path: String::new(),
        sha256: String::new(),
        network: String::new(),
        seeds: vec![],
        relay_peers: vec![],
        entries: vec![],
        bind: String::new(),
        check: vec![],
        check_peers: Some(PeerCounts {
            blocks: 3,
            relay: 3,
        }),
        start_peers: None,
    };
    assert!(start_peers_problem(&sl).unwrap().contains("never logged"));
    sl.start_peers = Some(PeerCounts {
        blocks: 3,
        relay: 0,
    });
    assert!(start_peers_problem(&sl).unwrap().contains("0 for relay"));
    sl.start_peers = sl.check_peers;
    assert_eq!(start_peers_problem(&sl), None);
}

#[test]
fn a_lists_scope_is_stated_entry_by_entry_and_never_overclaimed() {
    let entry = |e: &str, class| SeedListEntry {
        entry: e.into(),
        host: "h".into(),
        class,
    };
    let lo = list_scope_statement(&[
        entry("127.0.0.6", AddrClass::Loopback),
        entry("127.0.0.7", AddrClass::Loopback),
    ]);
    assert!(lo.contains("mechanics only"), "{lo}");
    let mixed = list_scope_statement(&[
        entry("203.0.113.4", AddrClass::Public),
        entry("198.51.100.7", AddrClass::Public),
        entry("10.0.0.5", AddrClass::Private),
    ]);
    assert!(
        mixed.contains("3 seed entries are 2 public, 1 private, 0 loopback"),
        "{mixed}"
    );
    for concept in ["separate machine", "independent operator", "the internet"] {
        assert!(mixed.contains(concept), "must disclaim {concept}: {mixed}");
    }
}

#[test]
fn a_list_join_at_genesis_is_skipped_with_its_evidence_and_creates_nothing() {
    let root = unique_root("mh_list_genesis");
    let path = list_file(&root, LIST);
    let joins = root.join("joins");
    let mut fleet = Fleet::attach(list_fleet(fixed(0, G), &joins));
    fleet.set_seed_list(&path, DEFAULT_JOIN_BIND).unwrap();
    let rec = fleet
        .run(&[Scenario::CleanJoin], "join.toml")
        .scenarios
        .remove(0);
    assert_eq!(rec.outcome, Outcome::Skipped, "{}", rec.detail);
    assert!(
        !joins.exists(),
        "nothing may be created for a network at genesis"
    );
    let sl = rec
        .join
        .unwrap()
        .seed_list
        .expect("the list is in the evidence");
    assert_eq!(sl.seeds, ["203.0.113.4", "198.51.100.7"]);
    assert_eq!(sl.entries[1].host, "seed-2");
    assert_eq!(sl.entries[0].class, AddrClass::Public);
    assert!(
        rec.relay.is_none(),
        "no payout is asked for a join that never ran"
    );
}
