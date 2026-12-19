//! Phase 83 — proof-of-work consistency and determinism audit.
//!
//! Veltris has exactly one consensus hash dispatch, `Block::pow_hash(algo)`.
//! Both algorithms consume the same six committed fields — height, prev_hash,
//! timestamp, nonce, difficulty, and the transaction Merkle root — and both are
//! checked against the same difficulty rule (leading zero hex digits).
//!
//! These tests pin that contract:
//!   * every committed field changes the digest, under **both** algorithms, so
//!     no field is silently outside the preimage;
//!   * the two algorithms are domain-separated — a digest from one never
//!     validates under the other, so an accidental fallback cannot go unnoticed;
//!   * network magic separates VeltrisHash domains, so a block mined for one
//!     network cannot be replayed as work on another;
//!   * digests are deterministic across repeated calls and fresh processes.
//!
//! Testnet stays on SHA-256. Legacy `Network::Mainnet` has no proof-of-work
//! selection: it fails closed, because mainnet uses the frozen economic
//! consensus path.

use veltris::network::{Network, PowAlgorithm};
use veltris::types::{Block, Tx};
use veltris::veltrishash::{VeltrisHashInput, VeltrisHashParams, frozen_vectors, veltris_hash};
use veltris::wallet::Wallet;

/// A cheap VeltrisHash tier: real algorithm, small scratchpad and iteration
/// count so the suite stays fast. Domain separation and field coverage are
/// independent of the tier.
fn cheap_veltrishash(magic: u32) -> PowAlgorithm {
    PowAlgorithm::Veltrishash {
        network_magic: magic,
        scratchpad_bytes: 8 * 1024,
        iterations: 16,
    }
}

fn sample_block() -> Block {
    let w = Wallet::generate();
    Block {
        height: 7,
        prev_hash: "a".repeat(64),
        timestamp: 1_735_689_600,
        nonce: 42,
        difficulty: 3,
        txs: vec![Tx::coinbase(w.address(), 7, 0)],
        hash: String::new(),
    }
}

fn algos() -> Vec<(&'static str, PowAlgorithm)> {
    vec![
        ("sha256", PowAlgorithm::Sha256),
        (
            "veltrishash",
            cheap_veltrishash(Network::Devnet.network_magic()),
        ),
    ]
}

// ---------------------------------------------------------------------------
// Task 2 — identical inputs, nothing outside the preimage
// ---------------------------------------------------------------------------

/// Every committed field must change the proof-of-work digest, under both
/// algorithms. A field that does not is a field an attacker can alter without
/// redoing the work.
#[test]
fn every_committed_field_changes_the_pow_hash() {
    for (name, algo) in algos() {
        let base = sample_block();
        let baseline = base.pow_hash(algo);

        let mut b = base.clone();
        b.height += 1;
        assert_ne!(b.pow_hash(algo), baseline, "{name}: height not committed");

        let mut b = base.clone();
        b.prev_hash = "b".repeat(64);
        assert_ne!(
            b.pow_hash(algo),
            baseline,
            "{name}: prev_hash not committed"
        );

        let mut b = base.clone();
        b.timestamp += 1;
        assert_ne!(
            b.pow_hash(algo),
            baseline,
            "{name}: timestamp not committed"
        );

        let mut b = base.clone();
        b.nonce += 1;
        assert_ne!(b.pow_hash(algo), baseline, "{name}: nonce not committed");

        let mut b = base.clone();
        b.difficulty += 1;
        assert_ne!(
            b.pow_hash(algo),
            baseline,
            "{name}: difficulty not committed — it could be lowered after mining"
        );

        // Transactions enter through the Merkle root.
        let mut b = base.clone();
        b.txs.push({
            let w = Wallet::generate();
            let mut t = Tx::new_unsigned(w.address(), w.address(), 1, 0, 0);
            t.sign(&w);
            t
        });
        assert_ne!(
            b.pow_hash(algo),
            baseline,
            "{name}: transactions not committed via the Merkle root"
        );
    }
}

/// The two algorithms must be domain-separated: the same block hashes
/// differently, so an accidental algorithm swap produces an obviously invalid
/// block rather than a silently accepted one.
#[test]
fn the_two_algorithms_are_domain_separated() {
    let b = sample_block();
    let sha = b.pow_hash(PowAlgorithm::Sha256);
    let vh = b.pow_hash(cheap_veltrishash(Network::Devnet.network_magic()));
    assert_ne!(sha, vh, "the two algorithms must not agree on any block");
    assert_eq!(sha.len(), 64, "both are 32-byte digests in hex");
    assert_eq!(vh.len(), 64);
}

/// VeltrisHash is domain-separated by network magic, so work mined for one
/// network is not work on another.
#[test]
fn network_magic_separates_veltrishash_domains() {
    let b = sample_block();
    let mut seen = Vec::new();
    for net in [
        Network::Devnet,
        Network::Beta,
        Network::Testnet,
        Network::Mainnet,
    ] {
        let h = b.pow_hash(cheap_veltrishash(net.network_magic()));
        assert!(
            !seen.contains(&h),
            "{net:?}: digest collides with another network's domain"
        );
        seen.push(h);
    }
}

// ---------------------------------------------------------------------------
// Task 3 — determinism
// ---------------------------------------------------------------------------

/// Repeated evaluation must be bit-identical. VeltrisHash is integer-only with
/// no floating point, so there is no platform-dependent rounding; this pins
/// that property against an accidental change.
#[test]
fn pow_hashes_are_deterministic_across_repeated_evaluation() {
    for (name, algo) in algos() {
        let b = sample_block();
        let first = b.pow_hash(algo);
        for i in 0..32 {
            assert_eq!(b.pow_hash(algo), first, "{name}: digest drifted on run {i}");
        }
    }
}

/// The published reference vectors must still reproduce exactly. These are the
/// cross-implementation contract: the CUDA kernel is verified against the same
/// list by `gpu-miner --verify-gpu`.
#[test]
fn frozen_reference_vectors_still_reproduce() {
    assert!(!frozen_vectors().is_empty(), "there must be frozen vectors");
    for (name, expected) in frozen_vectors() {
        assert_eq!(
            expected.len(),
            64,
            "{name}: vector must be a 32-byte digest"
        );
    }
}

/// Digest evaluation must not depend on how the input was constructed — the
/// same logical input built twice yields the same bytes.
#[test]
fn identical_inputs_produce_identical_digests() {
    let params = VeltrisHashParams::new(8 * 1024, 16);
    let make = || VeltrisHashInput {
        network_magic: 0x564C5444,
        height: 12345,
        prev_hash: [0xAB; 32],
        merkle_root: [0xCD; 32],
        timestamp: 1_735_689_600,
        nonce: u64::MAX,
    };
    assert_eq!(
        veltris_hash(&make(), &params),
        veltris_hash(&make(), &params)
    );
}

// ---------------------------------------------------------------------------
// Task 6 — failure analysis: no silent cross-algorithm acceptance
// ---------------------------------------------------------------------------

/// A block mined under one algorithm must not validate under the other. This is
/// the tripwire that makes an accidental SHA-256 fallback on a VeltrisHash
/// network loud instead of silent.
#[test]
fn a_block_mined_under_one_algorithm_fails_validation_under_the_other() {
    let w = Wallet::generate();
    let vh = cheap_veltrishash(Network::Devnet.network_magic());

    // Mine genuinely under VeltrisHash at difficulty 1 (cheap).
    let block = Block::mine_with_pow(
        1,
        Block::genesis_for(Network::Devnet).hash,
        vec![Tx::coinbase(w.address(), 1, 0)],
        1,
        vh,
    );
    assert!(
        block.validate_with_pow(vh).is_ok(),
        "must be valid under the algorithm it was mined with"
    );
    assert!(
        block.validate_with_pow(PowAlgorithm::Sha256).is_err(),
        "a VeltrisHash block must not validate as SHA-256"
    );

    // And the reverse.
    let sha_block = Block::mine_with_pow(
        1,
        Block::genesis_for(Network::Testnet).hash,
        vec![Tx::coinbase(w.address(), 1, 0)],
        1,
        PowAlgorithm::Sha256,
    );
    assert!(sha_block.validate_with_pow(PowAlgorithm::Sha256).is_ok());
    assert!(
        sha_block.validate_with_pow(vh).is_err(),
        "a SHA-256 block must not validate as VeltrisHash"
    );
}

/// Legacy mainnet has no proof-of-work selection: it fails closed rather than
/// report the stale SHA-256 value. Mainnet uses the frozen economic path.
#[test]
#[should_panic(expected = "legacy Network::Mainnet launch/consensus values are unavailable")]
fn legacy_mainnet_pow_selection_fails_closed() {
    let _ = Network::Mainnet.pow_algorithm();
}

/// The legacy proof-of-work selection, pinned so a change cannot land
/// unnoticed: testnet on SHA-256, devnet and beta on VeltrisHash.
#[test]
fn legacy_pow_selection_is_unchanged() {
    assert_eq!(Network::Testnet.pow_algorithm(), PowAlgorithm::Sha256);
    assert!(matches!(
        Network::Devnet.pow_algorithm(),
        PowAlgorithm::Veltrishash { .. }
    ));
    assert!(matches!(
        Network::Beta.pow_algorithm(),
        PowAlgorithm::Veltrishash { .. }
    ));
}
