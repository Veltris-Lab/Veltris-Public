//! `veltris-node check` and the mining payout address, driven through the real
//! binary.
//!
//! The defect these cover: `check` validated everything in `node.toml` except
//! where mining pays. A malformed or foreign-network `payout_address` passed
//! with exit 0 and the words `node.toml is valid`, and the node then refused to
//! start on the same file — so the one command whose whole job is to say
//! whether a configuration is usable was the one command that would not say it.
//!
//! `open` and `check` now share `econ_node::configured_payout`, so the two
//! cannot disagree. The wrong-network case is the interesting one: the address
//! is well-formed and its checksum is correct, and it is still refused, because
//! `Address::decode_for` binds an address to one network. Mining a testnet
//! chain to a mainnet address would pay coins to a key hash under the wrong
//! human-readable prefix.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use veltris::econ_address::{Address, AddressNetwork};
use veltris::econ_node::{NodeConfig, configured_payout};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("vltr_payout_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str]) -> Output {
    Command::new(NODE)
        .args(args)
        .env_remove("CREDENTIALS_DIRECTORY")
        .stdin(Stdio::null())
        .output()
        .expect("run veltris-node")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn d(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// A fresh plaintext directory. `init` fills `payout_address` with the node's
/// own address, so the starting state is a valid one.
fn initialized(tag: &str) -> PathBuf {
    let dir = scratch(tag).join("node");
    let o = run(&[
        "init",
        "--network",
        "veltris-private-testnet-1",
        "--dir",
        d(&dir),
        "--wallet-encryption",
        "none",
    ]);
    assert!(o.status.success(), "init failed: {}", text(&o));
    dir
}

fn config_path(dir: &Path) -> PathBuf {
    dir.join("node.toml")
}

/// Replace whatever `payout_address` is set to, leaving the rest of the file
/// byte-for-byte alone.
fn set_payout(dir: &Path, value: &str) {
    let path = config_path(dir);
    let text = std::fs::read_to_string(&path).expect("read node.toml");
    let mut out = String::with_capacity(text.len());
    let mut replaced = 0usize;
    for line in text.lines() {
        if line.trim_start().starts_with("payout_address") {
            out.push_str(&format!("payout_address = \"{value}\"\n"));
            replaced += 1;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert_eq!(replaced, 1, "expected exactly one payout_address line");
    std::fs::write(&path, out).expect("write node.toml");
}

fn payout_in_config(dir: &Path) -> String {
    let text = std::fs::read_to_string(config_path(dir)).expect("read node.toml");
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("payout_address") {
            let v = rest.trim_start().trim_start_matches('=').trim();
            return v.trim_matches('"').to_string();
        }
    }
    panic!("no payout_address in node.toml");
}

#[test]
fn init_leaves_a_payout_address_that_check_accepts_and_prints() {
    let dir = initialized("valid");
    let configured = payout_in_config(&dir);
    assert!(
        configured.starts_with("tvltr"),
        "a private-testnet directory should carry a tvltr address, got {configured}"
    );

    let o = run(&["check", "--dir", d(&dir)]);
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    assert!(
        t.contains(&configured),
        "check should print the payout address it validated: {t}"
    );
    assert!(t.contains("node.toml is valid"), "{t}");
}

#[test]
fn an_unset_payout_address_is_legal_and_check_says_where_mining_would_pay() {
    let dir = initialized("unset");
    set_payout(&dir, "");

    let o = run(&["check", "--dir", d(&dir)]);
    assert!(
        o.status.success(),
        "an empty payout_address is legal: {}",
        text(&o)
    );
    let t = text(&o);
    assert!(
        t.contains("first wallet address"),
        "check should say where mining would pay instead: {t}"
    );
}

#[test]
fn a_malformed_payout_address_fails_check_instead_of_passing_it() {
    let dir = initialized("malformed");
    let good = payout_in_config(&dir);

    // Each of these is non-empty and not a usable address. The last two are the
    // ones that matter: a truncated address and a single flipped character both
    // look right at a glance, and the checksum is what refuses them.
    let mut bad = vec![
        "not-an-address".to_string(),
        "tvltr".to_string(),
        "0x0000000000000000000000000000000000000000".to_string(),
        good[..good.len() - 4].to_string(),
    ];
    let flipped = {
        let mut c: Vec<char> = good.chars().collect();
        let last = c.len() - 1;
        c[last] = if c[last] == 'q' { 'p' } else { 'q' };
        c.into_iter().collect::<String>()
    };
    bad.push(flipped);

    for value in bad {
        set_payout(&dir, &value);
        let o = run(&["check", "--dir", d(&dir)]);
        let t = text(&o);
        assert!(
            !o.status.success(),
            "check passed a payout_address of {value:?}, which the node would refuse: {t}"
        );
        assert!(
            t.contains("payout_address is not usable"),
            "check should name the payout address as the problem for {value:?}: {t}"
        );
        assert!(
            !t.contains("node.toml is valid"),
            "check called a refused configuration valid for {value:?}: {t}"
        );
    }
}

#[test]
fn a_well_formed_address_for_another_network_is_refused() {
    let dir = initialized("wrongnet");
    let good = payout_in_config(&dir);

    // Same key hash, re-encoded under mainnet's prefix: a correctly formed
    // address with a valid checksum that belongs to a different network.
    let own = Address::decode(&good).expect("the node's own address decodes");
    let foreign = Address::p2pkh(AddressNetwork::Mainnet, own.pkh());
    let encoded = foreign.encode();
    assert!(
        encoded.starts_with("vltr") && !encoded.starts_with("vltr1q0"),
        "expected a mainnet-prefixed address, got {encoded}"
    );
    assert_ne!(encoded, good, "the two encodings must differ");

    set_payout(&dir, &encoded);
    let o = run(&["check", "--dir", d(&dir)]);
    let t = text(&o);
    assert!(
        !o.status.success(),
        "a mainnet address was accepted on a private-testnet node: {t}"
    );
    assert!(t.contains("payout_address is not usable"), "{t}");
    assert!(
        t.contains("veltris-private-testnet-1"),
        "the refusal should name the network the address must belong to: {t}"
    );
}

#[test]
fn check_and_the_library_rule_refuse_the_same_file() {
    // The property the shared function exists for: no configuration is both
    // refused when the node opens and called valid by `check`.
    //
    // NOT DRIVEN THROUGH `status`. `status` is read-only and refuses to create
    // a chain that is not there, so on a freshly `init`ed directory it exits
    // before any payout is resolved -- correct behaviour, and the reason it
    // cannot witness this. `start` would resolve the payout, but only by
    // running a node. So the second witness here is the library rule itself,
    // applied to the same file on disk: `open` reaches it through
    // `configured_payout` and so does `check`, and this shows the rule
    // rejecting what the binary just rejected.
    let dir = initialized("agree");
    set_payout(&dir, "not-an-address");

    // Through the binary.
    let checked = run(&["check", "--dir", d(&dir)]);
    assert!(!checked.status.success(), "{}", text(&checked));
    assert!(
        text(&checked).contains("payout_address is not usable"),
        "{}",
        text(&checked)
    );

    // Through the library, on the very same node.toml.
    let config = NodeConfig::load(&config_path(&dir)).expect("node.toml parses");
    let profile = config
        .profile()
        .expect("a freshly initialised directory names the private testnet");
    match configured_payout(&config, &profile) {
        Err(e) => assert!(
            format!("{e}").contains("payout_address is not usable"),
            "the shared rule must refuse it for the same stated reason: {e}"
        ),
        Ok(other) => panic!("the shared rule accepted what `check` refused: {other:?}"),
    }
}
