//! Phase 82 Task 2 — reproduction of the transport/storage cap mismatch.
//!
//! These tests measure the real relationship between `MAX_MESSAGE_BYTES`
//! (transport), `MAX_RECORD_BYTES` (storage v2), and storage v1's absence of a
//! cap. They are diagnostic: they pin what the system does **today**, before any
//! policy change, so the Phase 82 decision rests on measurement rather than
//! estimate.
//!
//! The cheap arithmetic tests run by default. The two tests that build a real
//! >32 MiB block are `#[ignore]`d: each allocates ~34 MiB and signs 90,000
//! Ed25519 transactions (~30-40 s in release). Run them explicitly:
//!
//! ```text
//! cargo test --release --test cap_mismatch_reproduction -- --ignored --nocapture
//! ```

use veltris::chain::{Chain, StorageFormat};
use veltris::network::Network;
use veltris::p2p::MAX_MESSAGE_BYTES;
use veltris::storage_v2::MAX_RECORD_BYTES;
use veltris::types::{Block, Tx};
use veltris::wallet::Wallet;

/// Serialized size of a block carrying `extra` signed transfers beyond the
/// coinbase. Small counts only — used to derive the per-transaction cost.
fn block_bytes(extra: usize) -> usize {
    let w = Wallet::generate();
    let mut txs = vec![Tx::coinbase(w.address(), 1, 0)];
    for i in 0..extra {
        let mut t = Tx::new_unsigned(w.address(), w.address(), 1, 0, i as u64);
        t.sign(&w);
        txs.push(t);
    }
    let mut b = Block {
        height: 1,
        prev_hash: "a".repeat(64),
        timestamp: 1_700_000_000,
        nonce: 0,
        difficulty: 1,
        txs,
        hash: String::new(),
    };
    b.hash = b.compute_hash();
    serde_json::to_vec(&b).unwrap().len()
}

/// The transport cap is exactly twice the storage-v2 cap, leaving a 32 MiB
/// window in which a block is relayable but not persistable by v2.
#[test]
fn transport_cap_is_double_the_storage_v2_cap() {
    assert_eq!(MAX_MESSAGE_BYTES, 64 * 1024 * 1024);
    assert_eq!(MAX_RECORD_BYTES, 32 * 1024 * 1024);
    assert!(
        MAX_MESSAGE_BYTES > MAX_RECORD_BYTES,
        "the mismatch window is what this phase exists to address"
    );
    assert_eq!(MAX_MESSAGE_BYTES - MAX_RECORD_BYTES, 32 * 1024 * 1024);
}

/// Block size is linear in transaction count, so the mismatch window maps to a
/// concrete, reachable transaction count rather than an abstract byte figure.
#[test]
fn mismatch_window_maps_to_a_concrete_transaction_count() {
    let base = block_bytes(0);
    let per_tx = (block_bytes(100) - base) / 100;

    // Measured on this build: ~414 byte base, ~371 bytes per signed transfer.
    assert!(
        (300..=450).contains(&per_tx),
        "per-tx size {per_tx} outside the expected band; re-derive the counts below"
    );

    let to_exceed_storage = (MAX_RECORD_BYTES - base) / per_tx;
    let to_exceed_transport = (MAX_MESSAGE_BYTES - base) / per_tx;

    // A block in this range is relayable and consensus-valid but not
    // persistable by storage v2.
    assert!(to_exceed_storage > 50_000 && to_exceed_storage < 130_000);
    assert!(to_exceed_transport > 2 * to_exceed_storage - 10);

    println!(
        "base={base} per_tx={per_tx} storage_window_starts_at={to_exceed_storage} txs \
         transport_window_ends_at={to_exceed_transport} txs"
    );
}

/// `DEFAULT_MAX_BLOCK_TXS` is a miner-template limit, not consensus. An honest
/// default-template block is nowhere near either cap, which is why this
/// mismatch has never been hit in normal operation.
#[test]
fn a_default_template_block_is_far_below_both_caps() {
    let base = block_bytes(0);
    let per_tx = (block_bytes(100) - base) / 100;
    let default_template = base + per_tx * veltris::miner::DEFAULT_MAX_BLOCK_TXS;
    assert!(
        default_template < MAX_RECORD_BYTES / 50,
        "a 1000-tx block is {default_template} bytes, well inside both caps"
    );
}

// ---------------------------------------------------------------------------
// Heavy reproductions — build a real oversized block. Ignored by default.
// ---------------------------------------------------------------------------

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("vltr_p82_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Build a consensus-valid block just over `MAX_RECORD_BYTES` by packing
/// nonce-sequential transfers from one funded sender.
fn oversized_valid_block(chain: &Chain, sender: &Wallet) -> Block {
    let height = chain.tip().height + 1;
    let sink = Wallet::generate();
    let mut txs = vec![Tx::coinbase(sender.address(), height, 0)];
    let mut n = 0u64;
    loop {
        let mut t = Tx::new_unsigned(sender.address(), sink.address(), 1, 0, n);
        t.sign(sender);
        txs.push(t);
        n += 1;
        if n % 5000 == 0 {
            let probe = Block {
                height,
                prev_hash: chain.tip().hash.clone(),
                timestamp: 1_700_000_000,
                nonce: 0,
                difficulty: 1,
                txs: txs.clone(),
                hash: String::new(),
            };
            if serde_json::to_vec(&probe).unwrap().len() > MAX_RECORD_BYTES {
                break;
            }
        }
    }
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        txs,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

fn funded_chain(dir: &std::path::Path, format: StorageFormat) -> (Chain, Wallet) {
    let mut chain = Chain::load_on_network_with_format(dir, Network::Devnet, format).unwrap();
    let miner = Wallet::generate();
    let h = chain.tip().height + 1;
    let b = Block::mine_with_pow(
        h,
        chain.tip().hash.clone(),
        vec![Tx::coinbase(miner.address(), h, 0)],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    );
    chain.add_block(b).unwrap();
    (chain, miner)
}

/// The decisive reproduction: one block, consensus-valid, accepted by storage
/// v1 and refused by storage v2 — and in both cases the in-memory chain has
/// already advanced before persistence is attempted.
#[test]
#[ignore = "allocates ~34 MiB and signs 90k transactions; run with --ignored --release"]
fn same_valid_block_is_stored_by_v1_and_refused_by_v2() {
    // --- storage v2 ---
    let dir2 = temp_dir("v2");
    let (mut chain2, miner2) = funded_chain(&dir2, StorageFormat::V2);
    let big = oversized_valid_block(&chain2, &miner2);
    let size = serde_json::to_vec(&big).unwrap().len();

    assert!(
        size > MAX_RECORD_BYTES,
        "block must exceed the v2 record cap"
    );
    assert!(size < MAX_MESSAGE_BYTES, "and still be relayable");
    assert!(
        chain2.validate_next_block(&big).is_ok(),
        "the block is consensus-valid: no consensus rule limits block size"
    );

    let height_before = chain2.height();
    let err = chain2
        .add_block(big.clone())
        .expect_err("storage v2 must refuse to persist it");

    println!("size={size} txs={} v2_error={err}", big.txs.len());

    // Phase 82A: the refusal is now durable-first, so the chain must NOT have
    // advanced. (Before Phase 82A this asserted the opposite — the block was
    // applied to the index and pushed onto the chain before the failing append.)
    assert_eq!(
        chain2.height(),
        height_before,
        "a refused block must leave the chain exactly where it was"
    );
    assert!(!chain2.has_block(&big.hash), "and must not be visible");

    // --- storage v1, identical block ---
    //
    // RESOLVED (finding B-4). This assertion used to be
    // `.expect("storage v1 has no record cap and accepts the same block")` —
    // the divergence that partitioned the network by storage class. The shared
    // operational bound now makes v1 refuse exactly what v2 refuses.
    let dir1 = temp_dir("v1");
    let (mut chain1, miner1) = funded_chain(&dir1, StorageFormat::V1);
    let big1 = oversized_valid_block(&chain1, &miner1);
    let height_before_v1 = chain1.height();
    assert!(serde_json::to_vec(&big1).unwrap().len() > MAX_RECORD_BYTES);
    chain1
        .add_block(big1.clone())
        .expect_err("storage v1 must now refuse the same block storage v2 refuses");
    assert_eq!(
        chain1.height(),
        height_before_v1,
        "and must leave the chain untouched, exactly as v2 does"
    );
    assert!(!chain1.has_block(&big1.hash));

    let _ = std::fs::remove_dir_all(&dir1);
    let _ = std::fs::remove_dir_all(&dir2);
}

/// An oversized block must be reported as a capability limit, never as
/// corruption. Phase 82 found it misclassified as `Corrupt` ("your stored data
/// is damaged"), which sends an operator down the storage-repair runbook for a
/// store that is perfectly intact.
///
/// Two layers now report this, and the outer one fires first:
///   * Phase 82's shared operational bound, in `Chain` — reached here, and the
///     only one a node hits in practice, since it now guards both backends;
///   * Phase 82A's `StorageError::Unsupported`, still the backstop for a direct
///     `StorageV2::append_block` call that bypasses the chain.
#[test]
#[ignore = "allocates ~34 MiB and signs 90k transactions; run with --ignored --release"]
fn oversized_block_is_reported_as_a_capability_limit_not_corruption() {
    let dir = temp_dir("class");
    let (mut chain, miner) = funded_chain(&dir, StorageFormat::V2);
    let big = oversized_valid_block(&chain, &miner);
    let err = chain.add_block(big).expect_err("must fail");
    let text = err.to_string();
    assert!(
        !text.contains("corruption"),
        "an oversized block is not corruption, got: {text}"
    );
    assert!(
        text.contains("operational limit"),
        "the error must name the operational limit, got: {text}"
    );
    assert!(
        text.contains("not invalid"),
        "and must say plainly that the block itself is not invalid, got: {text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
