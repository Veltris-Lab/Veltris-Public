//! `veltris-node` and wallet passphrase input (M-13 Stage 4), driven through
//! the real binary with synthetic passphrases only.
//!
//! The passphrase comes from exactly one source — `--passphrase-fd`, the
//! systemd credential, or a terminal prompt — is refused where the wallet is
//! not encrypted, and never appears on the command line or in output.
// The encrypted-wallet helpers serve only the Unix tests (OPEN-6).
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const SECRET: &str = "synthetic-cli-passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("vltr_wcred_{tag}_{}_{nanos}", std::process::id()));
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

/// Run with stdin closed (`input` None) or piped `input`, and an optional
/// `$CREDENTIALS_DIRECTORY`; never inherits one.
fn run(args: &[&str], input: Option<&[u8]>, creds: Option<&Path>) -> Output {
    let mut c = Command::new(NODE);
    c.args(args).env_remove("CREDENTIALS_DIRECTORY");
    if let Some(dir) = creds {
        c.env("CREDENTIALS_DIRECTORY", dir);
    }
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    match input {
        None => {
            c.stdin(Stdio::null());
            c.output().expect("run veltris-node")
        }
        Some(bytes) => {
            c.stdin(Stdio::piped());
            let mut child = c.spawn().expect("spawn veltris-node");
            // The child may refuse without reading; a broken pipe is fine.
            let _ = child.stdin.take().unwrap().write_all(bytes);
            child.wait_with_output().expect("wait veltris-node")
        }
    }
}

/// A spare loopback port: bound, read, released.
fn spare_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Run the node once so the chain stores exist, then stop it.
///
/// `init` CREATES A WALLET AND A CONFIGURATION, NOT A CHAIN. Creating the
/// chain stores is initialisation, and `status` is read-only, so since
/// `dd2d0d8` (2026-12-12) it refuses rather than create them. That refusal is
/// correct and is kept; what was stale was this fixture, written on
/// 2026-10-05 and never reconciled because the suite is `#[cfg(unix)]` and
/// did not compile on Linux until 2026-12-23.
///
/// The ports are replaced first. `init` writes the public testnet's fixed
/// 29444/29445/29446, and `cargo test` runs this binary's tests on threads of
/// ONE process, so two directories started on those defaults would collide.
fn create_chain(dir: &Path, passphrase: Option<&[u8]>) {
    const KEYS: [&str; 3] = ["p2p_port", "relay_port", "observe_port"];
    let path = dir.join("node.toml");
    let toml = std::fs::read_to_string(&path).expect("read node.toml");
    let mut patched = 0usize;
    let out: Vec<String> = toml
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            match KEYS.iter().find(|k| {
                trimmed
                    .strip_prefix(**k)
                    .is_some_and(|rest| rest.trim_start().starts_with('='))
            }) {
                Some(k) => {
                    patched += 1;
                    format!("{k} = {}", spare_port())
                }
                None => line.to_string(),
            }
        })
        .collect();
    assert_eq!(
        patched,
        KEYS.len(),
        "node.toml named {patched} of {} listeners, so this node would keep a \
         default port and collide with another test",
        KEYS.len()
    );
    std::fs::write(&path, out.join("\n") + "\n").expect("write node.toml");

    let mut args = vec!["start", "--dir", d(dir)];
    if passphrase.is_some() {
        args.extend(["--passphrase-fd", "0"]);
    }
    let mut c = Command::new(NODE);
    c.args(&args)
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c.stdin(if passphrase.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = c.spawn().expect("start veltris-node");
    if let Some(bytes) = passphrase {
        let _ = child.stdin.take().unwrap().write_all(bytes);
    }
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        if run(&["status", "--dir", d(dir)], None, None)
            .status
            .success()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the node never answered `status`, so the chain stores were never created"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A new encrypted directory, created through `--passphrase-fd 0`.
fn encrypted(tag: &str) -> (PathBuf, String) {
    let dir = scratch(tag).join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--wallet-encryption",
            "passphrase",
            "--passphrase-fd",
            "0",
        ],
        Some(format!("{SECRET}\n").as_bytes()),
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    assert!(t.contains("wallet         encryption passphrase"), "{t}");
    assert!(!t.contains(SECRET));
    let address = t
        .lines()
        .find_map(|l| l.strip_prefix("payout address "))
        .unwrap()
        .trim()
        .to_string();
    (dir, address)
}

fn plaintext(tag: &str) -> PathBuf {
    let dir = scratch(tag).join("node");
    let o = run(
        &["init", "--dir", d(&dir), "--wallet-encryption", "none"],
        None,
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    dir
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn init_passphrase_creates_an_encrypted_wallet_and_it_unlocks_once_per_command() {
    let (dir, address) = encrypted("roundtrip");
    // The supported sequence: `init`, then one `start`, before a read-only
    // command is asked about the chain. Before the wallet bytes are read, so
    // the "unchanged" assertion at the end compares against a directory that
    // has already been started once.
    create_chain(&dir, Some(format!("{SECRET}\n").as_bytes()));
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    assert!(!wallet.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
    let toml = std::fs::read_to_string(dir.join("node.toml")).unwrap();
    assert!(toml.contains("encryption = \"passphrase\""));
    assert!(!toml.contains(SECRET));

    // `address` with the passphrase on stdin: one line, the same address.
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);

    // `status` reads the passphrase once and opens the wallet once: the
    // descriptor is consumed by a single read, so a second open would have had
    // nothing to unlock with.
    let o = run(
        &["status", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(format!("{SECRET}\r\n").as_bytes()),
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(!text(&o).contains(SECRET));

    // `check` needs no passphrase and reads none.
    let o = run(&["check", "--dir", d(&dir)], None, None);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("wallet    encryption passphrase"),
        "{}",
        text(&o)
    );
    // `init` again: already set up, unlocked, unchanged.
    let o = run(
        &["init", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("already set up"));
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn an_encrypted_wallet_without_a_passphrase_is_refused_at_once() {
    let (dir, _) = encrypted("missing");
    for cmd in ["address", "status", "start", "init"] {
        let started = Instant::now();
        let o = run(&[cmd, "--dir", d(&dir)], None, None);
        assert!(!o.status.success(), "{cmd}");
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "{cmd} did not fail fast"
        );
        let t = text(&o);
        assert!(t.contains("no passphrase was supplied"), "{cmd}: {t}");
        assert!(o.stdout.is_empty(), "{cmd}: nothing on stdout");
    }
    assert!(
        !dir.join("chain").exists(),
        "refused before the chain was opened"
    );
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn a_wrong_passphrase_is_refused_and_nothing_changes() {
    let (dir, _) = encrypted("wrong");
    // Without this, `status` refuses for the chain's absence BEFORE the wallet
    // is reached, so the test would be measuring the wrong refusal -- and the
    // assertion below, that the message names the wallet, is the whole point.
    create_chain(&dir, Some(format!("{SECRET}\n").as_bytes()));
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    for cmd in ["address", "status"] {
        let o = run(
            &[cmd, "--dir", d(&dir), "--passphrase-fd", "0"],
            Some(b"not the passphrase"),
            None,
        );
        assert!(!o.status.success());
        let t = text(&o);
        assert!(t.contains("did not open the wallet"), "{cmd}: {t}");
        assert!(!t.contains("not the passphrase"));
    }
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn the_systemd_credential_is_a_source_and_its_rules_hold() {
    let (dir, address) = encrypted("systemd");
    let creds = scratch("systemd_creds");
    std::fs::write(
        creds.join("veltris-wallet-passphrase"),
        format!("{SECRET}\n"),
    )
    .unwrap();
    let o = run(&["address", "--dir", d(&dir)], None, Some(&creds));
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);

    // Both the credential and --passphrase-fd: refused, nothing read.
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        Some(&creds),
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("Exactly one source"), "{}", text(&o));

    // The variable set without the file: refused, never a prompt.
    let empty = scratch("systemd_empty");
    let o = run(&["address", "--dir", d(&dir)], None, Some(&empty));
    assert!(!o.status.success());
    assert!(
        text(&o).contains("veltris-wallet-passphrase"),
        "{}",
        text(&o)
    );
    assert!(text(&o).contains("never prompted"), "{}", text(&o));
}

#[test]
fn a_passphrase_for_a_plaintext_wallet_is_refused_unread() {
    let dir = plaintext("plain");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(!o.status.success());
    assert!(
        text(&o).contains("not open an encrypted wallet"),
        "{}",
        text(&o)
    );
    let creds = scratch("plain_creds");
    std::fs::write(creds.join("veltris-wallet-passphrase"), SECRET).unwrap();
    let o = run(&["address", "--dir", d(&dir)], None, Some(&creds));
    assert!(!o.status.success());
    // An empty credentials directory is not a supplied passphrase.
    let empty = scratch("plain_empty");
    let o = run(&["address", "--dir", d(&dir)], None, Some(&empty));
    assert!(o.status.success(), "{}", text(&o));
    // Nor is a new plaintext directory given one.
    let fresh = scratch("plain_fresh").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&fresh),
            "--wallet-encryption",
            "none",
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(!o.status.success());
    assert!(!fresh.exists());
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
}

#[test]
fn a_new_passphrase_must_be_twelve_to_1024_bytes_and_nothing_is_created_otherwise() {
    for bad in [&b"\n"[..], b"eleven byte", &[b'a'; 1025][..]] {
        let dir = scratch("short").join("node");
        let o = run(
            &[
                "init",
                "--dir",
                d(&dir),
                "--wallet-encryption",
                "passphrase",
                "--passphrase-fd",
                "0",
            ],
            Some(bad),
            None,
        );
        assert!(!o.status.success());
        assert!(!dir.exists(), "no directory, node.toml or wallet");
    }
}

#[test]
fn commands_that_do_not_open_the_wallet_refuse_passphrase_options() {
    let dir = plaintext("other");
    for cmd in ["check", "send", "genesis"] {
        let o = run(&[cmd, "--dir", d(&dir), "--passphrase-fd", "0"], None, None);
        assert!(!o.status.success(), "{cmd}");
        assert!(
            text(&o).contains("does not open the wallet"),
            "{cmd}: {}",
            text(&o)
        );
    }
}

#[test]
fn a_passphrase_is_never_taken_or_echoed_from_the_command_line() {
    let dir = plaintext("argv");
    for args in [
        vec!["address", "--dir", d(&dir), "--passphrase", SECRET],
        vec![
            "address",
            "--dir",
            d(&dir),
            &format!("--passphrase={SECRET}"),
        ],
        vec!["address", "--dir", d(&dir), "--passphrase-fd", SECRET],
        vec!["address", "--dir", d(&dir), "--passphrase-fd=3"],
    ] {
        let o = run(&args, None, None);
        assert!(!o.status.success(), "{args:?}");
        assert!(!text(&o).contains(SECRET), "echoed: {}", text(&o));
    }
    let help = text(&run(&["--help"], None, None));
    assert!(help.contains("--passphrase-fd <N>"), "{help}");
}

#[test]
fn a_failed_fresh_encrypted_init_leaves_no_initialised_node() {
    let dir = scratch("failinit").join("node");
    // Something squats on the wallet's temporary save path: creation fails
    // after every policy and credential check has passed.
    std::fs::create_dir_all(dir.join("wallet.vwlt.tmp")).unwrap();
    let o = run(
        &[
            "init",
            "--dir",
            d(&dir),
            "--wallet-encryption",
            "passphrase",
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(!o.status.success());
    assert!(!text(&o).contains(SECRET));
    assert!(!dir.join("node.toml").exists(), "no node.toml");
    assert!(!dir.join("wallet.vwlt").exists(), "no wallet");
    let o = run(&["address", "--dir", d(&dir)], None, None);
    assert!(
        text(&o).contains("has not been initialised"),
        "{}",
        text(&o)
    );
}

/// PRESERVED AS EVIDENCE. Superseded by the two tests below; do not delete.
///
/// This passed until the reviewed plaintext-backup protection landed. It asserts
/// that `wallet encrypt --passphrase-fd 0` is refused with a message naming
/// OPEN-6, the missing Windows passphrase source. The refusal still happens and
/// the wallet is still untouched, but a *different and earlier* protection now
/// fires first: `wallet encrypt` writes a plaintext backup, and on a
/// non-terminal stdin that backup must be acknowledged with
/// `--acknowledge-plaintext-backup`. So the command is refused for a stricter
/// reason than this test demands, and the test fails on the error text while
/// the security property it exists for is intact.
///
/// Kept unedited because it records the pre-protection ordering. Replaced by:
///   * `encryption_without_a_passphrase_source_changes_nothing`, which checks
///     the properties -- refused, bytes unchanged, no backup written, no
///     passphrase echoed -- instead of one specific sentence;
///   * `both_protections_are_independently_load_bearing`, the negative control:
///     satisfying the acknowledgement gate makes the OPEN-6 gate the one that
///     refuses, which is what shows each gate is real and that neither is
///     carrying the other.
#[test]
#[ignore = "pre-plaintext-backup-protection record; superseded by the two tests below"]
fn historical_without_a_passphrase_source_encryption_is_refused_and_nothing_changes() {
    // OPEN-6: Windows has no passphrase source yet. Every command that would
    // need one says so, and leaves the directory as it was.
    let fresh = scratch("open6_init").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&fresh),
            "--wallet-encryption",
            "passphrase",
            "--passphrase-fd",
            "0",
        ],
        Some(format!("{SECRET}\n").as_bytes()),
        None,
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("OPEN-6"), "{}", text(&o));
    assert!(!text(&o).contains(SECRET));
    assert!(!fresh.join("node.toml").exists(), "no node.toml");
    assert!(!fresh.join("wallet.vwlt").exists(), "no wallet");

    let dir = plaintext("open6");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    for args in [
        vec![
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--passphrase-fd",
            "0",
        ],
        vec![
            "wallet",
            "decrypt",
            "--dir",
            d(&dir),
            "--write-plaintext",
            "--passphrase-fd",
            "0",
        ],
    ] {
        let o = run(&args, Some(SECRET.as_bytes()), None);
        assert!(!o.status.success(), "{args:?}");
        let t = text(&o);
        assert!(t.contains("OPEN-6"), "{args:?}: {t}");
        assert!(!t.contains(SECRET));
    }
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert_eq!(std::fs::read(dir.join("node.toml")).unwrap(), toml);
}

/// Without a usable passphrase source, nothing that would encrypt or decrypt a
/// wallet changes anything.
///
/// Asserted as properties rather than messages: the command fails, every byte
/// of the wallet and the config is identical afterwards, no plaintext backup
/// was left behind, and the passphrase never appears in the output. Which of
/// the two protections refuses first is deliberately not asserted here --
/// that is the next test's job -- because a test that pins the ORDER of two
/// independent refusals fails whenever either is strengthened.
///
/// WINDOWS ONLY, AND THE REASON IS THE SUBJECT. "No usable passphrase source"
/// here means `--passphrase-fd 0`, which Windows refuses because OPEN-6 is not
/// implemented. ON LINUX THAT FLAG WORKS, so every command below succeeds and
/// the test fails -- which is exactly what the 2026-12-25 run reported. The
/// premise is a platform gap, not a cross-platform property, so the test is
/// gated to the platform where the premise holds, and
/// `encryption_with_no_passphrase_source_at_all_changes_nothing` asserts the
/// same properties on Unix by supplying no source rather than an unsupported
/// one. Gating it is not weakening it: on Linux it was asserting that a
/// WORKING feature must fail.
#[test]
#[cfg(windows)]
fn encryption_without_a_passphrase_source_changes_nothing() {
    // A fresh encrypted init must leave no directory at all.
    let fresh = scratch("nosource_init").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&fresh),
            "--wallet-encryption",
            "passphrase",
            "--passphrase-fd",
            "0",
        ],
        Some(format!("{SECRET}\n").as_bytes()),
        None,
    );
    assert!(!o.status.success(), "{}", text(&o));
    assert!(!text(&o).contains(SECRET), "the passphrase was echoed");
    assert!(!fresh.join("node.toml").exists(), "no node.toml");
    assert!(!fresh.join("wallet.vwlt").exists(), "no wallet");

    // And on an existing plaintext directory, nothing moves.
    let dir = plaintext("nosource");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    let before = listing(&dir);

    for args in [
        vec![
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--passphrase-fd",
            "0",
        ],
        vec![
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--acknowledge-plaintext-backup",
            "--passphrase-fd",
            "0",
        ],
    ] {
        let o = run(&args, Some(SECRET.as_bytes()), None);
        let t = text(&o);
        assert!(!o.status.success(), "{args:?} succeeded: {t}");
        assert!(!t.contains(SECRET), "{args:?} echoed the passphrase");
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "{args:?} changed the wallet"
        );
        assert_eq!(
            std::fs::read(dir.join("node.toml")).unwrap(),
            toml,
            "{args:?} changed node.toml"
        );
        // No plaintext backup, and nothing else new either. `wallet encrypt`
        // announces a backup path before it checks whether it can proceed, so
        // "it only printed the path" is the thing worth proving.
        assert_eq!(
            listing(&dir),
            before,
            "{args:?} left a file behind -- a refused encryption must write nothing"
        );
    }

    // `wallet decrypt --write-plaintext` on a wallet that is ALREADY plaintext
    // is a successful no-op -- "wallet already plaintext; nothing written" --
    // and never reaches a passphrase source at all. That is a third place the
    // historical test's expectations had drifted: it asserted an OPEN-6
    // refusal here. A no-op that writes nothing is the safe outcome, so what
    // is asserted is the property and not the exit status.
    let o = run(
        &[
            "wallet",
            "decrypt",
            "--dir",
            d(&dir),
            "--write-plaintext",
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    let t = text(&o);
    assert!(!t.contains(SECRET), "decrypt echoed the passphrase: {t}");
    assert!(
        t.contains("nothing written"),
        "a plaintext wallet should be left alone and say so: {t}"
    );
    assert_eq!(
        std::fs::read(dir.join("wallet.vwlt")).unwrap(),
        wallet,
        "decrypt changed the wallet"
    );
    assert_eq!(
        std::fs::read(dir.join("node.toml")).unwrap(),
        toml,
        "decrypt changed node.toml"
    );
    assert_eq!(
        listing(&dir),
        before,
        "decrypt wrote a file while reporting that it wrote nothing"
    );
}

/// THE NEGATIVE CONTROL for the test above.
///
/// Two independent protections stand between a scripted `wallet encrypt` and a
/// changed wallet: the plaintext-backup acknowledgement, and OPEN-6's missing
/// Windows passphrase source. If only one were real, the test above would still
/// pass, so this separates them.
///
/// Supplying `--acknowledge-plaintext-backup` is the closest thing to removing
/// the first protection that can be done without editing the source, and it
/// changes which refusal fires -- so the acknowledgement gate is what was
/// stopping the first call, and the passphrase gate is what stops the second.
/// Neither is carrying the other.
///
/// WINDOWS ONLY, AND SAY WHY PLAINLY: THE SECOND "PROTECTION" IS AN
/// UNIMPLEMENTED FEATURE. The doc above already names it -- OPEN-6's missing
/// Windows passphrase source. On Linux that source exists, so once the
/// acknowledgement is supplied the encryption SUCCEEDS, and the 2026-12-25 run
/// reported exactly that: `wallet encrypted and verified` where the test
/// demanded a refusal. Anyone reading this test on Windows could reasonably
/// conclude the shipping product has two layers here. It has one layer and one
/// gap, and the gap closes the day OPEN-6 is implemented.
/// `the_backup_acknowledgement_is_load_bearing_on_its_own` asserts the layer
/// that is real, on the platform where the other is absent.
#[test]
#[cfg(windows)]
fn both_protections_are_independently_load_bearing() {
    let dir = plaintext("layers");

    // 1. No acknowledgement: the backup gate refuses, and says what is needed.
    let o = run(
        &[
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    let unacknowledged = text(&o);
    assert!(!o.status.success(), "{unacknowledged}");
    assert!(
        unacknowledged.contains("--acknowledge-plaintext-backup"),
        "a non-terminal stdin must demand the acknowledgement: {unacknowledged}"
    );

    // 2. Acknowledged: that gate is satisfied, so a DIFFERENT one must refuse.
    let o = run(
        &[
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--acknowledge-plaintext-backup",
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    let acknowledged = text(&o);
    assert!(!o.status.success(), "{acknowledged}");
    assert!(
        !acknowledged.contains("must be acknowledged"),
        "the acknowledgement gate fired again even though it was satisfied: {acknowledged}"
    );
    assert_ne!(
        unacknowledged, acknowledged,
        "satisfying the acknowledgement changed nothing, so one of the two \
         protections is not real"
    );
}

/// The Unix counterpart of `encryption_without_a_passphrase_source_changes_
/// nothing`: the same properties, with the source actually absent.
///
/// On Unix `--passphrase-fd` works, so the way to have no passphrase source is
/// to supply none and leave stdin closed. The assertions are the ones the
/// Windows test makes -- the command fails, every byte of the wallet and the
/// config is identical afterwards, nothing new is in the directory, and the
/// passphrase never appears in the output.
#[test]
#[cfg(unix)]
fn encryption_with_no_passphrase_source_at_all_changes_nothing() {
    // A fresh encrypted init with no source must leave no directory at all.
    let fresh = scratch("nosource_unix_init").join("node");
    let o = run(
        &[
            "init",
            "--dir",
            d(&fresh),
            "--wallet-encryption",
            "passphrase",
        ],
        None,
        None,
    );
    let t = text(&o);
    assert!(!o.status.success(), "an encrypted init with no source: {t}");
    assert!(!fresh.join("node.toml").exists(), "no node.toml: {t}");
    assert!(!fresh.join("wallet.vwlt").exists(), "no wallet: {t}");

    // And on an existing plaintext directory, nothing moves -- with the
    // acknowledgement supplied as well, so the refusal below is the missing
    // source and not the backup gate.
    let dir = plaintext("nosource_unix");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    let before = listing(&dir);
    for args in [
        vec!["wallet", "encrypt", "--dir", d(&dir)],
        vec![
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--acknowledge-plaintext-backup",
        ],
    ] {
        let o = run(&args, None, None);
        let t = text(&o);
        assert!(!o.status.success(), "{args:?} succeeded: {t}");
        assert!(!t.contains(SECRET), "{args:?} echoed a passphrase");
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "{args:?} changed the wallet"
        );
        assert_eq!(
            std::fs::read(dir.join("node.toml")).unwrap(),
            toml,
            "{args:?} changed node.toml"
        );
        assert_eq!(
            listing(&dir),
            before,
            "{args:?} left a file behind -- a refused encryption writes nothing"
        );
    }
}

/// THE UNIX NEGATIVE CONTROL, and the one that was missing.
///
/// `both_protections_are_independently_load_bearing` separates the
/// acknowledgement gate from OPEN-6's absent Windows passphrase source. On
/// Unix there is no second gap to separate it from, so the question becomes
/// the one that actually matters for the shipping product: IS THE
/// ACKNOWLEDGEMENT LOAD-BEARING BY ITSELF? Without it the command must refuse
/// and name it; with it, and with a real passphrase source, the encryption
/// must go through and produce the backup it warned about. If the gate were
/// decorative the first arm would pass anyway, so both arms are here.
#[test]
#[cfg(unix)]
fn the_backup_acknowledgement_is_load_bearing_on_its_own() {
    use std::os::unix::fs::PermissionsExt;

    let dir = plaintext("ack_unix");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let before = listing(&dir);

    // 1. No acknowledgement: refused, naming what is needed, changing nothing.
    let o = run(
        &[
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    let refused = text(&o);
    assert!(
        !o.status.success(),
        "the backup gate let it through: {refused}"
    );
    assert!(
        refused.contains("--acknowledge-plaintext-backup"),
        "the refusal must name the acknowledgement: {refused}"
    );
    assert!(!refused.contains(SECRET), "the passphrase was echoed");
    assert_eq!(
        std::fs::read(dir.join("wallet.vwlt")).unwrap(),
        wallet,
        "a refused encryption changed the wallet"
    );
    assert_eq!(listing(&dir), before, "a refused encryption left a file");

    // 2. Acknowledged, with a real source: it proceeds.
    let o = run(
        &[
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--acknowledge-plaintext-backup",
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    let done = text(&o);
    assert!(o.status.success(), "{done}");
    assert!(!done.contains(SECRET), "the passphrase was echoed: {done}");
    assert_ne!(
        std::fs::read(dir.join("wallet.vwlt")).unwrap(),
        wallet,
        "the wallet is byte-identical, so nothing was encrypted"
    );
    assert!(
        std::fs::read_to_string(dir.join("node.toml"))
            .unwrap()
            .contains("encryption = \"passphrase\""),
        "node.toml does not record the encryption: {done}"
    );

    // 3. And the backup it warned about exists, private, holding the old bytes.
    let new_entries: Vec<String> = listing(&dir)
        .into_iter()
        .filter(|n| !before.contains(n))
        .collect();
    let backup: Vec<&String> = new_entries
        .iter()
        .filter(|n| n.contains("plaintext-backup"))
        .collect();
    assert_eq!(
        backup.len(),
        1,
        "expected exactly one plaintext backup, found {new_entries:?}"
    );
    let path = dir.join(backup[0]);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        wallet,
        "the backup does not hold the wallet as it was"
    );
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o600,
        "the plaintext backup holds every private key and is mode {mode:o}"
    );
}

/// Every entry in a directory, sorted: a refused command must not add one.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read the node directory")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}
