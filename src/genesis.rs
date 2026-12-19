//! Frozen genesis framework (`docs/consensus/Genesis-Definition-v1.md`,
//! PRE-LAUNCH FROZEN).
//!
//! This module implements the genesis **construction framework** only. Every
//! construction rule is frozen; the two launch-time values — `timestamp` and
//! `nonce` — are represented as explicit [`Placeholder`]s and are **never**
//! silently defaulted to zero. This module does not choose those values, does
//! not search for a nonce, does not compute or claim "the" canonical genesis
//! hash, and is not wired into block validation.
//!
//! The proof-of-work uses the frozen **header-only preimage** (§7): the seed is
//! `BLAKE3(network_magic_le32 ‖ canonical_92-byte_header)`, fed to the
//! VeltrisHash memory-hard core ([`crate::veltrishash::veltris_hash_from_seed`]).
//! The 32-byte digest is the block identity, interpreted big-endian as a
//! [`U256`] (Phase 88) and valid iff `digest <= decode(nbits) = 2^243`.

use crate::compact_target::MIN_TARGET;
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::pow_compare::{digest_to_u256, hash_meets_target};
use crate::u256::U256;
use crate::veltrishash::{DEFAULT_ITERATIONS, DEFAULT_SCRATCHPAD_BYTES, VeltrisHashParams};

// -- frozen consensus constants (single canonical location) -----------------

/// Genesis height (spec §15).
pub const GENESIS_HEIGHT: u64 = 0;
/// Genesis previous-hash: 32 zero bytes (§6).
pub const GENESIS_PREV_HASH: [u8; 32] = [0u8; 32];
/// Genesis merkle root: 32 zero bytes — a literal frozen empty-set constant, not
/// the output of any empty-tree routine (§5).
pub const GENESIS_MERKLE_ROOT: [u8; 32] = [0u8; 32];
/// Genesis compact target `nBits` (G-01, spec §15).
pub const GENESIS_NBITS: u32 = 0x1F08_0000;
/// Mainnet network magic ("VLTM"), the PoW domain separator (§7, §11).
pub const MAINNET_MAGIC: u32 = 0x564C_544D;

/// Genesis target = `decode(GENESIS_NBITS)` = `2^243` (§8).
pub const GENESIS_TARGET: U256 = U256::pow2(243);
/// Proof-of-work limit. **Permanently identical to the genesis target** by
/// definition (spec §15: no block may ever be easier than genesis).
pub const POW_LIMIT: U256 = U256::pow2(243);
/// Minimum canonical target, `2^16`. Re-exported from the canonical location
/// [`crate::compact_target::MIN_TARGET`] so it is not duplicated.
pub const GENESIS_MIN_TARGET: U256 = MIN_TARGET;

/// Mainnet VeltrisHash parameters: 16 MiB scratchpad, `2^19` iterations (§7).
pub fn mainnet_pow_params() -> VeltrisHashParams {
    VeltrisHashParams::new(DEFAULT_SCRATCHPAD_BYTES, DEFAULT_ITERATIONS)
}

// -- launch placeholder -----------------------------------------------------

/// A value fixed only at public launch by the frozen procedure (§9–§10). It is
/// explicitly `Unset` until then; a genesis cannot be built while either the
/// timestamp or the nonce is `Unset`. This exists so the two launch values are
/// never confused with a real `0`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Placeholder<T> {
    /// Not yet chosen at launch.
    Unset,
    /// Fixed at launch.
    Set(T),
}

impl<T: Copy> Placeholder<T> {
    /// The value, if it has been set.
    pub fn get(self) -> Option<T> {
        match self {
            Placeholder::Set(v) => Some(v),
            Placeholder::Unset => None,
        }
    }

    /// Is this value still an unset launch blank?
    pub fn is_unset(self) -> bool {
        matches!(self, Placeholder::Unset)
    }
}

// -- immutable genesis descriptor -------------------------------------------

/// The frozen genesis fields, plus the two launch-time [`Placeholder`]s. All
/// non-placeholder fields are frozen constants; [`GenesisDescriptor::mainnet`]
/// is the single source and is deterministic.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GenesisDescriptor {
    /// Frozen: 0.
    pub height: u64,
    /// Frozen: 32 zero bytes.
    pub prev_hash: [u8; 32],
    /// Frozen: 32 zero bytes (literal empty-set constant).
    pub merkle_root: [u8; 32],
    /// Frozen: `0x1F080000`.
    pub nbits: u32,
    /// Frozen: `2^243`.
    pub target: U256,
    /// Frozen: `2^243` (= target).
    pub pow_limit: U256,
    /// Frozen: `2^16`.
    pub min_target: U256,
    /// Frozen: mainnet magic (PoW domain separator).
    pub network_magic: u32,
    /// Launch blank (§9): unset until public launch.
    pub timestamp: Placeholder<u64>,
    /// Launch blank (§10): unset until the nonce search.
    pub nonce: Placeholder<u64>,
}

impl GenesisDescriptor {
    /// The immutable mainnet genesis descriptor, with both launch values unset.
    pub const fn mainnet() -> GenesisDescriptor {
        GenesisDescriptor {
            height: GENESIS_HEIGHT,
            prev_hash: GENESIS_PREV_HASH,
            merkle_root: GENESIS_MERKLE_ROOT,
            nbits: GENESIS_NBITS,
            target: GENESIS_TARGET,
            pow_limit: POW_LIMIT,
            min_target: GENESIS_MIN_TARGET,
            network_magic: MAINNET_MAGIC,
            timestamp: Placeholder::Unset,
            nonce: Placeholder::Unset,
        }
    }
}

// -- builder ----------------------------------------------------------------

/// Why a genesis cannot be built yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GenesisError {
    /// `timestamp` is an unset launch blank (§9).
    TimestampUnset,
    /// `nonce` is an unset launch blank (§10).
    NonceUnset,
}

impl core::fmt::Display for GenesisError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GenesisError::TimestampUnset => write!(f, "genesis timestamp is unset (launch blank)"),
            GenesisError::NonceUnset => write!(f, "genesis nonce is unset (launch blank)"),
        }
    }
}

impl std::error::Error for GenesisError {}

/// A fully constructed genesis, for a given launch timestamp and nonce.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BuiltGenesis {
    /// The canonical header.
    pub header: CanonicalHeader,
    /// The serialized 92-byte header.
    pub serialized: [u8; HEADER_LEN],
    /// The VeltrisHash digest (block identity), internal byte order.
    pub digest: [u8; 32],
    /// The digest interpreted big-endian as a [`U256`] (Phase 88).
    pub digest_be256: U256,
    /// The decoded target (`2^243`).
    pub target: U256,
    /// Whether `digest_be256 <= target` — i.e. the proof of work is satisfied.
    pub valid: bool,
}

/// Build the mainnet genesis for the given launch `timestamp` and `nonce`. This
/// is a **single deterministic construction** — it does not search, iterate, or
/// choose values; the caller supplies the two launch values. (Tests exercise it
/// with arbitrary values; the real launch values are fixed by §9–§10 later.)
pub fn build_launch_genesis(timestamp: u64, nonce: u64) -> BuiltGenesis {
    let header = CanonicalHeader {
        height: GENESIS_HEIGHT,
        prev_hash: GENESIS_PREV_HASH,
        merkle_root: GENESIS_MERKLE_ROOT,
        timestamp,
        nbits: GENESIS_NBITS,
        nonce,
    };
    let serialized = header.serialize();

    // Frozen header-only PoW preimage (§7): seed = BLAKE3(magic_le ‖ header).
    let mut preimage = [0u8; 4 + HEADER_LEN];
    preimage[0..4].copy_from_slice(&MAINNET_MAGIC.to_le_bytes());
    preimage[4..].copy_from_slice(&serialized);
    let seed = *blake3::hash(&preimage).as_bytes();

    let digest = crate::veltrishash::veltris_hash_from_seed(&seed, &mainnet_pow_params());
    let digest_be256 = digest_to_u256(&digest);
    let target = GENESIS_TARGET;
    let valid = hash_meets_target(&digest, target);

    BuiltGenesis {
        header,
        serialized,
        digest,
        digest_be256,
        target,
        valid,
    }
}

/// Build the genesis from a descriptor, requiring both launch values to be set.
/// Returns a typed [`GenesisError`] (never panics) if either is still `Unset`.
pub fn build_from_descriptor(d: &GenesisDescriptor) -> Result<BuiltGenesis, GenesisError> {
    let timestamp = match d.timestamp {
        Placeholder::Set(t) => t,
        Placeholder::Unset => return Err(GenesisError::TimestampUnset),
    };
    let nonce = match d.nonce {
        Placeholder::Set(n) => n,
        Placeholder::Unset => return Err(GenesisError::NonceUnset),
    };
    Ok(build_launch_genesis(timestamp, nonce))
}

/// The frozen header-only PoW preimage bytes (`magic_le ‖ header`) for a given
/// header serialization. Exposed so the launch search record and independent
/// verifiers can reproduce the exact PoW input.
pub fn pow_preimage(serialized_header: &[u8; HEADER_LEN]) -> [u8; 4 + HEADER_LEN] {
    let mut preimage = [0u8; 4 + HEADER_LEN];
    preimage[0..4].copy_from_slice(&MAINNET_MAGIC.to_le_bytes());
    preimage[4..].copy_from_slice(serialized_header);
    preimage
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact_target::decode_compact_target;

    // -- constants ---------------------------------------------------------

    #[test]
    fn genesis_nbits_decodes_to_2_243() {
        // Verified via the Phase 87 decoder.
        let t = decode_compact_target(GENESIS_NBITS, POW_LIMIT).unwrap();
        assert_eq!(t, U256::pow2(243));
        assert_eq!(GENESIS_TARGET, U256::pow2(243));
    }

    #[test]
    fn pow_limit_equals_genesis_target() {
        assert_eq!(POW_LIMIT, GENESIS_TARGET);
        assert_eq!(POW_LIMIT, U256::pow2(243));
    }

    #[test]
    fn min_target_is_2_16_and_not_duplicated() {
        assert_eq!(GENESIS_MIN_TARGET, U256::pow2(16));
        assert_eq!(GENESIS_MIN_TARGET, MIN_TARGET); // same canonical constant
    }

    #[test]
    fn mainnet_magic_bytes() {
        assert_eq!(MAINNET_MAGIC, 0x564C_544D);
        assert_eq!(MAINNET_MAGIC.to_le_bytes(), [0x4D, 0x54, 0x4C, 0x56]);
    }

    // -- descriptor immutability ------------------------------------------

    #[test]
    fn descriptor_is_deterministic_and_frozen() {
        let a = GenesisDescriptor::mainnet();
        let b = GenesisDescriptor::mainnet();
        assert_eq!(a, b, "mainnet descriptor is deterministic");
        assert_eq!(a.height, 0);
        assert_eq!(a.prev_hash, [0u8; 32]);
        assert_eq!(a.merkle_root, [0u8; 32]);
        assert_eq!(a.nbits, 0x1F08_0000);
        assert_eq!(a.target, U256::pow2(243));
        assert_eq!(a.pow_limit, U256::pow2(243));
        assert_eq!(a.min_target, U256::pow2(16));
        assert_eq!(a.network_magic, 0x564C_544D);
        // Launch values are explicit placeholders, never a silent zero.
        assert!(a.timestamp.is_unset());
        assert!(a.nonce.is_unset());
        assert_eq!(a.timestamp.get(), None);
        assert_eq!(a.nonce.get(), None);
    }

    // -- placeholder errors (no panic) ------------------------------------

    #[test]
    fn build_from_descriptor_errors_on_unset() {
        let d = GenesisDescriptor::mainnet();
        assert_eq!(build_from_descriptor(&d), Err(GenesisError::TimestampUnset));

        let mut d2 = GenesisDescriptor::mainnet();
        d2.timestamp = Placeholder::Set(1_700_000_000);
        // Timestamp set, nonce still unset.
        assert_eq!(build_from_descriptor(&d2), Err(GenesisError::NonceUnset));
    }

    #[test]
    fn build_from_descriptor_succeeds_when_both_set() {
        let mut d = GenesisDescriptor::mainnet();
        d.timestamp = Placeholder::Set(1_700_000_000);
        d.nonce = Placeholder::Set(42);
        let built = build_from_descriptor(&d).expect("both set");
        // Same as the direct builder for the same values.
        let direct = build_launch_genesis(1_700_000_000, 42);
        assert_eq!(built.digest, direct.digest);
        assert_eq!(built.serialized, direct.serialized);
    }

    // -- builder determinism & structure ----------------------------------

    #[test]
    fn builder_is_deterministic() {
        // Arbitrary NON-launch test values; equal calls must be byte-identical.
        let a = build_launch_genesis(1_234_567_890, 7);
        let b = build_launch_genesis(1_234_567_890, 7);
        assert_eq!(a.digest, b.digest);
        assert_eq!(a.serialized, b.serialized);
        assert_eq!(a.digest_be256, b.digest_be256);
        assert_eq!(a.valid, b.valid);
    }

    #[test]
    fn builder_fixed_fields_and_digest_interpretation() {
        let g = build_launch_genesis(1_000, 2_000);
        assert_eq!(g.header.height, 0);
        assert_eq!(g.header.prev_hash, [0u8; 32]);
        assert_eq!(g.header.merkle_root, [0u8; 32]);
        assert_eq!(g.header.nbits, 0x1F08_0000);
        assert_eq!(g.header.timestamp, 1_000);
        assert_eq!(g.header.nonce, 2_000);
        assert_eq!(g.serialized.len(), 92);
        assert_eq!(g.target, U256::pow2(243));
        // digest_be256 is the big-endian reading of the digest bytes.
        assert_eq!(g.digest_be256, digest_to_u256(&g.digest));
        // validity is exactly the target comparison.
        assert_eq!(g.valid, g.digest_be256 <= g.target);
        // The preimage begins with the mainnet magic LE bytes.
        let pre = pow_preimage(&g.serialized);
        assert_eq!(&pre[0..4], &[0x4D, 0x54, 0x4C, 0x56]);
        assert_eq!(&pre[4..], &g.serialized);
    }

    #[test]
    fn different_launch_values_change_the_digest() {
        // Changing the nonce (or timestamp) changes the committed header, hence
        // the seed, hence the digest — the header-only preimage commits both.
        let a = build_launch_genesis(1_000, 1);
        let b = build_launch_genesis(1_000, 2);
        let c = build_launch_genesis(2_000, 1);
        assert_ne!(a.digest, b.digest, "nonce is committed");
        assert_ne!(a.digest, c.digest, "timestamp is committed");
    }
}
