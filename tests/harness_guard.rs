//! The guard on `harness/`, the imported Windows regression harness.
//!
//! The harness is PowerShell and Node, so `cargo test` cannot run it. What
//! cargo CAN do is run on every commit, which is what this file is for: the
//! import came with four protections and a privacy property, and none of them
//! survives on goodwill. Each check below carries a negative control that
//! feeds the detector a synthetic positive and asserts it fires, because a
//! detector that never fires passes a clean tree and a compromised one alike
//! -- Cycle 16 found a defect in verification code that had been passing while
//! wrong, and Cycle 25 found a check that had NEVER executed.
//!
//! What this file does NOT do: run the harness, establish that the harness is
//! correct, or re-derive any past acceptance result. It asserts properties of
//! the harness as committed source.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn harness_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("harness")
}

/// Every file under `harness/`, repo-relative with forward slashes, with its
/// text. Binary files would be a finding in themselves, so a file that is not
/// UTF-8 is reported rather than skipped.
fn harness_files() -> BTreeMap<String, String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).expect("harness/ is missing from the checkout") {
            let p = e.expect("a harness/ entry could not be read").path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
    let root = harness_root();
    let mut paths = Vec::new();
    walk(&root, &mut paths);
    assert!(
        paths.len() >= 41,
        "harness/ holds {} files; the import was 40 plus a README, so files have gone missing",
        paths.len()
    );
    let base = Path::new(env!("CARGO_MANIFEST_DIR"));
    paths
        .into_iter()
        .map(|p| {
            let rel = p
                .strip_prefix(base)
                .expect("a harness file outside the crate")
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read(&p).expect("a harness file could not be read");
            let text = String::from_utf8(text)
                .unwrap_or_else(|_| panic!("{rel} is not UTF-8; the harness is text only"));
            (rel, text)
        })
        .collect()
}

// =====================================================================
// THE DETECTORS
//
// Each is a plain function over one file's text so that the negative
// controls can call exactly the code the real check calls. A control that
// exercises a reimplementation of the detector proves nothing about the
// detector.
// =====================================================================

fn finds_private_key(text: &str) -> bool {
    text.contains("PRIVATE KEY-----") || text.contains("BEGIN OPENSSH PRIVATE KEY")
}

/// A literal passphrase or password assignment. Not `$x = Read-Host`, not a
/// GUID built at run time: a quoted literal on the right-hand side.
fn finds_credential_literal(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    for key in ["passphrase", "password", "apikey", "api_key", "authtoken"] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(key) {
            let at = from + i + key.len();
            let rest = lower[at..].trim_start_matches([' ', '\t', ':']);
            if let Some(after_eq) = rest.strip_prefix('=') {
                let v = after_eq.trim_start();
                // A quoted literal of real length, not '' and not a variable.
                if (v.starts_with('"') || v.starts_with('\''))
                    && v.len() > 9
                    && !v[1..].starts_with('$')
                {
                    return true;
                }
            }
            from = at;
        }
    }
    false
}

/// A path naming a specific user's home directory. The harness must be
/// runnable by somebody who is not the person holding this laptop.
fn finds_host_path(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("c:\\\\users\\\\") || lower.contains("c:\\users\\") || lower.contains("/home/")
}

/// A `.onion` service identity. The one in the harness is a fixture whose own
/// text says so; a real 56-character v3 address would be a live identity.
///
/// The label length floor is load-bearing and was found by running this: four
/// harness files contain the bare suffix `.onion` inside strings like `'*.onion'`
/// and prose, and a detector without the floor flags all four. A detector that
/// is permanently red is a detector somebody switches off, so the floor is 16 --
/// v2 addresses were 16 characters and v3 are 56, and no real address is shorter.
fn finds_real_onion(text: &str) -> bool {
    const SUFFIX: &str = ".onion";
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter(|t| t.ends_with(SUFFIX) && t.len() >= 16 + SUFFIX.len())
        .any(|t| !t.contains("example") && !t.contains("notreal") && !t.contains("invalid"))
}

/// A `pointerMutations` switch left armed. These restore historical fail-open
/// consumers one at a time; armed in a commit, the build-identity check that
/// found every stale-binary defect this project has would silently stop
/// checking.
fn finds_armed_mutation(text: &str) -> bool {
    !armings(text).is_empty()
}

/// Every line that arms a mutation, as (1-based line number, mutation name).
fn armings(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let t = l.trim();
            if t.starts_with("//") || t.starts_with('*') || !t.contains("= true") {
                return None;
            }
            let at = t.find("pointerMutations.")? + "pointerMutations.".len();
            let name: String = t[at..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            (!name.is_empty()).then_some((i + 1, name))
        })
        .collect()
}

// =====================================================================
// THE CHECKS
// =====================================================================

#[test]
fn no_harness_file_carries_credentials_a_host_path_or_a_live_onion() {
    let files = harness_files();
    let mut bad: Vec<String> = Vec::new();
    for (name, text) in &files {
        if finds_private_key(text) {
            bad.push(format!("{name}: private key material"));
        }
        if finds_credential_literal(text) {
            bad.push(format!("{name}: a literal credential assignment"));
        }
        if finds_real_onion(text) {
            bad.push(format!("{name}: a .onion address that is not a fixture"));
        }
    }
    assert!(
        bad.is_empty(),
        "the harness must not carry secrets:\n  {}",
        bad.join("\n  ")
    );

    // The host-path check is reported separately because the import landed
    // with one KNOWN instance, recorded in harness/README.md. The assertion
    // is that the set has not GROWN: a second one is a new defect, and
    // closing the first must shrink this list rather than leave it.
    //
    // CLOSED 2026-12-18. build-provenance.test.mjs took its signed-release and
    // rebuild defaults from os.homedir() and os.tmpdir() instead of spelling out
    // an account, so the same files resolve on this host and the harness names
    // no machine. The list is now empty, and this assertion is what keeps it
    // that way: any harness file that reintroduces a host path fails here.
    let hosts: Vec<&String> = files
        .iter()
        .filter(|(_, t)| finds_host_path(t))
        .map(|(n, _)| n)
        .collect();
    assert!(
        hosts.is_empty(),
        "a harness file names one machine's home directory; the known instance \
         was closed on 2026-12-18 and this set must stay empty: {hosts:?}"
    );
}

/// The control suite is the ONE file allowed to arm a mutation, because arming
/// one and asserting the check then fails is what makes it a negative control.
const MUTATION_CONTROL_SUITE: &str = "harness/tests/build-identity.test.mjs";

#[test]
fn no_pointer_mutation_is_committed_armed() {
    let files = harness_files();
    let armed: Vec<&String> = files
        .iter()
        .filter(|(n, t)| n.as_str() != MUTATION_CONTROL_SUITE && finds_armed_mutation(t))
        .map(|(n, _)| n)
        .collect();
    assert!(
        armed.is_empty(),
        "a pointerMutations switch is committed ARMED outside the control \
         suite, which disables the build-identity protection it restores a \
         defect in: {armed:?}"
    );

    // And the table itself is still there to be armed. A commit that deleted
    // it would pass the check above by having nothing to find.
    let t = &files["harness/tests/build-identity.mjs"];
    for m in [
        "ExistenceOnly",
        "NoRunIdentity",
        "NoArtefactRecheck",
        "NoExpectationRequired",
        "NoLocationBoundary",
        "NoRecordCompleteness",
    ] {
        assert!(
            t.contains(m),
            "the {m} mutation is gone from build-identity.mjs, so the negative \
             control for the defect it restores no longer exists"
        );
    }
}

/// Armings that could leave a mutation armed across an assertion.
///
/// The property that matters is not "a `finally` is present" -- that was this
/// check's first formulation, and the suite failed it four times while being
/// correct. There are two safe shapes and the suite uses both:
///
///   (a) `arm; try { assert } finally { disarm }`  -- BI65x. The assertion runs
///       while armed, so the release has to be unconditional.
///   (b) `arm; capture; disarm; assert`            -- BI75x. Nothing that can
///       throw runs while armed, so no `finally` is needed; the results are
///       captured and asserted after the flag is back off.
///
/// So the real rule is: the disarm must come before any assertion that runs
/// while the flag is armed, or a `finally` must release it regardless. An
/// arming that is followed by a `t(` call before its own disarm, with no
/// `finally`, is the unsafe case -- a throw there leaves the mutation armed
/// for every later assertion in the same process, and the suite goes on
/// reporting passes with the protection switched off.
fn unreleased_armings(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    armings(text)
        .into_iter()
        .filter_map(|(line_no, name)| {
            let window = &lines[line_no..lines.len().min(line_no + 40)];
            let disarm = format!("pointerMutations.{name} = false");
            let disarm_at = window.iter().position(|l| l.contains(&disarm));
            let assert_at = window
                .iter()
                .position(|l| l.trim_start().starts_with("t('") || l.contains(" t('"));
            let has_finally = window.iter().any(|l| l.contains("finally"));

            let Some(d) = disarm_at else {
                return Some(format!("{name} armed at line {line_no} and never disarmed"));
            };
            // Shape (b): disarmed before anything could throw an assertion.
            if assert_at.is_none_or(|a| d < a) {
                return None;
            }
            // Shape (a): an assertion runs while armed, so demand the finally.
            has_finally.then_some(()).map_or(
                Some(format!(
                    "{name} armed at line {line_no}: an assertion runs while it is \
                     armed and the disarm is not in a finally, so a throw there \
                     leaves it armed for the rest of the run"
                )),
                |()| None,
            )
        })
        .collect()
}

/// Inside the control suite, no mutation stays armed across an assertion.
///
/// This is the property a blanket exemption for the control suite would have
/// thrown away. The mutations are module-level switches, so one armed and not
/// restored stays armed for every assertion that follows it in the same
/// process, and the suite keeps reporting passes with the protection switched
/// off -- a failure mode that looks exactly like success.
///
/// The suite also asserts this itself, at BI758: "every mutation flag is back
/// OFF after these controls". That check runs only when the suite runs, on
/// Windows, with node installed. This one runs on every commit.
#[test]
fn no_mutation_in_the_control_suite_stays_armed_across_an_assertion() {
    let files = harness_files();
    let text = &files[MUTATION_CONTROL_SUITE];
    let lines: Vec<&str> = text.lines().collect();
    let armed = armings(text);
    assert!(
        armed.len() >= 6,
        "the control suite arms {} mutations; the import armed 7, so controls \
         have been removed",
        armed.len()
    );

    let _ = &lines;
    let unreleased = unreleased_armings(text);
    assert!(
        unreleased.is_empty(),
        "a mutation is armed and not released in a finally, so it stays armed \
         for every later assertion in the same process:\n  {}",
        unreleased.join("\n  ")
    );
}

#[test]
fn the_four_named_protections_are_still_present() {
    let files = harness_files();
    // (file, symbol, what its loss would re-open)
    let required = [
        (
            "harness/tests/build-identity.mjs",
            "buildWithIdentity",
            "a failed cargo build leaving a stale executable at the path",
        ),
        (
            "harness/tests/build-identity.mjs",
            "validateBuildPointer",
            "a build pointer accepted without re-reading the artefact",
        ),
        (
            "harness/tests/build-identity.mjs",
            "invalidateBuildPointer",
            "a pointer retained across runs",
        ),
        (
            "harness/tests/build-identity.mjs",
            "publishBuildPointer",
            "a pointer written without a run identity",
        ),
        (
            "harness/tests/build-identity.test.mjs",
            "pointerMutations.NoLocationBoundary = true",
            "the negative control for an artefact outside every build directory",
        ),
        (
            "harness/tests/build-identity.test.mjs",
            "pointerMutations.ExistenceOnly = true",
            "the negative control for executable replacement",
        ),
        (
            "harness/Invoke-VeltrisRegression.ps1",
            "Suite-outcome classification",
            "a suite that ran zero assertions counting as passed",
        ),
        // The classification itself, which the import proposal's inventory
        // left out entirely. Without this file the runner cannot even start,
        // and the protection the decision names last would have been the one
        // thing the import did not bring.
        (
            "harness/VeltrisSuiteState.ps1",
            "Zero assertions is zero evidence",
            "a suite reporting no assertions at all being counted as passed",
        ),
        (
            "harness/VeltrisSuiteState.ps1",
            "NotExecuted",
            "the distinction between a suite that passed and one that never ran",
        ),
    ];
    for (file, symbol, reopens) in required {
        let text = files
            .get(file)
            .unwrap_or_else(|| panic!("{file} is missing from harness/"));
        assert!(
            text.contains(symbol),
            "{file} no longer contains `{symbol}`; losing it re-opens: {reopens}"
        );
    }
}

/// Nothing arrives in `harness/` unaudited. Every file is either covered by
/// the origin manifest or named in the short allow-list below, so adding a
/// suite is a deliberate act that shows up in review.
#[test]
fn the_origin_manifest_covers_every_harness_file() {
    let files = harness_files();
    let manifest = std::fs::read_to_string(harness_root().join("MANIFEST.sha256"))
        .expect("harness/MANIFEST.sha256 is missing");
    let listed: Vec<&str> = manifest
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_whitespace().nth(1))
        .collect();
    assert_eq!(
        listed.len(),
        40,
        "the origin manifest should list all 40 imported files"
    );

    let allowed_outside_manifest = [
        "harness/README.md",
        "harness/MANIFEST.sha256",
        // Added by this repository, not imported, and therefore not in the
        // origin manifest. Both are covered by MANIFEST.current.sha256 and by
        // `every_divergence_from_the_import_is_explained` below.
        "harness/MANIFEST.current.sha256",
        "harness/CHANGES-SINCE-IMPORT.md",
        // Imported LATER than the 40-file import, from the same frozen snapshot
        // family, and therefore absent from the origin manifest -- which stays a
        // record of that import and is not edited to agree with the tree. It does
        // not escape auditing: its frozen digest is pinned by
        // `the_late_imported_comparator_matches_its_frozen_origin` below.
        "harness/Compare-VeltrisBuild.mjs",
    ];
    let uncovered: Vec<&String> = files
        .keys()
        .filter(|n| {
            !listed.contains(&n.as_str()) && !allowed_outside_manifest.contains(&n.as_str())
        })
        .collect();
    assert!(
        uncovered.is_empty(),
        "these harness files are in neither the origin manifest nor the \
         allow-list, so they entered the tree unaudited: {uncovered:?}"
    );
}

// =====================================================================
// NEGATIVE CONTROLS
//
// Every detector above, fed a synthetic positive. Without these, a detector
// that can never fire reports a clean harness forever. The five cases the
// import decision names by hand -- stale executables, failed source
// fingerprinting, missing cargo output, wrong build locations, executable
// replacement -- are controlled in the harness's own suite, by arming the
// mutation for each and asserting the check then refuses; these controls are
// for the guard, which is what protects those from being switched off.
// =====================================================================

#[test]
fn control_every_detector_fires_on_a_synthetic_positive() {
    assert!(
        finds_private_key("-----BEGIN RSA PRIVATE KEY-----\nAAAA\n"),
        "the private-key detector did not fire on a key block"
    );
    assert!(
        finds_credential_literal("$passphrase = 'hunter2hunter2'"),
        "the credential detector did not fire on a literal passphrase"
    );
    assert!(
        finds_credential_literal("const apiKey = \"sk-not-a-real-key\";"),
        "the credential detector did not fire on an api key"
    );
    assert!(
        finds_host_path("const p = 'C:\\Users\\exampleuser\\AppData\\Local\\Temp\\x.exe';"),
        "the host-path detector did not fire on a user home path"
    );
    assert!(
        finds_real_onion("$ONION = 'abcdefghijklmnopqrstuvwxyz234567abcdefghijklmnopqrstuv.onion'"),
        "the onion detector did not fire on a v3 address"
    );
    assert!(
        finds_armed_mutation("  pointerMutations.ExistenceOnly = true;"),
        "the armed-mutation detector did not fire on an armed switch"
    );
    assert_eq!(
        armings("  pointerMutations.NoLocationBoundary = true;")
            .first()
            .map(|(_, n)| n.as_str()),
        Some("NoLocationBoundary"),
        "the arming detector did not recover the mutation's name"
    );
    // THE unsafe shape: an assertion runs while armed and the disarm that
    // follows it is not in a finally, so a throw at that assertion leaves the
    // mutation armed for every later assertion in the process.
    assert_eq!(
        unreleased_armings(
            "pointerMutations.ExistenceOnly = true;\n\
             t('X1', 'something', check());\n\
             pointerMutations.ExistenceOnly = false;\n"
        )
        .len(),
        1,
        "an assertion inside the armed window with no finally must be flagged"
    );
    assert_eq!(
        unreleased_armings("pointerMutations.ExistenceOnly = true;\ncheck();\n").len(),
        1,
        "an arming with no disarm at all must count as unreleased"
    );
}

#[test]
fn control_no_detector_fires_on_what_the_harness_legitimately_contains() {
    // Each of these is a real line, or the shape of one, from the imported
    // files. A detector that flagged them would make the guard useless by
    // being permanently red, which is how a check gets disabled.
    assert!(
        !finds_credential_literal("$TestSecret = 'cycle7-fixture-' + [System.Guid]::NewGuid()"),
        "a per-run GUID fixture is not a committed credential"
    );
    assert!(
        !finds_credential_literal("$passphrase = $env:VELTRIS_TEST_PASSPHRASE"),
        "reading a passphrase from the environment is not a committed credential"
    );
    assert!(
        !finds_real_onion("'vltrbootstrapexampleonionaddressnotrealaaaaaaaaaaaaaaaaaaaaaa.onion'"),
        "the synthetic fixture onion must not be flagged"
    );
    assert!(
        !finds_armed_mutation("  /** Arming this re-opens the fail-open path. = true */"),
        "a comment describing arming is not an armed switch"
    );
    assert!(
        !finds_armed_mutation("  ExistenceOnly: false,"),
        "a disarmed switch must not be flagged"
    );
    // Shape (a), BI65x: the assertion runs armed, but a finally releases it.
    assert!(
        unreleased_armings(
            "pointerMutations.ExistenceOnly = true;\n\
             try {\n  t('X1', 'armed behaviour', check());\n} finally {\n  \
             pointerMutations.ExistenceOnly = false;\n}\n"
        )
        .is_empty(),
        "the arm/try/finally/disarm shape must not be flagged"
    );
    // Shape (b), BI75x: capture while armed, disarm, then assert. No finally
    // is needed because nothing that throws runs while the flag is on. This
    // case is why the check is not simply "a finally is present": the suite
    // failed that formulation four times while being correct.
    assert!(
        unreleased_armings(
            "pointerMutations.NoLocationBoundary = true;\n\
             const mut = validate();\n\
             pointerMutations.NoLocationBoundary = false;\n\
             const fixed = validate();\n\
             t('X1', 'the defect returns', mut.ok === true);\n"
        )
        .is_empty(),
        "capture-then-disarm-then-assert is safe and must not be flagged"
    );
    // The bare suffix, which four harness files contain inside strings like
    // '*.onion' and in prose. Flagging these is what made the first run of
    // this guard red, and a permanently red guard gets switched off.
    assert!(
        !finds_real_onion("if ($line -match '\\.onion') { }"),
        "the bare .onion suffix is not a service identity"
    );
    assert!(
        !finds_private_key("# A Veltris wallet has no HD derivation and no seed phrase"),
        "prose about the absence of key material is not key material"
    );
    assert!(
        !finds_host_path("$pointer = Join-Path $env:LOCALAPPDATA 'Veltris'"),
        "an environment-derived path is portable and must not be flagged"
    );
}

// =====================================================================
// PROVENANCE AFTER A DELIBERATE CHANGE
//
// The origin manifest's own header says a later change must make its line FAIL
// and must be explained by a commit, not by editing the manifest to agree. Two
// commits into the harness's life that stopped being hypothetical:
// node-lifecycle.tests.ps1 was corrected to the verified Git contract, so its
// origin line now fails on purpose.
//
// A rule nothing enforces is a comment. These two tests are the enforcement:
// a file may diverge from the import, but only if the ledger says which file,
// which digest it had, which digest it has, and why. A divergence with no entry
// is indistinguishable from a quiet edit, which is the thing the manifest
// exists to make impossible.
// =====================================================================

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

/// (path, recorded digest) for every body line of a manifest.
fn manifest_entries(name: &str) -> Vec<(String, String)> {
    let text = std::fs::read_to_string(harness_root().join(name))
        .unwrap_or_else(|e| panic!("harness/{name} is missing or unreadable: {e}"));
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let digest = it.next()?.to_string();
            // `sha256sum` writes a binary-mode marker before the path.
            let path = it.next()?.trim_start_matches('*').to_string();
            Some((path, digest))
        })
        .collect()
}

#[test]
fn every_divergence_from_the_import_is_explained() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let ledger = std::fs::read_to_string(harness_root().join("CHANGES-SINCE-IMPORT.md")).expect(
        "harness/CHANGES-SINCE-IMPORT.md is missing: it is where a divergence is explained",
    );

    let mut diverged: Vec<(String, String, String)> = Vec::new();
    for (path, origin) in manifest_entries("MANIFEST.sha256") {
        let bytes = std::fs::read(root.join(&path))
            .unwrap_or_else(|e| panic!("{path} is in the origin manifest but unreadable: {e}"));
        let now = sha256_hex(&bytes);
        if now != origin {
            diverged.push((path, origin, now));
        }
    }

    // Each divergence must name the file, BOTH digests, and a reason. Checking
    // for the digests and not merely the path is deliberate: a ledger entry
    // that named the file but carried a stale digest pair would let a second,
    // unexplained edit hide behind the first explanation.
    let mut unexplained = Vec::new();
    for (path, origin, now) in &diverged {
        let named = ledger.contains(path.as_str());
        let has_origin = ledger.contains(origin.as_str());
        let has_now = ledger.contains(now.as_str());
        if !(named && has_origin && has_now) {
            unexplained.push(format!(
                "{path}: ledger names it = {named}, records the origin digest = \
                 {has_origin}, records the current digest = {has_now}"
            ));
        }
    }
    assert!(
        unexplained.is_empty(),
        "these harness files no longer match the frozen snapshot they were \
         imported from, and harness/CHANGES-SINCE-IMPORT.md does not fully \
         account for them. Explain the change there -- do NOT edit \
         harness/MANIFEST.sha256 to agree with it:\n  {}",
        unexplained.join("\n  ")
    );
}

#[test]
fn the_current_manifest_describes_the_working_tree_and_covers_every_file() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let entries = manifest_entries("MANIFEST.current.sha256");
    assert!(
        !entries.is_empty(),
        "harness/MANIFEST.current.sha256 has no entries"
    );

    let mut wrong = Vec::new();
    for (path, recorded) in &entries {
        match std::fs::read(root.join(path)) {
            Ok(bytes) => {
                let now = sha256_hex(&bytes);
                if &now != recorded {
                    wrong.push(format!("{path}: recorded {recorded}, found {now}"));
                }
            }
            Err(e) => wrong.push(format!("{path}: listed but unreadable ({e})")),
        }
    }
    assert!(
        wrong.is_empty(),
        "the current manifest does not describe the working tree:\n  {}",
        wrong.join("\n  ")
    );

    // And it must cover everything, or a new file could arrive uncovered by
    // either manifest. The manifest cannot list its own digest.
    let listed: Vec<&str> = entries.iter().map(|(p, _)| p.as_str()).collect();
    let files = harness_files();
    let uncovered: Vec<&String> = files
        .keys()
        .filter(|n| {
            !listed.contains(&n.as_str()) && n.as_str() != "harness/MANIFEST.current.sha256"
        })
        .collect();
    assert!(
        uncovered.is_empty(),
        "these harness files are in no manifest at all: {uncovered:?}"
    );
}

/// The comparator was imported after the original 40 files, so the origin
/// manifest does not cover it and the allow-list lets it sit in `harness/`. That
/// exemption would be a hole if nothing checked its bytes, so its frozen digest
/// is pinned here.
///
/// The value is the one carried byte-for-byte by the CYCLE20, CYCLE24, CYCLE26 and
/// CYCLE27 review snapshots. If this fails, either the file was edited in this
/// tree or it was taken from somewhere other than the frozen snapshots -- and a
/// provenance comparator that cannot account for itself is worth nothing.
#[test]
fn the_late_imported_comparator_matches_its_frozen_origin() {
    const FROZEN: &str = "933ce83a864ca19c59ab4b9832966a891d454df4a406e5c66390a488bf2768f0";
    let path = harness_root().join("Compare-VeltrisBuild.mjs");
    let bytes = std::fs::read(&path).expect("harness/Compare-VeltrisBuild.mjs is missing");
    assert_eq!(
        sha256_hex(&bytes),
        FROZEN,
        "harness/Compare-VeltrisBuild.mjs does not match the frozen snapshot it was \
         imported from; it is {} bytes here",
        bytes.len()
    );
}
