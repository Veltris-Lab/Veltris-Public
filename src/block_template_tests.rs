// Tests for deterministic block templates and miner integration (Phase 114).
// Included from block_template.rs via `include!`, so `super::*` items are in scope.

use super::*;
use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
use crate::block_body::{SEQUENCE_FINAL, TX_VERSION, TxInput};
use crate::block_validation::validate_header;
use crate::block_validation::{AcceptedParent, BlockValidationRequest, ValidationOutcome};
use crate::econ_block::{EconBlockOutcome, validate_economic_block};
use crate::econ_chain::{ConnectOutcome, EconomicChainConfig};
use crate::econ_mempool::MempoolConfig;
use crate::frozen_chain::GenesisSpec;
use crate::utxo::{OutPoint, Utxo, UtxoSet};
use ed25519_dalek::{Signer, SigningKey};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;
const COIN_VALUE: u64 = 1_000_000;
/// Every test grind terminates well inside this budget at the test difficulty.
const HASH_BUDGET: u64 = 100_000;

// --------------------------------------------------------------------------
// fixtures
// --------------------------------------------------------------------------

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

fn grind_genesis() -> CanonicalHeader {
    let nbits = encode_compact_target(U256::pow2(254)).unwrap();
    let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
    let mut nonce = 0u64;
    loop {
        let h = CanonicalHeader {
            height: 0,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: T0,
            nbits,
            nonce,
        };
        if hash_meets_target(&header_pow_hash(MAGIC, &h.serialize(), &cheap()), target) {
            return h;
        }
        nonce += 1;
    }
}

fn spec() -> GenesisSpec {
    GenesisSpec::from_header(grind_genesis(), MAGIC, POW_LIMIT, cheap()).unwrap()
}

fn skey(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn vk_pkh(sk: &SigningKey) -> [u8; 32] {
    pubkey_hash(&sk.verifying_key().to_bytes())
}

fn out(amount: u64, pkh: [u8; 32]) -> TxOutput {
    TxOutput {
        amount,
        output_type: 0,
        pkh,
    }
}

/// A spendable (non-coinbase) genesis coin owned by `sk`.
fn coin(amount: u64, sk: &SigningKey) -> Utxo {
    Utxo {
        amount,
        output_type: 0,
        pkh: vk_pkh(sk),
        height_created: 0,
        is_coinbase: false,
    }
}

/// The outpoint of seed coin `i`.
fn seed_op(i: u8) -> OutPoint {
    OutPoint::new([0xA0 + i; 32], 0)
}

/// A genesis UTXO set with `n` spendable coins owned by key 1. Test-only: the
/// mainnet configuration keeps an empty genesis set (no premine).
fn seed_utxos(n: u8) -> UtxoSet {
    let sk = skey(1);
    let mut set = UtxoSet::new();
    for i in 0..n {
        set.insert(seed_op(i), coin(COIN_VALUE, &sk));
    }
    set
}

fn tmp(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_tmpl_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// A chain seeded with `coins` spendable genesis coins, plus a mempool already
/// synchronized to it.
fn fixture(tag: &str, coins: u8) -> (EconomicChain, Mempool, PathBuf) {
    let base = tmp(tag);
    let chain = EconomicChain::open(
        EconomicChainConfig {
            spec: spec(),
            network_name: "test".into(),
            chain_id: MAGIC,
            pow_limit: POW_LIMIT,
            genesis_utxos: seed_utxos(coins),
        },
        &base,
    )
    .unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), chain.economic_tip().height, &[], &[]);
    (chain, mempool, base)
}

fn builder() -> BlockTemplateBuilder {
    BlockTemplateBuilder::new(TemplateConfig::for_payout([0xC0; 32]))
}

fn builder_with(f: impl FnOnce(&mut TemplateConfig)) -> BlockTemplateBuilder {
    let mut cfg = TemplateConfig::for_payout([0xC0; 32]);
    f(&mut cfg);
    BlockTemplateBuilder::new(cfg)
}

/// Build a 1-input transaction spending `(prev_txid, prev_index)` worth `spent`.
fn spend(
    sk: &SigningKey,
    prev_txid: [u8; 32],
    prev_index: u32,
    spent: u64,
    outs: Vec<TxOutput>,
) -> Transaction {
    let pk = sk.verifying_key().to_bytes();
    let pkh = pubkey_hash(&pk);
    let mut tx = Transaction {
        version: TX_VERSION,
        inputs: vec![TxInput {
            prev_txid,
            prev_index,
            pubkey: pk,
            signature: [0u8; 64],
            sequence: SEQUENCE_FINAL,
        }],
        outputs: outs,
        locktime: 0,
    };
    let cache = TxSighashCache::new(&tx);
    let sh = sighash(&tx, &cache, 0, spent, 0, &pkh, MAGIC);
    tx.inputs[0].signature = sk.sign(&sh).to_bytes();
    tx
}

/// Spend seed coin `i`, paying `fee` to the miner.
fn seed_spend(i: u8, fee: u64) -> Transaction {
    let sk = skey(1);
    spend(
        &sk,
        seed_op(i).txid,
        seed_op(i).index,
        COIN_VALUE,
        vec![out(COIN_VALUE - fee, vk_pkh(&sk))],
    )
}

fn now_for(height: u64) -> u64 {
    T0 + 600 * height
}

/// Mine and connect the next block from a freshly built template.
fn mine_one(chain: &mut EconomicChain, mempool: &mut Mempool, b: &BlockTemplateBuilder) -> ConnectOutcome {
    let h = chain.economic_tip().height + 1;
    let stop = AtomicBool::new(false);
    let (_, outcome) = mine_next_block(chain, mempool, b, now_for(h), HASH_BUDGET, &stop).unwrap();
    outcome
}

/// Structural equality over everything a template determines (it carries the
/// frozen `VeltrisHashParams`, which is not `PartialEq`).
fn same_template(a: &BlockTemplate, b: &BlockTemplate) -> bool {
    a.height == b.height
        && a.prev_hash == b.prev_hash
        && a.merkle_root == b.merkle_root
        && a.timestamp == b.timestamp
        && a.nbits == b.nbits
        && a.target == b.target
        && a.body == b.body
        && a.stats == b.stats
        && a.binding == b.binding
        && a.network_magic == b.network_magic
}

/// A manually mined side-branch block (used only to force a reorganization).
fn mine_side(
    parent: &CanonicalHeader,
    parent_hash: HeaderId,
    parent_total_work: U256,
    ancestors: &[u64],
    body: &BlockBody,
    timestamp: u64,
) -> (Vec<u8>, CanonicalHeader, HeaderId) {
    let s = spec();
    let mtp = median_time_past(ancestors);
    let anchor = s.params().anchor();
    let target_u = asert_next_target(
        anchor.target,
        anchor.height,
        anchor.time,
        parent.height,
        mtp as i64,
        POW_LIMIT,
    );
    let nbits = encode_compact_target(target_u).unwrap();
    let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
    let merkle = body.merkle_root();
    let mut nonce = 0u64;
    loop {
        let h = CanonicalHeader {
            height: parent.height + 1,
            prev_hash: parent_hash,
            merkle_root: merkle,
            timestamp: timestamp.max(mtp + 1),
            nbits,
            nonce,
        };
        let ser = h.serialize();
        let digest = header_pow_hash(MAGIC, &ser, s.pow_params());
        if hash_meets_target(&digest, target) {
            // Confirm the frozen pipeline accepts it before it is offered.
            let req = BlockValidationRequest {
                serialized_header: &ser,
                parent: AcceptedParent {
                    height: parent.height,
                    hash: parent_hash,
                },
                ancestor_timestamps: ancestors,
                parent_total_work,
                now: None,
                claimed_hash: None,
                params: s.params(),
                pow_params: s.pow_params(),
            };
            assert!(matches!(
                validate_header(&req),
                ValidationOutcome::Accepted(_)
            ));
            return (ser.to_vec(), h, digest);
        }
        nonce += 1;
    }
}

fn coinbase_body(height: u64, tag: u8) -> BlockBody {
    let mut t = [0u8; 24];
    t[0] = tag;
    t[1] = height as u8;
    BlockBody {
        transactions: vec![Transaction::new_coinbase(
            height,
            t,
            vec![out(block_subsidy(height), [0xB0; 32])],
        )],
    }
}

// ============================== positive ==============================

#[test]
fn empty_template_is_a_valid_coinbase_only_candidate() {
    let (chain, mempool, _d) = fixture("empty", 0);
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.height, 1);
    assert_eq!(t.prev_hash, chain.genesis_hash());
    assert_eq!(t.body.transactions.len(), 1);
    assert!(t.body.transactions[0].is_coinbase());
    assert_eq!(t.stats.tx_count, 0);
    assert_eq!(t.stats.total_fees, 0);
    assert_eq!(t.stats.subsidy, block_subsidy(1));
    assert_eq!(t.stats.coinbase_amount, block_subsidy(1));
    assert!(!t.stats.truncated);
    assert_eq!(t.merkle_root, t.body.merkle_root());
}

#[test]
fn single_transaction_template() {
    let (chain, mut mempool, _d) = fixture("single", 1);
    let tx = seed_spend(0, 5_000);
    let txid = tx.txid();
    mempool.admit(tx).unwrap();

    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.body.transactions.len(), 2);
    assert_eq!(t.body.transactions[1].txid(), txid);
    assert_eq!(t.stats.tx_count, 1);
    assert_eq!(t.stats.total_fees, 5_000);
    assert_eq!(t.stats.coinbase_amount, block_subsidy(1) + 5_000);
    assert_eq!(t.confirmed_txids(), vec![txid]);
}

#[test]
fn large_mempool_is_fully_selected_when_it_fits() {
    let (chain, mut mempool, _d) = fixture("large", 24);
    for i in 0..24u8 {
        mempool.admit(seed_spend(i, 1_000 + i as u64)).unwrap();
    }
    assert_eq!(mempool.len(), 24);

    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.tx_count, 24);
    assert!(!t.stats.truncated);
    let expected: u64 = (0..24u64).map(|i| 1_000 + i).sum();
    assert_eq!(t.stats.total_fees, expected);
    assert_eq!(t.stats.mempool_txs, 24);
}

#[test]
fn dependency_chain_is_ordered_parents_first() {
    let (chain, mut mempool, _d) = fixture("chain", 1);
    let sk = skey(1);
    let a = seed_spend(0, 1_000);
    let a_id = a.txid();
    let b = spend(
        &sk,
        a_id,
        0,
        COIN_VALUE - 1_000,
        vec![out(COIN_VALUE - 3_000, vk_pkh(&sk))],
    );
    let b_id = b.txid();
    let c = spend(
        &sk,
        b_id,
        0,
        COIN_VALUE - 3_000,
        vec![out(COIN_VALUE - 6_000, vk_pkh(&sk))],
    );
    let c_id = c.txid();
    // Admit out of dependency order; the mempool orphan-promotes them.
    mempool.admit(c).unwrap();
    mempool.admit(b).unwrap();
    mempool.admit(a).unwrap();
    assert_eq!(mempool.len(), 3);

    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    let order: Vec<Txid> = t.body.transactions.iter().skip(1).map(|x| x.txid()).collect();
    assert_eq!(order, vec![a_id, b_id, c_id]);
    assert_eq!(t.stats.total_fees, 6_000);
    validate_template(&t, builder().config()).unwrap();
}

#[test]
fn maximum_block_size_truncates_deterministically() {
    let (chain, mut mempool, _d) = fixture("maxsize", 8);
    for i in 0..8u8 {
        mempool.admit(seed_spend(i, 1_000)).unwrap();
    }
    // Room for the coinbase + exactly three transactions.
    let one = seed_spend(0, 1_000).serialize().len();
    let coinbase = Transaction::new_coinbase(1, [0u8; 24], vec![out(0, [0xC0; 32])])
        .serialize()
        .len();
    let cap = BODY_COUNT_PREFIX_BYTES + coinbase + 3 * one;
    let b = builder_with(|c| c.max_block_bytes = cap);

    let t = b.build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.tx_count, 3);
    assert!(t.stats.truncated);
    assert!(t.stats.body_bytes <= cap);
    validate_template(&t, b.config()).unwrap();
    // And it is still a consensus-valid block.
    let stop = AtomicBool::new(false);
    let m = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();
    validate_economic_block(chain.utxo_set(), &m.header, &m.body, MAGIC, 0).unwrap();
}

#[test]
fn maximum_block_weight_truncates() {
    let (chain, mut mempool, _d) = fixture("maxweight", 6);
    for i in 0..6u8 {
        mempool.admit(seed_spend(i, 1_000)).unwrap();
    }
    let one = seed_spend(0, 1_000).serialize().len();
    let coinbase = Transaction::new_coinbase(1, [0u8; 24], vec![out(0, [0xC0; 32])])
        .serialize()
        .len();
    let b = builder_with(|c| c.max_block_weight = BODY_COUNT_PREFIX_BYTES + coinbase + 2 * one);

    let t = b.build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.tx_count, 2);
    assert_eq!(t.stats.weight, t.stats.body_bytes);
    assert!(t.stats.weight <= b.config().max_block_weight);
    assert!(t.stats.truncated);
}

#[test]
fn maximum_transaction_count_is_respected() {
    let (chain, mut mempool, _d) = fixture("maxtxs", 6);
    for i in 0..6u8 {
        mempool.admit(seed_spend(i, 1_000)).unwrap();
    }
    let b = builder_with(|c| c.max_block_txs = 4); // coinbase + 3
    let t = b.build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.body.transactions.len(), 4);
    assert_eq!(t.stats.tx_count, 3);
    assert!(t.stats.truncated);
    validate_template(&t, b.config()).unwrap();
}

#[test]
fn coinbase_reward_follows_the_frozen_schedule() {
    let (chain, mempool, _d) = fixture("reward", 0);
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.subsidy, block_subsidy(1));
    assert_eq!(t.body.transactions[0].outputs[0].amount, block_subsidy(1));
    assert_eq!(t.body.transactions[0].coinbase_height(), Some(1));
    assert_eq!(t.body.transactions[0].outputs[0].pkh, [0xC0; 32]);
}

#[test]
fn forgoing_fees_is_valid_and_reduces_the_claim() {
    let (chain, mut mempool, _d) = fixture("nofees", 1);
    mempool.admit(seed_spend(0, 7_000)).unwrap();
    let b = builder_with(|c| c.claim_fees = false);
    let t = b.build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.total_fees, 7_000);
    assert_eq!(t.stats.coinbase_amount, block_subsidy(1));

    let stop = AtomicBool::new(false);
    let m = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();
    let o = validate_economic_block(chain.utxo_set(), &m.header, &m.body, MAGIC, 0).unwrap();
    assert_eq!(o.total_fees, 7_000);
    // Forgone fees are burned: net issuance is below the subsidy.
    assert_eq!(o.net_issuance, block_subsidy(1) as i128 - 7_000);
}

#[test]
fn fee_accounting_matches_the_mempool() {
    let (chain, mut mempool, _d) = fixture("fees", 5);
    let mut expected = 0u64;
    for i in 0..5u8 {
        let fee = 900 + 37 * i as u64;
        mempool.admit(seed_spend(i, fee)).unwrap();
        expected += fee;
    }
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.total_fees, expected);

    let summed: u64 = t
        .body
        .transactions
        .iter()
        .skip(1)
        .map(|x| mempool.entry(&x.txid()).unwrap().fee)
        .sum();
    assert_eq!(summed, expected);

    // Consensus agrees on the fee total.
    let stop = AtomicBool::new(false);
    let m = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();
    let o = validate_economic_block(chain.utxo_set(), &m.header, &m.body, MAGIC, 0).unwrap();
    assert_eq!(o.total_fees, expected);
    assert_eq!(o.coinbase_amount, t.stats.coinbase_amount);
}

#[test]
fn template_regenerates_after_the_tip_changes() {
    let (mut chain, mut mempool, _d) = fixture("regen", 2);
    mempool.admit(seed_spend(0, 2_000)).unwrap();
    let b = builder();
    let first = b.build(&chain, &mempool, now_for(1)).unwrap();
    assert!(!first.is_stale(&chain, &mempool));

    assert_eq!(mine_one(&mut chain, &mut mempool, &b), ConnectOutcome::Extended { new_height: 1 });

    // The old template no longer describes the chain; a fresh one builds on the
    // new tip.
    assert!(first.is_stale(&chain, &mempool));
    let second = b.build(&chain, &mempool, now_for(2)).unwrap();
    assert_eq!(second.height, 2);
    assert_eq!(second.prev_hash, chain.economic_tip().hash);
    assert_ne!(second.prev_hash, first.prev_hash);
}

#[test]
fn a_mempool_change_alone_makes_a_template_stale() {
    let (chain, mut mempool, _d) = fixture("mpchange", 2);
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    assert!(!t.is_stale(&chain, &mempool));
    mempool.admit(seed_spend(0, 1_000)).unwrap();
    assert!(t.is_stale(&chain, &mempool));
}

#[test]
fn mining_a_chain_of_template_blocks_advances_the_tip() {
    let (mut chain, mut mempool, _d) = fixture("multi", 3);
    let b = builder();
    for i in 0..3u8 {
        mempool.admit(seed_spend(i, 1_500)).unwrap();
        let h = chain.economic_tip().height + 1;
        assert_eq!(
            mine_one(&mut chain, &mut mempool, &b),
            ConnectOutcome::Extended { new_height: h }
        );
        // Each block confirmed exactly the transaction that was pending.
        assert!(mempool.is_empty());
    }
    assert_eq!(chain.economic_tip().height, 3);
    chain.verify_replay().unwrap();
}

#[test]
fn disconnect_restores_transactions_into_the_next_template() {
    let (mut chain, mut mempool, _d) = fixture("disc", 1);
    let tx = seed_spend(0, 4_000);
    let txid = tx.txid();
    mempool.admit(tx.clone()).unwrap();
    let b = builder();
    mine_one(&mut chain, &mut mempool, &b);
    assert!(mempool.is_empty());

    // The state a disconnect leaves behind: the tip back at the parent, with the
    // block's transactions handed back for reconsideration.
    let (before, mut restored_pool, _d2) = fixture("disc_parent", 1);
    resync_mempool(&before, &mut restored_pool, &[], &[tx]);
    assert!(restored_pool.contains(&txid));

    // The next template on that tip includes the restored transaction again.
    let t = b.build(&before, &restored_pool, now_for(1)).unwrap();
    assert_eq!(t.height, 1);
    assert_eq!(t.confirmed_txids(), vec![txid]);
    assert_eq!(t.stats.total_fees, 4_000);
    validate_template(&t, b.config()).unwrap();
}

#[test]
fn reorganization_rebuilds_the_template_on_the_new_tip() {
    let (mut chain, mut mempool, _d) = fixture("reorg", 1);
    let tx = seed_spend(0, 4_000);
    let txid = tx.txid();
    mempool.admit(tx.clone()).unwrap();
    let b = builder();
    mine_one(&mut chain, &mut mempool, &b);
    assert_eq!(chain.economic_tip().height, 1);
    assert!(mempool.is_empty());

    // A heavier competing branch forked at genesis: two coinbase-only blocks.
    let s = spec();
    let g = s.header();
    let g_hash = chain.genesis_hash();
    let g_work = chain.frozen_chain().total_work();
    let body1 = coinbase_body(1, 0x11);
    let (ser1, h1, hash1) = mine_side(&g, g_hash, g_work, &[g.timestamp], &body1, T0 + 100);
    chain.connect_block(&ser1, body1).unwrap();
    let work1 = {
        // Work of the side branch's first block: recomputed by the coordinator; the
        // second block only needs the parent header/hash to be known.
        chain.frozen_chain().total_work()
    };
    let body2 = coinbase_body(2, 0x22);
    let (ser2, _h2, hash2) = mine_side(
        &h1,
        hash1,
        work1,
        &[g.timestamp, h1.timestamp],
        &body2,
        T0 + 200,
    );
    let outcome = chain.connect_block(&ser2, body2).unwrap();
    assert!(matches!(outcome, ConnectOutcome::Reorganized { .. }), "{outcome:?}");
    assert_eq!(chain.economic_tip().hash, hash2);
    assert_eq!(chain.economic_tip().height, 2);

    // Resynchronize: the disconnected transaction is valid again and re-enters the
    // next template on the new tip.
    resync_mempool(&chain, &mut mempool, &[], &[tx]);
    assert!(mempool.contains(&txid));
    let t = b.build(&chain, &mempool, now_for(3)).unwrap();
    assert_eq!(t.height, 3);
    assert_eq!(t.prev_hash, hash2);
    assert_eq!(t.confirmed_txids(), vec![txid]);
    validate_template(&t, b.config()).unwrap();
}

// ============================== negative ==============================

#[test]
fn dependency_violation_is_detected() {
    let (chain, mut mempool, _d) = fixture("depviol", 1);
    let sk = skey(1);
    let a = seed_spend(0, 1_000);
    let a_id = a.txid();
    let b = spend(
        &sk,
        a_id,
        0,
        COIN_VALUE - 1_000,
        vec![out(COIN_VALUE - 3_000, vk_pkh(&sk))],
    );
    mempool.admit(a).unwrap();
    mempool.admit(b).unwrap();
    let bl = builder();
    let mut t = bl.build(&chain, &mempool, now_for(1)).unwrap();
    assert_eq!(t.stats.tx_count, 2);
    // Swap the child ahead of its parent.
    t.body.transactions.swap(1, 2);
    t.merkle_root = t.body.merkle_root();
    match validate_template(&t, bl.config()) {
        Err(TemplateError::DependencyViolation {
            tx_index,
            missing_parent,
        }) => {
            assert_eq!(tx_index, 1);
            assert_eq!(missing_parent, a_id);
        }
        other => panic!("expected a dependency violation, got {other:?}"),
    }
}

#[test]
fn oversized_template_is_rejected() {
    let (chain, mut mempool, _d) = fixture("oversize", 3);
    for i in 0..3u8 {
        mempool.admit(seed_spend(i, 1_000)).unwrap();
    }
    let bl = builder();
    let t = bl.build(&chain, &mempool, now_for(1)).unwrap();
    let tight = TemplateConfig {
        max_block_bytes: t.stats.body_bytes - 1,
        ..*bl.config()
    };
    match validate_template(&t, &tight) {
        Err(TemplateError::ResourceLimit { what, got, max }) => {
            assert_eq!(what, "block_bytes");
            assert_eq!(got, t.stats.body_bytes);
            assert_eq!(max, t.stats.body_bytes - 1);
        }
        other => panic!("expected a resource limit, got {other:?}"),
    }
}

#[test]
fn invalid_fee_accounting_is_rejected() {
    let (chain, mut mempool, _d) = fixture("badfee", 1);
    mempool.admit(seed_spend(0, 5_000)).unwrap();
    let bl = builder();
    let mut t = bl.build(&chain, &mempool, now_for(1)).unwrap();
    // Claim more than `subsidy + fees` without updating the accounting.
    t.body.transactions[0].outputs[0].amount += 1;
    t.stats.coinbase_amount += 1;
    t.merkle_root = t.body.merkle_root();
    t.stats.body_bytes = t.body.serialize().len();
    t.stats.weight = t.stats.body_bytes;
    assert_eq!(validate_template(&t, bl.config()), Err(TemplateError::FeeOverflow));

    // And the stats must describe the body they claim to.
    let mut t2 = bl.build(&chain, &mempool, now_for(1)).unwrap();
    t2.stats.coinbase_amount -= 1;
    assert_eq!(validate_template(&t2, bl.config()), Err(TemplateError::FeeOverflow));
}

#[test]
fn resource_exhaustion_leaves_no_room_for_the_coinbase() {
    let (chain, mempool, _d) = fixture("exhaust", 0);
    // No slot for even the coinbase.
    let b0 = builder_with(|c| c.max_block_txs = 0);
    match b0.build(&chain, &mempool, now_for(1)) {
        Err(TemplateError::ResourceLimit { what, .. }) => assert_eq!(what, "block_txs"),
        other => panic!("expected a resource limit, got {other:?}"),
    }
    // No byte budget for the coinbase.
    let b1 = builder_with(|c| c.max_block_bytes = 8);
    match b1.build(&chain, &mempool, now_for(1)) {
        Err(TemplateError::ResourceLimit { what, max, .. }) => {
            assert_eq!(what, "block_bytes");
            assert_eq!(max, 8);
        }
        other => panic!("expected a resource limit, got {other:?}"),
    }
    // No weight budget for the coinbase.
    let b2 = builder_with(|c| c.max_block_weight = 8);
    match b2.build(&chain, &mempool, now_for(1)) {
        Err(TemplateError::ResourceLimit { what, .. }) => assert_eq!(what, "block_weight"),
        other => panic!("expected a resource limit, got {other:?}"),
    }
}

#[test]
fn a_stale_template_is_never_submitted() {
    let (mut chain, mut mempool, _d) = fixture("stale", 2);
    let b = builder();
    let t = b.build(&chain, &mempool, now_for(1)).unwrap();
    let stop = AtomicBool::new(false);
    let m = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();

    // The tip moves while that candidate was being mined.
    mine_one(&mut chain, &mut mempool, &b);

    match submit_template_if_current(&mut chain, &mut mempool, &t, &m) {
        Err(MineError::Template(TemplateError::Stale {
            expected_parent,
            actual_parent,
        })) => {
            assert_eq!(expected_parent, t.binding.parent_hash);
            assert_eq!(actual_parent, chain.economic_tip().hash);
            assert_ne!(expected_parent, actual_parent);
        }
        other => panic!("expected a stale template, got {other:?}"),
    }
    // The chain did not move because of the stale candidate.
    assert_eq!(chain.economic_tip().height, 1);
}

#[test]
fn an_empty_mempool_can_be_refused_by_policy() {
    let (chain, mut mempool, _d) = fixture("emptypol", 1);
    let b = builder_with(|c| c.allow_empty = false);
    assert_eq!(
        b.build(&chain, &mempool, now_for(1)).unwrap_err(),
        TemplateError::EmptyMempool
    );
    mempool.admit(seed_spend(0, 1_000)).unwrap();
    assert!(b.build(&chain, &mempool, now_for(1)).is_ok());
}

#[test]
fn a_mempool_on_a_different_height_is_a_chain_mismatch() {
    let (mut chain, mut mempool, _d) = fixture("mismatch", 2);
    let b = builder();
    mine_one(&mut chain, &mut mempool, &b);
    // Deliberately roll the mempool back without touching the chain.
    mempool.update_chain(seed_utxos(2), 0, &[], &[]);
    match b.build(&chain, &mempool, now_for(2)) {
        Err(TemplateError::ChainMismatch {
            chain_height,
            mempool_height,
        }) => {
            assert_eq!(chain_height, 1);
            assert_eq!(mempool_height, 0);
        }
        other => panic!("expected a chain mismatch, got {other:?}"),
    }
}

#[test]
fn a_nonce_that_misses_the_target_assembles_nothing() {
    let (chain, mempool, _d) = fixture("badnonce", 0);
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    let mt = t.mining_template();
    let mut miss = None;
    for n in 0..HASH_BUDGET {
        if mt.check_nonce(n).is_none() {
            miss = Some(n);
            break;
        }
    }
    let miss = miss.expect("some nonce must miss the target");
    assert!(t.assemble(miss).is_none());

    // An exhausted budget reports how much work was done and yields no block.
    let stop = AtomicBool::new(false);
    match grind(&mt, miss, 1, &stop) {
        GrindOutcome::Exhausted { hashes } => assert_eq!(hashes, 1),
        other => panic!("expected exhaustion, got {other:?}"),
    }
    // Cancellation is observed between nonces and produces nothing.
    let cancelled = AtomicBool::new(true);
    match grind(&mt, 0, HASH_BUDGET, &cancelled) {
        GrindOutcome::Interrupted { hashes } => assert_eq!(hashes, 0),
        other => panic!("expected an interruption, got {other:?}"),
    }
}

// ============================== property ==============================

#[test]
fn property_identical_chain_and_mempool_yield_identical_templates() {
    let (chain, mut mempool, _d) = fixture("propsame", 6);
    for i in 0..6u8 {
        mempool.admit(seed_spend(i, 1_000 + 11 * i as u64)).unwrap();
    }
    let b = builder();
    let a = b.build(&chain, &mempool, now_for(1)).unwrap();
    let c = b.build(&chain, &mempool, now_for(1)).unwrap();
    assert!(same_template(&a, &c));
    assert_eq!(a.body.serialize(), c.body.serialize());
}

#[test]
fn property_ordering_is_independent_of_arrival_order() {
    let (chain, mut forward, _d) = fixture("propfwd", 6);
    let txs: Vec<Transaction> = (0..6u8).map(|i| seed_spend(i, 1_000 + 13 * i as u64)).collect();
    for tx in &txs {
        forward.admit(tx.clone()).unwrap();
    }
    let mut reverse = Mempool::new(MempoolConfig::default(), MAGIC);
    reverse.update_chain(chain.utxo_set().clone(), chain.economic_tip().height, &[], &[]);
    for tx in txs.iter().rev() {
        reverse.admit(tx.clone()).unwrap();
    }
    let b = builder();
    let a = b.build(&chain, &forward, now_for(1)).unwrap();
    let c = b.build(&chain, &reverse, now_for(1)).unwrap();
    assert!(same_template(&a, &c));
}

#[test]
fn property_template_validates_through_economic_consensus() {
    let (chain, mut mempool, _d) = fixture("propvalid", 4);
    for i in 0..4u8 {
        mempool.admit(seed_spend(i, 2_000)).unwrap();
    }
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();
    let stop = AtomicBool::new(false);
    let m = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();
    let o = validate_economic_block(
        chain.utxo_set(),
        &m.header,
        &m.body,
        MAGIC,
        chain.economic_tip().cumulative_issuance,
    )
    .unwrap();
    assert_eq!(o.total_fees, t.stats.total_fees);
    assert_eq!(o.subsidy, t.stats.subsidy);
    assert_eq!(o.coinbase_amount, t.stats.coinbase_amount);
    assert_eq!(o.net_issuance, t.stats.subsidy as i128);
}

#[test]
fn property_regeneration_converges_after_a_reorganization() {
    // Two nodes reach the same tip by different paths; their templates agree.
    let (mut a_chain, mut a_pool, _d1) = fixture("conv_a", 2);
    let (mut b_chain, mut b_pool, _d2) = fixture("conv_b", 2);
    let b = builder();
    for _ in 0..2 {
        mine_one(&mut a_chain, &mut a_pool, &b);
    }
    // The second node receives the same blocks instead of mining them.
    for h in 1..=2u64 {
        let hash = a_chain.frozen_chain().block_hashes()[h as usize];
        let header = a_chain.header_by_hash(&hash).unwrap();
        let body = a_chain.body_by_hash(&hash).unwrap();
        b_chain.connect_block(&header.serialize(), body).unwrap();
    }
    resync_mempool(&b_chain, &mut b_pool, &[], &[]);
    assert_eq!(a_chain.economic_tip().hash, b_chain.economic_tip().hash);

    let ta = b.build(&a_chain, &a_pool, now_for(3)).unwrap();
    let tb = b.build(&b_chain, &b_pool, now_for(3)).unwrap();
    assert!(same_template(&ta, &tb));
}

// ============================ miner regression ============================

#[test]
fn miner_regression_a_mined_template_is_accepted_unchanged() {
    let (mut chain, mut mempool, _d) = fixture("minereg", 3);
    for i in 0..3u8 {
        mempool.admit(seed_spend(i, 2_500)).unwrap();
    }
    let b = builder();
    let t = b.build(&chain, &mempool, now_for(1)).unwrap();

    // Independently compute what consensus should produce for this candidate.
    let stop = AtomicBool::new(false);
    let mined = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();
    let expected = validate_economic_block(chain.utxo_set(), &mined.header, &mined.body, MAGIC, 0)
        .expect("the template must be consensus valid");

    // The miner changed nothing but the nonce.
    assert_eq!(mined.header.height, t.height);
    assert_eq!(mined.header.prev_hash, t.prev_hash);
    assert_eq!(mined.header.merkle_root, t.merkle_root);
    assert_eq!(mined.header.timestamp, t.timestamp);
    assert_eq!(mined.header.nbits, t.nbits);
    assert_eq!(mined.body, t.body);
    assert_eq!(mined.serialized_header.len(), HEADER_LEN);

    let outcome = submit_template_if_current(&mut chain, &mut mempool, &t, &mined).unwrap();
    assert_eq!(outcome, ConnectOutcome::Extended { new_height: 1 });

    // Fees, issuance, and the UTXO set are exactly what validation predicted.
    let tip = chain.economic_tip();
    assert_eq!(tip.hash, mined.hash);
    assert_eq!(tip.cumulative_issuance, expected.cumulative_issuance_after);
    assert_eq!(tip.cumulative_issuance, t.stats.subsidy);
    assert_eq!(expected.total_fees, t.stats.total_fees);
    assert_eq!(tip.utxo_commitment, expected.child.commitment());
    // Replay from genesis reproduces the same state.
    chain.verify_replay().unwrap();
    // The mined transactions left the mempool; nothing else did.
    assert!(mempool.is_empty());
}

// ============================== regression ==============================

#[test]
fn regression_consensus_constants_are_unchanged() {
    assert_eq!(HEADER_LEN, 92);
    assert_eq!(MAX_BLOCK_BODY_BYTES, 1_000_000);
    assert_eq!(crate::econ_block::COINBASE_MATURITY, 100);
    assert_eq!(block_subsidy(0), 0);
    assert_eq!(block_subsidy(1), crate::types::INITIAL_BLOCK_REWARD_STARDUST);
    assert_eq!(
        block_subsidy(210_000),
        crate::types::INITIAL_BLOCK_REWARD_STARDUST
    );
    assert_eq!(
        block_subsidy(210_001),
        crate::types::INITIAL_BLOCK_REWARD_STARDUST / 2
    );
}

#[test]
fn regression_serialization_is_unchanged() {
    let (chain, mut mempool, _d) = fixture("serreg", 2);
    mempool.admit(seed_spend(0, 1_000)).unwrap();
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();

    // The body is the unique canonical encoding and the header commits to it.
    let bytes = t.body.serialize();
    assert_eq!(BlockBody::deserialize(&bytes).unwrap(), t.body);
    assert_eq!(t.merkle_root, t.body.merkle_root());
    for tx in &t.body.transactions {
        let raw = tx.serialize();
        assert_eq!(&Transaction::deserialize(&raw).unwrap(), tx);
    }
    // Header serialization round-trips at the frozen width.
    let h = t.header_with_nonce(7);
    let ser = h.serialize();
    assert_eq!(ser.len(), HEADER_LEN);
    assert_eq!(CanonicalHeader::deserialize(&ser).unwrap(), h);
}

#[test]
fn regression_building_a_template_changes_neither_mempool_nor_network_state() {
    let (chain, mut mempool, _d) = fixture("nomut", 4);
    for i in 0..4u8 {
        mempool.admit(seed_spend(i, 1_200)).unwrap();
    }
    let before_stats = mempool.stats();
    let before_relay = mempool.pending_relay();
    let before_fp = mempool_fingerprint(&mempool);
    let before_tip = chain.economic_tip();

    let b = builder();
    let t1 = b.build(&chain, &mempool, now_for(1)).unwrap();
    let t2 = b.build(&chain, &mempool, now_for(1)).unwrap();

    assert_eq!(mempool.stats(), before_stats);
    assert_eq!(mempool.pending_relay(), before_relay);
    assert_eq!(mempool_fingerprint(&mempool), before_fp);
    assert_eq!(chain.economic_tip(), before_tip);
    assert!(same_template(&t1, &t2));
    // The relay inventory the transaction-relay layer serves is untouched.
    assert_eq!(before_relay.txids.len(), 4);
}

#[test]
fn regression_economic_validation_is_unchanged() {
    // The same block validates identically whether it came from a template or was
    // assembled by hand.
    let (chain, mut mempool, _d) = fixture("econreg", 1);
    let tx = seed_spend(0, 3_000);
    mempool.admit(tx.clone()).unwrap();
    let t = builder().build(&chain, &mempool, now_for(1)).unwrap();

    let manual = BlockBody {
        transactions: vec![
            Transaction::new_coinbase(
                1,
                [0u8; 24],
                vec![out(block_subsidy(1) + 3_000, [0xC0; 32])],
            ),
            tx,
        ],
    };
    assert_eq!(manual, t.body);

    let stop = AtomicBool::new(false);
    let m = mine_template(&t, 0, HASH_BUDGET, &stop).unwrap();
    let from_template =
        validate_economic_block(chain.utxo_set(), &m.header, &m.body, MAGIC, 0).unwrap();
    let from_manual =
        validate_economic_block(chain.utxo_set(), &m.header, &manual, MAGIC, 0).unwrap();
    assert_eq!(from_template, from_manual);
}

// ---- the post-subsidy coinbase ----

const AFTER: u64 = crate::types::FINAL_SUBSIDY_HEIGHT + 1;

/// Economic validation of `[coinbase, txs...]` at `height` over the seed coins,
/// with the supply already at the cap (as it is after the subsidy).
fn validate_at(height: u64, coinbase: Transaction, txs: Vec<Transaction>) -> EconBlockOutcome {
    let mut transactions = vec![coinbase];
    transactions.extend(txs);
    let body = BlockBody { transactions };
    let header = CanonicalHeader {
        height,
        prev_hash: [0u8; 32],
        merkle_root: body.merkle_root(),
        timestamp: 0,
        nbits: 0,
        nonce: 0,
    };
    validate_economic_block(&seed_utxos(2), &header, &body, MAGIC, crate::MAX_SUPPLY_STARDUST)
        .expect("consensus accepts the template's block")
}

#[test]
fn after_the_subsidy_a_fee_less_template_proposes_an_empty_coinbase() {
    let cfg = TemplateConfig::default();
    let cap = crate::MAX_SUPPLY_STARDUST;
    let (cb, claim) = template_coinbase(AFTER, &cfg, block_subsidy(AFTER), 0, cap).unwrap();
    assert_eq!(claim, 0);
    assert!(cb.is_coinbase());
    assert_eq!(cb.coinbase_height(), Some(AFTER));
    assert!(cb.outputs.is_empty(), "no outputs, never a zero-value one");
    let o = validate_at(AFTER, cb, vec![]);
    assert_eq!((o.coinbase_amount, o.net_issuance), (0, 0));
    assert_eq!(o.cumulative_issuance_after, cap);
}

#[test]
fn after_the_subsidy_a_template_claims_the_fees_in_one_output() {
    let cfg = TemplateConfig::default();
    let pay = seed_spend(0, 7_000);
    let (cb, claim) =
        template_coinbase(AFTER, &cfg, 0, 7_000, crate::MAX_SUPPLY_STARDUST).unwrap();
    assert_eq!(claim, 7_000);
    assert_eq!(cb.outputs.len(), 1);
    assert_eq!(cb.outputs[0].amount, 7_000);
    assert_eq!(cb.outputs[0].pkh, cfg.payout_pkh);
    let o = validate_at(AFTER, cb, vec![pay]);
    assert_eq!((o.total_fees, o.coinbase_amount, o.net_issuance), (7_000, 7_000, 0));
}

#[test]
fn after_the_subsidy_forgoing_every_fee_is_refused_rather_than_proposed() {
    let cfg = TemplateConfig {
        claim_fees: false,
        ..TemplateConfig::default()
    };
    // Neither a zero-value output nor an empty coinbase: consensus would refuse
    // both while the block has fees, so the builder says so instead.
    assert_eq!(
        template_coinbase(AFTER, &cfg, 0, 7_000, crate::MAX_SUPPLY_STARDUST).unwrap_err(),
        TemplateError::ForgoneReward { ceiling: 7_000 }
    );
    // With no fees there is nothing to forgo: the empty coinbase stands.
    let (cb, _) = template_coinbase(AFTER, &cfg, 0, 0, crate::MAX_SUPPLY_STARDUST).unwrap();
    assert!(cb.outputs.is_empty());
}

#[test]
fn while_a_subsidy_exists_forgoing_fees_still_claims_the_subsidy() {
    let cfg = TemplateConfig {
        claim_fees: false,
        ..TemplateConfig::default()
    };
    let (cb, claim) = template_coinbase(5, &cfg, block_subsidy(5), 7_000, 0).unwrap();
    assert_eq!(claim, block_subsidy(5));
    assert_eq!(cb.outputs.len(), 1);
    assert_eq!(cb.outputs[0].amount, block_subsidy(5));
}

#[test]
fn while_a_subsidy_exists_a_template_pays_subsidy_and_fees_in_one_output() {
    let cfg = TemplateConfig::default();
    let (cb, claim) = template_coinbase(5, &cfg, block_subsidy(5), 1_000, 0).unwrap();
    assert_eq!(claim, block_subsidy(5) + 1_000);
    assert_eq!(cb.outputs.len(), 1);
    assert_eq!(cb.outputs[0].amount, claim);
    assert_eq!(cb.outputs[0].pkh, cfg.payout_pkh);
    assert_eq!(cb.outputs[0].output_type, cfg.payout_output_type);
}

#[test]
#[cfg(cuda)]
fn gpu_mined_economic_block_connects() {
    use crate::economic_gpu::mine_template_gpu;

    let (mut chain, mut mempool, dir) = fixture("gpu_block", 0);
    let b = builder();
    let height = chain.economic_tip().height + 1;

    // Build a genuine economic block template.
    let template = b.build(&chain, &mempool, now_for(height)).unwrap();

    let stop = AtomicBool::new(false);

    // Search for a valid nonce using CUDA.
    let mined = mine_template_gpu(
        &template,
        0,
        HASH_BUDGET,
        &stop,
    ).expect("GPU mining failed");

    // Independently verify the completed block using CPU consensus.
    let verified = template.assemble(mined.nonce)
        .expect("CPU consensus rejected GPU-mined block");

    assert_eq!(mined.hash, verified.hash);
    assert_eq!(mined.serialized_header, verified.serialized_header);

    // Submit through the normal economic blockchain validation pipeline.
    let outcome = submit_template_if_current(
        &mut chain,
        &mut mempool,
        &template,
        &mined,
    ).expect("Blockchain rejected GPU-mined block");

    assert_eq!(chain.economic_tip().height, height);

    println!("GPU-mined economic block accepted: {outcome:?}");

    drop(chain);
    let _ = std::fs::remove_dir_all(dir);
}
