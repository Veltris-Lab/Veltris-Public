// Tests for the deterministic wallet core (Phase 115).
// Included from econ_wallet.rs via `include!`, so `super::*` is in scope.

use super::*;
use crate::asert::asert_next_target;
use crate::block_validation::header_pow_hash;
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::econ_block::{block_subsidy, validate_economic_block};
use crate::econ_chain::{ConnectOutcome, EconomicChainConfig};
use crate::econ_wallet_store::{KeyKind, WalletLock};
use crate::frozen_chain::GenesisSpec;
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::types::median_time_past;
use crate::u256::U256;
use crate::utxo::UtxoSet;
use crate::veltrishash::VeltrisHashParams;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;
const NET: AddressNetwork = AddressNetwork::Testnet;
const COIN: u64 = 1_000_000;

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

/// A directory no other run can collide with. The process id alone is **not**
/// enough: Windows recycles pids, and these directories outlive the run, so a
/// recycled pid would hand a later test a previous run's `wallet.vwlt`. The
/// nanosecond clock plus a per-process counter makes that impossible, and any
/// pre-existing directory is removed before use.
fn tmpdir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_wallet_{tag}_{}_{}_{}",
        std::process::id(),
        nanos,
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// A wallet holding the key for seed `k`, on the test network.
fn wallet_with(seed: u8) -> Wallet {
    let mut w = Wallet::new(NET, MAGIC);
    w.import_private_key([seed; 32], "primary").unwrap();
    w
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

/// A genesis UTXO set giving `n` spendable coins to key `seed` (test-only; the
/// mainnet genesis set stays empty — no premine).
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

fn chain_with(tag: &str, utxos: UtxoSet) -> (EconomicChain, PathBuf) {
    let base = tmpdir(tag);
    let chain = EconomicChain::open(
        EconomicChainConfig {
            spec: spec(),
            network_name: "test".into(),
            chain_id: MAGIC,
            pow_limit: POW_LIMIT,
            genesis_utxos: utxos,
        },
        &base,
    )
    .unwrap();
    (chain, base)
}

fn mempool() -> Mempool {
    Mempool::new(MempoolConfig::default(), MAGIC)
}

/// A wallet + chain + mempool, all synchronized, with `n` spendable coins.
fn fixture(tag: &str, seed: u8, n: u8) -> (Wallet, EconomicChain, Mempool, PathBuf) {
    let (chain, dir) = chain_with(tag, seed_utxos(seed, n));
    let mut w = wallet_with(seed);
    w.sync_from_chain_state(&chain);
    let mut mp = mempool();
    mp.update_chain(chain.utxo_set().clone(), chain.economic_tip().height, &[], &[]);
    w.sync_mempool(&mp);
    (w, chain, mp, dir)
}

/// Mine and connect a block carrying `txs`, paying its coinbase to `payout`.
fn mine_block(
    chain: &mut EconomicChain,
    payout: [u8; 32],
    txs: Vec<Transaction>,
) -> (BlockBody, u64, HeaderId) {
    let s = spec();
    let tip = chain.economic_tip();
    let height = tip.height + 1;
    let headers = chain.frozen_chain().headers();
    let parent = headers[tip.height as usize];
    let ts: Vec<u64> = headers[..=tip.height as usize]
        .iter()
        .map(|h| h.timestamp)
        .collect();
    let mtp = median_time_past(&ts);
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

    let mut tag = [0u8; 24];
    tag[0] = height as u8;
    // Claim exactly subsidy + fees, where fees are what the frozen validator says.
    let probe = BlockBody {
        transactions: {
            let mut v = vec![Transaction::new_coinbase(
                height,
                tag,
                vec![TxOutput {
                    amount: block_subsidy(height),
                    output_type: 0,
                    pkh: payout,
                }],
            )];
            v.extend(txs.clone());
            v
        },
    };
    let total_fees = match validate_economic_block(
        chain.utxo_set(),
        &CanonicalHeader {
            height,
            prev_hash: tip.hash,
            merkle_root: probe.merkle_root(),
            timestamp: T0 + 600 * height,
            nbits,
            nonce: 0,
        },
        &probe,
        MAGIC,
        tip.cumulative_issuance,
    ) {
        Ok(o) => o.total_fees,
        // The Merkle/PoW parts are irrelevant here; only the fee total is wanted.
        Err(_) => 0,
    };
    let mut transactions = vec![Transaction::new_coinbase(
        height,
        tag,
        vec![TxOutput {
            amount: block_subsidy(height) + total_fees,
            output_type: 0,
            pkh: payout,
        }],
    )];
    transactions.extend(txs);
    let body = BlockBody { transactions };
    let merkle = body.merkle_root();
    let timestamp = (T0 + 600 * height).max(mtp + 1);
    let mut nonce = 0u64;
    let (ser, hash) = loop {
        let h = CanonicalHeader {
            height,
            prev_hash: tip.hash,
            merkle_root: merkle,
            timestamp,
            nbits,
            nonce,
        };
        let ser = h.serialize();
        let d = header_pow_hash(MAGIC, &ser, s.pow_params());
        if hash_meets_target(&d, target) {
            break (ser, d);
        }
        nonce += 1;
    };
    let out = chain.connect_block(&ser, body.clone()).unwrap();
    assert_eq!(out, ConnectOutcome::Extended { new_height: height });
    (body, height, hash)
}

/// Advance chain + wallet + mempool together, the way a node would.
fn advance(
    chain: &mut EconomicChain,
    wallet: &mut Wallet,
    mempool: &mut Mempool,
    payout: [u8; 32],
    txs: Vec<Transaction>,
) -> (BlockBody, u64, HeaderId) {
    let confirmed: Vec<[u8; 32]> = txs.iter().map(|t| t.txid()).collect();
    let (body, height, hash) = mine_block(chain, payout, txs);
    wallet.connect_block(height, hash, &body);
    mempool.on_block_connected(chain.utxo_set().clone(), height, &confirmed);
    wallet.sync_mempool(mempool);
    (body, height, hash)
}

// ============================== positive ==============================

#[test]
fn generated_and_imported_keys_derive_the_expected_addresses() {
    let mut w = Wallet::new(NET, MAGIC);
    let a = w.new_address("generated");
    assert_eq!(a.network(), NET);
    assert!(w.owns(&a.pkh()));
    assert_eq!(w.keyring().get(&a.pkh()).unwrap().kind(), KeyKind::Spendable);

    let b = w.import_private_key([77u8; 32], "imported").unwrap();
    assert_eq!(b.pkh(), pkh_of(77));
    // The public key derives through the consensus rule, not a wallet rule.
    let pk = ed25519_dalek::SigningKey::from_bytes(&[77u8; 32])
        .verifying_key()
        .to_bytes();
    assert_eq!(b.pkh(), crate::authorization::pubkey_hash(&pk));
    assert_eq!(w.addresses().len(), 2);
    // Round-trip through text.
    assert_eq!(w.parse_address(&b.encode()).unwrap(), b);
}

#[test]
fn watch_only_addresses_are_tracked_and_watch_only_pubkeys_can_be_planned() {
    let mut w = Wallet::new(NET, MAGIC);
    w.import_watch_only(&addr_of(5)).unwrap();
    assert!(w.owns(&pkh_of(5)));
    assert_eq!(
        w.keyring().get(&pkh_of(5)).unwrap().kind(),
        KeyKind::WatchOnlyAddress
    );
    let pk = ed25519_dalek::SigningKey::from_bytes(&[6u8; 32])
        .verifying_key()
        .to_bytes();
    let a = w.import_watch_only_pubkey(pk, "wo");
    assert_eq!(
        w.keyring().get(&a.pkh()).unwrap().kind(),
        KeyKind::WatchOnlyPubkey
    );
}

#[test]
fn wallet_store_round_trips_through_restart() {
    let dir = tmpdir("open");
    let path = dir.join("wallet.vwlt");
    let before = {
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        w.import_private_key([21u8; 32], "a").unwrap();
        w.new_address("b");
        w.save().unwrap();
        w.addresses()
    };
    // Reopen (the previous lock is released with the previous wallet).
    let w = Wallet::open(&path, NET, MAGIC).unwrap();
    assert_eq!(w.addresses(), before);
    assert_eq!(w.keyring().len(), 2);
}

#[test]
fn backup_export_and_restore_recovers_spending_ability() {
    let dir = tmpdir("bk");
    let backup = dir.join("backup.vwlt");
    let w = wallet_with(31);
    w.export_backup(&backup).unwrap();

    let mut fresh = Wallet::new(NET, MAGIC);
    assert_eq!(fresh.import_backup(&backup).unwrap(), 1);
    assert!(fresh.owns(&pkh_of(31)));
    assert_eq!(
        fresh.keyring().get(&pkh_of(31)).unwrap().kind(),
        KeyKind::Spendable
    );
}

#[test]
fn receiving_a_confirmed_output_updates_the_balance() {
    let (mut w, mut chain, mut mp, _d) = fixture("recv", 1, 0);
    assert_eq!(w.balance(), Balance::default());
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    let b = w.balance();
    assert_eq!(b.confirmed, block_subsidy(1));
    // A fresh coinbase is confirmed but immature, so nothing is spendable yet.
    assert_eq!(b.immature, block_subsidy(1));
    assert_eq!(b.available, 0);
    assert_eq!(w.history().len(), 1);
    let rec = w.history().values().next().unwrap();
    assert!(rec.is_coinbase);
    assert_eq!(rec.confirmations(w.tip_height()), 1);
    w.verify_against_chain(&chain).unwrap();
}

#[test]
fn spending_a_confirmed_output_produces_a_valid_accepted_transaction() {
    let (mut w, mut chain, mut mp, _d) = fixture("spend", 1, 1);
    assert_eq!(w.balance().available, COIN);

    let req = SpendRequest::pay(&addr_of(2), 400_000);
    let (plan, tx) = w.create_transaction(&req).unwrap();
    assert_eq!(plan.inputs.len(), 1);
    assert_eq!(plan.total_in, COIN);
    assert_eq!(plan.total_out + plan.fee, COIN);
    assert!(plan.change > 0);
    assert_eq!(plan.change_index, Some(1));
    // Signing changes only the signatures: the identity was already final.
    assert_eq!(tx.txid(), plan.txid());
    assert_eq!(tx.serialize().len(), plan.size);

    // The frozen economic validator accepts it inside a real block.
    let r = w.submit(&mut mp, &tx).unwrap();
    assert!(matches!(r, TxAdmissionResult::Accepted { .. }));
    let b = w.balance();
    assert_eq!(b.pending_outgoing, COIN);
    assert_eq!(b.available, 0);
    assert_eq!(b.pending_incoming, plan.change);

    advance(&mut chain, &mut w, &mut mp, pkh_of(9), vec![tx.clone()]);
    let b = w.balance();
    assert_eq!(b.confirmed, plan.change);
    assert_eq!(b.available, plan.change);
    assert_eq!(b.pending_incoming, 0);
    assert_eq!(b.pending_outgoing, 0);
    w.verify_against_chain(&chain).unwrap();
}

#[test]
fn exact_spend_creates_no_change_output() {
    let (w, _c, _m, _d) = fixture("exact", 1, 1);
    // Ask for exactly the coin minus the no-change fee.
    let size = transaction_size(1, 1);
    let fee = w.policy().fee_for_size(size);
    let req = SpendRequest::pay(&addr_of(2), COIN - fee);
    let plan = w.plan_spend(&req).unwrap();
    assert_eq!(plan.change, 0);
    assert_eq!(plan.change_index, None);
    assert_eq!(plan.unsigned.outputs.len(), 1);
    assert_eq!(plan.fee, fee);
    assert_eq!(plan.total_in, plan.total_out + plan.fee);
    assert_eq!(plan.size, size);
}

#[test]
fn multiple_inputs_are_selected_and_each_is_signed() {
    let (w, _c, _m, _d) = fixture("multi", 1, 4);
    assert_eq!(w.balance().available, 4 * COIN);
    let req = SpendRequest::pay(&addr_of(2), 3 * COIN);
    let (plan, tx) = w.create_transaction(&req).unwrap();
    assert!(plan.inputs.len() >= 4, "{} inputs", plan.inputs.len());
    assert_eq!(tx.inputs.len(), plan.inputs.len());
    // Every input carries a distinct real signature over its own sighash.
    let cache = TxSighashCache::new(&tx);
    for (i, (_, coin)) in plan.inputs.iter().enumerate() {
        assert_ne!(tx.inputs[i].signature, [0u8; 64]);
        verify_input_authorization(
            &tx,
            &cache,
            i,
            coin.amount,
            coin.output_type,
            &coin.pkh,
            MAGIC,
        )
        .expect("the frozen verifier must accept every wallet signature");
    }
    // Canonical input order.
    let ops: Vec<OutPoint> = plan.inputs.iter().map(|(o, _)| *o).collect();
    let mut sorted = ops.clone();
    sorted.sort();
    assert_eq!(ops, sorted);
}

#[test]
fn fee_is_the_policy_rate_times_the_exact_serialized_size() {
    let (w, _c, _m, _d) = fixture("fee", 1, 2);
    let req = SpendRequest::pay(&addr_of(2), 1_500_000);
    let plan = w.plan_spend(&req).unwrap();
    let expected = w.policy().fee_for_size(plan.size);
    assert_eq!(plan.fee, expected);
    assert_eq!(plan.size, plan.unsigned.serialize().len());
    assert!(plan.fee >= w.policy().min_fee_for_size(plan.size));

    // An explicit fee is honoured when it clears the relay minimum.
    let big = SpendRequest {
        fee: FeeChoice::Explicit(50_000),
        ..SpendRequest::pay(&addr_of(2), 1_000_000)
    };
    let plan2 = w.plan_spend(&big).unwrap();
    assert_eq!(plan2.fee, 50_000);
    assert_eq!(plan2.total_in, plan2.total_out + 50_000);
}

#[test]
fn a_mature_coinbase_can_be_spent() {
    let (mut w, mut chain, mut mp, _d) = fixture("mature", 1, 0);
    // Mine the wallet a coinbase, then bury it to maturity.
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    assert_eq!(w.balance().available, 0, "immature at first");
    for _ in 1..COINBASE_MATURITY {
        advance(&mut chain, &mut w, &mut mp, pkh_of(9), vec![]);
    }
    assert_eq!(w.tip_height(), COINBASE_MATURITY);
    let b = w.balance();
    assert_eq!(b.immature, 0, "the coinbase is mature at tip+1");
    assert_eq!(b.available, block_subsidy(1));

    let (_, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 1_000))
        .unwrap();
    assert!(matches!(
        w.submit(&mut mp, &tx).unwrap(),
        TxAdmissionResult::Accepted { .. }
    ));
    advance(&mut chain, &mut w, &mut mp, pkh_of(9), vec![tx]);
    w.verify_against_chain(&chain).unwrap();
}

#[test]
fn a_pending_receive_becomes_confirmed() {
    // Wallet B receives from wallet A: pending first, confirmed after the block.
    let (mut a, mut chain, mut mp, _d) = fixture("pending", 1, 1);
    let mut b = Wallet::new(NET, MAGIC);
    b.import_private_key([2u8; 32], "b").unwrap();
    b.sync_from_chain_state(&chain);

    let (_, tx) = a
        .create_transaction(&SpendRequest::pay(&addr_of(2), 250_000))
        .unwrap();
    a.submit(&mut mp, &tx).unwrap();
    b.sync_mempool(&mp);
    assert_eq!(b.balance().pending_incoming, 250_000);
    assert_eq!(b.balance().confirmed, 0);

    advance(&mut chain, &mut a, &mut mp, pkh_of(9), vec![tx]);
    b.connect_block(a.tip_height(), a.tip_hash(), &chain.body_by_hash(&a.tip_hash()).unwrap());
    b.sync_mempool(&mp);
    assert_eq!(b.balance().confirmed, 250_000);
    assert_eq!(b.balance().pending_incoming, 0);
    b.verify_against_chain(&chain).unwrap();
}

#[test]
fn disconnect_restores_the_spent_coins() {
    let (mut w, mut chain, mut mp, _d) = fixture("disc", 1, 1);
    let (plan, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 300_000))
        .unwrap();
    w.submit(&mut mp, &tx).unwrap();
    let (body, height, hash) = advance(&mut chain, &mut w, &mut mp, pkh_of(9), vec![tx.clone()]);
    assert_eq!(w.balance().confirmed, plan.change);
    assert_eq!(height, 1);

    // Disconnect that block: the original coin comes back, the change goes away.
    let parent = chain.genesis_hash();
    w.disconnect_block(&body, 0, parent);
    assert_eq!(w.balance().confirmed, COIN);
    assert!(w.confirmed_coins().contains_key(&seed_op(0)));
    assert!(!w.confirmed_coins().contains_key(&OutPoint::new(tx.txid(), 1)));
    let _ = hash;
    // The transaction is pending again, not forgotten.
    assert_eq!(w.history()[&tx.txid()].status, TxStatus::Pending);
}

#[test]
fn a_full_rescan_reproduces_the_incrementally_maintained_state() {
    let (mut w, mut chain, mut mp, _d) = fixture("rescan", 1, 2);
    let (_, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 700_000))
        .unwrap();
    w.submit(&mut mp, &tx).unwrap();
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![tx]);
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    let incremental = w.confirmed_coins().clone();
    let balance = w.balance();
    let history = w.history().clone();

    // A wallet that never saw a block, restored from keys alone.
    let mut fresh = wallet_with(1);
    // Genesis coins are not in any body, so seed them the way a node would from
    // the chain state, then rescan the block range on top.
    fresh.rescan(&chain).unwrap();
    // The rescan sees only block-created coins; genesis coins come from state.
    let mut expected_from_bodies = incremental.clone();
    expected_from_bodies.retain(|op, _| *op != seed_op(0) && *op != seed_op(1));
    assert_eq!(fresh.confirmed_coins(), &expected_from_bodies);
    assert_eq!(fresh.tip_height(), w.tip_height());
    assert_eq!(fresh.tip_hash(), w.tip_hash());

    // The full authoritative view (chain UTXO set) matches exactly.
    let mut authoritative = wallet_with(1);
    authoritative.sync_from_chain_state(&chain);
    assert_eq!(authoritative.confirmed_coins(), &incremental);
    assert_eq!(authoritative.balance(), balance);
    w.verify_against_chain(&chain).unwrap();
    assert!(history.len() >= 2);
}

#[test]
fn a_heavier_chain_reorganization_converges() {
    // Wallet on branch A; a heavier branch B replaces it; after resync the wallet
    // agrees with the chain again.
    let (mut w, mut chain, mut mp, _d) = fixture("reorg", 1, 1);
    let (_, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 200_000))
        .unwrap();
    w.submit(&mut mp, &tx).unwrap();
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![tx.clone()]);
    assert!(w.balance().confirmed > 0);

    // Build a heavier competing branch from genesis (two coinbase-only blocks).
    let s = spec();
    let g = s.header();
    let g_hash = chain.genesis_hash();
    let mut parent = g;
    let mut parent_hash = g_hash;
    let mut ancestors = vec![g.timestamp];
    let mut last_hash = g_hash;
    for h in 1..=2u64 {
        let mtp = median_time_past(&ancestors);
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
        let mut tg = [0u8; 24];
        tg[0] = 0xB0;
        tg[1] = h as u8;
        let body = BlockBody {
            transactions: vec![Transaction::new_coinbase(
                h,
                tg,
                vec![TxOutput {
                    amount: block_subsidy(h),
                    output_type: 0,
                    pkh: pkh_of(9),
                }],
            )],
        };
        let merkle = body.merkle_root();
        let timestamp = (T0 + 100 * h).max(mtp + 1);
        let mut nonce = 0u64;
        let (ser, hash, header) = loop {
            let hd = CanonicalHeader {
                height: h,
                prev_hash: parent_hash,
                merkle_root: merkle,
                timestamp,
                nbits,
                nonce,
            };
            let ser = hd.serialize();
            let d = header_pow_hash(MAGIC, &ser, s.pow_params());
            if hash_meets_target(&d, target) {
                break (ser, d, hd);
            }
            nonce += 1;
        };
        chain.connect_block(&ser, body).unwrap();
        ancestors.push(timestamp);
        parent = header;
        parent_hash = hash;
        last_hash = hash;
    }
    assert_eq!(chain.economic_tip().hash, last_hash);
    assert_eq!(chain.economic_tip().height, 2);

    // Converge: rebuild from the authoritative chain state and reconsider the
    // disconnected transaction in the mempool.
    mp.on_reorg(chain.utxo_set().clone(), 2, &[], &[tx.clone()]);
    w.sync_from_chain_state(&chain);
    w.sync_mempool(&mp);
    w.verify_against_chain(&chain).unwrap();
    // The original coin is spendable again on the new branch (its spend is back
    // in the mempool, so it shows as pending-outgoing).
    assert_eq!(w.balance().confirmed, COIN);
    assert!(mp.contains(&tx.txid()));
    assert_eq!(w.balance().pending_outgoing, COIN);
}

#[test]
fn deterministic_coin_selection_is_stable_and_covers_the_target() {
    let (w, _c, _m, _d) = fixture("select", 1, 6);
    let req = SpendRequest::pay(&addr_of(2), 2_500_000);
    let a = w.plan_spend(&req).unwrap();
    let b = w.plan_spend(&req).unwrap();
    assert_eq!(a, b, "identical state and request must select identically");
    assert!(a.total_in >= a.total_out + a.fee);
    // Largest-first: the chosen coins are the fewest that cover it.
    assert_eq!(a.inputs.len(), 3);
}

// ============================== negative ==============================

#[test]
fn malformed_and_wrong_network_addresses_are_refused() {
    let w = Wallet::new(NET, MAGIC);
    match w.parse_address("not-an-address") {
        Err(WalletError::InvalidAddress(AddressError::MissingSeparator)) => {}
        other => panic!("expected a malformed address, got {other:?}"),
    }
    let mainnet = Address::p2pkh(AddressNetwork::Mainnet, pkh_of(1)).encode();
    assert_eq!(
        w.parse_address(&mainnet).unwrap_err(),
        WalletError::WrongNetwork {
            expected: NET,
            got: AddressNetwork::Mainnet,
        }
    );
    // A single-character typo is a checksum failure, not a silent mis-payment.
    let good = addr_of(1).encode();
    let mut chars: Vec<char> = good.chars().collect();
    let last = chars.len() - 1;
    chars[last] = if chars[last] == 'q' { 'p' } else { 'q' };
    let typo: String = chars.into_iter().collect();
    assert_eq!(
        w.parse_address(&typo).unwrap_err(),
        WalletError::ChecksumMismatch
    );
}

#[test]
fn a_watch_only_address_cannot_be_imported_from_another_network() {
    let mut w = Wallet::new(NET, MAGIC);
    let foreign = Address::p2pkh(AddressNetwork::Mainnet, pkh_of(3));
    assert_eq!(
        w.import_watch_only(&foreign).unwrap_err(),
        WalletError::WrongNetwork {
            expected: NET,
            got: AddressNetwork::Mainnet,
        }
    );
}

#[test]
fn insufficient_funds_is_reported_with_the_shortfall() {
    let (w, _c, _m, _d) = fixture("nofunds", 1, 1);
    match w.plan_spend(&SpendRequest::pay(&addr_of(2), 5 * COIN)) {
        Err(WalletError::InsufficientFunds {
            required,
            available,
        }) => {
            assert!(required > 5 * COIN);
            assert_eq!(available, COIN);
        }
        other => panic!("expected insufficient funds, got {other:?}"),
    }
}

#[test]
fn immature_coinbase_funds_are_reported_distinctly() {
    let (mut w, mut chain, mut mp, _d) = fixture("immature", 1, 0);
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    assert!(w.balance().immature > 0);
    match w.plan_spend(&SpendRequest::pay(&addr_of(2), 1_000)) {
        Err(WalletError::ImmatureFunds {
            available, immature, ..
        }) => {
            assert_eq!(available, 0);
            assert_eq!(immature, block_subsidy(1));
        }
        other => panic!("expected immature funds, got {other:?}"),
    }
    // And the immature coin is never offered to selection.
    assert!(w.spendable_coins().is_empty());
}

#[test]
fn dust_change_is_given_to_the_miner_and_a_dust_output_is_refused() {
    let (w, _c, _m, _d) = fixture("dust", 1, 1);
    // A requested output below the consensus floor is refused outright.
    match w.plan_spend(&SpendRequest::pay(&addr_of(2), 0)) {
        Err(WalletError::DustOutput { index, amount, min }) => {
            assert_eq!(index, 0);
            assert_eq!(amount, 0);
            assert_eq!(min, MIN_OUTPUT_STARDUST);
        }
        other => panic!("expected a dust output, got {other:?}"),
    }
    // Change that would be dust is folded into the fee instead of being created.
    let fee_no_change = w.policy().fee_for_size(transaction_size(1, 1));
    let amount = COIN - fee_no_change - (w.policy().dust_threshold - 1);
    let plan = w.plan_spend(&SpendRequest::pay(&addr_of(2), amount)).unwrap();
    assert_eq!(plan.change, 0, "no uneconomic change output");
    assert_eq!(plan.unsigned.outputs.len(), 1);
    assert_eq!(plan.fee, COIN - amount);
    assert!(plan.fee > fee_no_change);
}

#[test]
fn a_fee_below_the_relay_minimum_is_refused() {
    let mut w = wallet_with(1);
    w.set_policy(SpendPolicy {
        fee_rate: 10,
        min_relay_fee_rate: 10,
        dust_threshold: 1_000,
        max_inputs: 200,
    });
    let (chain, _d) = chain_with("lowfee", seed_utxos(1, 1));
    w.sync_from_chain_state(&chain);
    let req = SpendRequest {
        fee: FeeChoice::Explicit(1),
        ..SpendRequest::pay(&addr_of(2), 100_000)
    };
    match w.plan_spend(&req) {
        Err(WalletError::FeeTooLow { fee, min }) => {
            assert_eq!(fee, 1);
            assert_eq!(min, 10 * transaction_size(1, 2) as u64);
        }
        other => panic!("expected a low fee, got {other:?}"),
    }
}

#[test]
fn a_stale_plan_referring_to_an_unknown_input_is_refused() {
    let (mut w, _c, _m, _d) = fixture("stale", 1, 1);
    let plan = w
        .plan_spend(&SpendRequest::pay(&addr_of(2), 100_000))
        .unwrap();
    // The coin disappears (it was confirmed-spent elsewhere) before signing.
    let op = plan.inputs[0].0;
    w.connect_block(
        1,
        [7u8; 32],
        &BlockBody {
            transactions: vec![
                Transaction::new_coinbase(1, [0u8; 24], vec![TxOutput {
                    amount: 1,
                    output_type: 0,
                    pkh: [0xEE; 32],
                }]),
                Transaction {
                    version: TX_VERSION,
                    inputs: vec![TxInput {
                        prev_txid: op.txid,
                        prev_index: op.index,
                        pubkey: [0u8; 32],
                        signature: [0u8; 64],
                        sequence: SEQUENCE_FINAL,
                    }],
                    outputs: vec![TxOutput {
                        amount: 1,
                        output_type: 0,
                        pkh: [0xEE; 32],
                    }],
                    locktime: 0,
                },
            ],
        },
    );
    assert_eq!(
        w.authorize(&plan).unwrap_err(),
        WalletError::UnknownInput { outpoint: op }
    );
}

#[test]
fn a_watch_only_wallet_can_plan_but_not_sign() {
    let (chain, _d) = chain_with("wo", seed_utxos(1, 1));
    let mut w = Wallet::new(NET, MAGIC);
    let pk = ed25519_dalek::SigningKey::from_bytes(&[1u8; 32])
        .verifying_key()
        .to_bytes();
    w.import_watch_only_pubkey(pk, "wo");
    w.sync_from_chain_state(&chain);
    let plan = w
        .plan_spend(&SpendRequest::pay(&addr_of(2), 100_000))
        .unwrap();
    assert_eq!(
        w.authorize(&plan).unwrap_err(),
        WalletError::WatchOnlyKey { pkh: pkh_of(1) }
    );
}

#[test]
fn a_locked_wallet_refuses_to_sign() {
    let (mut w, _c, _m, _d) = fixture("locked", 1, 1);
    let plan = w
        .plan_spend(&SpendRequest::pay(&addr_of(2), 100_000))
        .unwrap();
    w.lock();
    assert!(w.is_locked());
    assert_eq!(w.authorize(&plan).unwrap_err(), WalletError::Locked);
    w.unlock();
    assert!(w.authorize(&plan).is_ok());
}

#[test]
fn signing_with_a_mismatched_key_is_impossible() {
    // Wallet B watches A's coin (so it can plan) but holds a different key.
    let (chain, _d) = chain_with("mismatch", seed_utxos(1, 1));
    let mut w = Wallet::new(NET, MAGIC);
    let pk = ed25519_dalek::SigningKey::from_bytes(&[1u8; 32])
        .verifying_key()
        .to_bytes();
    w.import_watch_only_pubkey(pk, "not mine");
    w.import_private_key([2u8; 32], "mine").unwrap();
    w.sync_from_chain_state(&chain);
    let plan = w
        .plan_spend(&SpendRequest::pay(&addr_of(3), 100_000))
        .unwrap();
    // The only spendable coin belongs to key 1, which the wallet cannot sign for.
    assert_eq!(
        w.authorize(&plan).unwrap_err(),
        WalletError::WatchOnlyKey { pkh: pkh_of(1) }
    );
}

#[test]
fn an_altered_signature_is_rejected_by_the_frozen_verifier() {
    let (mut w, _c, mut mp, _d) = fixture("altered", 1, 1);
    let (plan, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 100_000))
        .unwrap();
    let coin = &plan.inputs[0].1;

    // The genuine signature verifies.
    let cache = TxSighashCache::new(&tx);
    verify_input_authorization(&tx, &cache, 0, coin.amount, coin.output_type, &coin.pkh, MAGIC)
        .unwrap();

    // One flipped bit and it does not.
    let mut bad = tx.clone();
    bad.inputs[0].signature[0] ^= 0x01;
    let cache = TxSighashCache::new(&bad);
    assert!(
        verify_input_authorization(
            &bad,
            &cache,
            0,
            coin.amount,
            coin.output_type,
            &coin.pkh,
            MAGIC
        )
        .is_err()
    );
    // And the mempool refuses it through its own admission path.
    match w.submit(&mut mp, &bad) {
        Err(WalletError::MempoolRejected(MempoolError::InvalidAuthorization)) => {}
        other => panic!("expected an authorization rejection, got {other:?}"),
    }
    // The wallet did not mark it pending.
    assert_eq!(w.balance().pending_outgoing, 0);
}

#[test]
fn a_mempool_rejection_is_carried_through_verbatim() {
    let (mut w, _c, mut mp, _d) = fixture("reject", 1, 1);
    let (_, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 100_000))
        .unwrap();
    w.submit(&mut mp, &tx).unwrap();
    // The same transaction twice: the mempool's own Duplicate reason surfaces.
    assert_eq!(
        w.submit(&mut mp, &tx).unwrap_err(),
        WalletError::MempoolRejected(MempoolError::Duplicate)
    );
}

#[test]
fn a_corrupt_or_unsupported_wallet_file_is_refused() {
    let dir = tmpdir("badfile");
    let path = dir.join("wallet.vwlt");
    {
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        w.import_private_key([4u8; 32], "k").unwrap();
        w.save().unwrap();
    }
    let good = std::fs::read(&path).unwrap();

    let mut broken = good.clone();
    let i = broken.len() / 2;
    broken[i] ^= 0xff;
    std::fs::write(&path, &broken).unwrap();
    assert_eq!(
        Wallet::open(&path, NET, MAGIC).unwrap_err(),
        WalletError::StoreCorrupt
    );

    let mut old = good.clone();
    old[4..8].copy_from_slice(&42u32.to_le_bytes());
    std::fs::write(&path, &old).unwrap();
    assert_eq!(
        Wallet::open(&path, NET, MAGIC).unwrap_err(),
        WalletError::UnsupportedWalletVersion {
            got: 42,
            expected: crate::econ_wallet_store::STORE_VERSION,
        }
    );

    // And a wallet from the wrong network is refused.
    std::fs::write(&path, &good).unwrap();
    assert_eq!(
        Wallet::open(&path, AddressNetwork::Mainnet, MAGIC).unwrap_err(),
        WalletError::WrongNetwork {
            expected: AddressNetwork::Mainnet,
            got: NET,
        }
    );
}

#[test]
fn lock_contention_prevents_a_second_wallet_handle() {
    let dir = tmpdir("contend");
    let path = dir.join("wallet.vwlt");
    let first = Wallet::open(&path, NET, MAGIC).unwrap();
    assert_eq!(
        Wallet::open(&path, NET, MAGIC).unwrap_err(),
        WalletError::LockContention
    );
    drop(first);
    assert!(Wallet::open(&path, NET, MAGIC).is_ok());
}

#[test]
fn a_rescan_over_a_missing_body_is_reported() {
    let base = tmpdir("norescan");
    let cfg = || EconomicChainConfig {
        spec: spec(),
        network_name: "test".into(),
        chain_id: MAGIC,
        pow_limit: POW_LIMIT,
        genesis_utxos: seed_utxos(1, 1),
    };
    let mut chain = EconomicChain::open(cfg(), &base).unwrap();
    let mut w = wallet_with(1);
    w.sync_from_chain_state(&chain);
    let mut mp = mempool();
    mp.update_chain(chain.utxo_set().clone(), 0, &[], &[]);
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    assert_eq!(chain.economic_tip().height, 2);

    // A rescan works while the bodies are on disk.
    let mut fresh = wallet_with(1);
    fresh.rescan(&chain).unwrap();
    assert_eq!(fresh.tip_height(), 2);
    // A rescan replays block bodies, so it finds the two coinbases. The test's
    // genesis-allocated coin is in no body; on mainnet the genesis set is empty
    // (no premine), so a genesis rescan is complete there.
    assert_eq!(fresh.confirmed_coins().len(), 2);

    // Now simulate a pruned node: the headers and economic state survive, the
    // historical bodies do not.
    drop(chain);
    std::fs::remove_file(base.join("test").join("bodies.vbss")).unwrap();
    let pruned = EconomicChain::open(cfg(), &base).unwrap();
    assert_eq!(pruned.economic_tip().height, 2, "the chain state survives");
    assert!(pruned.body_by_hash(&pruned.economic_tip().hash).is_none());

    let mut w2 = wallet_with(1);
    assert_eq!(
        w2.rescan(&pruned).unwrap_err(),
        WalletError::RescanUnavailable { height: 1 }
    );
    // The authoritative UTXO-set path still works without any historical body.
    w2.sync_from_chain_state(&pruned);
    assert_eq!(w2.confirmed_coins().len(), 3);
    w2.verify_against_chain(&pruned).unwrap();
}

#[test]
fn no_outputs_and_too_many_inputs_are_refused() {
    let (mut w, _c, _m, _d) = fixture("limits", 1, 4);
    assert_eq!(
        w.plan_spend(&SpendRequest {
            outputs: vec![],
            fee: FeeChoice::Estimated,
            change_to: None,
            locktime: 0,
        })
        .unwrap_err(),
        WalletError::NoOutputs
    );
    w.set_policy(SpendPolicy {
        max_inputs: 2,
        ..*w.policy()
    });
    match w.plan_spend(&SpendRequest::pay(&addr_of(2), 3 * COIN)) {
        Err(WalletError::TooManyInputs { needed, max }) => {
            assert_eq!(needed, 3);
            assert_eq!(max, 2);
        }
        other => panic!("expected a too-many-inputs refusal, got {other:?}"),
    }
}

#[test]
fn key_validity_follows_ed25519_not_a_wallet_rule() {
    // Every 32-byte string is a valid Ed25519 *seed*, so importing one always
    // succeeds and the derived public key is canonical by construction — the
    // wallet does not invent a stricter rule than the signature scheme has.
    let mut w = Wallet::new(NET, MAGIC);
    for seed in [[0u8; 32], [0xFFu8; 32], [1u8; 32]] {
        let a = w.import_private_key(seed, "k").unwrap();
        let pk = ed25519_dalek::SigningKey::from_bytes(&seed)
            .verifying_key()
            .to_bytes();
        assert!(ed25519_dalek::VerifyingKey::from_bytes(&pk).is_ok());
        assert_eq!(a.pkh(), crate::authorization::pubkey_hash(&pk));
    }

    // A *public* key that is not a canonical point can be watched (ownership is
    // by pkh) but can never authorize a spend — and that verdict comes from the
    // frozen verifier, not from the wallet.
    let mut bogus = [0u8; 32];
    bogus[31] = 1;
    assert!(ed25519_dalek::VerifyingKey::from_bytes(&bogus).is_err());
    let a = w.import_watch_only_pubkey(bogus, "bogus");
    assert!(w.owns(&a.pkh()));
    let tx = Transaction {
        version: TX_VERSION,
        inputs: vec![TxInput {
            prev_txid: [1u8; 32],
            prev_index: 0,
            pubkey: bogus,
            signature: [0u8; 64],
            sequence: SEQUENCE_FINAL,
        }],
        outputs: vec![TxOutput {
            amount: 1,
            output_type: 0,
            pkh: a.pkh(),
        }],
        locktime: 0,
    };
    let cache = TxSighashCache::new(&tx);
    assert_eq!(
        verify_input_authorization(&tx, &cache, 0, 10, 0, &a.pkh(), MAGIC),
        Err(AuthError::MalformedPublicKey)
    );
}

// ============================== property ==============================

#[test]
fn property_identical_keys_and_chain_give_identical_wallet_state() {
    let (chain, _d) = chain_with("propstate", seed_utxos(1, 5));
    let mut a = wallet_with(1);
    let mut b = wallet_with(1);
    a.sync_from_chain_state(&chain);
    b.sync_from_chain_state(&chain);
    assert_eq!(a.confirmed_coins(), b.confirmed_coins());
    assert_eq!(a.balance(), b.balance());
    assert_eq!(a.addresses(), b.addresses());
}

#[test]
fn property_selection_covers_the_target_and_excludes_ineligible_coins() {
    let (mut w, mut chain, mut mp, _d) = fixture("propsel", 1, 5);
    // Mine an immature coinbase to the wallet and put one coin in flight.
    advance(&mut chain, &mut w, &mut mp, pkh_of(1), vec![]);
    let (_, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 900_000))
        .unwrap();
    w.submit(&mut mp, &tx).unwrap();

    for amount in [1u64, 1_000, 500_000, 1_500_000, 2_500_000] {
        let req = SpendRequest::pay(&addr_of(2), amount);
        match w.plan_spend(&req) {
            Ok(plan) => {
                assert!(plan.total_in >= plan.total_out + plan.fee);
                assert_eq!(plan.total_in, plan.total_out + plan.fee);
                for (op, coin) in &plan.inputs {
                    assert!(w.is_mature(coin), "an immature coin was selected");
                    assert!(
                        !w.pending_spends().contains(op),
                        "a pending-spent coin was selected"
                    );
                    assert!(w.owns(&coin.pkh));
                }
                // Deterministic: the same request selects the same coins.
                assert_eq!(w.plan_spend(&req).unwrap(), plan);
            }
            Err(WalletError::InsufficientFunds { .. }) => {}
            Err(e) => panic!("unexpected {e:?}"),
        }
    }
}

#[test]
fn property_wallet_transactions_round_trip_canonically() {
    let (w, _c, _m, _d) = fixture("propcanon", 1, 4);
    for amount in [1_000u64, 250_000, 1_200_000, 2_800_000] {
        let (plan, tx) = w
            .create_transaction(&SpendRequest::pay(&addr_of(2), amount))
            .unwrap();
        let bytes = tx.serialize();
        assert_eq!(Transaction::deserialize(&bytes).unwrap(), tx);
        assert_eq!(bytes.len(), plan.size);
        // The identity is fixed at plan time; only the wtxid moves with signatures.
        assert_eq!(tx.txid(), plan.txid());
        assert_ne!(tx.wtxid(), plan.unsigned.wtxid());
    }
}

#[test]
fn property_size_formula_matches_serialization() {
    let (w, _c, _m, _d) = fixture("propsize", 1, 6);
    for amount in [1_000u64, 900_000, 1_900_000, 3_500_000, 4_500_000] {
        let plan = w
            .plan_spend(&SpendRequest::pay(&addr_of(2), amount))
            .unwrap();
        let n_out = plan.unsigned.outputs.len();
        assert_eq!(
            transaction_size(plan.inputs.len(), n_out),
            plan.unsigned.serialize().len()
        );
        // Signing does not change the size (signatures are fixed width).
        let signed = w.authorize(&plan).unwrap();
        assert_eq!(signed.serialize().len(), plan.size);
    }
}

#[test]
fn property_signing_is_deterministic() {
    let (w, _c, _m, _d) = fixture("propdet", 1, 2);
    let req = SpendRequest::pay(&addr_of(2), 750_000);
    let a = w.create_transaction(&req).unwrap().1;
    let b = w.create_transaction(&req).unwrap().1;
    assert_eq!(a, b, "Ed25519 is deterministic: the same spend signs the same");
    assert_eq!(a.wtxid(), b.wtxid());
}

#[test]
fn property_no_secret_appears_in_debug_or_error_output() {
    let secret = [0x7Au8; 32];
    let secret_hex = hex::encode(secret);
    let mut w = Wallet::new(NET, MAGIC);
    w.import_private_key(secret, "primary").unwrap();
    let (chain, _d) = chain_with("propsecret", seed_utxos(0x7A, 1));
    w.sync_from_chain_state(&chain);

    let mut rendered = format!("{w:?} {:?} {:?}", w.keyring(), w.balance());
    if let Ok((plan, tx)) = w.create_transaction(&SpendRequest::pay(&addr_of(2), 100)) {
        rendered.push_str(&format!("{plan:?} {tx:?}"));
    }
    for e in [
        WalletError::Locked,
        WalletError::UnknownKey { pkh: pkh_of(0x7A) },
        WalletError::SigningFailed {
            input_index: 0,
            source: AuthError::PubkeyHashMismatch,
        },
        WalletError::StoreCorrupt,
    ] {
        rendered.push_str(&format!("{e} {e:?}"));
    }
    assert!(
        !rendered.contains(&secret_hex),
        "a private key reached rendered output"
    );
    // The secret is not present as raw bytes either.
    assert!(!rendered.as_bytes().windows(32).any(|c| c == secret));
    assert!(rendered.contains("<redacted>"));
}

// ============================== regression ==============================

#[test]
fn regression_a_wallet_transaction_validates_through_economic_consensus() {
    let (mut w, mut chain, mut mp, _d) = fixture("econreg", 1, 2);
    let (plan, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 1_250_000))
        .unwrap();
    // Admitted by the mempool ...
    assert!(matches!(
        w.submit(&mut mp, &tx).unwrap(),
        TxAdmissionResult::Accepted { .. }
    ));
    // ... and by the frozen economic validator, inside a real block.
    let before = chain.utxo_set().clone();
    let (body, height, _) = advance(&mut chain, &mut w, &mut mp, pkh_of(9), vec![tx.clone()]);
    let header = chain.header_by_hash(&chain.economic_tip().hash).unwrap();
    let outcome = validate_economic_block(&before, &header, &body, MAGIC, 0).unwrap();
    assert_eq!(outcome.total_fees, plan.fee);
    assert_eq!(height, 1);
    // The wallet's own accounting agrees with consensus.
    assert_eq!(plan.total_in - plan.total_out, plan.fee);
    w.verify_against_chain(&chain).unwrap();
}

#[test]
fn regression_wallet_actions_never_mutate_the_chain() {
    let (mut w, chain, mut mp, _d) = fixture("nomut", 1, 3);
    let tip_before = chain.economic_tip();
    let utxos_before = chain.utxo_set().commitment();
    let mempool_before = mp.stats();

    let plan = w
        .plan_spend(&SpendRequest::pay(&addr_of(2), 500_000))
        .unwrap();
    let _tx = w.authorize(&plan).unwrap();
    // Planning and signing alone touch nothing.
    assert_eq!(chain.economic_tip(), tip_before);
    assert_eq!(chain.utxo_set().commitment(), utxos_before);
    assert_eq!(mp.stats(), mempool_before);

    // Submission changes the mempool only — never the chain.
    w.submit(&mut mp, &_tx).unwrap();
    assert_eq!(chain.economic_tip(), tip_before);
    assert_eq!(chain.utxo_set().commitment(), utxos_before);
    assert_eq!(mp.len(), 1);
}

#[test]
fn regression_consensus_and_serialization_are_unchanged() {
    assert_eq!(MIN_OUTPUT_STARDUST, 1);
    assert_eq!(COINBASE_MATURITY, 100);
    assert_eq!(INPUT_LEN, 136);
    assert_eq!(OUTPUT_LEN, 41);
    assert_eq!(TX_VERSION, 1);
    assert_eq!(OUTPUT_TYPE_P2PKH_ED25519, 0);
    assert_eq!(transaction_size(1, 2), 4 + 4 + 136 + 4 + 2 * 41 + 8);
    // The wallet's pkh is exactly the consensus pkh.
    let pk = ed25519_dalek::SigningKey::from_bytes(&[1u8; 32])
        .verifying_key()
        .to_bytes();
    assert_eq!(
        Address::from_pubkey(NET, &pk).pkh(),
        crate::authorization::pubkey_hash(&pk)
    );
}

#[test]
fn regression_the_wallet_submits_only_through_mempool_admission() {
    // A transaction the mempool would refuse never becomes pending, and the
    // refusal is the mempool's own — the wallet adds no verdict of its own.
    let (mut w, _c, mut mp, _d) = fixture("admitonly", 1, 1);
    let (_, tx) = w
        .create_transaction(&SpendRequest::pay(&addr_of(2), 100_000))
        .unwrap();
    let mut conflicting = tx.clone();
    conflicting.outputs[0].amount -= 1; // a different txid spending the same coin
    let conflicting = {
        // Re-sign so only the double-spend is the reason for rejection.
        let plan = w
            .plan_spend(&SpendRequest {
                outputs: vec![SpendOutput {
                    pkh: pkh_of(3),
                    amount: 99_999,
                }],
                fee: FeeChoice::Estimated,
                change_to: None,
                locktime: 0,
            })
            .unwrap();
        let _ = conflicting;
        w.authorize(&plan).unwrap()
    };
    w.submit(&mut mp, &tx).unwrap();
    match w.submit(&mut mp, &conflicting) {
        Err(WalletError::MempoolRejected(MempoolError::DoubleSpend { conflict })) => {
            assert_eq!(conflict, tx.txid());
        }
        other => panic!("expected a double-spend rejection, got {other:?}"),
    }
    assert_eq!(mp.len(), 1, "the refused transaction never entered");
}

#[test]
fn regression_the_wallet_lock_is_a_real_file_lock() {
    let dir = tmpdir("lockfile");
    let path = dir.join("wallet.vwlt");
    let l = WalletLock::acquire(&path).unwrap();
    assert_eq!(
        Wallet::open(&path, NET, MAGIC).unwrap_err(),
        WalletError::LockContention
    );
    drop(l);
    assert!(Wallet::open(&path, NET, MAGIC).is_ok());
}

// ---- M-1: a session key is used but never saved or backed up ----

#[test]
fn m1_a_session_key_is_used_but_never_saved_or_backed_up() {
    let contains = |hay: &[u8], needle: &[u8]| hay.windows(needle.len()).any(|w| w == needle);
    let dir = tmpdir("m1_session");
    let path = dir.join("wallet.vwlt");
    let backup = dir.join("backup.vwlt");
    let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
    let own = w.import_private_key([0x3C; 32], "own").unwrap();
    let session = w.import_session_private_key([0x5A; 32], "faucet").unwrap();
    assert!(w.owns(&session.pkh()));
    assert!(w.keyring().get(&session.pkh()).unwrap().is_spendable());
    assert!(w.addresses().contains(&session));

    w.save().unwrap();
    w.export_backup(&backup).unwrap();
    for f in [&path, &backup] {
        let raw = std::fs::read(f).unwrap();
        assert!(!contains(&raw, &[0x5A; 32]), "no session secret in {}", f.display());
        assert!(contains(&raw, &[0x3C; 32]), "the wallet's own key is saved as before");
    }
    drop(w);

    // Reopened without the key being supplied again: it is simply not there,
    // while the wallet's own key is.
    let reopened = Wallet::open(&path, NET, MAGIC).unwrap();
    assert!(!reopened.owns(&session.pkh()));
    assert!(reopened.keyring().get(&own.pkh()).unwrap().is_spendable());
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- M-13 Stage 2: encryption state, saves, dirty tracking, backups ----

mod m13 {
    use super::*;
    use crate::econ_wallet_store::{KdfParams, SALT_LEN};

    /// Cheap, in-cap Argon2 parameters: these tests exercise the wallet, not
    /// the cost. One test uses the real writer default.
    const CHEAP: KdfParams = KdfParams {
        m_kib: 8,
        t: 1,
        p: 1,
    };
    const PASS: &[u8] = b"synthetic stage-two passphrase";

    fn unlock(p: &[u8]) -> Passphrase {
        Passphrase::for_unlock(p.to_vec()).unwrap()
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// A new encrypted wallet at `path` under the cheap parameters.
    fn create_cheap(path: &Path) -> Wallet {
        let cipher = WalletCipher::derive(&unlock(PASS), [0x22u8; SALT_LEN], CHEAP).unwrap();
        let lock = WalletLock::acquire(path).unwrap();
        Wallet::create_encrypted_with(path, NET, MAGIC, cipher, lock).unwrap()
    }

    fn reopen(path: &Path, p: &[u8]) -> Result<Wallet, WalletError> {
        Wallet::open_encrypted(path, NET, MAGIC, unlock(p))
    }

    fn is_encrypted_file(path: &Path) -> bool {
        matches!(
            store::classify(&std::fs::read(path).unwrap()),
            Ok(store::FileState::Encrypted(_))
        )
    }

    // ---------------- state and opening ----------------

    #[test]
    fn m13_a_plaintext_wallet_opens_and_stays_plaintext() {
        let dir = tmpdir("m13_plain");
        let path = dir.join("wallet.vwlt");
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        assert!(!w.is_encrypted());
        w.new_address("a");
        w.save().unwrap();
        assert_eq!(store::classify(&std::fs::read(&path).unwrap()), Ok(store::FileState::Plaintext));
        drop(w);
        assert!(!Wallet::open(&path, NET, MAGIC).unwrap().is_encrypted());
        // The encrypted opener refuses a plaintext file rather than reading it.
        assert_eq!(
            reopen(&path, PASS).unwrap_err(),
            WalletError::Store(WalletStoreError::NotEncrypted)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_an_encrypted_wallet_is_created_and_reopened_with_its_passphrase() {
        let dir = tmpdir("m13_create");
        let path = dir.join("wallet.vwlt");
        let addrs = {
            let mut w = create_cheap(&path);
            assert!(w.is_encrypted());
            assert!(!w.has_unsaved_changes(), "a new wallet is written at creation");
            assert!(is_encrypted_file(&path));
            w.import_private_key([0x44; 32], "spend").unwrap();
            w.new_address("fresh");
            w.save().unwrap();
            w.addresses()
        };
        let w = reopen(&path, PASS).unwrap();
        assert!(w.is_encrypted());
        assert!(!w.has_unsaved_changes(), "an opened wallet starts clean");
        assert_eq!(w.addresses(), addrs);
        assert!(w.keyring().get(&pkh_of(0x44)).unwrap().is_spendable());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_creation_never_replaces_an_existing_file() {
        let dir = tmpdir("m13_noreplace");
        let path = dir.join("wallet.vwlt");
        drop(Wallet::open(&path, NET, MAGIC).unwrap());
        let before = std::fs::read(&path).unwrap();
        let err = Wallet::create_encrypted(
            &path,
            NET,
            MAGIC,
            Passphrase::for_setting(b"synthetic setting phrase".to_vec()).unwrap(),
        )
        .unwrap_err();
        assert!(matches!(err, WalletError::Store(WalletStoreError::Io(_))));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_creation_uses_the_writer_default_and_the_setting_minimum() {
        let dir = tmpdir("m13_writer");
        let path = dir.join("wallet.vwlt");
        // An unlock-grade passphrase too short to be set is refused.
        assert_eq!(
            Wallet::create_encrypted(&path, NET, MAGIC, unlock(b"eleven byte")).unwrap_err(),
            WalletError::Store(WalletStoreError::PassphraseLength { min: 12, max: 1024 })
        );
        assert!(!path.exists(), "nothing written for a refused passphrase");
        let w = Wallet::create_encrypted(
            &path,
            NET,
            MAGIC,
            Passphrase::for_setting(b"synthetic setting phrase".to_vec()).unwrap(),
        )
        .unwrap();
        drop(w);
        match store::classify(&std::fs::read(&path).unwrap()).unwrap() {
            store::FileState::Encrypted(h) => assert_eq!(h.kdf, store::KDF_WRITER_DEFAULT),
            other => panic!("{other:?}"),
        }
        assert!(reopen(&path, b"synthetic setting phrase").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_an_encrypted_wallet_is_refused_without_the_right_passphrase() {
        let dir = tmpdir("m13_refuse");
        let path = dir.join("wallet.vwlt");
        {
            let mut w = create_cheap(&path);
            w.import_private_key([0x45; 32], "k").unwrap();
            w.save().unwrap();
        }
        // No unlock secret: the plaintext opener refuses it, and never reads it.
        assert_eq!(
            Wallet::open(&path, NET, MAGIC).unwrap_err(),
            WalletError::Store(WalletStoreError::Encrypted)
        );
        assert_eq!(
            reopen(&path, b"wrong").unwrap_err(),
            WalletError::Store(WalletStoreError::BadPassword)
        );
        // Tampered, trailer recomputed: still refused.
        let mut b = std::fs::read(&path).unwrap();
        b[store::ENC_HEADER_LEN] ^= 1;
        let split = b.len() - 32;
        let mut h = blake3::Hasher::new();
        h.update(b"Veltris/wallet-store/1");
        h.update(&b[..split]);
        b[split..].copy_from_slice(h.finalize().as_bytes());
        std::fs::write(&path, &b).unwrap();
        assert_eq!(
            reopen(&path, PASS).unwrap_err(),
            WalletError::Store(WalletStoreError::BadPassword)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_debug_output_of_an_encrypted_wallet_holds_no_secret() {
        let dir = tmpdir("m13_debug");
        let path = dir.join("wallet.vwlt");
        let mut w = create_cheap(&path);
        w.import_private_key([0x46; 32], "k").unwrap();
        let shown = format!("{w:?}");
        assert!(!shown.contains(&hex::encode([0x46u8; 32])));
        assert!(!shown.contains("synthetic"));
        assert!(shown.contains("<redacted>"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- saves ----------------

    #[test]
    fn m13_a_save_keeps_the_wallet_in_its_own_form() {
        let dir = tmpdir("m13_form");
        let enc = dir.join("enc.vwlt");
        let plain = dir.join("plain.vwlt");
        let mut e = create_cheap(&enc);
        let mut p = Wallet::open(&plain, NET, MAGIC).unwrap();
        for w in [&mut e, &mut p] {
            w.import_private_key([0x47; 32], "k").unwrap();
            w.save().unwrap();
        }
        assert!(is_encrypted_file(&enc));
        assert!(!contains(&std::fs::read(&enc).unwrap(), &[0x47; 32]));
        assert!(!is_encrypted_file(&plain));
        assert!(contains(&std::fs::read(&plain).unwrap(), &[0x47; 32]));
        // Many saves later the encrypted wallet is still encrypted.
        for i in 0..5u8 {
            e.set_birth_height(u64::from(i) + 10);
            e.save().unwrap();
            assert!(is_encrypted_file(&enc));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_a_clean_wallet_is_not_rewritten_and_a_dirty_one_takes_a_fresh_nonce() {
        let dir = tmpdir("m13_dirty");
        let path = dir.join("wallet.vwlt");
        let mut w = create_cheap(&path);
        w.import_private_key([0x48; 32], "k").unwrap();
        assert!(w.has_unsaved_changes());
        w.save().unwrap();
        assert!(!w.has_unsaved_changes());
        let first = std::fs::read(&path).unwrap();
        // Clean: saving again (as shutdown does) leaves the bytes alone, and
        // says it did.
        for _ in 0..3 {
            assert_eq!(w.save().unwrap(), SaveOutcome::Unchanged);
        }
        assert_eq!(std::fs::read(&path).unwrap(), first);
        // Dirty: rewritten, with a different nonce, same logical content.
        w.set_birth_height(5);
        assert_eq!(w.save().unwrap(), SaveOutcome::Written);
        let second = std::fs::read(&path).unwrap();
        assert_ne!(&first[48..72], &second[48..72], "nonce reused");
        assert_eq!(&first[32..48], &second[32..48], "one salt per wallet");
        drop(w);
        let back = reopen(&path, PASS).unwrap();
        assert_eq!(back.birth_height(), 5);
        assert!(back.owns(&pkh_of(0x48)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_a_failed_save_keeps_the_old_file_and_stays_dirty() {
        let dir = tmpdir("m13_fail");
        let path = dir.join("wallet.vwlt");
        let mut w = create_cheap(&path);
        w.import_private_key([0x49; 32], "k").unwrap();
        w.save().unwrap();
        let before = std::fs::read(&path).unwrap();
        w.set_birth_height(9);
        // A directory where the temporary file goes: the stale-temp removal
        // unlinks files only and the exclusive create refuses it, so the write
        // fails whatever the account's privileges.
        let tmp = dir.join("wallet.vwlt.tmp");
        std::fs::create_dir(&tmp).unwrap();
        let failed = w.save();
        std::fs::remove_dir(&tmp).unwrap();
        assert!(failed.is_err());
        assert!(w.has_unsaved_changes(), "a failed save must leave the wallet dirty");
        assert_eq!(std::fs::read(&path).unwrap(), before, "the previous file is intact");
        assert!(is_encrypted_file(&path), "no plaintext fallback");
        // The retry succeeds and clears it.
        assert_eq!(w.save().unwrap(), SaveOutcome::Written);
        assert!(!w.has_unsaved_changes());
        drop(w);
        assert_eq!(reopen(&path, PASS).unwrap().birth_height(), 9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- dirty tracking ----------------

    #[test]
    fn m13_persistent_changes_mark_dirty_and_read_only_work_does_not() {
        let dir = tmpdir("m13_marks");
        let path = dir.join("wallet.vwlt");
        let mut w = create_cheap(&path);
        let clean = |w: &mut Wallet| {
            w.save().unwrap();
            assert!(!w.has_unsaved_changes());
        };
        w.new_address("a");
        assert!(w.has_unsaved_changes(), "new_address");
        clean(&mut w);
        w.import_private_key([0x50; 32], "b").unwrap();
        assert!(w.has_unsaved_changes(), "import_private_key");
        clean(&mut w);
        w.import_watch_only(&addr_of(0x51)).unwrap();
        assert!(w.has_unsaved_changes(), "import_watch_only");
        clean(&mut w);
        w.import_watch_only_pubkey([0x52; 32], "c");
        assert!(w.has_unsaved_changes(), "import_watch_only_pubkey");
        clean(&mut w);
        w.set_birth_height(7);
        assert!(w.has_unsaved_changes(), "set_birth_height");
        clean(&mut w);
        w.set_birth_height(7);
        assert!(!w.has_unsaved_changes(), "an unchanged birth height");
        // Re-importing what the wallet already holds changes nothing.
        w.import_private_key([0x50; 32], "b").unwrap();
        w.import_watch_only(&addr_of(0x51)).unwrap();
        assert!(!w.has_unsaved_changes(), "an identical re-import");
        // A changed label is a persistent change.
        w.import_private_key([0x50; 32], "relabelled").unwrap();
        assert!(w.has_unsaved_changes(), "a new label");
        clean(&mut w);
        // Read-only work and runtime-only changes.
        let _ = w.addresses();
        let _ = w.balance();
        let _ = w.keyring().len();
        w.lock();
        w.unlock();
        w.set_policy(SpendPolicy::default());
        w.export_backup(&dir.join("b.vwlt")).unwrap();
        w.import_session_private_key([0x53; 32], "faucet").unwrap();
        assert!(!w.has_unsaved_changes(), "session keys and reads are not persistent changes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- backups ----------------

    #[test]
    fn m13_save_says_what_it_did() {
        let mut mem = Wallet::new(NET, MAGIC);
        mem.new_address("a");
        assert_eq!(mem.save().unwrap(), SaveOutcome::InMemory);
        let dir = tmpdir("m13_outcome");
        let path = dir.join("wallet.vwlt");
        let mut w = Wallet::open(&path, NET, MAGIC).unwrap();
        assert_eq!(w.save().unwrap(), SaveOutcome::Unchanged, "a just-created file");
        w.new_address("b");
        assert_eq!(w.save().unwrap(), SaveOutcome::Written);
        assert_eq!(w.save().unwrap(), SaveOutcome::Unchanged);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_exporting_a_backup_changes_nothing_in_the_wallet() {
        let dir = tmpdir("m13_export_state");
        let path = dir.join("wallet.vwlt");
        let mut w = create_cheap(&path);
        w.import_private_key([0x64; 32], "k").unwrap();
        w.save().unwrap();
        let file = std::fs::read(&path).unwrap();
        for i in 0..3 {
            w.export_backup(&dir.join(format!("b{i}.vwlt"))).unwrap();
        }
        assert!(!w.has_unsaved_changes());
        assert!(w.is_encrypted());
        assert_eq!(w.save().unwrap(), SaveOutcome::Unchanged);
        assert_eq!(std::fs::read(&path).unwrap(), file);
        // Each backup has its own nonce; all share the wallet's salt and open.
        let bks: Vec<Vec<u8>> =
            (0..3).map(|i| std::fs::read(dir.join(format!("b{i}.vwlt"))).unwrap()).collect();
        for b in &bks {
            assert_eq!(&b[32..48], &file[32..48]);
        }
        assert!(bks[0][48..72] != bks[1][48..72] && bks[1][48..72] != bks[2][48..72]);
        assert!(bks[0][48..72] != file[48..72]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_a_backup_is_in_the_wallets_own_form_and_never_holds_session_keys() {
        let dir = tmpdir("m13_bk");
        let enc = dir.join("enc.vwlt");
        let mut e = create_cheap(&enc);
        e.import_private_key([0x54; 32], "secret-label").unwrap();
        e.import_session_private_key([0x55; 32], "faucet").unwrap();
        let ebk = dir.join("enc.bak");
        e.export_backup(&ebk).unwrap();
        let raw = std::fs::read(&ebk).unwrap();
        assert!(is_encrypted_file(&ebk));
        for needle in [&[0x54u8; 32][..], &[0x55u8; 32][..], b"secret-label", &pkh_of(0x54)[..]] {
            assert!(!contains(&raw, needle));
        }
        // §19: the secret's hex form (either case) and the pkh's are absent too.
        for hex_form in [
            hex::encode([0x54u8; 32]),
            hex::encode_upper([0x54u8; 32]),
            hex::encode([0x55u8; 32]),
            hex::encode(pkh_of(0x54)),
        ] {
            assert!(!contains(&raw, hex_form.as_bytes()), "{hex_form}");
        }
        // Same salt as the wallet; opens with the same passphrase; no session key.
        e.save().unwrap();
        assert_eq!(&std::fs::read(&enc).unwrap()[32..48], &raw[32..48]);
        let (doc, _) = store::load_encrypted_for(&ebk, NET, MAGIC, &unlock(PASS)).unwrap();
        assert!(doc.keyring.owns(&pkh_of(0x54)));
        assert!(!doc.keyring.owns(&pkh_of(0x55)));

        let plain = dir.join("plain.vwlt");
        let mut p = Wallet::open(&plain, NET, MAGIC).unwrap();
        p.import_private_key([0x56; 32], "k").unwrap();
        p.import_session_private_key([0x57; 32], "faucet").unwrap();
        let pbk = dir.join("plain.bak");
        p.export_backup(&pbk).unwrap();
        let raw = std::fs::read(&pbk).unwrap();
        assert!(!is_encrypted_file(&pbk));
        assert!(contains(&raw, &[0x56; 32]));
        assert!(!contains(&raw, &[0x57; 32]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_a_bad_encrypted_backup_imports_nothing() {
        let dir = tmpdir("m13_bad_bk");
        let src = dir.join("src.vwlt");
        let mut s = create_cheap(&src);
        s.import_private_key([0x58; 32], "k").unwrap();
        let bk = dir.join("bk.vwlt");
        s.export_backup(&bk).unwrap();
        let dst = dir.join("dst.vwlt");
        let mut d = create_cheap(&dst);
        let before = d.keyring().persistent_only();
        assert_eq!(
            d.import_encrypted_backup(&bk, unlock(b"wrong")).unwrap_err(),
            WalletError::Store(WalletStoreError::BadPassword)
        );
        let mut t = std::fs::read(&bk).unwrap();
        t[store::ENC_HEADER_LEN + 3] ^= 1;
        let tampered = dir.join("t.vwlt");
        std::fs::write(&tampered, &t).unwrap();
        assert!(d.import_encrypted_backup(&tampered, unlock(PASS)).is_err());
        // An encrypted backup cannot slip in through the plaintext importer.
        assert_eq!(
            d.import_backup(&bk).unwrap_err(),
            WalletError::Store(WalletStoreError::Encrypted)
        );
        assert_eq!(d.keyring().persistent_only(), before);
        assert!(!d.has_unsaved_changes());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_imports_never_change_the_receiving_wallets_form() {
        let dir = tmpdir("m13_import");
        // An encrypted backup.
        let src = dir.join("src.vwlt");
        let mut s = create_cheap(&src);
        s.import_private_key([0x60; 32], "k").unwrap();
        let ebk = dir.join("e.bak");
        s.export_backup(&ebk).unwrap();
        // A plaintext backup.
        let mut ps = Wallet::new(NET, MAGIC);
        ps.import_private_key([0x61; 32], "k").unwrap();
        let pbk = dir.join("p.bak");
        ps.export_backup(&pbk).unwrap();

        // Encrypted backup into an encrypted wallet: still encrypted.
        let ed = dir.join("ed.vwlt");
        let mut e = create_cheap(&ed);
        assert_eq!(e.import_encrypted_backup(&ebk, unlock(PASS)).unwrap(), 1);
        assert!(e.has_unsaved_changes());
        // Plaintext backup into the same encrypted wallet: saved encrypted.
        assert_eq!(e.import_backup(&pbk).unwrap(), 1);
        e.save().unwrap();
        assert!(e.is_encrypted() && is_encrypted_file(&ed));
        let raw = std::fs::read(&ed).unwrap();
        assert!(!contains(&raw, &[0x60; 32]) && !contains(&raw, &[0x61; 32]));
        // Importing the same backup again changes nothing and stays clean.
        assert_eq!(e.import_backup(&pbk).unwrap(), 0);
        assert!(!e.has_unsaved_changes());

        // Encrypted backup into a deliberately plaintext wallet: stays plaintext.
        let pd = dir.join("pd.vwlt");
        let mut p = Wallet::open(&pd, NET, MAGIC).unwrap();
        assert_eq!(p.import_encrypted_backup(&ebk, unlock(PASS)).unwrap(), 1);
        p.save().unwrap();
        assert!(!p.is_encrypted() && !is_encrypted_file(&pd));
        assert!(contains(&std::fs::read(&pd).unwrap(), &[0x60; 32]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn m13_session_keys_stay_out_of_encrypted_saves_and_reopen() {
        let dir = tmpdir("m13_m1");
        let path = dir.join("wallet.vwlt");
        let session = {
            let mut w = create_cheap(&path);
            w.import_private_key([0x62; 32], "own").unwrap();
            let s = w.import_session_private_key([0x63; 32], "faucet").unwrap();
            assert!(w.owns(&s.pkh()));
            assert!(w.keyring().get(&s.pkh()).unwrap().is_spendable());
            w.save().unwrap();
            s
        };
        let w = reopen(&path, PASS).unwrap();
        assert!(!w.owns(&session.pkh()));
        assert!(w.keyring().get(&pkh_of(0x62)).unwrap().is_spendable());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------------- §19: what a failed save leaves, and a locked wallet ----

    /// §19 "no plaintext on disk … a temp file left by a failed save": the
    /// rename is made to fail after the encrypted temp is complete (the wallet
    /// path is a non-empty directory), so a temp really is left; its bytes hold
    /// no secret (raw or hex), label or pkh, and it is private.
    #[cfg(unix)]
    #[test]
    fn m13_a_temp_left_by_a_failed_encrypted_save_holds_no_secret() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmpdir("m13_failtmp");
        let path = dir.join("wallet.vwlt");
        let mut w = create_cheap(&path);
        w.import_private_key([0x5B; 32], "temp-secret-label").unwrap();
        w.save().unwrap();
        // Replace the wallet file with an occupied directory: the staged temp is
        // written and fsynced, then the rename over it fails.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("occupied"), b"x").unwrap();
        w.set_birth_height(5);
        assert!(w.save().is_err());

        // THE HEX FORMS ARE BOUND TO NAMES FIRST, and must be. Written inline as
        // `hex::encode(..).as_bytes()` the array borrows a String that is dropped
        // at the end of that expression -- E0716, three of them, which is what
        // the first hosted Linux build of this test said. The two raw entries
        // below are rvalues borrowed directly in a `let`, so temporary lifetime
        // extension covers them; a method call on the temporary blocks it, which
        // is why exactly these three were rejected and those two were not.
        // THIS FILE IS `#[cfg(unix)]` AND CANNOT BE COMPILED ON THE WINDOWS HOST
        // IT WAS WRITTEN ON -- only CI sees it, so it is checked by eye here.
        let key_hex = hex::encode([0x5Bu8; 32]);
        let key_hex_upper = hex::encode_upper([0x5Bu8; 32]);
        let pkh_hex = hex::encode(pkh_of(0x5B));
        let needles: [&[u8]; 7] = [
            &[0x5Bu8; 32][..],
            key_hex.as_bytes(),
            key_hex_upper.as_bytes(),
            b"temp-secret-label",
            &pkh_of(0x5B)[..],
            pkh_hex.as_bytes(),
            PASS,
        ];

        // THE SECRET MUST NOT BE ANYWHERE THE FAILED SAVE COULD HAVE PUT IT, and
        // that is asked of every file this directory holds -- not only of the
        // temp this test was named after.
        //
        // The temp is not always there. On Unix the rename over a directory
        // fails with EISDIR and `commit_keeping_handle` SWEEPS the staged
        // temporary, which it does on purpose: the cycle-16 finding was that an
        // early `?` could leave a temporary holding PLAINTEXT KEY MATERIAL on
        // disk. On Windows the failure lands where the temp survives, private.
        //
        // Asserting the temp exists would therefore test the platform, not the
        // product -- so this walks the whole directory instead. That keeps the
        // byte-level coverage on BOTH platforms rather than losing it on the one
        // that cleans up, and it is strictly wider than the original: a secret
        // written to any other name here would now be caught too.
        let mut scanned = 0usize;
        let mut stack = vec![dir.clone()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let raw = std::fs::read(&p).unwrap();
                for needle in needles {
                    assert!(
                        !contains(&raw, needle),
                        "a failed save left the secret in {}",
                        p.display()
                    );
                }
                scanned += 1;
                // Anything this save created must also be owner-only, with two
                // exemptions and both of them earned:
                //
                //   `occupied` is the test's own marker, pre-existing, and not
                //   the product's to narrow.
                //
                //   THE LOCK FILE IS READABLE ON PURPOSE. `proc_lock` documents
                //   "the pid in the lock file, when readable" and G-7 asserts
                //   it: "flock leaves the file readable, so the pid should be
                //   there". A pid is not secret, and demanding 0600 here would
                //   contradict a deliberate behaviour that has its own test --
                //   which is exactly what the first hosted Linux run of this
                //   widened scan did, failing on mode 644 for wallet.vwlt.lock.
                //   THE NEEDLE SCAN ABOVE STILL COVERS THIS FILE, so a secret
                //   landing in the lock would still fail this test; only the
                //   mode requirement is lifted, and only for the lock.
                let exempt = p
                    .file_name()
                    .map(|n| n == "occupied" || n == "wallet.vwlt.lock")
                    .unwrap_or(false);
                if !exempt {
                    assert_eq!(
                        std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                        0o600,
                        "{} is not owner-only",
                        p.display()
                    );
                }
            }
        }
        assert!(scanned > 0, "nothing was scanned, so nothing was established");

        // Where the temp DOES survive, it must be the sealed form and full size.
        let tmp = dir.join("wallet.vwlt.tmp");
        if tmp.exists() {
            assert!(is_encrypted_file(&tmp), "the temp is the encrypted form");
            assert!(std::fs::read(&tmp).unwrap().len() > 136);
        }

        // And the failed save published nothing over the destination.
        assert!(path.is_dir(), "the failed save replaced the destination");
        assert!(
            path.join("occupied").exists(),
            "the failed save destroyed the data that was already there"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// §19 "`send` after unlock, and refusal while locked", at the wallet: an
    /// encrypted wallet, opened with its passphrase, plans and signs; locked,
    /// it refuses with `Locked`, and nothing in the refusal names the key.
    #[test]
    fn m13_an_unlocked_encrypted_wallet_signs_and_a_locked_one_refuses() {
        let (chain, dir) = chain_with("m13_signs", seed_utxos(0x31, 2));
        let path = dir.join("enc.vwlt");
        let mut w = create_cheap(&path);
        w.import_private_key([0x31; 32], "primary").unwrap();
        w.save().unwrap();
        drop(w);
        let mut w = reopen(&path, PASS).unwrap();
        assert!(w.is_encrypted());
        w.sync_from_chain_state(&chain);
        let plan = w
            .plan_spend(&SpendRequest::pay(&addr_of(2), 100_000))
            .unwrap();
        assert!(w.authorize(&plan).is_ok(), "unlocked: signs");
        w.lock();
        let e = w.authorize(&plan).unwrap_err();
        assert_eq!(e, WalletError::Locked);
        let refusal = crate::econ_node::send::classify_wallet_error(&e);
        for shown in [format!("{e} {e:?}"), format!("{refusal:?}")] {
            assert!(!shown.contains(&hex::encode([0x31u8; 32])), "{shown}");
            assert!(!shown.contains(&format!("{:?}", [0x31u8; 32])), "{shown}");
        }
        w.unlock();
        assert!(w.authorize(&plan).is_ok());
        assert!(w.is_encrypted(), "locking never changes the form");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
