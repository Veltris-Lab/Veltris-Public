//! `veltris-node wallet decrypt` through the real binary (M-13 reverse
//! migration). Synthetic passphrases only, in scratch directories.
//!
//! Unix only: every test needs a passphrase source, and Windows has none yet
//! (OPEN-6), so the command refuses there before it starts.
#![cfg(unix)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
const SECRET: &str = "synthetic-decrypt-passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("vltr_wdec_{tag}_{}_{nanos}", std::process::id()));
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

fn set_policy(dir: &Path, from: &str, to: &str) {
    let p = dir.join("node.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    let t = t.replace(
        &format!("encryption = \"{from}\""),
        &format!("encryption = \"{to}\""),
    );
    std::fs::write(&p, t).unwrap();
}

/// An encrypted directory (created encrypted by `init`), its address, and its
/// policy then set to `none` by the operator (state E) unless `opt_out` is
/// false.
fn encrypted(tag: &str, opt_out: bool) -> (PathBuf, String) {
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
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    let o = run(
        &["address", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        None,
    );
    let address = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if opt_out {
        set_policy(&dir, "passphrase", "none");
    }
    (dir, address)
}

fn backups(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("wallet.vwlt.encrypted-backup-")
        })
        .collect()
}

fn decrypt_args(dir: &Path) -> Vec<&str> {
    vec![
        "wallet",
        "decrypt",
        "--dir",
        d(dir),
        "--write-plaintext",
        "--passphrase-fd",
        "0",
    ]
}

#[test]
fn a_decrypt_keeps_the_address_and_node_toml_and_backs_up_the_encrypted_original() {
    let (dir, address) = encrypted("ok", true);
    let encrypted_bytes = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    // The node refuses to start in between.
    let o = run(&["address", "--dir", d(&dir)], None, None);
    assert!(!o.status.success());
    let o = run(&decrypt_args(&dir), Some(SECRET.as_bytes()), None);
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    assert!(
        t.contains("now PLAINTEXT") && t.contains("not encryption"),
        "{t}"
    );
    assert!(!t.contains(SECRET));
    assert_eq!(std::fs::read(dir.join("node.toml")).unwrap(), toml);
    let b = backups(&dir);
    assert_eq!(b.len(), 1);
    assert_eq!(std::fs::read(&b[0]).unwrap(), encrypted_bytes);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&b[0], &dir.join("wallet.vwlt")] {
            let m = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o600, "{p:?}");
        }
    }
    // Same address, now without a passphrase.
    let o = run(&["address", "--dir", d(&dir)], None, None);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), address);
    // Again: already plaintext.
    let o = run(&decrypt_args(&dir), Some(SECRET.as_bytes()), None);
    assert!(o.status.success());
    assert!(text(&o).contains("already plaintext"));
    assert_eq!(backups(&dir).len(), 1);
}

#[test]
fn the_flag_is_required_and_a_credential_is_not_an_acknowledgement() {
    let (dir, _) = encrypted("noflag", true);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let o = run(
        &[
            "wallet",
            "decrypt",
            "--dir",
            d(&dir),
            "--passphrase-fd",
            "0",
        ],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(!o.status.success());
    assert!(text(&o).contains("--write-plaintext"), "{}", text(&o));
    let creds = scratch("noflag_creds");
    std::fs::write(creds.join("veltris-wallet-passphrase"), SECRET).unwrap();
    let o = run(&["wallet", "decrypt", "--dir", d(&dir)], None, Some(&creds));
    assert!(!o.status.success());
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert!(backups(&dir).is_empty());
    // With the flag, the systemd credential supplies the passphrase.
    let o = run(
        &["wallet", "decrypt", "--dir", d(&dir), "--write-plaintext"],
        None,
        Some(&creds),
    );
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn the_policy_must_say_none_first_and_decrypt_never_edits_it() {
    let (dir, _) = encrypted("policy", false);
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    let o = run(&decrypt_args(&dir), Some(SECRET.as_bytes()), None);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("set `encryption = \"none\"`"),
        "{}",
        text(&o)
    );
    assert_eq!(std::fs::read(dir.join("node.toml")).unwrap(), toml);
    assert!(backups(&dir).is_empty());
}

#[test]
fn a_wrong_passphrase_writes_nothing_and_the_unlock_rule_applies() {
    let (dir, _) = encrypted("wrong", true);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    for bad in [&b"wrong passphrase"[..], b"x", b"\n"] {
        let o = run(&decrypt_args(&dir), Some(bad), None);
        assert!(!o.status.success());
        assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
        assert!(backups(&dir).is_empty());
        assert!(!dir.join("wallet.vwlt.tmp").exists());
    }
}

#[test]
fn a_refusal_never_claims_a_plaintext_or_missing_wallet_is_encrypted() {
    // `passphrase` + plaintext: refused, pointing to `wallet encrypt`.
    let dir = scratch("refusal_d").join("node");
    let o = run(
        &["init", "--dir", d(&dir), "--wallet-encryption", "none"],
        None,
        None,
    );
    assert!(o.status.success(), "{}", text(&o));
    set_policy(&dir, "none", "passphrase");
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let o = run(&decrypt_args(&dir), Some(SECRET.as_bytes()), None);
    assert!(!o.status.success());
    let t = text(&o);
    assert!(
        t.contains("finished by `veltris-node wallet encrypt`"),
        "{t}"
    );
    assert!(t.contains("wallet.vwlt was not changed."), "{t}");
    assert!(!t.contains("still encrypted"), "a false claim: {t}");
    assert!(
        !t.to_lowercase().contains("is encrypted"),
        "a false claim: {t}"
    );
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    // No wallet at all: refused, and not called encrypted either.
    std::fs::remove_file(dir.join("wallet.vwlt")).unwrap();
    set_policy(&dir, "passphrase", "none");
    let o = run(&decrypt_args(&dir), Some(SECRET.as_bytes()), None);
    assert!(!o.status.success());
    let t = text(&o);
    assert!(t.contains("no wallet file to decrypt"), "{t}");
    assert!(!t.contains("still encrypted"), "a false claim: {t}");
    assert!(!dir.join("wallet.vwlt").exists());
}

#[test]
fn no_other_command_decrypts_and_the_flag_belongs_to_decrypt() {
    let (dir, _) = encrypted("others", true);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    for cmd in ["address", "status", "start", "check", "init"] {
        let _ = run(
            &[cmd, "--dir", d(&dir), "--passphrase-fd", "0"],
            Some(SECRET.as_bytes()),
            None,
        );
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "{cmd}"
        );
    }
    assert!(backups(&dir).is_empty());
    for opt in [
        &["check", "--write-plaintext"][..],
        &["wallet", "encrypt", "--write-plaintext"],
    ] {
        let mut args = opt.to_vec();
        args.extend(["--dir", d(&dir)]);
        let o = run(&args, None, None);
        assert!(!o.status.success());
        assert!(
            text(&o).contains("applies only to `wallet decrypt`"),
            "{}",
            text(&o)
        );
    }
    // No backup-path override for decrypt.
    let mut args = decrypt_args(&dir);
    args.extend(["--plaintext-backup", "/nonexistent/x"]);
    let o = run(&args, Some(SECRET.as_bytes()), None);
    assert!(!o.status.success());
    let help = text(&run(&["--help"], None, None));
    assert!(help.contains("wallet decrypt") && help.contains("--write-plaintext"));
}
