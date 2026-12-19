//! Property-based tests (Phase 52): invariants that must hold for many
//! randomized-but-valid inputs. Deterministic (seeded), so failures reproduce.
//!
//! Covered: serialize→deserialize round trips, tx-id / block-hash determinism,
//! Merkle proof verification, balance conservation, supply monotonicity + cap,
//! mempool nonce ordering, reorg == full rebuild, header-first == full-block
//! sync, and VeltrisHash CPU determinism. (CUDA == CPU is covered by the
//! gpu-miner test `cuda_backend_matches_cpu_and_frozen`.)

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::STARDUST_PER_VLTR;
use veltris::chain::Chain;
use veltris::mempool::Mempool;
use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
use veltris::network::Network;
use veltris::types::{
    Block, MerkleProof, MerkleStep, Tx, merkle_proof_of, merkle_root_of, verify_merkle_proof,
};
use veltris::veltrishash::{VeltrisHashParams, veltris_hash};
use veltris::wallet::Wallet;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);
fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "vltr_prop_{tag}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn testnet_chain(tag: &str) -> (Chain, PathBuf) {
    let d = temp_dir(tag);
    (Chain::load_on_network(&d, Network::Testnet).unwrap(), d)
}

// ---------------- round trips ----------------

#[test]
fn serde_round_trips_tx_block_header_proof() {
    let mut rng = Rng(1);
    for _ in 0..200 {
        let w = Wallet::generate();
        let to = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(
            w.address(),
            to,
            rng.below(1_000_000) + 1,
            rng.below(100),
            rng.below(50),
        );
        tx.sign(&w);
        // tx round trip
        let s = serde_json::to_string(&tx).unwrap();
        assert_eq!(serde_json::from_str::<Tx>(&s).unwrap(), tx);

        // block round trip (genesis + a mined block)
        let block = Block::mine(
            1,
            Block::genesis_for(Network::Testnet).hash,
            vec![Tx::coinbase(w.address(), 1, 0)],
            3,
        );
        let bs = serde_json::to_string(&block).unwrap();
        assert_eq!(serde_json::from_str::<Block>(&bs).unwrap(), block);
        // header round trip
        let hs = serde_json::to_string(&block.header()).unwrap();
        assert_eq!(
            serde_json::from_str::<veltris::types::Header>(&hs).unwrap(),
            block.header()
        );
    }
}

// ---------------- id / hash determinism ----------------

#[test]
fn tx_id_and_block_hash_are_deterministic() {
    let mut rng = Rng(2);
    for _ in 0..500 {
        let w = Wallet::generate();
        let mut tx = Tx::new_unsigned(
            w.address(),
            Wallet::generate().address(),
            rng.below(1_000) + 1,
            rng.below(10),
            rng.below(5),
        );
        tx.sign(&w);
        assert_eq!(tx.id(), tx.id());
        // re-parsing yields the same id
        let tx2: Tx = serde_json::from_str(&serde_json::to_string(&tx).unwrap()).unwrap();
        assert_eq!(tx.id(), tx2.id());

        let block = Block::mine(
            1,
            Block::genesis().hash,
            vec![Tx::coinbase(w.address(), 1, 0)],
            2,
        );
        assert_eq!(block.compute_hash(), block.compute_hash());
        assert_eq!(block.merkle_root(), block.merkle_root());
    }
}

// ---------------- Merkle proofs ----------------

#[test]
fn merkle_proofs_verify_and_reject_tampering() {
    let mut rng = Rng(3);
    for _ in 0..100 {
        let n = 1 + rng.below(20) as usize;
        let leaves: Vec<String> = (0..n)
            .map(|i| format!("{:064x}", rng.next() ^ i as u64))
            .collect();
        let root = merkle_root_of(&leaves);
        for (i, leaf) in leaves.iter().enumerate() {
            let path = merkle_proof_of(&leaves, i);
            let proof = MerkleProof {
                txid: leaf.clone(),
                block_hash: "0".repeat(64),
                block_height: 1,
                proof_path: path.clone(),
                root: root.clone(),
            };
            assert!(
                verify_merkle_proof(&proof),
                "valid proof failed for leaf {i}"
            );
            // Tampering the txid must break verification (unless single-leaf trivial).
            let mut bad = proof.clone();
            bad.txid = format!("{:064x}", rng.next());
            if n > 1 || bad.txid != proof.txid {
                assert!(!verify_merkle_proof(&bad) || bad.txid == proof.txid);
            }
            // Tampering a sibling breaks it (when there is one).
            if !path.is_empty() {
                let mut bad2 = proof.clone();
                bad2.proof_path[0] = MerkleStep {
                    hash: format!("{:064x}", rng.next()),
                    left: path[0].left,
                };
                if bad2.proof_path[0].hash != path[0].hash {
                    assert!(!verify_merkle_proof(&bad2));
                }
            }
        }
    }
}

// ---------------- balance conservation + supply ----------------

#[test]
fn balance_conservation_and_supply_cap() {
    let (mut chain, dir) = testnet_chain("cons");
    let miner = Wallet::generate();
    let mut holders: Vec<String> = vec![miner.address()];
    let mut rng = Rng(4);
    let mut last_supply = chain.total_supply();

    for round in 0..30u64 {
        // Occasionally spend from the miner to a fresh holder.
        let mut pool = Mempool::new();
        if round > 1 && rng.below(2) == 0 {
            let recipient = Wallet::generate();
            let bal = chain.balance(&miner.address());
            if bal > 2 * STARDUST_PER_VLTR {
                let amt = STARDUST_PER_VLTR + rng.below(bal / 2);
                let nonce = chain.account_nonce(&miner.address());
                let mut tx = Tx::new_unsigned(miner.address(), recipient.address(), amt, 1, nonce);
                tx.sign(&miner);
                if pool.add_tx(tx, &chain).is_ok() {
                    holders.push(recipient.address());
                }
            }
        }
        mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        // Supply is monotonically non-decreasing and never exceeds the cap.
        let supply = chain.total_supply();
        assert!(supply >= last_supply, "supply decreased");
        assert!(
            supply <= veltris::MAX_SUPPLY_STARDUST,
            "supply exceeded the cap"
        );
        last_supply = supply;

        // Conservation: every coin issued is held by some tracked address
        // (we created all of them), so the balances sum to the total supply.
        let held: u128 = holders.iter().map(|a| chain.balance(a) as u128).sum();
        assert_eq!(held, supply as u128, "balances do not sum to total supply");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------- mempool nonce ordering ----------------

#[test]
fn mempool_releases_in_nonce_order() {
    let (mut chain, dir) = testnet_chain("nonce");
    let sender = Wallet::generate();
    // Fund the sender heavily.
    let mut p = Mempool::new();
    for _ in 0..5 {
        mine_next_block(&mut chain, &mut p, &sender.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
    }

    let mut pool = Mempool::new();
    let to = Wallet::generate().address();
    // Admission enforces sequential nonces. Add 0,1,2 with *varied* fees so a
    // naive fee-first order would reorder them.
    for (n, fee) in [(0u64, 1u64), (1, 100), (2, 5)] {
        let mut tx = Tx::new_unsigned(sender.address(), to.clone(), STARDUST_PER_VLTR, fee, n);
        tx.sign(&sender);
        pool.add_tx(tx, &chain).unwrap();
    }
    // A gap nonce (skipping 3) must be rejected at admission.
    let mut gap = Tx::new_unsigned(sender.address(), to.clone(), STARDUST_PER_VLTR, 1000, 5);
    gap.sign(&sender);
    assert!(
        pool.add_tx(gap, &chain).is_err(),
        "mempool accepted a gap nonce"
    );

    // Selection releases a sender's txs strictly in nonce order despite fees.
    let selected = pool.select_for_block(DEFAULT_MAX_BLOCK_TXS);
    let sender_nonces: Vec<u64> = selected
        .iter()
        .filter(|t| t.from == sender.address())
        .map(|t| t.nonce)
        .collect();
    assert_eq!(
        sender_nonces,
        vec![0, 1, 2],
        "a sender's txs were not released in nonce order"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------- reorg == full rebuild ----------------

#[test]
fn reorg_index_equals_full_rebuild() {
    let (mut a, dir) = testnet_chain("reorg");
    let m1 = Wallet::generate();
    let mut p = Mempool::new();
    for _ in 0..3 {
        mine_next_block(&mut a, &mut p, &m1.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
    }

    // Heavier valid branch from height 2 (two blocks to a new miner).
    let algo = Network::Testnet.pow_algorithm();
    let fork_parent = a.blocks()[2].clone();
    let m2 = Wallet::generate();
    let alt3 = Block::mine_with_pow(
        3,
        fork_parent.hash.clone(),
        vec![Tx::coinbase(m2.address(), 3, 0)],
        a.next_difficulty(),
        algo,
    );
    a.submit_block(alt3.clone()).unwrap();
    let alt4 = Block::mine_with_pow(
        4,
        alt3.hash.clone(),
        vec![Tx::coinbase(m2.address(), 4, 0)],
        a.next_difficulty(),
        algo,
    );
    a.submit_block(alt4).unwrap();

    // The in-place index after the reorg must equal a full rebuild from disk.
    let reloaded = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    assert_eq!(
        a.tip().hash,
        reloaded.tip().hash,
        "tip differs after reload"
    );
    assert_eq!(
        a.total_supply(),
        reloaded.total_supply(),
        "supply differs from rebuild"
    );
    assert_eq!(
        a.balance(&m2.address()),
        reloaded.balance(&m2.address()),
        "balance differs from rebuild"
    );
    assert_eq!(
        a.balance(&m1.address()),
        reloaded.balance(&m1.address()),
        "abandoned balance differs"
    );
    assert_eq!(
        a.account_nonce(&m1.address()),
        reloaded.account_nonce(&m1.address()),
        "nonce differs"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------- header-first == full-block sync ----------------

#[test]
fn header_sync_equivalent_to_block_sync() {
    let (mut src, dir) = testnet_chain("srcsync");
    let miner = Wallet::generate();
    let mut p = Mempool::new();
    for _ in 0..8 {
        mine_next_block(&mut src, &mut p, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
    }

    // Headers and blocks describe the same sequence.
    let headers = src.headers_from(1, 1000);
    let blocks = src.blocks_from(1, 1000);
    assert_eq!(headers.len(), blocks.len());
    for (h, b) in headers.iter().zip(blocks.iter()) {
        assert_eq!(h.hash, b.hash, "header hash differs from block hash");
        assert_eq!(h.tx_root, b.tx_root(), "header tx_root differs from block");
    }

    // Applying the full blocks reconstructs an identical chain.
    let (mut dst, dir2) = testnet_chain("dstsync");
    dst.apply_blocks(blocks).unwrap();
    assert_eq!(
        dst.tip().hash,
        src.tip().hash,
        "block sync produced a different tip"
    );
    assert_eq!(
        dst.total_supply(),
        src.total_supply(),
        "block sync produced a different supply"
    );
    assert_eq!(
        dst.balance(&miner.address()),
        src.balance(&miner.address()),
        "balance mismatch after sync"
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

// ---------------- VeltrisHash determinism ----------------

#[test]
fn veltrishash_cpu_is_deterministic() {
    use veltris::veltrishash::VeltrisHashInput;
    let mut rng = Rng(5);
    let params = VeltrisHashParams::new(veltris::veltrishash::MIN_SCRATCHPAD_BYTES, 4);
    for _ in 0..8 {
        let mut prev = [0u8; 32];
        let mut merkle = [0u8; 32];
        for i in 0..32 {
            prev[i] = (rng.next() & 0xff) as u8;
            merkle[i] = (rng.next() & 0xff) as u8;
        }
        let input = VeltrisHashInput {
            network_magic: rng.next() as u32,
            height: rng.next(),
            prev_hash: prev,
            merkle_root: merkle,
            timestamp: rng.next(),
            nonce: rng.next(),
        };
        assert_eq!(veltris_hash(&input, &params), veltris_hash(&input, &params));
    }
}
