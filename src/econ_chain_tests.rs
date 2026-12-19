// Integration tests for the header ↔ economic chain coordinator (Phase 108).
// Included from econ_chain.rs via `include!`, so `super::*` items are in scope.

use super::*;
use crate::asert::asert_next_target;
use crate::block_validation::header_pow_hash;
use crate::block_body::{Transaction, TxOutput};
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::econ_block::block_subsidy;
use crate::pow_compare::hash_meets_target;
use crate::types::median_time_past;
use crate::veltrishash::VeltrisHashParams;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: u32 = 0x5445_5354; // "TEST"
const POW_LIMIT: U256 = U256::pow2(255);
const T0: u64 = 1_700_000_000;

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

fn genesis_nbits() -> u32 {
    encode_compact_target(U256::pow2(254)).unwrap()
}

fn grind_genesis() -> CanonicalHeader {
    let nbits = genesis_nbits();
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

fn config() -> EconomicChainConfig {
    EconomicChainConfig {
        spec: spec(),
        network_name: "test".into(),
        chain_id: MAGIC,
        pow_limit: POW_LIMIT,
        genesis_utxos: UtxoSet::new(),
    }
}

fn tmp(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_econchain_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn coinbase_body(height: u64, tag: u8) -> BlockBody {
    let mut t = [0u8; 24];
    t[0] = tag;
    t[1] = height as u8;
    BlockBody {
        transactions: vec![Transaction::new_coinbase(
            height,
            t,
            vec![TxOutput {
                amount: block_subsidy(height),
                output_type: 0,
                pkh: [0xC0; 32],
            }],
        )],
    }
}

/// A deterministic block miner over a branch. Cloning it forks the branch.
#[derive(Clone)]
struct Miner {
    spec: GenesisSpec,
    headers: Vec<CanonicalHeader>,
    hashes: Vec<HeaderId>,
}

impl Miner {
    fn new() -> Miner {
        let s = spec();
        let g = s.header();
        let gh = header_pow_hash(MAGIC, &g.serialize(), s.pow_params());
        Miner {
            spec: s,
            headers: vec![g],
            hashes: vec![gh],
        }
    }

    fn tip_hash(&self) -> HeaderId {
        *self.hashes.last().unwrap()
    }

    /// Mine the next block for `body`, returning its serialized header and hash.
    fn next_with_body(&mut self, body: &BlockBody) -> (Vec<u8>, HeaderId) {
        let height = self.headers.last().unwrap().height + 1;
        self.next_with_body_at(body, T0 + 600 * height)
    }

    /// Mine the next block for `body` stamped `timestamp`: the expected `nBits`
    /// from production ASERT and real proof of work, so only the timestamp can
    /// make the header unacceptable.
    fn next_with_body_at(&mut self, body: &BlockBody, timestamp: u64) -> (Vec<u8>, HeaderId) {
        let parent = *self.headers.last().unwrap();
        let height = parent.height + 1;
        let ts: Vec<u64> = self.headers.iter().map(|h| h.timestamp).collect();
        let mtp = median_time_past(&ts);
        let anchor = self.spec.params().anchor();
        let expected = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            parent.height,
            mtp as i64,
            POW_LIMIT,
        );
        let nbits = encode_compact_target(expected).unwrap();
        let target = decode_compact_target(nbits, POW_LIMIT).unwrap();
        let merkle = body.merkle_root();
        let mut nonce = 0u64;
        let ser = loop {
            let h = CanonicalHeader {
                height,
                prev_hash: self.tip_hash(),
                merkle_root: merkle,
                timestamp,
                nbits,
                nonce,
            };
            let s = h.serialize();
            if hash_meets_target(&header_pow_hash(MAGIC, &s, self.spec.pow_params()), target) {
                break s;
            }
            nonce += 1;
        };
        let header = CanonicalHeader::deserialize(&ser).unwrap();
        let hash = header_pow_hash(MAGIC, &ser, self.spec.pow_params());
        self.headers.push(header);
        self.hashes.push(hash);
        (ser.to_vec(), hash)
    }

    /// Mine the next coinbase-only block tagged `tag`.
    fn next(&mut self, tag: u8) -> (Vec<u8>, BlockBody, HeaderId) {
        let height = self.headers.last().unwrap().height + 1;
        let body = coinbase_body(height, tag);
        let (ser, hash) = self.next_with_body(&body);
        (ser, body, hash)
    }
}

const SUBSIDY0: u64 = 10_000_000_000;

// ---- positive: connect ----

#[test]
fn connect_one_complete_block() {
    let dir = tmp("one");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    let (h, b, hash) = m.next(1);
    assert_eq!(chain.connect_block(&h, b).unwrap(), ConnectOutcome::Extended { new_height: 1 });
    assert_eq!(chain.economic_tip().height, 1);
    assert_eq!(chain.economic_tip().hash, hash);
    assert_eq!(chain.header_tip().height, 1);
    assert_eq!(chain.block_status(&hash), Some(HeaderBodyStatus::Active));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn connect_many_complete_blocks() {
    let dir = tmp("many");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    for i in 1..=6u64 {
        let (h, b, _) = m.next(1);
        assert_eq!(chain.connect_block(&h, b).unwrap(), ConnectOutcome::Extended { new_height: i });
    }
    assert_eq!(chain.economic_tip().height, 6);
    assert_eq!(chain.economic_tip().cumulative_issuance, 6 * SUBSIDY0);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn header_first_body_later() {
    let dir = tmp("hfirst");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    let (h, b, hash) = m.next(1);
    chain.add_header(&h).unwrap();
    assert_eq!(chain.header_tip().height, 1);
    assert_eq!(chain.economic_tip().height, 0); // header ahead of economics
    assert_eq!(chain.block_status(&hash), Some(HeaderBodyStatus::HeaderOnly));
    assert_eq!(chain.add_body(hash, b).unwrap(), ConnectOutcome::Extended { new_height: 1 });
    assert_eq!(chain.economic_tip().height, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multiple_header_only_then_bodies() {
    let dir = tmp("multihdr");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    let mut blocks = Vec::new();
    for _ in 0..3 {
        let (h, b, hash) = m.next(1);
        chain.add_header(&h).unwrap();
        blocks.push((hash, b));
    }
    assert_eq!(chain.header_tip().height, 3);
    assert_eq!(chain.economic_tip().height, 0);
    // Bodies arrive; economics catches up.
    for (hash, b) in blocks {
        chain.add_body(hash, b).unwrap();
    }
    assert_eq!(chain.economic_tip().height, 3);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- restart / recovery ----

#[test]
fn restart_with_header_ahead_and_resume() {
    let dir = tmp("restart");
    let mut m = Miner::new();
    let mut kept = Vec::new();
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        for _ in 0..2 {
            let (h, b, hash) = m.next(1);
            chain.add_header(&h).unwrap(); // header persisted, no body
            kept.push((hash, b));
        }
        assert_eq!(chain.header_tip().height, 2);
        assert_eq!(chain.economic_tip().height, 0);
    } // drop: "crash"/shutdown, lock released

    // Reopen: header store is ahead of economics; reconciliation succeeds.
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.header_tip().height, 2);
    assert_eq!(chain.economic_tip().height, 0);
    // Resume by re-supplying the bodies.
    for (hash, b) in kept {
        chain.add_body(hash, b).unwrap();
    }
    assert_eq!(chain.economic_tip().height, 2);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn interrupted_commit_after_header_before_econ() {
    let dir = tmp("interrupt");
    let mut m = Miner::new();
    let (h1, b1, hash1) = m.next(1);
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        chain.connect_block(&h1, b1.clone()).unwrap(); // block 1 fully committed
    }
    // A second header is stored but its economics never committed (crash).
    let (h2, b2, hash2) = m.next(1);
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        chain.add_header(&h2).unwrap(); // header persisted only
        assert_eq!(chain.header_tip().height, 2);
        assert_eq!(chain.economic_tip().height, 1);
    }
    // Restart: header ahead by 1, economics at 1. Resume with the body.
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.header_tip().height, 2);
    assert_eq!(chain.economic_tip().height, 1);
    assert_eq!(chain.add_body(hash2, b2).unwrap(), ConnectOutcome::Extended { new_height: 2 });
    assert_eq!(chain.economic_tip().height, 2);
    let _ = (hash1,);
    // (verify_replay is a live check needing all branch bodies in memory; after a
    // restart the earlier block's body is not re-supplied, so it is not run here.)
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restart_after_clean_shutdown_is_stable() {
    let dir = tmp("clean");
    let mut m = Miner::new();
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        for _ in 0..4 {
            let (h, b, _) = m.next(1);
            chain.connect_block(&h, b).unwrap();
        }
    }
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.economic_tip().height, 4);
    assert_eq!(chain.economic_tip().cumulative_issuance, 4 * SUBSIDY0);
    assert_eq!(chain.header_tip().height, 4);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- reorg ----

#[test]
fn heavier_complete_branch_triggers_reorg() {
    let dir = tmp("reorg");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    // Branch A: 2 blocks from genesis.
    let mut a = Miner::new();
    let (ha1, ba1, _) = a.next(1);
    let (ha2, ba2, a2) = a.next(1);
    chain.connect_block(&ha1, ba1).unwrap();
    chain.connect_block(&ha2, ba2).unwrap();
    assert_eq!(chain.economic_tip().hash, a2);
    assert_eq!(chain.economic_tip().height, 2);

    // Branch B: 3 blocks from genesis (heavier). Deliver headers+bodies.
    let mut b = Miner::new();
    let mut last = ConnectOutcome::BodyStored;
    for _ in 0..3 {
        let (h, body, _) = b.next(2);
        last = chain.connect_block(&h, body).unwrap();
    }
    assert!(matches!(last, ConnectOutcome::Reorganized { new_height: 3, .. }));
    assert_eq!(chain.economic_tip().height, 3);
    assert_eq!(chain.economic_tip().hash, b.tip_hash());
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn heavier_incomplete_branch_does_not_reorg() {
    let dir = tmp("incomplete");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    let (ha1, ba1, _) = a.next(1);
    let (ha2, ba2, a2) = a.next(1);
    chain.connect_block(&ha1, ba1).unwrap();
    chain.connect_block(&ha2, ba2).unwrap();

    // Branch B headers only (heavier by length) — NO bodies.
    let mut b = Miner::new();
    for _ in 0..3 {
        let (h, _body, _) = b.next(2);
        let out = chain.add_header(&h).unwrap();
        let _ = out;
    }
    // Economic tip is unchanged (B incomplete); active econ still A's tip.
    assert_eq!(chain.economic_tip().hash, a2);
    assert_eq!(chain.economic_tip().height, 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_bodies_arrive_later_then_trigger_reorg() {
    let dir = tmp("later");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    let (ha1, ba1, _) = a.next(1);
    let (ha2, ba2, a2) = a.next(1);
    chain.connect_block(&ha1, ba1).unwrap();
    chain.connect_block(&ha2, ba2).unwrap();

    // Branch B headers only (heavier), then bodies arrive → reorg on completion.
    let mut b = Miner::new();
    let mut bblocks = Vec::new();
    for _ in 0..3 {
        let (h, body, hash) = b.next(2);
        chain.add_header(&h).unwrap();
        bblocks.push((hash, body));
    }
    assert_eq!(chain.economic_tip().hash, a2); // still on A

    // Supply the first two B bodies — still incomplete (missing the tip body).
    chain.add_body(bblocks[0].0, bblocks[0].1.clone()).unwrap();
    chain.add_body(bblocks[1].0, bblocks[1].1.clone()).unwrap();
    assert_eq!(chain.economic_tip().hash, a2); // no reorg yet
    // The final body completes B → reorg.
    let out = chain.add_body(bblocks[2].0, bblocks[2].1.clone()).unwrap();
    assert!(matches!(out, ConnectOutcome::Reorganized { .. }));
    assert_eq!(chain.economic_tip().height, 3);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn side_branch_body_validation_does_not_change_active_state() {
    let dir = tmp("side");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    for _ in 0..3 {
        let (h, b, _) = a.next(1);
        chain.connect_block(&h, b).unwrap();
    }
    let active_before = chain.economic_tip();

    // A lighter side branch (2 blocks) with bodies: recorded, active unchanged.
    let mut s = Miner::new();
    let (hs1, bs1, sh1) = s.next(9);
    assert_eq!(chain.add_header(&hs1).unwrap(), sh1);
    assert_eq!(chain.add_body(sh1, bs1).unwrap(), ConnectOutcome::SideBranch);
    let (hs2, bs2, sh2) = s.next(9);
    chain.add_header(&hs2).unwrap();
    assert_eq!(chain.add_body(sh2, bs2).unwrap(), ConnectOutcome::SideBranch);

    assert_eq!(chain.economic_tip(), active_before); // active unchanged
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- status / replay ----

#[test]
fn status_reports_distinct_header_and_economic_tips() {
    let dir = tmp("status");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    // Two header-only blocks → header tip ahead of economic tip.
    let (h1, _b1, _) = m.next(1);
    let (h2, _b2, _) = m.next(1);
    chain.add_header(&h1).unwrap();
    chain.add_header(&h2).unwrap();
    let st = chain.status();
    assert_eq!(st.header_tip.height, 2);
    assert_eq!(st.economic_tip.height, 0);
    assert_ne!(st.header_tip.hash, st.economic_tip.hash);
    // Read-only status (lock-free) sees the persisted binding.
    let ro = read_status(&dir, "test").unwrap().unwrap();
    assert_eq!(ro.header_tip.height, 2);
    assert_eq!(ro.economic_tip.height, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_equals_persisted_state() {
    let dir = tmp("replay");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    for _ in 0..5 {
        let (h, b, _) = m.next(1);
        chain.connect_block(&h, b).unwrap();
    }
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- negative ----

#[test]
fn merkle_mismatch_body_is_rejected() {
    let dir = tmp("merkle");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    let (h, _b, hash) = m.next(1);
    chain.add_header(&h).unwrap();
    // A different (valid) body whose Merkle root does not match this header.
    let wrong = coinbase_body(1, 99);
    assert!(matches!(
        chain.add_body(hash, wrong),
        Err(ChainIntegrationError::MerkleMismatch { .. })
    ));
    assert_eq!(chain.block_status(&hash), Some(HeaderBodyStatus::HeaderOnly));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn economically_invalid_body_keeps_header_valid() {
    let dir = tmp("econinvalid");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    // A coinbase that over-claims the reward: header-valid, economically invalid.
    let bad_body = BlockBody {
        transactions: vec![Transaction::new_coinbase(
            1,
            [7u8; 24],
            vec![TxOutput {
                amount: SUBSIDY0 + 1,
                output_type: 0,
                pkh: [0xC0; 32],
            }],
        )],
    };
    let (h, hash) = m.next_with_body(&bad_body);
    chain.add_header(&h).unwrap(); // header accepted (§17)
    assert!(matches!(
        chain.add_body(hash, bad_body),
        Err(ChainIntegrationError::EconomicallyInvalidBody { .. })
    ));
    assert_eq!(chain.block_status(&hash), Some(HeaderBodyStatus::InvalidBody));
    assert_eq!(chain.economic_tip().height, 0); // economics did not advance
    assert_eq!(chain.header_tip().height, 1); // header stayed valid
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unknown_parent_header_is_rejected() {
    let dir = tmp("noparent");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    // Build a block at height 2 whose parent (height-1 block) was never delivered.
    let mut m = Miner::new();
    let _ = m.next(1); // height 1, NOT given to the coordinator
    let (h2, _b2, _) = m.next(1); // height 2, parent unknown
    assert!(matches!(
        chain.add_header(&h2),
        Err(ChainIntegrationError::UnknownParent { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicate_header_is_rejected() {
    let dir = tmp("dup");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    let (h, _b, _) = m.next(1);
    chain.add_header(&h).unwrap();
    assert!(matches!(
        chain.add_header(&h),
        Err(ChainIntegrationError::DuplicateHeader { .. })
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn second_writer_is_rejected_and_lock_releases_on_drop() {
    let dir = tmp("lock");
    let chain = EconomicChain::open(config(), &dir).unwrap();
    // A second writer on the same directory is rejected.
    assert!(matches!(
        EconomicChain::open(config(), &dir),
        Err(ChainIntegrationError::LockContention(_))
    ));
    // Read-only status works while the writer holds the lock.
    let _ = read_status(&dir, "test").unwrap(); // None (no meta writes yet) or Some
    drop(chain);
    // Lock released after clean shutdown: reopening succeeds.
    let _reopened = EconomicChain::open(config(), &dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn economic_state_ahead_of_headers_is_rejected() {
    let dir = tmp("econahead");
    let mut m = Miner::new();
    let (h1, b1, _) = m.next(1);
    let (h2, b2, _) = m.next(1);
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        chain.connect_block(&h1, b1).unwrap();
        chain.connect_block(&h2, b2).unwrap(); // econ + headers at height 2
    }
    // Truncate the header store back to height 1, leaving economics at 2.
    let ndir = dir.join("test");
    let mut fc = FrozenChain::new(spec()).unwrap();
    fc.append(&h1).unwrap();
    frozen_store::save(&ndir.join("headers.vfcs"), &fc).unwrap();
    // Reopen: economics (2) exceeds headers (1) → rejected.
    assert!(matches!(
        EconomicChain::open(config(), &dir),
        Err(ChainIntegrationError::StorageInconsistency(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn corrupted_tip_linkage_is_rejected() {
    let dir = tmp("linkage");
    let mut m = Miner::new();
    let (h1, b1, _) = m.next(1);
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        chain.connect_block(&h1, b1).unwrap(); // meta bound to A's block 1
    }
    // Replace the header store with a DIFFERENT block-1 chain (same genesis),
    // leaving the old economic state + old meta binding.
    let ndir = dir.join("test");
    let mut b = Miner::new();
    let (hb1, _bb1, _) = b.next(2); // a different block 1
    let mut fc = FrozenChain::new(spec()).unwrap();
    fc.append(&hb1).unwrap();
    frozen_store::save(&ndir.join("headers.vfcs"), &fc).unwrap();
    // Reopen: the persisted economic tip no longer matches the header at its height.
    assert!(matches!(
        EconomicChain::open(config(), &dir),
        Err(ChainIntegrationError::TipLinkageCorrupt)
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- property: greatest-work complete branch, incomplete never alters state ----

#[test]
fn property_active_branch_is_greatest_work_complete() {
    // Deterministic matrix: A of length `la`, B of length `lb`, both from genesis.
    for la in 1..=3u64 {
        for lb in 1..=3u64 {
            let dir = tmp(&format!("prop_{la}_{lb}"));
            let mut chain = EconomicChain::open(config(), &dir).unwrap();
            let mut a = Miner::new();
            for _ in 0..la {
                let (h, body, _) = a.next(1);
                chain.connect_block(&h, body).unwrap();
            }
            let mut b = Miner::new();
            for _ in 0..lb {
                let (h, body, _) = b.next(2);
                chain.connect_block(&h, body).unwrap();
            }
            // The active branch is the greater-work (longer) one; ties keep A.
            let expect_height = la.max(lb);
            assert_eq!(chain.economic_tip().height, expect_height);
            if lb > la {
                assert_eq!(chain.economic_tip().hash, b.tip_hash());
            } else {
                assert_eq!(chain.economic_tip().hash, a.tip_hash());
            }
            // Incomplete branches never left the UTXO/issuance state inconsistent.
            chain.verify_replay().unwrap();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

// ---- regression: earlier phases unchanged ----

#[test]
fn regression_genesis_and_economics_unchanged() {
    let dir = tmp("regress");
    let chain = EconomicChain::open(config(), &dir).unwrap();
    // Genesis identity is the frozen header hash, deterministic.
    let g = chain.genesis_hash();
    assert_eq!(
        g,
        header_pow_hash(MAGIC, &spec().header().serialize(), spec().pow_params())
    );
    // A single subsidy block issues exactly the subsidy (Phase-105 unchanged).
    let mut m = Miner::new();
    let mut chain = chain;
    let (h, b, _) = m.next(1);
    chain.connect_block(&h, b).unwrap();
    assert_eq!(chain.economic_tip().cumulative_issuance, SUBSIDY0);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- Phase 109: persistent block bodies (limitation removed) ----

/// The body-store config for the node directory the coordinator uses.
fn bodies_cfg(dir: &Path) -> BodyStoreConfig {
    BodyStoreConfig {
        path: dir.join("test").join("bodies.vbss"),
        network_magic: MAGIC,
        pow_params: cheap(),
    }
}

#[test]
fn restart_reloads_bodies_and_verify_replay_without_resupply() {
    let dir = tmp("reload_bodies");
    let mut m = Miner::new();
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        for _ in 0..5 {
            let (h, b, _) = m.next(1);
            chain.connect_block(&h, b).unwrap();
        }
        // Every applied block's body is durably persisted.
        assert_eq!(chain.persisted_body_count(), 5);
    } // drop: restart

    // Reopen WITHOUT re-supplying any body — economics is intact and, crucially,
    // verify_replay (a full genesis→tip replay) now succeeds from on-disk bodies.
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.economic_tip().height, 5);
    assert_eq!(chain.economic_tip().cumulative_issuance, 5 * SUBSIDY0);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn body_persisted_but_econ_lagging_resumes_on_restart() {
    // Reproduce the crash window inside add_body: the body was made durable but the
    // economic commit did not happen. On restart the coordinator must resume from the
    // on-disk body alone, with no external body input.
    let dir = tmp("resume_body");
    let mut m = Miner::new();
    let (h1, b1, hash1) = m.next(1);
    let header1 = CanonicalHeader::deserialize(&h1).unwrap();
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        chain.add_header(&h1).unwrap(); // header committed; economics still at 0
        assert_eq!(chain.economic_tip().height, 0);
    } // drop: lock released

    // Persist block 1's body directly (the "body durable, economics not committed"
    // state a crash could leave behind).
    {
        let mut bs = BodyStore::open_or_create(bodies_cfg(&dir)).unwrap();
        bs.store_body(&header1, &b1).unwrap();
    }

    // Reopen: economics auto-resumes to height 1 using only the persisted body.
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.economic_tip().height, 1);
    assert_eq!(chain.economic_tip().hash, hash1);
    assert_eq!(chain.block_status(&hash1), Some(HeaderBodyStatus::Active));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn restart_after_reorg_is_replayable_without_resupply() {
    let dir = tmp("reorg_restart");
    let btip = {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        // Branch A: 2 blocks.
        let mut a = Miner::new();
        let (ha1, ba1, _) = a.next(1);
        let (ha2, ba2, _) = a.next(1);
        chain.connect_block(&ha1, ba1).unwrap();
        chain.connect_block(&ha2, ba2).unwrap();
        // Branch B: 3 blocks (heavier) → reorg onto B.
        let mut b = Miner::new();
        for _ in 0..3 {
            let (h, body, _) = b.next(2);
            chain.connect_block(&h, body).unwrap();
        }
        assert_eq!(chain.economic_tip().height, 3);
        let btip = b.tip_hash();
        assert_eq!(chain.economic_tip().hash, btip);
        // The winning branch's bodies are all durable.
        chain.verify_replay().unwrap();
        btip
    }; // drop: restart

    // Reopen: B is still the active chain and is replayable from persisted bodies
    // alone (resume after a reorg with no external body input).
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.economic_tip().height, 3);
    assert_eq!(chain.economic_tip().hash, btip);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn applied_bodies_are_persisted_header_only_are_not() {
    let dir = tmp("persist_scope");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    // A fully connected block persists its body.
    let (h1, b1, hash1) = m.next(1);
    chain.connect_block(&h1, b1).unwrap();
    assert!(chain.has_persisted_body(&hash1));
    // A header-only block does NOT persist a body (nothing to apply yet).
    let (h2, _b2, hash2) = m.next(1);
    chain.add_header(&h2).unwrap();
    assert!(!chain.has_persisted_body(&hash2));
    assert_eq!(chain.persisted_body_count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- C-1: live header admission enforces the R2 future-drift rule ----

impl Miner {
    /// Mine the next coinbase-only block tagged `tag`, stamped `timestamp`.
    fn next_at(&mut self, tag: u8, timestamp: u64) -> (Vec<u8>, BlockBody, HeaderId) {
        let height = self.headers.last().unwrap().height + 1;
        let body = coinbase_body(height, tag);
        let (ser, hash) = self.next_with_body_at(&body, timestamp);
        (ser, body, hash)
    }

    fn mtp(&self) -> u64 {
        let ts: Vec<u64> = self.headers.iter().map(|h| h.timestamp).collect();
        median_time_past(&ts)
    }
}

/// Decades ahead of any clock this suite will run under: valid proof of work,
/// timestamp far beyond `now + MAX_FUTURE_DRIFT_SECS` for a real clock.
const FAR_FUTURE: u64 = 4_000_000_000;

#[test]
fn c1_main_chain_header_at_the_drift_limit_is_accepted_and_one_second_past_is_deferred() {
    use crate::types::MAX_FUTURE_DRIFT_SECS;
    let dir = tmp("c1main");
    let mut m = Miner::new();
    let ts = T0 + 600;
    let (h1, b1, hash1) = m.next_at(1, ts);
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        // One second past the limit: deferred — not stored, not invalid.
        assert!(matches!(
            chain.add_header_at(&h1, ts - MAX_FUTURE_DRIFT_SECS - 1),
            Err(ChainIntegrationError::DeferredHeader)
        ));
        assert_eq!(chain.block_status(&hash1), None);
        assert_eq!(chain.header_tip().height, 0);
    }
    // Nothing was persisted either.
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.header_tip().height, 0);
    // Exactly at the limit (timestamp == now + MAX_FUTURE_DRIFT_SECS): accepted,
    // and the same header, offered again later, is judged afresh.
    assert_eq!(
        chain.add_header_at(&h1, ts - MAX_FUTURE_DRIFT_SECS).unwrap(),
        hash1
    );
    assert_eq!(chain.header_tip().height, 1);
    assert_eq!(
        chain.add_body(hash1, b1).unwrap(),
        ConnectOutcome::Extended { new_height: 1 }
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c1_side_branch_header_at_the_drift_limit_is_accepted_and_one_second_past_is_deferred() {
    use crate::types::MAX_FUTURE_DRIFT_SECS;
    let dir = tmp("c1side");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    // The committed chain: A1.
    let mut a = Miner::new();
    let (ha1, ba1, _) = a.next(1);
    chain.connect_block(&ha1, ba1).unwrap();
    let tip = chain.header_tip();
    // B1 forks from genesis, so it takes the side-branch path.
    let mut b = Miner::new();
    let ts = T0 + 600 + 7;
    let (hb1, _bb1, hashb1) = b.next_at(2, ts);
    assert!(matches!(
        chain.add_header_at(&hb1, ts - MAX_FUTURE_DRIFT_SECS - 1),
        Err(ChainIntegrationError::DeferredHeader)
    ));
    assert_eq!(chain.block_status(&hashb1), None);
    assert_eq!(
        chain.add_header_at(&hb1, ts - MAX_FUTURE_DRIFT_SECS).unwrap(),
        hashb1
    );
    assert_eq!(chain.block_status(&hashb1), Some(HeaderBodyStatus::HeaderOnly));
    // The committed header chain did not move.
    assert_eq!(chain.header_tip(), tip);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c1_a_future_dated_header_never_enters_through_either_admission_path() {
    let dir = tmp("c1attack");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    // Main path, judged against this machine's clock (the shipped `add_header`).
    let mut m = Miner::new();
    let (h1, b1, hash1) = m.next_at(1, FAR_FUTURE);
    assert!(matches!(
        chain.add_header(&h1),
        Err(ChainIntegrationError::DeferredHeader)
    ));
    assert!(matches!(
        chain.connect_block(&h1, b1),
        Err(ChainIntegrationError::DeferredHeader)
    ));
    assert_eq!(chain.block_status(&hash1), None);
    assert_eq!(chain.header_tip().height, 0);
    // Side-branch path: the committed chain has A1, and the attacker forks from
    // genesis with a far-future B1.
    let mut a = Miner::new();
    let (ha1, ba1, _) = a.next(3);
    chain.connect_block(&ha1, ba1).unwrap();
    let mut b = Miner::new();
    let (hb1, _bb1, hashb1) = b.next_at(4, FAR_FUTURE);
    assert!(matches!(
        chain.add_header(&hb1),
        Err(ChainIntegrationError::DeferredHeader)
    ));
    assert_eq!(chain.block_status(&hashb1), None);
    assert_eq!(chain.header_tip().height, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c1_mtp_lower_bound_and_asert_nbits_are_still_enforced_on_admission() {
    let dir = tmp("c1mtp");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    for tag in 1..=3u8 {
        let (h, b, _) = m.next(tag);
        chain.connect_block(&h, b).unwrap();
    }
    let mtp = m.mtp();
    let now = T0 + 600 * 10;
    // A timestamp equal to MTP is invalid (R1), with any clock.
    let (bad, _, _) = m.clone().next_at(4, mtp);
    assert!(matches!(
        chain.add_header_at(&bad, now),
        Err(ChainIntegrationError::InvalidHeader(
            ConsensusError::TimestampTooOld { .. }
        ))
    ));
    // A wrong nBits is still refused as such: the ASERT expectation is unchanged.
    let (good, _, _) = m.clone().next_at(4, mtp + 1);
    let mut wrong = CanonicalHeader::deserialize(&good).unwrap();
    wrong.nbits = encode_compact_target(U256::pow2(253)).unwrap();
    assert_ne!(wrong.nbits, CanonicalHeader::deserialize(&good).unwrap().nbits);
    assert!(matches!(
        chain.add_header_at(&wrong.serialize(), now),
        Err(ChainIntegrationError::InvalidHeader(
            ConsensusError::WrongDifficulty { .. }
        ))
    ));
    // One second above MTP, with the expected nBits: accepted.
    assert!(chain.add_header_at(&good, now).is_ok());
    assert_eq!(chain.header_tip().height, 4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c1_a_persisted_header_is_replayed_without_the_clock() {
    use crate::types::MAX_FUTURE_DRIFT_SECS;
    let dir = tmp("c1replay");
    let mut m = Miner::new();
    let (h1, b1, hash1) = m.next_at(1, FAR_FUTURE);
    {
        // A node whose clock read FAR_FUTURE - MAX_FUTURE_DRIFT_SECS accepted it:
        // exactly at the limit.
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        chain
            .add_header_at(&h1, FAR_FUTURE - MAX_FUTURE_DRIFT_SECS)
            .unwrap();
        chain.add_body(hash1, b1).unwrap();
        assert_eq!(chain.economic_tip().height, 1);
    }
    // Reopened under this machine's clock, decades earlier: the persisted chain is
    // replayed without a clock, so it is not re-judged and still loads intact.
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.header_tip().height, 1);
    assert_eq!(chain.header_tip().hash, hash1);
    assert_eq!(chain.economic_tip().height, 1);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- C-2: a failed reorg must leave headers and economics on one valid chain ----

/// A coinbase that over-claims the subsidy: header-valid, economically invalid.
fn overclaim_body(height: u64) -> BlockBody {
    let mut t = [0xEEu8; 24];
    t[1] = height as u8;
    BlockBody {
        transactions: vec![Transaction::new_coinbase(
            height,
            t,
            vec![TxOutput {
                amount: block_subsidy(height) + 1,
                output_type: 0,
                pkh: [0xC0; 32],
            }],
        )],
    }
}

fn c2_meta(dir: &Path) -> Meta {
    load_meta(&dir.join("test").join(META_FILE)).unwrap().unwrap()
}

fn c2_disk_header_hashes(dir: &Path) -> Vec<HeaderId> {
    frozen_store::load(&dir.join("test").join(HEADERS_FILE))
        .unwrap()
        .block_hashes()
}

/// The C-2 scenario. A = `a1..a3` is active. B forks at genesis: `b1` valid,
/// `b2` over-claims its coinbase, `b3..` valid coinbase-only. Equal timestamps give
/// equal per-height work, so delivering `b4` makes B strictly heavier than A and
/// triggers the reorg, which the driver rejects at height 2.
struct C2 {
    dir: PathBuf,
    chain: EconomicChain,
    a: Miner,
    /// B's miner after `b1`, for building a valid sibling of `b2`.
    b_after_b1: Miner,
    /// B's miner after `b4`.
    b: Miner,
    /// Header hashes of `b1..b4`.
    bh: Vec<HeaderId>,
    /// The serialized header and body of `b4`, which validates against A's state.
    b4: (Vec<u8>, BlockBody),
    /// The economic tip before the failed reorg.
    before: EconomicTip,
    /// The outcome of delivering `b4`.
    failure: Result<ConnectOutcome, ChainIntegrationError>,
}

fn c2_scenario(tag: &str) -> C2 {
    let dir = tmp(tag);
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    for _ in 0..3 {
        let (h, b, _) = a.next(1);
        chain.connect_block(&h, b).unwrap();
    }
    let before = chain.economic_tip();

    let mut b = Miner::new();
    let mut bh = Vec::new();
    let (h1, body1, hash1) = b.next(2);
    assert_eq!(chain.connect_block(&h1, body1).unwrap(), ConnectOutcome::SideBranch);
    bh.push(hash1);
    let b_after_b1 = b.clone();
    let bad = overclaim_body(2);
    let (h2, hash2) = b.next_with_body(&bad);
    assert_eq!(chain.connect_block(&h2, bad).unwrap(), ConnectOutcome::SideBranch);
    bh.push(hash2);
    let (h3, body3, hash3) = b.next(2);
    assert_eq!(chain.connect_block(&h3, body3).unwrap(), ConnectOutcome::SideBranch);
    bh.push(hash3);
    let (h4, body4, hash4) = b.next(2);
    bh.push(hash4);
    let failure = chain.connect_block(&h4, body4.clone());
    C2 {
        dir,
        chain,
        a,
        b_after_b1,
        b,
        bh,
        b4: (h4, body4),
        before,
        failure,
    }
}

/// Headers in memory and on disk, the economic state and the meta are all A's.
fn c2_assert_on_a(s: &C2, a_tip: HeaderId, a_height: u64) {
    assert_eq!(s.chain.header_tip().hash, a_tip);
    assert_eq!(s.chain.header_tip().height, a_height);
    assert_eq!(s.chain.economic_tip().hash, a_tip);
    assert_eq!(s.chain.economic_tip().height, a_height);
    let hashes = s.chain.frozen_chain().block_hashes();
    assert_eq!(c2_disk_header_hashes(&s.dir), hashes);
    assert_eq!(hashes[a_height as usize], a_tip);
    let meta = c2_meta(&s.dir);
    assert_eq!((meta.econ_height, meta.econ_tip), (a_height, a_tip));
    assert_eq!((meta.header_height, meta.header_tip), (a_height, a_tip));
    for h in &s.bh {
        assert_ne!(s.chain.block_status(h), Some(HeaderBodyStatus::Active));
    }
    s.chain.verify_replay().unwrap();
}

#[test]
fn c2_invalid_heavier_side_branch_restores_headers_and_marks_the_block() {
    let mut s = c2_scenario("c2_invalid");
    assert!(matches!(
        s.failure,
        Err(ChainIntegrationError::ReorgFailure(ReorgError::InvalidReplacementBlock {
            height: 2,
            ..
        }))
    ));
    // Economic state, including the UTXO set and issuance, is exactly A's.
    assert_eq!(s.chain.economic_tip(), s.before);
    let a3 = s.before.hash;
    c2_assert_on_a(&s, a3, 3);
    // Exactly the invalid block is marked.
    assert_eq!(s.chain.block_status(&s.bh[1]), Some(HeaderBodyStatus::InvalidBody));
    // B can no longer be chosen, so the same reorg is not attempted again.
    assert!(!s.chain.branch_is_complete(s.bh[3]));
    assert_eq!(s.chain.best_complete_tip(), Some(a3));
    assert_eq!(s.chain.try_advance().unwrap(), None);
    assert_eq!(s.chain.economic_tip(), s.before);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn c2_restart_after_handled_failure_is_consistent_and_does_not_recur() {
    let s = c2_scenario("c2_restart");
    assert!(s.failure.is_err());
    let a3 = s.before.hash;
    let (dir, a, mut b, (h4, body4)) = (s.dir, s.a, s.b, s.b4);
    drop(s.chain);

    // Startup succeeds (no TipLinkageCorrupt) with both tips on A.
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.header_tip().hash, a3);
    assert_eq!(chain.economic_tip().hash, a3);
    assert_eq!(chain.economic_tip().utxo_commitment, s.before.utxo_commitment);
    chain.verify_replay().unwrap();
    // The restart forgot B, including the InvalidBody mark.
    assert_eq!(chain.block_status(&s.bh[1]), None);

    // Re-delivering all of B fails again in the same handled way: no recurrence.
    let mut chain = chain;
    let mut r = Miner::new();
    let (h1, body1, _) = r.next(2);
    chain.connect_block(&h1, body1).unwrap();
    let bad = overclaim_body(2);
    let (h2, _) = r.next_with_body(&bad);
    chain.connect_block(&h2, bad).unwrap();
    let (h3, body3, _) = r.next(2);
    chain.connect_block(&h3, body3).unwrap();
    assert!(matches!(
        chain.connect_block(&h4, body4),
        Err(ChainIntegrationError::ReorgFailure(ReorgError::InvalidReplacementBlock {
            height: 2,
            ..
        }))
    ));
    let (h5, body5, _) = b.next(2);
    chain.connect_block(&h5, body5).unwrap();
    assert_eq!(chain.economic_tip(), s.before);
    assert_eq!(chain.header_tip().hash, a3);
    chain.verify_replay().unwrap();
    drop(chain);
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.economic_tip(), s.before);
    assert_eq!(chain.header_tip().hash, a3);
    drop(a);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c2_subsequent_processing_never_connects_b_and_a_advances() {
    let mut s = c2_scenario("c2_after");
    assert!(s.failure.is_err());
    // More of B: stored as a side branch, nothing connected against A's state.
    for _ in 0..2 {
        let (h, body, _) = s.b.next(2);
        assert_eq!(s.chain.connect_block(&h, body).unwrap(), ConnectOutcome::SideBranch);
        assert_eq!(s.chain.economic_tip(), s.before);
    }
    // A extends normally.
    let (h4, b4, a4) = s.a.next(1);
    assert_eq!(s.chain.connect_block(&h4, b4).unwrap(), ConnectOutcome::Extended { new_height: 4 });
    let (h5, b5, a5) = s.a.next(1);
    assert_eq!(s.chain.connect_block(&h5, b5).unwrap(), ConnectOutcome::Extended { new_height: 5 });
    assert_eq!(s.chain.block_status(&a4), Some(HeaderBodyStatus::Active));
    c2_assert_on_a(&s, a5, 5);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn c2_wrong_parent_block_valid_against_a_state_is_not_connected() {
    let mut s = c2_scenario("c2_wrongparent");
    assert!(s.failure.is_err());
    // b4 (parent b3) would pass economic validation against A's state at height 4:
    // exactly the hybrid the old code committed.
    let (h4, body4) = &s.b4;
    let header4 = CanonicalHeader::deserialize(h4).unwrap();
    assert_ne!(header4.prev_hash, s.before.hash);
    assert!(
        validate_economic_block(
            s.chain.utxo_set(),
            &header4,
            body4,
            MAGIC,
            s.chain.economic_tip().cumulative_issuance,
        )
        .is_ok()
    );
    // Delivering b5 (which made the old code apply b4 and b5 on A's state) changes
    // nothing.
    let (h5, body5, b5) = s.b.next(2);
    assert_eq!(s.chain.connect_block(&h5, body5).unwrap(), ConnectOutcome::SideBranch);
    assert_eq!(s.chain.economic_tip(), s.before);
    assert_ne!(s.chain.block_status(&s.bh[3]), Some(HeaderBodyStatus::Active));
    assert_ne!(s.chain.block_status(&b5), Some(HeaderBodyStatus::Active));
    let a3 = s.before.hash;
    c2_assert_on_a(&s, a3, 3);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn c2_valid_prefix_and_descendants_are_not_marked() {
    let s = c2_scenario("c2_prefix");
    assert!(s.failure.is_err());
    // The valid prefix stays eligible; only b2 itself is marked.
    assert_ne!(s.chain.block_status(&s.bh[0]), Some(HeaderBodyStatus::InvalidBody));
    assert!(s.chain.branch_is_complete(s.bh[0]));
    assert_eq!(s.chain.block_status(&s.bh[1]), Some(HeaderBodyStatus::InvalidBody));
    // Descendants are not marked themselves, but cannot be complete.
    for h in &s.bh[2..] {
        assert_ne!(s.chain.block_status(h), Some(HeaderBodyStatus::InvalidBody));
        assert!(!s.chain.branch_is_complete(*h));
    }
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn c2_valid_sibling_below_the_invalid_block_remains_selectable() {
    let mut s = c2_scenario("c2_sibling");
    assert!(s.failure.is_err());
    // C forks from b1 (below b2) and is valid; it wins on work as usual.
    let mut c = s.b_after_b1.clone();
    let mut last = ConnectOutcome::BodyStored;
    let mut c_tip = [0u8; 32];
    for _ in 0..3 {
        let (h, body, hash) = c.next(3);
        last = s.chain.connect_block(&h, body).unwrap();
        c_tip = hash;
    }
    assert!(matches!(last, ConnectOutcome::Reorganized { new_height: 4, .. }));
    assert_eq!(s.chain.economic_tip().hash, c_tip);
    assert_eq!(s.chain.header_tip().hash, c_tip);
    assert_eq!(s.chain.block_status(&s.bh[0]), Some(HeaderBodyStatus::Active));
    assert_eq!(s.chain.block_status(&s.bh[1]), Some(HeaderBodyStatus::InvalidBody));
    let meta = c2_meta(&s.dir);
    assert_eq!((meta.econ_tip, meta.header_tip), (c_tip, c_tip));
    s.chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn c2_part_a_guard_rejects_a_block_whose_parent_is_not_the_economic_tip() {
    let dir = tmp("c2_guard");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    for _ in 0..3 {
        let (h, b, _) = a.next(1);
        chain.connect_block(&h, b).unwrap();
    }
    // A valid, equal-work side branch b1..b3 (no reorg).
    let mut b = Miner::new();
    let mut bf = FrozenChain::new(spec()).unwrap();
    for _ in 0..3 {
        let (h, body, _) = b.next(2);
        assert_eq!(chain.connect_block(&h, body).unwrap(), ConnectOutcome::SideBranch);
        bf.append(&h).unwrap();
    }
    // Recreate the inconsistent state C-2 used to leave behind: committed headers on
    // B, economics on A.
    chain.frozen = bf;
    let (h4, body4, b4) = b.next(2);
    chain.add_header(&h4).unwrap(); // extends the (B) committed chain
    let econ_before = chain.economic_tip();
    let meta_before = std::fs::read(dir.join("test").join(META_FILE)).unwrap();
    // b4 extends B, and would pass economic validation against A's state.
    assert!(
        validate_economic_block(
            chain.utxo_set(),
            &CanonicalHeader::deserialize(&h4).unwrap(),
            &body4,
            MAGIC,
            econ_before.cumulative_issuance,
        )
        .is_ok()
    );
    assert!(matches!(
        chain.add_body(b4, body4),
        Err(ChainIntegrationError::TipLinkageCorrupt)
    ));
    // Failed closed: no economic or meta change, and the body is not marked invalid.
    assert_eq!(chain.economic_tip(), econ_before);
    assert_eq!(std::fs::read(dir.join("test").join(META_FILE)).unwrap(), meta_before);
    assert_eq!(chain.block_status(&b4), Some(HeaderBodyStatus::BodyAvailable));
    // It keeps failing closed rather than continuing.
    assert!(matches!(chain.try_advance(), Err(ChainIntegrationError::TipLinkageCorrupt)));
    assert_eq!(chain.economic_tip(), econ_before);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn c2_no_change_outcome_restores_the_original_headers() {
    // `try_advance` only calls `reorganize_to` for a strictly heavier branch, and
    // the driver uses the same work, so NoChange is unreachable there. Drive the arm
    // directly with a lighter target to pin its contract.
    let dir = tmp("c2_nochange");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    for _ in 0..3 {
        let (h, b, _) = a.next(1);
        chain.connect_block(&h, b).unwrap();
    }
    let a3 = chain.economic_tip().hash;
    let before = chain.economic_tip();
    let headers_before = chain.frozen_chain().block_hashes();
    let mut s = Miner::new();
    let mut s_tip = [0u8; 32];
    for _ in 0..2 {
        let (h, body, hash) = s.next(9);
        chain.connect_block(&h, body).unwrap();
        s_tip = hash;
    }
    assert_eq!(chain.reorganize_to(s_tip).unwrap(), ConnectOutcome::BodyStored);
    assert_eq!(chain.economic_tip(), before);
    assert_eq!(chain.frozen_chain().block_hashes(), headers_before);
    assert_eq!(c2_disk_header_hashes(&dir), headers_before);
    let meta = c2_meta(&dir);
    assert_eq!((meta.econ_tip, meta.header_tip), (a3, a3));
    chain.verify_replay().unwrap();
    drop(chain);
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.header_tip().hash, a3);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- H-1: crash-safe reorg commit ----

use super::txn::{MARKER_FILE, Point, fault};

type Blk = (Vec<u8>, BlockBody, HeaderId);

#[derive(Clone, Copy, Debug)]
enum Shape {
    /// B is longer than A (fork at genesis).
    Taller,
    /// B has A's height but more work (faster timestamps → harder targets).
    SameHeight,
    /// B is shorter than A but has more work.
    Shorter,
    /// B forks one block below A's tip.
    Shallow,
    /// B forks at genesis below a six-block A.
    Deep,
}

const ALL_SHAPES: [Shape; 5] = [
    Shape::Taller,
    Shape::SameHeight,
    Shape::Shorter,
    Shape::Shallow,
    Shape::Deep,
];

/// The full in-process commit, in order.
const COMMIT_SEQUENCE: [Point; 19] = [
    Point::StageHeadersWrite,
    Point::StageHeadersSync,
    Point::StageEconWrite,
    Point::StageEconSync,
    Point::StageDirSync,
    Point::MarkerWrite,
    Point::MarkerSync,
    Point::MarkerRename,
    Point::MarkerDirSync,
    Point::InstallHeadersRename,
    Point::InstallHeadersDirSync,
    Point::InstallEconRename,
    Point::InstallEconDirSync,
    Point::MetaWrite,
    Point::MetaSync,
    Point::MetaRename,
    Point::MetaDirSync,
    Point::MarkerRemove,
    Point::FinalDirSync,
];

fn mine_n(m: &mut Miner, n: usize, tag: u8, spacing: Option<u64>) -> Vec<Blk> {
    (0..n)
        .map(|_| match spacing {
            None => m.next(tag),
            Some(s) => {
                let h = m.headers.last().unwrap().height + 1;
                m.next_at(tag, T0 + s * h)
            }
        })
        .collect()
}

/// A's blocks and B's blocks for `shape`; delivering B's last block triggers the
/// reorg, and none before it does.
fn h1_branches(shape: Shape) -> (Vec<Blk>, Vec<Blk>) {
    let mut a = Miner::new();
    match shape {
        Shape::Taller => (mine_n(&mut a, 3, 1, None), mine_n(&mut Miner::new(), 4, 2, None)),
        Shape::SameHeight => (
            mine_n(&mut a, 3, 1, Some(36_000)),
            mine_n(&mut Miner::new(), 3, 2, Some(1)),
        ),
        Shape::Shorter => (
            mine_n(&mut a, 4, 1, Some(36_000)),
            mine_n(&mut Miner::new(), 3, 2, Some(1)),
        ),
        Shape::Shallow => {
            let mut blocks = mine_n(&mut a, 3, 1, None);
            let mut b = a.clone();
            blocks.extend(mine_n(&mut a, 1, 1, None));
            (blocks, mine_n(&mut b, 2, 2, None))
        }
        Shape::Deep => (mine_n(&mut a, 6, 1, None), mine_n(&mut Miner::new(), 7, 2, None)),
    }
}

struct H1 {
    dir: PathBuf,
    chain: EconomicChain,
    last: Blk,
    a_tip: (HeaderId, u64),
    b_tip: (HeaderId, u64),
}

fn h1_setup(shape: Shape, tag: &str) -> H1 {
    let dir = tmp(tag);
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let (a, mut b) = h1_branches(shape);
    for (h, body, _) in &a {
        chain.connect_block(h, body.clone()).unwrap();
    }
    let last = b.pop().unwrap();
    for (h, body, _) in &b {
        assert_eq!(chain.connect_block(h, body.clone()).unwrap(), ConnectOutcome::SideBranch);
    }
    let a_tip = (a.last().unwrap().2, a.len() as u64);
    let b_tip = (last.2, b.len() as u64 + 1);
    let b_tip = match shape {
        Shape::Shallow => (b_tip.0, 5),
        _ => b_tip,
    };
    H1 {
        dir,
        chain,
        last,
        a_tip,
        b_tip,
    }
}

fn ndir(dir: &Path) -> PathBuf {
    dir.join("test")
}

/// No marker, no staged file, no temp marker is left behind.
fn h1_assert_clean(dir: &Path) {
    let n = ndir(dir);
    for f in [
        MARKER_FILE.to_string(),
        format!("{MARKER_FILE}.tmp"),
        format!("{HEADERS_FILE}.next"),
        format!("{ECON_FILE}.next"),
    ] {
        assert!(!n.join(&f).exists(), "{f} left behind");
    }
}

/// Open the node and require that headers, economics and meta all describe the
/// chain ending at `tip`, that the economic state equals a replay of it, and that
/// reopening is stable.
fn h1_assert_opens_on(dir: &Path, tip: (HeaderId, u64)) {
    for _ in 0..2 {
        let chain = EconomicChain::open(config(), dir).unwrap();
        assert_eq!((chain.header_tip().hash, chain.header_tip().height), tip);
        assert_eq!((chain.economic_tip().hash, chain.economic_tip().height), tip);
        let meta = c2_meta(dir);
        assert_eq!((meta.econ_tip, meta.econ_height), tip);
        assert_eq!((meta.header_tip, meta.header_height), tip);
        assert_eq!(meta.cumulative_issuance, chain.economic_tip().cumulative_issuance);
        chain.verify_replay().unwrap();
        drop(chain);
        h1_assert_clean(dir);
    }
}

/// Run the reorg with a crash injected at step `n`; returns the step that failed.
fn h1_crash_at(shape: Shape, n: u32, tag: &str) -> (H1, Point) {
    let mut s = h1_setup(shape, tag);
    fault::arm(n, true);
    let r = s.chain.connect_block(&s.last.0, s.last.1.clone());
    let (failed, _) = fault::disarm();
    assert!(r.is_err(), "step {n} did not fail the reorg");
    (s, failed.expect("a fault fired"))
}

#[test]
fn h1_every_shape_reorgs_through_the_full_commit_sequence() {
    for shape in ALL_SHAPES {
        let mut s = h1_setup(shape, "h1_shape");
        fault::record();
        let r = s.chain.connect_block(&s.last.0, s.last.1.clone());
        let (_, points) = fault::disarm();
        assert!(
            matches!(r, Ok(ConnectOutcome::Reorganized { .. })),
            "{shape:?}: {r:?}"
        );
        assert_eq!(points, COMMIT_SEQUENCE, "{shape:?}");
        assert_eq!(s.chain.economic_tip().hash, s.b_tip.0);
        drop(s.chain);
        h1_assert_opens_on(&s.dir, s.b_tip);
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

#[test]
fn h1_crash_at_every_step_recovers_to_a_or_b_by_the_commit_point() {
    for shape in ALL_SHAPES {
        for n in 1..=COMMIT_SEQUENCE.len() as u32 {
            let (s, failed) = h1_crash_at(shape, n, "h1_crash");
            assert_eq!(failed, COMMIT_SEQUENCE[n as usize - 1]);
            let H1 {
                dir,
                chain,
                a_tip,
                b_tip,
                ..
            } = s;
            drop(chain); // the crash: no further writes
            // Before the commit point the live files are A; after it, B.
            let expected = if failed.committed() { b_tip } else { a_tip };
            h1_assert_opens_on(&dir, expected);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

#[test]
fn h1_crash_during_recovery_is_idempotent() {
    for n in 1..=COMMIT_SEQUENCE.len() as u32 {
        if !COMMIT_SEQUENCE[n as usize - 1].committed() {
            continue;
        }
        // How many steps does a clean recovery from this crash take?
        let (s, _) = h1_crash_at(Shape::Taller, n, "h1_rec_probe");
        drop(s.chain);
        fault::record();
        EconomicChain::open(config(), &s.dir).unwrap();
        let (_, steps) = fault::disarm();
        let _ = std::fs::remove_dir_all(&s.dir);
        for m in 1..=steps.len() as u32 {
            let (s, _) = h1_crash_at(Shape::Taller, n, "h1_rec");
            drop(s.chain);
            fault::arm(m, true);
            let r = EconomicChain::open(config(), &s.dir);
            let (failed, _) = fault::disarm();
            assert!(failed.is_some() && r.is_err(), "crash {n}, recovery step {m}");
            drop(r);
            h1_assert_opens_on(&s.dir, s.b_tip);
            let _ = std::fs::remove_dir_all(&s.dir);
        }
    }
}

#[test]
fn h1_caught_error_after_the_commit_point_blocks_writes_until_restart() {
    let mut s = h1_setup(Shape::Taller, "h1_caught_post");
    // Fail only the economic install (InstallEconRename is step 12).
    fault::arm(12, false);
    let r = s.chain.connect_block(&s.last.0, s.last.1.clone());
    let (failed, _) = fault::disarm();
    assert_eq!(failed, Some(Point::InstallEconRename));
    assert!(matches!(r, Err(ChainIntegrationError::ReorgCommit(_))));
    assert!(ndir(&s.dir).join(MARKER_FILE).exists());
    // No rollback, and no further writes: memory still describes A.
    assert_eq!(s.chain.economic_tip().hash, s.a_tip.0);
    let mut extra = Miner::new();
    let (h, b, _) = extra.next(7);
    assert!(matches!(
        s.chain.connect_block(&h, b),
        Err(ChainIntegrationError::ReorgCommit(_))
    ));
    drop(s.chain);
    h1_assert_opens_on(&s.dir, s.b_tip);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn h1_caught_error_before_the_commit_point_keeps_a_and_a_retry_succeeds() {
    let mut s = h1_setup(Shape::Taller, "h1_caught_pre");
    fault::arm(6, false); // MarkerWrite
    let r = s.chain.connect_block(&s.last.0, s.last.1.clone());
    let (failed, _) = fault::disarm();
    assert_eq!(failed, Some(Point::MarkerWrite));
    assert!(matches!(r, Err(ChainIntegrationError::ReorgCommit(_))));
    // Live A untouched, staged files discarded, and the node keeps working.
    assert_eq!(s.chain.economic_tip().hash, s.a_tip.0);
    assert_eq!(s.chain.header_tip().hash, s.a_tip.0);
    h1_assert_clean(&s.dir);
    let meta = c2_meta(&s.dir);
    assert_eq!((meta.econ_tip, meta.header_tip), (s.a_tip.0, s.a_tip.0));
    // The next delivery retries the reorg, which now commits.
    assert!(matches!(s.chain.try_advance(), Ok(Some(ConnectOutcome::Reorganized { .. }))));
    assert_eq!(s.chain.economic_tip().hash, s.b_tip.0);
    drop(s.chain);
    h1_assert_opens_on(&s.dir, s.b_tip);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn h1_marker_rename_lost_to_power_failure_stays_on_a() {
    // A crash right after the marker rename, before its directory sync, followed by
    // a power loss that drops the rename: the marker is gone, so A stands.
    let (s, failed) = h1_crash_at(Shape::Taller, 9, "h1_powerloss");
    assert_eq!(failed, Point::MarkerDirSync);
    drop(s.chain);
    std::fs::remove_file(ndir(&s.dir).join(MARKER_FILE)).unwrap();
    h1_assert_opens_on(&s.dir, s.a_tip);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn h1_one_component_installed_and_the_other_staged_finishes_b() {
    let (s, failed) = h1_crash_at(Shape::Deep, 12, "h1_half");
    assert_eq!(failed, Point::InstallEconRename);
    drop(s.chain);
    let n = ndir(&s.dir);
    assert!(!n.join(format!("{HEADERS_FILE}.next")).exists()); // headers installed
    assert!(n.join(format!("{ECON_FILE}.next")).exists()); // economics still staged
    h1_assert_opens_on(&s.dir, s.b_tip);
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn h1_both_components_installed_with_the_marker_still_present_finishes_b() {
    let (s, failed) = h1_crash_at(Shape::Shorter, 14, "h1_both");
    assert_eq!(failed, Point::MetaWrite);
    drop(s.chain);
    let n = ndir(&s.dir);
    assert!(n.join(MARKER_FILE).exists());
    assert!(!n.join(format!("{HEADERS_FILE}.next")).exists());
    assert!(!n.join(format!("{ECON_FILE}.next")).exists());
    h1_assert_opens_on(&s.dir, s.b_tip);
    let _ = std::fs::remove_dir_all(&s.dir);
}

/// Crash with the marker durable and nothing installed, tamper with one file, and
/// require startup to fail closed every time, keeping the marker.
fn h1_tampered_fails_closed(step: u32, file: &str) {
    let (s, _) = h1_crash_at(Shape::Taller, step, "h1_tamper");
    drop(s.chain);
    let path = ndir(&s.dir).join(file);
    let mut bytes = std::fs::read(&path).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    std::fs::write(&path, &bytes).unwrap();
    for _ in 0..2 {
        assert!(matches!(
            EconomicChain::open(config(), &s.dir),
            Err(ChainIntegrationError::ReorgCommit(_))
        ));
        assert!(ndir(&s.dir).join(MARKER_FILE).exists());
    }
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn h1_corrupt_marker_fails_closed() {
    h1_tampered_fails_closed(10, MARKER_FILE);
}

#[test]
fn h1_mismatched_staged_headers_fail_closed() {
    h1_tampered_fails_closed(10, &format!("{HEADERS_FILE}.next"));
}

#[test]
fn h1_mismatched_staged_economic_state_fails_closed() {
    h1_tampered_fails_closed(12, &format!("{ECON_FILE}.next"));
}

#[test]
fn h1_stale_staged_files_without_a_marker_are_discarded() {
    let dir = tmp("h1_stale");
    let mut a = Miner::new();
    let mut tip = ([0u8; 32], 0);
    {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        for (h, b, hash) in mine_n(&mut a, 2, 1, None) {
            chain.connect_block(&h, b).unwrap();
            tip = (hash, tip.1 + 1);
        }
    }
    let n = ndir(&dir);
    std::fs::write(n.join(format!("{HEADERS_FILE}.next")), b"stale").unwrap();
    std::fs::write(n.join(format!("{ECON_FILE}.next")), b"stale").unwrap();
    std::fs::write(n.join(format!("{MARKER_FILE}.tmp")), b"stale").unwrap();
    h1_assert_opens_on(&dir, tip);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn h1_invalid_candidate_never_reaches_the_commit_protocol() {
    fault::record();
    let s = c2_scenario("h1_invalid");
    let (_, points) = fault::disarm();
    // Only the startup cleanup of `open` ran: nothing was staged or committed.
    assert!(points.iter().all(|p| *p == Point::DiscardStaged), "{points:?}");
    assert!(matches!(
        s.failure,
        Err(ChainIntegrationError::ReorgFailure(ReorgError::InvalidReplacementBlock { .. }))
    ));
    assert_eq!(s.chain.block_status(&s.bh[1]), Some(HeaderBodyStatus::InvalidBody));
    h1_assert_clean(&s.dir);
    let a3 = s.before.hash;
    drop(s.chain);
    h1_assert_opens_on(&s.dir, (a3, 3));
    let _ = std::fs::remove_dir_all(&s.dir);
}

#[test]
fn h1_forward_extension_does_not_use_the_commit_protocol() {
    let dir = tmp("h1_forward");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut m = Miner::new();
    fault::record();
    let mut tip = ([0u8; 32], 0);
    for (h, b, hash) in mine_n(&mut m, 4, 1, None) {
        assert!(matches!(chain.connect_block(&h, b), Ok(ConnectOutcome::Extended { .. })));
        tip = (hash, tip.1 + 1);
    }
    let (_, points) = fault::disarm();
    assert!(points.is_empty(), "{points:?}");
    drop(chain);
    h1_assert_opens_on(&dir, tip);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- H-2: no avoidable superlinear or repeated work ----

use crate::frozen_chain::pow_count;

fn xorshift(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

/// The pre-H-2 complete-tip selection, over the same map in the same order.
fn h2_reference_best(chain: &EconomicChain) -> Option<HeaderId> {
    let mut best: Option<&HeaderNode> = None;
    for n in chain.graph.values() {
        if !chain.branch_is_complete_reference(n.hash) {
            continue;
        }
        match best {
            None => best = Some(n),
            Some(b) if n.total_work > b.total_work => best = Some(n),
            Some(_) => {}
        }
    }
    best.map(|n| n.hash)
}

/// The full ancestor timestamp walk the bounded window replaces.
fn h2_full_timestamps(chain: &EconomicChain, tip: HeaderId) -> Vec<u64> {
    let mut ts = Vec::new();
    let mut cur = tip;
    while let Some(n) = chain.graph.get(&cur) {
        ts.push(n.header.timestamp);
        if n.parent == [0u8; 32] {
            break;
        }
        cur = n.parent;
    }
    ts.reverse();
    ts
}

/// Every cached value equals what the pre-H-2 walks compute.
fn h2_assert_caches_match_reference(chain: &EconomicChain) {
    for n in chain.graph.values() {
        assert_eq!(
            n.complete,
            chain.branch_is_complete_reference(n.hash),
            "height {}",
            n.height
        );
        let full = h2_full_timestamps(chain, n.hash);
        let tail = &full[full.len().saturating_sub(MEDIAN_TIME_SPAN)..];
        assert_eq!(chain.branch_timestamps(&n.hash), tail);
    }
    assert_eq!(chain.best_complete_tip(), h2_reference_best(chain));
}

#[test]
fn h2_cached_completeness_matches_the_walk_on_random_fork_graphs() {
    for seed in 1..=8u64 {
        let dir = tmp("h2_rand");
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        let mut rng = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        let mut miners: Vec<Miner> = vec![Miner::new()];
        let mut pending: Vec<(HeaderId, BlockBody)> = Vec::new();
        let mut tag = 0u8;
        for _ in 0..70 {
            let r = xorshift(&mut rng);
            if pending.is_empty() || r % 3 != 0 {
                // A header (no body yet) on a random known block: extends the
                // committed chain, a side branch, or a nested fork.
                let i = (xorshift(&mut rng) as usize) % miners.len();
                let mut m = miners[i].clone();
                let height = m.headers.last().unwrap().height + 1;
                tag = tag.wrapping_add(1);
                let body = if xorshift(&mut rng) % 6 == 0 {
                    let mut b = overclaim_body(height);
                    if let Some(t) = b.transactions.first_mut() {
                        *t = Transaction::new_coinbase(
                            height,
                            [tag; 24],
                            vec![TxOutput {
                                amount: block_subsidy(height) + 1,
                                output_type: 0,
                                pkh: [0xC0; 32],
                            }],
                        );
                    }
                    b
                } else {
                    coinbase_body(height, tag)
                };
                let (h, hash) = m.next_with_body(&body);
                if chain.add_header(&h).is_ok() {
                    miners.push(m);
                    pending.push((hash, body));
                }
            } else {
                // A body arrives, in any order: may extend, reorg or be invalid.
                let i = (xorshift(&mut rng) as usize) % pending.len();
                let (hash, body) = pending.swap_remove(i);
                let _ = chain.add_body(hash, body);
            }
            h2_assert_caches_match_reference(&chain);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn h2_bodies_complete_descendants_and_invalidity_poisons_only_descendants() {
    let dir = tmp("h2_prop");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    for _ in 0..3 {
        let (h, b, _) = a.next(1);
        chain.connect_block(&h, b).unwrap();
    }
    // A side branch from genesis whose headers arrive first and bodies later,
    // out of order: nothing above a missing body is complete.
    let mut s = Miner::new();
    let side: Vec<(Vec<u8>, BlockBody, HeaderId)> = (0..3).map(|_| s.next(5)).collect();
    for (h, _, _) in &side {
        chain.add_header(h).unwrap();
    }
    chain.add_body(side[2].2, side[2].1.clone()).unwrap();
    chain.add_body(side[1].2, side[1].1.clone()).unwrap();
    for (_, _, hash) in &side {
        assert!(!chain.branch_is_complete(*hash));
    }
    h2_assert_caches_match_reference(&chain);
    // The missing ancestor's body completes the whole branch at once.
    chain.add_body(side[0].2, side[0].1.clone()).unwrap();
    for (_, _, hash) in &side {
        assert!(chain.branch_is_complete(*hash));
    }
    h2_assert_caches_match_reference(&chain);
    let _ = std::fs::remove_dir_all(&dir);

    // An invalid block poisons itself and its descendants only (C-2 scenario).
    let mut c = c2_scenario("h2_poison");
    assert!(c.failure.is_err());
    let s = &c.chain;
    assert!(s.branch_is_complete(c.bh[0])); // valid ancestor
    for h in &c.bh[1..] {
        assert!(!s.branch_is_complete(*h)); // invalid block and descendants
    }
    let a3 = c.before.hash;
    assert!(s.branch_is_complete(a3)); // unrelated branch
    h2_assert_caches_match_reference(&c.chain);
    // A sibling of the invalid block, below it, is complete once it has a body.
    let mut sib = c.b_after_b1.clone();
    let (h, b, hash) = sib.next(3);
    c.chain.add_header(&h).unwrap();
    c.chain.add_body(hash, b).unwrap();
    assert!(c.chain.branch_is_complete(hash));
    // A further descendant of the invalid block stays ineligible.
    let (h, b, hash) = c.b.next(2);
    c.chain.add_header(&h).unwrap();
    c.chain.add_body(hash, b).unwrap();
    assert!(!c.chain.branch_is_complete(hash));
    h2_assert_caches_match_reference(&c.chain);
    let _ = std::fs::remove_dir_all(&c.dir);
}

#[test]
fn h2_startup_graph_equals_the_reference_and_is_linear() {
    let dir = tmp("h2_open");
    let mut m = Miner::new();
    let (before_econ, before_header, before_best) = {
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        for _ in 0..6 {
            let (h, b, _) = m.next(1);
            chain.connect_block(&h, b).unwrap();
        }
        // Two headers ahead of economics, without bodies.
        for _ in 0..2 {
            let (h, _, _) = m.next(1);
            chain.add_header(&h).unwrap();
        }
        (chain.economic_tip(), chain.header_tip(), chain.best_complete_tip())
    };
    crate::econ_chain::ops::take();
    let chain = EconomicChain::open(config(), &dir).unwrap();
    let (_, work) = crate::econ_chain::ops::take();
    let frozen = chain.frozen_chain();
    // One cumulative-work lookup per header: no per-height re-summation.
    assert_eq!(work, frozen.len() as u64);
    for i in 0..frozen.len() {
        let hash = frozen.hash_at(i as u64).unwrap();
        let node = &chain.graph[&hash];
        assert_eq!(node.total_work, frozen_total_work(frozen, i));
        assert_eq!(node.complete, chain.branch_is_complete_reference(hash));
    }
    assert_eq!(chain.economic_tip(), before_econ);
    assert_eq!(chain.header_tip(), before_header);
    assert_eq!(chain.best_complete_tip(), before_best);
    h2_assert_caches_match_reference(&chain);
    chain.verify_replay().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn h2_incremental_rebuild_equals_the_full_rebuild_for_every_shape() {
    for shape in ALL_SHAPES {
        let mut s = h1_setup(shape, "h2_rebuild");
        // B's last header without its body: B is fully known but not yet chosen.
        s.chain.add_header(&s.last.0).unwrap();
        let tip = s.b_tip.0;
        pow_count::take();
        let new = s.chain.rebuild_frozen(tip).unwrap();
        let new_hashes = pow_count::take();
        let full = s.chain.rebuild_frozen_reference(tip).unwrap();
        let full_hashes = pow_count::take();
        assert_eq!(frozen_store::encode(&new), frozen_store::encode(&full), "{shape:?}");
        assert_eq!(new.block_hashes(), full.block_hashes());
        assert_eq!(new.tip(), full.tip());
        for i in 0..full.len() as u64 {
            assert_eq!(new.total_work_at(i), full.total_work_at(i));
        }
        // Only the branch above the fork is validated again.
        let fork = (0..=s.chain.frozen_chain().height())
            .take_while(|&h| new.hash_at(h) == s.chain.frozen_chain().hash_at(h))
            .last()
            .unwrap();
        assert_eq!(new_hashes, new.height() - fork, "{shape:?}");
        assert_eq!(full_hashes, new.height() + 1, "{shape:?}"); // genesis + every block
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

#[test]
fn h2_header_and_body_hash_counts() {
    let dir = tmp("h2_hashes");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut a = Miner::new();
    let (h1, b1, hash1) = a.next(1);
    // A genuinely new header: exactly one VeltrisHash (the validation itself).
    pow_count::take();
    assert_eq!(chain.add_header(&h1).unwrap(), hash1);
    assert_eq!(pow_count::take(), 1);
    // Its body is persisted under the identity already known: no hash.
    assert!(matches!(chain.add_body(hash1, b1).unwrap(), ConnectOutcome::Extended { .. }));
    assert_eq!(pow_count::take(), 0);
    // An exact duplicate, on the committed chain: no hash.
    assert!(matches!(
        chain.add_header(&h1),
        Err(ChainIntegrationError::DuplicateHeader { hash }) if hash == hash1
    ));
    assert_eq!(pow_count::take(), 0);
    // A new side-branch header: one hash; its duplicate: none.
    let mut s = Miner::new();
    let (hs, bs, hash_s) = s.next(9);
    assert_eq!(chain.add_header(&hs).unwrap(), hash_s);
    assert_eq!(pow_count::take(), 1);
    assert!(matches!(
        chain.add_header(&hs),
        Err(ChainIntegrationError::DuplicateHeader { hash }) if hash == hash_s
    ));
    assert_eq!(pow_count::take(), 0);
    chain.add_body(hash_s, bs).unwrap();
    assert_eq!(pow_count::take(), 0);
    // A new header whose proof of work fails: the one hash validation needs.
    let mut bad = CanonicalHeader::deserialize(&a.clone().next(1).0).unwrap();
    let target = decode_compact_target(bad.nbits, POW_LIMIT).unwrap();
    while hash_meets_target(&header_pow_hash(MAGIC, &bad.serialize(), &cheap()), target) {
        bad.nonce += 1;
    }
    pow_count::take();
    assert!(matches!(
        chain.add_header(&bad.serialize()),
        Err(ChainIntegrationError::InvalidHeader(_))
    ));
    assert_eq!(pow_count::take(), 1);
    // Malformed input and an unknown parent: no hash at all.
    assert!(chain.add_header(&[0u8; 10]).is_err());
    let mut orphan = bad;
    orphan.prev_hash = [0xAB; 32];
    assert!(matches!(
        chain.add_header(&orphan.serialize()),
        Err(ChainIntegrationError::UnknownParent { .. })
    ));
    assert_eq!(pow_count::take(), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn h2_reorg_hashes_only_the_branch_above_the_fork() {
    // (shape, blocks of B above the fork)
    for (shape, above_fork) in [(Shape::Shallow, 2u64), (Shape::Taller, 4), (Shape::Deep, 7)] {
        let mut s = h1_setup(shape, "h2_reorg_hashes");
        pow_count::take();
        let r = s.chain.connect_block(&s.last.0, s.last.1.clone()).unwrap();
        assert!(matches!(r, ConnectOutcome::Reorganized { .. }), "{shape:?}");
        // One hash to accept the new header, then one per branch block re-validated
        // into the target chain; the candidate bodies cost none.
        assert_eq!(pow_count::take(), 1 + above_fork, "{shape:?}");
        drop(s.chain);
        h1_assert_opens_on(&s.dir, s.b_tip);
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}

#[test]
fn h2_complete_tip_scan_is_linear_in_graph_size() {
    // A structural count over the real graph code: grow one chain of synthetic
    // nodes (bodies attached, increasing work) through `insert_node`, and at each
    // checkpoint count one complete-tip selection and one tip body arrival. Proof
    // of work is irrelevant to this bookkeeping and is covered end to end above.
    let dir = tmp("h2_scan");
    let mut chain = EconomicChain::open(config(), &dir).unwrap();
    let mut parent = chain.genesis_hash();
    let mut previous: Option<u64> = None;
    let mut height = 0u64;
    for n in [250u64, 500, 1000, 2000, 4000] {
        while height < n {
            height += 1;
            let hash = *blake3::hash(&height.to_le_bytes()).as_bytes();
            let header = CanonicalHeader {
                height,
                prev_hash: parent,
                merkle_root: [0u8; 32],
                timestamp: T0 + height,
                nbits: 0,
                nonce: height,
            };
            chain.insert_node(HeaderNode {
                header,
                hash,
                parent,
                height,
                total_work: U256::from_u64(height),
                body: Some(coinbase_body(height, 1)),
                status: HeaderBodyStatus::BodyAvailable,
                complete: false,
                side: false,
                invalid_path: false,
                body_cost: 0,
            });
            parent = hash;
        }
        crate::econ_chain::ops::take();
        assert_eq!(chain.best_complete_tip(), Some(parent));
        let (scan, _) = crate::econ_chain::ops::take();
        assert_eq!(scan, n + 1, "one step per graph node");
        // The pre-H-2 selection walked every node to genesis.
        let walk: u64 = (0..=n).map(|h| h + 1).sum();
        // A body arriving at the tip of an otherwise complete chain: one step.
        chain.graph.get_mut(&parent).unwrap().body = None;
        chain.refresh_complete(parent);
        crate::econ_chain::ops::take();
        chain.graph.get_mut(&parent).unwrap().body = Some(coinbase_body(n, 1));
        chain.refresh_complete(parent);
        let (arrival, _) = crate::econ_chain::ops::take();
        assert_eq!(arrival, 1);
        // A body arriving at the bottom of an otherwise complete chain completes
        // every descendant once: one step per node above it.
        let first = *blake3::hash(&1u64.to_le_bytes()).as_bytes();
        let saved = chain.graph.get_mut(&first).unwrap().body.take();
        chain.refresh_complete(first);
        crate::econ_chain::ops::take();
        chain.graph.get_mut(&first).unwrap().body = saved;
        chain.refresh_complete(first);
        let (cascade, _) = crate::econ_chain::ops::take();
        assert_eq!(cascade, n);
        h2_assert_complete_matches_reference(&chain);
        println!("h2 scan: n={n} cached_steps={scan} reference_walk_steps={walk} cascade={cascade}");
        if let Some(ps) = previous {
            assert_eq!(scan - 1, 2 * (ps - 1), "doubling the height doubles the scan");
        }
        previous = Some(scan);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Completeness alone (the timestamp check needs real headers).
fn h2_assert_complete_matches_reference(chain: &EconomicChain) {
    for n in chain.graph.values() {
        assert_eq!(n.complete, chain.branch_is_complete_reference(n.hash));
    }
    assert_eq!(chain.best_complete_tip(), h2_reference_best(chain));
}

#[test]
fn h2_body_arrival_work_grows_linearly_end_to_end() {
    // Real chains through `connect_block`: the structural work of one body arrival
    // (completeness propagation plus the complete-tip scan) tracks the graph size.
    let mut counts = Vec::new();
    for n in [100usize, 200, 400] {
        let dir = tmp("h2_arrival");
        let mut chain = EconomicChain::open(config(), &dir).unwrap();
        let mut m = Miner::new();
        for _ in 0..n {
            let (h, b, _) = m.next(1);
            chain.connect_block(&h, b).unwrap();
        }
        let (h, b, hash) = m.next(1);
        chain.add_header(&h).unwrap();
        crate::econ_chain::ops::take();
        chain.add_body(hash, b).unwrap();
        let (walk, _) = crate::econ_chain::ops::take();
        let graph = chain.graph.len() as u64;
        assert!(walk <= graph + 2, "n={n}: {walk} steps for {graph} nodes");
        counts.push((n, walk));
        let _ = std::fs::remove_dir_all(&dir);
    }
    println!("h2 arrival: {counts:?}");
}

#[test]
fn h2_bounded_timestamp_window_validates_identically() {
    // Header validation with the full ancestor history and with only the last
    // MEDIAN_TIME_SPAN timestamps must agree, including at the MTP and future
    // drift boundaries.
    let s = spec();
    let mut m = Miner::new();
    for _ in 0..30 {
        m.next(1);
    }
    let mut fc = FrozenChain::new(s.clone()).unwrap();
    for i in 1..m.headers.len() {
        fc.append(&m.headers[i].serialize()).unwrap();
    }
    for p in 0..m.headers.len() {
        let full: Vec<u64> = m.headers[..=p].iter().map(|h| h.timestamp).collect();
        let tail = &full[full.len().saturating_sub(MEDIAN_TIME_SPAN)..];
        let mtp = median_time_past(&full);
        let next = m.headers.get(p + 1).copied().unwrap_or(m.headers[p]);
        for ts in [mtp - 1, mtp, mtp + 1, next.timestamp, T0 + 10_000_000] {
            let mut h = next;
            h.height = p as u64 + 1;
            h.prev_hash = m.hashes[p];
            h.timestamp = ts;
            let ser = h.serialize();
            for now in [None, Some(T0 + 10_000_000 - crate::types::MAX_FUTURE_DRIFT_SECS)] {
                let judge = |ancestors: &[u64]| {
                    validate_header(&BlockValidationRequest {
                        serialized_header: &ser,
                        parent: AcceptedParent {
                            height: p as u64,
                            hash: m.hashes[p],
                        },
                        ancestor_timestamps: ancestors,
                        parent_total_work: fc.total_work_at(p as u64).unwrap(),
                        now,
                        claimed_hash: None,
                        params: s.params(),
                        pow_params: s.pow_params(),
                    })
                };
                assert_eq!(judge(&full), judge(tail));
            }
        }
    }
}

// ---- H-7: bounded side-branch retention ----

include!("econ_chain_h7_tests.rs");

// ===========================================================================
// RO1xx  CYCLE 12: A READ-ONLY OPEN CHANGES NOTHING ON DISK
// (Codex Phase C: "read-only status checks do not unexpectedly initialize or
// modify chain state")
//
// `veltris-node status` is documented and understood as a report, and it
// reached `open_within` in the ordinary read-write mode. In that mode an open
// creates the three stores when absent, INSTALLS a durable reorg marker --
// committing a reorganisation -- discards another process's staged files, and
// retires the marker. So a `status` against an interrupted node performed that
// node's recovery, and a `status` against an empty directory created a chain
// in it.
//
// Every test below fails against the cycle-11 source, where `ChainAccess` did
// not exist.
// ===========================================================================

/// A read-only open of an EMPTY directory refuses instead of creating a chain,
/// and now refuses WITHOUT CREATING THE DIRECTORY EITHER.
///
/// CYCLE 13 STRENGTHENED THIS TEST RATHER THAN ADJUSTING IT TO SUIT A CHANGE.
/// The version this replaces asserted the refusal and then checked that
/// nothing was left behind -- with an exemption permitting `dir/test`, the
/// chain directory, to exist as long as it was empty. Its own comment two
/// lines above the exemption said "creating even that is initialisation".
/// Both were true: the open DID create the directory tree, because
/// `FrozenDirLock::acquire_within` began with `create_dir_all`, and the test
/// had been written around that rather than against it.
///
/// A read-only open now tells the lock not to create anything
/// (`acquire_within_typed(.., create_dir: false)`), so the refusal happens
/// before the first write and the exemption is gone. The refusal is EARLIER
/// than it was, so it names the directory rather than the header store; RO104
/// covers the per-store message, which is still what an operator sees once the
/// directory exists.
#[test]
fn ro101_a_read_only_open_does_not_initialise_a_chain() {
    let dir = tmp("ro101");
    let before: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).collect();
    assert!(before.is_empty(), "the fixture starts empty");

    // A match rather than `expect_err`: `EconomicChain` has no `Debug`.
    let e = match EconomicChain::open_within_with_access(
        config(),
        &dir,
        Duration::ZERO,
        ChainAccess::ReadOnly,
    ) {
        Ok(_) => panic!("a read-only open of an uninitialised directory must refuse"),
        Err(e) => e,
    };
    match e {
        ChainIntegrationError::WouldModifyReadOnly(reason) => {
            assert!(
                reason.contains("does not exist"),
                "the refusal must name what would have been created, got: {reason}"
            );
            assert!(
                reason.contains("veltris-node start"),
                "and must say what to run instead, got: {reason}"
            );
        }
        other => panic!("expected WouldModifyReadOnly, got {other:?}"),
    }
    // AND NOTHING WHATEVER WAS WRITTEN -- not the chain directory, not a lock
    // file. This is the assertion the old exemption gave away.
    let after: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        after.is_empty(),
        "a refused read-only open must leave the directory exactly as it found it, got: \
         {after:?}"
    );
}

/// RO104: once the directory exists but a store does not, the refusal names
/// the STORE -- and still creates nothing.
///
/// This is the message RO101 used to assert, kept where it now belongs. It is
/// also the case Codex named: "It still checks store existence before later
/// using a header creation fallback and `EconStore::open_or_create` /
/// `BodyStore::open_or_create`. If a store disappears between those
/// operations, status can enter a creation path." The existence check below
/// still produces the operator's message; what changed is that it is no longer
/// what makes the creation unreachable -- the read-only branch now calls
/// `load_for`, `EconStore::open` and `BodyStore::open_read_only`, which cannot
/// create.
#[test]
fn ro104_a_read_only_open_of_a_directory_with_no_stores_names_the_store() {
    let dir = tmp("ro104");
    // The chain directory, as a read-write open would have made it, and empty.
    let chain_dir = dir.join("test");
    std::fs::create_dir_all(&chain_dir).unwrap();

    let e = match EconomicChain::open_within_with_access(
        config(),
        &dir,
        Duration::ZERO,
        ChainAccess::ReadOnly,
    ) {
        Ok(_) => panic!("a read-only open with no stores must refuse"),
        Err(e) => e,
    };
    match e {
        ChainIntegrationError::WouldModifyReadOnly(reason) => {
            assert!(
                reason.contains("header store"),
                "the refusal must name the store that would have been created, got: {reason}"
            );
            assert!(
                reason.contains("veltris-node start"),
                "and must say what to run instead, got: {reason}"
            );
        }
        other => panic!("expected WouldModifyReadOnly, got {other:?}"),
    }
    // NO STORE WAS CREATED. A lock file is permitted here and only here: the
    // directory already existed, so taking the lock is bookkeeping rather than
    // initialisation -- which is the line Codex drew ("lock bookkeeping and
    // query files are separate from blockchain state").
    let stores: Vec<_> = std::fs::read_dir(&chain_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.contains("lock"))
        .collect();
    assert!(
        stores.is_empty(),
        "a refused read-only open must have created no store, got: {stores:?}"
    );
}

/// THE CONTROL: a read-write open of the same empty directory DOES create the
/// chain. Without this, ro101 would pass if the read-only mode simply never
/// worked.
#[test]
fn ro102_the_control_a_read_write_open_still_initialises() {
    let dir = tmp("ro102");
    let chain = EconomicChain::open(config(), &dir).unwrap();
    assert_eq!(chain.economic_tip().height, 0);
    drop(chain);
    assert!(
        dir.join("test").join(HEADERS_FILE).exists(),
        "the read-write open must have created the header store"
    );
    // And now a READ-ONLY open of the same, initialised, directory succeeds.
    let ro = EconomicChain::open_within_with_access(
        config(),
        &dir,
        Duration::ZERO,
        ChainAccess::ReadOnly,
    )
    .expect("a read-only open of an initialised directory must succeed");
    assert_eq!(ro.economic_tip().height, 0);
}

/// A read-only open REFUSES a directory holding an uninstalled reorg marker,
/// and LEAVES THE MARKER THERE.
///
/// This is the sharpest half of the finding: installing a marker commits a
/// chain reorganisation. A reporting command that did that was making a
/// consensus decision on the operator's behalf, silently, as a side effect of
/// being asked for the height.
#[test]
fn ro103_a_read_only_open_neither_installs_nor_discards_a_reorg_marker() {
    let dir = tmp("ro103");
    // A real initialised chain first, so the stores exist and the ONLY thing
    // the read-only open can object to is the marker.
    let chain = EconomicChain::open(config(), &dir).unwrap();
    drop(chain);
    let cdir = dir.join("test");

    // A marker file, as an interrupted reorg leaves. Its CONTENTS do not
    // matter here: the point is that a read-only open must not act on one at
    // all, and must refuse before it can decide whether it is valid.
    let marker = cdir.join("econ-reorg.txn");
    std::fs::write(&marker, b"an interrupted reorganisation").unwrap();
    // A staged file too, which the read-write path would DISCARD.
    let staged = cdir.join(format!("{HEADERS_FILE}.next"));
    std::fs::write(&staged, b"staged bytes from another process").unwrap();

    let e = match EconomicChain::open_within_with_access(
        config(),
        &dir,
        Duration::ZERO,
        ChainAccess::ReadOnly,
    ) {
        Ok(_) => panic!("a read-only open must refuse a directory with a pending marker"),
        Err(e) => e,
    };
    let reason = match e {
        ChainIntegrationError::WouldModifyReadOnly(r) => r,
        // A corrupt marker may be reported as a read failure instead, which
        // is also a refusal and also leaves the files alone; the assertions
        // below are what this test is about.
        other => format!("{other:?}"),
    };
    assert!(
        !reason.is_empty(),
        "a refusal must carry a reason the operator can act on"
    );

    // NEITHER FILE WAS TOUCHED.
    assert_eq!(
        std::fs::read(&marker).unwrap(),
        b"an interrupted reorganisation",
        "the marker must still be there: installing or removing it is the writer's job"
    );
    assert_eq!(
        std::fs::read(&staged).unwrap(),
        b"staged bytes from another process",
        "a read-only open must not discard another process's staged files"
    );
}

// ===========================================================================
// CYCLE 13 — read-only status: open-existing only, and lock failures that say
// what they are
// ===========================================================================

/// RO105: a read-only open does not RECOVER a torn body store, and a
/// read-write open still does.
///
/// FOUND IN CYCLE 13, not in the Codex list -- though the directive names it:
/// "status does not create, RECOVER, modify or delete blockchain state".
/// `BodyStore::open` is not a read. On a store whose last append was
/// interrupted it truncates the torn tail and `fsync`s. So making the
/// read-only path use "open existing" rather than "open or create" would have
/// swapped one write for another, and the audit would have recorded the fix.
/// `BodyStore::open_read_only` scans without truncating; the committed bodies
/// are what it reports and the file is left for the node to tidy.
#[test]
fn ro105_a_read_only_open_does_not_recover_a_torn_body_store() {
    use crate::body_store::{BodyStore, BodyStoreConfig};

    let make = |tag: &str| -> (std::path::PathBuf, BodyStoreConfig) {
        let d = tmp(tag);
        let p = d.join("bodies.vbod");
        let cfg = BodyStoreConfig {
            path: p.clone(),
            network_magic: MAGIC,
            pow_params: cheap(),
        };
        BodyStore::create(cfg.clone()).unwrap();
        // A torn tail: a partial record appended after the last good one.
        let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
        use std::io::Write;
        f.write_all(&[0xAB; 11]).unwrap();
        f.sync_all().unwrap();
        drop(f);
        (p, cfg)
    };

    // READ-ONLY: the bytes are untouched.
    let (p, cfg) = make("ro105_ro");
    let before = std::fs::read(&p).unwrap();
    let ro = BodyStore::open_read_only(cfg).unwrap();
    drop(ro);
    assert_eq!(
        std::fs::read(&p).unwrap(),
        before,
        "a read-only open must leave a torn body store byte-identical -- truncating it is \
         the writer's recovery, and a report must not perform it"
    );

    // THE CONTROL: the read-write open still recovers, so RO105 is measuring a
    // difference between the two and not a store that was never torn.
    let (p2, cfg2) = make("ro105_rw");
    let before2 = std::fs::read(&p2).unwrap();
    let rw = BodyStore::open(cfg2).unwrap();
    drop(rw);
    let after2 = std::fs::read(&p2).unwrap();
    assert!(
        after2.len() < before2.len(),
        "the read-write open must still truncate the torn tail, or this test establishes \
         nothing about the read-only one ({} -> {} bytes)",
        before2.len(),
        after2.len()
    );
}

/// RO106: a chain lock that could not be ATTEMPTED is not reported as
/// contention.
///
/// Codex Cycle 12: "The same function maps every chain-lock acquisition error
/// to `LockContention`, so genuine chain I/O failures can still get contention
/// messaging." The operator consequence was a sentence that cannot help -- "another
/// frozen node is using this directory; stop it first" -- for a condition no
/// amount of stopping nodes will change. It is cycle 10's LR103 one layer down.
#[test]
fn ro106_a_lock_that_cannot_be_taken_is_not_called_contention() {
    let dir = tmp("ro106");
    let chain_dir = dir.join("test");
    std::fs::create_dir_all(&chain_dir).unwrap();
    // A DIRECTORY WHERE THE LOCK FILE GOES. The lock cannot be opened as a
    // file, which is an I/O failure and not another process.
    std::fs::create_dir(chain_dir.join(crate::frozen_runtime::LOCK_FILE)).unwrap();

    let e = match EconomicChain::open_within_with_access(
        config(),
        &dir,
        Duration::ZERO,
        ChainAccess::ReadOnly,
    ) {
        Ok(_) => panic!("a lock that cannot be opened must refuse"),
        Err(e) => e,
    };
    match e {
        ChainIntegrationError::ChainLockUnavailable(reason) => {
            assert!(
                !reason.contains("stop it first"),
                "a lock that could not be attempted must not tell the operator to stop a \
                 node: {reason}"
            );
            assert!(
                !reason.contains("another frozen node"),
                "nor claim another node has it: {reason}"
            );
        }
        ChainIntegrationError::LockContention(reason) => panic!(
            "AN I/O FAILURE WAS CLASSIFIED AS CONTENTION, which is the defect: {reason}"
        ),
        other => panic!("expected ChainLockUnavailable, got {other:?}"),
    }
}

/// RO107: THE CONTROL for RO106. A lock another process really holds is still
/// `LockContention`, with the wording the lock-race suite asserts.
///
/// Without this, RO106 would pass if contention had simply stopped being
/// detected -- and contention is the one case callers are allowed to read as
/// evidence that a node is running (`NodeError::is_lock_contention`), so losing
/// it would be worse than the defect.
#[test]
fn ro107_the_control_real_contention_is_still_contention() {
    let dir = tmp("ro107");
    // An initialised chain, then a held lock.
    drop(EconomicChain::open(config(), &dir).unwrap());
    let held = crate::frozen_runtime::FrozenDirLock::acquire(&dir.join("test")).unwrap();

    let e = match EconomicChain::open_within_with_access(
        config(),
        &dir,
        Duration::ZERO,
        ChainAccess::ReadOnly,
    ) {
        Ok(_) => panic!("a held lock must refuse"),
        Err(e) => e,
    };
    match e {
        ChainIntegrationError::LockContention(reason) => {
            assert!(
                reason.contains("another frozen node is using"),
                "the contention wording is asserted by the lock-race suite (LR206, LR209) \
                 and must not drift: {reason}"
            );
            assert!(reason.contains("stop it first"), "{reason}");
        }
        other => panic!("expected LockContention, got {other:?}"),
    }
    drop(held);
}

// ---------------------------------------------------------------------------
// CYCLE 14 — the Codex Cycle 13 HOLD on directory creation under a race
// ---------------------------------------------------------------------------

/// RO108: the directory disappearing between the precheck and the lock does
/// not bring it back.
///
/// THE FINDING, EXACTLY. `acquire_within_typed(dir, _, create_dir = false)`
/// refuses a missing directory, and then called `ProcessLock::acquire`, whose
/// first statement is `create_dir_all(parent)` -- unconditionally. So a
/// read-only command that checked the directory exists, and then raced with
/// something removing it, RECREATED it. Codex: *"Use an open-existing lock
/// path that cannot create a directory after the precheck. The two smoke tests
/// did not exercise concurrent disappearance."*
///
/// The window is driven deterministically through a test hook rather than by
/// racing threads, because a race a test can only sometimes reproduce is one
/// that comes back.
#[test]
fn ro108_a_directory_that_vanishes_after_the_precheck_is_not_recreated() {
    let home = tmp("ro108");
    let dir = home.join("data");
    std::fs::create_dir_all(&dir).unwrap();

    // Disappear in the window: after the precheck, before the acquire.
    let victim = dir.clone();
    crate::frozen_runtime::AFTER_DIR_PRECHECK.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            std::fs::remove_dir_all(&victim).expect("the test must be able to remove it");
        }));
    });

    let outcome = crate::frozen_runtime::FrozenDirLock::acquire_within_typed(
        &dir,
        std::time::Duration::from_millis(0),
        false,
    );

    // IT MUST NOT BE THERE. This is the whole assertion: the previous code
    // left a directory behind, created by a command that may not write.
    assert!(
        !dir.exists(),
        "a read-only lock attempt must not recreate a data directory that vanished; \
         {} is back",
        dir.display()
    );
    match outcome {
        Err(crate::frozen_runtime::DirLockFailure::MissingDirectory(why)) => {
            assert!(
                why.contains("not there any more") || why.contains("disappeared"),
                "the refusal must say the directory went away, got: {why}"
            );
        }
        Err(other) => panic!(
            "a vanished directory must be reported as missing, not as {other:?} -- \
             reporting contention here would tell an operator to stop a node that is \
             not running"
        ),
        Ok(_) => panic!("the lock must not be taken in a directory that does not exist"),
    }
}

/// RO109: THE NEGATIVE TWIN. The creating path still creates, and the old
/// entry point still recreates a vanished parent — which is what RO108 is
/// about.
///
/// Without this, RO108 would also pass if locking had simply stopped working.
#[test]
fn ro109_the_control_the_creating_lock_path_still_creates() {
    let home = tmp("ro109");

    // 1. THE OLD BEHAVIOUR, MEASURED. `ProcessLock::acquire` on a lock file
    // whose directory does not exist creates the directory. This is the call
    // the read-only path used to make.
    let gone = home.join("recreated-by-the-old-path");
    assert!(!gone.exists());
    let lock = crate::proc_lock::ProcessLock::acquire(&gone.join("chain.lock"))
        .expect("the creating entry point must succeed");
    assert!(
        gone.is_dir(),
        "CONTROL: `ProcessLock::acquire` creates the parent directory -- this is the \
         behaviour a read-only command must not reach"
    );
    drop(lock);

    // 2. AND THE NON-CREATING ONE DOES NOT.
    let absent = home.join("never-created");
    let r = crate::proc_lock::ProcessLock::acquire_in_existing_dir(&absent.join("chain.lock"));
    assert!(
        r.is_err(),
        "the non-creating entry point must refuse a missing directory"
    );
    assert!(
        !absent.exists(),
        "and it must not have created anything: {} exists",
        absent.display()
    );

    // 3. A LOCK IN AN EXISTING DIRECTORY STILL WORKS, so the non-creating path
    // is not simply broken.
    let real = home.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let held = crate::proc_lock::ProcessLock::acquire_in_existing_dir(&real.join("chain.lock"))
        .expect("an existing directory must still be lockable");
    drop(held);
}
