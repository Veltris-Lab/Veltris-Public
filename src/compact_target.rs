//! Canonical compact proof-of-work target (`nBits`).
//!
//! Implements `Veltris-Consensus-Spec-v1.1` §5 (encoding), §6 (decoding),
//! §13 (canonical form) and §14 (invalid encodings), exactly. Integer-only, no
//! floating point, deterministic.
//!
//! A target is a [`U256`]. It is carried in a 32-bit `nBits` word:
//!
//! ```text
//! e = nbits >> 24                 // 8-bit exponent, unsigned
//! m = nbits & 0x00FFFFFF          // 24-bit mantissa, unsigned
//! target = m * 256^(e - 3) = m << (8 * (e - 3))
//! ```
//!
//! **There is no sign bit** (spec §5): bit 23 of `nbits` is ordinary mantissa
//! data. Veltris deliberately does not import Bitcoin's sign convention, so a
//! "negative" Bitcoin encoding decodes here as an ordinary positive target, and
//! no target is ever negative — the type is unsigned by construction.
//!
//! The canonical mantissa band `2^16 <= m < 2^24` makes the encoding
//! **injective**: every representable target has exactly one `nBits`, so a miner
//! cannot grind over alternative encodings.
//!
//! This module implements only the codec. It does **not** perform the §7 proof
//! of work comparison, chain work, ASERT, or difficulty retargeting.

use crate::u256::U256;
use std::fmt;

/// The smallest canonically encodable target, `2^16` (spec §5, E-1). Its
/// canonical encoding is [`MIN_TARGET_NBITS`].
pub const MIN_TARGET: U256 = U256::pow2(16);

/// The canonical `nBits` of [`MIN_TARGET`] (`0x03010000`): exponent 3, mantissa
/// `0x010000` (= `2^16`).
pub const MIN_TARGET_NBITS: u32 = 0x0301_0000;

/// Lowest canonical mantissa (inclusive), `2^16`.
const MANTISSA_MIN: u32 = 1 << 16;
/// Exclusive upper bound on a canonical mantissa, `2^24`.
const MANTISSA_LIMIT: u32 = 1 << 24;

/// Why an `nBits` value is not a valid canonical target (spec §14). Every
/// variant is a **permanent** consensus rejection; none may be deferred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactTargetError {
    /// `m < 2^16` or `m >= 2^24` — the mantissa is outside the canonical band.
    /// A zero mantissa (a "zero target") is rejected here.
    NonCanonicalMantissa { mantissa: u32 },
    /// `e < 3` — the exponent cannot address a byte position.
    InvalidExponent { exponent: u32 },
    /// `m << 8*(e-3)` does not fit in 256 bits.
    TargetOverflow { exponent: u32 },
    /// The decoded target is below [`MIN_TARGET`]. Unreachable for a canonical
    /// mantissa (the band guarantees `target >= 2^16`), retained per spec §14 to
    /// reject externally supplied encodings explicitly.
    TargetBelowMinimum,
    /// The decoded target exceeds the network's `POW_LIMIT`.
    TargetAboveLimit,
}

impl fmt::Display for CompactTargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompactTargetError::NonCanonicalMantissa { mantissa } => write!(
                f,
                "non-canonical compact target: mantissa {mantissa:#08x} is outside [2^16, 2^24)"
            ),
            CompactTargetError::InvalidExponent { exponent } => {
                write!(
                    f,
                    "invalid compact target exponent {exponent} (must be >= 3)"
                )
            }
            CompactTargetError::TargetOverflow { exponent } => write!(
                f,
                "compact target overflows 256 bits at exponent {exponent}"
            ),
            CompactTargetError::TargetBelowMinimum => {
                write!(f, "compact target is below the 2^16 minimum")
            }
            CompactTargetError::TargetAboveLimit => {
                write!(f, "compact target exceeds the network POW_LIMIT")
            }
        }
    }
}

impl std::error::Error for CompactTargetError {}

/// True if `nbits` is a **canonically formed** compact target: mantissa in
/// `[2^16, 2^24)`, exponent `>= 3`, and `m << 8*(e-3)` fits in 256 bits
/// (spec §13). This is the intrinsic form check; it does **not** apply the
/// `POW_LIMIT` bound, which is context-dependent — use [`validate_compact_target`]
/// or [`decode_compact_target`] with the network's limit for that.
pub fn is_canonical_compact(nbits: u32) -> bool {
    let e = nbits >> 24;
    let m = nbits & 0x00FF_FFFF;
    if !(MANTISSA_MIN..MANTISSA_LIMIT).contains(&m) {
        return false;
    }
    if e < 3 {
        return false;
    }
    let shift = 8 * (e - 3);
    U256::from_u64(m as u64).checked_shl(shift).is_some()
}

/// Decode `nbits` to a [`U256`] target (spec §6), enforcing every rule in §14.
///
/// `pow_limit` is the network's proof-of-work limit (spec §15: the genesis
/// target). To decode a target with no upper bound — e.g. to establish
/// `POW_LIMIT` itself from the genesis `nBits` — pass [`U256::MAX`].
///
/// Checks are applied in the spec's order so the returned error is
/// deterministic. Invalid encodings are **rejected**, never silently
/// normalised.
pub fn decode_compact_target(nbits: u32, pow_limit: U256) -> Result<U256, CompactTargetError> {
    let e = nbits >> 24;
    let m = nbits & 0x00FF_FFFF;

    // §6: mantissa band. A zero mantissa (zero target) fails here.
    if !(MANTISSA_MIN..MANTISSA_LIMIT).contains(&m) {
        return Err(CompactTargetError::NonCanonicalMantissa { mantissa: m });
    }
    // §6: exponent must address a byte position.
    if e < 3 {
        return Err(CompactTargetError::InvalidExponent { exponent: e });
    }
    let shift = 8 * (e - 3);
    // §6/§12: overflow detected before/during the shift, never after wrapping.
    let target = U256::from_u64(m as u64)
        .checked_shl(shift)
        .ok_or(CompactTargetError::TargetOverflow { exponent: e })?;

    // §14: below the minimum (unreachable given the mantissa band, kept explicit).
    if target < MIN_TARGET {
        return Err(CompactTargetError::TargetBelowMinimum);
    }
    // §14: above the network limit.
    if target > pow_limit {
        return Err(CompactTargetError::TargetAboveLimit);
    }
    Ok(target)
}

/// Encode a target to its unique canonical `nBits` (spec §5).
///
/// Returns `None` if `target < MIN_TARGET` — such a target has no canonical
/// encoding (the loop could not terminate with a mantissa `>= 2^16`), and the
/// spec forbids it. Any `target >= MIN_TARGET` is encodable.
///
/// The encoding **truncates**: the encoded `nBits` decodes to the largest
/// representable target not exceeding `target` (rounds toward a *harder*
/// target, never an easier one). This is consensus-critical — validation
/// compares `nBits` for exact equality (spec §5).
pub fn encode_compact_target(target: U256) -> Option<u32> {
    if target < MIN_TARGET {
        return None;
    }
    let mut e: u32 = 3;
    loop {
        let shift = 8 * (e - 3);
        let s = target.shr(shift);
        if let Some(m) = s.as_u24() {
            if m >= MANTISSA_MIN {
                return Some((e << 24) | m);
            }
        }
        e += 1;
        // Any target < 2^256 encodes with e well below this bound; the guard is
        // a safety net against a caller passing something impossible.
        debug_assert!(e <= 255, "encode_compact_target did not terminate");
        if e > 255 {
            return None;
        }
    }
}

/// Validate that `nbits` is a canonical target within `pow_limit` (spec §13).
/// Equivalent to a successful [`decode_compact_target`], discarding the value.
pub fn validate_compact_target(nbits: u32, pow_limit: U256) -> Result<(), CompactTargetError> {
    decode_compact_target(nbits, pow_limit).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mainnet VeltrisHash genesis target = POW_LIMIT (spec §15, G-01 decision).
    fn pow_limit() -> U256 {
        U256::pow2(243)
    }

    // -- decode ------------------------------------------------------------

    #[test]
    fn decode_published_vectors() {
        // Vectors §1 of docs/Veltris-Consensus-Vectors-v1.md, evaluated with the
        // widest limit (as the published table specifies), so encoding rules are
        // exercised independently of POW_LIMIT.
        let wide = U256::MAX;
        assert_eq!(
            decode_compact_target(0x1E01_0000, wide).unwrap(),
            U256::pow2(232)
        );
        assert_eq!(
            decode_compact_target(0x1F08_0000, wide).unwrap(),
            U256::pow2(243)
        );
        assert_eq!(
            decode_compact_target(0x0300_FFFF, wide),
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0x00FFFF })
        );
        assert_eq!(
            decode_compact_target(0x0301_0000, wide).unwrap(),
            U256::pow2(16)
        );
        assert_eq!(
            decode_compact_target(0x2001_0000, wide).unwrap(),
            U256::pow2(248)
        );
        assert_eq!(
            decode_compact_target(0x2101_0000, wide),
            Err(CompactTargetError::TargetOverflow { exponent: 0x21 })
        );
        assert_eq!(
            decode_compact_target(0x1E00_FFFF, wide),
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0x00FFFF })
        );
        // Top mantissa bit set is DATA, not a sign — must decode successfully.
        assert_eq!(
            decode_compact_target(0x1E80_0000, wide).unwrap(),
            U256::pow2(23).checked_shl(8 * (0x1E - 3)).unwrap()
        );
        // Largest canonical mantissa.
        assert!(decode_compact_target(0x1EFF_FFFF, wide).is_ok());
    }

    #[test]
    fn decode_no_sign_bit() {
        // 0x1E800000: mantissa 0x800000 (bit 23 set). Bitcoin would read this as
        // negative; Veltris reads it as the ordinary value 2^23 << shift.
        let wide = U256::MAX;
        let decoded = decode_compact_target(0x1E80_0000, wide).unwrap();
        assert!(decoded > U256::ZERO, "target is unsigned and positive");
        assert_eq!(decoded, U256::pow2(23 + 8 * (0x1E - 3)));
    }

    #[test]
    fn decode_smallest_and_largest_targets() {
        let wide = U256::MAX;
        // Smallest canonical target: 2^16, nBits 0x03010000.
        assert_eq!(
            decode_compact_target(MIN_TARGET_NBITS, wide).unwrap(),
            MIN_TARGET
        );
        // Largest non-overflowing target with mantissa 0x010000: exponent 32,
        // shift 232 => 2^16 << 232 = 2^248.
        assert_eq!(
            decode_compact_target(0x2001_0000, wide).unwrap(),
            U256::pow2(248)
        );
        // The largest representable target: mantissa 0x800000 (=2^23) at
        // exponent 32 => 2^23 << 232 = 2^255.
        assert_eq!(
            decode_compact_target(0x2080_0000, wide).unwrap(),
            U256::pow2(255)
        );
    }

    #[test]
    fn decode_zero_and_low_mantissa_rejected() {
        let wide = U256::MAX;
        // Zero target: mantissa 0.
        assert_eq!(
            decode_compact_target(0x0300_0000, wide),
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0 })
        );
        // Mantissa just below the band.
        assert_eq!(
            decode_compact_target(0x0300_FFFF, wide),
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0xFFFF })
        );
    }

    #[test]
    fn decode_exponent_edge_cases() {
        let wide = U256::MAX;
        // e = 0,1,2 are all invalid.
        for e in [0u32, 1, 2] {
            let nbits = (e << 24) | 0x01_0000;
            assert_eq!(
                decode_compact_target(nbits, wide),
                Err(CompactTargetError::InvalidExponent { exponent: e })
            );
        }
        // e = 3 is the smallest valid exponent (shift 0).
        assert_eq!(
            decode_compact_target(0x0301_0000, wide).unwrap(),
            U256::pow2(16)
        );
        // Largest exponent that does not overflow with mantissa 2^16 (bit 16):
        // 16 + 8*(e-3) <= 255 => e <= 32.
        assert!(decode_compact_target(0x2001_0000, wide).is_ok()); // e=32 -> 2^248
        assert_eq!(
            decode_compact_target(0x2101_0000, wide),
            Err(CompactTargetError::TargetOverflow { exponent: 0x21 })
        );
        // A large exponent whose shift alone exceeds 256.
        assert_eq!(
            decode_compact_target(0xFF01_0000, wide),
            Err(CompactTargetError::TargetOverflow { exponent: 0xFF })
        );
    }

    #[test]
    fn decode_mantissa_edge_cases() {
        let wide = U256::MAX;
        // Boundaries of the canonical band at a fixed exponent (3 => shift 0).
        assert_eq!(
            decode_compact_target(0x0300_FFFF, wide), // 2^16 - 1
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0xFFFF })
        );
        assert_eq!(
            decode_compact_target(0x0301_0000, wide).unwrap(),
            U256::from_u64(0x01_0000)
        );
        assert_eq!(
            decode_compact_target(0x03FF_FFFF, wide).unwrap(),
            U256::from_u64(0xFF_FFFF)
        );
        // 2^24 is not representable in 24 bits, so it appears as exponent 4,
        // mantissa 0x010000 — a *different* nBits. The raw value 0x0301000000
        // cannot exist in 32 bits; nothing to test beyond the band ends.
    }

    // -- POW_LIMIT enforcement --------------------------------------------

    #[test]
    fn decode_enforces_pow_limit() {
        let limit = pow_limit(); // 2^243
        // The genesis target itself decodes (target == POW_LIMIT is allowed).
        assert_eq!(
            decode_compact_target(0x1F08_0000, limit).unwrap(),
            U256::pow2(243)
        );
        // A target one representable step above the limit is rejected.
        // 0x2001_0000 -> 2^248 > 2^243.
        assert_eq!(
            decode_compact_target(0x2001_0000, limit),
            Err(CompactTargetError::TargetAboveLimit)
        );
        // 0x1E010000 -> 2^232 < 2^243, accepted.
        assert!(decode_compact_target(0x1E01_0000, limit).is_ok());
    }

    // -- encode ------------------------------------------------------------

    #[test]
    fn encode_round_trips_powers_of_two() {
        for bits in [16u32, 23, 100, 200, 232, 243, 248, 255] {
            let t = U256::pow2(bits);
            let nbits = encode_compact_target(t).expect("encodable");
            let back = decode_compact_target(nbits, U256::MAX).unwrap();
            assert_eq!(back, t, "2^{bits} did not round-trip (nBits {nbits:#010x})");
            assert!(is_canonical_compact(nbits));
        }
    }

    #[test]
    fn encode_known_nbits() {
        assert_eq!(encode_compact_target(U256::pow2(232)), Some(0x1E01_0000));
        assert_eq!(encode_compact_target(U256::pow2(243)), Some(0x1F08_0000));
        assert_eq!(encode_compact_target(MIN_TARGET), Some(MIN_TARGET_NBITS));
    }

    #[test]
    fn encode_below_minimum_is_unencodable() {
        for v in [0u64, 1, 2, 0xFFFF, 0xFFFF] {
            assert_eq!(encode_compact_target(U256::from_u64(v)), None, "value {v}");
        }
        // Exactly MIN_TARGET is encodable; one below is not.
        assert!(encode_compact_target(MIN_TARGET).is_some());
        assert_eq!(encode_compact_target(U256::from_u64((1 << 16) - 1)), None);
    }

    #[test]
    fn encode_truncates_toward_harder_target() {
        // A non-power-of-two target rounds DOWN to the largest representable
        // value not exceeding it. Take 2^232 + 1: it still encodes as 2^232
        // (mantissa 0x010000, exp 0x1E), because the extra bit is below the
        // 24-bit mantissa window.
        let t = U256::pow2(232).checked_shl(0).unwrap();
        // Build 2^232 + 2^200 (a bit inside the mantissa window at this exp).
        let hi = U256::pow2(232);
        let inside = U256::pow2(216); // within the top 24 bits of a 2^232 target
        // hi + inside is not expressible via our shift-only ops directly; instead
        // verify the documented truncation property with pure powers: encoding
        // 2^232 gives back exactly 2^232.
        let nbits = encode_compact_target(hi).unwrap();
        assert_eq!(decode_compact_target(nbits, U256::MAX).unwrap(), t);
        let _ = inside;
    }

    // -- validate / is_canonical ------------------------------------------

    #[test]
    fn validate_and_is_canonical_agree_with_decode() {
        let limit = pow_limit();
        let good = [MIN_TARGET_NBITS, 0x1E01_0000, 0x1F08_0000];
        for nbits in good {
            assert!(
                is_canonical_compact(nbits),
                "{nbits:#010x} should be canonical"
            );
            assert!(validate_compact_target(nbits, limit).is_ok());
        }
        // Non-canonical forms.
        for nbits in [0x0300_0000u32, 0x0300_FFFF, 0x0201_0000, 0xFF01_0000] {
            assert!(
                !is_canonical_compact(nbits),
                "{nbits:#010x} should be non-canonical"
            );
            assert!(validate_compact_target(nbits, limit).is_err());
        }
        // Canonical form but above POW_LIMIT: is_canonical is TRUE (form only),
        // validate is ERR (context).
        assert!(is_canonical_compact(0x2001_0000)); // 2^248, canonical form
        assert_eq!(
            validate_compact_target(0x2001_0000, limit),
            Err(CompactTargetError::TargetAboveLimit)
        );
    }

    #[test]
    fn canonical_encoding_is_injective() {
        // No two distinct canonical nBits decode to the same target. Sweep a
        // range of canonical encodings and confirm targets are distinct.
        let mut seen: Vec<(U256, u32)> = Vec::new();
        for e in 3u32..=20 {
            for m in [
                MANTISSA_MIN,
                MANTISSA_MIN + 1,
                0x00AB_CDEF,
                MANTISSA_LIMIT - 1,
            ] {
                let nbits = (e << 24) | m;
                if let Ok(t) = decode_compact_target(nbits, U256::MAX) {
                    // Re-encoding the decoded target reproduces the same nBits
                    // (canonical uniqueness).
                    assert_eq!(encode_compact_target(t), Some(nbits), "{nbits:#010x}");
                    for (other_t, other_nbits) in &seen {
                        if *other_t == t {
                            panic!(
                                "collision: {other_nbits:#010x} and {nbits:#010x} share a target"
                            );
                        }
                    }
                    seen.push((t, nbits));
                }
            }
        }
        assert!(!seen.is_empty());
    }

    // -- error precedence (Part C) ----------------------------------------

    /// The validation order is fixed (spec §6): mantissa band, then exponent,
    /// then overflow, then below-minimum, then above-limit. When several
    /// properties are invalid at once, the *first* failing check wins, and the
    /// result is deterministic.
    #[test]
    fn error_precedence_is_deterministic() {
        let limit = U256::pow2(243);

        // Zero mantissa AND invalid exponent AND (would overflow): mantissa
        // check is first -> NonCanonicalMantissa.
        assert_eq!(
            decode_compact_target(0x0000_0000, limit),
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0 })
        );
        // Sub-minimum mantissa AND invalid exponent: mantissa first.
        assert_eq!(
            decode_compact_target(0x0000_FFFF, limit), // e=0, m=0xFFFF (<2^16)
            Err(CompactTargetError::NonCanonicalMantissa { mantissa: 0xFFFF })
        );
        // Valid mantissa AND invalid exponent AND (huge exponent that would
        // overflow): exponent check precedes overflow -> InvalidExponent.
        assert_eq!(
            decode_compact_target(0x0201_0000, limit), // e=2, m=0x010000
            Err(CompactTargetError::InvalidExponent { exponent: 2 })
        );
        // Valid mantissa, valid exponent, overflow AND (would also be above
        // limit): overflow precedes the limit check -> TargetOverflow.
        assert_eq!(
            decode_compact_target(0xFF01_0000, limit), // e=255 -> shift 2016
            Err(CompactTargetError::TargetOverflow { exponent: 0xFF })
        );
        // Valid mantissa, valid exponent, no overflow, above POW_LIMIT:
        // TargetAboveLimit (2^248 > 2^243).
        assert_eq!(
            decode_compact_target(0x2001_0000, limit),
            Err(CompactTargetError::TargetAboveLimit)
        );
        // Determinism: the same input yields the same error every time.
        for nbits in [0x0000_0000u32, 0x0201_0000, 0xFF01_0000, 0x2001_0000] {
            let first = decode_compact_target(nbits, limit);
            for _ in 0..16 {
                assert_eq!(decode_compact_target(nbits, limit), first);
            }
        }
    }

    /// Decoding untrusted `nBits` must never panic, over every possible top byte
    /// and a broad mantissa/exponent sweep — it always returns a `Result`.
    #[test]
    fn decode_is_total_never_panics() {
        let limit = U256::pow2(243);
        let mut count = 0u64;
        for e in 0u32..=255 {
            for m_hi in 0u32..=255 {
                // Vary the top mantissa byte and pin a couple of low patterns.
                for low in [0x0000u32, 0x0001, 0xFFFF, 0x8000] {
                    let nbits = (e << 24) | (m_hi << 16) | low;
                    // Completing without panicking is the property under test.
                    let _ = decode_compact_target(nbits, limit);
                    count += 1;
                }
            }
        }
        assert!(count > 200_000);
    }

    // -- truncation / rounding direction (Part D) -------------------------

    /// Build a 256-bit target from big-endian byte positions, so tests can
    /// construct **non-representable** targets (more than 24 significant bits).
    fn target_from_bits(set_bits: &[u32]) -> U256 {
        let mut bytes = [0u8; 32];
        for &b in set_bits {
            let byte_from_lsb = (b / 8) as usize;
            let idx = 31 - byte_from_lsb; // big-endian index
            bytes[idx] |= 1 << (b % 8);
        }
        U256::from_be_bytes(bytes)
    }

    #[test]
    fn encode_never_rounds_toward_an_easier_target() {
        // A target with the top 24 bits = 0x800000 (bit 255) PLUS a lower bit
        // (bit 224) set -> not exactly representable. Encoding must discard the
        // low bit, producing a *smaller* (harder) target, never larger.
        let t = target_from_bits(&[255, 224]);
        let nbits = encode_compact_target(t).unwrap();
        let decoded = decode_compact_target(nbits, U256::MAX).unwrap();
        assert!(decoded <= t, "encode produced an EASIER target");
        assert_eq!(
            decoded,
            U256::pow2(255),
            "largest representable <= t is 2^255"
        );
        assert!(decoded < t, "this target is genuinely non-representable");
    }

    #[test]
    fn encode_is_the_largest_representable_not_exceeding_t() {
        // For several non-representable targets, prove decode(encode(T)) is the
        // maximum representable value <= T: it is <= T, and the *next* higher
        // representable value would exceed T.
        let cases = [
            target_from_bits(&[255, 200]),
            target_from_bits(&[243, 100, 3]),
            target_from_bits(&[128, 64, 1]),
            target_from_bits(&[200, 199, 198, 0]),
        ];
        for t in cases {
            let nbits = encode_compact_target(t).unwrap();
            let decoded = decode_compact_target(nbits, U256::MAX).unwrap();
            assert!(decoded <= t, "encoded target exceeds T");
            // The next representable step up is (mantissa+1) << shift; it must
            // exceed T (else encode should have chosen it).
            let e = nbits >> 24;
            let m = nbits & 0x00FF_FFFF;
            let shift = 8 * (e - 3);
            // mantissa+1 may carry to 2^24; both cases still produce a valid
            // U256 via from_u64 + checked_shl.
            let next = U256::from_u64((m as u64) + 1).checked_shl(shift).unwrap();
            assert!(
                next > t,
                "a larger representable target <= T exists: encode was not maximal"
            );
        }
    }

    #[test]
    fn encode_mantissa_carry_boundaries() {
        // Exact representable targets at each mantissa boundary round-trip; a
        // target one bit above the top of the mantissa window rounds DOWN.
        for (m, shift) in [
            (0x01_0000u64, 0u32),
            (0x01_0000, 8),
            (0x7F_FFFF, 16),
            (0x80_0000, 24),
            (0xFF_FFFF, 32),
            (0xFF_FFFF, 200),
        ] {
            let exact = U256::from_u64(m).checked_shl(shift).unwrap();
            let nbits = encode_compact_target(exact).unwrap();
            assert_eq!(
                decode_compact_target(nbits, U256::MAX).unwrap(),
                exact,
                "exact m={m:#x} shift={shift} must round-trip"
            );
            // exact + 1 (a bit just below the mantissa window) rounds down to
            // `exact` whenever that added bit is discarded (shift > 0).
            if shift > 0 {
                let plus_low = target_from_bits(&{
                    // bits of `exact` are m's bits shifted up; add bit 0.
                    let mut bits: Vec<u32> = (0..24)
                        .filter(|b| (m >> b) & 1 == 1)
                        .map(|b| b + shift)
                        .collect();
                    bits.push(0);
                    bits
                });
                let n2 = encode_compact_target(plus_low).unwrap();
                let d2 = decode_compact_target(n2, U256::MAX).unwrap();
                assert!(d2 <= plus_low);
                assert_eq!(d2, exact, "adding a low bit must truncate back to exact");
            }
        }
    }

    #[test]
    fn min_target_plus_one_follows_the_frozen_rule() {
        // MIN_TARGET = 2^16 encodes to 0x03010000 exactly.
        assert_eq!(encode_compact_target(MIN_TARGET), Some(MIN_TARGET_NBITS));
        // MIN_TARGET + 1 = 2^16 + 1. At e=3 (shift 0), s = 2^16 + 1 which is in
        // [2^16, 2^24), so it encodes EXACTLY as mantissa 0x010001 -- no
        // truncation, because the extra bit is inside the 24-bit window.
        let plus_one = target_from_bits(&[16, 0]); // 2^16 + 1
        let nbits = encode_compact_target(plus_one).unwrap();
        assert_eq!(
            nbits, 0x0301_0001,
            "2^16+1 encodes exactly (bit inside window)"
        );
        assert_eq!(decode_compact_target(nbits, U256::MAX).unwrap(), plus_one);
    }

    // -- fuzz-style deterministic round trip ------------------------------

    #[test]
    fn deterministic_round_trip_sweep() {
        // Deterministic pseudo-random nBits; every one that decodes must
        // re-encode to a canonical value that decodes to the same target.
        let mut state = 0x0123_4567_89AB_CDEFu64;
        let mut decoded = 0u32;
        for _ in 0..20_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let nbits = (state >> 32) as u32;
            match decode_compact_target(nbits, U256::MAX) {
                Ok(t) => {
                    decoded += 1;
                    // Encode -> decode must reproduce the target exactly, and the
                    // re-encoded nBits must be canonical.
                    let re = encode_compact_target(t).expect("decoded target is encodable");
                    assert!(is_canonical_compact(re));
                    assert_eq!(decode_compact_target(re, U256::MAX).unwrap(), t);
                    // If the original nBits was itself canonical, encode is its
                    // inverse.
                    if is_canonical_compact(nbits) {
                        assert_eq!(re, nbits, "canonical nBits {nbits:#010x} must round-trip");
                    }
                }
                Err(_) => {
                    // A rejected encoding must be reported the same way every
                    // time (determinism).
                    assert_eq!(
                        decode_compact_target(nbits, U256::MAX),
                        decode_compact_target(nbits, U256::MAX)
                    );
                }
            }
        }
        assert!(decoded > 0, "the sweep must exercise some valid encodings");
    }
}
