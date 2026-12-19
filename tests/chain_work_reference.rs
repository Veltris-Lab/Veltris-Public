//! Phase 89 — independent reference check for chain work (`spec §8`).
//!
//! The production path ([`veltris::chain_work::block_work`]) evaluates the exact
//! algebraic identity `floor((2^256 - 1 - target)/(target + 1)) + 1` using
//! binary long division over four little-endian `u64` limbs.
//!
//! This verifier is deliberately different in **both** representation and
//! algorithm:
//!
//! * numbers are fixed-width **big-endian byte arrays** (`[u8; WIDTH]`), not
//!   `u64` limbs;
//! * it divides using **base-256 (byte-wise) schoolbook long division** with a
//!   per-digit binary search, not bit-by-bit base-2 division;
//! * it computes the normative formula **literally** — `floor(2^256 / (target +
//!   1))` with `2^256` represented directly as a 33-byte value — rather than the
//!   identity production relies on to stay within 256 bits.
//!
//! It never calls the production chain-work or `U256` division to derive an
//! expected value. No external dependency is used.

use std::cmp::Ordering;
use veltris::chain_work::{add_work, block_work, checked_add_work};
use veltris::u256::U256;

/// Working width in bytes. 40 bytes = 320 bits leaves headroom above `2^256`
/// (needs 33 bytes) and above any `den * 255 < 2^264` trial product.
const WIDTH: usize = 40;
type Big = [u8; WIDTH];

fn zero() -> Big {
    [0u8; WIDTH]
}

/// `2^256` as a big-endian `Big`. Bit 256 is byte index 32 counted from the
/// right, i.e. array index `WIDTH - 33`.
fn pow_2_256() -> Big {
    let mut b = zero();
    b[WIDTH - 33] = 0x01;
    b
}

/// Embed a 256-bit value in the low 32 bytes.
fn from_u256(v: U256) -> Big {
    let be = v.to_be_bytes();
    let mut out = zero();
    out[WIDTH - 32..].copy_from_slice(&be);
    out
}

/// Return the value as a `U256` iff it fits in 256 bits (all bytes above the low
/// 32 are zero); otherwise `None`.
fn to_u256_if_fits(a: &Big) -> Option<U256> {
    if a[..WIDTH - 32].iter().any(|&b| b != 0) {
        return None;
    }
    let mut be = [0u8; 32];
    be.copy_from_slice(&a[WIDTH - 32..]);
    Some(U256::from_be_bytes(be))
}

/// Big-endian arrays of equal width compare lexicographically, which is numeric
/// order.
fn cmp(a: &Big, b: &Big) -> Ordering {
    a.cmp(b)
}

/// `a + b` (mod 2^320). Callers keep operands small enough that no real overflow
/// occurs.
fn add(a: &Big, b: &Big) -> Big {
    let mut out = zero();
    let mut carry = 0u32;
    for i in (0..WIDTH).rev() {
        let s = a[i] as u32 + b[i] as u32 + carry;
        out[i] = (s & 0xFF) as u8;
        carry = s >> 8;
    }
    out
}

/// `a + 1`.
fn inc(a: &Big) -> Big {
    let mut one = zero();
    one[WIDTH - 1] = 1;
    add(a, &one)
}

/// `a - b`, assuming `a >= b`.
fn sub(a: &Big, b: &Big) -> Big {
    let mut out = zero();
    let mut borrow = 0i32;
    for i in (0..WIDTH).rev() {
        let mut diff = a[i] as i32 - b[i] as i32 - borrow;
        if diff < 0 {
            diff += 256;
            borrow = 1;
        } else {
            borrow = 0;
        }
        out[i] = diff as u8;
    }
    out
}

/// `a * d` for a small digit `d` in `0..=255`. No overflow for the inputs used
/// (`a <= 2^256`, so the product is `< 2^264`).
fn mul_small(a: &Big, d: u32) -> Big {
    let mut out = zero();
    let mut carry = 0u32;
    for i in (0..WIDTH).rev() {
        let prod = a[i] as u32 * d + carry;
        out[i] = (prod & 0xFF) as u8;
        carry = prod >> 8;
    }
    out
}

/// Shift left by one byte (8 bits) and bring `newbyte` in at the least
/// significant position. The dropped top byte is always zero for the values
/// used during division.
fn shl8(a: &Big, newbyte: u8) -> Big {
    let mut out = zero();
    for i in 0..WIDTH - 1 {
        out[i] = a[i + 1];
    }
    out[WIDTH - 1] = newbyte;
    out
}

/// Base-256 schoolbook long division. Returns `(quotient, remainder)` with the
/// remainder strictly below the divisor. Divisor must be non-zero. This shares
/// no code path with production's binary limb division.
fn long_div(num: &Big, den: &Big) -> (Big, Big) {
    let mut rem = zero();
    let mut quot = zero();
    for i in 0..WIDTH {
        // rem = rem * 256 + num[i]
        rem = shl8(&rem, num[i]);
        // Largest digit d in [0, 255] with den*d <= rem.
        let (mut lo, mut hi, mut d) = (0u16, 255u16, 0u16);
        while lo <= hi {
            let mid = (lo + hi) / 2;
            if cmp(&mul_small(den, mid as u32), &rem) != Ordering::Greater {
                d = mid;
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        quot[i] = d as u8;
        rem = sub(&rem, &mul_small(den, d as u32));
    }
    (quot, rem)
}

/// Independent per-block work: `floor(2^256 / (target + 1))`, computed with the
/// literal `2^256` numerator. Returns the full-width quotient (which is `2^256`
/// itself when `target == 0`, and thus intentionally does not fit in 256 bits).
fn w_ref(target: U256) -> Big {
    let num = pow_2_256();
    let den = inc(&from_u256(target));
    long_div(&num, &den).0
}

/// Independent saturating cumulative add: exact sum, clamped to `2^256 - 1`.
fn sat_add_ref(a: U256, b: U256) -> U256 {
    let s = add(&from_u256(a), &from_u256(b));
    to_u256_if_fits(&s).unwrap_or(U256::MAX)
}

/// Low `WIDTH` bytes of `a * b`, base-256 schoolbook multiply. Independent of
/// production (which has no multiply at all). Sufficient here because every
/// product checked is a dividend `< 2^256`, which fits in the low 32 bytes.
fn mul_full(a: &Big, b: &Big) -> Big {
    let mut col = [0u64; WIDTH]; // column sums indexed from the least byte
    for i in 0..WIDTH {
        let ai = a[i] as u64;
        if ai == 0 {
            continue;
        }
        for j in 0..WIDTH {
            let bj = b[j] as u64;
            if bj == 0 {
                continue;
            }
            let pos = (WIDTH - 1 - i) + (WIDTH - 1 - j); // position from LSB
            if pos < WIDTH {
                col[pos] += ai * bj;
            }
            // Products landing at pos >= WIDTH would be bits >= 2^320 and never
            // occur for the < 2^256 products used here.
        }
    }
    let mut out = zero();
    let mut carry = 0u64;
    for pos in 0..WIDTH {
        let total = col[pos] + carry;
        out[WIDTH - 1 - pos] = (total & 0xFF) as u8;
        carry = total >> 8;
    }
    out
}

/// Assert production `block_work` matches the independent reference: equal when
/// the reference fits in 256 bits, `None` exactly when it does not.
fn assert_work_agrees(target: U256) {
    let refq = w_ref(target);
    match to_u256_if_fits(&refq) {
        Some(v) => assert_eq!(
            block_work(target),
            Some(v),
            "work mismatch at target {}",
            target.to_hex()
        ),
        None => assert_eq!(
            block_work(target),
            None,
            "expected None (unrepresentable) at target {}",
            target.to_hex()
        ),
    }
}

const POW_LIMIT: U256 = U256::pow2(243);
const MIN_TARGET: U256 = U256::pow2(16);

#[test]
fn boundary_targets_agree() {
    let one = U256::from_u64(1);
    let targets = [
        U256::ZERO, // W = 2^256, unrepresentable -> None
        MIN_TARGET, // 2^16
        MIN_TARGET.checked_add(one).unwrap(),
        POW_LIMIT.checked_sub(one).unwrap(),
        POW_LIMIT,                           // 2^243
        U256::MAX.checked_sub(one).unwrap(), // 2^256 - 2
        U256::MAX,                           // 2^256 - 1, W = 1
        one,                                 // W = 2^255
    ];
    for t in targets {
        assert_work_agrees(t);
    }
}

#[test]
fn two_pow_256_handling_and_rounding() {
    // target = 0: the reference yields exactly 2^256 (33-byte value); production
    // must decline it as unrepresentable.
    let refq = w_ref(U256::ZERO);
    assert_eq!(
        to_u256_if_fits(&refq),
        None,
        "reference W(0) is exactly 2^256"
    );
    assert_eq!(block_work(U256::ZERO), None);
    // target = MAX: 2^256 / 2^256 = 1 exactly.
    assert_eq!(block_work(U256::MAX), Some(U256::from_u64(1)));
    // Rounding (floor): target = 2 -> floor(2^256/3). 3 does not divide 2^256,
    // so the reference and production must agree on the floored quotient.
    assert_work_agrees(U256::from_u64(2));
    // Exact division: target = 2^k - 1 -> (target+1)=2^k divides 2^256 cleanly.
    for k in [1u32, 16, 128, 243, 255] {
        assert_work_agrees(U256::pow2(k).checked_sub(U256::from_u64(1)).unwrap());
    }
}

#[test]
fn monotonicity_agrees_with_reference() {
    // For a strictly increasing target ladder, both production and the reference
    // must be non-increasing, and must agree at every point.
    let mut prev: Option<Big> = None;
    for k in 1..=255u32 {
        let t = U256::pow2(k);
        assert_work_agrees(t);
        let r = w_ref(t);
        if let Some(p) = prev {
            assert!(
                cmp(&r, &p) != Ordering::Greater,
                "reference work rose at 2^{k}"
            );
        }
        prev = Some(r);
    }
}

#[test]
fn cumulative_addition_agrees() {
    // Ordinary sums, the exact-max boundary, and one-past-max overflow.
    let a = block_work(U256::pow2(100)).unwrap();
    let b = block_work(U256::pow2(150)).unwrap();
    assert_eq!(add_work(a, b), sat_add_ref(a, b));

    let w = block_work(U256::pow2(200)).unwrap();
    let at_max = U256::MAX.checked_sub(w).unwrap(); // + w == MAX exactly
    assert_eq!(add_work(at_max, w), sat_add_ref(at_max, w));
    assert_eq!(add_work(at_max, w), U256::MAX);
    assert_eq!(checked_add_work(at_max, w), Some(U256::MAX));

    let past_max = at_max.checked_add(U256::from_u64(1)).unwrap(); // + w == MAX+1
    assert_eq!(add_work(past_max, w), sat_add_ref(past_max, w));
    assert_eq!(add_work(past_max, w), U256::MAX, "saturates, never wraps");
    assert_eq!(checked_add_work(past_max, w), None);
}

#[test]
fn deterministic_sampled_vectors() {
    // A broad pseudo-random target sample: production and the independent
    // reference must agree on per-block work and on the saturating running sum.
    let mut state = 0xABCD_1234_5678_9F01u64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let mut acc_prod = U256::ZERO;
    let mut acc_ref = U256::ZERO;
    let mut checked = 0u64;
    for _ in 0..20_000 {
        let mut b = [0u8; 32];
        for k in 0..4 {
            b[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
        }
        let target = U256::from_be_bytes(b);
        // Per-block work agreement (covers target == 0 and target == MAX too).
        assert_work_agrees(target);
        // Accumulate only representable works into both running totals.
        if let Some(w) = block_work(target) {
            acc_prod = add_work(acc_prod, w);
            acc_ref = sat_add_ref(acc_ref, w);
            assert_eq!(acc_prod, acc_ref, "cumulative divergence");
        }
        checked += 1;
    }
    assert_eq!(checked, 20_000);
}

#[test]
fn division_identity_holds_independently() {
    // For sampled (numerator, divisor), take production's (quotient, remainder)
    // and verify the ring identity numerator == quotient*divisor + remainder and
    // remainder < divisor, using the independent base-256 multiply and add. This
    // validates production division without reimplementing it.
    let mut state = 0x5EED_D00D_1155_AA33u64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let mut checked = 0u64;
    for _ in 0..20_000 {
        let mut nb = [0u8; 32];
        let mut db = [0u8; 32];
        for k in 0..4 {
            nb[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
            db[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
        }
        let numerator = U256::from_be_bytes(nb);
        let divisor = U256::from_be_bytes(db);
        match numerator.div_rem(divisor) {
            None => assert!(divisor.is_zero(), "None only for zero divisor"),
            Some((q, r)) => {
                assert!(r < divisor, "remainder must be < divisor");
                // numerator == q*divisor + r, computed independently.
                let recon = add(&mul_full(&from_u256(q), &from_u256(divisor)), &from_u256(r));
                assert_eq!(
                    to_u256_if_fits(&recon),
                    Some(numerator),
                    "q*d + r != numerator"
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
}

/// Exhaustive reduced-width model (Part I). Enumerates every target in an
/// `n`-bit domain and confirms the safe identity production relies on equals the
/// literal `floor(2^n / (target + 1))`, plus the edge, monotonicity, rounding
/// and saturation properties — all with plain `u64` arithmetic, independent of
/// production. Test-only; touches no consensus code.
fn small_width_model(n: u32) {
    let modulus: u64 = 1u64 << n; // 2^n
    let max: u64 = modulus - 1;
    let true_w = |t: u64| modulus / (t + 1); // literal floor(2^n / (t+1))
    let ident_w = |t: u64| -> Option<u64> {
        if t == 0 {
            return None; // W = 2^n, exceeds the n-bit range
        }
        if t == max {
            return Some(1); // by definition
        }
        Some((max - t) / (t + 1) + 1) // the production identity, at width n
    };

    for t in 0..=max {
        match ident_w(t) {
            None => {
                assert_eq!(t, 0);
                assert_eq!(true_w(0), modulus, "W(0) = 2^n exactly");
                assert!(true_w(0) > max, "2^n exceeds the n-bit range");
            }
            Some(w) => {
                assert_eq!(w, true_w(t), "identity != literal floor at n={n}, t={t}");
                assert!(w <= max, "work must fit in n bits for t >= 1");
            }
        }
    }
    // MAX edge.
    assert_eq!(ident_w(max), Some(1));
    assert_eq!(true_w(max), 1);

    // Monotonicity and rounding-equality across the whole domain.
    let (mut strict, mut equal) = (false, false);
    for t in 1..max {
        let a = ident_w(t).unwrap();
        let b = ident_w(t + 1).unwrap();
        assert!(b <= a, "W must be non-increasing at n={n}, t={t}");
        if b < a {
            strict = true;
        } else {
            equal = true;
        }
    }
    assert!(strict && equal, "expected strict and equal steps at n={n}");

    // Saturating cumulative addition at width n.
    let sat = |x: u64, y: u64| (x + y).min(max);
    assert_eq!(sat(0, 0), 0);
    assert_eq!(sat(0, true_w(max)), 1);
    assert_eq!(sat(max, 0), max);
    assert_eq!(sat(max, 1), max, "one-past-max saturates");
    assert_eq!(sat(max, max), max);
    let mut acc = max;
    for _ in 0..4 {
        acc = sat(acc, 3);
        assert_eq!(acc, max, "stays saturated after overflow");
    }
}

#[test]
fn exhaustive_small_width_model_8_and_16_bit() {
    small_width_model(8);
    small_width_model(16);
}
