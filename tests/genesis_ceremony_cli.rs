//! The public genesis ceremony commands (`veltris-ops genesis-grind`,
//! `genesis-verify`) through the real binary. Only refusals and rejections run
//! here: grinding the shipped target at the 16 MiB proof of work takes seconds
//! to minutes, and the accepting path is proven in `econ_node::ceremony` against
//! a low-difficulty copy of the same profile, through the same code
//! (`tests/ops_genesis_cli.rs` checks the commands against the shipped profile).

use std::process::{Command, Output};

const OPS: &str = env!("CARGO_BIN_EXE_veltris-ops");
const PUBLIC: &str = "veltris-public-testnet-1";

fn ops(args: &[&str]) -> Output {
    Command::new(OPS)
        .args(args)
        .output()
        .expect("run veltris-ops")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn zeros() -> String {
    "0".repeat(64)
}

#[test]
fn verify_names_the_public_network_and_its_shipped_target_and_rejects_a_bad_genesis() {
    let h = zeros();
    let o = ops(&[
        "genesis-verify",
        "--network",
        PUBLIC,
        "--timestamp",
        "1800000000",
        "--nonce",
        "0",
        "--hash",
        &h,
    ]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(2), "{t}");
    assert!(t.contains("INVALID"), "{t}");
    assert!(t.contains(&format!("network      {PUBLIC}")), "{t}");
    assert!(t.contains("target       2^248"), "{t}");
    assert!(
        t.contains("does not meet the network's genesis target"),
        "{t}"
    );
}

/// PRESERVED AS EVIDENCE. Do not delete, and do not "fix" by relaxing it.
///
/// This is precondition **C-2** of `docs/release/Genesis-Ceremony.md` as
/// originally written and recorded as *met*: the ceremony commands "accept only
/// `veltris-public-testnet-1`". It passed until Cycle 8 B-1 widened
/// `ceremony::check_profile` to admit mainnet's `GenesisSource::FrozenLaunch`,
/// after which this test was the only thing in the tree still asserting C-2 --
/// and it asserted it by *performing the forbidden operation*: the refusal it
/// expects never came, so the loop below ran a real mainnet genesis grind at
/// the 2^243 target for **7 hours 25 minutes** (16,000 nonces, one core) before
/// failing on the message. A control that silently becomes seven hours of the
/// thing it forbids is worse than no control.
///
/// IT IS IGNORED RATHER THAN CHANGED because its text is the historical record
/// of what C-2 promised, and rewriting it to match today's source would erase
/// the evidence that the promise changed. It is superseded, not satisfied, by
/// `tests/mainnet_ceremony_authorization.rs`, which keeps the reviewed Cycle 8
/// algorithm and gates the *authority* to invoke it:
///
///   * mainnet grinding is now refused before any hashing unless an operator
///     authorization record names this exact network and timestamp and two
///     different people (C-6), so the hazard above cannot recur;
///   * the public testnet's behaviour is asserted unchanged;
///   * every test there is bounded and none can start a search that does not
///     end in seconds.
///
/// The one assertion below that still holds is the exit code: an unauthorized
/// mainnet grind does exit 1. Only the message differs, because the reason is
/// now "no authorization record" rather than "this tool serves only the public
/// testnet". See `docs/release/Mainnet-Ceremony-Authorization-Boundary.md` §0.
#[test]
#[ignore = "historical C-2 record; superseded by tests/mainnet_ceremony_authorization.rs"]
fn historical_c2_every_other_network_is_refused_by_both_commands() {
    let h = zeros();
    for net in [
        "veltris-private-testnet-1",
        "veltris-mainnet",
        "testnet",
        "devnet",
    ] {
        for args in [
            vec![
                "genesis-grind",
                "--network",
                net,
                "--timestamp",
                "1800000000",
            ],
            vec![
                "genesis-verify",
                "--network",
                net,
                "--timestamp",
                "1800000000",
                "--nonce",
                "0",
                "--hash",
                &h,
            ],
        ] {
            let o = ops(&args);
            let t = text(&o);
            assert_eq!(o.status.code(), Some(1), "{net}: {t}");
            assert!(
                t.contains("serves only `veltris-public-testnet-1`"),
                "{net}: {t}"
            );
        }
    }
}

#[test]
fn missing_or_misplaced_inputs_are_refused_before_any_hashing() {
    for (args, why) in [
        (
            vec!["genesis-grind", "--timestamp", "1800000000"],
            "--network is required",
        ),
        (vec!["genesis-grind", "--network", PUBLIC], "--timestamp"),
        (
            vec!["genesis-grind", "--network", PUBLIC, "--timestamp", "0"],
            "not 0",
        ),
        (
            vec![
                "genesis-grind",
                "--network",
                PUBLIC,
                "--timestamp",
                "1",
                "--nonce",
                "3",
            ],
            "belong to genesis-verify",
        ),
        (
            vec!["genesis-verify", "--network", PUBLIC, "--timestamp", "1"],
            "--nonce",
        ),
        (
            vec![
                "genesis-verify",
                "--network",
                PUBLIC,
                "--timestamp",
                "1",
                "--nonce",
                "0",
            ],
            "--hash",
        ),
    ] {
        let o = ops(&args);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(1), "{args:?}: {t}");
        assert!(t.contains(why), "{args:?}: {t}");
    }
    let o = ops(&[
        "genesis-verify",
        "--network",
        PUBLIC,
        "--timestamp",
        "1",
        "--nonce",
        "0",
        "--hash",
        "XYZ",
    ]);
    assert_eq!(o.status.code(), Some(2));
    assert!(text(&o).contains("64 lowercase hexadecimal digits"));
}
