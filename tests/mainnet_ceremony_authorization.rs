//! The mainnet genesis ceremony authorization gate, driven through the real
//! `veltris-ops` binary and the library.
//!
//! WHAT THESE REPLACE, AND WHY. Cycle 8 B-1 widened `ceremony::check_profile`
//! to admit mainnet's `GenesisSource::FrozenLaunch`. That is right about the
//! algorithm and it added no notion of authority, so precondition C-2 of
//! `docs/release/Genesis-Ceremony.md` -- "accept only
//! `veltris-public-testnet-1`", recorded as *met* -- quietly stopped being
//! true. The only thing still enforcing it was
//! `genesis_ceremony_cli::historical_c2_every_other_network_is_refused_by_both_commands`,
//! preserved there as evidence. When that test met the Cycle 8 source the
//! refusal it expected never arrived, so its assertion became a real 2^243
//! mainnet grind and ran **7 hours 25 minutes** before failing.
//!
//! The boundary is in `docs/release/Mainnet-Ceremony-Authorization-Boundary.md`.
//! Every test here is bounded: nothing in this file can start a search that
//! does not finish in seconds, which is the property the old test lacked.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use veltris::econ_node::ceremony::{self, CEREMONY_ACKNOWLEDGEMENT, CeremonyError};

const OPS: &str = env!("CARGO_BIN_EXE_veltris-ops");
const MAINNET: &str = "veltris-mainnet";
const PUBLIC: &str = "veltris-public-testnet-1";

/// The launch values the public testnet actually ran with, from the sealed
/// ceremony transcript of 2026-11-04.
const PUBLIC_TIMESTAMP: u64 = 1_793_808_250;
const PUBLIC_NONCE: u64 = 28;
const PUBLIC_HASH: &str = "005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab";

/// A mainnet timestamp used only as an argument. No search reaches a hash with
/// it in any test here.
const SOME_TIMESTAMP: u64 = 1_800_000_000;

/// Anything this gate is meant to refuse must refuse *fast*. The whole point is
/// that refusal happens before hashing, and one nonce at mainnet's 2^243 target
/// with a 16 MiB scratchpad takes on the order of a second, so a refusal that
/// took longer than this would mean hashing had begun.
const REFUSAL_BUDGET: Duration = Duration::from_secs(20);

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("vltr_mca_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ops(args: &[&str]) -> (Output, Duration) {
    let started = Instant::now();
    let out = Command::new(OPS)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run veltris-ops");
    (out, started.elapsed())
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// A well-formed record for `network` at `timestamp`.
fn record(dir: &Path, network: &str, timestamp: u64) -> PathBuf {
    write_record(
        dir,
        &format!(
            "# an authorization record\n\
             network = {network}\n\
             timestamp = {timestamp}\n\
             operator = A. Operator\n\
             witness = B. Witness\n\
             acknowledgement = {CEREMONY_ACKNOWLEDGEMENT}\n"
        ),
    )
}

fn write_record(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("authorization.txt");
    let mut f = std::fs::File::create(&path).expect("create record");
    f.write_all(body.as_bytes()).expect("write record");
    path
}

fn d(p: &Path) -> &str {
    p.to_str().unwrap()
}

// ---------------------------------------------------------------------------
// 1. An unauthorized mainnet ceremony is refused BEFORE hashing.
// ---------------------------------------------------------------------------

#[test]
fn an_unauthorized_mainnet_grind_is_refused_before_hashing() {
    let (o, took) = ops(&[
        "genesis-grind",
        "--network",
        MAINNET,
        "--timestamp",
        &SOME_TIMESTAMP.to_string(),
    ]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(
        t.contains("--ceremony-authorization"),
        "the refusal must say what is missing: {t}"
    );
    assert!(t.contains("Nothing was hashed."), "{t}");
    // The property, not a performance note: a refusal that took this long
    // would mean the search had started.
    assert!(
        took < REFUSAL_BUDGET,
        "the refusal took {took:?}, which is long enough that hashing had begun"
    );
    // And it did not print a transcript.
    assert!(
        !t.contains("grind result"),
        "an unauthorized run produced a result: {t}"
    );
}

#[test]
fn every_malformed_record_is_refused_and_each_one_fast() {
    let dir = scratch("malformed");
    let ack = CEREMONY_ACKNOWLEDGEMENT;
    let ts = SOME_TIMESTAMP;

    let cases: Vec<(&str, String)> = vec![
        ("empty", String::new()),
        (
            "no witness -- C-6 is the whole point",
            format!(
                "network = {MAINNET}\ntimestamp = {ts}\noperator = A\nacknowledgement = {ack}\n"
            ),
        ),
        (
            "witness is the operator",
            format!(
                "network = {MAINNET}\ntimestamp = {ts}\noperator = A\nwitness = A\nacknowledgement = {ack}\n"
            ),
        ),
        (
            "a misspelled witness key must not be ignored",
            format!(
                "network = {MAINNET}\ntimestamp = {ts}\noperator = A\nwitnes = B\nacknowledgement = {ack}\n"
            ),
        ),
        (
            "wrong network",
            format!(
                "network = {PUBLIC}\ntimestamp = {ts}\noperator = A\nwitness = B\nacknowledgement = {ack}\n"
            ),
        ),
        (
            "wrong timestamp -- a record cannot be replayed",
            format!(
                "network = {MAINNET}\ntimestamp = {}\noperator = A\nwitness = B\nacknowledgement = {ack}\n",
                ts + 1
            ),
        ),
        (
            "paraphrased acknowledgement",
            format!(
                "network = {MAINNET}\ntimestamp = {ts}\noperator = A\nwitness = B\nacknowledgement = I authorize this.\n"
            ),
        ),
        (
            "duplicated timestamp has no unambiguous meaning",
            format!(
                "network = {MAINNET}\ntimestamp = {ts}\ntimestamp = {ts}\noperator = A\nwitness = B\nacknowledgement = {ack}\n"
            ),
        ),
        (
            "not key = value",
            format!(
                "network {MAINNET}\ntimestamp = {ts}\noperator = A\nwitness = B\nacknowledgement = {ack}\n"
            ),
        ),
        (
            "empty value",
            format!(
                "network = {MAINNET}\ntimestamp = {ts}\noperator =\nwitness = B\nacknowledgement = {ack}\n"
            ),
        ),
    ];

    for (why, body) in cases {
        let path = write_record(&dir, &body);
        let (o, took) = ops(&[
            "genesis-grind",
            "--network",
            MAINNET,
            "--timestamp",
            &ts.to_string(),
            "--ceremony-authorization",
            d(&path),
        ]);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(1), "{why}: {t}");
        assert!(t.contains("REFUSED"), "{why}: {t}");
        assert!(
            !t.contains("grind result"),
            "{why}: a refused run produced a result: {t}"
        );
        assert!(took < REFUSAL_BUDGET, "{why}: refusal took {took:?}");
    }
}

#[test]
fn a_missing_or_directory_record_path_is_refused() {
    let dir = scratch("absent");
    for (why, path) in [
        ("a path that does not exist", dir.join("nope.txt")),
        ("a directory", dir.clone()),
    ] {
        let (o, took) = ops(&[
            "genesis-grind",
            "--network",
            MAINNET,
            "--timestamp",
            &SOME_TIMESTAMP.to_string(),
            "--ceremony-authorization",
            d(&path),
        ]);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(1), "{why}: {t}");
        assert!(t.contains("REFUSED"), "{why}: {t}");
        assert!(took < REFUSAL_BUDGET, "{why}: refusal took {took:?}");
    }
}

// ---------------------------------------------------------------------------
// 2. Public-testnet ceremony behaviour is unchanged.
// ---------------------------------------------------------------------------

#[test]
fn the_public_testnet_needs_no_authorization_record() {
    // The gate must not have been applied to the network the ceremony is for.
    // Checked at the library boundary because the CLI path is a real grind.
    let allowed = ceremony::authorize_grind(PUBLIC, PUBLIC_TIMESTAMP, None)
        .expect("the public testnet needs no record");
    assert!(
        allowed.is_none(),
        "the public testnet should carry no authorization, got {allowed:?}"
    );
}

/// The arguments that verify the published genesis: the real network, its real
/// timestamp, nonce and hash, and `--first`, which checks every preceding
/// nonce is rejected. One list, so the correctness test and the cost test
/// below cannot drift into verifying different things.
fn published_genesis_verification() -> Vec<String> {
    [
        "genesis-verify",
        "--network",
        PUBLIC,
        "--timestamp",
        &PUBLIC_TIMESTAMP.to_string(),
        "--nonce",
        &PUBLIC_NONCE.to_string(),
        "--hash",
        PUBLIC_HASH,
        "--first",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// CORRECTNESS. Every assertion this test has ever made about the published
/// genesis, in every build profile, with no wall clock in it.
///
/// Exercises the real proof-of-work path end to end -- profile construction,
/// `header_pow_hash`, the target comparison -- and the first-from-zero rule,
/// against the values the network actually launched with. 29 hashes at 2^250.
///
/// THE COST ASSERTION USED TO LIVE HERE AND NO LONGER DOES. Nothing about what
/// is verified has changed: the network, timestamp, nonce, hash and the
/// rejection of all 28 preceding nonces are the same values checked the same
/// way. Only the 120-second budget has moved, to the test below, because a
/// wall-clock budget and a correctness claim fail for different reasons and a
/// single verdict over both cannot say which happened.
#[test]
fn the_published_public_testnet_genesis_still_verifies_as_the_first_nonce() {
    let args = published_genesis_verification();
    let (o, took) = ops(&args.iter().map(String::as_str).collect::<Vec<_>>());
    let t = text(&o);
    assert_eq!(o.status.code(), Some(0), "{t}");
    assert!(t.contains("VALID"), "{t}");
    assert!(t.contains(PUBLIC_HASH), "{t}");
    eprintln!(
        "genesis verification: VALID, first-from-zero, 29 nonces at 2^250, measured at {took:?} \
         in the {} profile. THIS FIGURE IS EVIDENCE, NOT A VERDICT -- the budget is asserted by \
         the cost test, in the profile the budget is about.",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// COST. The 120-second budget, unchanged, asserted in the profile it is about.
///
/// WHY THIS IS A RELEASE-PROFILE TEST. The budget exists so that someone who
/// downloads a release and verifies the published genesis is not left waiting.
/// What they run is the release build. 29 full-tier hashes cost about 64
/// milliseconds each there and about two seconds each at `-O0`, so the same
/// 29 hashes measure as follows:
///
/// | build   | machine                             | measured      |
/// |---------|-------------------------------------|---------------|
/// | release | i5-13400F, 16 logical processors    | 1.86 s        |
/// | debug   | i5-13400F, 16 logical processors    | 52.0-52.4 s   |
/// | debug   | windows-latest, 4 vCPU, EPYC 9V74   | 108.0-140.4 s |
///
/// The hosted debug figures straddle the budget: three runs of one commit on
/// consecutive days gave 108.0, 108.2 and 108.9 seconds, and three runs of its
/// parent gave 138.7, 139.4 and 140.4. A criterion cannot be decided by a
/// measurement whose own spread is 29% and brackets it. Those runs are kept as
/// evidence about the environment; they are not evidence about the product,
/// because no participant runs a `-O0` build of the hash function.
///
/// So the budget is asserted where it means something, and in a debug build
/// this test is IGNORED rather than passed -- the harness says `ignored`, and
/// the reason says where to run it. It is not deleted, not widened, and not
/// quietly satisfied: `cargo test --release` asserts it, and so does the
/// hosted check.
///
/// The documented reference environment, the workload and the measurements are
/// in `docs/release/Genesis-Verification-Performance.md`.
#[test]
#[cfg_attr(
    debug_assertions,
    ignore = "a release-profile budget: run it with cargo test --release (see \
              docs/release/Genesis-Verification-Performance.md)"
)]
fn the_published_genesis_verification_stays_within_its_cost_budget() {
    /// UNCHANGED. The criterion as it has always stood.
    const BUDGET: Duration = Duration::from_secs(120);

    assert!(
        !cfg!(debug_assertions),
        "this budget is for the release profile and must not be decided by a debug build"
    );
    let args = published_genesis_verification();
    let (o, took) = ops(&args.iter().map(String::as_str).collect::<Vec<_>>());
    let t = text(&o);
    // The work must actually have been done, or the time measures nothing.
    assert_eq!(o.status.code(), Some(0), "{t}");
    assert!(t.contains("VALID"), "{t}");
    assert!(
        took < BUDGET,
        "verifying the published genesis -- 29 nonces at 2^250, every preceding one rejected -- \
         took {took:?} against the {BUDGET:?} budget, in a release build"
    );
    eprintln!(
        "genesis cost PASS: {took:?} against the {BUDGET:?} budget, release profile, \
         {} logical processors",
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0)
    );
}

#[test]
fn a_record_cannot_smuggle_a_non_ceremony_network_through() {
    // The authorization gate is additive. A network that was never a ceremony
    // network is still refused by `ceremony_profile`, record or not.
    let dir = scratch("smuggle");
    for net in ["veltris-private-testnet-1", "devnet", "not-a-network"] {
        let path = record(&dir, net, SOME_TIMESTAMP);
        let (o, took) = ops(&[
            "genesis-grind",
            "--network",
            net,
            "--timestamp",
            &SOME_TIMESTAMP.to_string(),
            "--ceremony-authorization",
            d(&path),
        ]);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(1), "{net}: {t}");
        assert!(!t.contains("grind result"), "{net}: produced a result: {t}");
        assert!(took < REFUSAL_BUDGET, "{net}: refusal took {took:?}");
    }
}

// ---------------------------------------------------------------------------
// 3. The authorized path is reachable -- without activating or committing a
//    genesis, and without completing a search.
// ---------------------------------------------------------------------------

#[test]
fn a_valid_record_authorizes_the_search_at_the_library_boundary() {
    let dir = scratch("authorized_lib");
    let path = record(&dir, MAINNET, SOME_TIMESTAMP);
    let a = ceremony::authorize_grind(MAINNET, SOME_TIMESTAMP, Some(&path))
        .expect("a valid record must authorize")
        .expect("mainnet carries an authorization");
    assert_eq!(a.network, MAINNET);
    assert_eq!(a.timestamp, SOME_TIMESTAMP);
    assert_eq!(a.operator, "A. Operator");
    assert_eq!(a.witness, "B. Witness");
    assert_ne!(a.operator, a.witness, "C-6");
}

#[test]
fn a_valid_record_lets_the_cli_past_the_gate_and_the_search_is_then_stopped() {
    // The authorized path really does proceed, shown without waiting for a
    // 2^243 search: the process is started, observed to announce the
    // authorization and the start of grinding, and then killed. Nothing is
    // published, pinned or committed -- a candidate search writes no state,
    // and this one never produces a candidate.
    let dir = scratch("authorized_cli");
    let path = record(&dir, MAINNET, SOME_TIMESTAMP);
    let log = dir.join("stderr.log");
    let sink = std::fs::File::create(&log).expect("create log");

    let mut child = Command::new(OPS)
        .args([
            "genesis-grind",
            "--network",
            MAINNET,
            "--timestamp",
            &SOME_TIMESTAMP.to_string(),
            "--ceremony-authorization",
            d(&path),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(sink)
        .spawn()
        .expect("spawn veltris-ops");

    // Bounded wait for the two lines that prove the gate was passed.
    let deadline = Instant::now() + Duration::from_secs(60);
    let (got, seen) = loop {
        let seen = std::fs::read_to_string(&log).unwrap_or_default();
        if seen.contains("authorized by") && seen.contains("grinding") {
            break (true, seen);
        }
        if Instant::now() >= deadline {
            break (false, seen);
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    // Stop it whatever happened: this test must never leave a mainnet search
    // running, and must never wait for one.
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        got,
        "the authorized run never announced the authorization and the start of \
         grinding within 60s; stderr was:\n{seen}"
    );
    assert!(
        seen.contains("A. Operator") && seen.contains("B. Witness"),
        "the run should record who authorized it: {seen}"
    );
    assert!(
        !seen.contains("REFUSED"),
        "a valid record was refused: {seen}"
    );
    // It was killed, so it cannot have produced a transcript.
    assert!(
        !seen.contains("grind result"),
        "the search should not have completed: {seen}"
    );
}

// ---------------------------------------------------------------------------
// 4. Frozen consensus and proof-of-work behaviour is untouched.
// ---------------------------------------------------------------------------

#[test]
fn the_gate_changed_no_consensus_value() {
    use veltris::econ_node::{mainnet, public_testnet};

    // Mainnet's launch values are still unset: admitting mainnet to the
    // ceremony tool pins nothing, and this gate did not pin anything either.
    assert!(
        mainnet::GENESIS_TIMESTAMP.is_unset(),
        "mainnet genesis timestamp must still be unset"
    );
    assert!(mainnet::GENESIS_NONCE.is_unset());
    assert_eq!(mainnet::GENESIS_HASH_HEX, None);

    // The public testnet still carries exactly what it launched with.
    assert_eq!(
        public_testnet::GENESIS_TIMESTAMP.get(),
        Some(PUBLIC_TIMESTAMP)
    );
    assert_eq!(public_testnet::GENESIS_NONCE.get(), Some(PUBLIC_NONCE));
    assert_eq!(public_testnet::GENESIS_HASH_HEX, Some(PUBLIC_HASH));
    assert_eq!(public_testnet::NETWORK_ID, PUBLIC);
    assert_eq!(public_testnet::NETWORK_MAGIC, 0x564C_5443);

    // Mainnet identity, which no part of this change touches.
    assert_eq!(mainnet::NETWORK_ID, MAINNET);
    assert_eq!(mainnet::NETWORK_MAGIC, 0x564C_544D);
}

// ---------------------------------------------------------------------------
// 5. The controls above are real controls.
// ---------------------------------------------------------------------------

#[test]
fn the_parser_accepts_only_what_it_should() {
    // Negative controls for the library parser, so the CLI assertions above
    // cannot be passing for an unrelated reason such as a usage error.
    let ack = CEREMONY_ACKNOWLEDGEMENT;
    let good = format!(
        "network = {MAINNET}\ntimestamp = {SOME_TIMESTAMP}\noperator = A\nwitness = B\n\
         acknowledgement = {ack}\n"
    );
    // The positive case, asserted so that a parser which refused everything
    // could not pass this file.
    let a = ceremony::CeremonyAuthorization::parse(&good, MAINNET, SOME_TIMESTAMP)
        .expect("a well-formed record must parse");
    assert_eq!(a.operator, "A");
    assert_eq!(a.witness, "B");

    // Comments and blank lines are ignored, so a record can be annotated.
    let annotated = format!("# why\n\n{good}\n# end\n");
    assert!(
        ceremony::CeremonyAuthorization::parse(&annotated, MAINNET, SOME_TIMESTAMP).is_ok(),
        "comments and blank lines should be ignored"
    );

    // And every refusal is a NotAuthorized, not some other error class.
    for bad in [
        String::new(),
        good.replace("witness = B", "witness = A"),
        good.replace(ack, "something else"),
    ] {
        match ceremony::CeremonyAuthorization::parse(&bad, MAINNET, SOME_TIMESTAMP) {
            Err(CeremonyError::NotAuthorized(_)) => {}
            other => panic!("expected NotAuthorized, got {other:?} for {bad:?}"),
        }
    }
}
