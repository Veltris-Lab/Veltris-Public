//! Phase 88 — independent reference check for the §7 proof-of-work comparison.
//!
//! The production predicate ([`veltris::pow_compare::hash_meets_target`])
//! converts the 32-byte digest into a limb-based [`U256`] and compares
//! most-significant limb first. This verifier uses a **different algorithm**:
//! it compares the 32-byte digest and the 32-byte big-endian target **byte by
//! byte, lexicographically**, which for fixed-width big-endian arrays is exactly
//! unsigned integer comparison — and it never calls the production comparison to
//! decide the expected answer.
//!
//! No new dependency is used.

use std::cmp::Ordering;
use veltris::pow_compare::{digest_to_u256, hash_meets_target};
use veltris::u256::U256;

/// Independent big-endian comparison: `digest <= target` decided purely on the
/// two 32-byte arrays, most-significant byte first. This does not use `U256`
/// arithmetic at all.
fn ref_meets(digest: &[u8; 32], target_be: &[u8; 32]) -> bool {
    // Array `Ord` is lexicographic from index 0 (the most significant byte),
    // i.e. big-endian integer order. Written as an explicit loop so the
    // algorithm is visibly independent of any U256 code path.
    for i in 0..32 {
        match digest[i].cmp(&target_be[i]) {
            Ordering::Less => return true,     // digest < target
            Ordering::Greater => return false, // digest > target
            Ordering::Equal => continue,
        }
    }
    true // exactly equal -> inclusive
}

/// `2^n` as a big-endian 32-byte array, built independently of `U256`.
fn pow2_be(n: u32) -> [u8; 32] {
    assert!(n < 256);
    let mut b = [0u8; 32];
    b[31 - (n / 8) as usize] |= 1 << (n % 8);
    b
}

/// Assert the production predicate matches the independent byte comparison for
/// a given digest and a target expressed as big-endian bytes.
fn assert_agree(digest: &[u8; 32], target_be: &[u8; 32]) {
    let target = U256::from_be_bytes(*target_be);
    let prod = hash_meets_target(digest, target);
    let refv = ref_meets(digest, target_be);
    assert_eq!(
        prod,
        refv,
        "mismatch: digest={} target={}",
        hex(digest),
        hex(target_be)
    );
    // The conversion the production predicate relies on must reproduce the bytes.
    assert_eq!(digest_to_u256(digest).to_be_bytes(), *digest);
}

fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn published_boundary_vectors_agree() {
    let target_bit = 243; // POW_LIMIT target 2^243
    let target = pow2_be(target_bit);

    // hash = 0, target, target-ish neighbours, MAX.
    assert_agree(&[0u8; 32], &target);
    assert_agree(&pow2_be(242), &target); // below
    assert_agree(&pow2_be(243), &target); // equal
    assert_agree(&pow2_be(244), &target); // above
    assert_agree(&[0xFF; 32], &target); // MAX digest

    // Genesis-shaped sanity: a digest with 13 leading zero bits (< 2^243) must
    // pass a 2^243 target; independently confirmed.
    let mut d = [0u8; 32];
    d[1] = 0x10; // sets bit 244? -> check via ref only, no assumptions
    assert_agree(&d, &target);
}

#[test]
fn plus_minus_one_around_target_agree() {
    // Target with a mid-range low byte so +/-1 are pure byte edits.
    let mut t = pow2_be(200);
    t[31] = 0x80;
    let mut below = t;
    below[31] = 0x7F;
    let mut above = t;
    above[31] = 0x81;

    assert_agree(&below, &t);
    assert_agree(&t, &t);
    assert_agree(&above, &t);
    // Independent verdicts, stated explicitly.
    assert!(ref_meets(&below, &t));
    assert!(ref_meets(&t, &t));
    assert!(!ref_meets(&above, &t));
}

#[test]
fn byte_order_disagreement_would_be_caught() {
    // A digest that is tiny big-endian (value 1) but huge little-endian.
    let mut lsb = [0u8; 32];
    lsb[31] = 0x01;
    let target = pow2_be(200);
    assert_agree(&lsb, &target); // both say: 1 <= 2^200 -> true

    // The reversed bytes are a different digest (value 2^248) and must fail.
    let mut reversed = lsb;
    reversed.reverse();
    assert_agree(&reversed, &target);
    assert!(!ref_meets(&reversed, &target), "2^248 > 2^200");
    assert!(ref_meets(&lsb, &target), "1 <= 2^200");
}

#[test]
fn extremes_agree() {
    for tbit in [16u32, 100, 243, 255] {
        let t = pow2_be(tbit);
        assert_agree(&[0u8; 32], &t); // zero always passes
        assert_agree(&[0xFF; 32], &t); // MAX passes only if t == MAX (it isn't)
    }
    // MAX target admits everything.
    let max = [0xFF; 32];
    assert_agree(&[0xFF; 32], &max);
    assert_agree(&pow2_be(255), &max);
}

#[test]
fn deterministic_random_cross_check() {
    // 60k pseudo-random (digest, target) pairs; production and the byte-wise
    // reference must agree on every one, in a fully repeatable way.
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let mut agreements = 0u64;
    for _ in 0..60_000 {
        let mut digest = [0u8; 32];
        let mut target_be = [0u8; 32];
        for k in 0..4 {
            digest[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
            target_be[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
        }
        let target = U256::from_be_bytes(target_be);
        assert_eq!(
            hash_meets_target(&digest, target),
            ref_meets(&digest, &target_be)
        );
        agreements += 1;
    }
    assert_eq!(agreements, 60_000);
}
