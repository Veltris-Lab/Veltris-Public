// Tests for the deterministic economic-layer mempool (Phase 112).
// Included from econ_mempool.rs via `include!`, so `super::*` items are in scope.

use super::*;
use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
use crate::block_body::{SEQUENCE_FINAL, TX_VERSION, TxInput};
use ed25519_dalek::{Signer, SigningKey};

const CHAIN_ID: u32 = 0x564C_5454;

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

fn coin(amount: u64, sk: &SigningKey, height: u64, is_coinbase: bool) -> Utxo {
    Utxo {
        amount,
        output_type: 0,
        pkh: vk_pkh(sk),
        height_created: height,
        is_coinbase,
    }
}

/// Build a 1-input transaction spending `prev` (owned by `sk`, value `spent`) into
/// `outs`, signed over the §4.4 sighash.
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
    let sh = sighash(&tx, &cache, 0, spent, 0, &pkh, CHAIN_ID);
    tx.inputs[0].signature = sk.sign(&sh).to_bytes();
    tx
}

fn cfg() -> MempoolConfig {
    MempoolConfig::testing()
}

/// A mempool seeded with one confirmed coin (`1_000_000` owned by key `1`) at
/// outpoint `0xA0..:0`, plus the key and its outpoint.
fn seeded() -> (Mempool, SigningKey, [u8; 32]) {
    let sk = skey(1);
    let op = OutPoint::new([0xA0u8; 32], 0);
    let confirmed = UtxoSet::from_entries([(op, coin(1_000_000, &sk, 0, false))]);
    let mut mp = Mempool::new(cfg(), CHAIN_ID);
    mp.update_chain(confirmed, 0, &[], &[]);
    (mp, sk, [0xA0u8; 32])
}

// ============================ positive ============================

#[test]
fn simple_admission() {
    let (mut mp, sk, prev) = seeded();
    let tx = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    let r = mp.admit(tx).unwrap();
    assert_eq!(
        r,
        TxAdmissionResult::Accepted {
            txid,
            fee: 100_000,
            promoted: vec![]
        }
    );
    assert!(mp.contains(&txid));
    assert_eq!(mp.len(), 1);
    assert_eq!(mp.stats().tx_count, 1);
}

#[test]
fn dependency_chain_tracks_parents_and_children() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let b = spend(&skey(2), atxid, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btxid = b.txid();
    mp.admit(a).unwrap();
    mp.admit(b).unwrap();
    assert_eq!(mp.len(), 2);
    assert_eq!(mp.entry(&btxid).unwrap().parents, BTreeSet::from([atxid]));
    assert_eq!(mp.entry(&atxid).unwrap().children, BTreeSet::from([btxid]));
    assert_eq!(mp.ancestors(&btxid), BTreeSet::from([atxid]));
    assert_eq!(mp.descendants(&atxid), BTreeSet::from([btxid]));
    assert!(!mp.has_cycle());
}

#[test]
fn orphan_resolves_when_parent_arrives() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let b = spend(&skey(2), atxid, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btxid = b.txid();
    // B arrives first → orphan.
    let rb = mp.admit(b).unwrap();
    assert!(matches!(rb, TxAdmissionResult::Orphan { .. }));
    assert!(mp.contains_orphan(&btxid));
    assert!(!mp.contains(&btxid));
    // A arrives → B is promoted.
    let ra = mp.admit(a).unwrap();
    assert_eq!(
        ra,
        TxAdmissionResult::Accepted {
            txid: atxid,
            fee: 100_000,
            promoted: vec![btxid]
        }
    );
    assert!(mp.contains(&btxid));
    assert!(!mp.contains_orphan(&btxid));
}

#[test]
fn ordering_is_deterministic_regardless_of_insertion_order() {
    // Four independent confirmed coins, four spends admitted in two different orders.
    let sk = skey(1);
    let mut entries = Vec::new();
    for i in 0..4u8 {
        entries.push((OutPoint::new([0xB0 + i; 32], 0), coin(1_000_000, &sk, 0, false)));
    }
    let confirmed = UtxoSet::from_entries(entries);
    let txs: Vec<Transaction> = (0..4u8)
        .map(|i| {
            spend(
                &sk,
                [0xB0 + i; 32],
                0,
                1_000_000,
                vec![out(900_000 - i as u64 * 1000, vk_pkh(&skey(9)))],
            )
        })
        .collect();

    let build = |order: &[usize]| {
        let mut mp = Mempool::new(MempoolConfig::default(), CHAIN_ID);
        mp.update_chain(confirmed.clone(), 0, &[], &[]);
        for &i in order {
            mp.admit(txs[i].clone()).unwrap();
        }
        (mp.pending_relay(), mp.block_template())
    };
    let (inv1, tpl1) = build(&[0, 1, 2, 3]);
    let (inv2, tpl2) = build(&[3, 2, 1, 0]);
    assert_eq!(inv1, inv2, "relay inventory is insertion-order independent");
    let ser = |t: &[Transaction]| t.iter().map(|x| x.serialize()).collect::<Vec<_>>();
    assert_eq!(ser(&tpl1), ser(&tpl2), "block template is deterministic");
}

#[test]
fn block_template_respects_fee_rate_and_dependencies() {
    let sk = skey(1);
    // Two independent coins: a high-fee tx and a low-fee tx, plus a child of the low.
    let confirmed = UtxoSet::from_entries([
        (OutPoint::new([0xC0; 32], 0), coin(1_000_000, &sk, 0, false)),
        (OutPoint::new([0xC1; 32], 0), coin(1_000_000, &sk, 0, false)),
    ]);
    let mut mp = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    mp.update_chain(confirmed, 0, &[], &[]);

    let high = spend(&sk, [0xC0; 32], 0, 1_000_000, vec![out(500_000, vk_pkh(&skey(2)))]); // fee 500k
    let low = spend(&sk, [0xC1; 32], 0, 1_000_000, vec![out(990_000, vk_pkh(&skey(2)))]); // fee 10k
    let low_txid = low.txid();
    let child = spend(&skey(2), low_txid, 0, 990_000, vec![out(980_000, vk_pkh(&skey(3)))]); // child of low
    mp.admit(high.clone()).unwrap();
    mp.admit(low.clone()).unwrap();
    mp.admit(child.clone()).unwrap();

    let tpl = mp.block_template();
    let ids: Vec<Txid> = tpl.iter().map(|t| t.txid()).collect();
    // High-fee first; the child never precedes its parent `low`.
    assert_eq!(ids[0], high.txid());
    let li = ids.iter().position(|x| *x == low.txid()).unwrap();
    let ci = ids.iter().position(|x| *x == child.txid()).unwrap();
    assert!(li < ci, "parent must precede child in the template");
    // No duplicate txids.
    let uniq: BTreeSet<Txid> = ids.iter().copied().collect();
    assert_eq!(uniq.len(), ids.len());
}

#[test]
fn connect_block_removes_confirmed_and_keeps_dependent() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let b = spend(&skey(2), atxid, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btxid = b.txid();
    mp.admit(a).unwrap();
    mp.admit(b).unwrap();

    // A is mined at height 1: its input is spent, its output enters the confirmed set.
    let new_confirmed =
        UtxoSet::from_entries([(OutPoint::new(atxid, 0), coin(900_000, &skey(2), 1, false))]);
    mp.on_block_connected(new_confirmed, 1, &[atxid]);
    assert!(!mp.contains(&atxid), "confirmed tx removed");
    assert!(mp.contains(&btxid), "dependent revalidated against confirmed output");
    assert_eq!(mp.len(), 1);
}

#[test]
fn disconnect_restores_transaction() {
    // Start with A already confirmed (not in mempool). A disconnect reconsiders it.
    let mut mp = Mempool::new(cfg(), CHAIN_ID);
    let sk = skey(1);
    let a = spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    // After disconnect, A's input is spendable again (height 0 view).
    let restored_confirmed =
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0, false))]);
    mp.on_block_disconnected(restored_confirmed, 0, std::slice::from_ref(&a));
    assert!(mp.contains(&a.txid()), "disconnected tx reconsidered and re-admitted");
}

#[test]
fn reorg_converges_to_valid_set() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    mp.admit(a.clone()).unwrap();
    // A conflicting transaction B confirmed on the new branch spends the same coin.
    // After reorg the confirmed set no longer has A's input, so A is dropped.
    let new_confirmed = UtxoSet::from_entries([(
        OutPoint::new([0xEE; 32], 0),
        coin(500_000, &skey(2), 2, false),
    )]);
    mp.on_reorg(new_confirmed, 2, &[], &[]);
    assert!(!mp.contains(&a.txid()), "A invalid on the new branch");
    assert_eq!(mp.confirmed_height(), 2);
}

#[test]
fn eviction_drops_lowest_fee_first() {
    let sk = skey(1);
    let mut cfg = MempoolConfig::testing();
    cfg.max_txs = 3;
    cfg.max_bytes = 10_000_000;
    let mut entries = Vec::new();
    for i in 0..4u8 {
        entries.push((OutPoint::new([0xD0 + i; 32], 0), coin(1_000_000, &sk, 0, false)));
    }
    let confirmed = UtxoSet::from_entries(entries);
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(confirmed, 0, &[], &[]);

    // Fees: 400k, 300k, 200k, 100k (tx3 lowest).
    let mut ids = Vec::new();
    for i in 0..4u8 {
        let fee_out = 1_000_000 - (400_000 - i as u64 * 100_000);
        let t = spend(&sk, [0xD0 + i; 32], 0, 1_000_000, vec![out(fee_out, vk_pkh(&skey(2)))]);
        ids.push(t.txid());
        mp.admit(t).unwrap();
    }
    assert_eq!(mp.len(), 3, "evicted down to the cap");
    assert!(!mp.contains(&ids[3]), "lowest-fee transaction evicted");
    assert!(mp.contains(&ids[0]));
}

// ============================ negative ============================

#[test]
fn duplicate_is_rejected() {
    let (mut mp, sk, prev) = seeded();
    let tx = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    mp.admit(tx.clone()).unwrap();
    assert_eq!(mp.admit(tx), Err(MempoolError::Duplicate));
}

#[test]
fn double_spend_is_rejected() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let b = spend(&sk, prev, 0, 1_000_000, vec![out(800_000, vk_pkh(&skey(3)))]); // same input
    mp.admit(a).unwrap();
    assert_eq!(mp.admit(b), Err(MempoolError::DoubleSpend { conflict: atxid }));
}

#[test]
fn missing_inputs_without_orphaning_is_rejected() {
    let mut cfg = MempoolConfig::testing();
    cfg.max_orphans = 0; // cannot orphan
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(UtxoSet::new(), 0, &[], &[]);
    let tx = spend(&skey(1), [0x77; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    assert_eq!(mp.admit(tx), Err(MempoolError::MissingInputs));
}

#[test]
fn oversized_is_rejected() {
    let (_mp, sk, prev) = seeded();
    let mut cfg = MempoolConfig::testing();
    cfg.max_tx_bytes = 100; // smaller than any real tx
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(
        UtxoSet::from_entries([(OutPoint::new(prev, 0), coin(1_000_000, &sk, 0, false))]),
        0,
        &[],
        &[],
    );
    let tx = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    assert!(matches!(mp.admit(tx), Err(MempoolError::Oversized { .. })));
}

#[test]
fn low_fee_is_rejected() {
    let sk = skey(1);
    let mut cfg = MempoolConfig::testing();
    cfg.min_relay_fee_rate = 100_000; // very high
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0, false))]),
        0,
        &[],
        &[],
    );
    let tx = spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(999_000, vk_pkh(&skey(2)))]); // fee 1000
    assert!(matches!(mp.admit(tx), Err(MempoolError::InsufficientFee { .. })));
}

#[test]
fn bad_authorization_is_rejected() {
    let (mut mp, sk, prev) = seeded();
    let mut tx = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    tx.inputs[0].signature[0] ^= 0xFF; // corrupt the signature (txid unchanged)
    assert_eq!(mp.admit(tx), Err(MempoolError::InvalidAuthorization));
}

#[test]
fn wrong_owner_key_is_invalid_authorization() {
    let (mut mp, _sk, prev) = seeded(); // coin owned by key 1
    // Sign with key 2 (not the owner) — pubkey-hash mismatch / signature failure.
    let tx = spend(&skey(2), prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(3)))]);
    assert_eq!(mp.admit(tx), Err(MempoolError::InvalidAuthorization));
}

#[test]
fn duplicate_orphan_is_harmless() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let b = spend(&skey(2), atxid, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btxid = b.txid();
    assert!(matches!(mp.admit(b.clone()).unwrap(), TxAdmissionResult::Orphan { .. }));
    assert!(matches!(mp.admit(b).unwrap(), TxAdmissionResult::Orphan { .. }));
    assert!(mp.contains_orphan(&btxid));
    assert_eq!(mp.stats().orphan_count, 1);
}

#[test]
fn orphan_pool_is_bounded() {
    let mut cfg = MempoolConfig::testing();
    cfg.max_orphans = 3;
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(UtxoSet::new(), 0, &[], &[]);
    // Admit six orphans (all reference unknown parents).
    for i in 0..6u8 {
        let tx = spend(&skey(1), [i; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
        let _ = mp.admit(tx);
    }
    assert!(mp.stats().orphan_count <= 3, "orphan pool stays bounded");
}

#[test]
fn too_many_ancestors_is_rejected() {
    let sk = skey(1);
    let mut cfg = MempoolConfig::testing();
    cfg.max_ancestors = 2;
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0, false))]),
        0,
        &[],
        &[],
    );
    let a = spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atx = a.txid();
    let b = spend(&skey(2), atx, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btx = b.txid();
    let c = spend(&skey(3), btx, 0, 800_000, vec![out(700_000, vk_pkh(&skey(4)))]);
    mp.admit(a).unwrap();
    mp.admit(b).unwrap();
    assert!(matches!(mp.admit(c), Err(MempoolError::TooManyAncestors { .. })));
}

#[test]
fn too_many_descendants_is_rejected() {
    let sk = skey(1);
    let mut cfg = MempoolConfig::testing();
    cfg.max_descendants = 2;
    let mut mp = Mempool::new(cfg, CHAIN_ID);
    mp.update_chain(
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0, false))]),
        0,
        &[],
        &[],
    );
    let a = spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atx = a.txid();
    let b = spend(&skey(2), atx, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btx = b.txid();
    let c = spend(&skey(3), btx, 0, 800_000, vec![out(700_000, vk_pkh(&skey(4)))]);
    let ctx = c.txid();
    let d = spend(&skey(4), ctx, 0, 700_000, vec![out(600_000, vk_pkh(&skey(5)))]);
    mp.admit(a).unwrap();
    mp.admit(b).unwrap();
    mp.admit(c).unwrap();
    assert!(matches!(mp.admit(d), Err(MempoolError::TooManyDescendants { .. })));
}

// ============================ property ============================

#[test]
fn property_identical_input_identical_template() {
    let sk = skey(1);
    let confirmed = UtxoSet::from_entries([
        (OutPoint::new([0xC0; 32], 0), coin(1_000_000, &sk, 0, false)),
        (OutPoint::new([0xC1; 32], 0), coin(1_000_000, &sk, 0, false)),
        (OutPoint::new([0xC2; 32], 0), coin(1_000_000, &sk, 0, false)),
    ]);
    let mk = || {
        let mut mp = Mempool::new(MempoolConfig::default(), CHAIN_ID);
        mp.update_chain(confirmed.clone(), 0, &[], &[]);
        for i in 0..3u8 {
            let t = spend(
                &sk,
                [0xC0 + i; 32],
                0,
                1_000_000,
                vec![out(900_000 - i as u64 * 5000, vk_pkh(&skey(2)))],
            );
            mp.admit(t).unwrap();
        }
        mp.block_template()
            .iter()
            .map(|t| t.txid())
            .collect::<Vec<_>>()
    };
    assert_eq!(mk(), mk());
}

#[test]
fn property_reorg_convergence_two_paths() {
    // Two different event sequences ending at the same active chain state produce the
    // same mempool.
    let sk = skey(1);
    let confirmed_a =
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0, false))]);
    let confirmed_b =
        UtxoSet::from_entries([(OutPoint::new([0xB0; 32], 0), coin(1_000_000, &sk, 5, false))]);
    let tx_b = spend(&sk, [0xB0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);

    // Path 1: start at A (admit a spend of A), then reorg to B with tx_b restored.
    let mut m1 = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    m1.update_chain(confirmed_a.clone(), 0, &[], &[]);
    m1.admit(spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(9)))]))
        .unwrap();
    m1.on_reorg(confirmed_b.clone(), 5, &[], std::slice::from_ref(&tx_b));

    // Path 2: start empty, jump straight to B and admit tx_b.
    let mut m2 = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    m2.update_chain(confirmed_b.clone(), 5, &[], &[]);
    m2.admit(tx_b.clone()).unwrap();

    let ids = |m: &Mempool| m.pending_relay().txids;
    assert_eq!(ids(&m1), ids(&m2));
    assert_eq!(m1.confirmed_height(), m2.confirmed_height());
}

#[test]
fn property_ancestor_graph_is_acyclic() {
    let (mut mp, sk, prev) = seeded();
    let a = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atx = a.txid();
    let b = spend(&skey(2), atx, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btx = b.txid();
    let c = spend(&skey(3), btx, 0, 800_000, vec![out(700_000, vk_pkh(&skey(4)))]);
    mp.admit(a).unwrap();
    mp.admit(b).unwrap();
    mp.admit(c).unwrap();
    assert!(!mp.has_cycle());
    // A tx can never be its own ancestor.
    for id in mp.pending_relay().txids {
        assert!(!mp.ancestors(&id).contains(&id));
    }
}

// ============================ regression ============================

#[test]
fn regression_admission_does_not_mutate_confirmed_and_matches_consensus() {
    let (mut mp, sk, prev) = seeded();
    let confirmed_before = {
        // Reconstruct the confirmed set commitment the mempool holds.
        UtxoSet::from_entries([(OutPoint::new(prev, 0), coin(1_000_000, &sk, 0, false))]).commitment()
    };
    let tx = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);

    // The same transaction validates inside a real block via the frozen validator
    // (consensus is unchanged), and admission does not alter the confirmed view.
    let coinbase = Transaction::new_coinbase(
        1,
        [0u8; 24],
        vec![out(crate::econ_block::block_subsidy(1) + 100_000, vk_pkh(&skey(2)))],
    );
    let body = BlockBody {
        transactions: vec![coinbase, tx.clone()],
    };
    let parent = UtxoSet::from_entries([(OutPoint::new(prev, 0), coin(1_000_000, &sk, 0, false))]);
    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0u8; 32],
        merkle_root: body.merkle_root(),
        timestamp: 0,
        nbits: 0,
        nonce: 0,
    };
    assert!(
        crate::econ_block::validate_economic_block(&parent, &header, &body, CHAIN_ID, 0).is_ok(),
        "a mempool-valid tx is valid in a real economic block"
    );
    mp.admit(tx).unwrap();
    let confirmed_after =
        UtxoSet::from_entries([(OutPoint::new(prev, 0), coin(1_000_000, &sk, 0, false))]).commitment();
    assert_eq!(confirmed_before, confirmed_after, "confirmed UTXO set unchanged");
}

use crate::header::CanonicalHeader;

// ==================== selection equivalence (Phase 124, P-1) ====================
//
// The selection rule did not change; only how it is computed did. These tests
// keep the *old* implementation as a reference and require the new one to agree
// with it exactly — order included — over mempools shaped to exercise every
// branch the rule has: plain fee-rate ordering, fee-rate ties broken by txid,
// parent→child dependencies, and a weight cap that excludes an entry and
// therefore its descendants.

/// The Phase-122 selection loop, verbatim, as the reference answer.
///
/// O(n²) on purpose: it is the specification of the rule, and it is only ever
/// run over the small fixtures in this file.
fn reference_selection(mp: &Mempool) -> Vec<Txid> {
    let mut selected: Vec<Txid> = Vec::new();
    let mut selected_set: BTreeSet<Txid> = BTreeSet::new();
    let mut weight = 0usize;
    loop {
        let mut best: Option<&MempoolEntry> = None;
        for e in mp.entries.values() {
            if selected_set.contains(&e.txid) {
                continue;
            }
            if !e.parents.iter().all(|p| selected_set.contains(p)) {
                continue;
            }
            if weight + e.size > mp.config.max_block_weight
                || selected.len() + 1 > mp.config.max_block_txs
            {
                continue;
            }
            best = Some(match best {
                None => e,
                Some(b) => match fee_rate_cmp(e.fee, e.size, b.fee, b.size) {
                    Ordering::Greater => e,
                    Ordering::Less => b,
                    Ordering::Equal => {
                        if e.txid < b.txid {
                            e
                        } else {
                            b
                        }
                    }
                },
            });
        }
        match best {
            Some(e) => {
                weight += e.size;
                selected.push(e.txid);
                selected_set.insert(e.txid);
            }
            None => break,
        }
    }
    selected
}

fn selected_ids(mp: &Mempool) -> Vec<Txid> {
    mp.template_candidates().iter().map(|c| c.txid).collect()
}

/// Caps roomy enough that a selection fixture is not truncated by accident.
/// `MempoolConfig::testing()` stops at 10 transactions and 2,000 bytes, which
/// is the right default for the admission tests and the wrong one for a
/// selection sweep — a truncated fixture would agree with the reference for the
/// uninteresting reason.
fn roomy() -> MempoolConfig {
    MempoolConfig {
        max_txs: 500,
        max_bytes: 4_000_000,
        max_ancestors: 64,
        max_descendants: 64,
        max_block_weight: 4_000_000,
        max_block_txs: 500,
        ..MempoolConfig::testing()
    }
}

/// A mempool of `n` independent transactions with a spread of fees, so the
/// fee-rate ordering has real comparisons to make.
fn independent_pool(n: usize, config: MempoolConfig) -> Mempool {
    let sk = skey(9);
    let pkh = vk_pkh(&sk);
    let mut entries = Vec::new();
    for i in 0..n {
        let mut txid = [0u8; 32];
        txid[..8].copy_from_slice(&(i as u64).to_le_bytes());
        txid[8] = 0xE1;
        entries.push((OutPoint::new(txid, 0), coin(1_000_000, &sk, 0, false)));
    }
    let mut mp = Mempool::new(config, CHAIN_ID);
    mp.update_chain(UtxoSet::from_entries(entries.iter().cloned()), 0, &[], &[]);
    for (i, (op, _)) in entries.iter().enumerate() {
        let fee = 1_000 + (i as u64 % 13) * 250;
        let tx = spend(
            &sk,
            op.txid,
            op.index,
            1_000_000,
            vec![out(1_000_000 - fee, pkh)],
        );
        mp.admit(tx).expect("admitted");
    }
    mp
}

#[test]
fn selection_matches_the_reference_rule_for_independent_transactions() {
    let mp = independent_pool(60, roomy());
    let reference = reference_selection(&mp);
    assert_eq!(reference.len(), 60, "the fixture is not being truncated");
    assert_eq!(selected_ids(&mp), reference, "same transactions, same order");
}

#[test]
fn selection_matches_the_reference_rule_when_fee_rates_tie() {
    // Every transaction has the same fee and the same size, so the whole order
    // is decided by the txid tie-break.
    let sk = skey(11);
    let pkh = vk_pkh(&sk);
    let mut entries = Vec::new();
    for i in 0..40u8 {
        let mut txid = [0u8; 32];
        txid[0] = i;
        txid[1] = 0xE2;
        entries.push((OutPoint::new(txid, 0), coin(1_000_000, &sk, 0, false)));
    }
    let mut mp = Mempool::new(roomy(), CHAIN_ID);
    mp.update_chain(UtxoSet::from_entries(entries.iter().cloned()), 0, &[], &[]);
    for (op, _) in &entries {
        let tx = spend(&sk, op.txid, op.index, 1_000_000, vec![out(990_000, pkh)]);
        mp.admit(tx).expect("admitted");
    }
    let reference = reference_selection(&mp);
    assert_eq!(reference.len(), 40);
    assert_eq!(selected_ids(&mp), reference, "the txid tie-break is preserved");
}

#[test]
fn selection_matches_the_reference_rule_with_dependency_chains() {
    // Chains of parent → child → grandchild, interleaved, so a child can only
    // be selected after its parent and the ready set has to be maintained.
    let sk = skey(12);
    let pkh = vk_pkh(&sk);
    let mut roots = Vec::new();
    for i in 0..8u8 {
        let mut txid = [0u8; 32];
        txid[0] = i;
        txid[1] = 0xE3;
        roots.push((OutPoint::new(txid, 0), coin(5_000_000, &sk, 0, false)));
    }
    let mut mp = Mempool::new(roomy(), CHAIN_ID);
    mp.update_chain(UtxoSet::from_entries(roots.iter().cloned()), 0, &[], &[]);
    for (i, (op, _)) in roots.iter().enumerate() {
        let mut prev_txid = op.txid;
        let mut prev_index = op.index;
        let mut value = 5_000_000u64;
        for depth in 0..4 {
            // Descendants pay more per byte than their parents, which is exactly
            // the case a greedy fee-rate rule must still order after the parent.
            let fee = 2_000 - (depth as u64) * 300 + (i as u64) * 7;
            let next = value - fee;
            let tx = spend(&sk, prev_txid, prev_index, value, vec![out(next, pkh)]);
            let txid = tx.txid();
            mp.admit(tx).expect("admitted");
            prev_txid = txid;
            prev_index = 0;
            value = next;
        }
    }
    let reference = reference_selection(&mp);
    assert_eq!(reference.len(), 32, "8 chains of 4");
    let got = selected_ids(&mp);
    assert_eq!(got, reference, "same transactions, same order");
    // And the ordering really is dependency-respecting, not merely equal to a
    // reference that might also be wrong.
    let mut seen: BTreeSet<Txid> = BTreeSet::new();
    for txid in &got {
        let e = mp.entry(txid).expect("selected entries are in the mempool");
        assert!(
            e.parents.iter().all(|p| seen.contains(p)),
            "a child was selected before its parent"
        );
        seen.insert(*txid);
    }
}

#[test]
fn selection_matches_the_reference_rule_when_the_weight_cap_bites() {
    // A cap tight enough that selection stops part-way, which is the case where
    // the new implementation drops entries from its ready set permanently.
    let mut config = roomy();
    config.max_block_weight = 2_000;
    let mp = independent_pool(40, config);
    let reference = reference_selection(&mp);
    assert!(
        !reference.is_empty() && reference.len() < 40,
        "the cap must truncate, or this test proves nothing (took {})",
        reference.len()
    );
    assert_eq!(selected_ids(&mp), reference, "same prefix, same order");
}

#[test]
fn selection_matches_the_reference_rule_when_the_count_cap_bites() {
    let mut config = roomy();
    config.max_block_txs = 7;
    let mp = independent_pool(40, config);
    let reference = reference_selection(&mp);
    assert_eq!(reference.len(), 7);
    assert_eq!(selected_ids(&mp), reference);
}

#[test]
fn block_template_still_returns_the_same_transactions_as_the_candidates() {
    let mp = independent_pool(25, roomy());
    let cloned: Vec<Txid> = mp.block_template().iter().map(|t| t.txid()).collect();
    assert_eq!(cloned, selected_ids(&mp), "the cloning wrapper agrees");
}

#[test]
fn a_candidate_carries_the_size_and_fee_the_mempool_recorded() {
    // This is what lets the template builder stop re-serializing (P-2): the
    // recorded size is the canonical serialization's length, guaranteed by the
    // round-trip check admission performs.
    let mp = independent_pool(12, roomy());
    for c in mp.template_candidates() {
        assert_eq!(
            c.size,
            c.tx.serialize().len(),
            "the recorded size is the serialized length"
        );
        let entry = mp.entry(&c.txid).expect("candidates come from entries");
        assert_eq!(c.fee, entry.fee);
        assert_eq!(c.txid, c.tx.txid());
    }
}

// ---- H-3: a same-txid orphan variant replaces the buffered one ----

#[test]
fn h3_a_same_txid_orphan_variant_replaces_the_buffered_one() {
    let (mut mp, sk, prev) = seeded();
    let parent = spend(&sk, prev, 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let good = spend(
        &skey(2),
        parent.txid(),
        0,
        900_000,
        vec![out(800_000, vk_pkh(&skey(3)))],
    );
    let mut bad = good.clone();
    bad.inputs[0].signature[3] ^= 0x01;
    let txid = good.txid();
    assert_eq!(txid, bad.txid());
    assert_ne!(good.wtxid(), bad.wtxid());
    let size = good.serialize().len();

    // The parent is missing: the bad variant is buffered first.
    assert!(matches!(mp.admit(bad.clone()).unwrap(), TxAdmissionResult::Orphan { .. }));
    assert_eq!((mp.stats().orphan_count, mp.stats().orphan_bytes), (1, size));
    // The same exact transaction again: no second copy.
    assert!(matches!(mp.admit(bad.clone()).unwrap(), TxAdmissionResult::Orphan { .. }));
    assert_eq!((mp.stats().orphan_count, mp.stats().orphan_bytes), (1, size));
    // The good variant replaces it: still one orphan, accounting intact.
    assert!(matches!(mp.admit(good.clone()).unwrap(), TxAdmissionResult::Orphan { .. }));
    assert_eq!((mp.stats().orphan_count, mp.stats().orphan_bytes), (1, size));

    // The parent arrives: the good variant is promoted, the bad one did not win.
    match mp.admit(parent).unwrap() {
        TxAdmissionResult::Accepted { promoted, .. } => assert_eq!(promoted, vec![txid]),
        other => panic!("{other:?}"),
    }
    assert_eq!(mp.get(&txid).unwrap().wtxid(), good.wtxid());
    assert_eq!(mp.stats().orphan_count, 0);
}
