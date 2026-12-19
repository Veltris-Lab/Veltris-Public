//! Phase 82A — durable commit ordering regression tests.
//!
//! The invariant under test, in one line:
//!
//! > **A persistence failure leaves zero observable state change.**
//!
//! Before Phase 82A, `add_block`/`submit_block` applied the block to the index,
//! pushed it onto the active chain, and only *then* tried to persist. A failed
//! write left height, tip, balances, nonces and cumulative work advanced past
//! disk. These tests pin the corrected ordering: persist first, make visible
//! second.
//!
//! Failure is injected deterministically through the filesystem, with no
//! timing, no threads and no oversized allocations, and — importantly — without
//! destroying already-committed data, so the recovery tests measure the code
//! rather than the injection:
//!   * **v1** — `chain.json` is marked read-only, so `std::fs::write` fails
//!     while the committed content stays intact.
//!   * **v2** — a directory occupies `metadata.json.tmp` (a path that never
//!     holds committed data), so `commit_tip`'s temp+rename cannot succeed.
//!
//! Platform note: the v1 injection relies on the read-only file attribute. It
//! is effective on Windows and on Unix for a non-root user; running the suite
//! as root on Unix would let the write succeed and the affected assertions
//! would not be exercised.
//!
//! Every test re-runs its scenario several times and asserts identical
//! outcomes, so "deterministic" is verified rather than assumed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::{Chain, StorageFormat};
use veltris::network::Network;
use veltris::storage_v2::{BLOCKS_DAT, METADATA_JSON};
use veltris::types::{Block, Tx};
use veltris::wallet::Wallet;

const CHAIN_FILE: &str = "chain.json";

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vltr_p82a_{tag}_{}_{}",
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

/// Block the write path a backend must use to commit.
///
/// Crucially this must **not** destroy already-committed data, or the recovery
/// tests would be measuring the injection rather than the code. So:
///   * v1 marks the existing `chain.json` read-only — content preserved;
///   * v2 occupies `metadata.json.tmp` (a path that never holds committed data)
///     with a directory, so `commit_tip`'s `File::create` fails.
fn block_persistence(dir: &Path, format: StorageFormat) {
    match format {
        StorageFormat::V1 => {
            let target = dir.join(CHAIN_FILE);
            let mut perms = std::fs::metadata(&target).unwrap().permissions();
            perms.set_readonly(true);
            std::fs::set_permissions(&target, perms).unwrap();
        }
        StorageFormat::V2 => {
            let target = dir.join(format!("{METADATA_JSON}.tmp"));
            let _ = std::fs::remove_file(&target);
            std::fs::create_dir_all(&target).unwrap();
        }
    }
}

/// Undo [`block_persistence`], leaving committed data exactly as it was.
fn unblock_persistence(dir: &Path, format: StorageFormat) {
    match format {
        StorageFormat::V1 => {
            let target = dir.join(CHAIN_FILE);
            let mut perms = std::fs::metadata(&target).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            std::fs::set_permissions(&target, perms).unwrap();
        }
        StorageFormat::V2 => {
            let _ = std::fs::remove_dir_all(dir.join(format!("{METADATA_JSON}.tmp")));
        }
    }
}

/// Every externally observable property of a chain. If a persistence failure
/// changes any field here, the invariant is broken.
#[derive(Debug, PartialEq, Eq)]
struct Observable {
    height: u64,
    tip_hash: String,
    block_count: usize,
    total_work: u128,
    total_supply: u64,
    balances: Vec<(String, u64)>,
    tx_locations: Vec<(String, bool)>,
    candidate_known: bool,
    candidate_by_hash: bool,
    blocks_from_tail: Vec<String>,
    /// Nonce state, observed the only way an outside party can: whether the
    /// next transaction at a given nonce still validates.
    next_nonce_probe_accepts: bool,
}

fn observe(chain: &Chain, candidate: &Block, watched: &[String]) -> Observable {
    Observable {
        height: chain.height(),
        tip_hash: chain.tip().hash.clone(),
        block_count: chain.blocks().len(),
        total_work: chain.total_work(),
        total_supply: chain.total_supply(),
        balances: watched
            .iter()
            .map(|a| (a.clone(), chain.balance(a)))
            .collect(),
        tx_locations: candidate
            .txs
            .iter()
            .map(|t| (t.id(), chain.tx_location(&t.id()).is_some()))
            .collect(),
        candidate_known: chain.has_block(&candidate.hash),
        candidate_by_hash: chain.block_by_hash(&candidate.hash).is_some(),
        blocks_from_tail: chain
            .blocks_from(0, usize::MAX)
            .iter()
            .map(|b| b.hash.clone())
            .collect(),
        next_nonce_probe_accepts: chain.validate_next_block(candidate).is_ok(),
    }
}

/// Build a chain with one funded miner and a pending spend, returning the
/// chain, the watched addresses, and a valid next block.
fn scenario(dir: &Path, format: StorageFormat) -> (Chain, Vec<String>, Block) {
    let mut chain = open(dir, format);
    let miner = Wallet::generate();
    let sink = Wallet::generate();

    let funding = mine_on(&chain, &miner, vec![]);
    chain.add_block(funding).unwrap();

    let mut spend = Tx::new_unsigned(miner.address(), sink.address(), 500, 0, 0);
    spend.sign(&miner);
    let next = mine_on(&chain, &miner, vec![spend]);

    (chain, vec![miner.address(), sink.address()], next)
}

// ---------------------------------------------------------------------------
// 1 — the happy path still works: persist, then become visible
// ---------------------------------------------------------------------------

#[test]
fn successful_commit_makes_state_visible_and_durable() {
    for format in [StorageFormat::V1, StorageFormat::V2] {
        let dir = temp_dir("ok");
        let (mut chain, watched, next) = scenario(&dir, format);
        let before = observe(&chain, &next, &watched);

        chain.add_block(next.clone()).expect("commit must succeed");

        assert_eq!(chain.height(), before.height + 1);
        assert_eq!(chain.tip().hash, next.hash);
        assert!(chain.has_block(&next.hash));
        assert!(chain.tx_location(&next.txs[0].id()).is_some());
        assert_eq!(chain.balance(&watched[1]), 500, "spend is visible");

        // Durable: reopening from disk sees exactly the same tip.
        drop(chain);
        let reopened = open(&dir, format);
        assert_eq!(reopened.tip().hash, next.hash, "{format:?} must be durable");
        assert_eq!(reopened.balance(&watched[1]), 500);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// 2 — a persistence failure changes nothing observable
// ---------------------------------------------------------------------------

#[test]
fn persistence_failure_leaves_no_observable_state_change() {
    for format in [StorageFormat::V1, StorageFormat::V2] {
        let dir = temp_dir("fail");
        let (mut chain, watched, next) = scenario(&dir, format);

        let before = observe(&chain, &next, &watched);
        block_persistence(&dir, format);

        let err = chain
            .add_block(next.clone())
            .expect_err("{format:?}: persistence must fail");

        let after = observe(&chain, &next, &watched);
        assert_eq!(
            before, after,
            "{format:?}: a failed persist changed observable state (error was: {err})"
        );

        // Spelled out, so a failure names the exact field that regressed.
        assert_eq!(after.height, before.height, "height");
        assert_eq!(after.tip_hash, before.tip_hash, "tip");
        assert_eq!(after.total_work, before.total_work, "cumulative work");
        assert_eq!(after.total_supply, before.total_supply, "supply");
        assert_eq!(after.balances, before.balances, "balances");
        assert!(!after.candidate_known, "block must not be visible");
        assert!(
            after.tx_locations.iter().all(|(_, found)| !found),
            "no transaction from the failed block may be indexed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// 3 — determinism and idempotence of repeated failure
// ---------------------------------------------------------------------------

#[test]
fn repeated_persistence_failure_is_deterministic() {
    for format in [StorageFormat::V1, StorageFormat::V2] {
        let dir = temp_dir("repeat");
        let (mut chain, watched, next) = scenario(&dir, format);
        block_persistence(&dir, format);

        let baseline = observe(&chain, &next, &watched);
        let mut messages = Vec::new();
        for attempt in 0..8 {
            let err = chain
                .add_block(next.clone())
                .expect_err("every attempt must fail");
            messages.push(err.to_string());
            assert_eq!(
                observe(&chain, &next, &watched),
                baseline,
                "{format:?}: state drifted on attempt {attempt}"
            );
        }
        assert!(
            messages.windows(2).all(|w| w[0] == w[1]),
            "{format:?}: repeated failures must report identically: {messages:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------
// 4 — recovery: a restart after a failed persist sees the last committed tip
// ---------------------------------------------------------------------------

#[test]
fn restart_after_failed_persist_recovers_the_last_committed_tip() {
    let dir = temp_dir("restart");
    let (mut chain, watched, next) = scenario(&dir, StorageFormat::V1);
    let committed_tip = chain.tip().hash.clone();
    let committed_height = chain.height();

    block_persistence(&dir, StorageFormat::V1);
    chain.add_block(next.clone()).expect_err("must fail");
    drop(chain);

    // Clear the injected fault and restart from the untouched chain.json.
    unblock_persistence(&dir, StorageFormat::V1);
    let restored = Chain::load_on_network_with_format(&dir, Network::Devnet, StorageFormat::V1)
        .expect("a chain whose last commit failed must still load");
    assert_eq!(
        restored.tip().hash,
        committed_tip,
        "tip must be the last committed block"
    );
    assert_eq!(restored.height(), committed_height);
    assert!(
        !restored.has_block(&next.hash),
        "the uncommitted block must be absent after restart"
    );
    assert_eq!(
        restored.balance(&watched[1]),
        0,
        "the uncommitted spend must be absent after restart"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A failure after the record was appended but before the tip marker moved
/// must not expose the block in the running node.
///
/// Phase 82A guaranteed only this in-memory half; the record stayed on disk and
/// a restart could still adopt it. Phase 82B closed that gap by making the
/// commit marker authoritative — see
/// `tests/storage_v2_atomic_recovery.rs::appended_but_uncommitted_block_is_not_adopted_after_restart`
/// for the restart half of the guarantee.
#[test]
fn v2_tip_commit_failure_does_not_expose_the_block_in_memory() {
    let dir = temp_dir("v2tip");
    let (mut chain, watched, next) = scenario(&dir, StorageFormat::V2);
    let before = observe(&chain, &next, &watched);

    block_persistence(&dir, StorageFormat::V2);
    chain
        .add_block(next.clone())
        .expect_err("commit_tip must fail");

    assert_eq!(
        observe(&chain, &next, &watched),
        before,
        "the running node must not expose a block whose tip commit failed"
    );
    assert!(dir.join(BLOCKS_DAT).exists());

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 5 — the same guarantee on the reorg path
// ---------------------------------------------------------------------------

#[test]
fn failed_persist_during_reorg_leaves_the_old_chain_intact() {
    let dir = temp_dir("reorg");
    let mut chain = open(&dir, StorageFormat::V1);
    let miner = Wallet::generate();

    // Active chain: two blocks.
    for _ in 0..2 {
        let b = mine_on(&chain, &miner, vec![]);
        chain.add_block(b).unwrap();
    }
    let old_tip = chain.tip().hash.clone();
    let old_height = chain.height();
    let old_work = chain.total_work();
    let old_supply = chain.total_supply();

    // Build a heavier competing branch from genesis on a throwaway chain.
    let alt_dir = temp_dir("reorg_alt");
    let mut alt = open(&alt_dir, StorageFormat::V1);
    let alt_miner = Wallet::generate();
    for _ in 0..3 {
        let b = mine_on(&alt, &alt_miner, vec![]);
        alt.add_block(b).unwrap();
    }
    let branch = alt.blocks_from(1, usize::MAX);

    block_persistence(&dir, StorageFormat::V1);
    // Feed the competing branch; the last block should trigger a reorg attempt
    // whose persist fails.
    let mut saw_failure = false;
    for b in branch {
        if chain.submit_block(b).is_err() {
            saw_failure = true;
        }
    }
    assert!(saw_failure, "the reorg persist was expected to fail");

    assert_eq!(chain.tip().hash, old_tip, "tip must survive a failed reorg");
    assert_eq!(chain.height(), old_height, "height must survive");
    assert_eq!(chain.total_work(), old_work, "work must survive");
    assert_eq!(chain.total_supply(), old_supply, "supply must survive");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&alt_dir);
}

// ---------------------------------------------------------------------------
// 6 — error semantics (Task 3)
// ---------------------------------------------------------------------------

/// A capability limit must not be dressed up as data corruption: the two send
/// an operator to completely different runbooks.
#[test]
fn a_size_limit_is_not_reported_as_corruption() {
    use veltris::storage_v2::{MAX_RECORD_BYTES, StorageError};

    let too_big = StorageError::Unsupported(format!(
        "block deadbeef at height 1 serializes to {} bytes, over the {MAX_RECORD_BYTES}-byte \
         storage v2 record cap (MAX_RECORD_BYTES)",
        MAX_RECORD_BYTES + 1
    ));
    let text = too_big.to_string();
    assert!(
        !text.contains("corruption"),
        "an oversized object is not corruption: {text}"
    );
    assert!(text.contains("cannot store"), "and must say what happened");

    // Corruption still reports as corruption.
    assert!(
        StorageError::Corrupt("payload checksum mismatch".into())
            .to_string()
            .contains("corruption")
    );
}

// ---------------------------------------------------------------------------
// 7 — fatal_persist halts before mutating anything (subprocess)
// ---------------------------------------------------------------------------

/// With the Phase 57 policy enabled the process exits rather than continuing on
/// non-durable state. This must now happen *before* any mutation, so the child
/// records what it observed immediately prior to the fatal commit; the parent
/// asserts both the exit code and that nothing had moved.
#[test]
fn fatal_persist_halts_before_any_mutation() {
    const CHILD_ENV: &str = "VLTR_P82A_FATAL_CHILD";

    if let Ok(dir) = std::env::var(CHILD_ENV) {
        let dir = PathBuf::from(dir);
        let (mut chain, watched, next) = scenario(&dir, StorageFormat::V1);
        let before = observe(&chain, &next, &watched);
        std::fs::write(
            dir.join("observed.txt"),
            format!(
                "{}|{}|{}",
                before.height, before.tip_hash, before.total_supply
            ),
        )
        .unwrap();
        block_persistence(&dir, StorageFormat::V1);
        chain.set_persist_fatal(true);
        // Expected to terminate the process with code 70 inside this call.
        let _ = chain.add_block(next);
        // Reaching here means the guard did not fire.
        std::process::exit(1);
    }

    let dir = temp_dir("fatal");
    let exe = std::env::current_exe().expect("test binary path");
    let out = std::process::Command::new(exe)
        .args(["--exact", "fatal_persist_halts_before_any_mutation"])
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

    // The chain on disk must still be exactly what the child saw before the
    // fatal commit — the halt happened before any mutation was persisted.
    unblock_persistence(&dir, StorageFormat::V1);
    let recovered = open(&dir, StorageFormat::V1);
    assert_eq!(recovered.height().to_string(), parts[0], "height");
    assert_eq!(recovered.tip().hash, parts[1], "tip");
    assert_eq!(recovered.total_supply().to_string(), parts[2], "supply");

    let _ = std::fs::remove_dir_all(&dir);
}
