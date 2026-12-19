//! Phase 93 — consensus freeze lock.
//!
//! A single regression guard that pins **every frozen consensus constant** and
//! the relationships between them (`Veltris-Consensus-Spec-v1.1` §5–§16 and
//! `docs/consensus/Genesis-Definition-v1.md`). If any frozen value is ever
//! changed, exactly one of these assertions fails — this file is the canonical
//! tripwire for accidental drift after the freeze.
//!
//! It adds no behaviour: it only reads the public constants/API and asserts the
//! values recorded in `docs/consensus/Consensus-Freeze-Report.md`. It does not
//! resolve, choose, or compute the launch-time genesis values.

use veltris::asert::{HALF_LIFE, TARGET_SPACING};
use veltris::block_validation::{Anchor, ConsensusParams};
use veltris::compact_target::{
    MIN_TARGET, MIN_TARGET_NBITS, decode_compact_target, encode_compact_target,
};
use veltris::genesis::{
    GENESIS_HEIGHT, GENESIS_MERKLE_ROOT, GENESIS_MIN_TARGET, GENESIS_NBITS, GENESIS_PREV_HASH,
    GENESIS_TARGET, GenesisDescriptor, GenesisError, MAINNET_MAGIC, POW_LIMIT,
};
use veltris::header::HEADER_LEN;
use veltris::types::{MAX_FUTURE_DRIFT_SECS, MEDIAN_TIME_SPAN};
use veltris::u256::U256;

// -- §5/§13: compact-target floor -------------------------------------------

#[test]
fn min_target_is_frozen() {
    assert_eq!(MIN_TARGET, U256::pow2(16));
    assert_eq!(MIN_TARGET_NBITS, 0x0301_0000);
    assert_eq!(
        decode_compact_target(MIN_TARGET_NBITS, POW_LIMIT).unwrap(),
        MIN_TARGET
    );
    assert_eq!(encode_compact_target(MIN_TARGET), Some(MIN_TARGET_NBITS));
    // Re-exported once, not redefined.
    assert_eq!(GENESIS_MIN_TARGET, MIN_TARGET);
}

// -- §10: ASERT parameters ---------------------------------------------------

#[test]
fn asert_parameters_are_frozen() {
    assert_eq!(TARGET_SPACING, 150);
    assert_eq!(HALF_LIFE, 3600);
}

// -- §15: genesis target / POW_LIMIT / nBits ---------------------------------

#[test]
fn genesis_target_and_pow_limit_are_frozen() {
    assert_eq!(GENESIS_NBITS, 0x1F08_0000);
    assert_eq!(GENESIS_TARGET, U256::pow2(243));
    assert_eq!(POW_LIMIT, U256::pow2(243));
    // POW_LIMIT is defined to equal the genesis target (§15).
    assert_eq!(POW_LIMIT, GENESIS_TARGET);
    // The frozen nBits decodes to exactly the genesis target under its own limit.
    assert_eq!(
        decode_compact_target(GENESIS_NBITS, POW_LIMIT).unwrap(),
        GENESIS_TARGET
    );
}

// -- §11 (Genesis-Definition): network magic ---------------------------------

#[test]
fn mainnet_magic_is_frozen() {
    assert_eq!(MAINNET_MAGIC, 0x564C_544D);
    // Little-endian preimage prefix "VLTM".
    assert_eq!(MAINNET_MAGIC.to_le_bytes(), [0x4D, 0x54, 0x4C, 0x56]);
}

// -- §1/§3 (Genesis-Definition): fixed genesis fields ------------------------

#[test]
fn genesis_fixed_fields_are_frozen() {
    assert_eq!(GENESIS_HEIGHT, 0);
    assert_eq!(GENESIS_PREV_HASH, [0u8; 32]);
    assert_eq!(GENESIS_MERKLE_ROOT, [0u8; 32]);
    assert_eq!(HEADER_LEN, 92);
}

// -- §3/§4: timestamp consensus constants ------------------------------------

#[test]
fn timestamp_constants_are_frozen() {
    assert_eq!(MEDIAN_TIME_SPAN, 11);
    assert_eq!(MAX_FUTURE_DRIFT_SECS, 1800);
}

// -- typed network parameters pin the frozen values --------------------------

#[test]
fn mainnet_consensus_params_are_frozen() {
    let anchor = Anchor {
        height: 0,
        target: GENESIS_TARGET,
        time: 0,
    };
    let mp = ConsensusParams::mainnet(anchor);
    assert_eq!(mp.network_magic(), 0x564C_544D);
    assert_eq!(mp.pow_limit(), U256::pow2(243));
    // Mainnet magic is reserved: a non-mainnet params object cannot claim it.
    assert!(ConsensusParams::for_network(MAINNET_MAGIC, POW_LIMIT, anchor).is_none());
}

// -- the ONLY unresolved consensus items -------------------------------------

#[test]
fn only_unresolved_items_are_the_three_genesis_launch_values() {
    // GENESIS_TIMESTAMP and GENESIS_NONCE are unset launch blanks; because they
    // are unset, no canonical GENESIS_HASH can be (or is) computed. Everything
    // else in the genesis descriptor is a frozen constant.
    let d = GenesisDescriptor::mainnet();
    assert!(
        d.timestamp.is_unset(),
        "GENESIS_TIMESTAMP must remain unresolved"
    );
    assert!(d.nonce.is_unset(), "GENESIS_NONCE must remain unresolved");
    assert_eq!(d.timestamp.get(), None);
    assert_eq!(d.nonce.get(), None);
    // Frozen fields are all decided.
    assert_eq!(d.height, 0);
    assert_eq!(d.prev_hash, [0u8; 32]);
    assert_eq!(d.merkle_root, [0u8; 32]);
    assert_eq!(d.nbits, 0x1F08_0000);
    assert_eq!(d.target, U256::pow2(243));
    assert_eq!(d.pow_limit, U256::pow2(243));
    assert_eq!(d.network_magic, 0x564C_544D);
    // No anchor (and therefore no validated chain, and no canonical genesis
    // hash) can be derived while the timestamp is unresolved.
    assert_eq!(
        Anchor::from_genesis(&d),
        Err(GenesisError::TimestampUnset),
        "no genesis hash is claimable until the launch timestamp is chosen"
    );
}
