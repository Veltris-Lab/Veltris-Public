//! `veltris-node wallet encrypt` through the real binary (M-13 Stage 5).
//! Synthetic passphrases only, in scratch directories.
//!
//! Unix only: every test needs a passphrase source, and Windows has none yet
//! (OPEN-6), so the command refuses there before it starts.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const SECRET: &str = "synthetic-migrate-passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("vltr_wmig_{tag}_{}_{nanos}", std::process::id()));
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
            c.output().unwrap()
        }
        Some(bytes) => {
            c.stdin(Stdio::piped());
            let mut child = c.spawn().unwrap();
            let _ = child.stdin.take().unwrap().write_all(bytes);
            child.wait_with_output().unwrap()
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
/// `init` creates a wallet and a configuration, not a chain. Creating chain
/// stores is initialisation, and `status` is read-only, so since `dd2d0d8`
/// (2026-12-12) it refuses rather than create them. The refusal is correct and
/// is kept: the fixture is what needed correcting, and it needed it from
/// 2026-10-05, unseen because this suite is `#![cfg(unix)]` and did not
/// compile on Linux until 2026-12-23.
///
/// The ports are replaced first: `init` writes the public testnet's fixed
/// 29444/29445/29446 and this binary's tests run on threads of one process.
fn create_chain(dir: &Path) {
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
    assert_eq!(patched, KEYS.len(), "node.toml named {patched} listeners");
    std::fs::write(&path, out.join("\n") + "\n").expect("write node.toml");

    let mut child = Command::new(NODE)
        .args(["start", "--dir", d(dir)])
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start veltris-node");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        if run(&["status", "--dir", d(dir)], None, None)
            .status
            .success()
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the node never answered `status`, so the chain was never created"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A plaintext (`none`) directory and its address.
fn plaintext(tag: &str) -> (PathBuf, String) {
    let dir = scratch(tag).join("node");
    let o = run(
        &["init", "--dir", d(&dir), "--wallet-encryption", "none"],
        None,
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    let o = run(&["address", "--dir", d(&dir)], None, None);
    (dir, String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("wallet.vwlt.plaintext-backup-")
        })
        .collect()
}

fn encrypt_args(dir: &Path) -> Vec<&str> {
    vec!["wallet", "encrypt", "--dir", d(dir), "--passphrase-fd", "0"]
}

#[test]
fn non_interactive_migration_needs_the_flag_and_a_credential_is_not_an_acknowledgement() {
    let (dir, _) = plaintext("noflag");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    let o = run(&encrypt_args(&dir), Some(SECRET.as_bytes()), None);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("--acknowledge-plaintext-backup"),
        "{}",
        text(&o)
    );
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert_eq!(std::fs::read(dir.join("node.toml")).unwrap(), toml);
    assert!(backups(&dir).is_empty());
    // A systemd credential is not one either.
    let creds = scratch("noflag_creds");
    std::fs::write(creds.join("veltris-wallet-passphrase"), SECRET).unwrap();
    let o = run(&["wallet", "encrypt", "--dir", d(&dir)], None, Some(&creds));
    assert!(!o.status.success());
    assert!(backups(&dir).is_empty());
}

#[test]
fn a_migration_through_the_binary_keeps_the_address_and_writes_a_private_backup() {
    let (dir, address) = plaintext("ok");
    let original = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let mut args = encrypt_args(&dir);
    args.push("--acknowledge-plaintext-backup");
    let o = run(&args, Some(format!("{SECRET}\n").as_bytes()), None);
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    assert!(t.contains("wallet         encrypted and verified"), "{t}");
    assert!(
        t.contains("PLAINTEXT backup") && t.contains("cannot securely erase"),
        "{t}"
    );
    assert!(!t.contains(SECRET));
    let b = backups(&dir);
    assert_eq!(b.len(), 1);
    assert_eq!(std::fs::read(&b[0]).unwrap(), original, "byte-for-byte");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(&b[0]).unwrap().permissions().mode() & 0o777;
        assert_eq!(m, 0o600);
        let m = std::fs::metadata(dir.join("node.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert!(m & !0o640 == 0, "node.toml mode {m:o} is within 0640");
    }
    let toml = std::fs::read_to_string(dir.join("node.toml")).unwrap();
    assert!(toml.contains("[wallet]\nencryption = \"passphrase\""));
    assert!(!toml.contains(SECRET));
    // Same address, now only with the passphrase.
    let o = run(&["address", "--dir", d(&dir)], None, None);
    assert!(!o.status.success());
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        None,
    );
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);
    // Again: already encrypted, nothing read or written.
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let o = run(&["wallet", "encrypt", "--dir", d(&dir)], None, None);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("already encrypted"));
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert_eq!(backups(&dir).len(), 1);
}

#[test]
fn the_new_passphrase_rules_hold_and_nothing_is_written_otherwise() {
    for bad in [&b"eleven byte"[..], &[b'p'; 1025][..], b"\n"] {
        let (dir, _) = plaintext("rules");
        let mut args = encrypt_args(&dir);
        args.push("--acknowledge-plaintext-backup");
        let o = run(&args, Some(bad), None);
        assert!(!o.status.success());
        assert!(backups(&dir).is_empty(), "{}", text(&o));
    }
    for good in [&b"twelve bytes"[..], &[b'p'; 1024][..]] {
        let (dir, _) = plaintext("rules_ok");
        let mut args = encrypt_args(&dir);
        args.push("--acknowledge-plaintext-backup");
        let o = run(&args, Some(good), None);
        assert!(o.status.success(), "{}", text(&o));
    }
}

#[test]
fn the_systemd_credential_can_supply_the_new_passphrase() {
    let (dir, address) = plaintext("creds");
    let creds = scratch("creds_dir");
    std::fs::write(
        creds.join("veltris-wallet-passphrase"),
        format!("{SECRET}\n"),
    )
    .unwrap();
    let o = run(
        &[
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--acknowledge-plaintext-backup",
        ],
        None,
        Some(&creds),
    );
    assert!(o.status.success(), "{}", text(&o));
    let o = run(&["address", "--dir", d(&dir)], None, Some(&creds));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);
}

#[test]
fn a_chosen_backup_path_must_be_new() {
    let (dir, _) = plaintext("chosen");
    let out = scratch("chosen_out");
    let existing = out.join("taken");
    std::fs::write(&existing, b"keep").unwrap();
    let mut args = encrypt_args(&dir);
    args.extend([
        "--acknowledge-plaintext-backup",
        "--plaintext-backup",
        d(&existing),
    ]);
    let o = run(&args, Some(SECRET.as_bytes()), None);
    assert!(!o.status.success());
    assert!(text(&o).contains("never replaces anything"), "{}", text(&o));
    assert_eq!(std::fs::read(&existing).unwrap(), b"keep");
    let fresh = out.join("fresh");
    let mut args = encrypt_args(&dir);
    args.extend([
        "--acknowledge-plaintext-backup",
        "--plaintext-backup",
        d(&fresh),
    ]);
    let o = run(&args, Some(SECRET.as_bytes()), None);
    assert!(o.status.success(), "{}", text(&o));
    assert!(fresh.exists());
    assert!(backups(&dir).is_empty());
}

#[test]
fn no_other_command_migrates_and_the_options_belong_to_wallet_encrypt() {
    let (dir, _) = plaintext("others");
    // `status` is in the list below, so the chain has to exist: the supported
    // sequence is `init`, then one `start`, and only then a read-only command.
    create_chain(&dir);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    for cmd in [&["address"][..], &["status"], &["check"], &["init"]] {
        let mut args = cmd.to_vec();
        args.extend(["--dir", d(&dir)]);
        let o = run(&args, None, None);
        assert!(o.status.success(), "{cmd:?}: {}", text(&o));
    }
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert!(backups(&dir).is_empty());
    for opt in [
        &["--acknowledge-plaintext-backup"][..],
        &["--plaintext-backup", "/nonexistent/x"],
    ] {
        let mut args = vec!["check", "--dir", d(&dir)];
        args.extend(opt);
        let o = run(&args, None, None);
        assert!(!o.status.success());
        assert!(text(&o).contains("apply only to"), "{}", text(&o));
    }
    // On a plaintext wallet `wallet decrypt` has nothing to do, and writes
    // nothing.
    let o = run(&["wallet", "decrypt", "--dir", d(&dir)], None, None);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("already plaintext"), "{}", text(&o));
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    let o = run(&["wallet", "--dir", d(&dir)], None, None);
    assert!(!o.status.success());
    let o = run(
        &[
            "wallet",
            "encrypt",
            "--dir",
            d(&dir),
            "--passphrase",
            SECRET,
        ],
        None,
        None,
    );
    assert!(!o.status.success());
    assert!(!text(&o).contains(SECRET));
    let help = text(&run(&["--help"], None, None));
    assert!(help.contains("wallet encrypt") && help.contains("--acknowledge-plaintext-backup"));
}

#[test]
fn an_uninitialised_directory_is_refused() {
    let dir = scratch("uninit").join("node");
    let o = run(&["wallet", "encrypt", "--dir", d(&dir)], None, None);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("has not been initialised"),
        "{}",
        text(&o)
    );
    assert!(!dir.exists());
}
