//! `veltris-node` and the wallet encryption policy (M-13 Stage 3, OPEN-2),
//! driven through the real binary.
//!
//! A new data directory needs `init --wallet-encryption none|passphrase`; there
//! is no default, `passphrase` without a passphrase stops before anything is
//! created, and no other command creates a directory. A
//! directory from before the policy keeps working, with a warning every time,
//! and is never rewritten.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NODE: &str = env!("CARGO_BIN_EXE_veltris-node");
/// A legacy directory predating the wallet-encryption policy is a local one.
/// Pinned explicitly because `init` without `--network` now chooses the PUBLIC
/// testnet -- `NetworkProfile::default_for_init` switches to it once the build
/// carries the launch values, which it does again as of Decision 1 -- and on
/// the public testnet a missing `[wallet]` policy is refused outright rather
/// than warned about. That stricter behaviour is asserted separately in
/// `a_missing_policy_is_refused_outright_on_the_public_testnet`.
const PRIVATE: &str = "veltris-private-testnet-1";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("vltr_wpolicy_{tag}_{}_{nanos}", std::process::id()));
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

#[test]
fn init_without_a_choice_refuses_and_creates_nothing() {
    let dir = scratch("nochoice").join("node");
    let o = run(&["init", "--dir", d(&dir)]);
    assert!(!o.status.success());
    let t = text(&o);
    assert!(
        t.contains("--wallet-encryption none") && t.contains("passphrase"),
        "{t}"
    );
    assert!(t.contains("no default"), "{t}");
    assert!(!dir.exists());
}

#[test]
fn init_with_an_unknown_value_refuses() {
    let dir = scratch("badvalue").join("node");
    for bad in ["plaintext", "yes", ""] {
        let o = run(&["init", "--dir", d(&dir), "--wallet-encryption", bad]);
        assert!(!o.status.success());
        assert!(
            text(&o).contains("takes `none` or `passphrase`"),
            "{}",
            text(&o)
        );
    }
    let o = run(&["init", "--dir", d(&dir), "--wallet-encryption"]);
    assert!(!o.status.success());
    assert!(!dir.exists());
}

#[test]
fn init_none_creates_an_explicit_plaintext_directory() {
    let dir = scratch("none").join("node");
    let o = run(&["init", "--dir", d(&dir), "--wallet-encryption", "none"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("wallet         encryption none"),
        "{}",
        text(&o)
    );
    let toml = std::fs::read_to_string(dir.join("node.toml")).unwrap();
    assert!(toml.contains("[wallet]\nencryption = \"none\""), "{toml}");
    assert!(dir.join("wallet.vwlt").exists());
    // Re-run without the option: already set up, nothing changed.
    let o = run(&["init", "--dir", d(&dir)]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("already set up"));
    assert_eq!(
        std::fs::read_to_string(dir.join("node.toml")).unwrap(),
        toml
    );
    // A different choice is refused, not applied.
    let o = run(&[
        "init",
        "--dir",
        d(&dir),
        "--wallet-encryption",
        "passphrase",
    ]);
    assert!(!o.status.success());
    assert_eq!(
        std::fs::read_to_string(dir.join("node.toml")).unwrap(),
        toml
    );
}

#[test]
fn init_passphrase_stops_at_the_credential_boundary_and_creates_nothing() {
    let dir = scratch("passphrase").join("node");
    let o = run(&[
        "init",
        "--dir",
        d(&dir),
        "--wallet-encryption",
        "passphrase",
    ]);
    assert!(!o.status.success());
    let t = text(&o);
    assert!(t.contains("no passphrase was supplied"), "{t}");
    assert!(t.contains("no plaintext wallet"), "{t}");
    assert!(!dir.exists(), "no directory, node.toml or wallet");
}

#[test]
fn the_option_belongs_to_init_and_help_shows_it() {
    let dir = scratch("onlyinit");
    let o = run(&["check", "--dir", d(&dir), "--wallet-encryption", "none"]);
    assert!(!o.status.success());
    assert!(text(&o).contains("applies only to `init`"), "{}", text(&o));
    let help = text(&run(&["--help"]));
    assert!(
        help.contains("--wallet-encryption <none|passphrase>"),
        "{help}"
    );
    assert!(help.contains("no default"), "{help}");
    assert!(!help.contains("--passphrase "), "no secret-bearing option");
}

#[test]
fn start_address_and_status_never_initialise() {
    let dir = scratch("noinit").join("node");
    for cmd in ["start", "address", "status"] {
        let o = run(&[cmd, "--dir", d(&dir)]);
        assert!(!o.status.success(), "{cmd} succeeded on a new directory");
        let t = text(&o);
        assert!(t.contains("has not been initialised"), "{cmd}: {t}");
        assert!(
            t.contains("--wallet-encryption none|passphrase"),
            "{cmd}: {t}"
        );
        assert!(!dir.exists(), "{cmd} created the directory");
    }
}

/// PRESERVED AS EVIDENCE. Superseded by the two tests below; do not delete.
///
/// This passed until the Cycle 10 lock-race correction, which made a read-only
/// command refuse to create a chain it finds missing. The loop below uses
/// `status` as one of four probes for the legacy-policy warning, on a directory
/// that has been `init`ed but never started -- so it has a `node.toml` and a
/// wallet but no chain. `status` now declines that directory, correctly, and
/// the test fails on a premise that is no longer true rather than on the
/// protection it was written to check.
///
/// Kept unedited because it records what `status` used to do. Replaced by:
///   * `a_legacy_directory_works_warns_every_time_and_is_never_rewritten`,
///     which probes the warning with the three commands that can still answer
///     on a chainless directory, and checks "never rewritten" by comparing
///     bytes rather than by reading messages;
///   * `status_will_not_create_a_missing_chain_in_an_initialised_directory`,
///     which asserts the Cycle 10 protection directly -- by the absence of the
///     chain directory afterwards, not by its error text.
#[test]
#[ignore = "pre-Cycle-10 record; superseded by the two tests below"]
fn historical_a_legacy_directory_works_warns_every_time_and_is_never_rewritten() {
    let dir = scratch("legacy").join("node");
    assert!(
        run(&["init", "--dir", d(&dir), "--wallet-encryption", "none"])
            .status
            .success()
    );
    // Make it look like a directory from before the policy existed.
    let path = dir.join("node.toml");
    let legacy: String = std::fs::read_to_string(&path)
        .unwrap()
        .replace("[wallet]\nencryption = \"none\"\n", "");
    assert!(!legacy.contains("[wallet]"));
    std::fs::write(&path, &legacy).unwrap();
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();
    for cmd in [
        &["address"][..],
        &["status"][..],
        &["check"][..],
        &["init"][..],
    ] {
        let mut args = cmd.to_vec();
        args.extend(["--dir", d(&dir)]);
        let o = run(&args);
        assert!(o.status.success(), "{cmd:?}: {}", text(&o));
        assert!(
            text(&o).contains("no explicit wallet encryption policy"),
            "{cmd:?} did not warn: {}",
            text(&o)
        );
    }
    // `address` keeps its one-line stdout.
    let o = run(&["address", "--dir", d(&dir)]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 1);
    // init with a choice does not add one.
    let o = run(&["init", "--dir", d(&dir), "--wallet-encryption", "none"]);
    assert!(!o.status.success());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        legacy,
        "node.toml untouched"
    );
    assert_eq!(
        std::fs::read(dir.join("wallet.vwlt")).unwrap(),
        wallet,
        "wallet untouched"
    );
}

/// A directory from before the wallet-encryption policy existed still works and
/// still warns, and nothing rewrites it behind the operator's back.
///
/// `status` is deliberately not one of the probes: on a directory that was
/// `init`ed and never started there is no chain for it to report on, and it
/// must not make one. That protection is
/// `status_will_not_create_a_missing_chain_in_an_initialised_directory`.
///
/// "Never rewritten" is checked by comparing the bytes of `node.toml` and the
/// wallet before and after every command, which is the property itself. The
/// warning text is asserted too, but it is not what establishes the protection.
#[test]
fn a_legacy_directory_works_warns_every_time_and_is_never_rewritten() {
    let dir = scratch("legacy").join("node");
    assert!(
        run(&[
            "init",
            "--dir",
            d(&dir),
            "--network",
            PRIVATE,
            "--wallet-encryption",
            "none"
        ])
        .status
        .success()
    );
    // Make it look like a directory from before the policy existed.
    let path = dir.join("node.toml");
    let legacy: String = std::fs::read_to_string(&path)
        .unwrap()
        .replace("[wallet]\nencryption = \"none\"\n", "");
    assert!(!legacy.contains("[wallet]"));
    std::fs::write(&path, &legacy).unwrap();
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();

    for cmd in [&["address"][..], &["check"][..], &["init"][..]] {
        let mut args = cmd.to_vec();
        args.extend(["--dir", d(&dir)]);
        let o = run(&args);
        assert!(o.status.success(), "{cmd:?}: {}", text(&o));
        assert!(
            text(&o).contains("no explicit wallet encryption policy"),
            "{cmd:?} did not warn: {}",
            text(&o)
        );
        // The property, after every single command rather than once at the end.
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            legacy,
            "{cmd:?} rewrote node.toml"
        );
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "{cmd:?} rewrote the wallet"
        );
    }

    // `address` keeps its one-line stdout.
    let o = run(&["address", "--dir", d(&dir)]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 1);
    // init with a choice does not add one.
    let o = run(&[
        "init",
        "--dir",
        d(&dir),
        "--network",
        PRIVATE,
        "--wallet-encryption",
        "none",
    ]);
    assert!(!o.status.success());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        legacy,
        "node.toml untouched"
    );
    assert_eq!(
        std::fs::read(dir.join("wallet.vwlt")).unwrap(),
        wallet,
        "wallet untouched"
    );
}

/// ON THE PARTICIPANT NETWORK A MISSING POLICY IS REFUSED, NOT WARNED.
///
/// The legacy-directory tolerance above is for local directories. On
/// `veltris-public-testnet-1` -- the network a participant actually joins, and
/// the one `init` chooses when `--network` is absent now that this build
/// carries the launch values -- a `node.toml` with no `[wallet]` encryption
/// setting does not get a warning and a wallet. It is refused, and the refusal
/// says what to add.
///
/// This is the stricter half of the same protection, and it had no test. It is
/// what makes the pinning in the test above necessary rather than cosmetic.
#[test]
fn a_missing_policy_is_refused_outright_on_the_public_testnet() {
    let dir = scratch("public_nopolicy").join("node");
    // No --network: this must land on the public testnet, and the test asserts
    // that rather than assuming it.
    assert!(
        run(&["init", "--dir", d(&dir), "--wallet-encryption", "none"])
            .status
            .success()
    );
    let path = dir.join("node.toml");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        written.contains("veltris-public-testnet-1"),
        "PRECONDITION: a bare `init` should target the public testnet; got:\n{written}"
    );

    // Strip the policy, as a directory from before it existed would be.
    let legacy = written.replace("[wallet]\nencryption = \"none\"\n", "");
    assert!(!legacy.contains("[wallet]"));
    std::fs::write(&path, &legacy).unwrap();
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();

    for cmd in ["address", "check", "status"] {
        let o = run(&[cmd, "--dir", d(&dir)]);
        let t = text(&o);
        assert!(
            !o.status.success(),
            "{cmd} opened a public-testnet wallet with no encryption policy: {t}"
        );
        assert!(t.contains("[wallet]"), "{cmd} should say what to add: {t}");
        // And it refused without touching anything.
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            legacy,
            "{cmd} rewrote node.toml"
        );
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "{cmd} rewrote the wallet"
        );
    }

    // THE CONTROL: the same directory with the policy restored works, so the
    // refusals above are about the missing policy and nothing else.
    std::fs::write(&path, &written).unwrap();
    let o = run(&["check", "--dir", d(&dir)]);
    assert!(
        o.status.success(),
        "the control failed, so the refusals above prove nothing: {}",
        text(&o)
    );
}

/// THE CYCLE 10 PROTECTION, asserted by what is on disk afterwards.
///
/// A read-only command must not initialise anything. `start_address_and_status_
/// never_initialise` covers an *empty* directory; this covers the harder case,
/// an initialised directory whose chain does not exist yet -- which is every
/// directory between `init` and the first `start`. Creating the chain there
/// would also take the exclusive chain lock, which is what made a read-only
/// `status` able to kill a starting node.
///
/// The control is `check`: it is read-only too, it does not need a chain, and
/// it succeeds on the same directory. So the refusal below is specific to the
/// chain-reporting path and is not `status` failing for some unrelated reason.
#[test]
fn status_will_not_create_a_missing_chain_in_an_initialised_directory() {
    let dir = scratch("nochain").join("node");
    assert!(
        run(&["init", "--dir", d(&dir), "--wallet-encryption", "none"])
            .status
            .success()
    );
    let toml = std::fs::read(dir.join("node.toml")).unwrap();
    let wallet = std::fs::read(dir.join("wallet.vwlt")).unwrap();

    // PRECONDITION: initialised, and no chain.
    assert!(
        dir.join("node.toml").exists(),
        "the directory is initialised"
    );
    let chain = dir.join("chain");
    assert!(!chain.exists(), "PRECONDITION: `init` creates no chain");

    // Twice, because a command that creates state on the first call and then
    // reports happily on the second would pass a single-shot check.
    for attempt in 1..=2 {
        let o = run(&["status", "--dir", d(&dir)]);
        assert!(
            !o.status.success(),
            "attempt {attempt}: status reported on a chain that does not exist: {}",
            text(&o)
        );
        // The protection, as a fact about the filesystem.
        assert!(
            !chain.exists(),
            "attempt {attempt}: status created the chain directory"
        );
        assert_eq!(
            std::fs::read(dir.join("node.toml")).unwrap(),
            toml,
            "attempt {attempt}: status rewrote node.toml"
        );
        assert_eq!(
            std::fs::read(dir.join("wallet.vwlt")).unwrap(),
            wallet,
            "attempt {attempt}: status rewrote the wallet"
        );
    }

    // THE CONTROL. `check` is read-only and chain-independent, and it works on
    // this very directory -- so the refusals above are about initialising a
    // chain, not about the directory being unusable.
    let o = run(&["check", "--dir", d(&dir)]);
    assert!(
        o.status.success(),
        "the control failed, so the test above proves nothing: {}",
        text(&o)
    );
    assert!(!chain.exists(), "`check` created the chain directory");
}

#[test]
fn check_reports_a_policy_mismatch() {
    let dir = scratch("mismatch").join("node");
    assert!(
        run(&["init", "--dir", d(&dir), "--wallet-encryption", "none"])
            .status
            .success()
    );
    let path = dir.join("node.toml");
    let t = std::fs::read_to_string(&path)
        .unwrap()
        .replace("encryption = \"none\"", "encryption = \"passphrase\"");
    std::fs::write(&path, t).unwrap();
    let o = run(&["check", "--dir", d(&dir)]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("but the wallet file is plaintext"),
        "{}",
        text(&o)
    );
    let o = run(&["start", "--dir", d(&dir)]);
    assert!(!o.status.success());
}
