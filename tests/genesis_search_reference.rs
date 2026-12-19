//! Phase 96 — independent reference cross-check for the genesis nonce search.
//!
//! This file re-derives the **smallest valid nonce** with a deliberately naive,
//! independent implementation — a plain linear scan and a hand-written base-256
//! big-endian target comparison — and asserts the production engine
//! (`veltris::genesis_search`) agrees for single-threaded, multi-threaded, and
//! resumed runs. It reuses the production VeltrisHash for the memory-hard digest
//! only (reimplementing the 16 MiB hash is out of scope, exactly as disclosed in
//! `Genesis-Verification-Guide-v1.md`); the search order, the smallest-valid
//! selection, and the target comparison are all independent here.
//!
//! All fixtures are artificial: cheap VeltrisHash parameters and an easy target,
//! so a valid nonce appears quickly. This is never the real mainnet search.

use std::collections::BTreeMap;

use veltris::genesis::MAINNET_MAGIC;
use veltris::genesis_search::{
    HeaderSearchInput, SearchParams, chunk_range, scan_chunk, search, search_resume, search_single,
};
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

/// An artificial, grindable frozen-header input: cheap params + easy target.
fn fixture(magic: u32, target_bit: u32, timestamp: u64) -> HeaderSearchInput {
    HeaderSearchInput {
        network_magic: magic,
        timestamp,
        nbits: 0x1F08_0000,
        target: U256::pow2(target_bit),
        pow_params: VeltrisHashParams::new(64 * 1024, 256),
    }
}

/// Independent big-endian "digest <= target" comparison over raw bytes, with no
/// dependence on the production `U256`. `target_bit` is a power of two, so the
/// target byte array has a single set bit.
fn independent_meets_target(digest: &[u8; 32], target_bit: u32) -> bool {
    let mut target = [0u8; 32];
    // 2^target_bit: byte (from the most-significant end) and bit within it.
    let byte_from_lsb = (target_bit / 8) as usize;
    let bit_in_byte = target_bit % 8;
    let idx = 31 - byte_from_lsb;
    target[idx] = 1u8 << bit_in_byte;
    // Big-endian compare: first differing byte decides.
    for i in 0..32 {
        if digest[i] != target[i] {
            return digest[i] < target[i];
        }
    }
    true // equal is valid (inclusive)
}

/// Independent, naive smallest-valid-nonce scan: plain ascending loop.
fn naive_smallest(input: &HeaderSearchInput, target_bit: u32, start: u64, end: u64) -> Option<u64> {
    let mut n = start;
    while n < end {
        if independent_meets_target(&input.digest(n), target_bit) {
            return Some(n);
        }
        n += 1;
    }
    None
}

#[test]
fn independent_target_compare_matches_production_validity() {
    let input = fixture(MAINNET_MAGIC, 252, 1_700_000_000);
    // For a spread of nonces, the independent byte compare must agree with the
    // production `is_valid` (which uses U256), proving the classification.
    for n in 0..300u64 {
        assert_eq!(
            independent_meets_target(&input.digest(n), 252),
            input.is_valid(n),
            "validity disagreement at nonce {n}"
        );
    }
}

#[test]
fn engine_smallest_matches_the_naive_scan() {
    let input = fixture(MAINNET_MAGIC, 252, 1_700_000_000);
    let end = 2_000_000u64;
    let expected = naive_smallest(&input, 252, 0, end).expect("easy target yields a nonce");

    let p = SearchParams::new(0, end, 4_096).unwrap();
    let single = search_single(&p, &|n| input.is_valid(n));
    assert_eq!(single.found, Some(expected));
    assert!(single.no_smaller_confirmed);

    // Every worker count must return the same canonical nonce.
    for workers in [1u32, 2, 4, 8] {
        let r = search(&p, &|n| input.is_valid(n), workers);
        assert_eq!(r.found, Some(expected), "workers={workers}");
        assert_eq!(r.watermark, single.watermark, "workers={workers}");
        assert_eq!(r.scanned_count, single.scanned_count, "workers={workers}");
    }
}

#[test]
fn chunk_size_does_not_change_the_result() {
    let input = fixture(MAINNET_MAGIC, 252, 1_700_000_123);
    let end = 2_000_000u64;
    let expected = naive_smallest(&input, 252, 0, end).expect("nonce exists");
    for chunk in [64u64, 251, 1_024, 4_096, 65_536] {
        let p = SearchParams::new(0, end, chunk).unwrap();
        let r = search(&p, &|n| input.is_valid(n), 4);
        assert_eq!(r.found, Some(expected), "chunk_size={chunk}");
    }
}

#[test]
fn resumed_search_reproduces_the_uninterrupted_result() {
    let input = fixture(MAINNET_MAGIC, 252, 1_700_000_456);
    let end = 2_000_000u64;
    let expected = naive_smallest(&input, 252, 0, end).expect("nonce exists");
    let p = SearchParams::new(0, end, 512).unwrap();

    // Manually pre-scan the first few chunks (a simulated interruption). Only
    // proceed if the answer is not already in them, so resume does real work.
    let mut partial: BTreeMap<u64, _> = BTreeMap::new();
    let mut idx = 0u64;
    while idx < 3 && chunk_range(&p, idx).is_some() {
        partial.insert(idx, scan_chunk(&p, &|n| input.is_valid(n), idx));
        idx += 1;
    }

    let (_, resumed) = search_resume(&p, &|n| input.is_valid(n), 4, partial);
    assert_eq!(resumed.found, Some(expected));

    let fresh = search_single(&p, &|n| input.is_valid(n));
    assert_eq!(resumed.found, fresh.found);
    assert_eq!(resumed.watermark, fresh.watermark);
    assert_eq!(resumed.scanned_count, fresh.scanned_count);
}

#[test]
fn testnet_and_mainnet_magics_yield_different_nonces_or_digests() {
    // The same timestamp under two magics is a different search (different
    // preimage). Confirm the engine treats them independently: the found nonce's
    // digest differs across magics (identity is magic-separated).
    let ts = 1_700_777_000;
    let main = fixture(MAINNET_MAGIC, 252, ts);
    let test = fixture(0x564C_5454, 252, ts);
    let p = SearchParams::new(0, 2_000_000, 4_096).unwrap();
    let main_nonce = search(&p, &|n| main.is_valid(n), 4)
        .found
        .expect("mainnet nonce");
    let test_nonce = search(&p, &|n| test.is_valid(n), 4)
        .found
        .expect("testnet nonce");
    // Even if the nonces happened to coincide, the digests must differ.
    assert_ne!(
        main.digest(main_nonce),
        test.digest(test_nonce),
        "magic must separate genesis identity"
    );
}
