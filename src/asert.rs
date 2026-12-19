//! ASERT difficulty adjustment (`Veltris-Consensus-Spec-v1.1` §9–§12).
//!
//! Absolutely Scheduled Exponentially Rising Targets. Given an **anchor** block
//! and the **parent** of the block being solved, this computes the parent's
//! child's required target. It is the retarget mathematics **only** — it does
//! not read or write chains, validate blocks, select forks, or touch genesis.
//!
//! # Normative formula (spec §10, verbatim)
//!
//! ```text
//! Δt := t_parent - t_anchor                      // i64, MAY be negative
//! Δh := parent_height - anchor_height            // i64, >= 0
//!
//! ideal        := TARGET_SPACING * (Δh + 1)
//! exponent_num := (Δt - ideal) * 65536
//! exponent     := trunc_div(exponent_num, HALF_LIFE)   // toward zero (§11.1)
//!
//! frac   := exponent AND 0xFFFF                   // u64, in [0, 65535]
//! shifts := (exponent - frac) >> 16               // arithmetic shift (§11.2)
//!
//! factor := 65536 + poly(frac)                    // in [65536, 131071]
//!
//! if shifts >  232:  return POW_LIMIT             // TERMINAL (E-2)
//! if shifts < -232:  return MIN_TARGET            // TERMINAL (E-2)
//!
//! P    := anchor_target * factor                  // >= 512-bit, < 2^273
//! Q    := (shifts >= 0) ? (P << shifts) : (P >> -shifts)   // < 2^505
//! next := Q >> 16
//!
//! if next < MIN_TARGET:  next := MIN_TARGET       // E-1
//! if next > POW_LIMIT:    next := POW_LIMIT        // once, at the end
//! ```
//!
//! where
//!
//! ```text
//! poly(f) = ( 195766423245049 * f
//!           +      971821376 * f^2
//!           +           5127 * f^3
//!           +           2^47
//!           ) >> 48
//! ```
//!
//! `TARGET_SPACING = 150 s`, `HALF_LIFE = 3600 s`, `MIN_TARGET = 2^16`.
//!
//! # Arithmetic decisions (all consensus-mandated, integer-only)
//!
//! * **Scalar path in `i128`.** The spec permits "`i64` or wider" for
//!   `exponent_num` (§12). `i128` holds every intermediate — `|Δt|` and `|Δh|`
//!   are bounded by the `u64`/`i64` input ranges, so `(Δt - ideal) * 65536` is
//!   at most ~`2^88` — and makes the scalar path provably panic-free. The
//!   two's-complement `AND 0xFFFF` and arithmetic `>> 16` yield the **same**
//!   `frac`/`shifts` in `i128` as in `i64` for any given value, because both
//!   operate on the low bits / floor-divide independently of storage width.
//! * **`trunc_div` toward zero** (§11.1). Rust `/` on integers truncates toward
//!   zero, which is required — flooring (Python `//`) is wrong for negatives.
//! * **Arithmetic `>>`** (§11.2). Rust `>>` on a signed value is arithmetic.
//! * **`poly` in `u128`.** The spec mandates `u64` or wider; the true sum is
//!   `< u64::MAX` (99.999% of the range) so `u128` yields the **identical**
//!   `floor(sum >> 48)` with zero overflow risk and no reordering.
//! * **Wide path in a private 512-bit integer** ([`U512`]). `P < 2^273` and, for
//!   `|shifts| <= 232`, `Q < 2^505 < 2^512`, so 512 bits is exact and sufficient
//!   (spec §12). No mid-computation substitution: the full width is carried and
//!   the single `MIN_TARGET`/`POW_LIMIT` clamp is applied once at the end. A
//!   value still `> 256` bits after `>> 16` is, by definition, `> POW_LIMIT` and
//!   clamps to it — the correct result, not an overflow.
//!
//! Every return value is in `[MIN_TARGET, POW_LIMIT]` and therefore canonically
//! encodable (§13). The function is total and panic-free for every input.

use crate::compact_target::MIN_TARGET;
use crate::u256::U256;

/// Target block spacing, seconds (spec §10).
pub const TARGET_SPACING: i128 = 150;
/// ASERT half-life, seconds (spec §10).
pub const HALF_LIFE: i128 = 3600;

/// Maximum magnitude of `shifts` before a terminal clamp (spec §10, E-2). Beyond
/// this the result is pinned to one end of `[MIN_TARGET, POW_LIMIT]`, and no
/// shift by `> 232` is ever performed (avoiding shift-past-width UB/panics).
const SHIFT_BOUND: i128 = 232;

/// The fixed-point fractional factor `poly(f)` (spec §10/§12), approximating
/// `(2^(f/65536) - 1) * 65536`. Returns a value in `[0, 65535]`; `poly(0) == 0`.
///
/// Evaluated in `u128`: the true sum is below `u64::MAX`, so this reproduces the
/// mandated `u64` result exactly while being provably free of overflow. `frac`
/// is always in `[0, 65535]` by construction; larger inputs are accepted and
/// still cannot overflow `u128`.
pub fn poly(frac: u64) -> u128 {
    let f = frac as u128;
    let sum = 195_766_423_245_049u128 * f
        + 971_821_376u128 * f * f
        + 5_127u128 * f * f * f
        + (1u128 << 47);
    sum >> 48
}

/// Compute the ASERT target for the child of `parent`, anchored at `anchor`
/// (spec §10). All inputs are explicit; there is no hidden state.
///
/// * `anchor_target` — the anchor block's target (`decode(anchor_nbits)`).
/// * `anchor_height` — the anchor block's height.
/// * `anchor_time`   — the anchor block's reference time (`MTP` at the anchor;
///   the genesis timestamp for a genesis anchor).
/// * `parent_height` — height of the block being extended.
/// * `parent_time`   — `MTP` over the parent and its ancestors.
/// * `pow_limit`     — the network's proof-of-work limit (genesis target).
///
/// Returns the target for the block at `parent_height + 1`, always within
/// `[MIN_TARGET, pow_limit]`.
pub fn asert_next_target(
    anchor_target: U256,
    anchor_height: u64,
    anchor_time: i64,
    parent_height: u64,
    parent_time: i64,
    pow_limit: U256,
) -> U256 {
    // -- scalar path (i128, panic-free) --------------------------------------
    let delta_t = parent_time as i128 - anchor_time as i128;
    let delta_h = parent_height as i128 - anchor_height as i128; // spec: >= 0
    let ideal = TARGET_SPACING * (delta_h + 1);
    let exponent_num = (delta_t - ideal) * 65536;
    let exponent = exponent_num / HALF_LIFE; // trunc toward zero (§11.1)

    let frac = (exponent & 0xFFFF) as u64; // [0, 65535]
    let shifts = (exponent - frac as i128) >> 16; // arithmetic shift (§11.2)

    // -- terminal shift bounds (E-2), before any shift -----------------------
    if shifts > SHIFT_BOUND {
        return pow_limit;
    }
    if shifts < -SHIFT_BOUND {
        return MIN_TARGET;
    }

    let factor = 65536u64 + poly(frac) as u64; // [65536, 131071], fits u64

    // -- wide path (>= 512-bit, exact) ---------------------------------------
    let p = U512::from_u256(anchor_target).mul_u64(factor); // < 2^273
    let q = if shifts >= 0 {
        p.shl(shifts as u32) // shifts in [0, 232]
    } else {
        p.shr((-shifts) as u32) // -shifts in [1, 232]
    };
    let next = q.shr(16);

    // -- single clamp at the end (E-1) ---------------------------------------
    let min_t = U512::from_u256(MIN_TARGET);
    let pow_l = U512::from_u256(pow_limit);
    if next.lt(&min_t) {
        MIN_TARGET
    } else if next.gt(&pow_l) {
        pow_limit
    } else {
        next.to_u256() // in band, so the high 256 bits are zero
    }
}

/// A minimal fixed-width 512-bit unsigned integer, private to the ASERT wide
/// path. Eight little-endian `u64` limbs (`limbs[0]` least significant).
///
/// It provides only what §10 needs — construct from a `U256`, multiply by a
/// small factor, logical shifts, ordering, and narrowing back to `U256`. All
/// operations are integer-only and panic-free for the bounded inputs ASERT
/// produces (`P < 2^273`, `Q < 2^505`).
#[derive(Clone, Copy, PartialEq, Eq)]
struct U512 {
    limbs: [u64; 8],
}

impl U512 {
    const ZERO: U512 = U512 { limbs: [0; 8] };

    /// Widen a 256-bit value into the low four limbs.
    fn from_u256(v: U256) -> U512 {
        let be = v.to_be_bytes(); // 32 bytes, be[0] most significant
        let mut limbs = [0u64; 8];
        let mut i = 0;
        while i < 4 {
            let mut chunk = [0u8; 8];
            chunk.copy_from_slice(&be[i * 8..i * 8 + 8]);
            // be[0..8] is the most significant 64 bits -> limb index 3.
            limbs[3 - i] = u64::from_be_bytes(chunk);
            i += 1;
        }
        U512 { limbs }
    }

    /// Multiply by a `u64`. Products are accumulated in `u128`, so no partial
    /// product overflows. Any carry past limb 7 is discarded; for ASERT this
    /// never occurs because `anchor_target * factor < 2^273`.
    fn mul_u64(self, m: u64) -> U512 {
        let mut out = [0u64; 8];
        let mut carry = 0u128;
        let mut i = 0;
        while i < 8 {
            let prod = self.limbs[i] as u128 * m as u128 + carry;
            out[i] = prod as u64;
            carry = prod >> 64;
            i += 1;
        }
        U512 { limbs: out }
    }

    /// Logical left shift by `n` bits. Bits shifted past bit 511 are discarded;
    /// for ASERT (`n <= 232`, value `< 2^273`) none are significant.
    fn shl(self, n: u32) -> U512 {
        if n == 0 {
            return self;
        }
        if n >= 512 {
            return U512::ZERO;
        }
        let limb_shift = (n / 64) as usize;
        let bit = n % 64;
        let mut out = [0u64; 8];
        let mut i = 7i32;
        while i >= 0 {
            let idx = i as usize;
            if idx >= limb_shift {
                let src = idx - limb_shift;
                let mut v = self.limbs[src] << bit;
                if bit > 0 && src >= 1 {
                    v |= self.limbs[src - 1] >> (64 - bit);
                }
                out[idx] = v;
            }
            i -= 1;
        }
        U512 { limbs: out }
    }

    /// Logical right shift by `n` bits.
    fn shr(self, n: u32) -> U512 {
        if n == 0 {
            return self;
        }
        if n >= 512 {
            return U512::ZERO;
        }
        let limb_shift = (n / 64) as usize;
        let bit = n % 64;
        let mut out = [0u64; 8];
        let mut i = 0;
        while i < 8 {
            let src = i + limb_shift;
            if src < 8 {
                let mut v = self.limbs[src] >> bit;
                if bit > 0 && src + 1 < 8 {
                    v |= self.limbs[src + 1] << (64 - bit);
                }
                out[i] = v;
            }
            i += 1;
        }
        U512 { limbs: out }
    }

    /// `self < other`, comparing most-significant limb first.
    fn lt(&self, other: &U512) -> bool {
        let mut i = 7i32;
        while i >= 0 {
            let idx = i as usize;
            if self.limbs[idx] != other.limbs[idx] {
                return self.limbs[idx] < other.limbs[idx];
            }
            i -= 1;
        }
        false
    }

    /// `self > other`, comparing most-significant limb first.
    fn gt(&self, other: &U512) -> bool {
        let mut i = 7i32;
        while i >= 0 {
            let idx = i as usize;
            if self.limbs[idx] != other.limbs[idx] {
                return self.limbs[idx] > other.limbs[idx];
            }
            i -= 1;
        }
        false
    }

    /// Narrow to `U256` using the low four limbs. Callers use this only after
    /// the clamp has established the value is `<= POW_LIMIT < 2^256`, so the
    /// high four limbs are zero.
    fn to_u256(self) -> U256 {
        let mut be = [0u8; 32];
        let mut i = 0;
        while i < 4 {
            be[i * 8..i * 8 + 8].copy_from_slice(&self.limbs[3 - i].to_be_bytes());
            i += 1;
        }
        U256::from_be_bytes(be)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // POW_LIMIT used by the spec's §5 vector table: the anchor there IS the
    // limit (2^232), which is why the "loosen" vectors clamp.
    const V5_ANCHOR: U256 = U256::pow2(232);
    const V5_POW_LIMIT: U256 = U256::pow2(232);

    fn hex(v: U256) -> String {
        v.to_hex()
    }

    // -- normative §5 vectors (anchor 2^232, spacing 150, half-life 3600) -----

    #[test]
    fn spec_vector_table_5() {
        // (Δt, Δh, expected next-target hex) straight from the spec vectors.
        let cases: [(i64, u64, &str); 8] = [
            (
                150,
                0,
                "0000010000000000000000000000000000000000000000000000000000000000",
            ),
            (
                0,
                0,
                "000000f8ba800000000000000000000000000000000000000000000000000000",
            ),
            (
                3750,
                0,
                "0000010000000000000000000000000000000000000000000000000000000000",
            ),
            (
                -3450,
                0,
                "0000008000000000000000000000000000000000000000000000000000000000",
            ),
            (
                15000,
                99,
                "0000010000000000000000000000000000000000000000000000000000000000",
            ),
            (
                7500,
                99,
                "0000003c6a000000000000000000000000000000000000000000000000000000",
            ),
            (
                30000,
                99,
                "0000010000000000000000000000000000000000000000000000000000000000",
            ),
            (
                0,
                99,
                "0000000e41880000000000000000000000000000000000000000000000000000",
            ),
        ];
        // Anchor at height 0, time 0; parent at height Δh, time Δt.
        for (idx, (dt, dh, want)) in cases.iter().enumerate() {
            let got = asert_next_target(V5_ANCHOR, 0, 0, *dh, *dt, V5_POW_LIMIT);
            assert_eq!(hex(got), *want, "spec vector {} mismatch", idx + 1);
        }
    }

    // -- exact-halving vectors (anchor 2^200, POW_LIMIT 2^232, headroom) ------

    #[test]
    fn spec_exact_halving() {
        let anchor = U256::pow2(200);
        let pow_limit = U256::pow2(232);
        // One half-life behind schedule -> exactly double (2^201).
        let up = asert_next_target(anchor, 0, 0, 0, 3750, pow_limit);
        assert_eq!(up, U256::pow2(201), "one half-life slow doubles exactly");
        // One half-life ahead of schedule -> exactly half (2^199).
        let down = asert_next_target(anchor, 0, 0, 0, -3450, pow_limit);
        assert_eq!(down, U256::pow2(199), "one half-life fast halves exactly");
    }

    // -- shift boundaries (Part D): terminal vs computed at ±232 / ±233 ------

    #[test]
    fn shift_boundary_matrix() {
        // With Δh = 0, ideal = 150. Choosing Δt = 150 + 3600*k gives exponent =
        // k*65536 exactly, so frac = 0 and shifts = k. This lets us hit each
        // boundary precisely.
        let dt_for = |k: i64| -> i64 { 150 + 3600 * k };

        // Positive side: anchor 2^16, pow_limit 2^255 so shifts=232 stays in
        // band (observable) while shifts=233 clamps terminally to POW_LIMIT.
        let anchor = U256::pow2(16);
        let pow_limit = U256::pow2(255);
        // shifts = 0 -> unchanged anchor.
        assert_eq!(
            asert_next_target(anchor, 0, 0, 0, dt_for(0), pow_limit),
            anchor,
            "shifts=0 reproduces anchor"
        );
        // shifts = 231, 232 computed: anchor * 2^shifts, no terminal, no clamp.
        assert_eq!(
            asert_next_target(anchor, 0, 0, 0, dt_for(231), pow_limit),
            U256::pow2(16 + 231),
            "shifts=231 computed"
        );
        assert_eq!(
            asert_next_target(anchor, 0, 0, 0, dt_for(232), pow_limit),
            U256::pow2(16 + 232),
            "shifts=232 is the last non-terminal value (2^248, not clamped)"
        );
        // shifts = 233 -> terminal POW_LIMIT (the shift is skipped entirely).
        assert_eq!(
            asert_next_target(anchor, 0, 0, 0, dt_for(233), pow_limit),
            pow_limit,
            "shifts=233 returns POW_LIMIT terminally"
        );

        // Negative side: anchor 2^255 so shifts=-232 stays above MIN_TARGET
        // (observable) while shifts=-233 clamps terminally to MIN_TARGET.
        let anchor_hi = U256::pow2(255);
        let pow_limit_hi = U256::pow2(255);
        assert_eq!(
            asert_next_target(anchor_hi, 0, 0, 0, dt_for(-231), pow_limit_hi),
            U256::pow2(255 - 231),
            "shifts=-231 computed (2^24)"
        );
        assert_eq!(
            asert_next_target(anchor_hi, 0, 0, 0, dt_for(-232), pow_limit_hi),
            U256::pow2(255 - 232),
            "shifts=-232 is the last non-terminal value (2^23)"
        );
        assert_eq!(
            asert_next_target(anchor_hi, 0, 0, 0, dt_for(-233), pow_limit_hi),
            MIN_TARGET,
            "shifts=-233 returns MIN_TARGET terminally"
        );
    }

    // -- poly (§6 sample table) ----------------------------------------------

    #[test]
    fn poly_boundary_values() {
        // Explicit checks at the domain endpoints and their inner neighbours.
        assert_eq!(poly(0), 0, "poly(0) = 0 exactly");
        assert_eq!(poly(1), 1, "poly(1) = 1 (factor 65537)");
        assert_eq!(poly(65535), 65535, "poly(65535) = 65535 (factor 131071)");
        // 65534 is just below the top; monotone and one step under the max.
        let p_lo = poly(65534);
        assert!(p_lo <= 65535, "poly(65534) <= 65535");
        assert!(poly(65535) >= p_lo, "poly non-decreasing at the top");
        assert!(
            poly(1) >= poly(0) && poly(2) >= poly(1),
            "monotone at the bottom"
        );
    }

    #[test]
    fn poly_sample_table() {
        // f -> factor (= 65536 + poly(f)) from the spec §6 table.
        let cases: [(u64, u64); 7] = [
            (0, 65536),
            (1, 65537),
            (8192, 71475),
            (16384, 77938),
            (32768, 92674),
            (49152, 110225),
            (65535, 131071),
        ];
        for (f, factor) in cases {
            assert_eq!(65536 + poly(f) as u64, factor, "poly factor at f={f}");
        }
        assert_eq!(poly(0), 0, "poly(0) must be exactly 0");
    }

    #[test]
    fn poly_is_monotonic_nondecreasing_sampled() {
        // Full monotonicity is checked exhaustively in the reference; here a
        // dense sample guards the production evaluation directly.
        let mut prev = 0u128;
        let mut f = 0u64;
        while f <= 65535 {
            let p = poly(f);
            assert!(p >= prev, "poly must be non-decreasing at f={f}");
            prev = p;
            f += 97; // stride that lands on 65535's neighbourhood
        }
        assert_eq!(poly(65535), 65535, "poly(65535) = 65535 (factor 131071)");
    }

    // -- anchor behaviour -----------------------------------------------------

    #[test]
    fn anchor_reproduces_anchor_target_on_schedule() {
        // Zero elapsed vs ideal: exactly on schedule -> unchanged target.
        // Δh = 0, Δt = ideal = 150.
        let t = asert_next_target(V5_ANCHOR, 0, 0, 0, 150, V5_POW_LIMIT);
        assert_eq!(
            t, V5_ANCHOR,
            "on-schedule single interval reproduces anchor"
        );
        // Multiple exact intervals: Δh = 99, Δt = 150*100 = 15000.
        let t2 = asert_next_target(V5_ANCHOR, 0, 0, 99, 15000, V5_POW_LIMIT);
        assert_eq!(t2, V5_ANCHOR, "100 on-schedule intervals reproduce anchor");
    }

    #[test]
    fn faster_than_schedule_hardens_slower_eases() {
        let anchor = U256::pow2(200);
        let pow_limit = U256::pow2(232);
        // Faster than spacing (Δt < ideal) -> smaller (harder) target.
        let faster = asert_next_target(anchor, 0, 0, 0, 75, pow_limit);
        assert!(
            faster < anchor,
            "faster blocks must harden (smaller target)"
        );
        // Slower than spacing (Δt > ideal) -> larger (easier) target.
        let slower = asert_next_target(anchor, 0, 0, 0, 300, pow_limit);
        assert!(slower > anchor, "slower blocks must ease (larger target)");
    }

    // -- clamps ---------------------------------------------------------------

    #[test]
    fn clamps_at_pow_limit() {
        // Anchor at the limit, loosening -> clamps to POW_LIMIT.
        let got = asert_next_target(V5_ANCHOR, 0, 0, 0, 3750, V5_POW_LIMIT);
        assert_eq!(
            got, V5_POW_LIMIT,
            "loosening at the limit clamps to POW_LIMIT"
        );
    }

    #[test]
    fn clamps_at_min_target() {
        // Anchor already at MIN_TARGET, hardening further -> clamps to MIN_TARGET.
        let got = asert_next_target(MIN_TARGET, 0, 0, 0, -100_000, U256::pow2(243));
        assert_eq!(
            got, MIN_TARGET,
            "hardening at the floor clamps to MIN_TARGET"
        );
    }

    #[test]
    fn large_positive_exponent_terminal_pow_limit() {
        // Enormous slowness -> shifts > 232 -> terminal POW_LIMIT.
        let pow_limit = U256::pow2(243);
        let got = asert_next_target(U256::pow2(100), 0, 0, 0, 1_000_000_000, pow_limit);
        assert_eq!(got, pow_limit, "shifts > 232 returns POW_LIMIT terminally");
    }

    #[test]
    fn large_negative_exponent_terminal_min_target() {
        // Enormous speed -> shifts < -232 -> terminal MIN_TARGET.
        let got = asert_next_target(
            U256::pow2(200),
            0,
            0,
            1_000_000,
            -1_000_000_000,
            U256::pow2(232),
        );
        assert_eq!(
            got, MIN_TARGET,
            "shifts < -232 returns MIN_TARGET terminally"
        );
    }

    // -- drift ---------------------------------------------------------------

    #[test]
    fn height_and_timestamp_drift_are_monotonic() {
        let anchor = U256::pow2(200);
        let pow_limit = U256::pow2(232);
        // Holding Δt fixed, more height (more expected blocks) -> ideal grows ->
        // (Δt - ideal) shrinks -> harder target. So target is non-increasing in Δh.
        let mut prev: Option<U256> = None;
        for dh in [0u64, 1, 10, 50, 100] {
            let t = asert_next_target(anchor, 0, 0, dh, 6000, pow_limit);
            if let Some(p) = prev {
                assert!(t <= p, "more height at fixed Δt must not ease (Δh={dh})");
            }
            prev = Some(t);
        }
        // Holding Δh fixed, more elapsed time -> easier target (non-decreasing).
        let mut prev2: Option<U256> = None;
        for dt in [1000i64, 3000, 6000, 9000, 12000] {
            let t = asert_next_target(anchor, 0, 0, 20, dt, pow_limit);
            if let Some(p) = prev2 {
                assert!(t >= p, "more elapsed time must not harden (Δt={dt})");
            }
            prev2 = Some(t);
        }
    }

    // -- determinism ---------------------------------------------------------

    #[test]
    fn deterministic_and_always_in_band() {
        // Every result must lie in [MIN_TARGET, POW_LIMIT] and be repeatable.
        let pow_limit = U256::pow2(243);
        let mut state = 0x2024_ABCD_1234_5678u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        for _ in 0..10_000 {
            let anchor = U256::pow2(16 + (next() % 228) as u32); // in [2^16, 2^243]
            let dh = next() % 1_000_000;
            let dt = (next() % 2_000_000) as i64 - 1_000_000; // may be negative
            let a = asert_next_target(anchor, 0, 0, dh, dt, pow_limit);
            let b = asert_next_target(anchor, 0, 0, dh, dt, pow_limit);
            assert_eq!(a, b, "must be deterministic");
            assert!(a >= MIN_TARGET, "never below MIN_TARGET");
            assert!(a <= pow_limit, "never above POW_LIMIT");
        }
    }
}
