//! Phase 95 — public testnet isolation (frozen-consensus level).
//!
//! Proves that a **frozen VeltrisHash public testnet** is completely isolated
//! from mainnet using only the frozen network-specific parameter — the network
//! magic — with **no change to any frozen consensus rule**. The testnet reuses
//! the identical frozen consensus (92-byte header, nBits `0x1F080000` → target
//! `2^243`, ASERT, `be256(H) <= target`, chain work) and differs from mainnet
//! **only** in its magic (`VLTT 0x564C5454` vs `VLTM 0x564C544D`), which changes
//! the PoW-preimage domain separator (Genesis-Definition-v1 §7/§11), hence the
//! block identity, hence the whole chain history.
//!
//! These tests do not generate a testnet (or mainnet) genesis: they choose no
//! timestamp and no nonce for any real network, and use cheap VeltrisHash
//! parameters for grindability. Network-level isolation (P2P handshake, storage,
//! data dir) is covered by `tests/cross_network.rs` and the legacy node tests;
//! this file covers isolation at the frozen consensus/identity layer.

use veltris::block_validation::{
    Anchor, BlockValidationRequest, ConsensusError, ConsensusParams, ValidationOutcome,
    header_pow_hash, validate_header,
};
use veltris::genesis::{MAINNET_MAGIC, POW_LIMIT};
use veltris::header::{CanonicalHeader, HEADER_LEN};
use veltris::network::Network;
use veltris::pow_compare::hash_meets_target;
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

const TESTNET_MAGIC: u32 = 0x564C_5454; // "VLTT"
const T0: u64 = 1_700_000_000;

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

// -- 1. all network magics are distinct -------------------------------------

#[test]
fn all_network_magics_are_distinct() {
    let magics = [
        Network::Devnet.network_magic(),
        Network::Beta.network_magic(),
        Network::Testnet.network_magic(),
        Network::Mainnet.network_magic(),
    ];
    // The testnet/mainnet values match the frozen Genesis-Definition §11.1.
    assert_eq!(Network::Testnet.network_magic(), TESTNET_MAGIC);
    assert_eq!(Network::Mainnet.network_magic(), MAINNET_MAGIC);
    assert_ne!(TESTNET_MAGIC, MAINNET_MAGIC, "testnet != mainnet magic");
    // Pairwise distinct.
    for i in 0..magics.len() {
        for j in (i + 1)..magics.len() {
            assert_ne!(magics[i], magics[j], "magics {i} and {j} collide");
        }
    }
    // Distinct little-endian preimage prefixes too.
    assert_eq!(TESTNET_MAGIC.to_le_bytes(), [0x54, 0x54, 0x4C, 0x56]);
    assert_eq!(MAINNET_MAGIC.to_le_bytes(), [0x4D, 0x54, 0x4C, 0x56]);
}

// -- 2. testnet and mainnet can never share a block/genesis identity --------

#[test]
fn testnet_and_mainnet_identities_differ_for_the_same_header() {
    // The same 92-byte header bytes hash to different identities under the two
    // magics, so testnet and mainnet can never produce the same genesis hash or
    // the same block identity — they never share history.
    let params = cheap();
    let header = CanonicalHeader {
        height: 0,
        prev_hash: [0u8; 32],
        merkle_root: [0u8; 32],
        timestamp: T0,
        nbits: 0x1F08_0000,
        nonce: 12345,
    };
    let serialized = header.serialize();
    let mainnet_id = header_pow_hash(MAINNET_MAGIC, &serialized, &params);
    let testnet_id = header_pow_hash(TESTNET_MAGIC, &serialized, &params);
    assert_ne!(
        mainnet_id, testnet_id,
        "network magic must separate block/genesis identity"
    );
}

// -- 3. testnet consensus is identical except the magic ---------------------

#[test]
fn testnet_consensus_is_identical_except_magic() {
    let anchor = Anchor {
        height: 0,
        target: U256::pow2(243),
        time: T0 as i64,
    };
    // Testnet selects the SAME frozen POW_LIMIT (2^243) as mainnet — only the
    // magic differs (§11.2: "same canonical serialization and PoW preimage").
    let testnet = ConsensusParams::for_network(TESTNET_MAGIC, POW_LIMIT, anchor)
        .expect("testnet magic is not the mainnet magic");
    assert_eq!(testnet.pow_limit(), POW_LIMIT);
    assert_eq!(testnet.pow_limit(), U256::pow2(243));
    assert_eq!(testnet.network_magic(), TESTNET_MAGIC);
    assert_ne!(testnet.network_magic(), MAINNET_MAGIC);

    // Mainnet remains reserved: a testnet params object cannot claim mainnet
    // magic, and mainnet() still yields the frozen mainnet values.
    let mainnet = ConsensusParams::mainnet(anchor);
    assert_eq!(mainnet.network_magic(), MAINNET_MAGIC);
    assert_eq!(mainnet.pow_limit(), U256::pow2(243));
    assert!(ConsensusParams::for_network(MAINNET_MAGIC, POW_LIMIT, anchor).is_none());
}

// -- 4. a block from one network is rejected on another (magic isolation) ----

#[test]
fn cross_network_block_is_rejected_by_magic() {
    // Two networks with the SAME (grindable) pow_limit differing ONLY in magic.
    // A header ground valid on network A, announced with its identity, is
    // rejected on network B because the recomputed identity differs. This is the
    // exact mechanism by which a testnet block cannot be a valid mainnet block
    // (and vice versa) — isolation via the magic alone.
    let params = cheap();
    let pow_limit = U256::pow2(255); // grindable; same on both networks
    let anchor = Anchor {
        height: 0,
        target: pow_limit,
        time: T0 as i64,
    };
    let net_a = ConsensusParams::for_network(TESTNET_MAGIC, pow_limit, anchor).unwrap();
    let net_b =
        ConsensusParams::for_network(0x564C_5444 /* devnet VLTD */, pow_limit, anchor).unwrap();

    let parent = veltris::block_validation::AcceptedParent {
        height: 0,
        hash: [0x11u8; 32],
    };
    let ancestors = vec![T0];
    // Expected difficulty for a height-1 child (Δt=0, Δh=0) under this anchor.
    let nbits = {
        let t = veltris::asert::asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            parent.height,
            T0 as i64,
            pow_limit,
        );
        veltris::compact_target::encode_compact_target(t).unwrap()
    };
    let target = veltris::compact_target::decode_compact_target(nbits, pow_limit).unwrap();

    // Grind a valid header on network A (testnet magic).
    let mut serialized = [0u8; HEADER_LEN];
    let mut a_id = [0u8; 32];
    let mut found = false;
    for nonce in 0u64..2_000_000 {
        let h = CanonicalHeader {
            height: 1,
            prev_hash: parent.hash,
            merkle_root: [0x22; 32],
            timestamp: T0 + 300,
            nbits,
            nonce,
        };
        let s = h.serialize();
        let d = header_pow_hash(net_a.network_magic(), &s, &params);
        if hash_meets_target(&d, target) {
            serialized = s;
            a_id = d;
            found = true;
            break;
        }
    }
    assert!(found, "grind a valid network-A header");

    // Accepted on network A (its own network).
    let req_a = BlockValidationRequest {
        serialized_header: &serialized,
        parent,
        ancestor_timestamps: &ancestors,
        parent_total_work: U256::ZERO,
        now: None,
        claimed_hash: Some(a_id),
        params: &net_a,
        pow_params: &params,
    };
    assert!(matches!(
        validate_header(&req_a),
        ValidationOutcome::Accepted(_)
    ));

    // Rejected on network B: the announced (network-A) identity does not match
    // the identity recomputed under network B's magic.
    let req_b = BlockValidationRequest {
        params: &net_b,
        ..req_a
    };
    assert_eq!(
        validate_header(&req_b),
        ValidationOutcome::Rejected(ConsensusError::BadHeaderHash),
        "a network-A block must be rejected on network B"
    );
}

// -- 5. the frozen testnet must not reuse the legacy SHA-256 testnet genesis --

#[test]
fn frozen_testnet_does_not_reuse_legacy_testnet_genesis() {
    // The legacy SHA-256 testnet genesis is a distinct artifact (a hex string
    // block hash). A frozen VeltrisHash testnet identity is a VeltrisHash digest
    // of the 92-byte header. They are produced by different algorithms and must
    // never be equated: the frozen testnet is a FRESH chain, not the legacy one.
    let legacy_testnet_genesis_hash = veltris::types::Block::genesis_for(Network::Testnet).hash;
    let params = cheap();
    let header = CanonicalHeader {
        height: 0,
        prev_hash: [0u8; 32],
        merkle_root: [0u8; 32],
        timestamp: T0,
        nbits: 0x1F08_0000,
        nonce: 0,
    };
    let frozen_testnet_identity = header_pow_hash(TESTNET_MAGIC, &header.serialize(), &params);
    // Render the frozen identity as hex for comparison with the legacy string.
    let frozen_hex: String = frozen_testnet_identity
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_ne!(
        legacy_testnet_genesis_hash, frozen_hex,
        "the frozen VeltrisHash testnet must not reuse the legacy testnet genesis"
    );
    // The legacy hash is a 64-hex SHA-256 string; the frozen identity is a
    // VeltrisHash digest. Both are 32 bytes rendered as 64 hex chars, but they
    // are computed by different algorithms over different preimages.
    assert_eq!(legacy_testnet_genesis_hash.len(), 64);
    assert_eq!(frozen_hex.len(), 64);
}
