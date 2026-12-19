// Tests for the deterministic explorer backend (Phase 117).

use super::rebuild::{
    connect_block, cumulative_work, disconnect_block, rebuild_from_chain, sync_to_chain,
    update_to_chain, verify_against_chain,
};
use super::store;
use super::{
    CorruptReason, Explorer, ExplorerConfig, ExplorerError, RebuildReason, VerificationFailure,
};

use crate::block_body::{BlockBody, Transaction, TxOutput};
use crate::block_template::{BlockTemplateBuilder, TemplateConfig, mine_template};
use crate::econ_address::{Address, AddressNetwork};
use crate::econ_block::{COINBASE_MATURITY, block_subsidy};
use crate::econ_chain::{ConnectOutcome, EconomicChain, EconomicChainConfig};
use crate::econ_mempool::{Mempool, MempoolConfig};
use crate::econ_wallet::{SpendRequest, Wallet};
use crate::frozen_chain::GenesisSpec;
use crate::header::CanonicalHeader;
use crate::u256::U256;
use crate::utxo::{OutPoint, Utxo, UtxoSet};
use crate::veltrishash::VeltrisHashParams;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;
const NET: AddressNetwork = AddressNetwork::Testnet;
const COIN: u64 = 1_000_000;
const KEY: u8 = 21;
const HASH_BUDGET: u64 = 100_000;

// --------------------------------------------------------------------------
// fixtures
// --------------------------------------------------------------------------

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

fn grind_genesis() -> CanonicalHeader {
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::pow_compare::hash_meets_target;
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

/// A directory no other run can collide with (pids are recycled on Windows and
/// these outlive the run — the Phase-115 lesson).
fn tmpdir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_expl_{tag}_{}_{}_{}",
        std::process::id(),
        nanos,
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn pkh_of(seed: u8) -> [u8; 32] {
    let pk = ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
        .verifying_key()
        .to_bytes();
    crate::authorization::pubkey_hash(&pk)
}

fn addr_of(seed: u8) -> Address {
    Address::p2pkh(NET, pkh_of(seed))
}

fn seed_utxos(seed: u8, n: u8) -> UtxoSet {
    let mut set = UtxoSet::new();
    for i in 0..n {
        set.insert(
            OutPoint::new([0xA0 + i; 32], 0),
            Utxo {
                amount: COIN,
                output_type: 0,
                pkh: pkh_of(seed),
                height_created: 0,
                is_coinbase: false,
            },
        );
    }
    set
}

fn seed_op(i: u8) -> OutPoint {
    OutPoint::new([0xA0 + i; 32], 0)
}

fn chain_config(coins: u8) -> EconomicChainConfig {
    EconomicChainConfig {
        spec: spec(),
        network_name: "test".into(),
        chain_id: MAGIC,
        pow_limit: POW_LIMIT,
        genesis_utxos: seed_utxos(KEY, coins),
    }
}

fn explorer_config() -> ExplorerConfig {
    ExplorerConfig {
        pow_limit: POW_LIMIT,
        network: NET,
    }
}

/// A chain + wallet + mempool + template builder, all synchronized.
struct Node {
    chain: EconomicChain,
    mempool: Mempool,
    wallet: Wallet,
    builder: BlockTemplateBuilder,
    coins: u8,
    #[allow(dead_code)]
    dir: PathBuf,
}

fn node(tag: &str, coins: u8) -> Node {
    let dir = tmpdir(tag);
    let chain = EconomicChain::open(chain_config(coins), &dir).unwrap();
    let mut wallet = Wallet::new(NET, MAGIC);
    wallet.import_private_key([KEY; 32], "primary").unwrap();
    wallet.sync_from_chain_state(&chain);
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(
        chain.utxo_set().clone(),
        chain.economic_tip().height,
        &[],
        &[],
    );
    wallet.sync_mempool(&mempool);
    let builder = BlockTemplateBuilder::new(TemplateConfig::for_payout(pkh_of(KEY)));
    Node {
        chain,
        mempool,
        wallet,
        builder,
        coins,
        dir,
    }
}

impl Node {
    fn genesis_utxos(&self) -> UtxoSet {
        seed_utxos(KEY, self.coins)
    }

    /// Mine and connect one block, returning what the explorer needs to index it.
    fn mine(&mut self) -> (CanonicalHeader, [u8; 32], BlockBody) {
        let height = self.chain.economic_tip().height + 1;
        let template = self
            .builder
            .build(&self.chain, &self.mempool, T0 + 600 * height)
            .unwrap();
        let stop = AtomicBool::new(false);
        let mined = mine_template(&template, 0, HASH_BUDGET, &stop).unwrap();
        let confirmed: Vec<[u8; 32]> = mined
            .body
            .transactions
            .iter()
            .skip(1)
            .map(|t| t.txid())
            .collect();
        let out = self
            .chain
            .connect_block(&mined.serialized_header, mined.body.clone())
            .unwrap();
        assert_eq!(out, ConnectOutcome::Extended { new_height: height });
        crate::block_template::resync_mempool(&self.chain, &mut self.mempool, &confirmed, &[]);
        self.wallet.connect_block(height, mined.hash, &mined.body);
        self.wallet.sync_mempool(&self.mempool);
        (mined.header, mined.hash, mined.body)
    }

    /// Queue a payment so the next block carries a real transaction.
    fn pay(&mut self, to: u8, amount: u64) -> [u8; 32] {
        let (_, tx) = self
            .wallet
            .create_transaction(&SpendRequest::pay(&addr_of(to), amount))
            .unwrap();
        let txid = tx.txid();
        self.wallet.submit(&mut self.mempool, &tx).unwrap();
        txid
    }
}

/// An explorer indexed incrementally as `blocks` blocks are mined.
fn indexed(tag: &str, coins: u8, blocks: usize) -> (Node, Explorer) {
    let mut n = node(tag, coins);
    let mut e = Explorer::new(explorer_config());
    let headers = n.chain.frozen_chain().headers();
    let hashes = n.chain.frozen_chain().block_hashes();
    super::rebuild::connect_genesis(&mut e, &headers[0], hashes[0], cumulative_work(&n.chain, 0));
    e.seed_genesis(&n.genesis_utxos());
    for _ in 0..blocks {
        let (header, hash, body) = n.mine();
        let work = cumulative_work(&n.chain, header.height);
        connect_block(&mut e, &header, hash, &body, work).unwrap();
    }
    (n, e)
}

// ============================== positive ==============================

#[test]
fn blocks_are_indexed_by_height_and_hash() {
    let (n, e) = indexed("blocks", 1, 3);
    assert_eq!(e.tip_height(), 3);
    assert_eq!(e.blocks().len(), 4); // genesis + 3

    for height in 0..=3u64 {
        let record = e.block_at(height).unwrap();
        assert_eq!(record.height, height);
        assert_eq!(e.block(&record.hash).unwrap(), record);
        // The record matches the canonical header exactly.
        let header = n.chain.header_by_hash(&record.hash).unwrap();
        assert_eq!(record.timestamp, header.timestamp);
        assert_eq!(record.nbits, header.nbits);
        if height > 0 {
            assert_eq!(record.parent, header.prev_hash);
        }
        assert!(record.difficulty(POW_LIMIT).is_some());
    }
    // Genesis is bodyless; each mined block carries its coinbase.
    assert_eq!(e.block_at(0).unwrap().tx_count, 0);
    assert_eq!(e.block_at(0).unwrap().size, 0);
    assert_eq!(e.block_at(1).unwrap().tx_count, 1);
    assert!(e.block_at(1).unwrap().size > 0);
    assert_eq!(e.block_at(1).unwrap().coinbase_value, block_subsidy(1));

    // Latest and ranges.
    let latest = e.blocks().latest(2);
    assert_eq!(latest.len(), 2);
    assert_eq!(latest[0].height, 3);
    assert_eq!(latest[1].height, 2);
    let range: Vec<u64> = e.blocks().range(1, 2).iter().map(|b| b.height).collect();
    assert_eq!(range, vec![1, 2]);
    assert!(e.blocks().range(3, 1).is_empty());
    assert_eq!(e.blocks().range(0, 99).len(), 4);
    assert_eq!(e.blocks().tip().unwrap().height, 3);
}

#[test]
fn transactions_are_indexed_with_fees_and_confirmations() {
    let (mut n, mut e) = indexed("txs", 2, 0);
    let txid = n.pay(7, 400_000);
    let (header, hash, body) = n.mine();
    connect_block(&mut e, &header, hash, &body, cumulative_work(&n.chain, 1)).unwrap();

    assert_eq!(body.transactions.len(), 2);
    let record = *e.transaction(&txid).unwrap();
    assert_eq!(record.height, 1);
    assert_eq!(record.block_hash, hash);
    assert_eq!(record.position, 1);
    assert!(!record.is_coinbase);
    assert_eq!(record.input_count, 1);
    assert!(record.fee > 0);
    assert_eq!(record.size, body.transactions[1].serialize().len() as u32);
    assert_eq!(e.confirmations(&txid), 1);

    // The coinbase is flagged, has no fee, and claims subsidy + fees.
    let coinbase = *e.transaction(&body.transactions[0].txid()).unwrap();
    assert!(coinbase.is_coinbase);
    assert_eq!(coinbase.fee, 0);
    assert_eq!(coinbase.position, 0);
    assert_eq!(coinbase.output_value, block_subsidy(1) + record.fee);

    // Block-level fee accounting agrees with the transaction index.
    assert_eq!(e.block_at(1).unwrap().fees, record.fee);
    assert_eq!(e.transactions().in_block(&hash).len(), 2);

    // Confirmations grow with the chain.
    let (h2, hash2, body2) = n.mine();
    connect_block(&mut e, &h2, hash2, &body2, cumulative_work(&n.chain, 2)).unwrap();
    assert_eq!(e.confirmations(&txid), 2);
}

#[test]
fn address_history_is_exact_and_never_inferred() {
    let (mut n, mut e) = indexed("addr", 1, 0);
    let txid = n.pay(7, 400_000);
    let (header, hash, body) = n.mine();
    connect_block(&mut e, &header, hash, &body, cumulative_work(&n.chain, 1)).unwrap();

    // The recipient received exactly one output and spent nothing.
    let recipient = e.address(&pkh_of(7)).expect("the recipient must appear");
    assert_eq!(recipient.total_received, 400_000);
    assert_eq!(recipient.total_sent, 0);
    assert_eq!(recipient.balance(), 400_000);
    assert_eq!(recipient.received.len(), 1);
    assert_eq!(recipient.unspent().len(), 1);
    assert!(recipient.transactions.contains(&txid));

    // The sender spent its genesis coin and received change plus the coinbase.
    let sender = e.address(&pkh_of(KEY)).unwrap();
    assert_eq!(sender.total_sent, COIN);
    assert!(sender.spent.contains(&seed_op(0)));
    assert_eq!(sender.balance(), sender.total_received - COIN);
    assert!(sender.tx_count() >= 2);

    // An address that never appeared is absent — nothing is inferred for it.
    assert!(e.address(&pkh_of(99)).is_none());
    assert!(e.address_utxos(&pkh_of(99)).is_empty());
    // Live outputs of an address are exactly its unspent ones.
    assert_eq!(e.address_utxos(&pkh_of(7)).len(), 1);
    // And the rendered address round-trips.
    let rendered = e.render_address(pkh_of(7));
    assert_eq!(Address::decode(&rendered.encode()).unwrap(), addr_of(7));
    assert_eq!(e.address_of(&addr_of(7)).unwrap(), recipient);
}

#[test]
fn outputs_are_indexed_live_and_spent_with_maturity() {
    let (mut n, mut e) = indexed("utxo", 1, 0);
    n.pay(7, 400_000);
    let (header, hash, body) = n.mine();
    connect_block(&mut e, &header, hash, &body, cumulative_work(&n.chain, 1)).unwrap();

    // The genesis coin was spent at height 1 and is retained as spent.
    let spent = e.output(&seed_op(0)).expect("the spent coin is retained");
    assert!(!spent.is_live());
    assert_eq!(spent.spent_height, Some(1));
    assert_eq!(spent.spent_by, Some(body.transactions[1].txid()));
    assert_eq!(spent.created_height, 0);

    // The coinbase output is live, coinbase-flagged, and immature.
    let coinbase_op = OutPoint::new(body.transactions[0].txid(), 0);
    let coinbase = e.output(&coinbase_op).unwrap();
    assert!(coinbase.is_live());
    assert!(coinbase.is_coinbase);
    assert!(!coinbase.is_mature_at(2));
    assert!(coinbase.is_mature_at(1 + COINBASE_MATURITY));

    // An ordinary output is mature immediately.
    let payment = OutPoint::new(body.transactions[1].txid(), 0);
    assert!(e.output(&payment).unwrap().is_mature_at(2));
    assert!(e.output(&OutPoint::new([0xEE; 32], 0)).is_none());

    assert_eq!(e.outputs().spent_count(), 1);
    assert!(e.outputs().live_count() >= 2);
    // Live outputs are exactly the chain's UTXO set.
    verify_against_chain(&e, &n.chain).unwrap();
}

#[test]
fn statistics_match_the_chain() {
    let (mut n, mut e) = indexed("stats", 2, 0);
    n.pay(7, 300_000);
    for _ in 0..3 {
        let (header, hash, body) = n.mine();
        connect_block(
            &mut e,
            &header,
            hash,
            &body,
            cumulative_work(&n.chain, header.height),
        )
        .unwrap();
    }
    let s = e.stats(n.mempool.len());
    assert_eq!(s.height, 3);
    assert_eq!(s.block_count, 4);
    assert_eq!(s.mempool_size, 0);
    assert_eq!(s.utxo_count, e.outputs().live_count());
    assert_eq!(s.utxo_count, n.chain.utxo_set().len());

    // Supply: what the index derived equals what the chain accounts for.
    assert_eq!(
        s.total_supply,
        n.chain.economic_tip().cumulative_issuance as u128
    );
    // Three coinbases are outstanding and all still immature. Their value is
    // subsidy *plus the fees they claimed*, which is why this sums what the block
    // index recorded rather than the schedule alone — and that cross-checks the
    // block index against the output index.
    let claimed: u128 = (1..=3)
        .map(|h| e.block_at(h).unwrap().coinbase_value as u128)
        .sum();
    assert_eq!(s.immature_supply, claimed);
    assert!(claimed > (1..=3).map(|h| block_subsidy(h) as u128).sum::<u128>());
    assert_eq!(s.circulating_supply, s.utxo_value - s.immature_supply);
    assert_eq!(s.utxo_value, n.chain.utxo_set().total_value());

    // Sizes and totals.
    assert!(s.largest_block_size > 0);
    assert_eq!(s.total_block_bytes, e.total_block_bytes());
    assert_eq!(
        s.average_block_size,
        (s.total_block_bytes / s.block_count as u128) as u64
    );
    assert_eq!(s.transaction_count, e.transactions().len());
    assert_eq!(s.total_fees, e.transactions().total_fees());
    assert!(s.chain_work > U256::ZERO);
    assert!(s.difficulty.is_some());
    assert_eq!(s.address_count, e.addresses().len());
}

#[test]
fn incremental_indexing_equals_a_full_rebuild() {
    let (mut n, e_incremental) = indexed("increq", 2, 0);
    n.pay(7, 250_000);
    let mut e = e_incremental;
    for _ in 0..4 {
        let (header, hash, body) = n.mine();
        connect_block(
            &mut e,
            &header,
            hash,
            &body,
            cumulative_work(&n.chain, header.height),
        )
        .unwrap();
    }

    let mut rebuilt = Explorer::new(explorer_config());
    rebuild_from_chain(&mut rebuilt, &n.chain, &n.genesis_utxos()).unwrap();
    assert_eq!(rebuilt, e, "a rebuild must reproduce the incremental index");
    assert_eq!(rebuilt.commitment(), e.commitment());
    verify_against_chain(&rebuilt, &n.chain).unwrap();
}

#[test]
fn update_to_chain_extends_without_rebuilding() {
    let (mut n, mut e) = indexed("update", 1, 2);
    // The chain moves on without the explorer being told.
    for _ in 0..3 {
        n.mine();
    }
    assert_eq!(e.tip_height(), 2);
    assert_eq!(update_to_chain(&mut e, &n.chain).unwrap(), 3);
    assert_eq!(e.tip_height(), 5);
    verify_against_chain(&e, &n.chain).unwrap();

    // Nothing to do the second time.
    assert_eq!(update_to_chain(&mut e, &n.chain).unwrap(), 0);
}

#[test]
fn the_index_survives_a_restart() {
    let dir = tmpdir("restart");
    let path = dir.join("explorer.vexi");
    let (n, e) = indexed("restart_chain", 2, 3);
    store::save(&path, &e).unwrap();

    let mut loaded = store::load(&path).unwrap();
    assert_eq!(loaded, e, "a stored index round-trips exactly");
    assert_eq!(loaded.commitment(), e.commitment());
    assert_eq!(loaded.tip_height(), 3);
    assert_eq!(loaded.config(), e.config());
    verify_against_chain(&loaded, &n.chain).unwrap();
    // And a reloaded index can still be extended.
    assert_eq!(update_to_chain(&mut loaded, &n.chain).unwrap(), 0);
}

#[test]
fn deleting_the_index_forces_a_rebuild_that_reproduces_it() {
    let dir = tmpdir("delete");
    let path = dir.join("explorer.vexi");
    let (n, e) = indexed("delete_chain", 1, 3);
    store::save(&path, &e).unwrap();
    assert!(path.exists());

    store::delete(&path).unwrap();
    assert!(!path.exists());
    // Deleting again is still success: the goal is "no index on disk".
    store::delete(&path).unwrap();
    assert!(matches!(store::load(&path), Err(ExplorerError::Io(_))));

    let mut rebuilt = Explorer::new(explorer_config());
    rebuild_from_chain(&mut rebuilt, &n.chain, &n.genesis_utxos()).unwrap();
    assert_eq!(rebuilt.commitment(), e.commitment());
}

#[test]
fn a_disconnected_block_is_reversed_exactly() {
    let (mut n, mut e) = indexed("disc", 2, 1);
    let before = e.clone();
    let before_commitment = e.commitment();

    n.pay(7, 200_000);
    let (header, hash, body) = n.mine();
    connect_block(&mut e, &header, hash, &body, cumulative_work(&n.chain, 2)).unwrap();
    assert_eq!(e.tip_height(), 2);
    assert_ne!(e.commitment(), before_commitment);

    let parent = *e.block_at(1).unwrap();
    disconnect_block(&mut e, hash, &body, 1, parent.hash).unwrap();

    // Byte-for-byte back to where it was: no orphaned addresses, no stale
    // transactions, no half-spent outputs.
    assert_eq!(e, before);
    assert_eq!(e.commitment(), before_commitment);
    assert_eq!(e.tip_height(), 1);
    assert!(e.transaction(&body.transactions[1].txid()).is_err());
    assert!(e.output(&seed_op(0)).unwrap().is_live());
    assert!(e.address(&pkh_of(7)).is_none());
}

#[test]
fn the_index_converges_after_a_reorganization() {
    // Branch A: one block carrying a payment.
    let mut n = node("reorg", 1);
    let mut e = Explorer::new(explorer_config());
    let headers = n.chain.frozen_chain().headers();
    let hashes = n.chain.frozen_chain().block_hashes();
    super::rebuild::connect_genesis(&mut e, &headers[0], hashes[0], cumulative_work(&n.chain, 0));
    e.seed_genesis(&n.genesis_utxos());
    n.pay(7, 200_000);
    let (header, hash, body) = n.mine();
    connect_block(&mut e, &header, hash, &body, cumulative_work(&n.chain, 1)).unwrap();
    assert_eq!(e.tip_height(), 1);
    verify_against_chain(&e, &n.chain).unwrap();

    // A heavier branch replaces it: two coinbase-only blocks from genesis.
    let s = spec();
    let g = s.header();
    let mut parent = g;
    let mut parent_hash = n.chain.genesis_hash();
    let mut ancestors = vec![g.timestamp];
    let mut last = parent_hash;
    for h in 1..=2u64 {
        let (ser, header, hash, timestamp) = mine_side(&s, &parent, parent_hash, &ancestors, h);
        n.chain.connect_block(&ser, side_body(h)).unwrap();
        ancestors.push(timestamp);
        parent = header;
        parent_hash = hash;
        last = hash;
    }
    assert_eq!(n.chain.economic_tip().hash, last);
    assert_eq!(n.chain.economic_tip().height, 2);

    // The index is now on a branch the chain abandoned, and says so rather than
    // silently answering from stale data.
    assert_eq!(
        update_to_chain(&mut e, &n.chain).unwrap_err(),
        ExplorerError::RebuildRequired(RebuildReason::TipNotOnChain)
    );
    // Converging means rebuilding from the authoritative chain.
    sync_to_chain(&mut e, &n.chain, &n.genesis_utxos()).unwrap();
    assert_eq!(e.tip_height(), 2);
    assert_eq!(e.tip_hash(), last);
    verify_against_chain(&e, &n.chain).unwrap();

    // The abandoned branch's transaction is gone and its coin is live again.
    assert!(e.transaction(&body.transactions[1].txid()).is_err());
    assert!(e.output(&seed_op(0)).unwrap().is_live());
    assert!(e.address(&pkh_of(7)).is_none());

    // And it equals a from-scratch rebuild.
    let mut fresh = Explorer::new(explorer_config());
    rebuild_from_chain(&mut fresh, &n.chain, &n.genesis_utxos()).unwrap();
    assert_eq!(fresh.commitment(), e.commitment());
}

/// Mine a side-branch header on `parent` (used only to force a reorganization).
fn mine_side(
    s: &GenesisSpec,
    parent: &CanonicalHeader,
    parent_hash: [u8; 32],
    ancestors: &[u64],
    height: u64,
) -> (Vec<u8>, CanonicalHeader, [u8; 32], u64) {
    use crate::asert::asert_next_target;
    use crate::block_validation::header_pow_hash;
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::pow_compare::hash_meets_target;
    use crate::types::median_time_past;

    let mtp = median_time_past(ancestors);
    let anchor = s.params().anchor();
    let t = asert_next_target(
        anchor.target,
        anchor.height,
        anchor.time,
        parent.height,
        mtp as i64,
        POW_LIMIT,
    );
    let nbits = encode_compact_target(t).unwrap();
    let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
    let merkle = side_body(height).merkle_root();
    let timestamp = (T0 + 100 * height).max(mtp + 1);
    let mut nonce = 0u64;
    loop {
        let h = CanonicalHeader {
            height,
            prev_hash: parent_hash,
            merkle_root: merkle,
            timestamp,
            nbits,
            nonce,
        };
        let ser = h.serialize();
        let d = header_pow_hash(MAGIC, &ser, s.pow_params());
        if hash_meets_target(&d, target) {
            return (ser.to_vec(), h, d, timestamp);
        }
        nonce += 1;
    }
}

fn side_body(height: u64) -> BlockBody {
    let mut tag = [0u8; 24];
    tag[0] = 0xB0;
    tag[1] = height as u8;
    BlockBody {
        transactions: vec![Transaction::new_coinbase(
            height,
            tag,
            vec![TxOutput {
                amount: block_subsidy(height),
                output_type: 0,
                pkh: pkh_of(9),
            }],
        )],
    }
}

// ============================== negative ==============================

#[test]
fn missing_blocks_and_transactions_are_typed() {
    let (_n, e) = indexed("missing", 1, 1);
    assert_eq!(
        e.block_at(99).unwrap_err(),
        ExplorerError::MissingBlock { height: 99 }
    );
    assert_eq!(
        e.block(&[9u8; 32]).unwrap_err(),
        ExplorerError::MissingBlockHash { hash: [9u8; 32] }
    );
    assert_eq!(
        e.transaction(&[9u8; 32]).unwrap_err(),
        ExplorerError::MissingTransaction { txid: [9u8; 32] }
    );
    assert_eq!(e.confirmations(&[9u8; 32]), 0);
    assert!(e.output(&OutPoint::new([9u8; 32], 0)).is_none());
}

#[test]
fn a_corrupt_index_is_detected_before_it_is_interpreted() {
    let (_n, e) = indexed("corrupt", 1, 2);
    let good = store::encode(&e);

    // A flipped payload byte fails the integrity check.
    let mut flipped = good.clone();
    let mid = flipped.len() / 2;
    flipped[mid] ^= 0xff;
    assert_eq!(
        store::decode(&flipped).unwrap_err(),
        ExplorerError::CorruptIndex(CorruptReason::Integrity)
    );

    // So does a flipped digest.
    let mut tail = good.clone();
    let last = tail.len() - 1;
    tail[last] ^= 0x01;
    assert_eq!(
        store::decode(&tail).unwrap_err(),
        ExplorerError::CorruptIndex(CorruptReason::Integrity)
    );

    // Bad magic is distinct from corruption of the body.
    let mut magic = good.clone();
    magic[0] = b'X';
    assert_eq!(
        store::decode(&magic).unwrap_err(),
        ExplorerError::CorruptIndex(CorruptReason::BadMagic)
    );

    // Every truncation is refused without panicking.
    for cut in 0..good.len() {
        assert!(store::decode(&good[..cut]).is_err(), "cut {cut} decoded");
    }
    assert!(store::decode(&good).is_ok());
}

#[test]
fn an_unsupported_version_is_refused() {
    let (_n, e) = indexed("version", 1, 1);
    let mut bytes = store::encode(&e);
    bytes[4..8].copy_from_slice(&77u32.to_le_bytes());
    assert_eq!(
        store::decode(&bytes).unwrap_err(),
        ExplorerError::UnsupportedVersion {
            got: 77,
            expected: store::INDEX_VERSION,
        }
    );
}

#[test]
fn an_index_that_cannot_be_advanced_asks_for_a_rebuild() {
    let (n, _e) = indexed("rebuildreq", 1, 2);

    // Empty.
    let mut empty = Explorer::new(explorer_config());
    assert_eq!(
        update_to_chain(&mut empty, &n.chain).unwrap_err(),
        ExplorerError::RebuildRequired(RebuildReason::Empty)
    );

    // A different genesis (a different network).
    let mut foreign = Explorer::new(explorer_config());
    rebuild_from_chain(&mut foreign, &n.chain, &n.genesis_utxos()).unwrap();
    foreign.set_genesis([0x5A; 32]);
    assert_eq!(
        update_to_chain(&mut foreign, &n.chain).unwrap_err(),
        ExplorerError::RebuildRequired(RebuildReason::GenesisMismatch)
    );

    // Ahead of the chain.
    let mut ahead = Explorer::new(explorer_config());
    rebuild_from_chain(&mut ahead, &n.chain, &n.genesis_utxos()).unwrap();
    let hash = ahead.tip_hash();
    ahead.set_tip(99, hash);
    assert_eq!(
        update_to_chain(&mut ahead, &n.chain).unwrap_err(),
        ExplorerError::RebuildRequired(RebuildReason::IndexAheadOfChain {
            index_height: 99,
            chain_height: 2,
        })
    );
}

#[test]
fn a_rebuild_over_a_missing_body_is_reported() {
    let dir = tmpdir("nobody");
    let cfg = || chain_config(1);
    let mut chain = EconomicChain::open(cfg(), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let builder = BlockTemplateBuilder::new(TemplateConfig::for_payout(pkh_of(KEY)));
    for height in 1..=2u64 {
        let template = builder.build(&chain, &mempool, T0 + 600 * height).unwrap();
        let stop = AtomicBool::new(false);
        let mined = mine_template(&template, 0, HASH_BUDGET, &stop).unwrap();
        chain
            .connect_block(&mined.serialized_header, mined.body)
            .unwrap();
        crate::block_template::resync_mempool(&chain, &mut mempool, &[], &[]);
    }
    let expected_hash = chain.frozen_chain().block_hashes()[1];
    drop(chain);

    // A pruned node: headers and economic state survive, historical bodies do not.
    std::fs::remove_file(dir.join("test").join("bodies.vbss")).unwrap();
    let pruned = EconomicChain::open(cfg(), &dir).unwrap();
    assert_eq!(pruned.economic_tip().height, 2);

    let mut e = Explorer::new(explorer_config());
    assert_eq!(
        rebuild_from_chain(&mut e, &pruned, &seed_utxos(KEY, 1)).unwrap_err(),
        ExplorerError::MissingBody {
            height: 1,
            hash: expected_hash,
        }
    );
}

#[test]
fn indexing_an_input_with_no_known_output_is_refused() {
    // A body that spends something the index has never seen cannot be indexed —
    // the engine refuses rather than inventing a value.
    let (n, mut e) = indexed("unknowninput", 1, 0);
    let phantom = OutPoint::new([0xDD; 32], 0);
    let body = BlockBody {
        transactions: vec![
            Transaction::new_coinbase(
                1,
                [0u8; 24],
                vec![TxOutput {
                    amount: 1,
                    output_type: 0,
                    pkh: pkh_of(KEY),
                }],
            ),
            Transaction {
                version: crate::block_body::TX_VERSION,
                inputs: vec![crate::block_body::TxInput {
                    prev_txid: phantom.txid,
                    prev_index: phantom.index,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: crate::block_body::SEQUENCE_FINAL,
                }],
                outputs: vec![TxOutput {
                    amount: 1,
                    output_type: 0,
                    pkh: pkh_of(7),
                }],
                locktime: 0,
            },
        ],
    };
    let header = CanonicalHeader {
        height: 1,
        prev_hash: n.chain.genesis_hash(),
        merkle_root: body.merkle_root(),
        timestamp: T0 + 600,
        nbits: e.block_at(0).unwrap().nbits,
        nonce: 0,
    };
    assert_eq!(
        connect_block(&mut e, &header, [0x11; 32], &body, U256::ZERO).unwrap_err(),
        ExplorerError::MissingOutput { outpoint: phantom }
    );
}

#[test]
fn verification_reports_a_disagreement_with_the_chain() {
    let (n, e) = indexed("verify", 2, 2);
    verify_against_chain(&e, &n.chain).unwrap();

    // A tampered tip is caught.
    let mut wrong_tip = e.clone();
    let hash = e.tip_hash();
    wrong_tip.set_tip(99, hash);
    assert_eq!(
        verify_against_chain(&wrong_tip, &n.chain).unwrap_err(),
        ExplorerError::VerificationFailed(VerificationFailure::TipMismatch {
            index_height: 99,
            chain_height: 2,
        })
    );

    // So is a missing live output.
    let mut short = e.clone();
    let victim = *n.chain.utxo_set().iter().next().unwrap().0;
    {
        let (_, _, _, utxos) = short.parts();
        utxos.remove(&victim);
    }
    match verify_against_chain(&short, &n.chain).unwrap_err() {
        ExplorerError::VerificationFailed(VerificationFailure::UtxoCountMismatch { .. }) => {}
        other => panic!("expected a count mismatch, got {other:?}"),
    }

    // And a wrong issuance.
    let mut inflated = e.clone();
    inflated.add_issuance(1);
    match verify_against_chain(&inflated, &n.chain).unwrap_err() {
        ExplorerError::VerificationFailed(VerificationFailure::IssuanceMismatch { .. }) => {}
        other => panic!("expected an issuance mismatch, got {other:?}"),
    }
}

// ============================== property ==============================

#[test]
fn property_identical_chains_produce_identical_indexes() {
    // Two nodes reach the same tip by different routes: one mines, the other
    // receives. Their indexes must be byte-identical.
    let (mut a, mut e_a) = indexed("propa", 2, 0);
    a.pay(7, 300_000);
    for _ in 0..3 {
        let (header, hash, body) = a.mine();
        connect_block(
            &mut e_a,
            &header,
            hash,
            &body,
            cumulative_work(&a.chain, header.height),
        )
        .unwrap();
    }

    let mut b = node("propb", 2);
    for height in 1..=3u64 {
        let hash = a.chain.frozen_chain().block_hashes()[height as usize];
        let header = a.chain.header_by_hash(&hash).unwrap();
        let body = a.chain.body_by_hash(&hash).unwrap();
        b.chain.connect_block(&header.serialize(), body).unwrap();
    }
    let mut e_b = Explorer::new(explorer_config());
    rebuild_from_chain(&mut e_b, &b.chain, &b.genesis_utxos()).unwrap();

    assert_eq!(e_a.commitment(), e_b.commitment());
    assert_eq!(e_a, e_b);
    assert_eq!(e_a.stats(0), e_b.stats(0));
}

#[test]
fn property_lookups_and_statistics_are_deterministic() {
    let (n, e) = indexed("propdet", 3, 3);
    for _ in 0..3 {
        assert_eq!(e.commitment(), e.commitment());
        assert_eq!(e.stats(2), e.stats(2));
        assert_eq!(store::encode(&e), store::encode(&e));
        let heights: Vec<u64> = e.blocks().iter().map(|b| b.height).collect();
        assert_eq!(heights, vec![0, 1, 2, 3]);
        let txids: Vec<[u8; 32]> = e.transactions().iter().map(|t| t.txid).collect();
        let mut sorted = txids.clone();
        sorted.sort();
        assert_eq!(txids, sorted, "transactions iterate in txid order");
        let addrs: Vec<[u8; 32]> = e.addresses().keys().copied().collect();
        let mut sorted_addrs = addrs.clone();
        sorted_addrs.sort();
        assert_eq!(addrs, sorted_addrs, "addresses iterate in pkh order");
    }
    verify_against_chain(&e, &n.chain).unwrap();
}

#[test]
fn property_rebuild_equals_incremental_at_every_height() {
    let (mut n, mut e) = indexed("propheights", 2, 0);
    n.pay(7, 150_000);
    for step in 1..=4u64 {
        let (header, hash, body) = n.mine();
        connect_block(
            &mut e,
            &header,
            hash,
            &body,
            cumulative_work(&n.chain, header.height),
        )
        .unwrap();
        let mut rebuilt = Explorer::new(explorer_config());
        rebuild_from_chain(&mut rebuilt, &n.chain, &n.genesis_utxos()).unwrap();
        assert_eq!(
            rebuilt.commitment(),
            e.commitment(),
            "rebuild differs at height {step}"
        );
        verify_against_chain(&e, &n.chain).unwrap();
    }
}

#[test]
fn property_a_stored_index_round_trips_at_every_height() {
    let (mut n, mut e) = indexed("propstore", 2, 0);
    n.pay(7, 120_000);
    for _ in 0..4 {
        let (header, hash, body) = n.mine();
        connect_block(
            &mut e,
            &header,
            hash,
            &body,
            cumulative_work(&n.chain, header.height),
        )
        .unwrap();
        let bytes = store::encode(&e);
        let back = store::decode(&bytes).unwrap();
        assert_eq!(back, e);
        assert_eq!(store::encode(&back), bytes, "the encoding is canonical");
    }
}

// ============================== regression ==============================

#[test]
fn regression_indexing_never_touches_the_chain_or_the_node() {
    let (n, mut e) = indexed("nomut", 2, 1);
    let tip_before = n.chain.economic_tip();
    let utxo_before = n.chain.utxo_set().commitment();
    let wallet_before = n.wallet.balance();
    let mempool_before = n.mempool.stats();

    // Every read and the whole rebuild path take `&EconomicChain`.
    let mut rebuilt = Explorer::new(explorer_config());
    rebuild_from_chain(&mut rebuilt, &n.chain, &n.genesis_utxos()).unwrap();
    let _ = update_to_chain(&mut e, &n.chain).unwrap();
    verify_against_chain(&rebuilt, &n.chain).unwrap();
    let _ = e.stats(0);
    let _ = e.commitment();

    assert_eq!(n.chain.economic_tip(), tip_before);
    assert_eq!(n.chain.utxo_set().commitment(), utxo_before);
    assert_eq!(n.wallet.balance(), wallet_before);
    assert_eq!(n.mempool.stats(), mempool_before);
    // The chain's own replay check still holds.
    n.chain.verify_replay().unwrap();
}

#[test]
fn regression_index_totals_match_the_canonical_chain() {
    let (mut n, mut e) = indexed("totals", 3, 0);
    n.pay(7, 400_000);
    for _ in 0..3 {
        let (header, hash, body) = n.mine();
        connect_block(
            &mut e,
            &header,
            hash,
            &body,
            cumulative_work(&n.chain, header.height),
        )
        .unwrap();
    }

    // Issuance, UTXO count, and UTXO value all come out of the chain unchanged.
    let tip = n.chain.economic_tip();
    assert_eq!(e.indexed_issuance(), tip.cumulative_issuance);
    assert_eq!(e.outputs().live_count(), n.chain.utxo_set().len());
    assert_eq!(e.outputs().live_value(), n.chain.utxo_set().total_value());

    // Every indexed block matches its canonical header and body.
    for height in 1..=tip.height {
        let record = *e.block_at(height).unwrap();
        let body = n.chain.body_by_hash(&record.hash).unwrap();
        assert_eq!(record.tx_count as usize, body.transactions.len());
        assert_eq!(record.size as usize, body.serialize().len());
        for tx in &body.transactions {
            let r = e.transaction(&tx.txid()).unwrap();
            assert_eq!(r.size as usize, tx.serialize().len());
            assert_eq!(r.output_count as usize, tx.outputs.len());
            assert_eq!(r.input_count as usize, tx.inputs.len());
            assert_eq!(r.is_coinbase, tx.is_coinbase());
        }
    }
    // Address balances sum to the live value.
    let summed: u128 = e.addresses().iter().map(|(_, r)| r.balance() as u128).sum();
    assert_eq!(summed, e.outputs().live_value());
}

#[test]
fn regression_consensus_and_serialization_constants_are_unchanged() {
    assert_eq!(crate::header::HEADER_LEN, 92);
    assert_eq!(crate::block_body::MAX_BLOCK_BODY_BYTES, 1_000_000);
    assert_eq!(COINBASE_MATURITY, 100);
    assert_eq!(crate::utxo::MIN_OUTPUT_STARDUST, 1);
    assert_eq!(store::INDEX_MAGIC, *b"VEXI");
    assert_eq!(store::INDEX_VERSION, 1);
}

#[test]
fn regression_the_index_is_derived_never_authoritative() {
    // Whatever the index says, the chain wins: a deliberately wrong index is
    // detected by verification and corrected by a rebuild.
    let (n, e) = indexed("derived", 2, 2);
    let mut tampered = e.clone();
    tampered.add_issuance(1_000_000);
    assert!(verify_against_chain(&tampered, &n.chain).is_err());

    rebuild_from_chain(&mut tampered, &n.chain, &n.genesis_utxos()).unwrap();
    verify_against_chain(&tampered, &n.chain).unwrap();
    assert_eq!(tampered.commitment(), e.commitment());
}

// ============ running chain work (Phase 124, P-3) ============

/// Every block the rebuild indexes must carry exactly the work the standalone
/// [`cumulative_work`] helper computes for its height.
///
/// The rebuild used to call that helper per block — O(height) each, O(height²)
/// over a rebuild — and now carries a running total instead. Chain work is a
/// sum, so a running sum over the same headers in the same order must produce
/// the same value; this test is what makes "must" into "does".
#[test]
fn a_rebuild_assigns_exactly_the_standalone_cumulative_work() {
    let (mut n, _e) = indexed("runwork", 1, 3);
    for _ in 0..5 {
        n.mine();
    }

    let mut rebuilt = Explorer::new(explorer_config());
    rebuild_from_chain(&mut rebuilt, &n.chain, &n.genesis_utxos()).unwrap();

    let hashes = n.chain.frozen_chain().block_hashes();
    for height in 0..=n.chain.economic_tip().height {
        let record = rebuilt.block(&hashes[height as usize]).unwrap();
        assert_eq!(
            record.work,
            cumulative_work(&n.chain, height),
            "block {height} carries the wrong cumulative work"
        );
    }

    // And an incremental extension continues the same series rather than
    // restarting it.
    let mut extended = Explorer::new(explorer_config());
    rebuild_from_chain(&mut extended, &n.chain, &n.genesis_utxos()).unwrap();
    for _ in 0..4 {
        n.mine();
    }
    assert_eq!(update_to_chain(&mut extended, &n.chain).unwrap(), 4);
    let hashes = n.chain.frozen_chain().block_hashes();
    for height in 0..=n.chain.economic_tip().height {
        let record = extended.block(&hashes[height as usize]).unwrap();
        assert_eq!(
            record.work,
            cumulative_work(&n.chain, height),
            "block {height} carries the wrong cumulative work after an extension"
        );
    }
}
