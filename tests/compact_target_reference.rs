//! Phase 87 — independent reference check for the compact target codec.
//!
//! This verifier implements `Veltris-Consensus-Spec-v1.1` §5/§6 with a
//! **different algorithm** from production: production uses limb-based 256-bit
//! shifts, this uses **big-endian 32-byte arrays** and lexicographic byte
//! comparison. It does **not** call `decode_compact_target` /
//! `encode_compact_target` to compute expected results — it computes them
//! independently and then asserts the production functions agree.
//!
//! No new dependency is used (the repo has no big-integer crate); the byte-array
//! representation is self-contained.

use std::cmp::Ordering;
use veltris::compact_target::{CompactTargetError, decode_compact_target, encode_compact_target};
use veltris::u256::U256;

// ---------------------------------------------------------------------------
// Independent big-endian byte-array model
// ---------------------------------------------------------------------------

type Bytes = [u8; 32];

/// `2^n` as a 32-byte big-endian array.
fn pow2(n: u32) -> Bytes {
    assert!(n < 256);
    let mut b = [0u8; 32];
    let bit_from_lsb = n;
    let byte_from_right = (bit_from_lsb / 8) as usize;
    b[31 - byte_from_right] |= 1 << (bit_from_lsb % 8);
    b
}

/// Big-endian arrays compare lexicographically, which for a fixed width is
/// exactly integer comparison. Made explicit so the intent is unmistakable.
fn cmp(a: &Bytes, b: &Bytes) -> Ordering {
    a.cmp(b)
}

const MIN_TARGET_BITS: u32 = 16;

#[derive(Debug, PartialEq, Eq)]
enum RefError {
    Mantissa,
    Exponent,
    Overflow,
    BelowMinimum,
    AboveLimit,
}

/// Independent decode: place the three mantissa bytes at big-endian positions
/// derived from the exponent, rejecting anything that does not fit or is out of
/// range.
fn ref_decode(nbits: u32, pow_limit: &Bytes) -> Result<Bytes, RefError> {
    let e = nbits >> 24;
    let m = nbits & 0x00FF_FFFF;

    if !(1 << 16..1 << 24).contains(&m) {
        return Err(RefError::Mantissa);
    }
    if e < 3 {
        return Err(RefError::Exponent);
    }
    // Mantissa least-significant byte sits at byte position (e-3) counted from
    // the right; the most-significant mantissa byte at (e-1). If that exceeds
    // the 32-byte width, the value does not fit in 256 bits.
    let top_from_right = (e - 1) as usize;
    if top_from_right > 31 {
        return Err(RefError::Overflow);
    }

    let mut out = [0u8; 32];
    let mbytes = [
        (m & 0xFF) as u8,
        ((m >> 8) & 0xFF) as u8,
        ((m >> 16) & 0xFF) as u8,
    ];
    for (k, byte) in mbytes.iter().enumerate() {
        let pos_from_right = (e - 3) as usize + k;
        out[31 - pos_from_right] = *byte;
    }

    if cmp(&out, &pow2(MIN_TARGET_BITS)) == Ordering::Less {
        return Err(RefError::BelowMinimum);
    }
    if cmp(&out, pow_limit) == Ordering::Greater {
        return Err(RefError::AboveLimit);
    }
    Ok(out)
}

/// Independent encode: exponent = number of significant bytes; mantissa = the
/// top three bytes (no Bitcoin-style sign padding — Veltris has no sign bit).
fn ref_encode(target: &Bytes) -> Option<u32> {
    if cmp(target, &pow2(MIN_TARGET_BITS)) == Ordering::Less {
        return None;
    }
    let msb_idx = target.iter().position(|&b| b != 0)?;
    let size = (32 - msb_idx) as u32; // significant bytes == exponent
    let b2 = target[msb_idx] as u32;
    let b1 = *target.get(msb_idx + 1).unwrap_or(&0) as u32;
    let b0 = *target.get(msb_idx + 2).unwrap_or(&0) as u32;
    let m = (b2 << 16) | (b1 << 8) | b0;
    Some((size << 24) | m)
}

/// Map a production `CompactTargetError` to the reference taxonomy.
fn classify(err: CompactTargetError) -> RefError {
    match err {
        CompactTargetError::NonCanonicalMantissa { .. } => RefError::Mantissa,
        CompactTargetError::InvalidExponent { .. } => RefError::Exponent,
        CompactTargetError::TargetOverflow { .. } => RefError::Overflow,
        CompactTargetError::TargetBelowMinimum => RefError::BelowMinimum,
        CompactTargetError::TargetAboveLimit => RefError::AboveLimit,
    }
}

/// The two decoders must agree, bit for bit, on both success and failure.
fn assert_decoders_agree(nbits: u32, pow_limit_bits: u32) {
    let limit_bytes = pow2(pow_limit_bits);
    let limit_u256 = U256::pow2(pow_limit_bits);
    match (
        ref_decode(nbits, &limit_bytes),
        decode_compact_target(nbits, limit_u256),
    ) {
        (Ok(rb), Ok(pu)) => assert_eq!(
            rb,
            pu.to_be_bytes(),
            "decode value mismatch for {nbits:#010x}"
        ),
        (Err(re), Err(pe)) => {
            assert_eq!(re, classify(pe), "decode error mismatch for {nbits:#010x}")
        }
        (r, p) => panic!(
            "decode ok/err disagreement for {nbits:#010x}: ref={r:?} prod={:?}",
            p.map(|u| u.to_hex())
        ),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn published_decode_vectors_match_reference() {
    // Widest limit so encoding rules are exercised independently of POW_LIMIT.
    let wide_bits = 255; // pow2(255) as the ceiling (all published targets < it)
    for nbits in [
        0x1E01_0000u32,
        0x1F08_0000,
        0x0300_FFFF,
        0x0301_0000,
        0x2001_0000,
        0x2101_0000,
        0x1E00_FFFF,
        0x1E80_0000,
        0x1EFF_FFFF,
    ] {
        assert_decoders_agree(nbits, wide_bits);
    }

    // The headline genesis vector, checked against an independently built 2^243.
    let g = ref_decode(0x1F08_0000, &pow2(255)).unwrap();
    assert_eq!(
        g,
        pow2(243),
        "0x1F080000 must decode to 2^243 (independent)"
    );
    assert_eq!(
        decode_compact_target(0x1F08_0000, U256::MAX)
            .unwrap()
            .to_be_bytes(),
        pow2(243),
        "production agrees"
    );
}

#[test]
fn overflow_boundaries_match_reference() {
    // e = 32 is the largest non-overflowing exponent; e = 33+ overflows.
    for nbits in [
        0x2001_0000u32,
        0x2080_0000,
        0x2101_0000,
        0x2201_0000,
        0xFF01_0000,
    ] {
        assert_decoders_agree(nbits, 255);
    }
    // Independent confirmation of the boundary.
    assert!(ref_decode(0x2001_0000, &pow2(255)).is_ok());
    assert_eq!(ref_decode(0x2101_0000, &pow2(255)), Err(RefError::Overflow));
}

#[test]
fn minimum_target_matches_reference() {
    assert_decoders_agree(0x0301_0000, 255);
    assert_eq!(ref_decode(0x0301_0000, &pow2(255)).unwrap(), pow2(16));
    // Sub-minimum mantissa rejected identically.
    assert_decoders_agree(0x0300_FFFF, 255);
    assert_eq!(ref_decode(0x0300_FFFF, &pow2(255)), Err(RefError::Mantissa));
}

#[test]
fn pow_limit_enforcement_matches_reference() {
    // POW_LIMIT = 2^243 (VeltrisHash genesis).
    assert_decoders_agree(0x1F08_0000, 243); // == limit, accepted
    assert_decoders_agree(0x1E01_0000, 243); // 2^232 < limit, accepted
    assert_decoders_agree(0x2001_0000, 243); // 2^248 > limit, AboveLimit
    assert_eq!(
        ref_decode(0x2001_0000, &pow2(243)),
        Err(RefError::AboveLimit)
    );
}

#[test]
fn no_sign_bit_matches_reference() {
    // 0x1E800000: mantissa 0x800000, bit 23 set. Under Bitcoin's signed compact
    // this would be negative/padded; under Veltris it is ordinary positive data.
    let r = ref_decode(0x1E80_0000, &pow2(255)).unwrap();
    let p = decode_compact_target(0x1E80_0000, U256::MAX).unwrap();
    assert_eq!(r, p.to_be_bytes(), "no-sign-bit decode must agree");
    // And it is a positive value equal to 2^(23 + 8*(0x1E-3)) = 2^(23+216)=2^239.
    assert_eq!(r, pow2(239), "0x1E800000 = 2^239, positive");
    // The reference encoder likewise performs no sign padding.
    assert_eq!(ref_encode(&pow2(239)), Some(0x1E80_0000));
}

#[test]
fn encode_rounding_direction_matches_reference() {
    // A non-representable target: 2^255 + 2^200. Both encoders must round DOWN
    // to 2^255 (harder), never up.
    let mut t = pow2(255);
    let extra = pow2(200);
    for i in 0..32 {
        t[i] |= extra[i];
    }
    let re = ref_encode(&t).unwrap();
    let pe = encode_compact_target(U256::from_be_bytes(t)).unwrap();
    assert_eq!(re, pe, "encoders disagree on a non-representable target");
    // decode(encode(T)) <= T, independently.
    let back = ref_decode(re, &pow2(255)).unwrap();
    assert_eq!(
        cmp(&back, &t),
        Ordering::Less,
        "encode must round toward harder"
    );
    assert_eq!(back, pow2(255));
}

#[test]
fn canonical_round_trips_match_reference() {
    // Deterministic sweep: for every nBits, the two decoders agree; for every
    // value that decodes, the two encoders agree on re-encoding it.
    let mut state = 0xDEAD_BEEF_0BAD_F00Du64;
    let mut ok = 0u64;
    for _ in 0..30_000 {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let nbits = (state >> 32) as u32;

        // Decoders agree (widest limit).
        let rd = ref_decode(nbits, &[0xFF; 32]);
        let pd = decode_compact_target(nbits, U256::MAX);
        match (rd, pd) {
            (Ok(rb), Ok(pu)) => {
                assert_eq!(rb, pu.to_be_bytes(), "decode mismatch {nbits:#010x}");
                ok += 1;
                // Encoders agree on the decoded target.
                let re = ref_encode(&rb).expect("decoded target is encodable");
                let pe = encode_compact_target(pu).expect("decoded target is encodable");
                assert_eq!(re, pe, "encode mismatch for target from {nbits:#010x}");
                // And re-decoding reproduces the target (canonical inverse when
                // the original was canonical).
                assert_eq!(
                    ref_decode(re, &[0xFF; 32]).unwrap(),
                    rb,
                    "encode->decode not identity for {nbits:#010x}"
                );
            }
            (Err(re), Err(pe)) => assert_eq!(re, classify(pe), "error mismatch {nbits:#010x}"),
            (r, p) => panic!(
                "ok/err disagree {nbits:#010x}: {r:?} vs {:?}",
                p.map(|u| u.to_hex())
            ),
        }
    }
    assert!(ok > 0, "sweep must exercise valid encodings");
}
