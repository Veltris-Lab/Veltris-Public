//! Phase 99d2 multi-process socket tests: independent `veltris-frozen-node`
//! processes synchronize over real TCP.
//!
//! The fast test (Scenario 1 + restart persistence) runs in the routine battery
//! and needs no mining. The mined test (Scenarios 2/3/4 with real header
//! propagation) mines a real 16 MiB frozen-testnet block (~minutes) and is
//! therefore `#[ignore]`d — run it explicitly.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_veltris-frozen-node");

fn unique_dir(tag: &str) -> std::path::PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vltr_fnetmp_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

/// Spawn a `serve` child on an ephemeral port and wait until it prints
/// `LISTENING <addr>` (and the following `TIP ...` line). Returns the running
/// child, the bound address, and the TIP line.
fn spawn_serve(
    dir: &std::path::Path,
    mine: usize,
    serve_secs: u64,
    wait: Duration,
) -> (Child, String, String) {
    let mut child = Command::new(BIN)
        .args([
            "serve",
            "--network",
            "frozen-testnet",
            "--data-dir",
            dir.to_str().unwrap(),
            "--listen",
            "127.0.0.1:0",
            "--mine",
            &mine.to_string(),
            "--serve-secs",
            &serve_secs.to_string(),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn serve");

    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let deadline = Instant::now() + wait;
    let mut addr: Option<String> = None;
    let mut tip: Option<String> = None;
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(l) => {
                if let Some(a) = l.strip_prefix("LISTENING ") {
                    addr = Some(a.trim().to_string());
                } else if l.starts_with("TIP ") {
                    tip = Some(l);
                }
                if addr.is_some() && tip.is_some() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let addr = addr.expect("serve should print LISTENING <addr>");
    let tip = tip.unwrap_or_default();
    (child, addr, tip)
}

fn run_cmd(subcommand: &str, dir: &std::path::Path, flags: &[&str]) -> Output {
    // The subcommand must be the first argument; common flags follow.
    let mut args = vec![
        subcommand,
        "--network",
        "frozen-testnet",
        "--data-dir",
        dir.to_str().unwrap(),
    ];
    args.extend_from_slice(flags);
    Command::new(BIN)
        .args(&args)
        .output()
        .expect("run subcommand")
}

fn run_connect(dir: &std::path::Path, peer: &str) -> Output {
    run_cmd("connect", dir, &["--peer", peer])
}

fn field(haystack: &str, key: &str) -> Option<String> {
    haystack
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix(key).map(|v| v.to_string()))
}

fn kill(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn scenario1_genesis_only_sync_across_processes() {
    let dir_a = unique_dir("s1a");
    let dir_b = unique_dir("s1b");

    // A: genesis only (no mining), serving.
    let (a, addr, a_tip) = spawn_serve(&dir_a, 0, 30, Duration::from_secs(20));
    let a_tip_hash = field(&a_tip, "tip=").expect("A TIP line has tip=");

    // B: connects and synchronizes (tips already equal => Synced, height 0).
    let out = run_connect(&dir_b, &addr);
    let so = String::from_utf8_lossy(&out.stdout);
    let se = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "connect failed: {se}\n{so}");
    assert!(so.contains("SYNC"), "no SYNC line: {so}");
    assert_eq!(field(&so, "height=").as_deref(), Some("0"));
    assert_eq!(field(&so, "tip=").as_deref(), Some(a_tip_hash.as_str()));

    // Scenario 4 shape: B restarts from its persisted store -> identical state.
    let st = run_cmd("status", &dir_b, &[]);
    let sto = String::from_utf8_lossy(&st.stdout);
    assert!(st.status.success(), "status failed");
    assert_eq!(field(&sto, "height=").as_deref(), None); // status uses "height:"
    assert!(sto.contains("height:      0"), "B not at height 0: {sto}");
    assert!(
        sto.contains(&a_tip_hash),
        "B tip differs after restart: {sto}"
    );

    kill(a);
    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}

#[test]
fn scenario1_two_independent_clients_converge() {
    let dir_a = unique_dir("s1ma");
    let dir_b = unique_dir("s1mb");
    let dir_c = unique_dir("s1mc");
    let (a, addr, a_tip) = spawn_serve(&dir_a, 0, 30, Duration::from_secs(20));
    let a_tip_hash = field(&a_tip, "tip=").unwrap();

    for dir in [&dir_b, &dir_c] {
        let out = run_connect(dir, &addr);
        let so = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "connect failed for {dir:?}");
        assert_eq!(field(&so, "tip=").as_deref(), Some(a_tip_hash.as_str()));
    }

    kill(a);
    for d in [&dir_a, &dir_b, &dir_c] {
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn kill_and_restart_server_reconverges() {
    // Phase 99d3: real separate-process kill + restart-from-persisted-store +
    // reconnect + convergence (genesis-only, so it needs no mining).
    let dir_a = unique_dir("krA");
    let dir_b = unique_dir("krB");

    let (a, addr1, a_tip) = spawn_serve(&dir_a, 0, 30, Duration::from_secs(20));
    let a_tip_hash = field(&a_tip, "tip=").expect("A TIP");

    // B synchronizes with the original A.
    let o1 = run_connect(&dir_b, &addr1);
    assert!(o1.status.success(), "first connect failed");
    assert_eq!(
        field(&String::from_utf8_lossy(&o1.stdout), "tip=").as_deref(),
        Some(a_tip_hash.as_str())
    );

    // Kill A (crash), then restart it from the SAME persisted data dir.
    kill(a);
    let (a2, addr2, a2_tip) = spawn_serve(&dir_a, 0, 30, Duration::from_secs(20));
    assert_eq!(
        field(&a2_tip, "tip=").as_deref(),
        Some(a_tip_hash.as_str()),
        "restarted A tip differs from its persisted store"
    );

    // B reconnects to the restarted A and re-converges.
    let o2 = run_connect(&dir_b, &addr2);
    assert!(o2.status.success(), "reconnect failed");
    assert_eq!(
        field(&String::from_utf8_lossy(&o2.stdout), "tip=").as_deref(),
        Some(a_tip_hash.as_str())
    );

    kill(a2);
    let _ = std::fs::remove_dir_all(&dir_a);
    let _ = std::fs::remove_dir_all(&dir_b);
}

#[test]
fn connect_to_a_dead_address_fails_cleanly() {
    let dir = unique_dir("dead");
    // Port 1 on loopback: nothing listening; connect must fail with the network
    // exit code (3), no hang.
    let out = run_connect(&dir, "127.0.0.1:1");
    assert_eq!(
        out.status.code(),
        Some(3),
        "network failure should be exit 3"
    );
    let se = String::from_utf8_lossy(&out.stderr);
    assert!(
        se.contains("sync transport error") || se.contains("error"),
        "expected a transport error on stderr: {se}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupt_store_is_rejected_with_the_store_exit_code() {
    // A garbage file where the store belongs is rejected (never silently
    // repaired), with the store exit code (5).
    let dir = unique_dir("corrupt");
    let sub = dir.join("frozen-testnet");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("chain.vfcs"), vec![0xABu8; 256]).unwrap();
    let out = run_cmd("status", &dir, &[]);
    assert_eq!(out.status.code(), Some(5), "corrupt store should be exit 5");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unsupported_network_is_a_usage_error() {
    // mainnet / legacy names are rejected with the usage exit code (2).
    let dir = unique_dir("usage");
    for net in ["mainnet", "frozen-mainnet", "testnet", "devnet"] {
        let out = Command::new(BIN)
            .args([
                "status",
                "--network",
                net,
                "--data-dir",
                dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "network {net} should be exit 2");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "mines a real 16 MiB frozen-testnet block (~minutes); run explicitly"]
fn scenarios_2_3_4_mined_propagation_across_processes() {
    let dir_a = unique_dir("s2a");
    let dir_b = unique_dir("s2b");
    let dir_c = unique_dir("s2c");

    // A mines ONE real block, then serves. Allow generous time for real mining.
    let (a, addr, a_tip) = spawn_serve(&dir_a, 1, 900, Duration::from_secs(900));
    let a_tip_hash = field(&a_tip, "tip=").expect("A TIP");
    assert_eq!(
        field(&a_tip, "height=").as_deref(),
        Some("1"),
        "A mined 1: {a_tip}"
    );

    // Scenario 2: B catches up to height 1.
    let ob = run_connect(&dir_b, &addr);
    let sb = String::from_utf8_lossy(&ob.stdout);
    assert!(ob.status.success());
    assert_eq!(field(&sb, "height=").as_deref(), Some("1"), "B: {sb}");
    assert_eq!(field(&sb, "tip=").as_deref(), Some(a_tip_hash.as_str()));

    // Scenario 3: C starts from genesis and synchronizes to A.
    let oc = run_connect(&dir_c, &addr);
    let sc = String::from_utf8_lossy(&oc.stdout);
    assert!(oc.status.success());
    assert_eq!(field(&sc, "height=").as_deref(), Some("1"), "C: {sc}");
    assert_eq!(field(&sc, "tip=").as_deref(), Some(a_tip_hash.as_str()));

    // Scenario 4: restart every node; reconnect; state remains identical.
    kill(a);
    let (a2, addr2, a2_tip) = spawn_serve(&dir_a, 0, 120, Duration::from_secs(60));
    assert_eq!(
        field(&a2_tip, "tip=").as_deref(),
        Some(a_tip_hash.as_str()),
        "A tip changed across restart"
    );
    // B reconnects from its persisted store: already in sync, height still 1.
    let ob2 = run_connect(&dir_b, &addr2);
    let sb2 = String::from_utf8_lossy(&ob2.stdout);
    assert!(ob2.status.success());
    assert_eq!(field(&sb2, "height=").as_deref(), Some("1"));
    assert_eq!(field(&sb2, "tip=").as_deref(), Some(a_tip_hash.as_str()));

    kill(a2);
    for d in [&dir_a, &dir_b, &dir_c] {
        let _ = std::fs::remove_dir_all(d);
    }
}
