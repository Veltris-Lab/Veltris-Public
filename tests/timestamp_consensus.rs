//! Phase 86 — G-03 timestamp consensus conformance.
//!
//! Verifies the **production** timestamp consensus functions
//! (`veltris::types::{median_time_past, check_timestamp, timestamp_meets_mtp}`)
//! against every published vector in `docs/Veltris-Consensus-Vectors-v1.md`
//! §8 (median time past) and §9 (timestamp validation), which are unchanged in
//! v1.1.
//!
//! Unlike `tests/consensus_spec_vectors.rs` — which exercises a *standalone*
//! reference implementation — this file pins the values against the code that
//! ships, so a regression in production would fail here.

use veltris::types::{
    MAX_FUTURE_DRIFT_SECS, TimestampCheck, check_timestamp, median_time_past, timestamp_meets_mtp,
};

// ---------------------------------------------------------------------------
// Spec §8 — Median time past
// ---------------------------------------------------------------------------

#[test]
fn published_mtp_vectors() {
    // Exactly the six rows of vectors §8, oldest first.
    let full: Vec<u64> = (1..=11).collect();
    let thirteenth: Vec<u64> = (1..=12).collect();
    let cases: [(&[u64], u64, &str); 6] = [
        (&[100], 100, "single block"),
        (&[100, 200], 100, "even count — lower median"),
        (&[100, 200, 300], 200, "three blocks"),
        (&[300, 100, 200], 200, "unsorted input must be sorted first"),
        (&full, 6, "full window of 11"),
        (
            &thirteenth,
            7,
            "window slides to the last 11, not the first",
        ),
    ];
    for (anc, want, note) in cases {
        assert_eq!(median_time_past(anc), want, "MTP vector failed: {note}");
    }
}

/// Ancestor-count coverage required by the Phase 86 review: 1, 2, 3, 10, 11,
/// and >11, confirming the window and the lower-median index at each size.
#[test]
fn mtp_by_ancestor_count() {
    // n = 1..=11: median of 1..=n is the lower-middle element,
    // index floor((n-1)/2), value index+1.
    for n in 1..=11u64 {
        let anc: Vec<u64> = (1..=n).collect();
        let expected = (n - 1) / 2 + 1; // 1->1, 2->1, 3->2, 10->5, 11->6
        assert_eq!(median_time_past(&anc), expected, "n={n} ancestors");
    }
    // Specific rows called out by the review.
    assert_eq!(
        median_time_past(&(1..=10).collect::<Vec<_>>()),
        5,
        "ten ancestors"
    );
    assert_eq!(
        median_time_past(&(1..=11).collect::<Vec<_>>()),
        6,
        "eleven ancestors"
    );

    // More than 11: only the latest 11 are used. Values 90..=101 (12 of them);
    // the window is 91..=101, median (6th of 11) = 96.
    let twelve: Vec<u64> = (90..=101).collect();
    assert_eq!(
        median_time_past(&twelve),
        96,
        "window is the latest 11 of 12"
    );
    // 30 ancestors 1..=30: window 20..=30, median = 25.
    let thirty: Vec<u64> = (1..=30).collect();
    assert_eq!(median_time_past(&thirty), 25, "latest 11 of 30");
}

/// Zero ancestors is an unreachable precondition (genesis is exempt; every
/// chain has at least the genesis ancestor). The function fails closed with a
/// deterministic panic rather than indexing an empty window.
#[test]
#[should_panic(expected = "at least one ancestor")]
fn mtp_zero_ancestors_panics() {
    let empty: [u64; 0] = [];
    let _ = median_time_past(&empty);
}

/// The three normative subtleties, isolated so a single wrong one is
/// unambiguous (spec §3 points 1–3).
#[test]
fn mtp_normative_subtleties() {
    // Lower median for even counts — must not average, round up, or use len/2.
    assert_eq!(median_time_past(&[100, 200]), 100);
    assert_eq!(median_time_past(&[10, 20, 30, 40]), 20);

    // Sort before indexing — chain order is not sorted order.
    assert_eq!(median_time_past(&[300, 100, 200]), 200);
    assert_eq!(median_time_past(&[9, 1, 5, 3, 7]), 5);

    // Window is the LAST 11, not the first.
    let twelve: Vec<u64> = (1..=12).collect();
    assert_eq!(
        median_time_past(&twelve),
        7,
        "last-11 window: median of 2..=12"
    );
    let twenty: Vec<u64> = (1..=20).collect();
    assert_eq!(median_time_past(&twenty), 15, "median of 10..=20");
}

/// MTP is non-decreasing as a chain grows (spec §3), the property R1 relies on.
#[test]
fn mtp_is_non_decreasing_along_a_chain() {
    let mut chain: Vec<u64> = Vec::new();
    let mut prev = 0u64;
    // Monotone-increasing timestamps, the honest case.
    for t in (100..4000).step_by(150) {
        chain.push(t);
        let mtp = median_time_past(&chain);
        assert!(mtp >= prev, "MTP went backwards: {prev} -> {mtp}");
        prev = mtp;
    }
}

// ---------------------------------------------------------------------------
// Spec §9 — Timestamp validation (R1 + R2)
// ---------------------------------------------------------------------------

/// The exact §9 fixture: eleven ancestors spaced 150s, MTP = 1_800_000_900,
/// now = 1_800_002_000, MAX_DRIFT = 1800.
fn fixture() -> (Vec<u64>, u64) {
    let ancestors: Vec<u64> = (1..=11).map(|i| 1_800_000_000 + i * 150).collect();
    (ancestors, 1_800_002_000)
}

#[test]
fn published_timestamp_validation_vectors() {
    let (anc, now) = fixture();
    assert_eq!(median_time_past(&anc), 1_800_000_900, "fixture MTP");
    assert_eq!(MAX_FUTURE_DRIFT_SECS, 1800, "spec §4 drift constant");

    use TimestampCheck::*;
    let cases: [(u64, TimestampCheck, &str); 6] = [
        (1_800_000_900, TooOld, "equal to MTP — the bound is strict"),
        (1_800_000_901, Valid, "one second above MTP"),
        (1_800_000_899, TooOld, "below MTP"),
        (
            1_800_003_800,
            Valid,
            "exactly at the drift limit — inclusive",
        ),
        (
            1_800_003_801,
            TooFarInFuture,
            "one past the drift limit — deferred, not invalid",
        ),
        (u64::MAX, TooFarInFuture, "maximum u64"),
    ];
    for (ts, want, note) in cases {
        assert_eq!(
            check_timestamp(ts, &anc, now),
            want,
            "vector failed: {note}"
        );
    }
}

/// The saturation vector: `now + MAX_DRIFT` must saturate, not wrap, or a
/// clock near `u64::MAX` would accept anything (spec §9 saturation case, §12).
#[test]
fn drift_addition_saturates() {
    let (anc, _) = fixture();
    // now = u64::MAX: the upper bound saturates at u64::MAX, so even u64::MAX
    // is within it.
    assert_eq!(
        check_timestamp(u64::MAX, &anc, u64::MAX),
        TimestampCheck::Valid
    );
    // A wrapping implementation would compute a tiny bound and misclassify.
    assert_eq!(
        check_timestamp(u64::MAX, &anc, u64::MAX - 1),
        TimestampCheck::Valid,
        "still within the saturated bound"
    );
}

/// R1 in isolation: `timestamp_meets_mtp` is exactly the strict-greater rule,
/// and agrees with `check_timestamp`'s TooOld classification.
#[test]
fn r1_strict_greater_than_mtp() {
    let (anc, now) = fixture();
    let mtp = median_time_past(&anc);
    assert!(!timestamp_meets_mtp(mtp, &anc), "equal to MTP fails R1");
    assert!(!timestamp_meets_mtp(mtp - 1, &anc), "below MTP fails R1");
    assert!(timestamp_meets_mtp(mtp + 1, &anc), "above MTP passes R1");

    // Consistency with the combined verdict.
    for ts in [mtp - 1, mtp, mtp + 1] {
        let r1 = timestamp_meets_mtp(ts, &anc);
        let verdict = check_timestamp(ts, &anc, now);
        assert_eq!(r1, verdict != TimestampCheck::TooOld);
    }
}

/// R2 is a deferral, never invalidity: a too-far-future timestamp is
/// `TooFarInFuture`, distinct from `TooOld` (spec §2, §18). This is the
/// classification a node relies on to defer rather than reject.
#[test]
fn future_drift_is_deferred_not_invalid() {
    let (anc, now) = fixture();
    let just_future = now + MAX_FUTURE_DRIFT_SECS + 1;
    assert_eq!(
        check_timestamp(just_future, &anc, now),
        TimestampCheck::TooFarInFuture
    );
    // It is NOT the same verdict as a too-old block; a node must treat the two
    // differently (one deferred, one permanently invalid).
    assert_ne!(
        check_timestamp(just_future, &anc, now),
        TimestampCheck::TooOld
    );
}
