//! Phase 120 — repository validation for the first private economic testnet.
//!
//! **A validation suite, not a feature.** Every other test file exercises one
//! subsystem; this one drives them *together* and asserts they agree. It adds no
//! behaviour and touches no production source: it is an external consumer of the
//! public API, which is also why it can prove the API is usable from outside.
//!
//! The organising question is: **does any derived view ever become
//! authoritative?** The chain is the only source of truth. The wallet, the
//! explorer index, the pool's accounting, the mempool's cached UTXO view, and
//! every RPC answer are all derived, and each must be reproducible from the chain
//! alone — across restarts, rebuilds, reorganizations, and shutdowns.
//!
//! ```text
//!                     EconomicChain  (authoritative)
//!         ┌───────────────┬──────────┴───────┬───────────────┐
//!         ▼               ▼                  ▼               ▼
//!      Wallet         Explorer            Mempool          RPC
//!    (rescan)      (rebuild)        (update_chain)     (wrapper)
//!         │               │                  │               │
//!         └───────────────┴──────────┬───────┴───────────────┘
//!                                    ▼
//!                          BlockTemplateBuilder
//!                                    ▼
//!                              Mining pool
//! ```

use veltris::block_body::{BlockBody, Transaction, TxOutput};
use veltris::block_template::{
    BlockTemplateBuilder, TemplateConfig, mine_template, resync_mempool,
};
use veltris::econ_address::{Address, AddressNetwork};
use veltris::econ_block::{COINBASE_MATURITY, block_subsidy};
use veltris::econ_chain::{ConnectOutcome, EconomicChain, EconomicChainConfig};
use veltris::econ_explorer::rebuild::{
    connect_genesis, cumulative_work, rebuild_from_chain, sync_to_chain, update_to_chain,
    verify_against_chain,
};
use veltris::econ_explorer::{Explorer, ExplorerConfig, ExplorerError, store as explorer_store};
use veltris::econ_mempool::{Mempool, MempoolConfig};
use veltris::econ_pool::server::PoolServer;
use veltris::econ_pool::store as pool_store;
use veltris::econ_pool::{
    Pool, PoolConfig, PoolError, PoolLimits, PoolNode, ShareOutcome, share as share_pool,
    worker_token,
};
use veltris::econ_rpc::server::{RpcServer, handle_body};
use veltris::econ_rpc::{RpcNode, share as share_node};
use veltris::econ_wallet::{SpendRequest, Wallet, WalletError};
use veltris::frozen_chain::GenesisSpec;
use veltris::header::CanonicalHeader;
use veltris::net_hardening::{Hardening, HardeningLimits, ServiceKind};
use veltris::u256::U256;
use veltris::utxo::{OutPoint, Utxo, UtxoSet};
use veltris::veltrishash::VeltrisHashParams;

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const MAGIC: u32 = 0x5256_414C; // "RVAL"
const POW_LIMIT: U256 = U256::pow2(255);
const NET: AddressNetwork = AddressNetwork::Testnet;
const COIN: u64 = 1_000_000;
const KEY: u8 = 21;
const POOL_KEY: u8 = 44;
const TOKEN_KEY: [u8; 32] = [19u8; 32];
const T0: u64 = 1_700_000_000;
const HASHES: u64 = 200_000;

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

fn spec() -> GenesisSpec {
    static S: OnceLock<GenesisSpec> = OnceLock::new();
    S.get_or_init(|| {
        use veltris::block_validation::header_pow_hash;
        use veltris::compact_target::{decode_compact_target, encode_compact_target};
        use veltris::pow_compare::hash_meets_target;
        let nbits = encode_compact_target(U256::pow2(254)).unwrap();
        let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
        let mut nonce = 0u64;
        let header = loop {
            let h = CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp: T0,
                nbits,
                nonce,
            };
            if hash_meets_target(&header_pow_hash(MAGIC, &h.serialize(), &cheap()), target) {
                break h;
            }
            nonce += 1;
        };
        GenesisSpec::from_header(header, MAGIC, POW_LIMIT, cheap()).unwrap()
    })
    .clone()
}

/// A directory no other run can collide with (Windows recycles pids, and these
/// outlive the run — the Phase-115 lesson).
fn tmpdir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_rc_{tag}_{}_{}_{}",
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
    veltris::authorization::pubkey_hash(&pk)
}

fn addr_of(seed: u8) -> Address {
    Address::p2pkh(NET, pkh_of(seed))
}

fn seed_utxos(n: u8) -> UtxoSet {
    let mut set = UtxoSet::new();
    for i in 0..n {
        set.insert(
            OutPoint::new([0xA0 + i; 32], 0),
            Utxo {
                amount: COIN,
                output_type: 0,
                pkh: pkh_of(KEY),
                height_created: 0,
                is_coinbase: false,
            },
        );
    }
    set
}

fn chain_config(coins: u8) -> EconomicChainConfig {
    EconomicChainConfig {
        spec: spec(),
        network_name: "test".into(),
        chain_id: MAGIC,
        pow_limit: POW_LIMIT,
        genesis_utxos: seed_utxos(coins),
    }
}

fn explorer_config() -> ExplorerConfig {
    ExplorerConfig {
        pow_limit: POW_LIMIT,
        network: NET,
    }
}

fn builder() -> BlockTemplateBuilder {
    BlockTemplateBuilder::new(TemplateConfig::for_payout(pkh_of(KEY)))
}

/// The whole stack over one chain directory: chain, mempool, wallet, template
/// builder. Every derived view is rebuilt from `chain` and nothing else.
struct Stack {
    chain: EconomicChain,
    mempool: Mempool,
    wallet: Wallet,
    coins: u8,
    dir: PathBuf,
}

fn stack(tag: &str, coins: u8) -> Stack {
    let dir = tmpdir(tag);
    Stack::open(dir, coins)
}

impl Stack {
    fn open(dir: PathBuf, coins: u8) -> Stack {
        let chain = EconomicChain::open(chain_config(coins), &dir).unwrap();
        let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
        mempool.update_chain(
            chain.utxo_set().clone(),
            chain.economic_tip().height,
            &[],
            &[],
        );
        let mut wallet = Wallet::new(NET, MAGIC);
        wallet.import_private_key([KEY; 32], "primary").unwrap();
        wallet.sync_from_chain_state(&chain);
        wallet.sync_mempool(&mempool);
        Stack {
            chain,
            mempool,
            wallet,
            coins,
            dir,
        }
    }

    /// Close and reopen from the same directory — a real restart.
    fn restart(self) -> Stack {
        let Stack {
            chain, dir, coins, ..
        } = self;
        drop(chain);
        Stack::open(dir, coins)
    }

    fn genesis_utxos(&self) -> UtxoSet {
        seed_utxos(self.coins)
    }

    fn now(&self) -> u64 {
        T0 + 600 * (self.chain.economic_tip().height + 1)
    }

    /// Mine and connect one block through the Phase-114 path.
    fn mine(&mut self) -> (CanonicalHeader, [u8; 32], BlockBody) {
        let height = self.chain.economic_tip().height + 1;
        let now = self.now();
        let template = builder().build(&self.chain, &self.mempool, now).unwrap();
        let stop = AtomicBool::new(false);
        let mined = mine_template(&template, 0, HASHES, &stop).unwrap();
        let confirmed = template.confirmed_txids();
        let outcome = self
            .chain
            .connect_block(&mined.serialized_header, mined.body.clone())
            .unwrap();
        assert_eq!(outcome, ConnectOutcome::Extended { new_height: height });
        resync_mempool(&self.chain, &mut self.mempool, &confirmed, &[]);
        self.wallet.connect_block(height, mined.hash, &mined.body);
        self.wallet.sync_mempool(&self.mempool);
        (mined.header, mined.hash, mined.body)
    }

    fn pay(&mut self, to: u8, amount: u64) -> [u8; 32] {
        let (_, tx) = self
            .wallet
            .create_transaction(&SpendRequest::pay(&addr_of(to), amount))
            .unwrap();
        let txid = tx.txid();
        self.wallet.submit(&mut self.mempool, &tx).unwrap();
        txid
    }

    /// A freshly rebuilt explorer index over the current chain.
    fn indexed(&self) -> Explorer {
        let mut e = Explorer::new(explorer_config());
        rebuild_from_chain(&mut e, &self.chain, &self.genesis_utxos()).unwrap();
        e
    }
}

/// An explorer index kept incrementally in step with a stack.
struct LiveIndex {
    explorer: Explorer,
}

impl LiveIndex {
    fn new(s: &Stack) -> LiveIndex {
        let mut explorer = Explorer::new(explorer_config());
        let headers = s.chain.frozen_chain().headers();
        let hashes = s.chain.frozen_chain().block_hashes();
        connect_genesis(
            &mut explorer,
            &headers[0],
            hashes[0],
            cumulative_work(&s.chain, 0),
        );
        explorer.seed_genesis(&s.genesis_utxos());
        LiveIndex { explorer }
    }

    fn follow(&mut self, s: &Stack, header: &CanonicalHeader, hash: [u8; 32], body: &BlockBody) {
        veltris::econ_explorer::rebuild::connect_block(
            &mut self.explorer,
            header,
            hash,
            body,
            cumulative_work(&s.chain, header.height),
        )
        .unwrap();
    }
}

/// A side-branch header, used only to force a reorganization.
fn mine_side(
    s: &GenesisSpec,
    parent: &CanonicalHeader,
    parent_hash: [u8; 32],
    ancestors: &[u64],
    height: u64,
) -> (Vec<u8>, CanonicalHeader, [u8; 32], u64) {
    use veltris::asert::asert_next_target;
    use veltris::block_validation::header_pow_hash;
    use veltris::compact_target::{decode_compact_target, encode_compact_target};
    use veltris::pow_compare::hash_meets_target;
    use veltris::types::median_time_past;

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

/// Replace the active chain with a heavier `blocks`-long side branch.
fn reorganize(s: &mut Stack, blocks: u64) -> [u8; 32] {
    let g = spec();
    let genesis = g.header();
    let mut parent = genesis;
    let mut parent_hash = s.chain.genesis_hash();
    let mut ancestors = vec![genesis.timestamp];
    let mut last = parent_hash;
    for h in 1..=blocks {
        let (ser, header, hash, ts) = mine_side(&g, &parent, parent_hash, &ancestors, h);
        s.chain.connect_block(&ser, side_body(h)).unwrap();
        ancestors.push(ts);
        parent = header;
        parent_hash = hash;
        last = hash;
    }
    // Every derived view follows the chain through its existing API.
    let tip = s.chain.economic_tip();
    let utxos = s.chain.utxo_set().clone();
    s.mempool.update_chain(utxos, tip.height, &[], &[]);
    s.wallet.sync_from_chain_state(&s.chain);
    s.wallet.sync_mempool(&s.mempool);
    last
}

// ============================== consensus ==============================

#[test]
fn chain_progression_is_deterministic_across_independent_nodes() {
    let mut a = stack("det_a", 2);
    let mut b = stack("det_b", 2);
    for i in 0..4 {
        if i == 1 {
            a.pay(7, 250_000);
            b.pay(7, 250_000);
        }
        let (_, ha, _) = a.mine();
        let (_, hb, _) = b.mine();
        assert_eq!(ha, hb, "two nodes mining the same state must agree");
    }
    let ta = a.chain.economic_tip();
    let tb = b.chain.economic_tip();
    assert_eq!(ta, tb);
    assert_eq!(
        a.chain.utxo_set().commitment(),
        b.chain.utxo_set().commitment()
    );
    assert_eq!(a.indexed().commitment(), b.indexed().commitment());
    a.chain.verify_replay().unwrap();
    b.chain.verify_replay().unwrap();
}

#[test]
fn repeated_restart_cycles_reproduce_the_chain_exactly() {
    let mut s = stack("restart_chain", 2);
    s.pay(7, 300_000);
    for _ in 0..3 {
        s.mine();
    }
    let before = s.chain.economic_tip();
    let commitment = s.chain.utxo_set().commitment();
    let index = s.indexed().commitment();

    // Five full restart cycles: every one must land on the same state.
    for cycle in 0..5 {
        s = s.restart();
        s.chain.verify_replay().unwrap();
        assert_eq!(s.chain.economic_tip(), before, "cycle {cycle}");
        assert_eq!(s.chain.utxo_set().commitment(), commitment, "cycle {cycle}");
        assert_eq!(s.indexed().commitment(), index, "cycle {cycle}");
    }
    // And the chain still accepts new work after all of that.
    s.mine();
    assert_eq!(s.chain.economic_tip().height, before.height + 1);
    s.chain.verify_replay().unwrap();
}

#[test]
fn a_reorganization_converges_and_survives_a_restart() {
    let mut s = stack("reorg_restart", 2);
    s.pay(7, 200_000);
    s.mine();
    let branch_a = s.chain.economic_tip();
    assert_eq!(branch_a.height, 1);

    let last = reorganize(&mut s, 2);
    let after = s.chain.economic_tip();
    assert_eq!(after.height, 2);
    assert_eq!(after.hash, last);
    assert_ne!(after.hash, branch_a.hash);
    s.chain.verify_replay().unwrap();

    // The reorganized state is what a restart reproduces.
    let commitment = s.chain.utxo_set().commitment();
    let s = s.restart();
    s.chain.verify_replay().unwrap();
    assert_eq!(s.chain.economic_tip(), after);
    assert_eq!(s.chain.utxo_set().commitment(), commitment);
}

#[test]
fn an_invalid_block_leaves_every_byte_of_state_untouched() {
    let mut s = stack("reject", 1);
    s.mine();
    let before = s.chain.economic_tip();
    let commitment = s.chain.utxo_set().commitment();
    let bodies = s.chain.persisted_body_count();

    // A body whose coinbase claims far more than the subsidy allows.
    let now = s.now();
    let template = builder().build(&s.chain, &s.mempool, now).unwrap();
    let mut body = template.body.clone();
    body.transactions[0].outputs[0].amount = block_subsidy(template.height) * 1000;
    let stop = AtomicBool::new(false);
    let mined = mine_template(&template, 0, HASHES, &stop).unwrap();
    let err = s.chain.connect_block(&mined.serialized_header, body);
    assert!(err.is_err(), "an over-claiming coinbase must be refused");

    assert_eq!(s.chain.economic_tip(), before);
    assert_eq!(s.chain.utxo_set().commitment(), commitment);
    assert_eq!(s.chain.persisted_body_count(), bodies);
    s.chain.verify_replay().unwrap();
}

// ============================== wallet ==============================

#[test]
fn wallet_balances_survive_repeated_save_and_reopen_cycles() {
    let dir = tmpdir("wallet_restart");
    let path = dir.join("wallet.vwlt");
    let mut s = stack("wallet_restart_chain", 2);
    {
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        w.import_private_key([KEY; 32], "primary").unwrap();
        w.save().unwrap();
    }
    s.pay(7, 150_000);
    s.mine();
    s.mine();
    let expected = s.wallet.balance();

    // Three open/derive/close cycles: state is re-derived from the chain each
    // time and must land on the identical balance.
    for cycle in 0..3 {
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        w.sync_from_chain_state(&s.chain);
        w.sync_mempool(&s.mempool);
        w.verify_against_chain(&s.chain).unwrap();
        assert_eq!(w.balance().confirmed, expected.confirmed, "cycle {cycle}");
        assert_eq!(w.balance().available, expected.available, "cycle {cycle}");
        w.save().unwrap();
    }
}

#[test]
fn a_rescan_reproduces_exactly_what_incremental_connection_built() {
    let mut s = stack("rescan", 2);
    s.pay(7, 120_000);
    s.mine();
    s.pay(8, 90_000);
    s.mine();
    s.mine();

    let incremental = s.wallet.balance();
    let history = s.wallet.history().len();

    // A wallet that has seen nothing, rebuilt purely by replaying bodies.
    let mut fresh = Wallet::new(NET, MAGIC);
    fresh.import_private_key([KEY; 32], "primary").unwrap();
    fresh.rescan(&s.chain).unwrap();
    fresh.sync_mempool(&s.mempool);
    fresh.verify_against_chain(&s.chain).unwrap();

    // A rescan sees block-created coins; the genesis allocation lives in state,
    // not in any body, so the two differ by exactly that allocation.
    let genesis_value: u64 = s.genesis_utxos().iter().map(|(_, c)| c.amount).sum();
    assert_eq!(
        fresh.balance().confirmed + genesis_value - COIN * 2,
        incremental.confirmed,
        "a rescan must account for every block-created coin"
    );
    assert!(fresh.history().len() >= history - 1);

    // `sync_from_chain_state` needs no bodies at all and matches exactly.
    let mut derived = Wallet::new(NET, MAGIC);
    derived.import_private_key([KEY; 32], "primary").unwrap();
    derived.sync_from_chain_state(&s.chain);
    derived.sync_mempool(&s.mempool);
    assert_eq!(derived.balance().confirmed, incremental.confirmed);
    assert_eq!(derived.balance().available, incremental.available);
    derived.verify_against_chain(&s.chain).unwrap();
}

#[test]
fn a_disconnect_and_reconnect_restores_the_exact_balance() {
    let mut s = stack("disconnect", 2);
    s.pay(7, 175_000);
    let (header, hash, body) = s.mine();
    let after_connect = s.wallet.balance();

    s.wallet
        .disconnect_block(&body, header.height - 1, header.prev_hash);
    let after_disconnect = s.wallet.balance();
    assert_ne!(after_connect.confirmed, after_disconnect.confirmed);

    s.wallet.connect_block(header.height, hash, &body);
    s.wallet.sync_mempool(&s.mempool);
    assert_eq!(s.wallet.balance(), after_connect, "reconnect must be exact");
    s.wallet.verify_against_chain(&s.chain).unwrap();

    // A reorganization is the same story at chain scale.
    reorganize(&mut s, 3);
    s.wallet.verify_against_chain(&s.chain).unwrap();
    let mut fresh = Wallet::new(NET, MAGIC);
    fresh.import_private_key([KEY; 32], "primary").unwrap();
    fresh.sync_from_chain_state(&s.chain);
    assert_eq!(fresh.balance().confirmed, s.wallet.balance().confirmed);
}

#[test]
fn coinbase_maturity_is_enforced_by_the_frozen_rule() {
    let mut s = stack("maturity", 1);
    // Mine to the pool's own payout key so the wallet holds a coinbase coin.
    let mine_to_wallet = |s: &mut Stack| {
        let now = s.now();
        let template = BlockTemplateBuilder::new(TemplateConfig::for_payout(pkh_of(KEY)))
            .build(&s.chain, &s.mempool, now)
            .unwrap();
        let stop = AtomicBool::new(false);
        let mined = mine_template(&template, 0, HASHES, &stop).unwrap();
        s.chain
            .connect_block(&mined.serialized_header, mined.body.clone())
            .unwrap();
        resync_mempool(&s.chain, &mut s.mempool, &[], &[]);
        s.wallet
            .connect_block(template.height, mined.hash, &mined.body);
    };
    mine_to_wallet(&mut s);

    let balance = s.wallet.balance();
    assert_eq!(balance.immature, block_subsidy(1));
    assert_eq!(balance.available, balance.confirmed - balance.immature);
    // The coin exists and is owned, but is not spendable.
    let coinbase_coin = s
        .wallet
        .confirmed_coins()
        .values()
        .find(|c| c.is_coinbase)
        .expect("the wallet holds the coinbase");
    assert!(!s.wallet.is_mature(coinbase_coin));
    assert!(
        !s.wallet
            .spendable_coins()
            .iter()
            .any(|(_, c)| c.is_coinbase),
        "an immature coinbase must never be selected"
    );
    assert_eq!(COINBASE_MATURITY, 100);
}

// ============================== explorer ==============================

#[test]
fn repeated_rebuild_cycles_equal_incremental_indexing_at_every_height() {
    let mut s = stack("rebuild_cycles", 3);
    let mut live = LiveIndex::new(&s);

    for height in 1..=5u64 {
        if height == 2 {
            s.pay(7, 100_000);
        }
        if height == 4 {
            s.pay(8, 60_000);
        }
        let (header, hash, body) = s.mine();
        live.follow(&s, &header, hash, &body);

        // Three independent rebuilds at this height must all equal the
        // incrementally maintained index, byte for byte.
        for cycle in 0..3 {
            let fresh = s.indexed();
            assert_eq!(
                fresh.commitment(),
                live.explorer.commitment(),
                "height {height}, rebuild cycle {cycle}"
            );
            verify_against_chain(&fresh, &s.chain).unwrap();
        }
        verify_against_chain(&live.explorer, &s.chain).unwrap();
    }
}

#[test]
fn the_index_converges_after_a_reorganization_and_a_restart() {
    let mut s = stack("index_reorg", 2);
    let mut live = LiveIndex::new(&s);
    s.pay(7, 200_000);
    let (header, hash, body) = s.mine();
    live.follow(&s, &header, hash, &body);
    verify_against_chain(&live.explorer, &s.chain).unwrap();

    reorganize(&mut s, 2);

    // The index is on an abandoned branch and says so rather than answering
    // from stale data.
    assert!(matches!(
        update_to_chain(&mut live.explorer, &s.chain),
        Err(ExplorerError::RebuildRequired(_))
    ));
    sync_to_chain(&mut live.explorer, &s.chain, &s.genesis_utxos()).unwrap();
    verify_against_chain(&live.explorer, &s.chain).unwrap();
    assert_eq!(live.explorer.commitment(), s.indexed().commitment());

    // Persist, restart the chain, reload the index: still identical.
    let path = tmpdir("index_reorg_store").join("index.vexi");
    explorer_store::save(&path, &live.explorer).unwrap();
    let s = s.restart();
    let reloaded = explorer_store::load(&path).unwrap();
    assert_eq!(reloaded.commitment(), live.explorer.commitment());
    verify_against_chain(&reloaded, &s.chain).unwrap();
}

#[test]
fn explorer_statistics_agree_with_the_chain() {
    let mut s = stack("stats", 3);
    s.pay(7, 150_000);
    s.mine();
    s.pay(8, 75_000);
    s.mine();
    s.mine();

    let e = s.indexed();
    let stats = e.stats(s.mempool.len());
    let tip = s.chain.economic_tip();

    assert_eq!(stats.height, tip.height);
    assert_eq!(stats.total_supply, tip.cumulative_issuance as u128);
    assert_eq!(stats.utxo_count, s.chain.utxo_set().len());
    assert_eq!(stats.utxo_value, s.chain.utxo_set().total_value() as u128);
    assert_eq!(stats.block_count as u64, tip.height + 1);
    assert_eq!(stats.mempool_size, s.mempool.len());

    // Every address balance sums to the live value, and no address is inferred.
    let summed: u128 = e.addresses().iter().map(|(_, r)| r.balance() as u128).sum();
    assert_eq!(summed, stats.utxo_value);
    assert_eq!(stats.address_count, e.addresses().len());
}

// ============================== RPC ==============================

fn rpc_node(tag: &str) -> (veltris::econ_rpc::SharedNode, PathBuf) {
    let dir = tmpdir(tag);
    let chain = EconomicChain::open(chain_config(2), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(
        chain.utxo_set().clone(),
        chain.economic_tip().height,
        &[],
        &[],
    );
    let mut wallet = Wallet::new(NET, MAGIC);
    wallet.import_private_key([KEY; 32], "primary").unwrap();
    wallet.sync_from_chain_state(&chain);
    (
        share_node(RpcNode::new(chain, mempool, wallet, builder())),
        dir,
    )
}

#[test]
fn rpc_answers_survive_a_restart_of_the_node_it_wraps() {
    let dir = tmpdir("rpc_restart");
    let mut s = Stack::open(dir.clone(), 2);
    s.pay(7, 100_000);
    s.mine();
    s.mine();
    let tip = s.chain.economic_tip();
    drop(s);

    // Two fresh RPC nodes over the same directory must answer identically.
    let mut answers = Vec::new();
    for _ in 0..2 {
        let chain = EconomicChain::open(chain_config(2), &dir).unwrap();
        assert_eq!(chain.economic_tip(), tip);
        let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
        mempool.update_chain(chain.utxo_set().clone(), tip.height, &[], &[]);
        let mut wallet = Wallet::new(NET, MAGIC);
        wallet.import_private_key([KEY; 32], "primary").unwrap();
        wallet.sync_from_chain_state(&chain);
        let node = share_node(RpcNode::new(chain, mempool, wallet, builder()));
        let mut round = Vec::new();
        for method in [
            "getblockcount",
            "getbestblockhash",
            "getchaininfo",
            "getbalance",
            "getmempoolinfo",
        ] {
            let call = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}"}}"#);
            round.push(handle_body(&node, &call).expect("an answer"));
        }
        answers.push(round);
    }
    assert_eq!(answers[0], answers[1], "restart must not change an answer");
    assert!(answers[0][0].contains("\"result\":2"));
}

#[test]
fn concurrent_rpc_clients_never_corrupt_state_or_lose_an_answer() {
    let (node, _dir) = rpc_node("rpc_concurrent");
    let before = handle_body(&node, r#"{"jsonrpc":"2.0","id":1,"method":"getchaininfo"}"#).unwrap();

    let mut handles = Vec::new();
    for t in 0..8 {
        let node = Arc::clone(&node);
        handles.push(std::thread::spawn(move || {
            let mut ok = 0usize;
            for i in 0..40 {
                let method = match (t + i) % 5 {
                    0 => "getblockcount",
                    1 => "getbalance",
                    2 => "getmempoolinfo",
                    3 => "listunspent",
                    _ => "getchaininfo",
                };
                let call = format!(r#"{{"jsonrpc":"2.0","id":{i},"method":"{method}"}}"#);
                let answer = handle_body(&node, &call).expect("an answer");
                assert!(answer.contains("\"result\""), "answer was {answer}");
                assert!(!answer.contains("\"error\""));
                ok += 1;
            }
            ok
        }));
    }
    let total: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(total, 8 * 40, "every concurrent call must be answered");

    // The node is exactly where it started: read methods mutate nothing.
    let after = handle_body(&node, r#"{"jsonrpc":"2.0","id":1,"method":"getchaininfo"}"#).unwrap();
    assert_eq!(before, after);
}

#[test]
fn malformed_rpc_input_never_panics_and_never_changes_state() {
    let (node, _dir) = rpc_node("rpc_malformed");
    let before = handle_body(&node, r#"{"jsonrpc":"2.0","id":1,"method":"getchaininfo"}"#).unwrap();

    let hostile = [
        "",
        "{",
        "[]",
        "null",
        "not json at all",
        "{\"jsonrpc\":\"2.0\"}",
        r#"{"jsonrpc":"1.0","id":1,"method":"getblockcount"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"nosuchmethod"}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"getblockhash","params":["x"]}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"getblockhash","params":[999999]}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"sendtoaddress","params":["nope",1]}"#,
        r#"{"jsonrpc":"2.0","id":1,"method":"submitblock","params":["zz"]}"#,
        r#"[{"jsonrpc":"2.0","id":1,"method":"getblockcount"},"garbage"]"#,
        &"a".repeat(100_000),
    ];
    for input in hostile {
        // The contract is only "does not panic"; a notification legitimately
        // answers nothing.
        if let Some(answer) = handle_body(&node, input) {
            assert!(
                answer.contains("\"jsonrpc\":\"2.0\""),
                "answer to {:?} was {answer}",
                &input[..input.len().min(40)]
            );
            // Nothing internal ever escapes.
            assert!(!answer.contains("\\Temp\\") && !answer.contains("/tmp/"));
            assert!(!answer.contains(".vwlt") && !answer.contains("econ-state"));
        }
    }
    let after = handle_body(&node, r#"{"jsonrpc":"2.0","id":1,"method":"getchaininfo"}"#).unwrap();
    assert_eq!(before, after, "hostile input must not move the node");
}

#[test]
fn repeated_rpc_server_shutdown_cycles_complete() {
    for cycle in 0..3 {
        let (node, _dir) = rpc_node(&format!("rpc_shutdown_{cycle}"));
        let server = RpcServer::bind(node, "127.0.0.1:0", 2).unwrap();
        let addr = server.addr();
        // A live client mid-conversation.
        let _client = TcpStream::connect(addr).unwrap();
        // THE BUDGET IS DERIVED FROM THE DEADLINE IT WAITS OUT (hosted CI,
        // 2026-12-20). This read `Duration::from_secs(10)`, and the hosted
        // Windows run failed it at 10.016 s. That is not a slow host at 0.16%
        // over: `Bounds::default().read_deadline` IS 10 s, and the `_client`
        // above connects and then says nothing, so a worker sits in a bounded
        // read on an idle connection for exactly that long. The test was
        // asserting that waiting out a ten-second deadline takes under ten
        // seconds. It passed only when a worker happened to see the shutdown
        // flag before blocking -- luck, not a property.
        //
        // WHAT IS ACTUALLY BEING TESTED IS THAT SHUTDOWN TERMINATES. It sets a
        // flag, asks the hardening to stop, and then JOINS ITS WORKERS WITH NO
        // TIMEOUT OF ITS OWN -- so a worker that never returns hangs this test
        // outright, and no threshold is needed to catch that. The threshold's
        // only job is to catch a worker returning far later than the one bound
        // that governs it. Deriving it from that bound means the two cannot
        // drift apart again, which is how this defect arose.
        //
        // THE TWO POOL CYCLES BELOW STILL CARRY A BARE `from_secs(10)`. They did
        // not fail here and the pool's shutdown is not bounded by `Bounds`, so
        // they are deliberately NOT changed by guesswork: whoever establishes
        // which deadline governs a pool worker should derive theirs the same way.
        //
        // ===== THE TIMEOUT IS ENFORCED FROM OUTSIDE, NOT ASSERTED AFTERWARDS
        //
        // The previous form measured `started.elapsed()` AFTER `shutdown()`
        // returned, so it could only ever catch a shutdown that was SLOW. The
        // failure that matters here is a worker that never returns at all:
        // `shutdown` joins its workers with no timeout of its own, so that case
        // blocked this test forever and the assertion below was never reached.
        // A test that hangs reports nothing, costs the whole job its time
        // budget, and looks like infrastructure rather than a defect.
        //
        // So the shutdown runs on its own thread and the TEST waits with a
        // deadline. A permanently stuck worker now fails this test in `budget`
        // seconds with a message saying what happened, which is the whole point
        // of a liveness check. The thread is deliberately not joined on the
        // failure path -- it is wedged by definition, and joining it would
        // reintroduce exactly the hang being guarded against.
        let idle_read = veltris::econ_rpc::transport::Bounds::default().read_deadline;
        let budget = idle_read + Duration::from_secs(5);
        require_completion_within(
            &format!(
                "cycle {cycle}: shutdown (budget is the idle connection's read deadline of \
                 {idle_read:?} plus 5 s)"
            ),
            budget,
            move || server.shutdown(),
        );
    }
}

/// Run `work` on its own thread and say whether it finished inside `budget`.
///
/// `Ok(elapsed)` when it finished, `Err(waited)` when the deadline came first.
///
/// THE WEDGED THREAD IS DELIBERATELY NOT JOINED on the timeout path. It is
/// stuck by definition -- that is the verdict being returned -- and joining it
/// would reintroduce the very hang this exists to replace.
fn completes_within(
    budget: Duration,
    work: impl FnOnce() + Send + 'static,
) -> Result<Duration, Duration> {
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let started = Instant::now();
    let working = std::thread::spawn(move || {
        work();
        // A send that fails means the caller already gave up and moved on.
        let _ = done_tx.send(());
    });
    match done_rx.recv_timeout(budget) {
        Ok(()) => {
            let took = started.elapsed();
            working
                .join()
                .expect("the thread panicked rather than returning");
            Ok(took)
        }
        Err(_) => Err(started.elapsed()),
    }
}

/// [`completes_within`], with the verdict turned into a test failure.
///
/// ONE PLACE DECIDES, SO THE NEGATIVE CONTROL EXERCISES THE REAL THING.
/// `a_stalled_shutdown_fails_the_liveness_check_instead_of_hanging_the_job`
/// calls THIS function with a thread that never returns, so what it proves is
/// a property of the code the shutdown test actually runs -- not of a copy of
/// it that could drift. Cycle 16 found verification code passing while being
/// wrong; a second implementation of a liveness check is the same hazard.
fn require_completion_within(
    what: &str,
    budget: Duration,
    work: impl FnOnce() + Send + 'static,
) -> Duration {
    match completes_within(budget, work) {
        Ok(took) => {
            // Still asserted, because a shutdown that is merely slow is worth
            // knowing about even when it finishes inside the budget.
            assert!(
                took < budget,
                "{what} returned in {took:?}, past {budget:?}"
            );
            took
        }
        Err(waited) => panic!(
            "{what} did not return within {budget:?} (waited {waited:?}). A worker is \
             stuck and `shutdown` joins its workers without a timeout of its own, so it \
             will never return. THIS IS THE CASE THE EARLIER FORM OF THIS TEST COULD NOT \
             REPORT: it measured the elapsed time after `shutdown()` returned, so a \
             worker that never returns hung the test instead of failing it"
        ),
    }
}

/// THE WATCHDOG FIRES, IT FIRES ON TIME, AND IT FIRES AS A FAILURE.
///
/// The bounded negative control for the liveness check above. A timeout path
/// that is never taken is a claim, not a control -- and this one could not be
/// reached by any fixture, because reaching it needs a worker that genuinely
/// never returns.
///
/// WHAT IS DELIBERATELY STALLED. The work handed to
/// [`require_completion_within`] parks for ever, which is the behaviour of the
/// stuck worker the real test is guarding against: `RpcServer::shutdown` joins
/// its workers with no timeout, so one worker that never returns means
/// `shutdown` never returns either.
///
/// THE THREE THINGS ASSERTED, in the order they matter:
///
///   1. The check FAILS. `catch_unwind` captures the panic
///      `require_completion_within` raises, so this measures the real failure
///      and not merely that a channel timed out.
///   2. It fails AT the deadline, not before it -- a watchdog that fires early
///      would fail honest slow shutdowns.
///   3. It fails IN BOUNDED TIME. This is the property the owner asked for:
///      the earlier form of the shutdown test consumed the whole CI job when a
///      worker wedged, because nothing ever gave up waiting. A one-second
///      budget costs one second here and the assertion below is what proves it
///      did not cost the job.
///
/// THE PANIC MESSAGE IN THE LOG IS EXPECTED. `catch_unwind` stops the unwind
/// but not the default hook's report, and the hook is deliberately left alone:
/// suppressing it would mean installing a process-wide hook that could swallow
/// a genuine panic from any test running beside this one.
///
/// AND THE PARKED THREAD IS ABANDONED ON PURPOSE. It holds nothing but its own
/// stack, it is unreachable by the time this returns, and the process reaps it
/// at exit. Joining it is exactly what must not happen.
#[test]
fn a_stalled_shutdown_fails_the_liveness_check_instead_of_hanging_the_job() {
    let budget = Duration::from_secs(1);
    println!(
        "NOTE: the panic reported below this line is the control firing. It is expected, \
         and this test FAILS if it does not appear."
    );
    let started = Instant::now();
    let verdict = std::panic::catch_unwind(move || {
        require_completion_within("a deliberately stalled shutdown", budget, || {
            loop {
                std::thread::park();
            }
        })
    });
    let observed = started.elapsed();

    assert!(
        verdict.is_err(),
        "A SHUTDOWN THAT NEVER RETURNS MUST FAIL THE LIVENESS CHECK. It reported \
         completion instead, which means the check above cannot detect the one failure \
         it exists for and `repeated_rpc_server_shutdown_cycles_complete` would pass \
         while the node could not shut down at all."
    );
    assert!(
        observed >= budget,
        "the check gave up after {observed:?}, before its own {budget:?} budget -- a \
         watchdog that fires early fails shutdowns that are merely slow"
    );
    assert!(
        observed < budget + Duration::from_secs(20),
        "THE CHECK DID NOT END, IT JUST ENDED LATER: {observed:?} against a {budget:?} \
         budget. The point of enforcing the timeout from outside the call is that a \
         wedged worker costs this test its budget and not the CI job its remaining time."
    );
}

// ============================== mining pool ==============================

fn pool_config() -> PoolConfig {
    PoolConfig {
        network: NET,
        chain_id: MAGIC,
        payout_address: addr_of(POOL_KEY).encode(),
        coinbase_tag: *b"veltris-rc/1\0\0\0\0\0\0\0\0\0\0\0\0",
        share_target: U256::pow2(255),
        max_share_target: U256::pow2(255),
        partitions: 4,
        auth: veltris::econ_pool::PoolAuth::with_token_key(TOKEN_KEY),
        limits: PoolLimits::testing(),
    }
}

fn pool_over(chain: EconomicChain, mempool: Mempool) -> Pool {
    Pool::new(pool_config(), PoolNode { chain, mempool }, T0).unwrap()
}

fn connect_worker(pool: &mut Pool, worker: &str, now: u64) -> u64 {
    let id = pool.open_session("127.0.0.1", now).unwrap();
    pool.hello(id, "rc-miner/1", now).unwrap();
    let cred =
        veltris::econ_pool::protocol::Credential::new(&worker_token(&TOKEN_KEY, worker)).unwrap();
    pool.authorize(id, worker, &cred, now).unwrap();
    pool.subscribe(id, now).unwrap();
    id
}

/// The first nonce in this job's partition meeting `target`.
fn solve(job: &veltris::econ_pool::Job, target: U256) -> u64 {
    let mut nonce = job.partition.start;
    for _ in 0..HASHES {
        if veltris::pow_compare::hash_meets_target(&job.pow_hash(nonce), target) {
            return nonce;
        }
        nonce += 1;
    }
    panic!("no nonce met the target");
}

#[test]
fn pool_accounting_survives_repeated_restarts_without_double_credit() {
    let dir = tmpdir("pool_restart_chain");
    let store = tmpdir("pool_restart_store").join("accounting.vpac");
    let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let mut pool = pool_over(chain, mempool);

    let now = T0 + 600;
    let session = connect_worker(&mut pool, "rig-1", now);
    let job = pool.next_job(session, now).unwrap();
    // A share that is not a block, so the chain does not move under us.
    let mut share = None;
    let mut n = job.partition.start;
    for _ in 0..HASHES {
        let d = job.pow_hash(n);
        if veltris::pow_compare::hash_meets_target(&d, job.share_target)
            && !veltris::pow_compare::hash_meets_target(&d, job.network_target)
        {
            share = Some(n);
            break;
        }
        n += 1;
    }
    let nonce = share.expect("a share-only nonce exists");
    assert!(matches!(
        pool.submit_share(session, job.id, job.partition.index, nonce, now)
            .unwrap(),
        ShareOutcome::Share { .. }
    ));
    pool.save_accounting(&store).unwrap();
    let mut saved = pool.accounting_commitment();
    let accepted = pool.accounting().totals().accepted;
    drop(pool);

    // Three restart cycles over the same chain and ledger.
    for cycle in 0..3 {
        let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
        let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
        mempool.update_chain(
            chain.utxo_set().clone(),
            chain.economic_tip().height,
            &[],
            &[],
        );
        let mut pool = pool_over(chain, mempool);
        pool.load_accounting(&store).unwrap();
        // The ledger round-trips exactly as it was written.
        assert_eq!(pool.accounting_commitment(), saved, "cycle {cycle}");
        assert_eq!(pool.accounting().totals().accepted, accepted);
        // Sessions come back disconnected and no job survives, so the very same
        // share cannot be credited a second time.
        assert_eq!(pool.sessions().len(), 0);
        assert_eq!(pool.jobs().len(), 0);
        let s2 = connect_worker(&mut pool, "rig-1", now + 1);
        let part = pool.sessions().get(s2).unwrap().partition.unwrap();
        assert_eq!(
            pool.submit_share(s2, job.id, part.index, part.start, now + 1)
                .unwrap_err(),
            PoolError::UnknownJob { job_id: job.id }
        );
        assert_eq!(
            pool.accounting().totals().accepted,
            accepted,
            "no restart may credit a share twice"
        );
        // The reconnect legitimately records a new session, so the next cycle
        // compares against what this cycle actually wrote.
        pool.save_accounting(&store).unwrap();
        saved = pool.accounting_commitment();
        assert_eq!(
            pool.worker_stats("rig-1").unwrap().sessions,
            (cycle + 2) as u64,
            "sessions accumulate while credited shares do not"
        );
    }
}

#[test]
fn stale_and_duplicate_shares_never_move_the_chain() {
    let dir = tmpdir("pool_stale_chain");
    let chain = EconomicChain::open(chain_config(2), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let mut pool = pool_over(chain, mempool);

    let now = T0 + 600;
    let a = connect_worker(&mut pool, "rig-a", now);
    let b = connect_worker(&mut pool, "rig-b", now);

    // A's job, solved to the network target but held back.
    let job_a = pool.next_job(a, now).unwrap();
    let winning = solve(&job_a, job_a.network_target);

    // B finds a block first.
    let job_b = pool.next_job(b, now).unwrap();
    let nonce_b = solve(&job_b, job_b.network_target);
    let outcome = pool
        .submit_share(b, job_b.id, job_b.partition.index, nonce_b, now)
        .unwrap();
    assert!(matches!(outcome, ShareOutcome::Block { .. }));
    let tip = pool.node().chain.economic_tip();
    let blocks = pool.accounting().totals().blocks_found;

    // A's solution is now stale: refused, and nothing moves.
    assert_eq!(
        pool.submit_share(a, job_a.id, job_a.partition.index, winning, now)
            .unwrap_err(),
        PoolError::StaleJob { job_id: job_a.id }
    );
    assert_eq!(pool.node().chain.economic_tip(), tip);
    assert_eq!(pool.accounting().totals().blocks_found, blocks);

    // And B's winning nonce cannot be replayed for a second credit.
    assert!(
        pool.submit_share(b, job_b.id, job_b.partition.index, nonce_b, now)
            .is_err()
    );
    assert_eq!(pool.accounting().totals().blocks_found, 1);
    assert_eq!(pool.node().chain.economic_tip(), tip);
    pool.node().chain.verify_replay().unwrap();
}

#[test]
fn concurrent_miners_on_one_generation_produce_exactly_one_block() {
    let dir = tmpdir("pool_race_chain");
    let chain = EconomicChain::open(chain_config(2), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let mut pool = pool_over(chain, mempool);
    let now = T0 + 600;

    let sessions: Vec<u64> = (0..3)
        .map(|i| connect_worker(&mut pool, &format!("rig-{i}"), now))
        .collect();
    let jobs: Vec<veltris::econ_pool::Job> = sessions
        .iter()
        .map(|s| pool.next_job(*s, now).unwrap())
        .collect();
    // One generation, identical commitment, disjoint search space.
    assert!(jobs.windows(2).all(|w| w[0].generation == w[1].generation));
    assert!(
        jobs.windows(2)
            .all(|w| w[0].merkle_root == w[1].merkle_root)
    );
    let solutions: Vec<u64> = jobs.iter().map(|j| solve(j, j.network_target)).collect();

    let mut connected = 0;
    let mut refused = 0;
    for ((s, j), n) in sessions.iter().zip(jobs.iter()).zip(solutions.iter()) {
        match pool.submit_share(*s, j.id, j.partition.index, *n, now) {
            Ok(ShareOutcome::Block { .. }) => connected += 1,
            Ok(_) => refused += 1,
            Err(_) => refused += 1,
        }
    }
    assert_eq!(connected, 1, "exactly one solution may move the chain");
    assert_eq!(refused, 2);
    assert_eq!(pool.node().chain.economic_tip().height, 1);
    assert_eq!(pool.accounting().totals().blocks_found, 1);
    pool.node().chain.verify_replay().unwrap();
}

#[test]
fn the_pool_payout_identity_is_exactly_what_the_coinbase_pays() {
    let dir = tmpdir("pool_payout_chain");
    let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let mut pool = pool_over(chain, mempool);
    let now = T0 + 600;
    let s = connect_worker(&mut pool, "rig-1", now);
    let job = pool.next_job(s, now).unwrap();
    let nonce = solve(&job, job.network_target);
    let hash = match pool
        .submit_share(s, job.id, job.partition.index, nonce, now)
        .unwrap()
    {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };
    let body = pool.node().chain.body_by_hash(&hash).unwrap();
    assert_eq!(body.transactions[0].outputs[0].pkh, addr_of(POOL_KEY).pkh());

    // And the explorer, rebuilt from the chain, attributes it to that address
    // with no special handling.
    let mut e = Explorer::new(explorer_config());
    rebuild_from_chain(&mut e, &pool.node().chain, &seed_utxos(1)).unwrap();
    verify_against_chain(&e, &pool.node().chain).unwrap();
    let payout = e.address(&addr_of(POOL_KEY).pkh()).expect("the payout");
    assert_eq!(payout.total_received, block_subsidy(1));
}

#[test]
fn repeated_pool_shutdown_cycles_complete_with_live_clients() {
    for cycle in 0..3 {
        let dir = tmpdir(&format!("pool_shutdown_{cycle}"));
        let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
        let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
        mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
        let pool = share_pool(pool_over(chain, mempool));
        let server = PoolServer::bind(pool, "127.0.0.1:0").unwrap();
        let mut clients = Vec::new();
        for _ in 0..3 {
            clients.push(TcpStream::connect(server.addr()).unwrap());
        }
        let started = Instant::now();
        server.shutdown();
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "cycle {cycle} took {:?}",
            started.elapsed()
        );
    }
}

// ============================== networking ==============================

#[test]
fn simultaneous_peers_and_a_disconnect_storm_leave_a_listener_healthy() {
    use veltris::tx_net::{TxRelayConfig, TxRelayService};
    let mempool = Arc::new(Mutex::new(Mempool::new(MempoolConfig::testing(), MAGIC)));
    let hardening = Hardening::shared(
        ServiceKind::TxRelay,
        HardeningLimits {
            max_connections: 16,
            max_connections_per_ip: 16,
            accept_burst: 512,
            accepts_per_sec: 512,
            ..HardeningLimits::testing()
        },
    )
    .unwrap();
    let svc = TxRelayService::bind_hardened(
        mempool,
        "127.0.0.1:0",
        TxRelayConfig::testing(),
        Arc::clone(&hardening),
    )
    .unwrap();
    let addr = svc.local_addr();

    // Four threads connecting and dropping immediately, twenty rounds each.
    let mut workers = Vec::new();
    for _ in 0..4 {
        workers.push(std::thread::spawn(move || {
            for _ in 0..20 {
                if let Ok(s) = TcpStream::connect(addr) {
                    drop(s);
                }
            }
        }));
    }
    for w in workers {
        w.join().unwrap();
    }

    // The listener is still serving: a fresh connection is accepted.
    let probe = TcpStream::connect(addr).expect("the listener survived the storm");
    drop(probe);
    let until = Instant::now() + Duration::from_secs(2);
    while hardening.counters().snapshot().accepted_connections == 0 {
        assert!(
            Instant::now() < until,
            "the listener must record the accepted probe connection"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let snapshot = hardening.snapshot(hardening.now_ms());
    assert!(snapshot.counters.accepted_connections > 0);
    assert!(!snapshot.shutting_down);
    let started = Instant::now();
    svc.shutdown();
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn malformed_traffic_never_takes_a_listener_down() {
    let dir = tmpdir("malformed_pool_chain");
    let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let pool = share_pool(pool_over(chain, mempool));
    let server = PoolServer::bind(pool, "127.0.0.1:0").unwrap();
    let addr = server.addr();

    let hostile: Vec<Vec<u8>> = vec![
        vec![0xFF; 64],
        vec![0x00; 4],
        b"GET / HTTP/1.1\r\n\r\n".to_vec(),
        {
            // A well-formed prefix declaring an impossible length.
            let mut f = Vec::new();
            f.extend_from_slice(b"VPP1");
            f.extend_from_slice(&1u16.to_le_bytes());
            f.extend_from_slice(&5u16.to_le_bytes());
            f.extend_from_slice(&u32::MAX.to_le_bytes());
            f
        },
        {
            // A supported frame, truncated mid-payload.
            let mut f = Vec::new();
            f.extend_from_slice(b"VPP1");
            f.extend_from_slice(&1u16.to_le_bytes());
            f.extend_from_slice(&5u16.to_le_bytes());
            f.extend_from_slice(&8u32.to_le_bytes());
            f.extend_from_slice(&[0u8; 3]);
            f
        },
    ];
    for payload in &hostile {
        let mut c = TcpStream::connect(addr).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = c.write_all(payload);
        let _ = c.flush();
        let mut buf = [0u8; 256];
        // The only contract: it answers or closes, and never takes the server
        // with it.
        let _ = c.read(&mut buf);
    }

    // Still healthy: a well-formed Ping is answered.
    let mut good = TcpStream::connect(addr).unwrap();
    good.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let ping = veltris::econ_pool::protocol::encode(&veltris::econ_pool::protocol::Message::Ping {
        token: 7,
    });
    good.write_all(&ping).unwrap();
    good.flush().unwrap();
    let mut buf = [0u8; 64];
    let n = good.read(&mut buf).unwrap();
    assert!(n > 0, "the server must still answer after hostile traffic");
    let decoded = veltris::econ_pool::protocol::decode(&buf[..n]).unwrap();
    assert!(matches!(
        decoded,
        veltris::econ_pool::protocol::Message::Pong { token: 7 }
            | veltris::econ_pool::protocol::Message::ServerNotice { .. }
    ));
    server.shutdown();
}

#[test]
fn connection_limits_hold_under_a_flood() {
    use veltris::tx_net::{TxRelayConfig, TxRelayService};
    let mempool = Arc::new(Mutex::new(Mempool::new(MempoolConfig::testing(), MAGIC)));
    let hardening = Hardening::shared(
        ServiceKind::TxRelay,
        HardeningLimits {
            max_connections: 8,
            max_connections_per_ip: 2,
            accept_burst: 64,
            accepts_per_sec: 64,
            ..HardeningLimits::testing()
        },
    )
    .unwrap();
    let svc = TxRelayService::bind_hardened(
        mempool,
        "127.0.0.1:0",
        TxRelayConfig::testing(),
        Arc::clone(&hardening),
    )
    .unwrap();

    // Hold two connections open, then flood.
    let mut held = Vec::new();
    for _ in 0..2 {
        held.push(TcpStream::connect(svc.local_addr()).unwrap());
    }
    let until = Instant::now() + Duration::from_secs(5);
    while hardening.counters().snapshot().accepted_connections < 2 {
        assert!(Instant::now() < until, "the first two must be accepted");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut flood = Vec::new();
    for _ in 0..20 {
        if let Ok(s) = TcpStream::connect(svc.local_addr()) {
            flood.push(s);
        }
    }
    let until = Instant::now() + Duration::from_secs(5);
    while hardening.counters().snapshot().rejected_per_ip == 0 {
        assert!(Instant::now() < until, "the cap must refuse the flood");
        std::thread::sleep(Duration::from_millis(10));
    }
    let c = hardening.counters().snapshot();
    assert_eq!(c.accepted_connections, 2, "the cap held exactly");
    assert!(c.rejected_per_ip >= 1);
    assert!(c.active_connections <= 2);
    svc.shutdown();
}

// ============================== storage ==============================

#[test]
fn every_derived_store_rejects_every_truncation_prefix() {
    let mut s = stack("truncation", 2);
    s.pay(7, 100_000);
    s.mine();

    // The explorer index.
    let index = s.indexed();
    let index_bytes = explorer_store::encode(&index);
    assert!(index_bytes.len() > 200);
    for cut in 0..index_bytes.len() {
        assert!(
            explorer_store::decode(&index_bytes[..cut]).is_err(),
            "a truncated explorer index decoded at {cut}"
        );
    }
    assert!(explorer_store::decode(&index_bytes).is_ok());

    // The pool ledger.
    let dir = tmpdir("truncation_pool");
    let chain = EconomicChain::open(chain_config(1), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    let mut pool = pool_over(chain, mempool);
    let now = T0 + 600;
    connect_worker(&mut pool, "rig-1", now);
    let ledger_path = tmpdir("truncation_ledger").join("accounting.vpac");
    pool.save_accounting(&ledger_path).unwrap();
    let ledger = std::fs::read(&ledger_path).unwrap();
    let limits = *pool.limits();
    for cut in 0..ledger.len() {
        assert!(
            pool_store::decode(&ledger[..cut], &limits).is_err(),
            "a truncated pool ledger decoded at {cut}"
        );
    }
    assert!(pool_store::decode(&ledger, &limits).is_ok());

    // The wallet file.
    let wdir = tmpdir("truncation_wallet");
    let wpath = wdir.join("wallet.vwlt");
    {
        let mut w = Wallet::open(&wpath, NET, MAGIC).unwrap();
        w.import_private_key([KEY; 32], "primary").unwrap();
        w.save().unwrap();
    }
    let wallet_bytes = std::fs::read(&wpath).unwrap();
    for cut in 0..wallet_bytes.len() {
        let cut_path = wdir.join(format!("cut_{cut}.vwlt"));
        std::fs::write(&cut_path, &wallet_bytes[..cut]).unwrap();
        assert!(
            Wallet::open(&cut_path, NET, MAGIC).is_err(),
            "a truncated wallet opened at {cut}"
        );
    }
}

#[test]
fn a_store_from_another_network_or_version_is_refused() {
    // Wallet: another network.
    let dir = tmpdir("wrongnet_wallet");
    let path = dir.join("wallet.vwlt");
    {
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        w.import_private_key([KEY; 32], "primary").unwrap();
        w.save().unwrap();
    }
    assert!(matches!(
        Wallet::open(&path, AddressNetwork::Mainnet, MAGIC),
        Err(WalletError::WrongNetwork { .. }) | Err(WalletError::Store(_))
    ));
    // ...and another chain id.
    assert!(Wallet::open(&path, NET, MAGIC ^ 1).is_err());

    // Explorer: a bumped version byte.
    let s = stack("wrongver_index", 1);
    let mut bytes = explorer_store::encode(&s.indexed());
    bytes[4..8].copy_from_slice(&99u32.to_le_bytes());
    assert!(matches!(
        explorer_store::decode(&bytes),
        Err(ExplorerError::UnsupportedVersion { .. })
    ));

    // The economic chain refuses to open a directory built for another chain.
    let mut wrong = chain_config(1);
    wrong.chain_id = MAGIC ^ 0xFFFF;
    assert!(
        EconomicChain::open(wrong, &s.dir).is_err(),
        "a foreign chain id must not open an existing data directory"
    );
}

#[test]
fn a_data_directory_admits_only_one_writer() {
    let s = stack("locking", 1);
    // The stack holds the directory lock for as long as it lives.
    assert!(
        EconomicChain::open(chain_config(1), &s.dir).is_err(),
        "a second writer must be refused"
    );
    let dir = s.dir.clone();
    drop(s);
    // Released on drop, so a later process can open it.
    let reopened = EconomicChain::open(chain_config(1), &dir).unwrap();
    reopened.verify_replay().unwrap();
}

// ============================== cross-system ==============================

#[test]
fn every_derived_view_agrees_with_the_chain_after_a_pool_mined_block() {
    // One chain, mined through the pool, then read by every derived view.
    let dir = tmpdir("cross_chain");
    let chain = EconomicChain::open(chain_config(2), &dir).unwrap();
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), 0, &[], &[]);

    // A payment, so the block carries real economic content.
    let mut wallet = Wallet::new(NET, MAGIC);
    wallet.import_private_key([KEY; 32], "primary").unwrap();
    wallet.sync_from_chain_state(&chain);
    let (_, tx) = wallet
        .create_transaction(&SpendRequest::pay(&addr_of(7), 250_000))
        .unwrap();
    let txid = tx.txid();
    wallet.submit(&mut mempool, &tx).unwrap();

    let mut pool = pool_over(chain, mempool);
    let now = T0 + 600;
    let s = connect_worker(&mut pool, "rig-1", now);
    let job = pool.next_job(s, now).unwrap();
    let nonce = solve(&job, job.network_target);
    let hash = match pool
        .submit_share(s, job.id, job.partition.index, nonce, now)
        .unwrap()
    {
        ShareOutcome::Block { hash, .. } => hash,
        other => panic!("expected a block, got {other:?}"),
    };

    let chain_ref = &pool.node().chain;
    let tip = chain_ref.economic_tip();
    assert_eq!(tip.height, 1);

    // pool ← templates ← mempool: the block carries the queued payment, and the
    // mempool was resynchronized through the existing API.
    let body = chain_ref.body_by_hash(&hash).unwrap();
    assert_eq!(body.transactions.len(), 2);
    assert_eq!(body.transactions[1].txid(), txid);
    assert_eq!(pool.node().mempool.len(), 0);
    assert_eq!(pool.node().mempool.confirmed_height(), tip.height);

    // wallet ← chain.
    wallet.connect_block(1, hash, &body);
    wallet.sync_mempool(&pool.node().mempool);
    wallet.verify_against_chain(chain_ref).unwrap();
    let mut derived = Wallet::new(NET, MAGIC);
    derived.import_private_key([KEY; 32], "primary").unwrap();
    derived.sync_from_chain_state(chain_ref);
    assert_eq!(derived.balance().confirmed, wallet.balance().confirmed);

    // explorer ← accepted blocks.
    let mut e = Explorer::new(explorer_config());
    rebuild_from_chain(&mut e, chain_ref, &seed_utxos(2)).unwrap();
    verify_against_chain(&e, chain_ref).unwrap();
    assert_eq!(e.tip_hash(), tip.hash);
    let stats = e.stats(pool.node().mempool.len());
    assert_eq!(stats.total_supply, tip.cumulative_issuance as u128);
    assert_eq!(stats.utxo_value, chain_ref.utxo_set().total_value());
    assert_eq!(e.transaction(&txid).unwrap().height, 1);

    // RPC ← chain and RPC ← wallet. The pool holds the directory's single-writer
    // lock, so this also exercises the honest path: shut the pool down, reopen
    // the chain, and confirm the RPC layer reads the same block back.
    let issuance = tip.cumulative_issuance;
    let tip_height = tip.height;
    drop(pool);
    let chain = EconomicChain::open(chain_config(2), &dir).unwrap();
    chain.verify_replay().unwrap();
    assert_eq!(chain.economic_tip().height, tip_height);
    let mut mempool = Mempool::new(MempoolConfig::default(), MAGIC);
    mempool.update_chain(chain.utxo_set().clone(), tip_height, &[], &[]);
    let node = share_node(RpcNode::new(chain, mempool, wallet, builder()));
    let count = handle_body(
        &node,
        r#"{"jsonrpc":"2.0","id":1,"method":"getblockcount"}"#,
    )
    .unwrap();
    assert!(count.contains("\"result\":1"), "{count}");
    let balance = handle_body(&node, r#"{"jsonrpc":"2.0","id":1,"method":"getbalance"}"#).unwrap();
    assert!(balance.contains("\"confirmed\""), "{balance}");
    let info = handle_body(&node, r#"{"jsonrpc":"2.0","id":1,"method":"getchaininfo"}"#).unwrap();
    assert!(info.contains(&format!("{issuance}")), "{info}");
}

#[test]
fn no_derived_view_can_become_authoritative() {
    let mut s = stack("authority", 2);
    s.pay(7, 100_000);
    s.mine();
    s.mine();
    let tip = s.chain.economic_tip();
    let commitment = s.chain.utxo_set().commitment();

    // An index that has fallen behind is caught by verification and corrected by
    // a rebuild; the chain never notices, and never waits for it.
    let mut stale = Explorer::new(explorer_config());
    {
        let headers = s.chain.frozen_chain().headers();
        let hashes = s.chain.frozen_chain().block_hashes();
        connect_genesis(
            &mut stale,
            &headers[0],
            hashes[0],
            cumulative_work(&s.chain, 0),
        );
        stale.seed_genesis(&s.genesis_utxos());
    }
    assert!(
        verify_against_chain(&stale, &s.chain).is_err(),
        "an index that disagrees with the chain must be caught"
    );
    sync_to_chain(&mut stale, &s.chain, &s.genesis_utxos()).unwrap();
    verify_against_chain(&stale, &s.chain).unwrap();
    assert_eq!(stale.commitment(), s.indexed().commitment());

    // A wallet that has drifted is caught the same way and re-derived.
    let mut drifted = Wallet::new(NET, MAGIC);
    drifted.import_private_key([KEY; 32], "primary").unwrap();
    // Never synced: it believes it owns nothing.
    assert_eq!(drifted.balance().confirmed, 0);
    assert!(drifted.verify_against_chain(&s.chain).is_err());
    drifted.sync_from_chain_state(&s.chain);
    drifted.verify_against_chain(&s.chain).unwrap();

    // Through all of it the chain is untouched.
    assert_eq!(s.chain.economic_tip(), tip);
    assert_eq!(s.chain.utxo_set().commitment(), commitment);
    s.chain.verify_replay().unwrap();
}

#[test]
fn a_long_mixed_session_stays_consistent_end_to_end() {
    // The closest thing to a private testnet day: payments, blocks, a
    // reorganization, restarts, and a full cross-check at every step.
    let mut s = stack("mixed", 4);
    let mut live = LiveIndex::new(&s);

    for round in 1..=6u64 {
        if round % 2 == 1 {
            s.pay(7, 40_000 + round * 1_000);
        }
        let (header, hash, body) = s.mine();
        live.follow(&s, &header, hash, &body);

        // Every view agrees, every round.
        s.wallet.verify_against_chain(&s.chain).unwrap();
        verify_against_chain(&live.explorer, &s.chain).unwrap();
        assert_eq!(live.explorer.commitment(), s.indexed().commitment());
        assert_eq!(
            live.explorer.stats(s.mempool.len()).total_supply,
            s.chain.economic_tip().cumulative_issuance as u128
        );
        assert_eq!(s.mempool.confirmed_height(), s.chain.economic_tip().height);
    }

    // A restart in the middle of the day.
    let tip = s.chain.economic_tip();
    let mut s = s.restart();
    s.chain.verify_replay().unwrap();
    assert_eq!(s.chain.economic_tip(), tip);
    assert_eq!(s.indexed().commitment(), live.explorer.commitment());

    // Then a reorganization deeper than the restart.
    reorganize(&mut s, 8);
    assert_eq!(s.chain.economic_tip().height, 8);
    s.chain.verify_replay().unwrap();
    sync_to_chain(&mut live.explorer, &s.chain, &s.genesis_utxos()).unwrap();
    verify_against_chain(&live.explorer, &s.chain).unwrap();
    s.wallet.verify_against_chain(&s.chain).unwrap();

    // And a final restart lands on the reorganized state.
    let after = s.chain.economic_tip();
    let s = s.restart();
    s.chain.verify_replay().unwrap();
    assert_eq!(s.chain.economic_tip(), after);
    assert_eq!(s.indexed().commitment(), live.explorer.commitment());
}
