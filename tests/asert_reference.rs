//! Phase 90 — independent reference check for ASERT (`spec §9–§12`).
//!
//! Production ([`veltris::asert::asert_next_target`]) does the wide `>= 512`-bit
//! step with eight little-endian `u64` limbs. This verifier is independent in
//! representation and algorithm for that step: it uses **big-endian byte arrays
//! (base 256)** with byte-wise multiply and bit shifts. The scalar exponent /
//! `frac` / `shifts` derivation is the spec formula (there is no alternative
//! form), recomputed here in `i128` from first principles, and `poly` is checked
//! against the spec's published factor table rather than production's output.
//!
//! The reference never calls `asert_next_target` to produce an expected value.

use veltris::asert::{HALF_LIFE, TARGET_SPACING, asert_next_target, poly};
use veltris::u256::U256;

// ---------------------------------------------------------------------------
// Independent big-endian byte-array wide integer (72 bytes = 576 bits > 2^505)
// ---------------------------------------------------------------------------

const W: usize = 72;
type Big = [u8; W];

fn zero() -> Big {
    [0u8; W]
}

/// Embed a 256-bit value (its 32 big-endian bytes) at the low end.
fn from_u256(v: U256) -> Big {
    let be = v.to_be_bytes();
    let mut out = zero();
    out[W - 32..].copy_from_slice(&be);
    out
}

/// Multiply by a small factor (`< 2^17`). Byte-serial, base 256; `byte*factor +
/// carry < 256*2^17 + carry`, comfortably inside `u64`.
fn mul_small(a: &Big, m: u64) -> Big {
    let mut out = zero();
    let mut carry = 0u64;
    for i in (0..W).rev() {
        let prod = a[i] as u64 * m + carry;
        out[i] = (prod & 0xFF) as u8;
        carry = prod >> 8;
    }
    out
}

/// Logical left shift by `n` bits, byte then bit. Bits past the top are dropped
/// (never significant for ASERT's `< 2^505` intermediates).
fn shl_bits(a: &Big, n: u32) -> Big {
    let byte_shift = (n / 8) as usize;
    let bit = n % 8;
    // First shift whole bytes left.
    let mut t = zero();
    for i in 0..W {
        if i + byte_shift < W {
            t[i] = a[i + byte_shift];
        }
    }
    if bit == 0 {
        return t;
    }
    // Then shift the remaining bits, pulling in from the next byte.
    let mut out = zero();
    for i in 0..W {
        let hi = (t[i] as u32) << bit;
        let lo = if i + 1 < W {
            (t[i + 1] as u32) >> (8 - bit)
        } else {
            0
        };
        out[i] = ((hi | lo) & 0xFF) as u8;
    }
    out
}

/// Logical right shift by `n` bits.
fn shr_bits(a: &Big, n: u32) -> Big {
    let byte_shift = (n / 8) as usize;
    let bit = n % 8;
    let mut t = zero();
    for i in 0..W {
        if i >= byte_shift {
            t[i] = a[i - byte_shift];
        }
    }
    if bit == 0 {
        return t;
    }
    let mut out = zero();
    for i in 0..W {
        let lo = (t[i] as u32) >> bit;
        let hi = if i >= 1 {
            (t[i - 1] as u32) << (8 - bit)
        } else {
            0
        };
        out[i] = ((hi | lo) & 0xFF) as u8;
    }
    out
}

/// Value fits in 256 bits iff every byte above the low 32 is zero.
fn to_u256_if_fits(a: &Big) -> Option<U256> {
    if a[..W - 32].iter().any(|&b| b != 0) {
        return None;
    }
    let mut be = [0u8; 32];
    be.copy_from_slice(&a[W - 32..]);
    Some(U256::from_be_bytes(be))
}

fn cmp(a: &Big, b: &Big) -> std::cmp::Ordering {
    a.cmp(b)
}

const MIN_TARGET: U256 = U256::pow2(16);

/// Independent poly, recomputed from the spec constants in `u128` (structurally
/// the same formula — there is no second correct form — but written separately).
fn poly_ref(f: u64) -> u128 {
    let f = f as u128;
    let s = 195_766_423_245_049u128 * f
        + 971_821_376u128 * f * f
        + 5_127u128 * f * f * f
        + (1u128 << 47);
    s >> 48
}

/// Independent full ASERT recomputation using the byte-array wide integer.
fn asert_ref(
    anchor_target: U256,
    anchor_height: u64,
    anchor_time: i64,
    parent_height: u64,
    parent_time: i64,
    pow_limit: U256,
) -> U256 {
    let delta_t = parent_time as i128 - anchor_time as i128;
    let delta_h = parent_height as i128 - anchor_height as i128;
    let ideal = TARGET_SPACING * (delta_h + 1);
    let exponent_num = (delta_t - ideal) * 65536;
    let exponent = exponent_num / HALF_LIFE;
    let frac = (exponent & 0xFFFF) as u64;
    let shifts = (exponent - frac as i128) >> 16;

    if shifts > 232 {
        return pow_limit;
    }
    if shifts < -232 {
        return MIN_TARGET;
    }
    let factor = 65536u64 + poly_ref(frac) as u64;

    let p = mul_small(&from_u256(anchor_target), factor);
    let q = if shifts >= 0 {
        shl_bits(&p, shifts as u32)
    } else {
        shr_bits(&p, (-shifts) as u32)
    };
    let next = shr_bits(&q, 16);

    let min_b = from_u256(MIN_TARGET);
    let pow_b = from_u256(pow_limit);
    if cmp(&next, &min_b) == std::cmp::Ordering::Less {
        MIN_TARGET
    } else if cmp(&next, &pow_b) == std::cmp::Ordering::Greater {
        pow_limit
    } else {
        to_u256_if_fits(&next).expect("in-band value fits in 256 bits")
    }
}

fn assert_agree(anchor: U256, ah: u64, at: i64, ph: u64, pt: i64, pow_limit: U256) {
    let prod = asert_next_target(anchor, ah, at, ph, pt, pow_limit);
    let refv = asert_ref(anchor, ah, at, ph, pt, pow_limit);
    assert_eq!(
        prod.to_hex(),
        refv.to_hex(),
        "ASERT mismatch: anchor={} Δt={} Δh={}",
        anchor.to_hex(),
        pt - at,
        ph as i128 - ah as i128
    );
}

// ---------------------------------------------------------------------------
// Normative spec vectors (independently transcribed from the spec doc)
// ---------------------------------------------------------------------------

#[test]
fn spec_vectors_5_match_production_and_reference() {
    let anchor = U256::pow2(232);
    let pow_limit = U256::pow2(232);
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
    for (i, (dt, dh, want)) in cases.iter().enumerate() {
        // Production == published vector.
        let prod = asert_next_target(anchor, 0, 0, *dh, *dt, pow_limit);
        assert_eq!(
            prod.to_hex(),
            *want,
            "production vs published vector {}",
            i + 1
        );
        // Independent reference == published vector.
        let refv = asert_ref(anchor, 0, 0, *dh, *dt, pow_limit);
        assert_eq!(
            refv.to_hex(),
            *want,
            "reference vs published vector {}",
            i + 1
        );
    }
}

#[test]
fn exact_halving_vectors() {
    let anchor = U256::pow2(200);
    let pow_limit = U256::pow2(232);
    // Behind schedule one half-life -> exactly 2^201; ahead -> exactly 2^199.
    assert_eq!(asert_ref(anchor, 0, 0, 0, 3750, pow_limit), U256::pow2(201));
    assert_eq!(
        asert_ref(anchor, 0, 0, 0, -3450, pow_limit),
        U256::pow2(199)
    );
    assert_agree(anchor, 0, 0, 0, 3750, pow_limit);
    assert_agree(anchor, 0, 0, 0, -3450, pow_limit);
}

#[test]
fn poly_matches_spec_factor_table_and_is_exhaustively_monotone() {
    // §6 sample table: production and the independent poly both reproduce it.
    let table: [(u64, u64); 7] = [
        (0, 65536),
        (1, 65537),
        (8192, 71475),
        (16384, 77938),
        (32768, 92674),
        (49152, 110225),
        (65535, 131071),
    ];
    for (f, factor) in table {
        assert_eq!(65536 + poly(f) as u64, factor, "production poly at f={f}");
        assert_eq!(
            65536 + poly_ref(f) as u64,
            factor,
            "reference poly at f={f}"
        );
    }
    // Exhaustive over the whole domain: production == reference, monotone
    // non-decreasing, and no u64 overflow (poly stays <= 65535).
    let mut prev = 0u128;
    for f in 0..=65535u64 {
        let p = poly(f);
        assert_eq!(p, poly_ref(f), "poly divergence at f={f}");
        assert!(p >= prev, "poly must be non-decreasing at f={f}");
        assert!(p <= 65535, "poly must stay <= 65535 (factor <= 131071)");
        prev = p;
    }
    assert_eq!(poly(0), 0);
    assert_eq!(poly(65535), 65535);
}

// ---------------------------------------------------------------------------
// Independent cross-checks over structured and random inputs
// ---------------------------------------------------------------------------

#[test]
fn anchor_and_schedule_cases_agree() {
    let pow_limit = U256::pow2(243);
    for anchor_bits in [16u32, 100, 200, 232, 243] {
        let anchor = U256::pow2(anchor_bits);
        // On schedule (Δt == ideal), faster, slower, exact intervals.
        assert_agree(anchor, 0, 0, 0, 150, pow_limit); // one exact interval
        assert_agree(anchor, 0, 0, 99, 15000, pow_limit); // 100 exact intervals
        assert_agree(anchor, 0, 0, 0, 75, pow_limit); // 2x fast
        assert_agree(anchor, 0, 0, 0, 300, pow_limit); // 2x slow
        assert_agree(anchor, 0, 0, 10, 1650, pow_limit); // 11 on schedule
    }
}

#[test]
fn drift_and_terminal_cases_agree() {
    let pow_limit = U256::pow2(243);
    // Height drift and timestamp drift.
    for dh in [0u64, 1, 5, 100, 10_000] {
        for dt in [-5000i64, -150, 0, 150, 5000, 100_000] {
            assert_agree(U256::pow2(200), 0, 0, dh, dt, pow_limit);
        }
    }
    // Terminal large exponents (both directions).
    assert_agree(U256::pow2(100), 0, 0, 0, 1_000_000_000, pow_limit);
    assert_agree(U256::pow2(200), 0, 0, 1_000_000, -1_000_000_000, pow_limit);
}

#[test]
fn deterministic_random_vectors_agree() {
    // Broad pseudo-random sweep over anchor, Δt, Δh, and pow_limit; production
    // and the independent byte-array reference must agree on every one.
    let mut state = 0xF00D_CAFE_1234_5678u64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let mut checked = 0u64;
    for _ in 0..20_000 {
        let anchor = U256::pow2(16 + (next() % 228) as u32); // [2^16, 2^243]
        let pow_limit = U256::pow2(200 + (next() % 56) as u32); // [2^200, 2^255]
        let dh = next() % 2_000_000;
        let dt = (next() % 4_000_000) as i64 - 2_000_000; // may be negative
        let anchor_time = (next() % 1_000_000) as i64;
        let anchor_height = next() % 500_000;
        let parent_height = anchor_height + dh;
        let parent_time = anchor_time + dt;
        assert_agree(
            anchor,
            anchor_height,
            anchor_time,
            parent_height,
            parent_time,
            pow_limit,
        );
        checked += 1;
    }
    assert_eq!(checked, 20_000);
}
