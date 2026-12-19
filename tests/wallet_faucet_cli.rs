//! `veltris-faucet` with an encrypted node wallet (M-13 §14), through the real
//! binary: the passphrase comes from the Stage-4 sources only, a plaintext
//! wallet needs none, and nothing falls back to plaintext. Synthetic
//! passphrases, scratch directories, loopback and spare ports only.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_faucet::FaucetConfig;
use veltris::econ_node::config::HardeningSettings;
use veltris::econ_node::{Node, NodeConfig, WalletEncryption, testnet};
use veltris::econ_wallet_store::Passphrase;

const FAUCET: &str = env!("CARGO_BIN_EXE_veltris-faucet");
const SECRET: &str = "synthetic-faucet-passphrase";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("vltr_wfaucet_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn free_ports(n: usize) -> Vec<u16> {
    let held: Vec<TcpListener> = (0..n)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    held.iter()
        .map(|l| l.local_addr().unwrap().port())
        .collect()
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// A faucet directory: node wallet encrypted with `SECRET` (or plaintext),
/// every listener on a spare loopback port, a synthetic key file.
fn faucet_dir(tag: &str, encrypted: bool) -> PathBuf {
    let dir = scratch(tag);
    let (mut cfg, _, _) = if encrypted {
        Node::init_for_with(
            &dir,
            &testnet::profile(),
            Some(WalletEncryption::Passphrase),
            Some(Passphrase::for_setting(SECRET.as_bytes().to_vec()).unwrap()),
        )
        .unwrap()
    } else {
        Node::init(&dir, Some(WalletEncryption::None)).unwrap()
    };
    let p = free_ports(3);
    cfg.services.p2p_port = p[0];
    cfg.services.relay_port = p[1];
    cfg.services.bind_address = "127.0.0.1".to_string();
    cfg.services.observe_enabled = false;
    cfg.hardening = HardeningSettings::testing();
    cfg.mining.enabled = false;
    cfg.seeds.clear();
    cfg.save(&NodeConfig::path_in(&dir)).unwrap();
    std::fs::write(
        dir.join("faucet.key"),
        hex::encode(testnet::faucet_secret()),
    )
    .unwrap();
    let fcfg = FaucetConfig {
        bind: "127.0.0.1".to_string(),
        port: p[2],
        ..FaucetConfig::default()
    };
    fcfg.save(&FaucetConfig::path_in(&dir)).unwrap();
    dir
}

fn d(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn run(args: &[&str], input: Option<&[u8]>, creds: Option<&Path>) -> Output {
    let mut c = Command::new(FAUCET);
    c.args(args).env_remove("CREDENTIALS_DIRECTORY");
    if let Some(dir) = creds {
        c.env("CREDENTIALS_DIRECTORY", dir);
    }
    c.stdout(Stdio::piped()).stderr(Stdio::piped());
    match input {
        None => c.stdin(Stdio::null()).output().unwrap(),
        Some(bytes) => {
            c.stdin(Stdio::piped());
            let mut child = c.spawn().unwrap();
            let _ = child.stdin.take().unwrap().write_all(bytes);
            child.wait_with_output().unwrap()
        }
    }
}

struct Serving(Child);
impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start `serve` and wait for its `listening` line; the child is killed when
/// the guard drops. `Err` carries everything it printed if it exited instead.
fn serve(args: &[&str], input: Option<&[u8]>, creds: Option<&Path>) -> Result<Serving, String> {
    let mut c = Command::new(FAUCET);
    c.args(args).env_remove("CREDENTIALS_DIRECTORY");
    if let Some(dir) = creds {
        c.env("CREDENTIALS_DIRECTORY", dir);
    }
    c.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = c.spawn().unwrap();
    if let Some(bytes) = input {
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(bytes).unwrap();
        drop(stdin);
    }
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let _ = tx.send(line);
        }
    });
    let mut seen = String::new();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) {
            seen.push_str(&line);
            seen.push('\n');
            if line.starts_with("listening") {
                return Ok(Serving(child));
            }
        }
        if let Some(_status) = child.try_wait().unwrap() {
            let mut err = String::new();
            let _ = std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut err);
            return Err(format!("{seen}{err}"));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err(format!("never listened: {seen}"));
        }
    }
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn an_encrypted_faucet_wallet_needs_its_passphrase_and_never_falls_back() {
    let dir = faucet_dir("enc", true);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    // No source at all: refused at once, before anything is opened.
    let o = run(&["serve", "--dir", d(&dir)], None, None);
    assert!(!o.status.success());
    let t = text(&o);
    assert!(t.contains("no passphrase was supplied"), "{t}");
    // A wrong passphrase: refused, and not echoed.
    let o = run(
        &["serve", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(b"xqz-not-it-7731"),
        None,
    );
    assert!(!o.status.success());
    let t = text(&o);
    assert!(t.contains("did not open the wallet"), "{t}");
    assert!(!t.contains("xqz-not-it-7731"), "{t}");
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    // An empty credentials directory is not a passphrase; a service is never
    // prompted.
    let empty = scratch("enc_empty");
    std::fs::create_dir_all(&empty).unwrap();
    let o = run(&["serve", "--dir", d(&dir)], None, Some(&empty));
    assert!(!o.status.success());
    assert!(
        text(&o).contains("veltris-wallet-passphrase"),
        "{}",
        text(&o)
    );
}

#[test]
#[cfg(unix)] // a passphrase source: none on Windows yet (OPEN-6)
fn an_encrypted_faucet_serves_with_the_descriptor_or_the_systemd_credential() {
    let dir = faucet_dir("serve_fd", true);
    let s = serve(
        &["serve", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(format!("{SECRET}\n").as_bytes()),
        None,
    )
    .unwrap_or_else(|e| panic!("did not serve: {e}"));
    drop(s);
    let dir = faucet_dir("serve_creds", true);
    let creds = scratch("serve_creds_dir");
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(creds.join("veltris-wallet-passphrase"), SECRET).unwrap();
    let s = serve(&["serve", "--dir", d(&dir)], None, Some(&creds))
        .unwrap_or_else(|e| panic!("did not serve: {e}"));
    drop(s);
    // Still encrypted afterwards: nothing was rewritten as plaintext.
    let raw = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    assert_eq!(raw[9] & 1, 1, "the encrypted flag");
    assert!(!raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
}

#[test]
fn a_plaintext_faucet_needs_no_passphrase_and_refuses_one() {
    let dir = faucet_dir("plain", false);
    let o = run(
        &["serve", "--dir", d(&dir), "--passphrase-fd", "0"],
        Some(SECRET.as_bytes()),
        None,
    );
    assert!(!o.status.success());
    assert!(
        text(&o).contains("does not open an encrypted wallet"),
        "{}",
        text(&o)
    );
    let s = serve(&["serve", "--dir", d(&dir)], None, None)
        .unwrap_or_else(|e| panic!("did not serve: {e}"));
    drop(s);
}

#[test]
fn the_options_and_hints_are_as_documented() {
    let dir = faucet_dir("opts", false);
    for args in [
        vec!["check", "--dir", d(&dir), "--passphrase-fd", "0"],
        vec!["init", "--dir", d(&dir), "--passphrase-fd", "0"],
    ] {
        let o = run(&args, None, None);
        assert!(!o.status.success());
        assert!(text(&o).contains("applies only to `serve`"), "{}", text(&o));
    }
    for args in [
        vec!["serve", "--dir", d(&dir), "--passphrase", SECRET],
        vec!["serve", "--dir", d(&dir), &format!("--passphrase={SECRET}")],
        vec!["serve", "--dir", d(&dir), "--passphrase-fd", SECRET],
    ] {
        let o = run(&args, None, None);
        assert!(!o.status.success());
        assert!(!text(&o).contains(SECRET), "echoed: {}", text(&o));
    }
    // `init` on a directory with no node.toml points at the explicit choice.
    let empty = scratch("opts_empty");
    std::fs::create_dir_all(&empty).unwrap();
    let o = run(&["init", "--dir", d(&empty)], None, None);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("--wallet-encryption none|passphrase"),
        "{}",
        text(&o)
    );
    let help = text(&run(&["--help"], None, None));
    assert!(help.contains("--passphrase-fd <N>"), "{help}");
    assert!(
        help.contains("--wallet-encryption none|passphrase"),
        "{help}"
    );
}

/// Every refused `serve` startup — whether it fails classifying the wallet,
/// obtaining its passphrase, or opening it — reports the terminal `failed`
/// state before the error, as a refused open always has.
#[test]
fn a_refused_serve_startup_reports_the_failed_state_before_the_error() {
    let expect_failed = |o: &Output, cause: &str| {
        assert!(!o.status.success(), "{cause}: refused");
        let err = String::from_utf8_lossy(&o.stderr);
        let state = err
            .find("state     failed")
            .unwrap_or_else(|| panic!("{cause}: {err}"));
        let error = err
            .find("error: ")
            .unwrap_or_else(|| panic!("{cause}: {err}"));
        assert!(state < error, "{cause}: the state comes first: {err}");
        assert!(!text(o).contains(SECRET), "{cause}: {err}");
        err.into_owned()
    };

    // A. A wallet-policy mismatch: node.toml says passphrase, the wallet is
    //    plaintext.
    let dir = faucet_dir("failed_mismatch", false);
    let path = dir.join("node.toml");
    let toml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        toml.replace("encryption = \"none\"", "encryption = \"passphrase\""),
    )
    .unwrap();
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let err = expect_failed(&run(&["serve", "--dir", d(&dir)], None, None), "mismatch");
    assert!(err.contains("but the wallet file is plaintext"), "{err}");
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);

    // B. An encrypted wallet and no passphrase source.
    let dir = faucet_dir("failed_nocred", true);
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    let err = expect_failed(
        &run(&["serve", "--dir", d(&dir)], None, None),
        "no credential",
    );
    assert!(err.contains("no passphrase was supplied"), "{err}");
    assert_eq!(std::fs::read(dir.join("wallet.vwlt")).unwrap(), wallet);
    assert_eq!(wallet[9] & 1, 1, "still encrypted: no plaintext fallback");

    // C. A configuration-level failure on the same path: no node.toml.
    let dir = scratch("failed_noconfig");
    std::fs::create_dir_all(&dir).unwrap();
    let err = expect_failed(
        &run(&["serve", "--dir", d(&dir)], None, None),
        "no node.toml",
    );
    assert!(err.contains("node"), "{err}");
}
