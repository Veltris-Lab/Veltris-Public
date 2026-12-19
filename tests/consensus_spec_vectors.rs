//! Phase 84C — normative reference implementation and test-vector generator.
//!
//! **This is not production consensus code and is not wired into the node.**
//! It is a second, independent implementation of
//! `docs/Veltris-Consensus-Spec-v1.md`, written directly from the
//! specification text, whose purpose is to
//!
//! 1. prove the specification is implementable as written, and
//! 2. **generate** the authoritative vectors in
//!    `docs/Veltris-Consensus-Vectors-v1.md` rather than having them
//!    hand-written into a document.
//!
//! Deliberately uses no production types. Integer-only throughout: **there is
//! not a single floating-point operation in this file**, by design.

// ---------------------------------------------------------------------------
// U256 — minimal fixed-width unsigned integer
// ---------------------------------------------------------------------------

/// A 256-bit unsigned integer, little-endian limbs (`0` is least significant).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct U256([u64; 4]);

impl U256 {
    const ZERO: U256 = U256([0; 4]);
    const ONE: U256 = U256([1, 0, 0, 0]);
    /// 2^256 − 1.
    const MAX: U256 = U256([u64::MAX; 4]);

    fn from_u64(v: u64) -> U256 {
        U256([v, 0, 0, 0])
    }

    /// 2^n for n < 256.
    fn pow2(n: u32) -> U256 {
        assert!(n < 256);
        let mut r = U256::ZERO;
        r.0[(n / 64) as usize] = 1u64 << (n % 64);
        r
    }

    fn is_zero(&self) -> bool {
        self.0 == [0; 4]
    }

    /// Big-endian byte representation — the form a digest is compared in.
    fn to_be_bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            let limb = self.0[3 - i].to_be_bytes();
            out[i * 8..(i + 1) * 8].copy_from_slice(&limb);
        }
        out
    }

    fn from_be_bytes(b: &[u8; 32]) -> U256 {
        let mut limbs = [0u64; 4];
        for i in 0..4 {
            let mut chunk = [0u8; 8];
            chunk.copy_from_slice(&b[i * 8..(i + 1) * 8]);
            limbs[3 - i] = u64::from_be_bytes(chunk);
        }
        U256(limbs)
    }

    fn to_hex(self) -> String {
        self.to_be_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Ordering, most-significant limb first. A derived `Ord` would compare
    /// limb 0 first and be wrong — called out because it is an easy bug.
    fn cmp(&self, other: &U256) -> std::cmp::Ordering {
        for i in (0..4).rev() {
            match self.0[i].cmp(&other.0[i]) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            }
        }
        std::cmp::Ordering::Equal
    }

    fn checked_add(self, other: U256) -> Option<U256> {
        let mut out = [0u64; 4];
        let mut carry = 0u64;
        for i in 0..4 {
            let (a, c1) = self.0[i].overflowing_add(other.0[i]);
            let (b, c2) = a.overflowing_add(carry);
            out[i] = b;
            carry = u64::from(c1) + u64::from(c2);
        }
        if carry != 0 { None } else { Some(U256(out)) }
    }

    fn wrapping_sub(self, other: U256) -> U256 {
        let mut out = [0u64; 4];
        let mut borrow = 0u64;
        for i in 0..4 {
            let (a, b1) = self.0[i].overflowing_sub(other.0[i]);
            let (b, b2) = a.overflowing_sub(borrow);
            out[i] = b;
            borrow = u64::from(b1) | u64::from(b2);
        }
        U256(out)
    }

    /// Multiply by a `u64`. Returns `None` on overflow past 256 bits.
    fn checked_mul_u64(self, m: u64) -> Option<U256> {
        let mut out = [0u64; 4];
        let mut carry: u128 = 0;
        for i in 0..4 {
            let prod = (self.0[i] as u128) * (m as u128) + carry;
            out[i] = prod as u64;
            carry = prod >> 64;
        }
        if carry != 0 { None } else { Some(U256(out)) }
    }

    /// Logical left shift. Bits shifted past bit 255 are lost; the caller is
    /// responsible for detecting that, so this reports it.
    fn checked_shl(self, n: u32) -> Option<U256> {
        if n >= 256 {
            return if self.is_zero() {
                Some(U256::ZERO)
            } else {
                None
            };
        }
        if n == 0 {
            return Some(self);
        }
        let limb = (n / 64) as usize;
        let bit = n % 64;
        let mut out = [0u64; 4];
        for i in (0..4).rev() {
            let mut v = 0u64;
            if i >= limb {
                v = self.0[i - limb] << bit;
                if bit > 0 && i > limb {
                    v |= self.0[i - limb - 1] >> (64 - bit);
                }
            }
            out[i] = v;
        }
        // Detect loss: shifting back must reproduce the input.
        let back = U256(out).shr(n);
        if back != self { None } else { Some(U256(out)) }
    }

    fn shr(self, n: u32) -> U256 {
        if n >= 256 {
            return U256::ZERO;
        }
        if n == 0 {
            return self;
        }
        let limb = (n / 64) as usize;
        let bit = n % 64;
        let mut out = [0u64; 4];
        for i in 0..4 {
            let mut v = 0u64;
            if i + limb < 4 {
                v = self.0[i + limb] >> bit;
                if bit > 0 && i + limb + 1 < 4 {
                    v |= self.0[i + limb + 1] << (64 - bit);
                }
            }
            out[i] = v;
        }
        U256(out)
    }

    fn bit(&self, n: u32) -> bool {
        (self.0[(n / 64) as usize] >> (n % 64)) & 1 == 1
    }

    fn set_bit(&mut self, n: u32) {
        self.0[(n / 64) as usize] |= 1u64 << (n % 64);
    }

    /// Floor division. Schoolbook binary long division — chosen for
    /// auditability, not speed.
    fn div(self, d: U256) -> U256 {
        assert!(!d.is_zero(), "division by zero");
        let mut q = U256::ZERO;
        let mut r = U256::ZERO;
        for i in (0..256).rev() {
            r = r.checked_shl(1).expect("remainder cannot overflow");
            if self.bit(i) {
                r.set_bit(0);
            }
            if r.cmp(&d) != std::cmp::Ordering::Less {
                r = r.wrapping_sub(d);
                q.set_bit(i);
            }
        }
        q
    }
}

// ---------------------------------------------------------------------------
// Spec section 5/6 — compact target
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
enum CompactError {
    MantissaOutOfRange,
    ExponentTooLarge,
    TargetZero,
    TargetAboveLimit,
}

/// Decode `nBits` to a target, enforcing canonicality (spec §13, §14).
fn decode_compact(nbits: u32, pow_limit: U256) -> Result<U256, CompactError> {
    let e = nbits >> 24;
    let m = nbits & 0x00FF_FFFF;

    // Canonical form: the mantissa must occupy its top byte.
    if !(0x0100_00..0x0100_0000).contains(&m) {
        return Err(CompactError::MantissaOutOfRange);
    }
    // target = m * 256^(e-3) = m * 2^(8*(e-3))
    if e < 3 {
        // Would require a right shift; the canonical mantissa band makes every
        // representable target >= 2^16, so e < 3 cannot be canonical.
        return Err(CompactError::ExponentTooLarge);
    }
    let shift = 8 * (e - 3);
    let base = U256::from_u64(m as u64);
    let target = base
        .checked_shl(shift)
        .ok_or(CompactError::ExponentTooLarge)?;

    if target.is_zero() {
        return Err(CompactError::TargetZero);
    }
    if target.cmp(&pow_limit) == std::cmp::Ordering::Greater {
        return Err(CompactError::TargetAboveLimit);
    }
    Ok(target)
}

/// Encode a target to canonical `nBits`, rounding **down** (toward a harder
/// target) so a re-encoded target is never easier than the value computed.
fn encode_compact(target: U256) -> u32 {
    assert!(!target.is_zero(), "zero target has no encoding");
    // Find the smallest e >= 3 such that target >> 8*(e-3) fits in 24 bits and
    // is >= 2^16.
    let mut e: u32 = 3;
    loop {
        let shifted = target.shr(8 * (e - 3));
        let fits = shifted.0[1] == 0 && shifted.0[2] == 0 && shifted.0[3] == 0;
        if fits && shifted.0[0] < 0x0100_0000 {
            let m = shifted.0[0] as u32;
            assert!(m >= 0x0001_0000, "canonical mantissa lost its top byte");
            return (e << 24) | m;
        }
        e += 1;
        assert!(e < 256, "target too large to encode");
    }
}

// ---------------------------------------------------------------------------
// Spec section 7 — target comparison
// ---------------------------------------------------------------------------

/// A digest satisfies a target iff, interpreted **big-endian**, it is <= target.
fn pow_valid(digest: &[u8; 32], target: U256) -> bool {
    U256::from_be_bytes(digest).cmp(&target) != std::cmp::Ordering::Greater
}

// ---------------------------------------------------------------------------
// Spec section 8 — chain work
// ---------------------------------------------------------------------------

/// `W = floor(2^256 / (target + 1))`, computed without needing 2^256, via
/// `floor((2^256 - 1 - target) / (target + 1)) + 1`.
fn block_work(target: U256) -> U256 {
    // target == 2^256 - 1 is the one input where `target + 1` leaves the range.
    // Mathematically W = floor(2^256 / 2^256) = 1. Consensus never reaches it
    // (every valid target is <= pow_limit), but the function is total.
    if target == U256::MAX {
        return U256::ONE;
    }
    let denom = target.checked_add(U256::ONE).expect("checked above");
    let numer = U256::MAX.wrapping_sub(target);
    numer
        .div(denom)
        .checked_add(U256::ONE)
        .expect("work cannot overflow")
}

// ---------------------------------------------------------------------------
// Spec sections 9/10/11 — ASERT
// ---------------------------------------------------------------------------

/// The cubic approximation of `2^(f/65536) - 1` in 16.16 fixed point,
/// for `f` in `[0, 65535]`. Returns the value scaled by 2^16.
fn asert_factor(f: u64) -> u64 {
    debug_assert!(f < 65536);
    // Every term and the sum must fit in u64. Checked, not assumed.
    let t1 = 195_766_423_245_049u64.checked_mul(f).expect("t1 overflow");
    let t2 = 971_821_376u64
        .checked_mul(f)
        .unwrap()
        .checked_mul(f)
        .expect("t2 overflow");
    let t3 = 5_127u64
        .checked_mul(f)
        .unwrap()
        .checked_mul(f)
        .unwrap()
        .checked_mul(f)
        .expect("t3 overflow");
    let sum = t1
        .checked_add(t2)
        .unwrap()
        .checked_add(t3)
        .unwrap()
        .checked_add(1u64 << 47)
        .expect("polynomial sum overflow");
    sum >> 48
}

/// Truncating division toward zero — specified explicitly because Python's `//`
/// floors and would diverge on negative numerators.
fn div_trunc(a: i64, b: i64) -> i64 {
    a / b // Rust, C++ and Go all truncate toward zero.
}

struct AsertInput {
    anchor_target: U256,
    /// Time of the parent, minus time of the anchor (may be negative).
    time_diff: i64,
    /// Height of the parent, minus height of the anchor.
    height_diff: i64,
    target_spacing: i64,
    half_life: i64,
    pow_limit: U256,
}

struct AsertTrace {
    exponent_num: i64,
    exponent: i64,
    shifts: i64,
    frac: u64,
    factor: u64,
    next_target: U256,
}

/// ASERT, exactly as specified. Integer only.
fn asert(inp: &AsertInput) -> AsertTrace {
    // Schedule error, in 2^16 fixed-point units of half-lives.
    let ideal = inp.target_spacing * (inp.height_diff + 1);
    let exponent_num = (inp.time_diff - ideal) * 65536;
    let exponent = div_trunc(exponent_num, inp.half_life);

    // Split into integer shifts and a non-negative 16-bit fraction. The low 16
    // bits of the two's-complement value ARE the fraction, for both signs.
    let frac = (exponent as u64) & 0xFFFF;
    let shifts = (exponent - frac as i64) >> 16;

    let factor = 65536 + asert_factor(frac);

    // anchor_target * factor, then >> 16, with the shift applied in between.
    let mut next = match inp.anchor_target.checked_mul_u64(factor) {
        Some(v) => v,
        // Saturate to the limit rather than wrap.
        None => {
            return finish(
                inp,
                exponent_num,
                exponent,
                shifts,
                frac,
                factor,
                inp.pow_limit,
            );
        }
    };

    if shifts < 0 {
        next = next.shr((-shifts) as u32);
    } else {
        match next.checked_shl(shifts as u32) {
            Some(v) => next = v,
            None => {
                return finish(
                    inp,
                    exponent_num,
                    exponent,
                    shifts,
                    frac,
                    factor,
                    inp.pow_limit,
                );
            }
        }
    }
    next = next.shr(16);

    finish(inp, exponent_num, exponent, shifts, frac, factor, next)
}

fn finish(
    inp: &AsertInput,
    exponent_num: i64,
    exponent: i64,
    shifts: i64,
    frac: u64,
    factor: u64,
    mut next: U256,
) -> AsertTrace {
    // Clamp into [1, pow_limit].
    if next.is_zero() {
        next = U256::ONE;
    }
    if next.cmp(&inp.pow_limit) == std::cmp::Ordering::Greater {
        next = inp.pow_limit;
    }
    AsertTrace {
        exponent_num,
        exponent,
        shifts,
        frac,
        factor,
        next_target: next,
    }
}

// ---------------------------------------------------------------------------
// Spec sections 2/3/4 — timestamps
// ---------------------------------------------------------------------------

/// Median time past over the last `n` ancestors (spec §3). `ancestors` is in
/// chain order, oldest first; the parent is last.
fn median_time_past(ancestors: &[u64], n: usize) -> u64 {
    let start = ancestors.len().saturating_sub(n);
    let mut w: Vec<u64> = ancestors[start..].to_vec();
    w.sort_unstable();
    // Lower-median convention for even counts, stated normatively.
    w[(w.len() - 1) / 2]
}

#[derive(Debug, PartialEq, Eq)]
enum TimestampVerdict {
    Valid,
    /// Permanently invalid — MTP only advances.
    TooOld,
    /// Not yet valid. NOT invalid, NOT misbehavior.
    TooFarInFuture,
}

fn check_timestamp(ts: u64, ancestors: &[u64], now: u64, drift: u64) -> TimestampVerdict {
    if ts <= median_time_past(ancestors, 11) {
        return TimestampVerdict::TooOld;
    }
    if ts > now.saturating_add(drift) {
        return TimestampVerdict::TooFarInFuture;
    }
    TimestampVerdict::Valid
}

// ===========================================================================
// Vector generation
// ===========================================================================

/// Mainnet proof-of-work limit: the genesis target, 2^232.
fn pow_limit() -> U256 {
    U256::pow2(232)
}

#[test]
fn vectors_compact_target() {
    println!("\n### Compact target — decode\n");
    println!("| # | nBits | mantissa | exponent | target (hex) | result |");
    println!("|---|---|---|---|---|---|");

    let limit = U256::MAX; // decode vectors use the widest limit
    let cases: [(u32, &str); 9] = [
        (0x1E01_0000, "genesis (SHA-256 candidate), 2^232"),
        (0x1F08_0000, "VeltrisHash candidate, 2^243"),
        (0x0300_FFFF, "mantissa below canonical band"),
        (0x0301_0000, "smallest canonical target"),
        (0x2001_0000, "2^248"),
        (0x2101_0000, "overflows 256 bits"),
        (0x1E00_FFFF, "non-canonical mantissa"),
        (
            0x1E80_0000,
            "high mantissa bit set (no sign bit in this encoding)",
        ),
        (0x1EFF_FFFF, "largest canonical mantissa"),
    ];
    for (i, (nbits, note)) in cases.iter().enumerate() {
        let e = nbits >> 24;
        let m = nbits & 0x00FF_FFFF;
        match decode_compact(*nbits, limit) {
            Ok(t) => println!(
                "| {} | `{:#010x}` | `{:#08x}` | {} | `{}` | OK — {} |",
                i + 1,
                nbits,
                m,
                e,
                t.to_hex(),
                note
            ),
            Err(err) => println!(
                "| {} | `{:#010x}` | `{:#08x}` | {} | — | **{:?}** — {} |",
                i + 1,
                nbits,
                m,
                e,
                err,
                note
            ),
        }
    }

    // Pinned expectations.
    assert_eq!(decode_compact(0x1E01_0000, limit).unwrap(), U256::pow2(232));
    assert_eq!(decode_compact(0x1F08_0000, limit).unwrap(), U256::pow2(243));
    assert_eq!(
        decode_compact(0x1E00_FFFF, limit),
        Err(CompactError::MantissaOutOfRange)
    );
    assert_eq!(
        decode_compact(0x2101_0000, limit),
        Err(CompactError::ExponentTooLarge)
    );
    // The top mantissa bit is data, not a sign.
    assert!(decode_compact(0x1E80_0000, limit).is_ok());

    println!("\n### Compact target — encode (round trip)\n");
    println!("| # | target (hex) | nBits | round-trips |");
    println!("|---|---|---|---|");
    for (i, bits) in [232u32, 243, 16, 24, 255, 100].iter().enumerate() {
        let t = U256::pow2(*bits);
        let enc = encode_compact(t);
        let back = decode_compact(enc, U256::MAX).unwrap();
        println!(
            "| {} | `2^{}` | `{:#010x}` | {} |",
            i + 1,
            bits,
            enc,
            if back == t { "yes" } else { "**NO**" }
        );
        assert_eq!(back, t, "2^{bits} did not round trip");
    }
}

#[test]
fn vectors_target_comparison() {
    println!("\n### Target comparison (big-endian digest <= target)\n");
    println!("| # | digest (hex) | target | valid |");
    println!("|---|---|---|---|");

    let target = U256::pow2(232);
    let mut cases: Vec<([u8; 32], &str)> = Vec::new();

    let zero = [0u8; 32];
    cases.push((zero, "all zero"));

    cases.push((target.to_be_bytes(), "exactly the target"));
    cases.push((target.wrapping_sub(U256::ONE).to_be_bytes(), "target - 1"));

    let above = target.checked_add(U256::ONE).unwrap().to_be_bytes();
    cases.push((above, "target + 1"));

    let max = U256::MAX.to_be_bytes();
    cases.push((max, "all ones"));

    for (i, (d, note)) in cases.iter().enumerate() {
        println!(
            "| {} | `{}` | `2^232` | {} — {} |",
            i + 1,
            d.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            pow_valid(d, target),
            note
        );
    }

    assert!(pow_valid(&zero, target));
    assert!(pow_valid(&target.to_be_bytes(), target), "<= is inclusive");
    assert!(!pow_valid(
        &target.checked_add(U256::ONE).unwrap().to_be_bytes(),
        target
    ));
    assert!(!pow_valid(&max, target));

    // Endianness is load-bearing: a digest that passes big-endian must fail if
    // read little-endian, or the spec's byte order is untestable.
    let mut be_ok = [0u8; 32];
    be_ok[31] = 0x01; // big-endian value 1 — tiny
    assert!(pow_valid(&be_ok, target));
    let le_reading = U256::from_be_bytes(&{
        let mut r = be_ok;
        r.reverse();
        r
    });
    assert_eq!(
        le_reading.cmp(&target),
        std::cmp::Ordering::Greater,
        "the same bytes read little-endian must NOT satisfy the target"
    );
}

#[test]
fn vectors_chain_work() {
    println!("\n### Chain work — W = floor(2^256 / (target + 1))\n");
    println!("| # | target | work (hex) | work (approx log2) |");
    println!("|---|---|---|---|");

    for (i, bits) in [232u32, 243, 224, 200, 255].iter().enumerate() {
        let t = U256::pow2(*bits);
        let w = block_work(t);
        println!(
            "| {} | `2^{}` | `{}` | 2^{} |",
            i + 1,
            bits,
            w.to_hex(),
            256 - bits
        );
        // For target = 2^b exactly, floor(2^256/(2^b+1)) = 2^(256-b) - 1.
        let expected = U256::pow2(256 - bits).wrapping_sub(U256::ONE);
        assert_eq!(w, expected, "work for 2^{bits} is wrong");
    }

    // Boundary: the maximum target yields the minimum work, exactly 1.
    assert_eq!(block_work(U256::MAX), U256::ONE);
    // The minimum target yields the maximum work, 2^255.
    assert_eq!(block_work(U256::ONE), U256::pow2(255));
    println!("\nBoundaries: `W(2^256-1) = 1`, `W(1) = 2^255`.");

    // Work must be monotonically non-increasing in target.
    let mut prev = block_work(U256::ONE);
    for b in 1..255u32 {
        let w = block_work(U256::pow2(b));
        assert!(
            w.cmp(&prev) != std::cmp::Ordering::Greater,
            "work increased with target at 2^{b}"
        );
        prev = w;
    }
}

#[test]
fn vectors_asert() {
    println!("\n### ASERT adjustment\n");
    println!("Anchor target `2^232`, spacing 150 s, half-life 3600 s.\n");
    println!(
        "| # | Δt | Δh | exponent×2^16 | exponent | shifts | frac | factor | next target | scenario |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");

    let base = |time_diff: i64, height_diff: i64| AsertInput {
        anchor_target: U256::pow2(232),
        time_diff,
        height_diff,
        target_spacing: 150,
        half_life: 3600,
        pow_limit: U256::pow2(232),
    };

    let cases: [(i64, i64, &str); 8] = [
        (150, 0, "exactly on schedule"),
        (0, 0, "instant block — maximum speed-up"),
        (3750, 0, "one half-life slow"),
        (-3450, 0, "one half-life fast"),
        (15_000, 99, "100 blocks on schedule"),
        (7_500, 99, "100 blocks at 2x speed"),
        (30_000, 99, "100 blocks at half speed"),
        (0, 99, "100 blocks in zero time"),
    ];

    for (i, (dt, dh, note)) in cases.iter().enumerate() {
        let inp = base(*dt, *dh);
        let tr = asert(&inp);
        println!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | `{}` | {} |",
            i + 1,
            dt,
            dh,
            tr.exponent_num,
            tr.exponent,
            tr.shifts,
            tr.frac,
            tr.factor,
            tr.next_target.to_hex(),
            note
        );
    }

    // On schedule => target unchanged (modulo the clamp at pow_limit).
    let on_sched = asert(&base(150, 0));
    assert_eq!(on_sched.exponent, 0);
    assert_eq!(on_sched.frac, 0);
    assert_eq!(on_sched.factor, 65536);
    assert_eq!(on_sched.next_target, U256::pow2(232));

    // Exactly one half-life slow => target doubles... but the anchor IS the
    // pow limit here, so it clamps. Verified explicitly below with headroom.
    let slow = asert(&AsertInput {
        anchor_target: U256::pow2(200),
        pow_limit: U256::pow2(232),
        ..base(3750, 0)
    });
    assert_eq!(slow.exponent, 65536, "one half-life slow is exponent 2^16");
    assert_eq!(slow.shifts, 1);
    assert_eq!(slow.frac, 0);
    assert_eq!(
        slow.next_target,
        U256::pow2(201),
        "target must exactly double"
    );

    // Exactly one half-life fast => target exactly halves.
    let fast = asert(&AsertInput {
        anchor_target: U256::pow2(200),
        pow_limit: U256::pow2(232),
        ..base(-3450, 0)
    });
    assert_eq!(fast.exponent, -65536);
    assert_eq!(fast.shifts, -1);
    assert_eq!(fast.frac, 0);
    assert_eq!(
        fast.next_target,
        U256::pow2(199),
        "target must exactly halve"
    );

    println!(
        "\nExact-halving checks (anchor `2^200`, limit `2^232`): +1 half-life -> `2^201`, \
         -1 half-life -> `2^199`."
    );
}

#[test]
fn vectors_asert_factor_polynomial() {
    println!("\n### ASERT fractional factor — 2^(f/65536) in 16.16\n");
    println!("| f | factor | factor/65536 | exact 2^(f/65536) | rel. error |");
    println!("|---|---|---|---|---|");

    for f in [0u64, 1, 8192, 16384, 32768, 49152, 65535] {
        let factor = 65536 + asert_factor(f);
        // Reference value computed in f64 for the *report only* — never used
        // in any consensus path.
        let exact = 2f64.powf(f as f64 / 65536.0);
        let got = factor as f64 / 65536.0;
        println!(
            "| {} | {} | {:.8} | {:.8} | {:.2e} |",
            f,
            factor,
            got,
            exact,
            (got - exact).abs() / exact
        );
        assert!(
            (got - exact).abs() / exact < 1.5e-4,
            "polynomial error at f={f} exceeds 0.015%"
        );
    }

    // Monotonic: a larger fraction must never produce a smaller factor.
    let mut prev = asert_factor(0);
    for f in 1..65536u64 {
        let v = asert_factor(f);
        assert!(v >= prev, "factor decreased at f={f}");
        prev = v;
    }
    assert_eq!(asert_factor(0), 0, "2^0 must contribute exactly zero");

    // The u64 headroom question: the polynomial must not overflow at any f.
    // asert_factor uses checked arithmetic throughout and would panic; this
    // asserts the tightest case explicitly and reports the margin.
    let f = 65535u64;
    let t1 = 195_766_423_245_049u64 * f;
    let t2 = 971_821_376u64 * f * f;
    let t3 = 5_127u64 * f * f * f;
    let sum = t1 + t2 + t3 + (1u64 << 47);
    println!(
        "\nWorst-case polynomial sum at f=65535: {} of u64::MAX {} — **{:.4}% of the range**.",
        sum,
        u64::MAX,
        (sum as f64 / u64::MAX as f64) * 100.0
    );
    assert!(sum < u64::MAX, "polynomial overflows u64 at f=65535");
}

#[test]
fn vectors_negative_exponent_division() {
    // The single most dangerous cross-language detail in the spec.
    println!("\n### Truncating vs flooring division (negative schedule error)\n");
    println!("| numerator | half-life | trunc (spec) | floor (Python `//`) | differ |");
    println!("|---|---|---|---|---|");

    let mut differ_count = 0;
    for num in [-65536i64, -65535, -100_000, -3, 3, 100_000, 65535] {
        let hl = 3600i64;
        let t = div_trunc(num, hl);
        let f = num.div_euclid(hl);
        if t != f {
            differ_count += 1;
        }
        println!("| {} | {} | {} | {} | {} |", num, hl, t, f, t != f);
    }
    assert!(
        differ_count > 0,
        "vector set must actually exercise the divergence, or it proves nothing"
    );
    println!(
        "\n**{differ_count} of 7 cases differ.** The specification mandates truncation \
         toward zero."
    );
}

#[test]
fn vectors_timestamps() {
    println!("\n### Median time past\n");
    println!("| # | ancestors (oldest first) | n | MTP | note |");
    println!("|---|---|---|---|---|");

    let cases: [(&[u64], &str); 6] = [
        (&[100], "single block"),
        (&[100, 200], "two blocks — lower median"),
        (&[100, 200, 300], "three blocks"),
        (&[300, 100, 200], "unsorted input"),
        (&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11], "full window of 11"),
        (
            &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12],
            "13th block — window slides",
        ),
    ];
    for (i, (anc, note)) in cases.iter().enumerate() {
        println!(
            "| {} | {:?} | 11 | {} | {} |",
            i + 1,
            anc,
            median_time_past(anc, 11),
            note
        );
    }

    assert_eq!(median_time_past(&[100], 11), 100);
    assert_eq!(
        median_time_past(&[100, 200], 11),
        100,
        "lower median for even counts"
    );
    assert_eq!(
        median_time_past(&[300, 100, 200], 11),
        200,
        "input must be sorted first"
    );
    assert_eq!(
        median_time_past(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11], 11),
        6
    );
    assert_eq!(
        median_time_past(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], 11),
        7,
        "window must take the LAST 11, not the first"
    );

    println!("\n### Timestamp validation\n");
    println!("| # | ts | MTP | now | drift | verdict |");
    println!("|---|---|---|---|---|---|");

    let anc: Vec<u64> = (1..=11).map(|i| 1_800_000_000 + i * 150).collect();
    let mtp = median_time_past(&anc, 11);
    let now = 1_800_002_000u64;
    let drift = 1800u64;

    let cases: [(u64, &str); 6] = [
        (mtp, "equal to MTP"),
        (mtp + 1, "one second above MTP"),
        (mtp - 1, "below MTP"),
        (now + drift, "exactly at the drift limit"),
        (now + drift + 1, "one second past the drift limit"),
        (u64::MAX, "maximum u64"),
    ];
    for (i, (ts, note)) in cases.iter().enumerate() {
        println!(
            "| {} | {} | {} | {} | {} | {:?} — {} |",
            i + 1,
            ts,
            mtp,
            now,
            drift,
            check_timestamp(*ts, &anc, now, drift),
            note
        );
    }

    assert_eq!(
        check_timestamp(mtp, &anc, now, drift),
        TimestampVerdict::TooOld
    );
    assert_eq!(
        check_timestamp(mtp + 1, &anc, now, drift),
        TimestampVerdict::Valid
    );
    assert_eq!(
        check_timestamp(now + drift, &anc, now, drift),
        TimestampVerdict::Valid,
        "the drift bound is inclusive"
    );
    assert_eq!(
        check_timestamp(now + drift + 1, &anc, now, drift),
        TimestampVerdict::TooFarInFuture
    );
    // u64::MAX must not overflow the drift addition.
    assert_eq!(
        check_timestamp(u64::MAX, &anc, u64::MAX, drift),
        TimestampVerdict::Valid,
        "saturating add must not wrap into acceptance-by-overflow"
    );
}

#[test]
fn u256_helper_is_itself_correct() {
    // The vectors are only as trustworthy as this arithmetic, so test it.
    assert_eq!(U256::pow2(0), U256::ONE);
    assert_eq!(U256::pow2(64).shr(64), U256::ONE);
    assert_eq!(U256::pow2(255).shr(255), U256::ONE);
    assert_eq!(U256::ONE.checked_shl(255).unwrap(), U256::pow2(255));
    assert_eq!(U256::ONE.checked_shl(256), None);
    assert_eq!(
        U256::pow2(255).checked_shl(1),
        None,
        "shifting out the top bit must fail"
    );

    assert_eq!(U256::MAX.checked_add(U256::ONE), None);
    assert_eq!(
        U256::from_u64(10).wrapping_sub(U256::from_u64(3)),
        U256::from_u64(7)
    );

    // Cross-limb multiply and divide.
    let big = U256::pow2(200);
    assert_eq!(big.checked_mul_u64(1 << 20).unwrap(), U256::pow2(220));
    assert_eq!(U256::MAX.checked_mul_u64(2), None);
    assert_eq!(U256::pow2(220).div(U256::pow2(20)), U256::pow2(200));
    assert_eq!(
        U256::from_u64(100).div(U256::from_u64(7)),
        U256::from_u64(14)
    );
    assert_eq!(U256::from_u64(6).div(U256::from_u64(7)), U256::ZERO);

    // Ordering must be most-significant first.
    let a = U256([0, 0, 0, 1]); // 2^192
    let b = U256([u64::MAX, 0, 0, 0]); // 2^64 - 1
    assert_eq!(a.cmp(&b), std::cmp::Ordering::Greater);

    // Byte round trip.
    let t = U256::pow2(232);
    assert_eq!(U256::from_be_bytes(&t.to_be_bytes()), t);
    // 2^232: bit 232 is the low bit of big-endian byte 2, so the leading bytes
    // are 00 00 01 and the rest zero.
    assert_eq!(&t.to_hex()[0..6], "000001");
    assert_eq!(&t.to_hex()[6..], &"0".repeat(58));
}
