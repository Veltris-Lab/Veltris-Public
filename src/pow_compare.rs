//! Proof-of-work target comparison (`Veltris-Consensus-Spec-v1.1` §7).
//!
//! This is the single numeric consensus decision that decides whether a
//! proof-of-work digest satisfies a target:
//!
//! ```text
//! valid_pow(H, target)  ⟺  be256(H) <= target
//! ```
//!
//! It implements **only** that predicate. It does not compute chain work,
//! difficulty, or ASERT, and it is not wired into block validation.
//!
//! # Digest byte order (normative, spec §7)
//!
//! A VeltrisHash digest is 32 bytes (`veltris_hash` returns `[u8; 32]`). It is
//! interpreted as an unsigned 256-bit integer in **big-endian** order:
//! `H[0]` is the **most** significant byte and `H[31]` the **least**. This is
//! the only canonical interpretation — there are no alternatives, no implicit
//! endian conversion, and no dependence on the host's byte order.
//!
//! Big-endian matches the conventional hex rendering of a digest (leading zeros
//! on the left, so a "smaller" digest is one with more leading zero bytes).
//! **Bitcoin interprets its digest little-endian; Veltris does not.**
//!
//! # Comparison
//!
//! The comparison is **inclusive** (`<=`): a digest exactly equal to the target
//! is valid. The [`U256`] ordering compares most-significant limb first (a
//! derived comparison over the little-endian limbs would be wrong); this module
//! relies on that, so the numeric result is correct and deterministic.
//!
//! The comparison is an ordinary short-circuiting integer compare. It is **not**
//! constant-time, and does not need to be: both the digest and the target are
//! public consensus data, so there is no secret to leak. "No timing-dependent
//! behaviour" here means the *result* is a pure function of the inputs — which
//! it is — not that the comparison runs in constant time.

use crate::u256::U256;

/// Interpret a 32-byte proof-of-work digest as a [`U256`], **big-endian**
/// (`digest[0]` most significant, `digest[31]` least). Spec §7 `be256(H)`.
///
/// This is the one canonical conversion; callers must not reorder the bytes.
pub fn digest_to_u256(digest: &[u8; 32]) -> U256 {
    U256::from_be_bytes(*digest)
}

/// The proof-of-work predicate (spec §7): the digest satisfies `target` iff,
/// interpreted big-endian, it is numerically **less than or equal to** the
/// target. Equality is valid.
///
/// Integer-only, deterministic, platform-independent. No difficulty, work, or
/// mining logic — just the numeric decision.
pub fn hash_meets_target(digest: &[u8; 32], target: U256) -> bool {
    digest_to_u256(digest) <= target
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 32-byte digest whose big-endian value is `2^bit`.
    fn digest_pow2(bit: u32) -> [u8; 32] {
        U256::pow2(bit).to_be_bytes()
    }

    /// The all-zero and all-ones digests.
    const ZERO_DIGEST: [u8; 32] = [0u8; 32];
    const MAX_DIGEST: [u8; 32] = [0xFFu8; 32];

    // -- required boundary cases ------------------------------------------

    #[test]
    fn hash_zero_meets_every_target() {
        // 0 <= target for every target, including the minimum.
        for bit in [16u32, 100, 243, 255] {
            assert!(hash_meets_target(&ZERO_DIGEST, U256::pow2(bit)));
        }
        assert!(hash_meets_target(&ZERO_DIGEST, U256::pow2(16)));
        assert!(hash_meets_target(&ZERO_DIGEST, U256::MAX));
    }

    #[test]
    fn hash_equal_to_target_is_valid() {
        // Inclusive comparison: H == target passes.
        for bit in [16u32, 200, 243, 255] {
            let t = U256::pow2(bit);
            assert!(
                hash_meets_target(&t.to_be_bytes(), t),
                "2^{bit} == target must pass"
            );
        }
    }

    #[test]
    fn hash_just_below_target_is_valid_and_just_above_is_not() {
        // Build a target with a non-zero, non-0xFF low byte so +/-1 is a pure
        // byte edit (no borrow/carry across bytes).
        let mut tbytes = U256::pow2(243).to_be_bytes();
        tbytes[31] = 0x80; // target = 2^243 + 0x80
        let target = U256::from_be_bytes(tbytes);

        let mut below = tbytes;
        below[31] = 0x7F; // target - 1
        let mut above = tbytes;
        above[31] = 0x81; // target + 1

        assert!(hash_meets_target(&below, target), "target-1 must pass");
        assert!(hash_meets_target(&tbytes, target), "target must pass");
        assert!(!hash_meets_target(&above, target), "target+1 must fail");
    }

    #[test]
    fn hash_max_fails_unless_target_is_max() {
        assert!(!hash_meets_target(&MAX_DIGEST, U256::pow2(255)));
        assert!(!hash_meets_target(&MAX_DIGEST, U256::pow2(243)));
        // Only a MAX target admits the MAX digest.
        assert!(hash_meets_target(&MAX_DIGEST, U256::MAX));
    }

    #[test]
    fn target_min_admits_only_tiny_digests() {
        let min_target = U256::pow2(16); // MIN_TARGET
        assert!(hash_meets_target(&ZERO_DIGEST, min_target));
        assert!(hash_meets_target(&digest_pow2(16), min_target)); // == target
        assert!(hash_meets_target(&digest_pow2(15), min_target)); // < target
        assert!(!hash_meets_target(&digest_pow2(17), min_target)); // > target
        assert!(!hash_meets_target(&MAX_DIGEST, min_target));
    }

    #[test]
    fn target_pow_limit_2_243() {
        let limit = U256::pow2(243); // VeltrisHash genesis POW_LIMIT
        assert!(hash_meets_target(&digest_pow2(242), limit)); // easier digest passes
        assert!(hash_meets_target(&digest_pow2(243), limit)); // == passes
        assert!(!hash_meets_target(&digest_pow2(244), limit)); // harder-to-reach, larger value fails
        assert!(!hash_meets_target(&digest_pow2(255), limit));
    }

    // -- byte-order verification ------------------------------------------

    #[test]
    fn byte_order_is_big_endian() {
        let target = U256::pow2(200);

        // Only the LEAST significant byte set: big-endian value 1 (tiny) -> passes.
        let mut lsb_only = [0u8; 32];
        lsb_only[31] = 0x01;
        assert!(
            hash_meets_target(&lsb_only, target),
            "H[31]=1 is the value 1"
        );

        // Only the MOST significant byte set: big-endian value 2^248 (huge) -> fails.
        let mut msb_only = [0u8; 32];
        msb_only[0] = 0x01;
        assert!(
            !hash_meets_target(&msb_only, target),
            "H[0]=1 is 2^248, not 1"
        );

        // The same bytes read the other way round would invert the verdict,
        // which is exactly the Bitcoin-vs-Veltris difference §7 warns about.
        assert_eq!(digest_to_u256(&lsb_only), U256::from_u64(1));
        assert_eq!(digest_to_u256(&msb_only), U256::pow2(248));
    }

    #[test]
    fn digest_bytes_land_in_correct_limbs() {
        // Big-endian byte index `i` has place value 2^(8*(31-i)). Setting the
        // top byte of each 64-bit limb must yield exactly that power of two; a
        // limb swap in the conversion would produce a different value. This
        // guards `digest_to_u256` against any accidental limb reordering.
        for (idx, bit) in [(31usize, 0u32), (24, 56), (16, 120), (8, 184), (0, 248)] {
            let mut d = [0u8; 32];
            d[idx] = 0x01;
            assert_eq!(digest_to_u256(&d), U256::pow2(bit), "byte {idx} -> 2^{bit}");
        }
    }

    #[test]
    fn digest_to_u256_matches_hex_rendering() {
        // The conventional hex rendering of a digest reads big-endian: byte 0
        // is the leftmost hex pair and the most significant.
        let mut d = [0u8; 32];
        d[0] = 0x0A;
        d[31] = 0x0B;
        let v = digest_to_u256(&d);
        assert_eq!(v.to_be_bytes(), d, "conversion preserves byte order");
        assert_eq!(&v.to_hex()[..2], "0a", "MSB renders first");
        assert_eq!(&v.to_hex()[62..], "0b", "LSB renders last");
    }

    // -- equality, transitivity, determinism ------------------------------

    #[test]
    fn comparison_is_transitive_and_consistent_with_ordering() {
        // A deterministic ladder of digests of increasing value.
        let digests: Vec<[u8; 32]> = (0..64).map(|i| digest_pow2(i * 4)).collect();
        for w in digests.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (va, vb) = (digest_to_u256(&a), digest_to_u256(&b));
            assert!(va < vb, "ladder must strictly increase");
            // If a <= target and target < b's value, transitivity holds.
            let target = vb; // a <= b and b <= b
            assert!(hash_meets_target(&a, target));
            assert!(hash_meets_target(&b, target));
            // A target strictly between excludes b but admits a.
            let mid = va; // a <= a, but b > a
            assert!(hash_meets_target(&a, mid));
            assert!(!hash_meets_target(&b, mid));
        }
    }

    #[test]
    fn comparison_is_reflexive_antisymmetric_and_equality_consistent() {
        // A total order: reflexive, antisymmetric, and with `==` consistent
        // between values and bytes. Named explicitly to close the §7 audit.
        let digests: Vec<[u8; 32]> = [0u32, 16, 64, 120, 200, 243, 255]
            .iter()
            .map(|&b| digest_pow2(b))
            .collect();
        for a in &digests {
            let va = digest_to_u256(a);
            // Reflexive: every digest meets its own value as target.
            assert!(hash_meets_target(a, va));
            for b in &digests {
                let vb = digest_to_u256(b);
                let a_le_b = hash_meets_target(a, vb);
                let b_le_a = hash_meets_target(b, va);
                // Antisymmetry: (a <= b) && (b <= a)  <=>  a == b.
                assert_eq!(a_le_b && b_le_a, va == vb);
                // Equality consistency: values equal iff the bytes are equal.
                assert_eq!(va == vb, a == b);
            }
        }
    }

    #[test]
    fn deterministic_random_vectors() {
        // hash_meets_target must equal the direct U256 ordering for many
        // pseudo-random (digest, target) pairs, and be perfectly repeatable.
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        for _ in 0..50_000 {
            let mut digest = [0u8; 32];
            let mut tbytes = [0u8; 32];
            for k in 0..4 {
                digest[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
                tbytes[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
            }
            let target = U256::from_be_bytes(tbytes);
            let expected = digest_to_u256(&digest) <= target;
            let got = hash_meets_target(&digest, target);
            assert_eq!(got, expected);
            // Repeatable.
            assert_eq!(hash_meets_target(&digest, target), got);
        }
    }
}
