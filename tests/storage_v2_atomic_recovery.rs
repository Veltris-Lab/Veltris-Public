//! Phase 82B — storage-v2 atomic commit and recovery semantics.
//!
//! The gap Phase 82A left open: v2 appended the block record and *then* moved
//! the commit marker. If the marker write failed, the running node correctly
//! showed nothing — but the record bytes were still on disk, and because
//! recovery scanned every well-formed record and re-derived the tip by fork
//! choice, a restart could adopt the block. "Submission failed" and "block
//! active after restart" could both be true.
//!
//! Phase 82B makes the commit marker authoritative. `metadata.json`'s
//! `blocks_dat_verified_len` is the length `blocks.dat` had at the last
//! successful commit; anything past it is an uncommitted tail and is discarded
//! on open. No format change — the field already existed and already carried
//! exactly this value.
//!
//! The invariant under test:
//!
//! > **A block is active after restart only if its commit completed.**
//!
//! Fault injection is deterministic and filesystem-based, with no timing and no
//! threads. A directory is placed at `metadata.json.tmp` so `commit_tip`'s
//! temp+rename cannot succeed while the preceding append still does — which is
//! precisely crash point 5/6 of the Task 2 matrix.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::{Chain, StorageFormat};
use veltris::network::Network;
use veltris::storage_v2::{BLOCKS_DAT, METADATA_JSON, StorageV2};
use veltris::types::{Block, Tx};
use veltris::wallet::Wallet;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vltr_p82b_{tag}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open_v2(dir: &Path) -> Chain {
    Chain::load_on_network_with_format(dir, Network::Devnet, StorageFormat::V2).unwrap()
}

fn mine_on(chain: &Chain, miner: &Wallet, txs: Vec<Tx>) -> Block {
    let height = chain.tip().height + 1;
    let mut all = vec![Tx::coinbase(miner.address(), height, 0)];
    all.extend(txs);
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        all,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

/// Crash point 5/6: the record append succeeds, the tip commit cannot.
fn block_tip_commit(dir: &Path) {
    let target = dir.join(format!("{METADATA_JSON}.tmp"));
    let _ = std::fs::remove_file(&target);
    std::fs::create_dir_all(&target).unwrap();
}

fn unblock_tip_commit(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir.join(format!("{METADATA_JSON}.tmp")));
}

fn blocks_dat_len(dir: &Path) -> u64 {
    std::fs::metadata(dir.join(BLOCKS_DAT))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// A funded v2 chain plus a valid next block.
fn scenario(dir: &Path) -> (Chain, Wallet, Block) {
    let mut chain = open_v2(dir);
    let miner = Wallet::generate();
    let funding = mine_on(&chain, &miner, vec![]);
    chain.add_block(funding).unwrap();
    let next = mine_on(&chain, &miner, vec![]);
    (chain, miner, next)
}

// ---------------------------------------------------------------------------
// The central guarantee
// ---------------------------------------------------------------------------

/// Append succeeds, commit marker fails: the candidate must not be active now
/// **or after restart**, and the bytes must not survive as an adoptable tail.
#[test]
fn appended_but_uncommitted_block_is_not_adopted_after_restart() {
    let dir = temp_dir("uncommitted");
    let (mut chain, _miner, next) = scenario(&dir);

    let committed_tip = chain.tip().hash.clone();
    let committed_height = chain.height();
    let committed_supply = chain.total_supply();
    let committed_work = chain.total_work();
    let len_before = blocks_dat_len(&dir);

    block_tip_commit(&dir);
    chain
        .add_block(next.clone())
        .expect_err("the tip commit must fail");

    // Running node: unchanged (the Phase 82A guarantee).
    assert_eq!(chain.height(), committed_height);
    assert_eq!(chain.tip().hash, committed_tip);
    assert!(!chain.has_block(&next.hash));

    // The record really was appended — this is the situation under test.
    assert!(
        blocks_dat_len(&dir) > len_before,
        "the scenario requires the append to have succeeded"
    );
    drop(chain);

    // Restart: the uncommitted tail must be discarded, not adopted.
    unblock_tip_commit(&dir);
    let restarted = open_v2(&dir);
    assert_eq!(
        restarted.tip().hash,
        committed_tip,
        "restart adopted a block whose commit never completed"
    );
    assert_eq!(restarted.height(), committed_height);
    assert_eq!(restarted.total_supply(), committed_supply);
    assert_eq!(restarted.total_work(), committed_work);
    assert!(!restarted.has_block(&next.hash));
    assert_eq!(
        blocks_dat_len(&dir),
        len_before,
        "the uncommitted tail must be trimmed back to the committed length"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A successful commit must survive restart — the fix must not cost durability.
#[test]
fn committed_block_survives_restart() {
    let dir = temp_dir("committed");
    let (mut chain, _miner, next) = scenario(&dir);
    chain.add_block(next.clone()).expect("commit must succeed");
    let (h, tip, supply) = (
        chain.height(),
        chain.tip().hash.clone(),
        chain.total_supply(),
    );
    drop(chain);

    let restarted = open_v2(&dir);
    assert_eq!(restarted.tip().hash, tip);
    assert_eq!(restarted.height(), h);
    assert_eq!(restarted.total_supply(), supply);
    assert!(restarted.has_block(&next.hash));

    let _ = std::fs::remove_dir_all(&dir);
}

/// Restarting repeatedly over the same store must converge on the same answer.
#[test]
fn recovery_is_deterministic_across_repeated_restarts() {
    let dir = temp_dir("repeat");
    let (mut chain, _miner, next) = scenario(&dir);
    let committed_tip = chain.tip().hash.clone();

    block_tip_commit(&dir);
    chain.add_block(next).expect_err("must fail");
    drop(chain);
    unblock_tip_commit(&dir);

    let mut seen = Vec::new();
    for _ in 0..5 {
        let c = open_v2(&dir);
        seen.push((c.height(), c.tip().hash.clone(), blocks_dat_len(&dir)));
    }
    assert!(
        seen.windows(2).all(|w| w[0] == w[1]),
        "recovery drifted across restarts: {seen:?}"
    );
    assert_eq!(seen[0].1, committed_tip);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// Side blocks and reorgs
// ---------------------------------------------------------------------------

/// A side block is committed explicitly (watermark advanced, tip unchanged), so
/// the documented "branches survive a restart" behavior is preserved.
///
/// The active chain is deliberately two blocks deep against a one-block rival:
/// on an exact work tie the running node keeps its chain (strictly-greater-work
/// wins) while restart fork choice tie-breaks by hash, so an equal-work rival
/// would make this test measure that pre-existing asymmetry instead of the
/// side-block durability it is about.
#[test]
fn a_stored_side_block_survives_restart_without_moving_the_tip() {
    let dir = temp_dir("side");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();

    let first = mine_on(&chain, &miner, vec![]);
    chain.add_block(first.clone()).unwrap();
    let second = mine_on(&chain, &miner, vec![]);
    chain.add_block(second).unwrap();
    let active_tip = chain.tip().hash.clone();
    let active_height = chain.height();

    // A competing block at height 1 — strictly less work than the active chain.
    let rival = Block::mine_with_pow(
        1,
        chain.blocks()[0].hash.clone(),
        vec![Tx::coinbase(Wallet::generate().address(), 1, 0)],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    );
    if rival.hash == first.hash {
        let _ = std::fs::remove_dir_all(&dir);
        return; // astronomically unlikely; nothing to test
    }
    chain
        .submit_block(rival.clone())
        .expect("side block stored");
    assert_eq!(
        chain.tip().hash,
        active_tip,
        "a side block must not move the tip"
    );
    drop(chain);

    let restarted = open_v2(&dir);
    assert_eq!(
        restarted.tip().hash,
        active_tip,
        "tip unchanged after restart"
    );
    assert_eq!(restarted.height(), active_height);
    assert!(
        StorageV2::open(&dir, Network::Devnet)
            .unwrap()
            .store
            .has_block(&rival.hash),
        "the committed side record must survive the restart"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A side block whose commit fails must not survive as an adoptable tail.
#[test]
fn a_side_block_whose_commit_fails_is_not_retained() {
    let dir = temp_dir("sidefail");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    let first = mine_on(&chain, &miner, vec![]);
    chain.add_block(first.clone()).unwrap();
    let active_tip = chain.tip().hash.clone();
    let len_before = blocks_dat_len(&dir);

    let rival = Block::mine_with_pow(
        1,
        chain.blocks()[0].hash.clone(),
        vec![Tx::coinbase(Wallet::generate().address(), 1, 0)],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    );
    if rival.hash == first.hash {
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    block_tip_commit(&dir);
    let _ = chain.submit_block(rival.clone());
    assert_eq!(chain.tip().hash, active_tip, "tip must not move");
    drop(chain);

    unblock_tip_commit(&dir);
    let restarted = open_v2(&dir);
    assert_eq!(restarted.tip().hash, active_tip);
    assert_eq!(
        blocks_dat_len(&dir),
        len_before,
        "an uncommitted side record must be trimmed"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A reorg whose commit fails must leave the original committed chain active,
/// both immediately and after restart.
#[test]
fn a_reorg_whose_commit_fails_does_not_activate_after_restart() {
    let dir = temp_dir("reorg");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..2 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }
    let original_tip = chain.tip().hash.clone();
    let original_height = chain.height();

    // Heavier competing branch built independently.
    let alt_dir = temp_dir("reorg_alt");
    let mut alt = open_v2(&alt_dir);
    let alt_miner = Wallet::generate();
    for _ in 0..3 {
        let b = mine_on(&alt, &alt_miner, vec![]);
        alt.add_block(b).unwrap();
    }
    let branch = alt.blocks_from(1, usize::MAX);
    drop(alt);

    block_tip_commit(&dir);
    for b in branch {
        let _ = chain.submit_block(b);
    }
    assert_eq!(
        chain.tip().hash,
        original_tip,
        "reorg must not have taken effect"
    );
    drop(chain);

    unblock_tip_commit(&dir);
    let restarted = open_v2(&dir);
    assert_eq!(
        restarted.tip().hash,
        original_tip,
        "restart activated a reorg whose commit failed"
    );
    assert_eq!(restarted.height(), original_height);

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&alt_dir);
}

// ---------------------------------------------------------------------------
// Existing-store compatibility (Task 5)
// ---------------------------------------------------------------------------

/// Stores in every ordinary shape must still open, and must open to the same
/// tip they had before this phase.
#[test]
fn ordinary_stores_still_open_unchanged() {
    // Genesis-only.
    let g = temp_dir("genesis_only");
    let c = open_v2(&g);
    assert_eq!(c.height(), 0);
    drop(c);
    assert_eq!(open_v2(&g).height(), 0, "genesis-only store reopens");
    let _ = std::fs::remove_dir_all(&g);

    // Several committed blocks.
    let d = temp_dir("normal");
    let mut chain = open_v2(&d);
    let miner = Wallet::generate();
    for _ in 0..4 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }
    let (h, tip) = (chain.height(), chain.tip().hash.clone());
    drop(chain);
    let reopened = open_v2(&d);
    assert_eq!(reopened.height(), h);
    assert_eq!(reopened.tip().hash, tip);
    let _ = std::fs::remove_dir_all(&d);
}

/// A legacy store with no usable metadata has no watermark. Recovery must fall
/// back to the historical record-authoritative behavior rather than deleting
/// data it cannot prove is uncommitted.
#[test]
fn a_store_without_usable_metadata_keeps_every_record() {
    let dir = temp_dir("nometa");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..3 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }
    let (h, tip) = (chain.height(), chain.tip().hash.clone());
    let len = blocks_dat_len(&dir);
    drop(chain);

    // Remove metadata entirely: no watermark is available.
    std::fs::remove_file(dir.join(METADATA_JSON)).unwrap();
    let recovered = open_v2(&dir);
    assert_eq!(recovered.height(), h, "tip re-derived by fork choice");
    assert_eq!(recovered.tip().hash, tip);
    assert_eq!(
        blocks_dat_len(&dir),
        len,
        "without a watermark nothing may be discarded"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Corrupt metadata is also "no usable watermark" — and must not be treated as
/// a watermark of zero, which would discard the whole store.
#[test]
fn corrupt_metadata_never_discards_the_store() {
    let dir = temp_dir("badmeta");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..2 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }
    let (h, len) = (chain.height(), blocks_dat_len(&dir));
    drop(chain);

    std::fs::write(dir.join(METADATA_JSON), "{ not valid json").unwrap();
    let recovered = open_v2(&dir);
    assert_eq!(recovered.height(), h);
    assert_eq!(
        blocks_dat_len(&dir),
        len,
        "no committed data may be discarded"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A torn final record (crash point 2/3: partial append) must recover without
/// panicking and without losing committed blocks.
#[test]
fn a_torn_final_record_recovers_without_losing_committed_blocks() {
    let dir = temp_dir("torn");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..3 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }
    let (h, tip) = (chain.height(), chain.tip().hash.clone());
    drop(chain);

    // Append a partial record: bytes that can never form a whole record.
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join(BLOCKS_DAT))
            .unwrap();
        f.write_all(b"VBLK\x02\x00partial-tail").unwrap();
    }

    let recovered = open_v2(&dir);
    assert_eq!(recovered.height(), h, "committed blocks must survive");
    assert_eq!(recovered.tip().hash, tip);

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// fatal_persist (Task 7)
// ---------------------------------------------------------------------------

/// With the Phase 57 policy enabled, a failed v2 tip commit halts the process
/// with EX_SOFTWARE, having exposed nothing — and the restart must return to
/// the prior committed tip rather than adopting the appended record.
#[test]
fn fatal_persist_on_v2_halts_and_restart_keeps_the_committed_tip() {
    const CHILD_ENV: &str = "VLTR_P82B_FATAL_CHILD";

    if let Ok(dir) = std::env::var(CHILD_ENV) {
        let dir = PathBuf::from(dir);
        let (mut chain, _miner, next) = scenario(&dir);
        std::fs::write(
            dir.join("observed.txt"),
            format!("{}|{}", chain.height(), chain.tip().hash),
        )
        .unwrap();
        block_tip_commit(&dir);
        chain.set_persist_fatal(true);
        let _ = chain.add_block(next);
        std::process::exit(1); // guard did not fire
    }

    let dir = temp_dir("fatal");
    let exe = std::env::current_exe().expect("test binary path");
    let out = std::process::Command::new(exe)
        .args([
            "--exact",
            "fatal_persist_on_v2_halts_and_restart_keeps_the_committed_tip",
        ])
        .env(CHILD_ENV, &dir)
        .output()
        .expect("spawn child");

    assert_eq!(
        out.status.code(),
        Some(70),
        "fatal_persist must halt with EX_SOFTWARE; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let observed = std::fs::read_to_string(dir.join("observed.txt")).expect("child observations");
    let parts: Vec<&str> = observed.split('|').collect();

    unblock_tip_commit(&dir);
    let restarted = open_v2(&dir);
    assert_eq!(
        restarted.height().to_string(),
        parts[0],
        "height after restart"
    );
    assert_eq!(restarted.tip().hash, parts[1], "tip after restart");

    // An expected incomplete commit is recovery, not corruption.
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.to_lowercase().contains("storage corruption"),
        "an incomplete commit must not be reported as corruption: {stderr}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
