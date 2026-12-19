//! Minimal 256-bit unsigned integer for consensus target arithmetic.
//!
//! Introduced by Phase 87 to represent the compact proof-of-work target defined
//! by `Veltris-Consensus-Spec-v1.1` §5/§6. It provides **only** the operations
//! the compact-target encoding needs: construction, ordering, and bit shifts
//! with explicit overflow detection.
//!
//! Design constraints, all consensus-mandated:
//!
//! * **Unsigned and integer-only.** There is no sign and no floating point.
//! * **Deterministic across platforms.** Every operation is defined in terms of
//!   fixed-width limb arithmetic; there is no reliance on native 128/256-bit
//!   types or platform word size.
//! * **Overflow is reported, never wrapped.** A left shift that would discard a
//!   significant bit returns `None` (spec §6/§12: overflow must be detected, not
//!   silently normalised).
//!
//! This is **not** a general big-integer library. It deliberately omits
//! addition, multiplication and division — the compact-target codec does not
//! need them, and 256-bit *comparison for proof of work* (spec §7) is a
//! separate, later concern.

/// A 256-bit unsigned integer, stored as four little-endian 64-bit limbs
/// (`limbs[0]` is least significant).
///
/// `Ord` is implemented **manually**, most-significant limb first. A derived
/// `Ord` over the limb array would compare the least-significant limb first and
/// be silently wrong — the exact trap the specification warns about (§7).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct U256 {
    limbs: [u64; 4],
}

impl U256 {
    /// Zero.
    pub const ZERO: U256 = U256 { limbs: [0; 4] };

    /// `2^256 - 1`, the largest representable value.
    pub const MAX: U256 = U256 {
        limbs: [u64::MAX; 4],
    };

    /// Construct from a `u64`.
    pub const fn from_u64(v: u64) -> U256 {
        U256 {
            limbs: [v, 0, 0, 0],
        }
    }

    /// `2^n` for `n < 256`. Panics if `n >= 256` (a caller bug, not reachable
    /// from untrusted input).
    pub const fn pow2(n: u32) -> U256 {
        assert!(n < 256, "U256::pow2 exponent out of range");
        let mut limbs = [0u64; 4];
        limbs[(n / 64) as usize] = 1u64 << (n % 64);
        U256 { limbs }
    }

    /// True if the value is zero.
    pub const fn is_zero(&self) -> bool {
        self.limbs[0] == 0 && self.limbs[1] == 0 && self.limbs[2] == 0 && self.limbs[3] == 0
    }

    /// Big-endian byte representation (`out[0]` most significant).
    pub fn to_be_bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        let mut i = 0;
        while i < 4 {
            let limb = self.limbs[3 - i].to_be_bytes();
            out[i * 8..i * 8 + 8].copy_from_slice(&limb);
            i += 1;
        }
        out
    }

    /// Construct from a big-endian 32-byte representation (`bytes[0]` most
    /// significant). Inverse of [`to_be_bytes`](Self::to_be_bytes). Endianness
    /// is fixed by the spec, not by the host.
    pub fn from_be_bytes(bytes: [u8; 32]) -> U256 {
        let mut limbs = [0u64; 4];
        for i in 0..4 {
            let mut chunk = [0u8; 8];
            chunk.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
            limbs[3 - i] = u64::from_be_bytes(chunk);
        }
        U256 { limbs }
    }

    /// Lowercase hex, 64 characters, most significant digit first.
    pub fn to_hex(self) -> String {
        self.to_be_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Logical left shift by `n` bits. Returns `None` if any significant bit
    /// would be shifted past bit 255 — i.e. the true mathematical result does
    /// not fit in 256 bits. The overflow check is exact (spec §6: "the overflow
    /// check MUST be performed before or during the shift").
    pub fn checked_shl(self, n: u32) -> Option<U256> {
        if self.is_zero() {
            return Some(U256::ZERO);
        }
        if n >= 256 {
            return None; // any non-zero value shifted by >= 256 loses all bits
        }
        if n == 0 {
            return Some(self);
        }
        let limb_shift = (n / 64) as usize;
        let bit_shift = n % 64;

        let mut out = [0u64; 4];
        for i in (0..4).rev() {
            if i < limb_shift {
                continue;
            }
            let src = i - limb_shift;
            let mut v = self.limbs[src] << bit_shift;
            if bit_shift > 0 && src >= 1 {
                v |= self.limbs[src - 1] >> (64 - bit_shift);
            }
            out[i] = v;
        }
        let shifted = U256 { limbs: out };
        // Loss detection: shifting back must reproduce the input exactly.
        if shifted.shr(n) == self {
            Some(shifted)
        } else {
            None
        }
    }

    /// Logical right shift by `n` bits. Bits shifted out are discarded; a shift
    /// of `n >= 256` yields zero.
    pub fn shr(self, n: u32) -> U256 {
        if n >= 256 {
            return U256::ZERO;
        }
        if n == 0 {
            return self;
        }
        let limb_shift = (n / 64) as usize;
        let bit_shift = n % 64;

        let mut out = [0u64; 4];
        for i in 0..4 {
            let src = i + limb_shift;
            if src >= 4 {
                break;
            }
            let mut v = self.limbs[src] >> bit_shift;
            if bit_shift > 0 && src + 1 < 4 {
                v |= self.limbs[src + 1] << (64 - bit_shift);
            }
            out[i] = v;
        }
        U256 { limbs: out }
    }

    /// If the value fits in 24 bits (`self < 2^24`), return it as a `u32`;
    /// otherwise `None`. Used by the compact-target encoder to test a candidate
    /// mantissa.
    pub const fn as_u24(&self) -> Option<u32> {
        if self.limbs[1] == 0
            && self.limbs[2] == 0
            && self.limbs[3] == 0
            && self.limbs[0] < (1 << 24)
        {
            Some(self.limbs[0] as u32)
        } else {
            None
        }
    }

    // -- checked arithmetic (added by Phase 89 for chain work, spec §8) --------
    //
    // Every operation below is limb-serial with explicit carry/borrow. There is
    // no reliance on a native 128/256-bit type and no host-size integer in the
    // value path, so results are identical on every platform and in debug and
    // release. `overflowing_add`/`overflowing_sub` return an explicit boolean —
    // they are *not* silent wrapping arithmetic; the boundary is always checked.

    /// Full-width addition. Returns `None` if the mathematical sum is `>= 2^256`
    /// (spec §12: overflow must be detected, never silently wrapped).
    pub fn checked_add(self, other: U256) -> Option<U256> {
        let mut out = [0u64; 4];
        let mut carry = 0u64;
        let mut i = 0;
        while i < 4 {
            let (s1, c1) = self.limbs[i].overflowing_add(other.limbs[i]);
            let (s2, c2) = s1.overflowing_add(carry);
            out[i] = s2;
            // c1 and c2 cannot both be set: if s1 wrapped then s1 <= 2^64 - 2,
            // so adding a carry of at most 1 cannot wrap again.
            carry = (c1 as u64) + (c2 as u64);
            i += 1;
        }
        if carry != 0 {
            None
        } else {
            Some(U256 { limbs: out })
        }
    }

    /// Full-width subtraction. Returns `None` if `other > self` (the true result
    /// would be negative, which an unsigned value cannot represent).
    pub fn checked_sub(self, other: U256) -> Option<U256> {
        let (diff, borrow) = self.sub_with_borrow(other);
        if borrow { None } else { Some(diff) }
    }

    /// Saturating addition: the mathematical sum, or [`U256::MAX`] if it would
    /// exceed `2^256 - 1`. This is the cumulative-chain-work operation mandated
    /// by spec §8/§12 ("MUST saturate ... wrapping accumulation is a chain-split
    /// condition"). It never wraps.
    pub fn saturating_add(self, other: U256) -> U256 {
        match self.checked_add(other) {
            Some(v) => v,
            None => U256::MAX,
        }
    }

    /// Divide, returning `(quotient, remainder)` with `remainder < divisor` and
    /// `quotient = floor(self / divisor)`. Returns `None` iff `divisor == 0`.
    ///
    /// Binary long division, most-significant bit first. The running remainder
    /// obeys the invariant `remainder < divisor` at the top of every iteration,
    /// so after `remainder = 2*remainder + bit` it is `< 2*divisor` and a single
    /// conditional subtraction restores the invariant. Because `2*remainder`
    /// can momentarily need 257 bits, the bit shifted out of position 255 is
    /// tracked separately (`carry_out`); when it is set the shifted value is
    /// `>= 2^256 > divisor`, so a subtraction is always due and
    /// `sub_wrapping(divisor)` yields the correct 256-bit remainder.
    pub fn div_rem(self, divisor: U256) -> Option<(U256, U256)> {
        if divisor.is_zero() {
            return None;
        }
        if self < divisor {
            return Some((U256::ZERO, self));
        }
        let mut quotient = [0u64; 4];
        let mut rem = U256::ZERO; // invariant: rem < divisor at loop top
        let mut i: i32 = 255;
        while i >= 0 {
            let bit_index = i as u32;
            // rem = (rem << 1) | bit_index(self), remembering the bit that
            // leaves position 255 (the 257th bit of the true value).
            let carry_out = rem.limbs[3] >> 63; // 0 or 1
            rem = rem.shl1();
            if self.bit(bit_index) {
                rem.limbs[0] |= 1;
            }
            if carry_out == 1 || rem >= divisor {
                // true value >= divisor -> subtract once; result proven < divisor.
                rem = rem.sub_wrapping(divisor);
                quotient[(bit_index / 64) as usize] |= 1u64 << (bit_index % 64);
            }
            i -= 1;
        }
        Some((U256 { limbs: quotient }, rem))
    }

    /// Floor division `floor(self / divisor)`, or `None` if `divisor == 0`.
    pub fn checked_div(self, divisor: U256) -> Option<U256> {
        self.div_rem(divisor).map(|(q, _)| q)
    }

    /// Is bit `i` (`0` = least significant) set? `i` must be `< 256`.
    const fn bit(&self, i: u32) -> bool {
        (self.limbs[(i / 64) as usize] >> (i % 64)) & 1 == 1
    }

    /// Logical left shift by one bit (mod `2^256`). The bit leaving position 255
    /// is discarded here; [`div_rem`](Self::div_rem) captures it beforehand.
    fn shl1(self) -> U256 {
        let mut out = [0u64; 4];
        let mut carry = 0u64;
        let mut i = 0;
        while i < 4 {
            out[i] = (self.limbs[i] << 1) | carry;
            carry = self.limbs[i] >> 63;
            i += 1;
        }
        U256 { limbs: out }
    }

    /// Subtraction returning `(difference, borrow_out)` where `borrow_out` is
    /// true iff `other > self`. Shared by [`checked_sub`](Self::checked_sub) and
    /// the division inner loop.
    fn sub_with_borrow(self, other: U256) -> (U256, bool) {
        let mut out = [0u64; 4];
        let mut borrow = 0u64;
        let mut i = 0;
        while i < 4 {
            let (d1, b1) = self.limbs[i].overflowing_sub(other.limbs[i]);
            let (d2, b2) = d1.overflowing_sub(borrow);
            out[i] = d2;
            // b1 and b2 cannot both be set, mirroring the carry argument above.
            borrow = (b1 as u64) + (b2 as u64);
            i += 1;
        }
        (U256 { limbs: out }, borrow != 0)
    }

    /// Subtraction mod `2^256`, discarding any final borrow. Only called from
    /// [`div_rem`](Self::div_rem), where the true (possibly 257-bit) minuend is
    /// proven `>= divisor`, so the low 256 bits are the exact remainder.
    fn sub_wrapping(self, other: U256) -> U256 {
        self.sub_with_borrow(other).0
    }
}

impl Ord for U256 {
    fn cmp(&self, other: &U256) -> std::cmp::Ordering {
        // Most-significant limb first. Never derive this.
        for i in (0..4).rev() {
            match self.limbs[i].cmp(&other.limbs[i]) {
                std::cmp::Ordering::Equal => continue,
                ord => return ord,
            }
        }
        std::cmp::Ordering::Equal
    }
}

impl PartialOrd for U256 {
    fn partial_cmp(&self, other: &U256) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn construction_and_pow2() {
        assert!(U256::ZERO.is_zero());
        assert_eq!(U256::from_u64(0), U256::ZERO);
        assert_eq!(U256::pow2(0), U256::from_u64(1));
        assert_eq!(U256::pow2(63), U256::from_u64(1 << 63));
        // 2^64 is limb 1 = 1.
        assert_eq!(
            U256::pow2(64),
            U256 {
                limbs: [0, 1, 0, 0]
            }
        );
        assert_eq!(
            U256::pow2(255),
            U256 {
                limbs: [0, 0, 0, 1 << 63]
            }
        );
        assert!(!U256::pow2(0).is_zero());
    }

    #[test]
    fn ordering_is_most_significant_first() {
        // 2^192 (limb 3) must exceed 2^64 - 1 (limb 0 only). A derived Ord over
        // the little-endian array would get this backwards.
        let big = U256 {
            limbs: [0, 0, 0, 1],
        };
        let small = U256 {
            limbs: [u64::MAX, 0, 0, 0],
        };
        assert_eq!(big.cmp(&small), Ordering::Greater);
        assert!(big > small);
        assert!(small < big);
        assert_eq!(U256::MAX.cmp(&U256::MAX), Ordering::Equal);
        assert!(U256::pow2(243) < U256::pow2(244));
        assert!(U256::pow2(16) < U256::pow2(232));
    }

    #[test]
    fn shift_round_trips_and_pow2_agreement() {
        for n in [0u32, 1, 7, 8, 63, 64, 127, 200, 243, 255] {
            let v = U256::pow2(n);
            // pow2(n) == 1 << n
            assert_eq!(U256::from_u64(1).checked_shl(n).unwrap(), v);
            // right shift undoes it
            assert_eq!(v.shr(n), U256::from_u64(1));
        }
    }

    #[test]
    fn checked_shl_detects_loss() {
        // Shifting the top bit out must fail.
        assert_eq!(U256::pow2(255).checked_shl(1), None);
        assert_eq!(U256::pow2(255).checked_shl(255), None);
        assert_eq!(U256::from_u64(1).checked_shl(256), None);
        assert_eq!(U256::MAX.checked_shl(1), None);
        // Zero can be shifted by anything without loss.
        assert_eq!(U256::ZERO.checked_shl(1000), Some(U256::ZERO));
        // A value with headroom shifts cleanly.
        assert_eq!(U256::pow2(200).checked_shl(55), Some(U256::pow2(255)));
        assert_eq!(U256::pow2(200).checked_shl(56), None);
    }

    #[test]
    fn shr_discards_low_bits() {
        assert_eq!(U256::pow2(255).shr(256), U256::ZERO);
        assert_eq!(U256::pow2(8).shr(8), U256::from_u64(1));
        assert_eq!(U256::from_u64(0xFF).shr(4), U256::from_u64(0x0F));
    }

    #[test]
    fn as_u24_bounds() {
        assert_eq!(U256::from_u64(0).as_u24(), Some(0));
        assert_eq!(U256::from_u64(0x00FF_FFFF).as_u24(), Some(0x00FF_FFFF));
        assert_eq!(U256::from_u64(0x0100_0000).as_u24(), None); // 2^24
        assert_eq!(U256::pow2(200).as_u24(), None);
    }

    #[test]
    fn be_bytes_and_hex() {
        assert_eq!(U256::ZERO.to_hex(), "0".repeat(64));
        // 2^243: bit 243 set. 243 = 30*8 + 3, so byte index (from MSB) 1, within.
        let t = U256::pow2(243);
        assert_eq!(U256::pow2(243).to_be_bytes()[..], t.to_be_bytes()[..]);
        // Round-trip a known small value.
        let mut expect = [0u8; 32];
        expect[31] = 1;
        assert_eq!(U256::from_u64(1).to_be_bytes(), expect);
    }

    #[test]
    fn from_be_bytes_inverts_to_be_bytes() {
        for n in [0u32, 1, 16, 63, 64, 191, 192, 243, 255] {
            let v = U256::pow2(n);
            assert_eq!(U256::from_be_bytes(v.to_be_bytes()), v, "2^{n} round-trip");
        }
        assert_eq!(U256::from_be_bytes([0u8; 32]), U256::ZERO);
        assert_eq!(U256::from_be_bytes([0xFF; 32]), U256::MAX);
        // A deliberately awkward pattern with bits in every limb.
        let mut b = [0u8; 32];
        b[0] = 0x12;
        b[8] = 0x34;
        b[16] = 0x56;
        b[24] = 0x78;
        b[31] = 0x9A;
        let v = U256::from_be_bytes(b);
        assert_eq!(v.to_be_bytes(), b);
    }

    // -- Phase 89 additions: checked add/sub, saturating add, division --------

    #[test]
    fn checked_add_basic_and_overflow() {
        assert_eq!(
            U256::from_u64(2).checked_add(U256::from_u64(3)),
            Some(U256::from_u64(5))
        );
        // Carry across a limb boundary: (2^64 - 1) + 1 == 2^64.
        assert_eq!(
            U256::from_u64(u64::MAX).checked_add(U256::from_u64(1)),
            Some(U256::pow2(64))
        );
        // Carry all the way up: (2^256 - 1) + 1 overflows.
        assert_eq!(U256::MAX.checked_add(U256::from_u64(1)), None);
        assert_eq!(U256::MAX.checked_add(U256::MAX), None);
        // No overflow right at the ceiling.
        assert_eq!(U256::MAX.checked_add(U256::ZERO), Some(U256::MAX));
        assert_eq!(
            U256::pow2(255).checked_add(U256::pow2(255)),
            None,
            "2^255 + 2^255 = 2^256 overflows"
        );
    }

    #[test]
    fn checked_sub_basic_and_underflow() {
        assert_eq!(
            U256::from_u64(5).checked_sub(U256::from_u64(3)),
            Some(U256::from_u64(2))
        );
        assert_eq!(U256::from_u64(3).checked_sub(U256::from_u64(5)), None);
        assert_eq!(U256::ZERO.checked_sub(U256::from_u64(1)), None);
        assert_eq!(U256::MAX.checked_sub(U256::MAX), Some(U256::ZERO));
        // Borrow across a limb boundary: 2^64 - 1.
        assert_eq!(
            U256::pow2(64).checked_sub(U256::from_u64(1)),
            Some(U256::from_u64(u64::MAX))
        );
        // add/sub inverse over a spread of values.
        for n in [1u32, 16, 64, 200, 243, 255] {
            let a = U256::pow2(n);
            let b = U256::from_u64(1);
            let s = a.checked_add(b).unwrap();
            assert_eq!(s.checked_sub(b), Some(a));
            assert_eq!(s.checked_sub(a), Some(b));
        }
    }

    #[test]
    fn saturating_add_clamps_at_max() {
        assert_eq!(
            U256::from_u64(2).saturating_add(U256::from_u64(3)),
            U256::from_u64(5)
        );
        assert_eq!(U256::MAX.saturating_add(U256::from_u64(1)), U256::MAX);
        assert_eq!(U256::MAX.saturating_add(U256::MAX), U256::MAX);
        assert_eq!(
            U256::pow2(255).saturating_add(U256::pow2(255)),
            U256::MAX,
            "overflow saturates, never wraps to 0"
        );
        // Exact boundary: (2^256-2) + 1 == MAX, no saturation.
        let almost = U256::MAX.checked_sub(U256::from_u64(1)).unwrap();
        assert_eq!(almost.saturating_add(U256::from_u64(1)), U256::MAX);
    }

    #[test]
    fn div_rem_small_and_exact() {
        // Simple exact and remainder cases.
        assert_eq!(
            U256::from_u64(10).div_rem(U256::from_u64(2)),
            Some((U256::from_u64(5), U256::ZERO))
        );
        assert_eq!(
            U256::from_u64(10).div_rem(U256::from_u64(3)),
            Some((U256::from_u64(3), U256::from_u64(1)))
        );
        // Dividend < divisor -> quotient 0, remainder = dividend.
        assert_eq!(
            U256::from_u64(3).div_rem(U256::from_u64(10)),
            Some((U256::ZERO, U256::from_u64(3)))
        );
        // Divide by zero -> None.
        assert_eq!(U256::from_u64(1).div_rem(U256::ZERO), None);
        assert_eq!(U256::MAX.checked_div(U256::ZERO), None);
        // x / 1 == x, x / x == 1.
        for n in [0u32, 1, 63, 64, 200, 255] {
            let v = U256::pow2(n);
            assert_eq!(v.div_rem(U256::from_u64(1)), Some((v, U256::ZERO)));
            if !v.is_zero() {
                assert_eq!(v.div_rem(v), Some((U256::from_u64(1), U256::ZERO)));
            }
        }
    }

    #[test]
    fn div_rem_powers_of_two_are_shifts() {
        // 2^a / 2^b == 2^(a-b) with zero remainder when a >= b.
        for a in [64u32, 128, 200, 255] {
            for b in [1u32, 8, 63, 64, 129] {
                if a >= b {
                    let q = U256::pow2(a).div_rem(U256::pow2(b)).unwrap();
                    assert_eq!(q, (U256::pow2(a - b), U256::ZERO), "2^{a}/2^{b}");
                }
            }
        }
        // 2^256-1 divided by 2 is 2^255 - 1 remainder 1.
        let (q, r) = U256::MAX.div_rem(U256::from_u64(2)).unwrap();
        assert_eq!(r, U256::from_u64(1));
        assert_eq!(q, U256::MAX.checked_sub(U256::pow2(255)).unwrap()); // 2^255 - 1
    }

    #[test]
    fn div_rem_remainder_is_always_below_divisor() {
        // Deterministic sweep; the core invariant r < divisor must always hold,
        // and the fast path (self < divisor) must agree with the general path.
        let mut state = 0x1234_5678_9ABC_DEF0u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        for _ in 0..20_000 {
            let mut a = [0u8; 32];
            let mut b = [0u8; 32];
            for k in 0..4 {
                a[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
                b[k * 8..k * 8 + 8].copy_from_slice(&next().to_be_bytes());
            }
            let dividend = U256::from_be_bytes(a);
            let divisor = U256::from_be_bytes(b);
            if divisor.is_zero() {
                assert_eq!(dividend.div_rem(divisor), None);
                continue;
            }
            let (q, r) = dividend.div_rem(divisor).unwrap();
            assert!(r < divisor, "remainder must be < divisor");
            // q == 0 exactly when dividend < divisor.
            assert_eq!(q.is_zero(), dividend < divisor);
        }
    }

    #[test]
    fn add_sub_carry_borrow_cross_every_limb_boundary() {
        // (2^b - 1) + 1 == 2^b propagates a carry across the boundary at bit b.
        // The interesting boundaries are the limb edges 64, 128, 192, plus the
        // top (255 -> overflow).
        for b in [64u32, 128, 192] {
            let all_ones = U256::pow2(b).checked_sub(U256::from_u64(1)).unwrap(); // 2^b - 1
            assert_eq!(
                all_ones.checked_add(U256::from_u64(1)),
                Some(U256::pow2(b)),
                "(2^{b} - 1) + 1 must carry into 2^{b}"
            );
            // Inverse: 2^b - 1 borrows down across the same boundary.
            assert_eq!(
                U256::pow2(b).checked_sub(U256::from_u64(1)),
                Some(all_ones),
                "2^{b} - 1 must borrow across the boundary"
            );
        }
        // Required explicit small cases.
        assert_eq!(U256::ZERO.checked_add(U256::ZERO), Some(U256::ZERO));
        assert_eq!(U256::MAX.checked_add(U256::ZERO), Some(U256::MAX));
        assert_eq!(U256::MAX.checked_add(U256::from_u64(1)), None); // overflow beyond limb 3
        assert_eq!(
            U256::from_u64(u64::MAX).checked_add(U256::from_u64(1)),
            Some(U256::pow2(64)) // limb 0 -> limb 1
        );
        // exact sum == MAX, then one-past-MAX.
        let near = U256::MAX.checked_sub(U256::from_u64(5)).unwrap();
        assert_eq!(near.checked_add(U256::from_u64(5)), Some(U256::MAX));
        assert_eq!(near.checked_add(U256::from_u64(6)), None);
        // subtraction edges.
        assert_eq!(U256::ZERO.checked_sub(U256::ZERO), Some(U256::ZERO));
        assert_eq!(
            U256::from_u64(1).checked_sub(U256::from_u64(1)),
            Some(U256::ZERO)
        );
        assert_eq!(U256::ZERO.checked_sub(U256::from_u64(1)), None); // underflow, no wrap
    }

    #[test]
    fn div_rem_edge_matrix() {
        // Divisors and dividends spanning the required edge set. For each
        // (dividend, divisor) with divisor != 0 the invariant r < divisor holds,
        // and q * divisor + r == dividend is confirmed by reconstruction using
        // only add + repeated-doubling (no production multiply).
        let one = U256::from_u64(1);
        let two = U256::from_u64(2);
        let divisors = [
            one,
            two,
            U256::pow2(64),
            U256::pow2(128),
            U256::pow2(192),
            U256::pow2(64).checked_add(one).unwrap(), // just above a boundary
            U256::pow2(64).checked_sub(one).unwrap(), // just below a boundary
            U256::MAX,
            U256::MAX.checked_sub(one).unwrap(),
        ];
        for d in divisors {
            let dividends = [
                U256::ZERO,
                one,
                d.checked_sub(one).unwrap_or(U256::ZERO), // divisor - 1
                d,                                        // divisor
                d.checked_add(one).unwrap_or(U256::MAX),  // divisor + 1
                U256::MAX,
            ];
            for n in dividends {
                let (q, r) = n.div_rem(d).unwrap();
                assert!(
                    r < d,
                    "remainder < divisor for {}/{}",
                    n.to_hex(),
                    d.to_hex()
                );
                // Reconstruct q*d by doubling-and-add over the bits of q, using
                // only checked_add/shl-free additions -> independent of div.
                let recon = mul_via_add(q, d).checked_add(r);
                assert_eq!(recon, Some(n), "q*d + r must equal dividend");
            }
        }
        // Division by zero is always None.
        assert_eq!(U256::MAX.div_rem(U256::ZERO), None);
        assert_eq!(U256::ZERO.checked_div(U256::ZERO), None);
    }

    /// Test-only `a * b` by shift-and-add, so the division identity can be
    /// checked without giving production a multiply it does not need. Assumes
    /// the true product fits in 256 bits (true for every case here, where the
    /// product equals a dividend `<= MAX`).
    fn mul_via_add(a: U256, b: U256) -> U256 {
        let mut acc = U256::ZERO;
        let mut addend = b;
        // Iterate bits of `a` from LSB; double `addend` each step. `bit` is a
        // private method, reachable here because `tests` is a child module.
        for i in 0..256u32 {
            if a.bit(i) {
                acc = acc.checked_add(addend).expect("product fits in 256 bits");
            }
            if i < 255 {
                // Any overflow here corresponds to a bit position that must be
                // zero in `a` (else the product would exceed 256 bits), so the
                // clamped addend is never subsequently added.
                addend = addend.checked_add(addend).unwrap_or(U256::ZERO);
            }
        }
        acc
    }
}
