//! The public mining release, Batch A, through the real `veltris-node` binary
//! with synthetic passphrases only: `status` and `address` while the node
//! runs (answered by the node, no passphrase read), the same commands on a
//! stopped node, and the public testnet refused until its genesis ceremony.
// The encrypted-wallet helpers serve only the Unix tests (OPEN-6).
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const SECRET: &str = "synthetic-public-release-passphrase";
const PUBLIC: &str = "veltris-public-testnet-1";
/// The development network: 256 KiB / 4,096 iterations, "laptop-friendly in
/// cost" by its own documentation, and the one the mining fixtures need.
const PRIVATE: &str = "veltris-private-testnet-1";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("vltr_pubrel_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn d(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// Run with stdin closed, or with `input` piped; never with a credential.
fn run(args: &[&str], input: Option<&[u8]>) -> Output {
    let mut c = Command::new(NODE);
    c.args(args).env_remove("CREDENTIALS_DIRECTORY");
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    match input {
        None => {
            c.stdin(Stdio::null());
            c.output().expect("run veltris-node")
        }
        Some(bytes) => {
            c.stdin(Stdio::piped());
            let mut child = c.spawn().expect("spawn veltris-node");
            let _ = child.stdin.take().unwrap().write_all(bytes);
            child.wait_with_output().expect("wait veltris-node")
        }
    }
}

fn secret() -> Vec<u8> {
    format!("{SECRET}\n").into_bytes()
}

/// A spare loopback port: bound, read, released.
fn spare_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Give every listener in `path` a spare port.
///
/// BY KEY, NOT BY VALUE. This used to be three `replace` calls naming the
/// private testnet's ports -- `p2p_port = 28444` and its two neighbours. Since
/// Decision 1 restored the public testnet as the default network, `init`
/// writes 29444/29445/29446, so all three replacements matched nothing and
/// every directory built here kept the FIXED default ports. Nothing failed
/// because of it only for as long as no two tests in this binary ran a node at
/// once; `cargo test` runs them on threads of one process, so the first test
/// to start a second node would have collided. A `replace` that silently
/// matches nothing is the worst kind of fixture: it reads as a precaution and
/// is an omission.
fn with_spare_ports(path: &Path) {
    const KEYS: [&str; 3] = ["p2p_port", "relay_port", "observe_port"];
    let toml = std::fs::read_to_string(path).expect("read node.toml");
    let mut patched = 0usize;
    let mut out: Vec<String> = Vec::new();
    for line in toml.lines() {
        let trimmed = line.trim_start();
        let key = KEYS.iter().find(|k| {
            trimmed
                .strip_prefix(**k)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        });
        match key {
            Some(k) => {
                patched += 1;
                out.push(format!("{k} = {}", spare_port()));
            }
            None => out.push(line.to_string()),
        }
    }
    assert_eq!(
        patched,
        KEYS.len(),
        "node.toml named {patched} of {} listeners, so this directory would \
         keep a default port and collide with another test: {path:?}",
        KEYS.len()
    );
    std::fs::write(path, out.join("\n") + "\n").expect("write node.toml");
}

/// A new encrypted directory on spare ports, and its address.
///
/// THE NETWORK IS NAMED, AND IT IS THE ONE WHOSE PROOF-OF-WORK COST THESE TESTS
/// DEPEND ON. It used to be whatever `init` defaulted to, which was the private
/// testnet when these tests were written and became the public testnet at
/// Decision 1. That is not a free substitution, because the two networks do not
/// cost the same to mine:
///
/// | network | scratchpad | iterations | ms/hash (debug, measured) |
/// |---|---|---|---|
/// | `veltris-private-testnet-1` | 256 KiB | 4,096 | ~13 |
/// | `veltris-public-testnet-1` | 16 MiB | 524,288 | **1,633** |
///
/// `testnet.rs` states the intent in its own table â€” "memory-hard in shape,
/// laptop-friendly in cost" â€” while the public testnet runs mainnet's
/// parameters by the owner's decision of 2026-10-14. Both share
/// `GENESIS_TARGET` of 2^248, so a block needs about 256 hashes on either: a
/// few seconds on one, and roughly seven minutes on the other in a debug test
/// binary. `status_and_address_are_answered_by_the_running_node_without_a_
/// passphrase` waits for height 2 within 90 seconds, so on the public testnet
/// its premise cannot hold however fast the scheduler yields.
///
/// So this names the private testnet rather than relying on a default that
/// moved under it. Nothing is weakened by that: the default-network property
/// belongs to `the_public_testnet_is_available_and_is_now_the_default`, which
/// asserts it directly, and SD640's own controls cover the scheduler. A fixture
/// that silently changes its own cost model when a default changes is testing
/// something other than its name.
fn encrypted(tag: &str) -> (PathBuf, String) {
    let dir = scratch(tag).join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PRIVATE,
            "--wallet-encryption",
            "passphrase",
            "--passphrase-fd",
            "0",
        ],
        Some(&secret()),
    );
    assert!(o.status.success(), "{}", text(&o));
    let address = text(&o)
        .lines()
        .find_map(|l| l.strip_prefix("payout address "))
        .map(|a| a.trim().to_string())
        .expect("init prints the address");
    with_spare_ports(&dir.join("node.toml"));
    (dir, address)
}

/// Where a started node's own output is kept, beside the data directory so it
/// is not an entry inside it.
///
/// `Stdio::null()` THREW AWAY THE ONE THING WORTH HAVING. When a started node
/// did not answer, the fixture reported only that nothing answered, and the
/// node's own explanation -- the reason it refused, or where it stopped -- had
/// been discarded at spawn. The 2026-12-25 and 2026-12-26 runs both ended in a
/// guess for exactly that reason.
#[cfg(unix)]
fn node_log(dir: &Path, which: &str) -> PathBuf {
    dir.parent()
        .unwrap_or(dir)
        .join(format!("node.{which}.log"))
}

/// What a started node said, for a failure message.
#[cfg(unix)]
fn node_said(dir: &Path) -> String {
    let mut s = String::new();
    for which in ["out", "err"] {
        let p = node_log(dir, which);
        let body = std::fs::read_to_string(&p).unwrap_or_default();
        s.push_str(&format!(
            "\n--- node.{which}.log ({}) ---\n{}",
            p.display(),
            if body.trim().is_empty() {
                "(empty)".to_string()
            } else {
                body
            }
        ));
    }
    s
}

/// Start a mining node on `dir`, its passphrase on stdin, keeping its output.
#[cfg(unix)]
fn start_mining(dir: &Path) -> Child {
    let out = std::fs::File::create(node_log(dir, "out")).expect("node.out.log");
    let err = std::fs::File::create(node_log(dir, "err")).expect("node.err.log");
    let mut child = Command::new(NODE)
        .args(["start", "--dir", d(dir), "--mine", "--passphrase-fd", "0"])
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("start veltris-node");
    // A node that refuses before reading stdin closes the pipe; that is its
    // answer, and `node_said` will carry it. Writing must not panic over it.
    let _ = child.stdin.take().unwrap().write_all(&secret());
    child
}

/// Run the node once so the chain stores exist, then stop it.
///
/// `init` CREATES A WALLET AND A CONFIGURATION, NOT A CHAIN. Creating the
/// chain stores is itself initialisation, and `status` is read-only, so since
/// `dd2d0d8` (2026-12-12) it refuses rather than create them -- naming the
/// directory and saying to run `start`. That refusal is correct and is kept:
/// a read-only command that silently initialised a data directory would be
/// the defect. What was wrong was this fixture, written on 2026-10-05 against
/// the earlier behaviour and never reconciled, because it is `#[cfg(unix)]`
/// and the suite did not compile on Linux until 2026-12-23.
///
/// So the fixture performs the supported sequence -- `init`, then one `start`
/// -- instead of expecting a read-only command to do what it must not.
/// `status` succeeding is the condition waited for, rather than a path
/// appearing, because answering is the contract the test goes on to use.
/// Stopping by `kill` is this suite's established way to end a node
/// (`econ_node_send`, `multihost_*`, `process_lock_lifetime`, and this file
/// at the end of the test below all do it).
#[cfg(unix)]
fn create_chain(dir: &Path) {
    let mut child = Command::new(NODE)
        .args(["start", "--dir", d(dir), "--passphrase-fd", "0"])
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdin(Stdio::piped())
        .stdout(Stdio::from(
            std::fs::File::create(node_log(dir, "init.out")).expect("log"),
        ))
        .stderr(Stdio::from(
            std::fs::File::create(node_log(dir, "init.err")).expect("log"),
        ))
        .spawn()
        .expect("start veltris-node");
    let _ = child.stdin.take().unwrap().write_all(&secret());
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let o = run(&["status", "--dir", d(dir)], None);
        if o.status.success() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the node never answered `status`, so the chain stores were never \
             created.\n--- the last `status` said ---\n{}\n\
             --- node.init.out.log ---\n{}\n--- node.init.err.log ---\n{}",
            text(&o),
            std::fs::read_to_string(node_log(dir, "init.out")).unwrap_or_default(),
            std::fs::read_to_string(node_log(dir, "init.err")).unwrap_or_default(),
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn field(output: &str, name: &str) -> Option<String> {
    output
        .lines()
        .find_map(|l| l.strip_prefix(name))
        .map(|v| v.trim().to_string())
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn status_and_address_are_answered_by_the_running_node_without_a_passphrase() {
    let (dir, address) = encrypted("running");
    create_chain(&dir);

    // Stopped: the passphrase opens it, as before.
    let o = run(
        &["status", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(&secret()),
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(field(&text(&o), "height").as_deref(), Some("0"));
    assert!(text(&o).contains("wallet     0 confirmed / 0 available (stardust)"));
    // Stopped, with no passphrase source: refused, nothing opened.
    let o = run(&["status", "--dir", d(&dir)], None);
    assert!(!o.status.success(), "{}", text(&o));

    let mut node = start_mining(&dir);
    let deadline = Instant::now() + Duration::from_secs(90);
    let answer = loop {
        let o = run(&["status", "--dir", d(&dir)], None);
        let t = text(&o);
        if o.status.success()
            && field(&t, "height")
                .and_then(|h| h.parse::<u64>().ok())
                .is_some_and(|h| h >= 2)
        {
            break t;
        }
        assert!(
            Instant::now() < deadline,
            "no answer from the running node.\n\
             --- the last `status` said ---\n{t}{}\n\
             --- node process still alive: {:?} ---",
            node_said(&dir),
            node.try_wait()
        );
        std::thread::sleep(Duration::from_millis(300));
    };
    // The balance of an encrypted wallet, while it runs, with no passphrase.
    let wallet = field(&answer, "wallet").expect("a wallet line");
    let confirmed: u64 = wallet.split_whitespace().next().unwrap().parse().unwrap();
    assert!(confirmed >= 2 * 100 * 100_000_000, "{answer}");
    // THE NETWORK THIS FIXTURE ASKED FOR, which `encrypted` now names rather
    // than inherits. I had changed this to `PUBLIC` to match what `init` writes
    // by default since Decision 1; that made the assertion agree with the
    // binary and the test still failed, because the mismatch was never about
    // the name. It was about the cost of the network behind it -- see
    // `encrypted` for the measured difference and why height 2 in 90 seconds
    // cannot be reached on the public testnet in a debug binary.
    assert_eq!(
        field(&answer, "network").as_deref(),
        Some(PRIVATE),
        "this fixture names its network; nothing should be overriding it: {answer}"
    );

    let o = run(&["address", "--dir", d(&dir)], None);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);
    // A passphrase source given anyway is not read, and says so.
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(&secret()),
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("the passphrase was not read"),
        "{}",
        text(&o)
    );

    for t in [&answer, &text(&o)] {
        assert!(!t.contains(SECRET), "the passphrase leaked");
        assert!(!t.contains("Restore wallet.vwlt"), "{t}");
    }
    // EVERY QUERY CLEANED UP AFTER ITSELF -- IN THE DIRECTORY THE BUILD
    // ACTUALLY USES. This read `dir.join("query")` and unwrapped it, which on
    // Linux panicked with NotFound once the test got far enough to reach it.
    // `query` is `LEGACY_QUERY_DIR`, documented as "the query directory this
    // build will NEVER READ OR WRITE": a pre-cycle-15 `query` inherits its
    // parent's permissions and so can never be shown to be private, which is
    // why this build makes its own, "protected from the instant it exists".
    // The live one is `QUERY_DIR`, `query.v2`.
    //
    // So the assertion was pointed at the one directory where cleanup cannot
    // mean anything, and had it ever found that directory it would have passed
    // for the wrong reason -- nothing writes there, so it is empty by
    // construction. Both halves are now checked, and the second is the one with
    // teeth: a `query` appearing would be a legacy object for an operator to
    // inspect, not a tidy queue.
    let left = match std::fs::read_dir(dir.join("query.v2")) {
        // Absent means nothing was left behind, which is the property.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
        Err(e) => panic!("query.v2 is present but unreadable: {e}"),
        Ok(entries) => entries.count(),
    };
    assert_eq!(left, 0, "query files left behind in query.v2");
    assert!(
        !dir.join("query").exists(),
        "this build never reads or writes the cycle-15 `query` namespace, so \
         nothing of ours should have created it"
    );

    let _ = node.kill();
    let _ = node.wait();

    // Stopped again: the ordinary path, which needs the passphrase.
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(&secret()),
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);
}

/// THE NEGATIVE CONTROL FOR `create_chain`, AND FOR THE REFUSAL ITSELF.
///
/// The fixture above was corrected by starting the node. A correction made by
/// adding a step is only safe if the step was the missing one, so this pins
/// the behaviour the step exists for: on an initialised directory with no
/// chain, a READ-ONLY COMMAND REFUSES AND CREATES NOTHING.
///
/// Both arms matter. Without the second, a build in which `status` had quietly
/// started creating chain stores again would pass the test above and nothing
/// would notice; without the first, a build in which `status` refused for some
/// unrelated reason would look the same.
#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn a_read_only_command_refuses_an_absent_chain_and_creates_nothing() {
    let (dir, _address) = encrypted("readonly_chain");
    let chain = dir.join("chain");
    assert!(
        !chain.exists(),
        "PRECONDITION: `init` must not have created chain stores, or this \
         control measures nothing"
    );
    let before = listing(&dir);

    // 1. Refused, with the passphrase supplied -- so the refusal is about the
    //    chain and not about credentials.
    let o = run(
        &["status", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(&secret()),
    );
    let t = text(&o);
    assert!(!o.status.success(), "a read-only command answered: {t}");
    assert!(
        t.contains("does not change anything") && t.contains("initialisation"),
        "the refusal must say why it refused: {t}"
    );
    assert!(
        t.contains("veltris-node start"),
        "the refusal must name the supported way forward: {t}"
    );

    // 2. AND IT CREATED NOTHING. Not the chain, and not anything else.
    assert!(!chain.exists(), "`status` created {}", chain.display());
    assert_eq!(
        listing(&dir),
        before,
        "a refused read-only command wrote into the data directory"
    );

    // 3. The same command answers once the supported sequence has been run,
    //    so the refusal was the chain's absence and nothing else.
    create_chain(&dir);
    let o = run(
        &["status", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(&secret()),
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(field(&text(&o), "height").as_deref(), Some("0"));
}

/// Every entry in a directory, sorted.
#[cfg(unix)]
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read the node directory")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// PRESERVED AS THE HISTORICAL RECORD OF THE PRE-RESTORATION STATE.
///
/// Every assertion here was true and is now false, because Decision 1 restored
/// the five historically launched public-testnet constants -- including
/// `LAUNCH_LOCKED = false`. This test is what "the public testnet is not
/// available in this build" looked like when encoded as behaviour:
///
///   * `init --network veltris-public-testnet-1` had to FAIL and create
///     nothing, naming "genesis ceremony";
///   * `genesis --network veltris-public-testnet-1` had to fail the same way;
///   * and the build's DEFAULT network had to remain the private testnet.
///
/// It is kept verbatim rather than edited, because its text is the evidence of
/// what the build used to refuse. Rewriting it in place would erase the record
/// that the behaviour changed, and would leave no way to see that the change
/// was the intended effect of a restoration rather than a regression.
///
/// `the_public_testnet_is_available_and_is_now_the_default` below asserts the
/// state that replaced it, and `the_mainnet_is_still_refused_until_its_own_
/// ceremony` asserts the part that did NOT change -- which is the part that
/// matters, since the restoration must not have opened the mainnet too.
#[test]
#[ignore = "pre-Decision-1 record; superseded by the two tests below"]
fn historical_the_public_testnet_is_refused_until_its_genesis_ceremony() {
    let dir = scratch("public").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PUBLIC,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(!o.status.success(), "{}", text(&o));
    assert!(text(&o).contains(PUBLIC), "{}", text(&o));
    assert!(text(&o).contains("genesis ceremony"), "{}", text(&o));
    assert!(!dir.exists(), "nothing created");

    let o = run(&["genesis", "--network", PUBLIC], None);
    assert!(!o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("genesis ceremony"), "{}", text(&o));

    // Until then, the default stays the private testnet, unchanged.
    let o = run(&["version"], None);
    assert!(o.status.success());
    assert!(
        text(&o).contains("network veltris-private-testnet-1"),
        "{}",
        text(&o)
    );
    let o = run(&["genesis"], None);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("network    veltris-private-testnet-1"));
    assert!(text(&o).contains("pow limit  2^250"));
    assert!(text(&o).contains("target     2^248"));
}

/// THE PUBLIC TESTNET IS AVAILABLE, AND IS NOW WHAT A BARE `init` CHOOSES.
///
/// The restoration's visible effect, asserted directly. The second half is the
/// part that surprised this cycle and broke eight integration tests:
/// `NetworkProfile::default_for_init` switches to the public testnet once the
/// build carries the launch values, so `init` with no `--network` no longer
/// produces a private-testnet directory. That is by design -- see the doc
/// comment on `requested_profile` -- and a test that depends on the network
/// must name it.
#[test]
fn the_public_testnet_is_available_and_is_now_the_default() {
    // Named explicitly: it initializes, where it used to refuse.
    let dir = scratch("public_open").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PUBLIC,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    let written = std::fs::read_to_string(dir.join("node.toml")).unwrap();
    assert!(written.contains(PUBLIC), "{written}");

    // `genesis` reports it instead of refusing it, and reports the launched
    // values -- the same ones the sealed 2026-11-04 transcript carries.
    let o = run(&["genesis", "--network", PUBLIC], None);
    assert!(o.status.success(), "{}", text(&o));
    let g = text(&o);
    assert!(g.contains(PUBLIC), "{g}");
    assert!(
        g.contains("005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab"),
        "the launched genesis hash should be reported: {g}"
    );

    // AND THE DEFAULT MOVED. This is the consequence to be explicit about.
    let dir2 = scratch("public_default").join("node");
    let o = run(
        &["init", "--dir", d(&dir2), "--wallet-encryption", "none"],
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    let bare = std::fs::read_to_string(dir2.join("node.toml")).unwrap();
    assert!(
        bare.contains(PUBLIC),
        "a bare `init` should now choose the public testnet: {bare}"
    );
}

/// WHAT THE RESTORATION DID *NOT* OPEN.
///
/// The negative control for Decision 1. Restoring the public testnet's launch
/// values must not have made the mainnet available, and must not have bypassed
/// the Decision 2 ceremony gate. If either of those moved, the restoration was
/// wider than it was authorized to be.
#[test]
fn the_mainnet_is_still_refused_until_its_own_ceremony() {
    let dir = scratch("mainnet_closed").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            "veltris-mainnet",
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(
        !o.status.success(),
        "THE MAINNET IS OPEN. Decision 1 restored the public testnet only: {}",
        text(&o)
    );
    assert!(!dir.exists(), "nothing created");

    // And the private testnet is still there, still serving, still itself --
    // it was the default before and must remain selectable by name.
    let o = run(&["genesis", "--network", "veltris-private-testnet-1"], None);
    assert!(o.status.success(), "{}", text(&o));
    let g = text(&o);
    assert!(g.contains("veltris-private-testnet-1"), "{g}");
    assert!(g.contains("pow limit  2^250"), "{g}");
    assert!(g.contains("target     2^248"), "{g}");
}

/// SQ801: what `export-static` writes is safe to publish, asserted against the
/// real files the real binary produces.
///
/// The point of this command is that its output can be put on a public static
/// host, so the thing worth testing is not that it runs but what it does NOT
/// contain. Four things, each for its own reason:
///
///   * the wallet, because a chain's height is public and its operator's
///     holdings are not;
///   * the payout address, for the same reason;
///   * peers and ports, because they describe the operator's network rather
///     than the chain;
///   * any path on this machine, because a path discloses a username.
///
/// An export that slowly acquired one of these would look exactly like this
/// one from the outside, which is why they are asserted rather than reviewed.
/// Also asserted: that the page claims to be a snapshot rather than a live
/// view, and that it fetches nothing -- a published page that called back to
/// the operator's node would undo the whole arrangement.
#[test]
fn sq801_the_static_export_carries_nothing_of_the_operators_computer() {
    let dir = scratch("sq801");
    std::fs::create_dir_all(&dir).expect("scratch");

    // Unencrypted and on the development network on purpose: no passphrase
    // source is needed, so this runs on Windows too (OPEN-6), and 256 KiB /
    // 4,096 iterations mines in seconds instead of 48.9 ms a hash.
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PRIVATE,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(o.status.success(), "init: {}", text(&o));
    let address = text(&run(&["address", "--dir", d(&dir)], None))
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .expect("an address")
        .to_string();
    assert!(address.len() > 20, "the address to look for: {address:?}");

    with_spare_ports(&dir.join("node.toml"));
    let o = run(
        &["start", "--dir", d(&dir), "--mine", "--blocks", "3"],
        None,
    );
    assert!(o.status.success(), "mining three blocks: {}", text(&o));

    let site = dir.join("site");
    let o = run(
        &["export-static", "--dir", d(&dir), "--out", d(&site)],
        None,
    );
    assert!(o.status.success(), "export-static: {}", text(&o));

    let json = std::fs::read_to_string(site.join("chain.json")).expect("chain.json");
    let html = std::fs::read_to_string(site.join("index.html")).expect("index.html");

    // It is a real export of a real chain, not an empty shell -- otherwise the
    // absence assertions below would all pass on two empty files.
    assert!(
        json.contains("\"height\": 3"),
        "the height is in it:\n{json}"
    );
    assert!(
        json.contains("\"issuance_stardust\": 30000000000"),
        "three blocks at 100 VLTR:\n{json}"
    );
    assert!(html.contains("most recent blocks"), "the table is there");

    let dir_text = dir.display().to_string();
    for (what, needle) in [
        ("the payout address", address.as_str()),
        ("a path on this machine", dir_text.as_str()),
        ("the wallet balance line", "confirmed"),
        ("a peer list", "peers"),
        ("a listening port", "p2p_port"),
    ] {
        assert!(
            !json.contains(needle),
            "chain.json must not carry {what} ({needle:?}):\n{json}"
        );
        assert!(
            !html.contains(needle),
            "index.html must not carry {what} ({needle:?})"
        );
    }

    // It must never present itself as live.
    assert!(json.contains("\"live\": false"), "chain.json:\n{json}");
    assert!(json.contains("\"taken_at_utc\""), "chain.json:\n{json}");
    assert!(
        html.contains("This is a snapshot, not a live view."),
        "index.html must say so, and before anything else"
    );

    // And it must fetch nothing: no scripts, no external anything.
    for forbidden in ["<script", "http://", "https://", "@import", "fetch("] {
        assert!(
            !html.contains(forbidden),
            "the published page must not contain {forbidden:?}: it would reach \
             outside the file a reader was served"
        );
    }

    // ---- what a reader has to be able to learn from it ------------------------
    //
    // A snapshot that is safe to publish but does not say what it is would still
    // be useless, so the absences above are only half of it.

    // Supply, so "is 30000000000 a lot" has an answer on the page itself.
    assert!(
        json.contains("\"max_supply_vltr\": \"40000000\""),
        "the maximum supply belongs in the snapshot:\n{json}"
    );
    // THE PUBLISHED FIGURES MUST ADD UP TO EACH OTHER. The snapshot states a
    // maximum supply, a starting reward, a halving interval and a final
    // subsidy height; a reader who multiplies them out must arrive at the
    // maximum supply the snapshot itself printed. They did not, before this:
    // 100 VLTR halving every 210,000 blocks with no stated end sums to
    // 42,000,000, so the page published a cap of 40,000,000 next to figures
    // implying 42,000,000, and the reader had no way to see which was wrong.
    // Summed here from the exported numbers -- not from the constants -- so
    // this measures what a visitor can actually derive.
    assert!(
        json.contains("\"final_subsidy_height\": 940000"),
        "without the cutoff the schedule does not reach the stated cap:\n{json}"
    );
    {
        let reward0: u64 = 100;
        let interval: u64 = 210_000;
        let last: u64 = 940_000;
        let mut total: u64 = 0;
        let mut height: u64 = 1;
        while height <= last {
            let era = (height - 1) / interval;
            // Stardust, so era 4's 6.25 VLTR is exact rather than rounded.
            total += (reward0 * 100_000_000) >> era;
            height += 1;
        }
        assert_eq!(
            total, 4_000_000_000_000_000,
            "the published emission schedule sums to {total} Stardust, not the \
             max_supply_stardust the same snapshot prints"
        );
    }
    assert!(
        json.contains("\"halving_interval_blocks\": 210000"),
        "the emission schedule belongs in the snapshot:\n{json}"
    );
    assert!(
        html.contains("maximum supply") && html.contains("halving every"),
        "the page must state the supply and emission too"
    );

    // THE IMPORTANT ONE, and this fixture happens to contain both halves of it.
    //
    // Three blocks were mined, so their bodies are here and each must report a
    // real count. The GENESIS BODY IS NOT STORED -- measured, not assumed: this
    // assertion was first written the other way round and the export proved it
    // wrong -- and for that row the honest answer is "not stored", NOT zero. A
    // snapshot that printed 0 there would be stating that a block is empty when
    // the truth is that this node cannot see inside it, and the two are not the
    // same claim.
    assert!(
        json.contains("\"body_stored\": true") && json.contains("\"transactions\": 1"),
        "each mined block's coinbase must be counted:\n{json}"
    );
    assert!(
        json.contains("\"body_stored\": false") && json.contains("\"transactions\": null"),
        "the block whose body is absent must report null, never a count:\n{json}"
    );
    assert!(
        !json.contains("\"body_stored\": false, \"transactions\": 0"),
        "an absent body must never be reported as an empty block:\n{json}"
    );
    assert!(
        html.contains("coinbase only"),
        "the page must distinguish a coinbase from a payment"
    );
    assert!(
        html.contains("body not stored here"),
        "and must say so plainly where it cannot see inside a block"
    );

    // Which chain this is, DERIVED rather than assumed. This fixture is on the
    // private network, so a snapshot calling itself the public testnet would be
    // a false statement about the reader's own chain -- which is what it said
    // before this assertion existed, because the label was hardcoded.
    assert!(
        json.contains("\"kind\": \"a private or development network, not the public testnet\""),
        "this fixture is NOT the public testnet and must not claim to be:\n{json}"
    );
    assert!(!html.contains("the public test network"), "nor on the page");

    // And that mainnet is not launched, with the reason read from the profile.
    assert!(
        json.contains("\"mainnet\": {\"launched\": false, \"genesis\": null"),
        "mainnet is not launched and its genesis is unset:\n{json}"
    );
    assert!(
        html.contains("not launched"),
        "the page must say mainnet is not launched"
    );
}

/// `genesis` answers about the network the directory is on, not a default.
///
/// IT USED TO IGNORE `--dir` ENTIRELY. `requested_profile` reads `--network`
/// and otherwise returns `default_for_init()`, so `genesis --dir <a private
/// testnet directory>` printed the **public** testnet's magic, timestamp,
/// nonce, hash and proof-of-work parameters. Someone checking "is my node on
/// the chain I think it is" -- which is what this command is for -- was handed
/// a confident answer about a different network, and the hash is exactly the
/// value they would have been comparing against.
#[test]
fn sq802_genesis_answers_about_the_directory_it_is_given() {
    let dir = scratch("sq802");
    let init = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PRIVATE,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(init.status.success(), "init: {}", text(&init));

    let field = |out: &str, key: &str| -> String {
        out.lines()
            .find_map(|l| {
                let mut it = l.split_whitespace();
                (it.next()? == key).then(|| it.collect::<Vec<_>>().join(" "))
            })
            .unwrap_or_else(|| panic!("no `{key}` line in:\n{out}"))
    };

    // The directory is on the private testnet, so that is what it reports.
    let by_dir = run(&["genesis", "--dir", d(&dir)], None);
    assert!(by_dir.status.success(), "{}", text(&by_dir));
    let by_dir = text(&by_dir);
    assert_eq!(field(&by_dir, "network"), PRIVATE);

    // The public testnet's genesis, for comparison. These two MUST differ, or
    // the assertion above would pass even with the old behaviour.
    let public = run(&["genesis", "--network", "veltris-public-testnet-1"], None);
    assert!(public.status.success(), "{}", text(&public));
    let public = text(&public);
    assert_eq!(field(&public, "network"), "veltris-public-testnet-1");
    assert_ne!(
        field(&by_dir, "hash"),
        field(&public, "hash"),
        "the two networks must have different genesis hashes for this test to mean anything"
    );
    assert_ne!(field(&by_dir, "magic"), field(&public, "magic"));

    // An explicit --network still wins when it is the only thing given, so
    // asking about a network you are not on keeps working.
    let elsewhere = run(&["genesis", "--network", PRIVATE], None);
    assert!(elsewhere.status.success(), "{}", text(&elsewhere));
    assert_eq!(field(&text(&elsewhere), "hash"), field(&by_dir, "hash"));

    // Both, disagreeing, is reported rather than silently resolved: whichever
    // way it were resolved, half the askers would get the other answer.
    let both = run(
        &[
            "genesis",
            "--dir",
            d(&dir),
            "--network",
            "veltris-public-testnet-1",
        ],
        None,
    );
    assert!(!both.status.success(), "{}", text(&both));
    let both = text(&both);
    assert!(both.contains("Drop one of them"), "{both}");
    assert!(both.contains(PRIVATE), "{both}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// An explicit `same-account` on a participant network is REFUSED, not downgraded.
///
/// NOTHING IN `tests/` ASSERTED THIS BEFORE. It is the boundary cycle 19
/// priority 2 put in -- "reject unsupported trusted-account configurations
/// rather than silently falling back" -- and it was carried only by unit tests
/// and by `econ_node_send_encrypted`, which is `#![cfg(unix)]` and was asking
/// the wrong network to sign in the first place. So at the binary level, on
/// Windows, the boundary was untested, and correcting that fixture could have
/// removed it with no integration test noticing.
///
/// `same-account` is not authentication: a process running as the same account
/// opens this one with `PROCESS_ALL_ACCESS`, so accepting it on a participant
/// network is accepting none. Hence refused rather than reinterpreted -- a
/// configuration that is silently reinterpreted is one an operator still
/// believes is in force.
///
/// SCOPE, STATED SO IT IS NOT MISREAD: this asserts the CONFIGURATION half, on
/// both platforms, and needs no running node. The other half -- a running node
/// on a participant network with `signing` unset refusing an actual `send` --
/// needs a live node and is asserted by
/// `a_participant_network_refuses_to_sign_a_real_send` in
/// `tests/econ_node_send_encrypted.rs`. `send` checks that the node is running
/// BEFORE it reaches the signing decision, so a stopped node answers "the node
/// is not running" and cannot demonstrate this at all.
#[test]
fn sq805_an_explicit_same_account_is_refused_on_a_participant_network() {
    let dir = scratch("sq805");
    let init = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            "veltris-public-testnet-1",
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(init.status.success(), "init: {}", text(&init));

    let toml = dir.join("node.toml");
    let before = std::fs::read_to_string(&toml).unwrap();
    assert!(
        before.contains("veltris-public-testnet-1"),
        "the fixture must be on a PARTICIPANT network for this to mean anything, \
         otherwise it asserts the development network's rule: {before}"
    );

    // It must be ACCEPTED as written on the development network, or this test
    // would pass just as well against a build that refuses the key everywhere
    // -- which would be a different behaviour from the one being asserted.
    let devdir = scratch("sq805-dev");
    let dev_init = run(
        &[
            "init",
            "--dir",
            d(&devdir),
            "--network",
            PRIVATE,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(dev_init.status.success(), "dev init: {}", text(&dev_init));
    let dev_toml = devdir.join("node.toml");
    let mut dev_cfg = std::fs::read_to_string(&dev_toml).unwrap();
    // `[wallet]` is already a table in a generated node.toml (it carries
    // `encryption`), so a second header would be invalid TOML. The key goes
    // INSIDE the table that is there.
    assert!(
        dev_cfg.contains("[wallet]"),
        "the generated config is expected to already have a [wallet] table: {dev_cfg}"
    );
    dev_cfg.push_str("signing = \"same-account\"\n");
    std::fs::write(&dev_toml, &dev_cfg).unwrap();
    let dev_check = run(&["check", "--dir", d(&devdir)], None);
    assert!(
        dev_check.status.success(),
        "the development network must ACCEPT same-account, or this test proves \
         nothing about participant networks specifically: {}",
        text(&dev_check)
    );

    // The participant network must refuse the same line.
    let mut cfg = before.clone();
    cfg.push_str("signing = \"same-account\"\n");
    std::fs::write(&toml, &cfg).unwrap();
    let check = run(&["check", "--dir", d(&dir)], None);
    assert!(
        !check.status.success(),
        "an explicit same-account on a participant network must be refused: {}",
        text(&check)
    );
    let said = text(&check);
    assert!(
        said.to_ascii_lowercase().contains("same-account"),
        "the refusal must name the setting it is refusing: {said}"
    );
    // REFUSED, NOT DOWNGRADED.
    assert!(
        !said.contains("ignoring") && !said.contains("falling back"),
        "a refusal must not read as a fallback: {said}"
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&devdir);
}

/// A RUNNING node on a participant network refuses a real `send`.
///
/// The other half of the boundary. `sq805` asserts the CONFIGURATION is
/// refused; this asserts that a node which started perfectly well, with
/// `signing` simply unset, still will not sign -- which is what
/// `default_when_unset` returning `Disabled` off the development network is
/// supposed to mean in practice.
///
/// WHY THIS CAN BE ASSERTED WITHOUT ANY COINS, AND WHY THAT MATTERS. The
/// refusal is reached BEFORE the balance is considered, so an empty wallet is
/// enough. That is not a convenience: it is the property the message claims --
/// "THE WALLET WAS NOT USED -- no key was read, no passphrase was wanted,
/// nothing was decrypted". A node that checked the balance first would have had
/// to open the wallet to refuse, and on an encrypted wallet it would have had
/// to ask for the passphrase before telling the operator it was never going to
/// sign. Measured on 2026-12-26: a running public-testnet node with a
/// freshly-initialised empty wallet answers with the signing refusal and exit
/// 1, not with "insufficient funds".
///
/// It also means this needs no premine, so it runs on the PUBLIC testnet --
/// the participant network -- and on both platforms, rather than being confined
/// to the `#![cfg(unix)]` suite where this boundary used to live untested.
#[test]
fn sq806_a_running_participant_node_refuses_to_sign_a_real_send() {
    let dir = scratch("sq806");
    let init = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PUBLIC,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(init.status.success(), "init: {}", text(&init));
    with_spare_ports(&dir.join("node.toml"));

    // Somewhere to send to, on this network.
    let peer = scratch("sq806-peer");
    let peer_init = run(
        &[
            "init",
            "--dir",
            d(&peer),
            "--network",
            PUBLIC,
            "--wallet-encryption",
            "none",
        ],
        None,
    );
    assert!(
        peer_init.status.success(),
        "peer init: {}",
        text(&peer_init)
    );
    let addr = run(&["address", "--dir", d(&peer)], None);
    assert!(addr.status.success(), "address: {}", text(&addr));
    let to = text(&addr).trim().to_string();

    // Logs INSIDE this test's own directory, not via `node_log`, which puts
    // them in the shared temp parent under one fixed name -- two tests running
    // at once would write to the same file.
    let out_path = dir.join("node.out.log");
    let err_path = dir.join("node.err.log");
    let out = std::fs::File::create(&out_path).expect("node.out.log");
    let err = std::fs::File::create(&err_path).expect("node.err.log");
    let mut child = Command::new(NODE)
        .args(["start", "--dir", d(&dir)])
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("start veltris-node");

    // Wait for the node to be up, by asking the question this test is about
    // and accepting ONLY "not running" as a reason to wait again. Any other
    // refusal is the answer, and a success is a failure of the boundary.
    let deadline = Instant::now() + Duration::from_secs(90);
    let said = loop {
        let send = run(
            &["send", "--dir", d(&dir), "--to", &to, "--amount", "1"],
            None,
        );
        let msg = text(&send);
        assert!(
            !send.status.success(),
            "a participant network signed a transaction with `signing` unset: {msg}"
        );
        if !msg.contains("the node is not running") {
            break msg;
        }
        assert!(
            Instant::now() < deadline,
            "the node never came up: {msg}\nout: {}\nerr: {}",
            std::fs::read_to_string(&out_path).unwrap_or_default(),
            std::fs::read_to_string(&err_path).unwrap_or_default()
        );
        std::thread::sleep(Duration::from_millis(500));
    };

    assert!(
        said.contains("signs nothing for anyone"),
        "the documented refusal is what a participant must see: {said}"
    );
    // The claim the message makes about itself, which is the reason it is safe
    // to reach this refusal with an encrypted wallet and no passphrase.
    assert!(
        said.contains("THE WALLET WAS NOT USED"),
        "the refusal must state that no key was read: {said}"
    );
    // Reached before the balance, not after.
    assert!(
        !said.to_ascii_lowercase().contains("insufficient"),
        "the signing refusal must precede any balance check: {said}"
    );

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&peer);
}
