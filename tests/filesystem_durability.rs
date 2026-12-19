//! Phase 82C — filesystem durability ordering.
//!
//! True power-loss durability cannot be tested in-process: it needs the machine
//! to lose power between two syscalls. **These tests do not claim to verify
//! power-loss behavior.** They verify the parts that are deterministically
//! observable, which is what the durability argument actually rests on:
//!
//!   1. the commit marker never claims more bytes than `blocks.dat` holds — if
//!      the marker were written before the record, or the two ever drifted, the
//!      whole watermark model would be unsound;
//!   2. a successful commit leaves no temp file behind, so the rename really is
//!      the last step;
//!   3. commits still succeed on a platform where the directory fsync is a
//!      documented no-op (Windows).
//!
//! What is NOT covered here, and is stated plainly in
//! `docs/Filesystem-Durability.md`: whether the OS actually persisted anything.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::{Chain, StorageFormat};
use veltris::network::Network;
use veltris::storage_v2::{BLOCKS_DAT, METADATA_JSON};
use veltris::types::{Block, Tx};
use veltris::wallet::Wallet;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vltr_p82c_{tag}_{}_{}",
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

fn mine_on(chain: &Chain, miner: &Wallet) -> Block {
    let height = chain.tip().height + 1;
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        vec![Tx::coinbase(miner.address(), height, 0)],
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

/// The watermark recorded in `metadata.json`, read as raw JSON so the test does
/// not depend on the private `Metadata` type.
fn recorded_watermark(dir: &Path) -> u64 {
    let raw = std::fs::read_to_string(dir.join(METADATA_JSON)).expect("metadata.json");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid metadata json");
    v["blocks_dat_verified_len"]
        .as_u64()
        .expect("watermark field")
}

fn blocks_dat_len(dir: &Path) -> u64 {
    std::fs::metadata(dir.join(BLOCKS_DAT))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// The ordering invariant the whole model depends on: the durable marker is
/// written *after* the record it covers, so it can never point past the end of
/// `blocks.dat`. A marker claiming bytes that do not exist would make recovery
/// believe committed data had been lost.
#[test]
fn the_commit_marker_never_claims_more_bytes_than_blocks_dat_holds() {
    let dir = temp_dir("ordering");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();

    // Genesis is committed by `create`.
    assert!(recorded_watermark(&dir) <= blocks_dat_len(&dir));

    for i in 0..6 {
        let b = mine_on(&chain, &miner);
        chain.add_block(b).unwrap();
        let marker = recorded_watermark(&dir);
        let actual = blocks_dat_len(&dir);
        assert!(
            marker <= actual,
            "after commit {i} the marker claims {marker} bytes but blocks.dat holds {actual}"
        );
        assert_eq!(
            marker, actual,
            "after a clean commit the marker must equal the file length exactly"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// The rename is the last step of a commit, so nothing may be left staged.
#[test]
fn a_successful_commit_leaves_no_temp_file_behind() {
    let dir = temp_dir("notmp");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..3 {
        let b = mine_on(&chain, &miner);
        chain.add_block(b).unwrap();
        assert!(
            !dir.join(format!("{METADATA_JSON}.tmp")).exists(),
            "a staged metadata temp file survived a successful commit"
        );
    }
    assert!(dir.join(METADATA_JSON).exists());

    let _ = std::fs::remove_dir_all(&dir);
}

/// Recovery agrees with the marker after a clean shutdown — the watermark path
/// must not disturb an ordinary store.
#[test]
fn a_cleanly_committed_store_reopens_with_the_marker_intact() {
    let dir = temp_dir("clean");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..4 {
        let b = mine_on(&chain, &miner);
        chain.add_block(b).unwrap();
    }
    let (h, tip, marker, len) = (
        chain.height(),
        chain.tip().hash.clone(),
        recorded_watermark(&dir),
        blocks_dat_len(&dir),
    );
    drop(chain);

    let reopened = open_v2(&dir);
    assert_eq!(reopened.height(), h);
    assert_eq!(reopened.tip().hash, tip);
    assert_eq!(
        recorded_watermark(&dir),
        marker,
        "marker unchanged by a read-only open"
    );
    assert_eq!(
        blocks_dat_len(&dir),
        len,
        "nothing trimmed from a clean store"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Platform behavior of the directory fsync.
///
/// On Unix it is performed and a failure would surface as a failed commit, so
/// the assertion is simply that commits keep succeeding. On Windows it is a
/// documented no-op (`FlushFileBuffers` on a directory handle returns
/// ERROR_ACCESS_DENIED), and the point of this test is that the no-op does not
/// break committing.
#[test]
fn commits_succeed_under_this_platforms_directory_sync_policy() {
    let dir = temp_dir("platform");
    let mut chain = open_v2(&dir);
    let miner = Wallet::generate();
    for _ in 0..3 {
        let b = mine_on(&chain, &miner);
        chain
            .add_block(b)
            .expect("commit must succeed regardless of directory-sync policy");
    }
    assert_eq!(chain.height(), 3);
    assert_eq!(recorded_watermark(&dir), blocks_dat_len(&dir));

    if cfg!(windows) {
        // Documented non-guarantee; recorded here so the expectation is visible
        // in the test suite and not only in prose.
        assert!(
            dir.join(METADATA_JSON).exists(),
            "on Windows the commit completes without a directory fsync"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
