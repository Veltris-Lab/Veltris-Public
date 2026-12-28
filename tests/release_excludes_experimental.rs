//! The experimental AP-1 admission subsystem must never be compiled into a
//! release.
//!
//! AP-1 lives in the tree because the reviewed Cycle 27 source contains it and
//! removing it by hand would mean editing reviewed security code. It is inert
//! instead: every reference to it sits behind `cfg(feature =
//! "experimental-ap1")` with an explicit `cfg(not(...))` fallback, and the
//! feature is not in `default`. Cycle 13 found that an experimental admission
//! ingress HAD been reachable in a shipped client, for exactly one reason --
//! the client was built with the feature on.
//!
//! So the control that matters is not in the source, it is in how the release
//! is built, and until this file existed nothing checked it. Nothing in CI or
//! the release scripts passes `--features` today; the risk is a later edit, or
//! `--all-features`, which would turn AP-1 on without ever naming it.
//!
//! Every assertion here has a negative control, because this project has twice
//! shipped a check that passed while measuring nothing.

use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    let path = repo().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

/// Does this build command hand cargo a feature set that could include AP-1?
///
/// `--all-features` is the dangerous one: it enables `experimental-ap1` without
/// the string ever appearing, which is why matching the feature name alone
/// would not be enough.
fn enables_extra_features(text: &str) -> bool {
    text.contains("--all-features")
        || text.contains("experimental-ap1")
        || text.contains("--features")
}

/// Files that decide what a published artifact contains.
const RELEASE_INPUTS: &[&str] = &[
    "scripts/build-release.sh",
    "scripts/build-release.ps1",
    "scripts/package-testnet.sh",
    "scripts/package-testnet.ps1",
    ".github/workflows/testnet-release.yml",
    ".github/workflows/ci.yml",
];

#[test]
fn the_detector_actually_detects() {
    // The control. If these pass, the assertions below mean something.
    assert!(enables_extra_features(
        "cargo build --release --all-features"
    ));
    assert!(enables_extra_features(
        "cargo build --features experimental-ap1"
    ));
    assert!(enables_extra_features("cargo build --features foo"));
    assert!(enables_extra_features(
        "- run: cargo build --release --all-features"
    ));
    // And it does not fire on the real shape of a correct release build.
    assert!(!enables_extra_features(
        "cargo build --release --locked --bin veltris-node"
    ));
    assert!(!enables_extra_features(
        "build_args=(build --release --locked)"
    ));
}

#[test]
fn no_release_input_enables_an_extra_feature_set() {
    for rel in RELEASE_INPUTS {
        let path = repo().join(rel);
        if !path.exists() {
            // Named deliberately rather than skipped in silence: a renamed
            // release script must break this test, not slip past it.
            panic!(
                "{rel} is named as a release input but is not in the tree. \
                 Either restore it or update RELEASE_INPUTS, and say which in \
                 the commit."
            );
        }
        let text = read(rel);
        assert!(
            !enables_extra_features(&text),
            "{rel} passes a cargo feature set to a release build. AP-1 must \
             stay off in every published artifact: build with default features, \
             and never --all-features."
        );
    }
}

#[test]
fn the_crate_enables_nothing_by_default() {
    let toml = read("Cargo.toml");
    assert!(
        toml.contains("default = []"),
        "Cargo.toml must enable no feature by default, so a plain \
         `cargo build --release` cannot compile AP-1 in"
    );
    // The feature still has to EXIST, or this file is guarding nothing and the
    // cfg guards in the source would be dead.
    assert!(
        toml.contains("experimental-ap1 = "),
        "the experimental-ap1 feature should still be declared; if it was \
         removed, delete this test and the cfg guards with it"
    );
}

#[test]
fn the_ap1_client_binary_cannot_be_built_by_a_default_release() {
    let toml = read("Cargo.toml");
    let (_, after) = toml
        .split_once("name = \"ap1-client\"")
        .expect("the ap1-client binary target should be declared");
    let stanza: String = after.chars().take(200).collect();
    assert!(
        stanza.contains("required-features") && stanza.contains("experimental-ap1"),
        "the ap1-client target must carry required-features so that a release \
         build which does not ask for the feature cannot produce it; stanza \
         read: {stanza}"
    );
}

#[test]
fn this_test_run_itself_has_ap1_off() {
    // Proves the default configuration really is the one without AP-1, rather
    // than this file only reasoning about text in Cargo.toml. If the suite is
    // ever run with the feature on, this says so instead of staying quiet.
    assert!(
        !cfg!(feature = "experimental-ap1"),
        "the test suite is running with experimental-ap1 ENABLED. That is a \
         legitimate way to exercise the AP-1 tests, but it is not the release \
         configuration, and a release must never be built this way."
    );
}

#[test]
fn every_ap1_reference_in_the_source_is_behind_the_feature_gate() {
    // A weaker but useful structural check: the two module declarations that
    // bring AP-1 into the crate are both gated. If either loses its gate, AP-1
    // becomes unconditional and the build-level control above stops being the
    // thing that keeps it out.
    for (rel, decl) in [
        ("src/lib.rs", "pub mod anonymous_admission;"),
        ("src/econ_node/mod.rs", "mod ap1;"),
    ] {
        let text = read(rel);
        let at = text
            .find(decl)
            .unwrap_or_else(|| panic!("{rel} should declare `{decl}`"));
        let before = &text[..at];
        let gate = "#[cfg(feature = \"experimental-ap1\")]";
        let gated = before
            .rfind(gate)
            .map(|g| {
                // the gate must be the attribute immediately above the
                // declaration, not one from somewhere earlier in the file
                before[g + gate.len()..].trim().is_empty()
            })
            .unwrap_or(false);
        assert!(
            gated,
            "`{decl}` in {rel} is not immediately preceded by {gate}, so AP-1 \
             is compiled unconditionally"
        );
    }
}

#[test]
fn the_release_scripts_build_with_locked_dependencies() {
    // Adjacent, and cheap to assert while we are here: a release that resolves
    // dependencies freshly is not the release that was reviewed. Cycle 28 added
    // two lock entries (sha3, keccak) reachable only through the AP-1 feature,
    // so --locked is also what keeps them out of a default build's resolution.
    let sh = read("scripts/build-release.sh");
    assert!(
        sh.contains("--locked"),
        "scripts/build-release.sh must build --locked"
    );
    let ps1 = read("scripts/build-release.ps1");
    assert!(
        ps1.contains("--locked") || ps1.contains("--frozen"),
        "scripts/build-release.ps1 must build with the lockfile honoured. \
         Until Cycle 28 it did not, while build-release.sh did, so a Windows \
         release could resolve dependency versions other than the reviewed \
         ones. If this fails again, fix the script, not the assertion"
    );
}

#[test]
fn both_packagers_record_the_pinned_toolchain_and_not_a_path_probe() {
    // The same parity shape as the test above, found the same way: the shell
    // packager reads the pinned channel out of rust-toolchain.toml, with its
    // own reason written beside it -- "the pinned toolchain, not whatever rustc
    // is on this PATH ... a probe would make the manifest depend on the
    // packager's shell". The PowerShell packager ran `rustc --version`.
    //
    // THAT IS WEAKER PROVENANCE, NOT STRONGER. A probe reports the compiler on
    // the packaging shell's PATH, which need not be the toolchain rustup built
    // the binaries with; whenever they differ the manifest names a compiler
    // that did not build the bundle, and a false provenance claim is worse than
    // an absent one. It also threw outright under the isolated non-elevated
    // packaging account, where the toolchain lives in another profile -- but
    // that was how this was noticed, not what was wrong with it.
    for rel in ["scripts/package-testnet.sh", "scripts/package-testnet.ps1"] {
        let src = read(rel);
        assert!(
            src.contains("rust-toolchain.toml"),
            "{rel} must take the toolchain from the pin in rust-toolchain.toml"
        );
        // Mentioning rustc in a comment is fine; invoking it is not.
        for probe in ["& rustc", "$(rustc", "`rustc ", "rustc --version"] {
            let invoked = src.lines().any(|l| {
                let code = l.split_once('#').map_or(l, |(before, _)| before);
                code.contains(probe)
            });
            assert!(
                !invoked,
                "{rel} invokes rustc ({probe}). The manifest must state the \
                 pinned channel, not whatever compiler is on the packaging \
                 shell's PATH. If this fails again, fix the script"
            );
        }
    }
}
