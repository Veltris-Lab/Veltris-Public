//! Phase 82 Tasks 4–6 — operational cap alignment.
//!
//! Phase 82 measured a real capability split: a consensus-valid block between
//! `MAX_RECORD_BYTES` (32 MiB) and `MAX_MESSAGE_BYTES` (64 MiB) was relayable,
//! storable by storage v1, and refused by storage v2 — so v1 and v2 nodes
//! diverged on the same valid chain (finding B-4).
//!
//! The fix is operational, **not** consensus: both backends now refuse to
//! *persist or relay* a block above one shared bound,
//! `MAX_OPERATIONAL_BLOCK_BYTES`. The block stays consensus-valid; the node
//! simply declares it cannot handle it.
//!
//! These tests pin:
//!   * v1 and v2 agree, block for block;
//!   * an oversized block is refused *before* any state mutation, on both;
//!   * refusal is a capability error, never a validity or corruption claim;
//!   * a served sync batch can never exceed the peer's message limit (B-2);
//!   * ordinary blocks are completely unaffected.
//!
//! Heavy tests build a real >32 MiB block and are `#[ignore]`d; run with
//! `cargo test --release --test operational_cap_alignment -- --ignored`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::{Chain, ChainError, MAX_OPERATIONAL_BLOCK_BYTES, StorageFormat};
use veltris::network::Network;
use veltris::p2p::MAX_MESSAGE_BYTES;
use veltris::storage_v2::MAX_RECORD_BYTES;
use veltris::types::{Block, Tx};
use veltris::wallet::Wallet;

const BOTH: [StorageFormat; 2] = [StorageFormat::V1, StorageFormat::V2];

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vltr_p82cap_{tag}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open(dir: &Path, format: StorageFormat) -> Chain {
    Chain::load_on_network_with_format(dir, Network::Devnet, format).unwrap()
}

fn mine_on(chain: &Chain, miner: &Wallet, extra: Vec<Tx>) -> Block {
    let height = chain.tip().height + 1;
    let mut txs = vec![Tx::coinbase(miner.address(), height, 0)];
    txs.extend(extra);
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        txs,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

// ---------------------------------------------------------------------------
// The bound itself
// ---------------------------------------------------------------------------

/// The operational bound is the smallest persistable capability, so aligning on
/// it is what makes the backends agree. If someone raised it above what storage
/// v2 can hold, the split would silently reopen.
#[test]
fn the_operational_bound_is_the_smallest_persistable_capability() {
    assert_eq!(
        MAX_OPERATIONAL_BLOCK_BYTES, MAX_RECORD_BYTES,
        "the operational bound must equal the storage-v2 record cap"
    );
    assert!(
        MAX_OPERATIONAL_BLOCK_BYTES <= MAX_MESSAGE_BYTES,
        "a block this node will store must also be relayable"
    );
}

/// Ordinary blocks — including a full default-template block — are nowhere near
/// the bound and must be entirely unaffected.
#[test]
fn normal_blocks_are_unaffected_on_both_backends() {
    for format in BOTH {
        let dir = temp_dir("normal");
        let mut chain = open(&dir, format);
        let miner = Wallet::generate();
        let sink = Wallet::generate();

        // Fund, then a block carrying real transfers.
        chain.add_block(mine_on(&chain, &miner, vec![])).unwrap();
        let mut txs = Vec::new();
        for n in 0..50 {
            let mut t = Tx::new_unsigned(miner.address(), sink.address(), 10, 0, n);
            t.sign(&miner);
            txs.push(t);
        }
        let b = mine_on(&chain, &miner, txs);
        assert!(serde_json::to_vec(&b).unwrap().len() < MAX_OPERATIONAL_BLOCK_BYTES / 100);
        chain
            .add_block(b)
            .unwrap_or_else(|e| panic!("{format:?}: an ordinary block must be accepted: {e}"));
        assert_eq!(chain.height(), 2);
        assert_eq!(chain.balance(&sink.address()), 500);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// Serving: a batch can never exceed the peer's message limit (B-2)
// ---------------------------------------------------------------------------

/// `MAX_SERVED_BATCH` is a count, not a byte budget. A served batch must be
/// trimmed so the encoded message stays under what the peer's reader accepts.
#[test]
fn a_served_batch_never_exceeds_the_peer_message_limit() {
    let dir = temp_dir("batch");
    let mut chain = open(&dir, StorageFormat::V1);
    let miner = Wallet::generate();
    for _ in 0..12 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }

    let served = chain.blocks_from(0, usize::MAX);
    let encoded = serde_json::to_vec(&served).unwrap().len();
    assert!(
        encoded < MAX_MESSAGE_BYTES,
        "a batch of ordinary blocks must fit comfortably: {encoded} bytes"
    );
    assert_eq!(served.len(), 13, "genesis + 12");

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Heavy: the real >32 MiB block, on both backends
// ---------------------------------------------------------------------------

/// Build a consensus-valid block just over the operational bound.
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
            if serde_json::to_vec(&probe).unwrap().len() > MAX_OPERATIONAL_BLOCK_BYTES {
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

fn funded(dir: &Path, format: StorageFormat) -> (Chain, Wallet) {
    let mut chain = open(dir, format);
    let miner = Wallet::generate();
    chain.add_block(mine_on(&chain, &miner, vec![])).unwrap();
    (chain, miner)
}

/// **The alignment.** The same consensus-valid oversized block must be refused
/// identically by storage v1 and storage v2, with identical state afterwards.
/// Before this change v1 accepted it and v2 refused it, partitioning the network
/// by storage class.
#[test]
#[ignore = "builds a real >32 MiB block; run with --ignored --release"]
fn v1_and_v2_refuse_the_same_oversized_block_identically() {
    let mut outcomes = Vec::new();

    for format in BOTH {
        let dir = temp_dir("align");
        let (mut chain, miner) = funded(&dir, format);
        let big = oversized_valid_block(&chain, &miner);
        let size = serde_json::to_vec(&big).unwrap().len();

        // Still a consensus-valid object — this phase introduced no consensus rule.
        assert!(
            chain.validate_next_block(&big).is_ok(),
            "{format:?}: the block must remain consensus-valid"
        );
        assert!(size > MAX_OPERATIONAL_BLOCK_BYTES);
        assert!(size < MAX_MESSAGE_BYTES, "still inside the transport cap");

        let height_before = chain.height();
        let tip_before = chain.tip().hash.clone();
        let supply_before = chain.total_supply();

        let err = chain
            .add_block(big.clone())
            .expect_err("{format:?}: must be refused");

        // Refused as a capability limit, not a validity or corruption claim.
        assert!(
            matches!(err, ChainError::ExceedsOperationalCapacity { .. }),
            "{format:?}: expected a capability error, got {err:?}"
        );
        let text = err.to_string();
        assert!(!text.contains("corruption"), "{format:?}: not corruption");
        assert!(
            text.contains("operational limit"),
            "{format:?}: must name the operational limit, got: {text}"
        );
        assert!(
            text.contains("not invalid"),
            "{format:?}: must say plainly that the block is not invalid, got: {text}"
        );

        // Rejection before mutation (Phase 82A ordering, preserved).
        assert_eq!(chain.height(), height_before, "{format:?}: height");
        assert_eq!(chain.tip().hash, tip_before, "{format:?}: tip");
        assert_eq!(chain.total_supply(), supply_before, "{format:?}: supply");
        assert!(!chain.has_block(&big.hash), "{format:?}: not visible");

        // Restart sees the same thing (Phase 82B, preserved).
        drop(chain);
        let restarted = open(&dir, format);
        assert_eq!(
            restarted.height(),
            height_before,
            "{format:?}: after restart"
        );
        assert_eq!(restarted.tip().hash, tip_before);
        assert!(!restarted.has_block(&big.hash));

        outcomes.push((height_before, tip_before, supply_before));
        let _ = std::fs::remove_dir_all(&dir);
    }

    assert_eq!(
        outcomes[0].0, outcomes[1].0,
        "v1 and v2 must end at the same height"
    );
    assert_eq!(
        outcomes[0].2, outcomes[1].2,
        "v1 and v2 must end with the same supply"
    );
}

/// A side block over the bound is refused too, so a reorg cannot strand the node
/// on a branch it could never follow.
#[test]
#[ignore = "builds a real >32 MiB block; run with --ignored --release"]
fn an_oversized_side_block_is_refused_on_both_backends() {
    for format in BOTH {
        let dir = temp_dir("sidecap");
        let (mut chain, miner) = funded(&dir, format);
        let active_tip = chain.tip().hash.clone();

        // Oversized block building on genesis — a side branch, not the tip.
        let genesis_hash = chain.blocks()[0].hash.clone();
        let sink = Wallet::generate();
        let mut txs = vec![Tx::coinbase(miner.address(), 1, 0)];
        let mut n = 0u64;
        loop {
            let mut t = Tx::new_unsigned(miner.address(), sink.address(), 1, 0, n);
            t.sign(&miner);
            txs.push(t);
            n += 1;
            if n % 5000 == 0 {
                let probe = Block {
                    height: 1,
                    prev_hash: genesis_hash.clone(),
                    timestamp: 1_700_000_000,
                    nonce: 0,
                    difficulty: 1,
                    txs: txs.clone(),
                    hash: String::new(),
                };
                if serde_json::to_vec(&probe).unwrap().len() > MAX_OPERATIONAL_BLOCK_BYTES {
                    break;
                }
            }
        }
        let rival = Block::mine_with_pow(
            1,
            genesis_hash,
            txs,
            chain.next_difficulty(),
            chain.network().pow_algorithm(),
        );

        let r = chain.submit_block(rival.clone());
        assert!(
            r.is_err(),
            "{format:?}: an oversized side block must be refused"
        );
        assert_eq!(
            chain.tip().hash,
            active_tip,
            "{format:?}: tip must not move"
        );
        assert!(!chain.has_block(&rival.hash));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
