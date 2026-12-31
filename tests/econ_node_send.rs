//! `veltris-node send` against real processes (Phase 127).
//!
//! The CLI never opens the wallet: it queues a request in the data directory
//! and the running node plans, signs, and submits. These tests drive the real
//! binary — a stopped node, refusals made before anything is queued, and a
//! running node that answers, with the exit codes an operator's script sees.
//! Loopback and spare ports only; mechanism evidence, not a network test.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::config::HardeningSettings;
use veltris::econ_node::{NodeConfig, send};
use veltris::econ_wallet::Wallet;

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "vltr_send_cli_{tag}_{}_{}",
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

fn node(args: &[&str], dir: &Path) -> Output {
    Command::new(NODE)
        .args(args)
        .arg("--dir")
        .arg(dir)
        .output()
        .expect("run veltris-node")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Initialize `dir` on spare loopback ports, with these peers, not mining.
fn init(dir: &Path, p2p: u16, relay: u16, observe: u16, peers: &[(u16, u16)]) -> NodeConfig {
    // PINNED TO THE PRIVATE TESTNET (Cycle 28). `init` without `--network` now
    // chooses the PUBLIC testnet, because `NetworkProfile::default_for_init`
    // switches once the build carries the launch values -- which it does again
    // as of the Decision 1 restoration. On the public testnet `same-account`
    // signing trust is REFUSED AT STARTUP rather than downgraded
    // (CYCLE-19-SIGNING-TRUST.md), so this node signs nothing and `send` fails
    // with "unauthorized" instead of a readiness refusal. That protection is
    // correct; this test is about send exit codes and relay on a development
    // network, so it names that network instead of inheriting a default.
    let out = node(
        &[
            "init",
            "--network",
            "veltris-private-testnet-1",
            "--wallet-encryption",
            "none",
        ],
        dir,
    );
    assert!(out.status.success(), "init: {}", text(&out.stderr));
    let path = NodeConfig::path_in(dir);
    let mut cfg = NodeConfig::load(&path).unwrap();
    cfg.services.p2p_port = p2p;
    cfg.services.relay_port = relay;
    cfg.services.relay_enabled = true;
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.services.observe_enabled = true;
    cfg.services.observe_port = observe;
    cfg.services.observe_bind = "127.0.0.1".to_string();
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.seeds.clear();
    cfg.peers = peers
        .iter()
        .map(|(p, _)| format!("127.0.0.1:{p}"))
        .collect();
    cfg.relay_peers = peers
        .iter()
        .map(|(_, r)| format!("127.0.0.1:{r}"))
        .collect();
    cfg.save(&path).unwrap();
    cfg
}

fn address_of(dir: &Path) -> String {
    let out = node(&["address"], dir);
    assert!(out.status.success());
    text(&out.stdout).trim().to_string()
}

/// Give a stopped node's wallet the published private-testnet fixture key, so
/// its genesis allocation can pay. Done before the node starts; never while it
/// runs.
fn fund(cfg: &NodeConfig) {
    let profile = cfg.profile().unwrap();
    let mut w = Wallet::open(
        &cfg.wallet_path(),
        profile.address_network,
        profile.chain_id,
    )
    .expect("the node is stopped");
    w.import_private_key(veltris::econ_node::testnet::faucet_secret(), "faucet")
        .unwrap();
    w.save().unwrap();
}

struct Running {
    children: Vec<Child>,
    root: PathBuf,
}
impl Drop for Running {
    fn drop(&mut self) {
        for c in &mut self.children {
            let _ = c.kill();
            let _ = c.wait();
        }
        if std::thread::panicking() {
            eprintln!("kept for inspection: {}", self.root.display());
            // SD650: ON A HOSTED RUNNER NOBODY EVER SEES THAT DIRECTORY. All
            // four hosted failures of the relay test printed the path and the
            // machine was destroyed minutes later, so the nodes' own logs --
            // the one place a dial, a refusal or a disconnect is written down
            // -- have never once been read. Print their tails instead of
            // naming a directory that no longer exists.
            for name in ["b", "a"] {
                let log = self.root.join(name).join("node.log");
                if !log.exists() {
                    continue;
                }
                match std::fs::read_to_string(&log) {
                    Err(e) => eprintln!("node log {name}: unreadable ({e})"),
                    Ok(body) => {
                        let lines: Vec<&str> = body.lines().collect();
                        let from = lines.len().saturating_sub(60);
                        eprintln!(
                            "--- node log {name}: {} lines, last {}:",
                            lines.len(),
                            lines.len() - from
                        );
                        for l in &lines[from..] {
                            eprintln!("    {name}| {l}");
                        }
                    }
                }
            }
        } else {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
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
        .expect("start")
}

fn mempool_txs(observe: u16) -> Option<u64> {
    let mut s = TcpStream::connect(("127.0.0.1", observe)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.write_all(b"GET /status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut body = String::new();
    s.read_to_string(&mut body).ok()?;
    let at = body.find("\"mempool_txs\":")? + "\"mempool_txs\":".len();
    body[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

#[test]
fn send_to_a_stopped_node_is_refused_and_queues_nothing() {
    let root = scratch("stopped");
    let a = root.join("a");
    let other = root.join("other");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    init(&a, 0, 0, 0, &[]);
    init(&other, 0, 0, 0, &[]);
    let to = address_of(&other);

    let out = node(&["send", "--to", &to, "--amount", "1"], &a);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("not running"),
        "{}",
        text(&out.stderr)
    );
    assert!(!send::send_dir(&a).exists(), "nothing was queued");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_input_is_refused_before_anything_is_queued() {
    let root = scratch("invalid");
    let a = root.join("a");
    let other = root.join("other");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    init(&a, 0, 0, 0, &[]);
    init(&other, 0, 0, 0, &[]);
    let to = address_of(&other);
    let cases: [(&[&str], &str); 6] = [
        (
            &["send", "--to", "tvltr1nope", "--amount", "1"],
            "invalid-address",
        ),
        (&["send", "--to", &to, "--amount", "0"], "invalid-amount"),
        (
            &["send", "--to", &to, "--amount", "0.000000001"],
            "invalid-amount",
        ),
        (
            &["send", "--to", &to, "--amount", "1", "--fee", "2"],
            "fee-too-high",
        ),
        (&["send", "--amount", "1"], "--to"),
        (&["send", "--to", &to], "--amount"),
    ];
    for (args, expect) in cases {
        let out = node(args, &a);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(
            text(&out.stderr).contains(expect),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
    assert!(!send::send_dir(&a).exists(), "nothing was queued");
    let _ = std::fs::remove_dir_all(root);
}

/// The whole `/status` body, or `None` if the surface is not answering.
fn status_body(observe: u16) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", observe)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.write_all(b"GET /status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut body = String::new();
    s.read_to_string(&mut body).ok()?;
    Some(body)
}

/// One unsigned field out of a `/status` body.
fn status_u64(body: &str, key: &str) -> Option<u64> {
    let needle = format!("\"{key}\":");
    let at = body.find(&needle)? + needle.len();
    body[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

/// SD645 — THE PREREQUISITE OF THE RELAY TEST BELOW, MEASURED ON ITS OWN.
///
/// `a_running_node_answers_send_with_the_right_exit_codes_and_relays_it` has
/// failed three times on hosted Linux, always the same way: `A never became
/// ready: not-synchronized: no peer has answered within 300s`. That is A never
/// hearing from B — a prerequisite — and not the exit codes or the relay the
/// test exists to check. With the two tangled together the run could not say
/// which had failed, so the property was recorded NOT VERIFIED rather than
/// failed, and stayed that way.
///
/// This separates them. It stands up the same two nodes, with A dialling B and
/// nobody dialling A, and asks A's own `/status` whether a connection was ever
/// established, printing the timeline either way.
///
/// THE 60-SECOND DEADLINE IS THE RELAY TEST'S OWN AND IS NOT RAISED HERE. The
/// point is to find out what happens inside that window, not to widen it until
/// something does. Note that the node's staleness horizon is 300s while the
/// test's patience is 60s; that gap is recorded, not closed, because closing it
/// by raising the deadline would be manipulating a threshold to obtain a clean
/// run.
///
/// A failure here means the relay property is NOT VERIFIED on this host. It
/// does not mean the property is broken, and it must not be reported as though
/// it were.
#[test]
fn sd645_two_nodes_on_this_host_peer_before_the_relay_test_is_judged() {
    let root = scratch("peerprereq");
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let p = free_ports(6);
    // Exactly the relay test's topology: A dials B; nobody dials A.
    init(&b, p[0], p[1], p[2], &[]);
    init(&a, p[3], p[4], p[5], &[(p[0], p[1])]);
    let mut running = Running {
        children: Vec::new(),
        root: root.clone(),
    };
    running.children.push(start(&b));
    running.children.push(start(&a));

    let deadline = Instant::now() + Duration::from_secs(60);
    let began = Instant::now();
    let mut timeline: Vec<String> = Vec::new();
    let mut peered = false;
    let mut surface_ever_answered = false;
    while Instant::now() < deadline {
        match status_body(p[5]) {
            None => timeline.push(format!(
                "{:>5.1}s A/status: no answer",
                began.elapsed().as_secs_f64()
            )),
            Some(body) => {
                surface_ever_answered = true;
                let conns = status_u64(&body, "connections");
                let pulls = status_u64(&body, "header_pulls_answered");
                let last = status_u64(&body, "last_peer_answered_secs");
                let sync = body.contains("\"synchronized\":true");
                timeline.push(format!(
                    "{:>5.1}s connections={:?} header_pulls_answered={:?} \
                     last_peer_answered_secs={:?} synchronized={}",
                    began.elapsed().as_secs_f64(),
                    conns,
                    pulls,
                    last,
                    sync
                ));
                // READINESS IS WHAT `send` ACTUALLY REQUIRES, AND IT IS NOT THE
                // CONNECTION COUNT. The first version of this probe asserted
                // `connections >= 1` and failed on a host where peering plainly
                // worked: `connections` read 0 for the whole window while
                // `header_pulls_answered` climbed 1, 3, 5, 7, 9 and
                // `last_peer_answered_secs` read 0. That is the known `conns 0`
                // observation, and this is the measurement that settles it --
                // the counter is not a usable liveness signal, and anyone
                // diagnosing this finding from it is misled.
                //
                // So the prerequisite is the node's own `synchronized`, which
                // is the exact condition `send` tests before it will spend.
                if sync {
                    peered = true;
                    break;
                }
                let _ = conns;
            }
        }
        std::thread::sleep(Duration::from_millis(1000));
    }

    // Printed on success too: a run that peers at 2s and one that peers at 58s
    // are different facts, and only one of them is comfortable.
    println!("SD645 timeline (A's own /status, observe port {}):", p[5]);
    for line in &timeline {
        println!("SD645   {line}");
    }
    println!("SD645 peered={peered} surface_ever_answered={surface_ever_answered}");

    assert!(
        surface_ever_answered,
        "A's observe surface never answered /status at all within 60s, so nothing was measured \
         about peering. This is a PREREQUISITE failure of the prerequisite probe itself -- check \
         that observe is enabled in the test's config before reading anything into the relay \
         test's result.\nTimeline:\n{}",
        timeline.join("\n")
    );
    assert!(
        peered,
        "PREREQUISITE NOT MET: A never reported `synchronized` within 60s, which is exactly why \
         a_running_node_answers_send_with_the_right_exit_codes_and_relays_it reports `no peer \
         has answered within 300s`. THE RELAY PROPERTY IS THEREFORE NOT VERIFIED ON THIS HOST -- \
         it is not failed, and must not be reported as failed. Do not raise the deadline and do \
         not remove the readiness refusal; the refusal is the node correctly declining to spend \
         against a stale view. Read `header_pulls_answered` and `last_peer_answered_secs` in the \
         timeline before `connections`, which reads 0 even when peering works.\nTimeline:\n{}",
        timeline.join("\n")
    );
    // RECORDED, NOT ASSERTED. `connections` reading 0 throughout a window in
    // which the node pulled headers and declared itself synchronized is a
    // reporting defect worth keeping in evidence, but it is not this test's
    // property and failing on it would block the relay check for a counter.
    let last_conns = timeline
        .last()
        .map(|l| l.contains("connections=Some(0)"))
        .unwrap_or(false);
    if peered && last_conns {
        println!(
            "SD645 NOTE: A reported synchronized while connections=0. The connection counter is \
             not a liveness signal; do not diagnose this finding from it."
        );
    }
}

/// SD650 -- ONE LINE OF WHAT A NODE ITSELF REPORTS, FOR THE LEDGER BELOW.
///
/// Every field here comes from `/status` as `Observation::status_json` emits
/// it. None of it is inferred and none of it is asserted on: the point is that
/// a failure of the relay test can name a mechanism instead of leaving one
/// string behind.
fn observables(tag: &str, observe: u16, elapsed: f64) -> String {
    match status_body(observe) {
        None => format!(
            "{elapsed:>5.1}s {tag}: /status DID NOT ANSWER -- the observe listener is not up, \
             or the process is gone; read the liveness column before anything else"
        ),
        Some(body) => format!(
            "{elapsed:>5.1}s {tag}: synchronized={} height={:?} connections={:?} \
             header_pulls_answered={:?} last_peer_answered_secs={} \
             relay_sessions_completed={:?} mempool_txs={:?} peers_configured={:?} \
             uptime_secs={:?}",
            body.contains("\"synchronized\":true"),
            status_u64(&body, "height"),
            status_u64(&body, "connections"),
            status_u64(&body, "header_pulls_answered"),
            if body.contains("\"last_peer_answered_secs\":null") {
                String::from("null(NO PEER HAS EVER ANSWERED)")
            } else {
                format!("{:?}", status_u64(&body, "last_peer_answered_secs"))
            },
            status_u64(&body, "relay_sessions_completed"),
            status_u64(&body, "mempool_txs"),
            status_u64(&body, "peers_configured"),
            status_u64(&body, "uptime_secs"),
        ),
    }
}

/// Whether a port accepts at all, which is listener readiness and nothing
/// more. A port that accepts while `/status` stays silent is a node that has
/// bound its socket and not finished starting; a port that refuses is a node
/// that never bound it or has died. The two are told apart by the liveness
/// column, not by this.
fn accepting(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

/// Whether each child is still running, and with what code if not. A relay
/// failure whose node EXITED is a crash, and reporting it as the same
/// intermittent as a node that ran the whole window and never synchronized
/// would merge two different findings.
fn liveness(children: &mut [Child], names: &[&str]) -> String {
    let mut out = Vec::new();
    for (c, n) in children.iter_mut().zip(names) {
        out.push(match c.try_wait() {
            Ok(None) => format!("{n}=running"),
            Ok(Some(st)) => format!("{n}=EXITED({:?})", st.code()),
            Err(e) => format!("{n}=unknown({e})"),
        });
    }
    out.join(" ")
}

#[test]
fn a_running_node_answers_send_with_the_right_exit_codes_and_relays_it() {
    let root = scratch("live");
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let p = free_ports(6);
    // A dials B; nobody dials A.
    init(&b, p[0], p[1], p[2], &[]);
    let cfg_a = init(&a, p[3], p[4], p[5], &[(p[0], p[1])]);
    fund(&cfg_a);
    let to = address_of(&b);
    let mut running = Running {
        children: Vec::new(),
        root: root.clone(),
    };
    running.children.push(start(&b));
    running.children.push(start(&a));

    // ===== SD650: THE LEDGER OF *THIS* PAIR ==============================
    //
    // This test has failed on hosted Linux four times and every failure left
    // exactly one string behind: `A never became ready: not-synchronized: no
    // peer has answered within 300s`. Nothing about the pair's own state at
    // the moment it gave up was ever recorded, so each failure could only be
    // attributed to the open intermittent and never to a mechanism.
    //
    // SD645 IS NOT EVIDENCE ABOUT THIS PAIR. It measures the same topology
    // separately and passed in the same test binary as the fourth failure,
    // which is worth knowing and is NOT readiness of these two processes:
    // different ports, different start times, a different runner minute. So
    // the ledger below is read from the pair under test, on every iteration
    // of its own wait.
    //
    // NOTHING HERE CHANGES WHAT THE TEST REQUIRES. The 60s deadline, the exit
    // codes, the refusal classes and the mempool check are untouched; only
    // what is printed when they are not met. This fixture does not mine --
    // `init` sets `mining.enabled = false` and `fund` pays from the published
    // private-testnet genesis allocation -- so block availability here is the
    // genesis block, and `height` is RECORDED rather than waited on.
    let mut ledger: Vec<String> = vec![format!(
        "pair under test: A observe={} p2p={} relay={} | B observe={} p2p={} relay={} \
         | mining disabled in this fixture; A's funds are the genesis allocation",
        p[5], p[3], p[4], p[2], p[0], p[1]
    )];
    let began = Instant::now();

    // Until A has heard from B it refuses, with the reason, and exits 1.
    let deadline = Instant::now() + Duration::from_secs(60);
    let sent = loop {
        let out = node(
            &["send", "--to", &to, "--amount", "2.5", "--wait", "20"],
            &a,
        );
        let el = began.elapsed().as_secs_f64();
        let code = out.status.code();
        let first = text(&out.stderr)
            .lines()
            .next()
            .unwrap_or("(no stderr)")
            .trim()
            .to_string();
        ledger.push(format!(
            "{el:>5.1}s submission: send exit={code:?} first-stderr-line={first}"
        ));
        ledger.push(format!(
            "{} | listeners A p2p={} relay={} observe={}",
            observables("A", p[5], el),
            accepting(p[3]),
            accepting(p[4]),
            accepting(p[5])
        ));
        ledger.push(format!(
            "{} | listeners B p2p={} relay={} observe={}",
            observables("B", p[2], el),
            accepting(p[0]),
            accepting(p[1]),
            accepting(p[2])
        ));
        ledger.push(format!(
            "{el:>5.1}s processes: {}",
            liveness(&mut running.children, &["B", "A"])
        ));
        if code == Some(0) {
            break out;
        }
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{err}\n{}", ledger.join("\n"));
        assert!(
            err.contains("not-synchronized") || err.contains("not running"),
            "only readiness may refuse this: {err}\n{}",
            ledger.join("\n")
        );
        assert!(
            Instant::now() < deadline,
            "A never became ready: {err}\n\
             SD650 LEDGER OF THE PAIR UNDER TEST -- read it before attributing this to the \
             open relay intermittent, and do not raise the deadline. If \
             `last_peer_answered_secs` stayed null throughout, NO PEER EVER ANSWERED A and \
             the question is what B did; if it is a number while `synchronized` stayed \
             false, A DID hear from B and still refused to spend, which is a different \
             mechanism. If either process EXITED, this is a crash and not an intermittent. \
             `connections` is not a liveness signal and reads 0 even when peering works.\n{}",
            ledger.join("\n")
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    let stdout = text(&sent.stdout);
    assert!(stdout.contains("sent      2.5 VLTR"), "{stdout}");
    assert!(stdout.contains("txid"), "{stdout}");

    // Out through the connection A opened, into B's mempool.
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut spins = 0usize;
    while mempool_txs(p[2]).unwrap_or(0) < 1 {
        // Every fourth spin, so a 60s wait leaves a readable ledger rather
        // than 240 lines of it.
        if spins % 4 == 0 {
            ledger.push(observables(
                "B(relay leg)",
                p[2],
                began.elapsed().as_secs_f64(),
            ));
        }
        spins += 1;
        assert!(
            Instant::now() < deadline,
            "B never received the payment. A ACCEPTED AND SIGNED IT -- exit 0 with a txid, \
             above -- so this is the relay leg on its own and NOT the readiness refusal that \
             every hosted failure of this test has reported so far. They are different \
             findings and must not be recorded as one.\n{}",
            ledger.join("\n")
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    // PRINTED ON SUCCESS TOO. A pair that becomes ready at 1s and one that
    // becomes ready at 55s are different facts about this fixture, and only
    // one of them is comfortable on a runner whose load varies.
    println!("SD650 ledger of the pair under test:");
    for line in &ledger {
        println!("SD650   {line}");
    }

    // A refusal is exit 1 with its class.
    let out = node(
        &["send", "--to", &to, "--amount", "1000000", "--wait", "20"],
        &a,
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("insufficient-funds"),
        "{}",
        text(&out.stderr)
    );

    // Not waiting is not failing: exit 2, the id, and the answer arrives later.
    let out = node(&["send", "--to", &to, "--amount", "1", "--wait", "0"], &a);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    let queued = text(&out.stdout);
    let id = queued
        .split_whitespace()
        .find(|w| send::is_request_id(w))
        .expect("the request id is printed")
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(30);
    // `read_result` reports FOUR outcomes, not two (cycle 16, the correction
    // `query::QueryReply` received in cycle 14). `NotYet` is the old `None` and
    // is the only one worth polling through. `Unusable` and `Unresolved` were
    // previously indistinguishable from silence -- or, worse, from an answer --
    // and in this test exactly one request is outstanding, so either of them is
    // a defect rather than something to wait out. They fail here instead.
    let result = loop {
        match send::read_result(&a, &id) {
            send::SendReply::Answer(r) => break *r,
            send::SendReply::NotYet => {}
            other => panic!("the answer to {id} was neither pending nor usable: {other:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "the queued request was never answered"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(result.status, send::SendStatus::Submitted, "{result:?}");
}
