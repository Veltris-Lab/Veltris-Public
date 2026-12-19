// Tests for the transaction-relay protocol + manager (Phase 113).
// Included from tx_p2p.rs via `include!`, so `super::*` items are in scope.

use super::*;
use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
use crate::block_body::{BlockBody, SEQUENCE_FINAL, TX_VERSION, TxInput, TxOutput};
use crate::econ_mempool::MempoolConfig;
use crate::utxo::{OutPoint, Utxo, UtxoSet};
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
fn coin(amount: u64, sk: &SigningKey, height: u64) -> Utxo {
    Utxo {
        amount,
        output_type: 0,
        pkh: vk_pkh(sk),
        height_created: height,
        is_coinbase: false,
    }
}
fn spend(sk: &SigningKey, prev: [u8; 32], idx: u32, spent: u64, outs: Vec<TxOutput>) -> Transaction {
    let pk = sk.verifying_key().to_bytes();
    let pkh = pubkey_hash(&pk);
    let mut tx = Transaction {
        version: TX_VERSION,
        inputs: vec![TxInput {
            prev_txid: prev,
            prev_index: idx,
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

/// A fresh mempool seeded with `n` confirmed coins (`1_000_000` each, owner key 1) at
/// `0xA0+i:0`.
fn seeded(n: u8) -> Mempool {
    let sk = skey(1);
    let mut entries = Vec::new();
    for i in 0..n {
        entries.push((OutPoint::new([0xA0 + i; 32], 0), coin(1_000_000, &sk, 0)));
    }
    let mut mp = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    mp.update_chain(UtxoSet::from_entries(entries), 0, &[], &[]);
    mp
}

/// A read-only snapshot source for gossip (avoids double-borrowing a node).
struct SnapshotSource {
    txs: Vec<(Txid, Transaction)>,
}
impl SnapshotSource {
    fn of(mp: &Mempool) -> SnapshotSource {
        let txs = mp
            .pending_relay()
            .txids
            .into_iter()
            .filter_map(|t| mp.get(&t).cloned().map(|tx| (t, tx)))
            .collect();
        SnapshotSource { txs }
    }
}
impl TxSource for SnapshotSource {
    fn tx_inventory(&self) -> Vec<Txid> {
        self.txs.iter().map(|(t, _)| *t).collect()
    }
    fn get_tx(&self, txid: &Txid) -> Option<Transaction> {
        self.txs.iter().find(|(t, _)| t == txid).map(|(_, tx)| tx.clone())
    }
}

// ============================ wire ============================

#[test]
fn wire_round_trips_every_message() {
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let msgs = [
        Message::InventoryTx(vec![[1u8; 32], [2u8; 32]]),
        Message::RequestTx(vec![[9u8; 32]]),
        Message::Transaction(tx.serialize()),
        Message::TransactionNotFound(vec![[7u8; 32]]),
        Message::RejectTransaction {
            code: RejectCode::Malformed,
            reason: "x".into(),
        },
        Message::Announcement([5u8; 32]),
    ];
    for m in &msgs {
        assert_eq!(encode_message(m), encode_message(m));
        assert_eq!(&decode_message(&encode_message(m)).unwrap(), m);
    }
}

#[test]
fn wire_rejects_malformed_and_bounds() {
    let good = encode_message(&Message::Announcement([1u8; 32]));
    let mut m = good.clone();
    m[0] = b'X';
    assert_eq!(decode_message(&m), Err(WireError::BadFrameMagic));
    assert_eq!(decode_message(&good[..good.len() - 1]), Err(WireError::Truncated));
    let mut t = good.clone();
    t.push(0);
    assert_eq!(decode_message(&t), Err(WireError::TrailingBytes));
    let many = vec![[0u8; 32]; MAX_TXIDS_PER_MSG + 1];
    assert_eq!(
        decode_message(&encode_message(&Message::InventoryTx(many))),
        Err(WireError::TooManyTxids)
    );
    assert_eq!(crc32c(b"123456789"), 0xE306_9283);
}

// ============================ source / respond ============================

#[test]
fn source_answers_inventory_request_and_notfound() {
    let mut mp = seeded(1);
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    mp.admit(tx.clone()).unwrap();
    assert_eq!(respond(&mp, &Message::InventoryTx(vec![])), Message::InventoryTx(vec![txid]));
    assert_eq!(
        respond(&mp, &Message::RequestTx(vec![txid])),
        Message::Transaction(tx.serialize())
    );
    assert_eq!(
        respond(&mp, &Message::RequestTx(vec![[0xEE; 32]])),
        Message::TransactionNotFound(vec![[0xEE; 32]])
    );
    assert!(matches!(
        respond(&mp, &Message::Announcement([1u8; 32])),
        Message::RejectTransaction { code: RejectCode::Unexpected, .. }
    ));
}

// ============================ manager / deliver ============================

#[test]
fn deliver_accepts_and_marks_relayable() {
    let mut local = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    let o = st.deliver(&mut local, tx);
    assert_eq!(o, RelayOutcome::Accepted { txid, relay: vec![txid] });
    assert!(local.contains(&txid));
}

#[test]
fn deliver_rejects_bad_authorization_and_caches() {
    let mut local = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let mut tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    tx.inputs[0].signature[0] ^= 0xFF;
    let txid = tx.txid();
    let wtxid = tx.wtxid();
    let o = st.deliver(&mut local, tx);
    assert!(matches!(o, RelayOutcome::Rejected { .. }));
    // Cached as this exact transaction, never as its txid (H-3).
    assert!(st.is_variant_rejected(&wtxid), "this exact transaction is cached");
    assert!(!st.is_recently_rejected(&txid), "its txid stays open");
    assert!(!local.contains(&txid));
}

#[test]
fn deliver_orphan_is_not_relayed() {
    let mut local = seeded(0); // no confirmed coins
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    // spends an unknown parent → orphan.
    let tx = spend(&skey(1), [0x99; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    assert_eq!(st.deliver(&mut local, tx), RelayOutcome::Orphan { txid });
    assert!(local.contains_orphan(&txid));
    assert!(!local.contains(&txid));
}

#[test]
fn dedup_never_requests_known_rejected_or_confirmed() {
    let mut local = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    // In mempool → not requestable.
    local.admit(tx).unwrap();
    st.note_available(1, txid);
    assert!(st.plan_for_peer(&local, 1, 8).is_empty());
    // Confirmed → not requestable.
    let other = [0x33u8; 32];
    st.note_confirmed(&[other]);
    st.note_available(1, other);
    assert!(st.plan_for_peer(&local, 1, 8).is_empty());
}

#[test]
fn timeout_retries_with_another_peer() {
    let local = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let txid = [0x44u8; 32];
    st.note_available(1, txid);
    st.note_available(2, txid);
    let plan = st.plan_for_peer(&local, 1, 8);
    assert_eq!(plan[0].peer, 1);
    let expired = st.on_tick(st.tick() + TxRelayOpts::testing().request_timeout);
    assert_eq!(expired, vec![txid]);
    assert_eq!(st.plan_for_peer(&local, 2, 8)[0].peer, 2);
}

#[test]
fn disconnect_frees_inflight() {
    let local = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let txid = [0x55u8; 32];
    st.note_available(1, txid);
    st.plan_for_peer(&local, 1, 8);
    assert!(st.is_downloading(&txid));
    assert_eq!(st.on_disconnect(1), vec![txid]);
    assert!(!st.is_downloading(&txid));
}

// ============================ single / multi-peer relay ============================

#[test]
fn single_peer_relay_pulls_transaction() {
    // Server holds a tx; client pulls it into its mempool.
    let mut server = seeded(1);
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    server.admit(tx).unwrap();

    let mut client = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let accepted =
        pull_from_source_in_process(&mut client, &mut st, &SnapshotSource::of(&server), 1, 8);
    assert_eq!(accepted, vec![txid]);
    assert!(client.contains(&txid));
}

/// Gossip a fully-connected set of `n` nodes to quiescence via pull rounds.
fn gossip(nodes: &mut [(Mempool, TxRelayState)], rounds: usize) {
    for _ in 0..rounds {
        for i in 0..nodes.len() {
            for j in 0..nodes.len() {
                if i == j {
                    continue;
                }
                let snap = SnapshotSource::of(&nodes[j].0);
                let (mp, st) = &mut nodes[i];
                pull_from_source_in_process(mp, st, &snap, j as u64, 8);
            }
        }
    }
}

#[test]
fn multi_peer_propagation_reaches_all() {
    let mut nodes: Vec<(Mempool, TxRelayState)> = (0..4)
        .map(|_| (seeded(1), TxRelayState::new(TxRelayOpts::testing())))
        .collect();
    // Inject the tx at node 0.
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let txid = tx.txid();
    nodes[0].0.admit(tx).unwrap();

    gossip(&mut nodes, 4);
    for (mp, _) in &nodes {
        assert!(mp.contains(&txid), "tx reached every connected peer");
    }
}

#[test]
fn duplicate_announcement_does_not_change_state() {
    let mut client = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let mut server = seeded(1);
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    server.admit(tx).unwrap();
    let snap = SnapshotSource::of(&server);
    pull_from_source_in_process(&mut client, &mut st, &snap, 1, 8);
    let before = client.pending_relay();
    // Pulling again is a harmless no-op.
    let accepted = pull_from_source_in_process(&mut client, &mut st, &snap, 1, 8);
    assert!(accepted.is_empty());
    assert_eq!(client.pending_relay(), before);
}

#[test]
fn orphan_relayed_only_after_parent_accepted() {
    // Server has a parent A and its child B (B depends on A). Client pulls; the child
    // is admitted only after the parent, and both end up relayable.
    let mut server = seeded(1);
    let a = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let b = spend(&skey(2), atxid, 0, 900_000, vec![out(800_000, vk_pkh(&skey(3)))]);
    let btxid = b.txid();
    server.admit(a).unwrap();
    server.admit(b).unwrap();

    let mut client = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    pull_from_source_in_process(&mut client, &mut st, &SnapshotSource::of(&server), 1, 8);
    assert!(client.contains(&atxid));
    assert!(client.contains(&btxid), "child admitted after parent");
}

// ============================ reorg / disconnect ============================

#[test]
fn relay_after_disconnect_restores_eligibility() {
    // A node has A confirmed (removed from mempool). A disconnect restores A, making it
    // relay-eligible again; a peer pulls it.
    let sk = skey(1);
    let mut server = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    let a = spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let atxid = a.txid();
    let restored =
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0))]);
    server.on_block_disconnected(restored, 0, std::slice::from_ref(&a));
    assert!(server.contains(&atxid), "restored into mempool");

    let mut client = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let accepted =
        pull_from_source_in_process(&mut client, &mut st, &SnapshotSource::of(&server), 1, 8);
    assert_eq!(accepted, vec![atxid]);
    assert!(client.contains(&atxid));
}

#[test]
fn restart_begins_with_empty_mempool() {
    let mut node = seeded(1);
    let tx = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    node.admit(tx).unwrap();
    assert_eq!(node.len(), 1);
    // "Restart": a fresh mempool + relay state are empty (nothing persisted).
    let fresh = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    let fresh_st = TxRelayState::new(TxRelayOpts::testing());
    assert!(fresh.is_empty());
    assert_eq!(fresh_st.inflight_count(), 0);
}

// ============================ property ============================

#[test]
fn property_arrival_order_independent() {
    // Two independent transactions delivered in opposite orders reach the same mempool.
    let sk = skey(1);
    let mk = |order: &[usize]| {
        let mut mp = Mempool::new(MempoolConfig::default(), CHAIN_ID);
        mp.update_chain(
            UtxoSet::from_entries([
                (OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0)),
                (OutPoint::new([0xA1; 32], 0), coin(1_000_000, &sk, 0)),
            ]),
            0,
            &[],
            &[],
        );
        let mut st = TxRelayState::new(TxRelayOpts::testing());
        let txs = [
            spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]),
            spend(&sk, [0xA1; 32], 0, 1_000_000, vec![out(910_000, vk_pkh(&skey(2)))]),
        ];
        for &i in order {
            st.deliver(&mut mp, txs[i].clone());
        }
        mp.pending_relay().txids
    };
    assert_eq!(mk(&[0, 1]), mk(&[1, 0]));
}

#[test]
fn property_reorg_convergence() {
    // Two paths to the same active chain state yield the same relay-eligible set.
    let sk = skey(1);
    let confirmed =
        UtxoSet::from_entries([(OutPoint::new([0xB0; 32], 0), coin(1_000_000, &sk, 5))]);
    let tx = spend(&sk, [0xB0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);

    let mut m1 = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    m1.update_chain(
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &sk, 0))]),
        0,
        &[],
        &[],
    );
    m1.admit(spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(9)))]))
        .unwrap();
    m1.on_reorg(confirmed.clone(), 5, &[], std::slice::from_ref(&tx));

    let mut m2 = Mempool::new(MempoolConfig::default(), CHAIN_ID);
    m2.update_chain(confirmed, 5, &[], &[]);
    m2.admit(tx).unwrap();

    assert_eq!(m1.pending_relay(), m2.pending_relay());
}

// ============================ regression ============================

#[test]
fn regression_relay_does_not_change_mempool_semantics() {
    // A transaction delivered via the relay path ends up identical to one admitted
    // directly — the relay layer adds no validation and mutates nothing extra.
    let sk = skey(1);
    let tx = spend(&sk, [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);

    let mut via_relay = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    st.deliver(&mut via_relay, tx.clone());

    let mut direct = seeded(1);
    direct.admit(tx.clone()).unwrap();

    assert_eq!(via_relay.pending_relay(), direct.pending_relay());
    assert_eq!(via_relay.get(&tx.txid()), direct.get(&tx.txid()));
    // The serialized transaction is unchanged on the wire.
    assert_eq!(
        Transaction::deserialize(&tx.serialize()).unwrap(),
        tx,
        "serialization unchanged"
    );
}

// ---- H-3: a bad signature never suppresses another transaction with its txid ----

/// A valid spend `V` of coin `0xA0:0` and `I`, the same transaction with one
/// signature bit flipped: the same txid, a different wtxid.
fn h3_pair() -> (Transaction, Transaction) {
    let v = spend(&skey(1), [0xA0; 32], 0, 1_000_000, vec![out(900_000, vk_pkh(&skey(2)))]);
    let mut i = v.clone();
    i.inputs[0].signature[5] ^= 0x01;
    (v, i)
}

fn h3_coinbase(sig_byte: u8, height: u64) -> Transaction {
    let mut cb = Transaction::new_coinbase(height, [1u8; 24], vec![out(10, [2u8; 32])]);
    cb.inputs[0].signature[0] = sig_byte;
    cb
}

#[test]
fn h3_a_signature_variant_shares_the_txid_but_not_the_wtxid() {
    let (v, i) = h3_pair();
    assert_eq!(v.txid(), i.txid());
    assert_ne!(v.wtxid(), i.wtxid());
    assert_ne!(v.serialize(), i.serialize());
    assert_eq!(v.serialize().len(), i.serialize().len());
}

#[test]
fn h3_every_mempool_rejection_is_classified() {
    use MempoolError as E;
    let txid_scoped = [E::IsCoinbase, E::Oversized { size: 2, max: 1 }];
    let variant_scoped = [E::InvalidAuthorization, E::NonCanonical];
    let transient = [
        E::Duplicate,
        E::DoubleSpend { conflict: [0; 32] },
        E::MissingInputs,
        E::InsufficientFee { fee: 0, min: 1 },
        E::TooManyAncestors { count: 2, max: 1 },
        E::TooManyDescendants { count: 2, max: 1 },
        E::EconomicallyInvalid(String::new()),
        E::ResourceLimit(String::new()),
        E::Cycle,
    ];
    for e in &txid_scoped {
        assert_eq!(reject_scope(e), RejectScope::Txid, "{e:?}");
    }
    for e in &variant_scoped {
        assert_eq!(reject_scope(e), RejectScope::Variant, "{e:?}");
    }
    for e in &transient {
        assert_eq!(reject_scope(e), RejectScope::Transient, "{e:?}");
    }
}

#[test]
fn h3_a_bad_signature_variant_never_suppresses_the_valid_one() {
    let (v, i) = h3_pair();
    let txid = v.txid();
    let mut mp = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    assert_eq!(
        st.deliver(&mut mp, i.clone()),
        RelayOutcome::Rejected {
            txid,
            reason: MempoolError::InvalidAuthorization
        }
    );
    assert!(st.is_variant_rejected(&i.wtxid()));
    assert!(!st.is_variant_rejected(&v.wtxid()));
    assert!(!st.is_recently_rejected(&txid));
    // Pull: the txid is still requested when a peer advertises it.
    st.note_available(7, txid);
    assert_eq!(
        st.plan_for_peer(&mp, 7, 8),
        vec![PlannedTxRequest { peer: 7, txid }]
    );
    // V reaches admission, is accepted, and is eligible to relay.
    assert_eq!(
        st.deliver(&mut mp, v.clone()),
        RelayOutcome::Accepted {
            txid,
            relay: vec![txid]
        }
    );
    assert!(mp.contains(&txid));
    assert_eq!(mp.get(&txid).unwrap().wtxid(), v.wtxid());
    assert!(mp.pending_relay().txids.contains(&txid));
}

#[test]
fn h3_the_exact_bad_variant_is_deduplicated_without_being_judged_again() {
    let (v, i) = h3_pair();
    let txid = v.txid();
    let mut mp = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    st.deliver(&mut mp, i.clone());
    // Remove the coin: a fresh judgement of I would now buffer it as an orphan.
    mp.update_chain(UtxoSet::new(), 0, &[], &[]);
    assert_eq!(
        st.deliver(&mut mp, i.clone()),
        RelayOutcome::Rejected {
            txid,
            reason: MempoolError::InvalidAuthorization
        },
        "answered from the cache"
    );
    assert!(!mp.contains_orphan(&txid), "not judged again");
    // V, a different variant, does reach admission (and is an orphan now).
    assert_eq!(st.deliver(&mut mp, v), RelayOutcome::Orphan { txid });
}

#[test]
fn h3_a_txid_invariant_rejection_covers_every_variant() {
    let a = h3_coinbase(0, 5);
    let b = h3_coinbase(0x55, 5);
    let txid = a.txid();
    assert_eq!(txid, b.txid());
    assert_ne!(a.wtxid(), b.wtxid());
    let mut mp = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    let rejected = RelayOutcome::Rejected {
        txid,
        reason: MempoolError::IsCoinbase,
    };
    assert_eq!(st.deliver(&mut mp, a), rejected);
    assert!(st.is_recently_rejected(&txid));
    // Not re-requested by txid, and another variant is answered from the cache.
    st.note_available(7, txid);
    assert!(st.plan_for_peer(&mp, 7, 8).is_empty());
    assert_eq!(st.deliver(&mut mp, b), rejected);
}

#[test]
fn h3_a_state_dependent_rejection_does_not_poison_the_txid() {
    let mut c = MempoolConfig::default();
    c.max_orphans = 0; // a missing input is then rejected, not buffered
    let mut mp = Mempool::new(c, CHAIN_ID);
    mp.update_chain(UtxoSet::new(), 0, &[], &[]);
    let (v, _) = h3_pair();
    let txid = v.txid();
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    assert_eq!(
        st.deliver(&mut mp, v.clone()),
        RelayOutcome::Rejected {
            txid,
            reason: MempoolError::MissingInputs
        }
    );
    assert!(!st.is_recently_rejected(&txid));
    assert!(!st.is_variant_rejected(&v.wtxid()));
    // The coin appears; the same transaction is requested and admitted.
    mp.update_chain(
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &skey(1), 0))]),
        0,
        &[],
        &[],
    );
    st.note_available(7, txid);
    assert_eq!(st.plan_for_peer(&mp, 7, 8).len(), 1);
    assert!(matches!(st.deliver(&mut mp, v), RelayOutcome::Accepted { .. }));
}

#[test]
fn h3_rejections_expire_after_the_ttl() {
    let ttl = TxRelayOpts::testing().rejected_ttl;
    let (v, i) = h3_pair();
    let txid = v.txid();
    let mut mp = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    // A variant rejection made at tick 0 lives through tick `ttl`.
    st.deliver(&mut mp, i.clone());
    st.on_tick(ttl);
    assert!(st.is_variant_rejected(&i.wtxid()));
    st.on_tick(ttl + 1);
    assert!(!st.is_variant_rejected(&i.wtxid()));
    // Expired, the exact bad variant is judged again (now an orphan: coin gone).
    mp.update_chain(UtxoSet::new(), 0, &[], &[]);
    assert_eq!(st.deliver(&mut mp, i), RelayOutcome::Orphan { txid });

    // A txid rejection made at tick t lives through tick t + ttl.
    let t = st.tick();
    let cb = h3_coinbase(0, 9);
    st.deliver(&mut mp, cb.clone());
    st.on_tick(t + ttl);
    assert!(st.is_recently_rejected(&cb.txid()));
    st.on_tick(t + ttl + 1);
    assert!(!st.is_recently_rejected(&cb.txid()));
    st.note_available(7, cb.txid());
    assert_eq!(st.plan_for_peer(&mp, 7, 8).len(), 1, "requested again");
}

#[test]
fn h3_rejection_caches_share_one_bound_and_evict_oldest_first() {
    let opts = TxRelayOpts {
        max_cache: 4,
        ..TxRelayOpts::testing()
    };
    let mut st = TxRelayState::new(opts);
    let mut mp = seeded(1);
    let (v, _) = h3_pair();
    let variants: Vec<Transaction> = (0..3)
        .map(|b| {
            let mut x = v.clone();
            x.inputs[0].signature[b] ^= 0x01;
            x
        })
        .collect();
    for x in &variants {
        st.deliver(&mut mp, x.clone());
    }
    let coinbases: Vec<Transaction> = (1..=3).map(|h| h3_coinbase(0, h)).collect();
    for cb in &coinbases {
        st.deliver(&mut mp, cb.clone());
    }
    // Six rejections, one bound of four: the two oldest are gone.
    assert!(!st.is_variant_rejected(&variants[0].wtxid()));
    assert!(!st.is_variant_rejected(&variants[1].wtxid()));
    assert!(st.is_variant_rejected(&variants[2].wtxid()));
    for cb in &coinbases {
        assert!(st.is_recently_rejected(&cb.txid()));
    }
}

#[test]
fn h3_block_validation_ignores_relay_rejections() {
    use crate::econ_block::{block_subsidy, validate_economic_block};
    use crate::header::CanonicalHeader;
    let (v, i) = h3_pair();
    let mut mp = seeded(1);
    let mut st = TxRelayState::new(TxRelayOpts::testing());
    st.deliver(&mut mp, i.clone());
    assert!(st.is_variant_rejected(&i.wtxid()));
    let parent =
        UtxoSet::from_entries([(OutPoint::new([0xA0; 32], 0), coin(1_000_000, &skey(1), 0))]);
    let block = |tx: &Transaction| {
        let cb = Transaction::new_coinbase(
            1,
            [9u8; 24],
            vec![out(block_subsidy(1) + 100_000, [3u8; 32])],
        );
        let body = BlockBody {
            transactions: vec![cb, tx.clone()],
        };
        let header = CanonicalHeader {
            height: 1,
            prev_hash: [0u8; 32],
            merkle_root: body.merkle_root(),
            timestamp: 0,
            nbits: 0,
            nonce: 0,
        };
        validate_economic_block(&parent, &header, &body, CHAIN_ID, 0)
    };
    assert!(block(&v).is_ok(), "consensus accepts V whatever relay saw");
    assert!(block(&i).is_err(), "and still refuses the bad signature");
}
