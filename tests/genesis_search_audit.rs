//! Phase 97 — adversarial audit stress tests for the genesis nonce search.
//!
//! These tests attack the scheduler and finalization logic with the corner cases
//! that break naive parallel searches: valid nonces exactly on chunk boundaries,
//! multiple valid nonces, first/last-nonce-valid, empty ranges, resume across and
//! within chunks, shuffled/out-of-order chunk completion, repeated interruption,
//! and the top of the u64 nonce space. They use synthetic oracles (no hashing) so
//! the scheduler is exercised directly; correctness is checked against an
//! independent naive scan and the documented invariants.

use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

use veltris::genesis_search::{
    ChunkOutcome, SearchParams, chunk_range, combine, scan_chunk, search, search_interruptible,
    search_resume, search_single,
};

fn params(start: u64, end: u64, chunk: u64) -> SearchParams {
    SearchParams::new(start, end, chunk).expect("valid params")
}

/// Independent naive smallest-valid-nonce scan over a synthetic validity set.
fn naive_smallest(valid: &[u64], start: u64, end: u64) -> Option<u64> {
    let mut n = start;
    while n < end {
        if valid.contains(&n) {
            return Some(n);
        }
        n += 1;
    }
    None
}

/// Assert a result obeys the universal invariant and matches the naive scan for
/// the given validity set, across single-threaded and every listed worker count.
fn assert_canonical(valid: &'static [u64], p: &SearchParams, workers: &[u32]) {
    let expected = naive_smallest(valid, p.start_nonce, p.end_nonce);
    let oracle = move |n: u64| valid.contains(&n);

    let base = search_single(p, &oracle);
    assert_eq!(base.found, expected, "single-thread found");
    // Universal invariant in every branch.
    assert_eq!(
        base.scanned_count,
        base.watermark - base.confirmed_from,
        "scanned_count == watermark - confirmed_from"
    );
    if let Some(found) = base.found {
        assert!(base.no_smaller_confirmed);
        assert_eq!(base.watermark, found + 1, "watermark is found+1");
        // No smaller nonce is valid (independent confirmation).
        let mut n = p.start_nonce;
        while n < found {
            assert!(!valid.contains(&n), "nonce {n} < {found} must be invalid");
            n += 1;
        }
    }

    for &w in workers {
        let r = search(p, &oracle, w);
        assert_eq!(r.found, base.found, "workers={w} found");
        assert_eq!(r.watermark, base.watermark, "workers={w} watermark");
        assert_eq!(r.scanned_count, base.scanned_count, "workers={w} scanned");
        assert_eq!(
            r.completed_chunk_count, base.completed_chunk_count,
            "workers={w} completed_chunk_count"
        );
        assert_eq!(
            r.no_smaller_confirmed, base.no_smaller_confirmed,
            "workers={w} confirmed"
        );
    }
}

const WORKERS: &[u32] = &[1, 2, 3, 7, 16, 64];

// ---- valid nonce at chunk boundary ----

#[test]
fn valid_nonce_at_end_of_a_chunk() {
    // chunk 0 = [0,10); nonce 9 is the LAST nonce of chunk 0.
    const VALID: &[u64] = &[9];
    assert_canonical(VALID, &params(0, 1_000, 10), WORKERS);
}

#[test]
fn valid_nonce_at_start_of_a_chunk() {
    // nonce 10 is the FIRST nonce of chunk 1; nonce 20 the first of chunk 2.
    const VALID_10: &[u64] = &[10];
    const VALID_20: &[u64] = &[20];
    assert_canonical(VALID_10, &params(0, 1_000, 10), WORKERS);
    assert_canonical(VALID_20, &params(0, 1_000, 10), WORKERS);
}

#[test]
fn valid_nonce_straddling_the_boundary_picks_the_lower() {
    // Both the last nonce of chunk 0 (9) and the first of chunk 1 (10) are valid;
    // 9 must win.
    const VALID: &[u64] = &[9, 10];
    let p = params(0, 1_000, 10);
    assert_canonical(VALID, &p, WORKERS);
    assert_eq!(search(&p, &|n| VALID.contains(&n), 16).found, Some(9));
}

// ---- multiple valid nonces ----

#[test]
fn multiple_valid_nonces_smallest_wins_everywhere() {
    const VALID: &[u64] = &[500, 501, 750, 3_333, 9_999];
    assert_canonical(VALID, &params(0, 20_000, 32), WORKERS);
}

#[test]
fn dense_valid_block_smallest_wins() {
    // A contiguous run of valid nonces; the first must be canonical.
    const VALID: &[u64] = &[128, 129, 130, 131, 132, 133];
    assert_canonical(VALID, &params(0, 5_000, 16), WORKERS);
}

// ---- first / last nonce valid ----

#[test]
fn first_nonce_is_valid() {
    const VALID: &[u64] = &[0];
    let p = params(0, 10_000, 64);
    assert_canonical(VALID, &p, WORKERS);
    let r = search(&p, &|n| VALID.contains(&n), 8);
    assert_eq!(r.found, Some(0));
    assert_eq!(r.watermark, 1);
    assert_eq!(r.scanned_count, 1);
    assert_eq!(r.completed_chunk_count, 1);
}

#[test]
fn last_nonce_in_range_is_valid() {
    // Only nonce 99 (= end-1) is valid: the whole range must be scanned.
    const VALID: &[u64] = &[99];
    let p = params(0, 100, 10);
    assert_canonical(VALID, &p, WORKERS);
    let r = search(&p, &|n| VALID.contains(&n), 7);
    assert_eq!(r.found, Some(99));
    assert!(r.no_smaller_confirmed);
    assert_eq!(r.watermark, 100);
    assert_eq!(r.scanned_count, 100); // every nonce examined
}

#[test]
fn no_valid_nonce_reports_exhaustion_with_full_coverage() {
    const VALID: &[u64] = &[10_000]; // outside the range
    let p = params(0, 256, 8);
    assert_canonical(VALID, &p, WORKERS);
    let r = search(&p, &|n| VALID.contains(&n), 4);
    assert_eq!(r.found, None);
    assert!(!r.no_smaller_confirmed);
    assert_eq!(r.watermark, 256);
    assert_eq!(r.scanned_count, 256);
}

// ---- empty search range ----

#[test]
fn empty_ranges_are_rejected_at_construction() {
    assert!(SearchParams::new(5, 5, 10).is_err());
    assert!(SearchParams::new(100, 1, 10).is_err());
    assert!(SearchParams::new(0, 100, 0).is_err());
    // A minimal one-nonce range is valid and searchable.
    let p = SearchParams::new(7, 8, 4).unwrap();
    assert_eq!(search(&p, &|n| n == 7, 4).found, Some(7));
    assert_eq!(search(&p, &|_| false, 4).found, None);
}

// ---- resume between chunks ----

#[test]
fn resume_between_chunks_matches_uninterrupted() {
    const VALID: &[u64] = &[777, 778, 5_000];
    let p = params(0, 10_000, 16);
    let oracle = move |n: u64| VALID.contains(&n);
    let full = search_single(&p, &oracle);

    // Pre-scan a contiguous prefix of whole chunks (interruption at a chunk
    // boundary), none containing the answer.
    let mut prior: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
    for idx in 0..10u64 {
        prior.insert(idx, scan_chunk(&p, &oracle, idx));
    }
    assert!(combine(&p, &prior).found.is_none());

    let (_, resumed) = search_resume(&p, &oracle, 8, prior);
    assert_eq!(resumed.found, full.found);
    assert_eq!(resumed.watermark, full.watermark);
    assert_eq!(resumed.scanned_count, full.scanned_count);
}

// ---- resume during a chunk (an abandoned chunk leaves a gap) ----

#[test]
fn resume_never_skips_a_gap_left_by_an_abandoned_chunk() {
    // A chunk interrupted mid-scan is not recorded, leaving a hole below a later
    // completed chunk that DID find a valid nonce. Resume must rescan the hole
    // and prefer its smaller nonce — never trust the later chunk's larger one.
    const VALID: &[u64] = &[15, 23]; // 15 in chunk 1 [10,20), 23 in chunk 2 [20,30)
    let p = params(0, 1_000, 10);
    let oracle = move |n: u64| VALID.contains(&n);

    // Prior has chunk 0 (no valid) and chunk 2 (valid @23), but chunk 1 was
    // abandoned mid-scan and is absent — a gap.
    let mut prior: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
    prior.insert(0, scan_chunk(&p, &oracle, 0));
    prior.insert(2, scan_chunk(&p, &oracle, 2));
    assert_eq!(prior.get(&2).unwrap().lowest_valid, Some(23));
    // The gap means nothing is finalized yet.
    assert!(combine(&p, &prior).found.is_none());

    let (_, resumed) = search_resume(&p, &oracle, 8, prior);
    // The rescanned gap yields 15, which beats the prior chunk's 23.
    assert_eq!(resumed.found, Some(15));
    assert_eq!(resumed.found, search_single(&p, &oracle).found);
}

// ---- shuffled / out-of-order chunk completion ----

#[test]
fn combine_is_independent_of_chunk_insertion_order() {
    const VALID: &[u64] = &[321];
    let p = params(0, 1_000, 16);
    let oracle = move |n: u64| VALID.contains(&n);
    let reference = search_single(&p, &oracle);

    // Insert the finalizing prefix in a deliberately shuffled order.
    let mut shuffled: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
    for idx in [
        20u64, 3, 0, 19, 1, 15, 2, 21, 18, 4, 5, 17, 6, 16, 7, 8, 9, 10, 11, 12, 13, 14,
    ] {
        if chunk_range(&p, idx).is_some() {
            shuffled.insert(idx, scan_chunk(&p, &oracle, idx));
        }
    }
    let combined = combine(&p, &shuffled);
    assert_eq!(combined.found, reference.found);
    assert_eq!(combined.watermark, reference.watermark);
    assert_eq!(combined.scanned_count, reference.scanned_count);
}

#[test]
fn high_worker_counts_complete_chunks_out_of_order_but_agree() {
    // The smallest valid nonce is deep, while a much later chunk also has one;
    // heavy parallelism finishes chunks out of order, yet the barrier holds.
    const VALID: &[u64] = &[4_097, 4_098, 50_000, 4_096];
    let p = params(0, 100_000, 8);
    assert_canonical(VALID, &p, &[1, 8, 32, 128]);
}

// ---- repeated interruption ----

#[test]
fn repeated_interruption_converges_to_the_uninterrupted_result() {
    const VALID: &[u64] = &[911, 912, 4_000];
    let p = params(0, 10_000, 16);
    let oracle = move |n: u64| VALID.contains(&n);
    let full = search_single(&p, &oracle);

    // Stage 1: scan chunks 0..4.
    let mut acc: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
    for idx in 0..4u64 {
        acc.insert(idx, scan_chunk(&p, &oracle, idx));
    }
    // Stage 2: scan chunks 4..9 (still no answer at chunk 911/16 = 56).
    for idx in 4..9u64 {
        acc.insert(idx, scan_chunk(&p, &oracle, idx));
    }
    assert!(combine(&p, &acc).found.is_none());

    // Final resume completes it.
    let (_, done) = search_resume(&p, &oracle, 4, acc);
    assert_eq!(done.found, full.found);
    assert_eq!(done.watermark, full.watermark);
    assert_eq!(done.scanned_count, full.scanned_count);
}

#[test]
fn a_preset_stop_yields_no_work_and_resume_finishes() {
    const VALID: &[u64] = &[6_000];
    let p = params(0, 10_000, 8);
    let oracle = move |n: u64| VALID.contains(&n);
    let stop = AtomicBool::new(true); // pre-stopped
    let (partial, interrupted) = search_interruptible(&p, &oracle, 8, BTreeMap::new(), &stop);
    assert_eq!(interrupted.found, None);
    let (_, done) = search_resume(&p, &oracle, 8, partial);
    assert_eq!(done.found, Some(6_000));
    assert_eq!(done.found, search_single(&p, &oracle).found);
}

// ---- worker counts 1 and N ----

#[test]
fn worker_count_one_equals_single_thread() {
    const VALID: &[u64] = &[123, 900, 2_500];
    let p = params(0, 5_000, 7);
    // Both set worker_count = 1, so the full SearchResult must be identical.
    let base = search_single(&p, &|n| VALID.contains(&n));
    let one = search(&p, &|n| VALID.contains(&n), 1);
    assert_eq!(one, base);
}

#[test]
fn many_worker_counts_agree_on_a_hard_layout() {
    const VALID: &[u64] = &[8_191, 8_192, 60_000];
    assert_canonical(
        VALID,
        &params(0, 200_000, 13),
        &[1, 2, 4, 8, 17, 33, 64, 100],
    );
}

// ---- maximum nonce values ----

#[test]
fn search_near_the_top_of_the_nonce_space() {
    // Valid nonce two below the maximum bound; no overflow or panic.
    const VALID: &[u64] = &[u64::MAX - 2];
    let p = params(u64::MAX - 5, u64::MAX, 2);
    let oracle = move |n: u64| VALID.contains(&n);
    let r = search(&p, &oracle, 4);
    assert_eq!(r.found, Some(u64::MAX - 2));
    assert_eq!(r.watermark, u64::MAX - 1);
    assert_eq!(r.found, search_single(&p, &oracle).found);
}

#[test]
fn the_last_searchable_nonce_of_the_whole_space_is_found() {
    // With end = u64::MAX (half-open), u64::MAX-1 is the last searchable nonce.
    const VALID: &[u64] = &[u64::MAX - 1];
    let p = params(u64::MAX - 3, u64::MAX, 4);
    let oracle = move |n: u64| VALID.contains(&n);
    let r = search(&p, &oracle, 4);
    assert_eq!(r.found, Some(u64::MAX - 1));
    assert!(r.no_smaller_confirmed);
}

#[test]
fn chunk_math_does_not_overflow_at_the_extreme_top() {
    let p = params(u64::MAX - 1, u64::MAX, 1);
    assert_eq!(chunk_range(&p, 0), Some((u64::MAX - 1, u64::MAX)));
    assert_eq!(chunk_range(&p, 1), None);
    // A colossal index cannot panic; it is simply off the end.
    assert_eq!(chunk_range(&p, u64::MAX), None);
}

// ---- the universal invariant across a randomized sweep ----

#[test]
fn scanned_count_equals_watermark_minus_start_across_a_sweep() {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    for _ in 0..60 {
        let end = 500 + next() % 4_000;
        let chunk = 1 + next() % 40;
        let p = params(0, end, chunk);
        // Random validity set (may be empty within range).
        let a = next() % (end + 200);
        let b = next() % (end + 200);
        let valid = vec![a, b];
        let oracle = move |n: u64| valid.contains(&n);
        for workers in [1u32, 3, 8] {
            let r = search(&p, &oracle, workers);
            assert_eq!(
                r.scanned_count,
                r.watermark - r.confirmed_from,
                "invariant broke: end={end} chunk={chunk} a={a} b={b} workers={workers}"
            );
        }
    }
}
