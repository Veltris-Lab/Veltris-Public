//! Phase 84E — v1.1 errata verification.
//!
//! **Not production consensus code.** A third implementation, written against
//! `docs/Veltris-Consensus-Spec-v1.1.md`, whose job is to answer one question
//! per erratum:
//!
//! * **E-1** — does clamping to a canonically encodable minimum change any
//!   published vector? (It must not.)
//! * **E-2** — do the wide-arithmetic and detect-and-substitute readings of v1
//!   §12 actually differ, and does either change a published vector?
//! * **E-3** — what is the **exhaustive** worst-case error of `poly` over all
//!   65,536 inputs, as opposed to the seven sampled points published in v1?
//!
//! `tests/consensus_spec_vectors.rs` is deliberately left untouched: it is the
//! v1 record. This file re-derives the v1 vectors independently and asserts
//! they are unchanged under v1.1.

// ---------------------------------------------------------------------------
// U256 / U512
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct U256([u64; 4]);

impl U256 {
    const ZERO: U256 = U256([0; 4]);

    fn pow2(n: u32) -> U256 {
        assert!(n < 256);
        let mut r = U256::ZERO;
        r.0[(n / 64) as usize] = 1u64 << (n % 64);
        r
    }

    fn cmp(&self, o: &U256) -> std::cmp::Ordering {
        for i in (0..4).rev() {
            match self.0[i].cmp(&o.0[i]) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            }
        }
        std::cmp::Ordering::Equal
    }

    fn to_hex(self) -> String {
        let mut out = String::new();
        for i in (0..4).rev() {
            out.push_str(&format!("{:016x}", self.0[i]));
        }
        out
    }
}

/// 512-bit unsigned, little-endian limbs. Wide enough for every intermediate
/// v1.1 §12 permits: `anchor_target * factor` is < 2^273, and the shift is
/// bounded to 232, so 505 bits is the worst case.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct U512([u64; 8]);

impl U512 {
    const ZERO: U512 = U512([0; 8]);

    fn from_u256(v: U256) -> U512 {
        let mut r = U512::ZERO;
        r.0[..4].copy_from_slice(&v.0);
        r
    }

    /// Exact 256x64 -> 512 multiply. Cannot overflow.
    fn mul_u256_u64(a: U256, m: u64) -> U512 {
        let mut out = [0u64; 8];
        let mut carry: u128 = 0;
        for i in 0..4 {
            let prod = (a.0[i] as u128) * (m as u128) + carry;
            out[i] = prod as u64;
            carry = prod >> 64;
        }
        out[4] = carry as u64;
        U512(out)
    }

    fn shl(self, n: u32) -> U512 {
        if n >= 512 {
            return U512::ZERO;
        }
        let limb = (n / 64) as usize;
        let bit = n % 64;
        let mut out = [0u64; 8];
        for i in (0..8).rev() {
            let mut v = 0u64;
            if i >= limb {
                v = self.0[i - limb] << bit;
                if bit > 0 && i > limb {
                    v |= self.0[i - limb - 1] >> (64 - bit);
                }
            }
            out[i] = v;
        }
        U512(out)
    }

    fn shr(self, n: u32) -> U512 {
        if n >= 512 {
            return U512::ZERO;
        }
        let limb = (n / 64) as usize;
        let bit = n % 64;
        let mut out = [0u64; 8];
        for i in 0..8 {
            let mut v = 0u64;
            if i + limb < 8 {
                v = self.0[i + limb] >> bit;
                if bit > 0 && i + limb + 1 < 8 {
                    v |= self.0[i + limb + 1] << (64 - bit);
                }
            }
            out[i] = v;
        }
        U512(out)
    }

    /// True if the value needs more than 256 bits.
    fn exceeds_u256(&self) -> bool {
        self.0[4..].iter().any(|&l| l != 0)
    }

    fn low_u256(&self) -> U256 {
        let mut r = [0u64; 4];
        r.copy_from_slice(&self.0[..4]);
        U256(r)
    }
}

// ---------------------------------------------------------------------------
// Compact target (unchanged from v1)
// ---------------------------------------------------------------------------

/// The smallest canonically encodable target: mantissa 2^16 at exponent 3.
/// **This is the constant E-1 introduces.**
fn min_target() -> U256 {
    U256::pow2(16)
}
const MIN_TARGET_NBITS: u32 = 0x0301_0000;

fn decode_compact(nbits: u32) -> Option<U256> {
    let e = nbits >> 24;
    let m = nbits & 0x00FF_FFFF;
    if !(0x0100_00..0x0100_0000).contains(&m) || e < 3 {
        return None;
    }
    let shift = 8 * (e - 3);
    if shift >= 256 {
        return None;
    }
    // m < 2^24, so m << shift needs shift + 24 bits.
    if shift + 24 > 256 {
        let hi_bits = 24 - (m.leading_zeros() - 8);
        if shift + hi_bits > 256 {
            return None;
        }
    }
    let wide = U512::from_u256(U256([m as u64, 0, 0, 0])).shl(shift);
    if wide.exceeds_u256() {
        return None;
    }
    Some(wide.low_u256())
}

/// Canonical encode, truncating toward a harder target.
fn encode_compact(target: U256) -> u32 {
    let mut e: u32 = 3;
    loop {
        let s = U512::from_u256(target).shr(8 * (e - 3)).low_u256();
        let fits = s.0[1] == 0 && s.0[2] == 0 && s.0[3] == 0;
        if fits && s.0[0] < 0x0100_0000 {
            let m = s.0[0] as u32;
            assert!(
                m >= 0x0001_0000,
                "E-1: target {} is below the minimum canonical target and cannot \
                 be encoded — this is the v1 defect",
                target.to_hex()
            );
            return (e << 24) | m;
        }
        e += 1;
        assert!(e < 256, "target too large to encode");
    }
}

// ---------------------------------------------------------------------------
// ASERT
// ---------------------------------------------------------------------------

fn poly(f: u64) -> u64 {
    let t1 = 195_766_423_245_049u64 * f;
    let t2 = 971_821_376u64 * f * f;
    let t3 = 5_127u64 * f * f * f;
    (t1 + t2 + t3 + (1u64 << 47)) >> 48
}

fn div_trunc(a: i64, b: i64) -> i64 {
    a / b
}

/// Which reading of v1 §12 to apply, so the two can be compared.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OverflowReading {
    /// v1, reading A: detect intermediate overflow past 256 bits and
    /// substitute POW_LIMIT immediately.
    DetectAndSubstitute,
    /// v1.1 normative: compute in 512-bit, clamp only at the end.
    WideArithmetic,
}

#[derive(Debug, PartialEq, Eq)]
struct Trace {
    exponent: i64,
    shifts: i64,
    frac: u64,
    factor: u64,
    next: U256,
    /// True if a terminal substitution short-circuited the computation.
    terminal: bool,
}

fn asert(
    anchor_target: U256,
    time_diff: i64,
    height_diff: i64,
    spacing: i64,
    half_life: i64,
    pow_limit: U256,
    reading: OverflowReading,
) -> Trace {
    let ideal = spacing * (height_diff + 1);
    let exponent = div_trunc((time_diff - ideal) * 65536, half_life);
    let frac = (exponent as u64) & 0xFFFF;
    let shifts = (exponent - frac as i64) >> 16;
    let factor = 65536 + poly(frac);

    let mk = |next: U256, terminal: bool| Trace {
        exponent,
        shifts,
        frac,
        factor,
        next,
        terminal,
    };

    // v1.1 §12: bound the shift count BEFORE shifting. |shifts| > 232 cannot
    // land inside [MIN_TARGET, POW_LIMIT], and shifting by >= the type width
    // is undefined in C/C++ and panics in Rust.
    if shifts > 232 {
        return mk(pow_limit, true);
    }
    if shifts < -232 {
        return mk(min_target(), true);
    }

    let product = U512::mul_u256_u64(anchor_target, factor);

    if reading == OverflowReading::DetectAndSubstitute && product.exceeds_u256() {
        return mk(pow_limit, true);
    }

    let shifted = if shifts < 0 {
        product.shr((-shifts) as u32)
    } else {
        product.shl(shifts as u32)
    };

    if reading == OverflowReading::DetectAndSubstitute && shifted.exceeds_u256() {
        return mk(pow_limit, true);
    }

    let wide = shifted.shr(16);
    let mut next = if wide.exceeds_u256() {
        pow_limit
    } else {
        wide.low_u256()
    };

    // E-1: clamp to the minimum *canonically encodable* target, not to 1.
    if next.cmp(&min_target()) == std::cmp::Ordering::Less {
        next = min_target();
    }
    if next.cmp(&pow_limit) == std::cmp::Ordering::Greater {
        next = pow_limit;
    }
    mk(next, false)
}

// ===========================================================================
// E-1
// ===========================================================================

/// The v1 clamp produced target 1, which **cannot be canonically encoded**:
/// §13 requires a mantissa in [2^16, 2^24), so the smallest representable
/// target is 2^16. Encoding target 1 fails.
#[test]
fn e1_the_v1_clamp_target_is_not_encodable() {
    println!("\n### E-1 — the v1 minimum clamp is unencodable\n");

    // The minimum canonical target round-trips exactly.
    let min = min_target();
    let enc = encode_compact(min);
    println!("  min canonical target = 2^16, nBits = {enc:#010x}");
    assert_eq!(enc, MIN_TARGET_NBITS);
    assert_eq!(decode_compact(enc).unwrap(), min);

    // Every target strictly below it is unencodable — the v1 defect.
    for v in [1u32, 2, 0xFFFF] {
        let t = U256([v as u64, 0, 0, 0]);
        let r = std::panic::catch_unwind(|| encode_compact(t));
        println!(
            "  encode(target = {v}) -> {}",
            if r.is_err() { "FAILS" } else { "ok" }
        );
        assert!(r.is_err(), "target {v} must not be encodable");
    }
    println!("\n  => v1's `if next == 0: next := 1` produces an unencodable target.");
    println!("  => v1.1 clamps to 2^16 (nBits {MIN_TARGET_NBITS:#010x}) instead.");
}

/// E-1 changes behaviour only when ASERT would otherwise return a target below
/// 2^16 — i.e. work above 2^240. Establish that this is unreachable, which is
/// why no published vector moves.
#[test]
fn e1_is_unreachable_in_practice() {
    let pow_limit = U256::pow2(232);
    // Drive the target as low as the rules allow from the genesis anchor.
    let tr = asert(
        pow_limit,
        0,
        99,
        150,
        3600,
        pow_limit,
        OverflowReading::WideArithmetic,
    );
    println!(
        "\n  100 blocks in zero time from POW_LIMIT -> {}",
        tr.next.to_hex()
    );
    assert!(
        tr.next.cmp(&min_target()) == std::cmp::Ordering::Greater,
        "even the most extreme published scenario stays far above 2^16"
    );

    // Reaching 2^16 requires ~2^240 expected hashes per block.
    println!("  reaching the E-1 clamp needs work ~2^240 — not physically reachable");
}

// ===========================================================================
// E-2
// ===========================================================================

/// The two readings of v1 §12 are **not** equivalent. This is the ambiguity.
#[test]
fn e2_the_two_readings_of_v1_actually_differ() {
    println!("\n### E-2 — detect-and-substitute vs wide arithmetic\n");

    // Choose an anchor high enough that anchor * factor exceeds 256 bits,
    // but where >> 16 brings the result back into range.
    let pow_limit = U256::pow2(255);
    let anchor = U256::pow2(250);

    // frac != 0 so factor > 65536 and the product needs > 256 bits.
    let dt = 0i64;
    let dh = 0i64;

    let a = asert(
        anchor,
        dt,
        dh,
        150,
        3600,
        pow_limit,
        OverflowReading::DetectAndSubstitute,
    );
    let b = asert(
        anchor,
        dt,
        dh,
        150,
        3600,
        pow_limit,
        OverflowReading::WideArithmetic,
    );

    println!("  anchor 2^250, factor {}", a.factor);
    println!(
        "  detect-and-substitute -> {}  (terminal: {})",
        a.next.to_hex(),
        a.terminal
    );
    println!(
        "  wide arithmetic       -> {}  (terminal: {})",
        b.next.to_hex(),
        b.terminal
    );

    assert!(
        a.next != b.next,
        "if these agreed there would be no ambiguity to resolve"
    );
    println!("\n  => the readings disagree; v1.1 mandates wide arithmetic.");
}

/// Shift counts must be bounded before shifting: `x << 300` is undefined in
/// C/C++ and panics in Rust debug builds.
#[test]
fn e2_extreme_shift_counts_terminate_safely() {
    println!("\n### E-2 — shift-count behaviour\n");
    let pow_limit = U256::pow2(232);
    let anchor = U256::pow2(200);

    // An absurd forward schedule error: shifts far beyond 232.
    let huge_slow = asert(
        anchor,
        1_000_000_000,
        0,
        150,
        3600,
        pow_limit,
        OverflowReading::WideArithmetic,
    );
    println!(
        "  Δt = 1e9 s  -> shifts {}, terminal {}, next {}",
        huge_slow.shifts,
        huge_slow.terminal,
        huge_slow.next.to_hex()
    );
    assert!(huge_slow.shifts > 232);
    assert!(huge_slow.terminal);
    assert_eq!(huge_slow.next, pow_limit);

    // And the mirror case.
    let huge_fast = asert(
        anchor,
        -1_000_000_000,
        0,
        150,
        3600,
        pow_limit,
        OverflowReading::WideArithmetic,
    );
    println!(
        "  Δt = -1e9 s -> shifts {}, terminal {}, next {}",
        huge_fast.shifts,
        huge_fast.terminal,
        huge_fast.next.to_hex()
    );
    assert!(huge_fast.shifts < -232);
    assert!(huge_fast.terminal);
    assert_eq!(huge_fast.next, min_target(), "must land on the E-1 minimum");

    println!("\n  => |shifts| > 232 substitutes terminally; no shift by >= width occurs.");
}

/// The 232 bound is not arbitrary: it is the widest shift that can still land
/// inside [MIN_TARGET, POW_LIMIT]. Verify the reasoning holds at the boundary.
#[test]
fn e2_the_shift_bound_is_tight_enough() {
    let pow_limit = U256::pow2(232);
    // At exactly the bound the computation still runs (not terminal).
    for anchor_bits in [16u32, 100, 232] {
        let anchor = U256::pow2(anchor_bits);
        for shifts_target in [-232i64, 232] {
            // Construct Δt that yields exactly this shift count.
            let dt = shifts_target * 3600 + 150;
            let tr = asert(
                anchor,
                dt,
                0,
                150,
                3600,
                pow_limit,
                OverflowReading::WideArithmetic,
            );
            assert!(
                tr.shifts.abs() <= 232,
                "constructed shift {} exceeded the bound",
                tr.shifts
            );
            // Result is always inside the legal band and encodable.
            assert!(tr.next.cmp(&min_target()) != std::cmp::Ordering::Less);
            assert!(tr.next.cmp(&pow_limit) != std::cmp::Ordering::Greater);
            let _ = encode_compact(tr.next);
        }
    }
}

// ===========================================================================
// E-3
// ===========================================================================

/// v1 published a worst-case `poly` error of 1.05e-4 measured at **seven
/// sampled points**. This measures all 65,536 inputs.
#[test]
fn e3_exhaustive_polynomial_error_bound() {
    println!("\n### E-3 — exhaustive polynomial error\n");

    let mut worst_rel = 0f64;
    let mut worst_f = 0u64;
    let mut worst_abs = 0i64;
    let mut worst_abs_f = 0u64;

    for f in 0..65536u64 {
        let factor = 65536 + poly(f);
        // f64 here is REPORTING ONLY — never a consensus path.
        let exact = 2f64.powf(f as f64 / 65536.0) * 65536.0;
        let rel = (factor as f64 - exact).abs() / exact;
        if rel > worst_rel {
            worst_rel = rel;
            worst_f = f;
        }
        let abs = (factor as i64) - exact.round() as i64;
        if abs.abs() > worst_abs.abs() {
            worst_abs = abs;
            worst_abs_f = f;
        }
    }

    println!("  inputs examined            : 65536 (exhaustive)");
    println!(
        "  worst relative error       : {worst_rel:.6e}  ({:.6}%)",
        worst_rel * 100.0
    );
    println!("  at f                       : {worst_f}");
    println!("  worst absolute error       : {worst_abs} units of 2^-16");
    println!("  at f                       : {worst_abs_f}");
    println!("\n  v1 published (7 samples)   : 1.05e-4");
    println!("  BCH's documented claim     : 1.3e-4  (0.013%)");

    // Sanity: the bound must be real and must not exceed the inherited claim.
    assert!(worst_rel > 0.0);
    assert!(
        worst_rel < 1.3e-4,
        "exhaustive error {worst_rel:.3e} exceeds the inherited 0.013% claim"
    );
    // Monotonicity over the whole domain (re-verified independently here).
    let mut prev = poly(0);
    for f in 1..65536u64 {
        let v = poly(f);
        assert!(v >= prev, "poly decreased at f={f}");
        prev = v;
    }
    assert_eq!(poly(0), 0);
    assert_eq!(65536 + poly(65535), 131071);
}

// ===========================================================================
// Task 2 — do any published vectors change?
// ===========================================================================

/// Re-derive every published v1 ASERT vector under v1.1 rules and assert the
/// results are **identical**. This is the evidence for "no vector changes".
#[test]
fn published_asert_vectors_are_unchanged_under_v1_1() {
    println!("\n### Task 2 — v1 ASERT vectors re-derived under v1.1\n");
    println!("| # | Δt | Δh | v1.1 next target | matches v1 |");
    println!("|---|---|---|---|---|");

    let anchor = U256::pow2(232);
    let pow_limit = U256::pow2(232);

    // The exact strings published in docs/Veltris-Consensus-Vectors-v1.md §5.
    let expected: [(i64, i64, &str); 8] = [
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

    for (i, (dt, dh, want)) in expected.iter().enumerate() {
        let tr = asert(
            anchor,
            *dt,
            *dh,
            150,
            3600,
            pow_limit,
            OverflowReading::WideArithmetic,
        );
        let got = tr.next.to_hex();
        println!(
            "| {} | {} | {} | `{}` | {} |",
            i + 1,
            dt,
            dh,
            got,
            got == *want
        );
        assert_eq!(&got, want, "vector {} CHANGED under v1.1", i + 1);
        assert!(
            !tr.terminal,
            "no published vector should hit a terminal substitution"
        );
    }

    // The exact-halving vectors.
    let a200 = U256::pow2(200);
    let up = asert(
        a200,
        3750,
        0,
        150,
        3600,
        pow_limit,
        OverflowReading::WideArithmetic,
    );
    let down = asert(
        a200,
        -3450,
        0,
        150,
        3600,
        pow_limit,
        OverflowReading::WideArithmetic,
    );
    assert_eq!(up.next, U256::pow2(201), "halving vector changed");
    assert_eq!(down.next, U256::pow2(199), "halving vector changed");
    println!("\nExact-halving vectors: 2^200 -> 2^201 / 2^199, unchanged.");

    // And the compact-target vectors.
    assert_eq!(decode_compact(0x1E01_0000).unwrap(), U256::pow2(232));
    assert_eq!(decode_compact(0x1F08_0000).unwrap(), U256::pow2(243));
    assert_eq!(decode_compact(0x1E00_FFFF), None);
    assert_eq!(decode_compact(0x2101_0000), None);
    assert!(decode_compact(0x1E80_0000).is_some());
    assert_eq!(encode_compact(U256::pow2(232)), 0x1E01_0000);
    assert_eq!(encode_compact(U256::pow2(243)), 0x1F08_0000);
    println!("Compact-target vectors: unchanged.");
}

/// Every ASERT result under v1.1 is canonically encodable — the property E-1
/// exists to guarantee. Swept across anchors and schedule errors.
#[test]
fn every_v1_1_result_is_canonically_encodable() {
    let pow_limit = U256::pow2(232);
    let mut checked = 0u32;
    for anchor_bits in [16u32, 32, 100, 200, 232] {
        let anchor = U256::pow2(anchor_bits);
        for dh in [0i64, 1, 99, 10_000] {
            for dt in [
                -1_000_000i64,
                -100_000,
                -3450,
                0,
                150,
                3750,
                100_000,
                1_000_000,
            ] {
                let tr = asert(
                    anchor,
                    dt,
                    dh,
                    150,
                    3600,
                    pow_limit,
                    OverflowReading::WideArithmetic,
                );
                // Must be in band...
                assert!(tr.next.cmp(&min_target()) != std::cmp::Ordering::Less);
                assert!(tr.next.cmp(&pow_limit) != std::cmp::Ordering::Greater);
                // ...and encode without panicking, round-tripping canonically.
                let nb = encode_compact(tr.next);
                let m = nb & 0x00FF_FFFF;
                assert!(
                    (0x0100_00..0x0100_0000).contains(&m),
                    "non-canonical {nb:#010x}"
                );
                checked += 1;
            }
        }
    }
    println!("\n{checked} anchor/schedule combinations: all results canonically encodable.");
}
