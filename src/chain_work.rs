//! Chain work (`Veltris-Consensus-Spec-v1.1` §8).
//!
//! Two quantities are defined here and nothing else:
//!
//! 1. **Per-block work** — the expected number of proof-of-work digests a block
//!    at a given target represents.
//! 2. **Cumulative chain work** — the running sum of per-block work, accumulated
//!    with *saturating* addition.
//!
//! This module deliberately does **not** select the best chain, compute
//! difficulty (ASERT, §10), touch genesis, or wire work into block validation.
//! Those are separate, later concerns.
//!
//! # Normative formula (spec §8)
//!
//! ```text
//! W(target) = floor( 2^256 / (target + 1) )
//! ```
//!
//! `target` is an *inclusive* proof-of-work bound (§7), so exactly `target + 1`
//! of the `2^256` possible digests satisfy it; `W` is the reciprocal of that
//! acceptance probability. The numerator is `2^256` (not `2^256 - 1`), the
//! division **floors**, and the true value is **not** incremented — the `+1`
//! that appears below is part of an exact algebraic identity, not extra work.
//!
//! ## Representing `2^256`
//!
//! `2^256` does not fit in a [`U256`]. The spec's SHOULD identity avoids it:
//!
//! ```text
//! W(target) = floor( (2^256 - 1 - target) / (target + 1) ) + 1
//! ```
//!
//! **Derivation.** Let `N = 2^256` and `d = target + 1 >= 1`. Then
//! `N - 1 - target = N - d`, so
//!
//! ```text
//! floor((N - 1 - target) / d) + 1 = floor((N - d) / d) + 1
//!                                  = floor(N/d - 1) + 1
//!                                  = floor(N/d) - 1 + 1        (1 is an integer)
//!                                  = floor(N/d).
//! ```
//!
//! The identity is therefore **exact** for every `target` with `d >= 1`. Both
//! operands stay within 256 bits whenever `target < 2^256 - 1`:
//! `2^256 - 1 - target = U256::MAX - target` (a subtraction that never
//! underflows, since `target <= MAX`) and `target + 1` (which only overflows at
//! `target == MAX`). The two edge targets are handled explicitly:
//!
//! * `target == 0` → `W = 2^256`, which is **not representable**; the raw helper
//!   returns `None`. Zero is below `MIN_TARGET`, so the validated helper rejects
//!   it as out of domain before this can matter.
//! * `target == 2^256 - 1` (`U256::MAX`) → `W = 1` **by definition** (§8); it is
//!   returned directly, sidestepping the `target + 1` overflow.
//!
//! For every other target (`1 <= target <= 2^256 - 2`) the result is at most
//! `2^255` and always representable, so the computation cannot overflow.
//!
//! # Cumulative work and overflow (spec §8, §12)
//!
//! `Work(chain) = Σ W(target(b))` **MUST** be accumulated with *saturating*
//! addition ("wrapping accumulation is a chain-split condition"). [`add_work`]
//! implements exactly that: at 256 bits it clamps to [`U256::MAX`] rather than
//! wrapping. A separate [`checked_add_work`] is offered for callers that would
//! rather observe the overflow as `None`; the **consensus rule is saturation**,
//! and `add_work` is the normative operation.

use crate::compact_target::MIN_TARGET;
use crate::u256::U256;
use std::fmt;

/// Why a target is outside the domain on which block work is defined for
/// consensus. The domain is `[MIN_TARGET, POW_LIMIT]` (spec §5, §8, §16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainWorkError {
    /// `target < MIN_TARGET` (`2^16`). Includes a zero target.
    TargetBelowMinimum,
    /// `target > POW_LIMIT` for the network in question.
    TargetAboveLimit,
}

impl fmt::Display for ChainWorkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChainWorkError::TargetBelowMinimum => {
                write!(f, "target is below MIN_TARGET (2^16)")
            }
            ChainWorkError::TargetAboveLimit => {
                write!(f, "target exceeds the network POW_LIMIT")
            }
        }
    }
}

impl std::error::Error for ChainWorkError {}

/// Raw per-block work `W(target) = floor(2^256 / (target + 1))` (spec §8),
/// computed via the exact identity documented on this module.
///
/// Total over all of `U256` except the single unrepresentable point:
///
/// * `target == 0` → `None` (`W` would be `2^256`).
/// * `target == U256::MAX` → `Some(1)` (`W = 1` by definition).
/// * otherwise → `Some(W)`, always `<= 2^255`.
///
/// This is a pure mathematical helper: it applies **no** domain validation. For
/// consensus use [`checked_block_work`], which enforces `[MIN_TARGET,
/// POW_LIMIT]`. The function is panic-free for every possible input.
pub fn block_work(target: U256) -> Option<U256> {
    // W(0) = 2^256, not representable in 256 bits.
    if target.is_zero() {
        return None;
    }
    // W(2^256 - 1) = 1 by definition (§8); also avoids the target + 1 overflow.
    if target == U256::MAX {
        return Some(U256::from_u64(1));
    }
    // target is now in [1, 2^256 - 2]; both operands below are exact in U256.
    let one = U256::from_u64(1);
    // numerator = (2^256 - 1) - target; never underflows because target <= MAX.
    let numerator = U256::MAX.checked_sub(target)?;
    // divisor = target + 1; cannot overflow because target < MAX here.
    let divisor = target.checked_add(one)?;
    // quotient = floor(numerator / divisor); divisor >= 2, so never None here.
    let quotient = numerator.checked_div(divisor)?;
    // + 1 completes the identity; quotient <= 2^255 - 1, so this never overflows.
    quotient.checked_add(one)
}

/// Validated per-block work for consensus. Rejects any target outside
/// `[MIN_TARGET, pow_limit]` and otherwise returns `W(target)`.
///
/// `pow_limit` is the network's proof-of-work limit (the genesis target; for
/// Veltris mainnet, `2^243`). Passing it explicitly keeps this primitive free of
/// any network selection, matching [`crate::compact_target::decode_compact_target`].
pub fn checked_block_work(target: U256, pow_limit: U256) -> Result<U256, ChainWorkError> {
    if target < MIN_TARGET {
        return Err(ChainWorkError::TargetBelowMinimum);
    }
    if target > pow_limit {
        return Err(ChainWorkError::TargetAboveLimit);
    }
    // In [MIN_TARGET, pow_limit] the target is in [2^16, 2^256 - 2], so
    // `block_work` is always `Some`. The `None` arm is unreachable but is mapped
    // to a deterministic error rather than unwrapped, keeping this panic-free.
    match block_work(target) {
        Some(w) => Ok(w),
        None => Err(ChainWorkError::TargetBelowMinimum),
    }
}

/// Accumulate cumulative chain work with **saturating** addition (spec §8, §12):
/// the running total plus `block_work`, clamped to [`U256::MAX`] on overflow.
/// This is the normative consensus operation; it never wraps.
pub fn add_work(total: U256, block_work: U256) -> U256 {
    total.saturating_add(block_work)
}

/// Checked cumulative addition: the sum, or `None` if it would exceed
/// `2^256 - 1`. Offered for callers that prefer to observe overflow explicitly;
/// the consensus rule (spec §8) is saturation, see [`add_work`].
pub fn checked_add_work(total: U256, block_work: U256) -> Option<U256> {
    total.checked_add(block_work)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// POW_LIMIT for Veltris mainnet (genesis target), spec §15.
    const POW_LIMIT: U256 = U256::pow2(243);

    // -- edge targets ------------------------------------------------------

    #[test]
    fn work_at_target_zero_is_none() {
        // W(0) = 2^256, not representable.
        assert_eq!(block_work(U256::ZERO), None);
    }

    #[test]
    fn work_at_target_max_is_one() {
        // W(2^256 - 1) = 1 by definition.
        assert_eq!(block_work(U256::MAX), Some(U256::from_u64(1)));
    }

    #[test]
    fn work_at_target_max_minus_one_is_one() {
        // floor(2^256 / (2^256 - 1)) = 1.
        let t = U256::MAX.checked_sub(U256::from_u64(1)).unwrap();
        assert_eq!(block_work(t), Some(U256::from_u64(1)));
    }

    #[test]
    fn work_at_target_one_is_2_255() {
        // floor(2^256 / 2) = 2^255.
        assert_eq!(block_work(U256::from_u64(1)), Some(U256::pow2(255)));
    }

    // -- known simple values, independently derived ------------------------

    #[test]
    fn work_of_power_of_two_minus_one_is_power_of_two() {
        // If target = 2^k - 1 then target + 1 = 2^k and
        // W = floor(2^256 / 2^k) = 2^(256 - k), exact.
        for k in [1u32, 8, 16, 64, 128, 200, 243, 255] {
            let target = U256::pow2(k).checked_sub(U256::from_u64(1)).unwrap();
            assert_eq!(
                block_work(target),
                Some(U256::pow2(256 - k)),
                "W(2^{k} - 1) must be 2^{}",
                256 - k
            );
        }
    }

    #[test]
    fn work_around_a_power_of_two() {
        // The clean point: target = 2^k - 1 gives target + 1 = 2^k, which
        // divides 2^256 exactly, so W = 2^(256-k). Its neighbours bracket it
        // by monotonicity.
        let k = 200u32;
        let clean = U256::pow2(k).checked_sub(U256::from_u64(1)).unwrap(); // 2^k - 1
        let w_clean = block_work(clean).unwrap();
        assert_eq!(w_clean, U256::pow2(256 - k), "W(2^{k} - 1) = 2^{}", 256 - k);
        // One easier (larger) target -> no more work.
        let easier = block_work(U256::pow2(k)).unwrap();
        assert!(easier <= w_clean);
        // One harder (smaller) target -> no less work.
        let harder = block_work(clean.checked_sub(U256::from_u64(1)).unwrap()).unwrap();
        assert!(harder >= w_clean);
    }

    #[test]
    fn work_at_pow_limit_is_2_13_minus_1() {
        // POW_LIMIT = 2^243. Since 2^243 = -1 (mod 2^243 + 1), 2^256 = -2^13,
        // so the quotient loses exactly one: W = 2^13 - 1 = 8191.
        let w = block_work(POW_LIMIT).unwrap();
        assert_eq!(w, U256::from_u64(8191), "W(2^243) = 2^13 - 1");
    }

    #[test]
    fn work_at_min_target_is_just_under_2_240() {
        // MIN_TARGET = 2^16. Because 2^16 + 1 does NOT cleanly divide 2^256, the
        // work is 2^240 - (about 2^224), i.e. strictly inside (2^239, 2^240).
        // The exact value (2^256 - 1)/(2^16 + 1) is cross-checked in the
        // independent reference; here we pin the derivable bound.
        let w = block_work(MIN_TARGET).unwrap();
        assert!(w < U256::pow2(240), "W(2^16) < 2^240");
        assert!(w > U256::pow2(239), "W(2^16) > 2^239");
        // Remainder identity: 2^256 = 1 (mod 2^16 + 1), so W*(2^16+1) = 2^256-1,
        // hence dividing MAX by (2^16 + 1) has remainder 0 and the same quotient.
        let d = MIN_TARGET.checked_add(U256::from_u64(1)).unwrap();
        let (q, r) = U256::MAX.div_rem(d).unwrap();
        assert_eq!(r, U256::ZERO, "(2^256 - 1) is divisible by 2^16 + 1");
        assert_eq!(q, w, "W(2^16) = (2^256 - 1)/(2^16 + 1)");
    }

    // -- monotonicity ------------------------------------------------------

    #[test]
    fn work_is_non_increasing_in_target() {
        // A larger (easier) target represents less work: strictly monotone
        // except where integer rounding flattens adjacent quotients.
        let mut prev: Option<U256> = None;
        let mut saw_strict = false;
        let mut saw_equal = false;
        for k in 1..=255u32 {
            let w = block_work(U256::pow2(k)).unwrap();
            if let Some(p) = prev {
                assert!(w <= p, "W(2^{k}) must be <= W(2^{})", k - 1);
                if w < p {
                    saw_strict = true;
                } else {
                    saw_equal = true;
                }
            }
            prev = Some(w);
        }
        assert!(saw_strict, "expected strict decreases across the range");
        let _ = saw_equal; // equal cases appear only near the top; not required
    }

    #[test]
    fn work_strict_and_equal_cases() {
        // Strict: doubling the target roughly halves the work.
        let a = block_work(U256::pow2(100)).unwrap();
        let b = block_work(U256::pow2(101)).unwrap();
        assert!(b < a, "doubling the target must strictly reduce work");
        // Equal by rounding: near the top the quotient is 1 for a whole band.
        let hi1 = U256::MAX.checked_sub(U256::from_u64(1)).unwrap(); // 2^256 - 2
        let hi2 = U256::MAX.checked_sub(U256::from_u64(2)).unwrap(); // 2^256 - 3
        assert_eq!(block_work(hi1), block_work(hi2), "both are W = 1");
    }

    #[test]
    fn work_monotone_around_scale_boundaries() {
        // Walk a small neighbourhood on each side of the required scale points
        // and confirm W is non-increasing across every adjacent step, and that
        // a genuine quotient transition (strict decrease) is observed near each.
        let one = U256::from_u64(1);
        for p in [16u32, 32, 64, 128, 192, 243] {
            let center = U256::pow2(p);
            // Build an ascending ladder center-3 .. center+3 (clamped away from 0).
            let mut targets = Vec::new();
            for delta in 0..=6i64 {
                let d = U256::from_u64((delta.unsigned_abs()) as u64);
                // center - 3 + delta
                let base = center.checked_sub(U256::from_u64(3)).unwrap_or(one);
                targets.push(base.checked_add(d).unwrap());
            }
            let mut prev: Option<U256> = None;
            let mut saw_strict = false;
            for t in &targets {
                let w = block_work(*t).unwrap();
                if let Some(pw) = prev {
                    assert!(w <= pw, "W must not rise as target grows near 2^{p}");
                    if w < pw {
                        saw_strict = true;
                    }
                }
                prev = Some(w);
            }
            // Across a window spanning a power of two, at least one exact
            // quotient transition must occur (work is huge here, so every unit
            // step in a small target changes the quotient).
            assert!(saw_strict, "expected a strict work decrease near 2^{p}");
        }
    }

    // -- validated helper --------------------------------------------------

    #[test]
    fn checked_block_work_enforces_domain() {
        // Below MIN_TARGET.
        assert_eq!(
            checked_block_work(U256::ZERO, POW_LIMIT),
            Err(ChainWorkError::TargetBelowMinimum)
        );
        assert_eq!(
            checked_block_work(
                MIN_TARGET.checked_sub(U256::from_u64(1)).unwrap(),
                POW_LIMIT
            ),
            Err(ChainWorkError::TargetBelowMinimum)
        );
        // Above POW_LIMIT.
        assert_eq!(
            checked_block_work(POW_LIMIT.checked_add(U256::from_u64(1)).unwrap(), POW_LIMIT),
            Err(ChainWorkError::TargetAboveLimit)
        );
        // In domain: agrees with the raw helper.
        for t in [MIN_TARGET, U256::pow2(100), POW_LIMIT] {
            assert_eq!(checked_block_work(t, POW_LIMIT), Ok(block_work(t).unwrap()));
        }
    }

    // -- cumulative work ---------------------------------------------------

    #[test]
    fn cumulative_zero_plus_work() {
        let w = block_work(POW_LIMIT).unwrap();
        assert_eq!(add_work(U256::ZERO, w), w);
        assert_eq!(checked_add_work(U256::ZERO, w), Some(w));
    }

    #[test]
    fn cumulative_ordinary_addition() {
        let a = block_work(U256::pow2(100)).unwrap();
        let b = block_work(U256::pow2(150)).unwrap();
        let sum = a.checked_add(b).unwrap();
        assert_eq!(add_work(a, b), sum);
        assert_eq!(checked_add_work(a, b), Some(sum));
    }

    #[test]
    fn cumulative_exact_maximum_boundary() {
        // total = MAX - w, adding w reaches exactly MAX with no saturation.
        let w = block_work(U256::pow2(200)).unwrap();
        let total = U256::MAX.checked_sub(w).unwrap();
        assert_eq!(add_work(total, w), U256::MAX);
        assert_eq!(checked_add_work(total, w), Some(U256::MAX));
    }

    #[test]
    fn cumulative_one_past_maximum_saturates() {
        // total = MAX - w + 1, adding w would be MAX + 1: saturates, never wraps.
        let w = block_work(U256::pow2(200)).unwrap();
        let total = U256::MAX
            .checked_sub(w)
            .unwrap()
            .checked_add(U256::from_u64(1))
            .unwrap();
        assert_eq!(add_work(total, w), U256::MAX, "must clamp, not wrap to 0");
        assert_eq!(
            checked_add_work(total, w),
            None,
            "checked variant reports it"
        );
        // The wrap that the spec forbids would have produced 0.
        assert_ne!(add_work(total, w), U256::ZERO);
    }

    #[test]
    fn cumulative_associative_without_overflow() {
        let a = block_work(U256::pow2(60)).unwrap();
        let b = block_work(U256::pow2(90)).unwrap();
        let c = block_work(U256::pow2(120)).unwrap();
        let left = add_work(add_work(a, b), c);
        let right = add_work(a, add_work(b, c));
        assert_eq!(left, right, "saturating add is associative below the cap");
    }

    #[test]
    fn cumulative_growth_is_monotone() {
        // Folding a sequence of block works yields a non-decreasing running sum.
        let works: Vec<U256> = [243u32, 240, 200, 150, 100, 64, 32, 16]
            .iter()
            .map(|&k| block_work(U256::pow2(k)).unwrap())
            .collect();
        let mut total = U256::ZERO;
        for w in works {
            let next = add_work(total, w);
            assert!(next >= total, "cumulative work must never decrease");
            total = next;
        }
        assert!(total > U256::ZERO);
    }

    // -- determinism / parity ----------------------------------------------

    #[test]
    fn deterministic_sweep_is_repeatable() {
        // Recompute the same pseudo-random targets twice; results must match.
        let run = || {
            let mut state = 0x0F0F_F0F0_1234_5678u64;
            let mut next = || {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                state
            };
            let mut acc = U256::ZERO;
            for _ in 0..5_000 {
                let mut b = [0u8; 32];
                for k in 0..4 {
                    b[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
                }
                // Force target into [1, MAX-1] so block_work is always Some.
                let mut t = U256::from_be_bytes(b);
                if t.is_zero() {
                    t = U256::from_u64(1);
                }
                if t == U256::MAX {
                    t = U256::MAX.checked_sub(U256::from_u64(1)).unwrap();
                }
                acc = add_work(acc, block_work(t).unwrap());
            }
            acc
        };
        assert_eq!(run(), run());
    }
}
