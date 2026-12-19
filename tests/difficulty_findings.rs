//! Phase 84 — difficulty and timestamp findings.
//!
//! **These tests document current behavior, including a defect.** They are
//! analysis artifacts, not a claim that the behavior is correct. Two of them
//! pin the mathematics (which is sound) and one pins finding T-1 (which is not).
//!
//! `timestamps_are_currently_unvalidated` is expected to **fail** once timestamp
//! consensus rules are added. That is the intended signal: it will fail loudly
//! at exactly the moment the finding is fixed, and should then be rewritten to
//! assert the new rules.
//!
//! Nothing here touches production consensus.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::chain::{Chain, StorageFormat};
use veltris::network::Network;
use veltris::types::{
    Block, MAX_DIFFICULTY, MIN_DIFFICULTY, Tx, adjust_difficulty, block_work, hash_meets_difficulty,
};
use veltris::wallet::Wallet;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let d = std::env::temp_dir().join(format!(
        "vltr_p84_{tag}_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Mine a block at an arbitrary timestamp by grinding the nonce directly.
fn mine_at(chain: &Chain, miner: &Wallet, timestamp: u64) -> Block {
    let height = chain.tip().height + 1;
    let algo = chain.network().pow_algorithm();
    let mut b = Block {
        height,
        prev_hash: chain.tip().hash.clone(),
        timestamp,
        nonce: 0,
        difficulty: chain.next_difficulty(),
        txs: vec![Tx::coinbase(miner.address(), height, 0)],
        hash: String::new(),
    };
    loop {
        let h = b.pow_hash(algo);
        if hash_meets_difficulty(&h, b.difficulty) {
            b.hash = h;
            return b;
        }
        b.nonce += 1;
    }
}

// ---------------------------------------------------------------------------
// The mathematics (sound — pinned so a representation change is deliberate)
// ---------------------------------------------------------------------------

/// One difficulty step is *exactly* 16x, and per-block chain work equals the
/// expected hash count exactly. Validation and fork choice therefore use
/// identical mathematics — the property Phase 84 had to confirm.
#[test]
fn one_difficulty_step_is_exactly_sixteen_times() {
    for d in MIN_DIFFICULTY..MAX_DIFFICULTY {
        assert_eq!(
            block_work(d + 1),
            block_work(d) * 16,
            "difficulty {d} -> {} must be exactly 16x",
            d + 1
        );
    }
    assert_eq!(block_work(1), 16);
    assert_eq!(block_work(12), 281_474_976_710_656);

    // Only 12 representable levels exist for the life of the chain.
    assert_eq!(MIN_DIFFICULTY, 1);
    assert_eq!(MAX_DIFFICULTY, 12);
}

/// The proof-of-work test is a hex-prefix comparison, so an unmineable
/// difficulty is simply unsatisfiable rather than a panic or an overflow.
#[test]
fn difficulty_bounds_are_safe_at_the_extremes() {
    let all_zero = "0".repeat(64);
    assert!(hash_meets_difficulty(&all_zero, 64));
    assert!(
        !hash_meets_difficulty(&all_zero, 65),
        "a difficulty wider than the digest must be unsatisfiable, not a panic"
    );
    assert!(!hash_meets_difficulty("f".repeat(64).as_str(), 1));

    // The retarget step never escapes the clamp, whatever it is fed.
    for cur in [0u32, 1, 6, 12, 13, u32::MAX] {
        for avg in [0u64, 1, 150, u64::MAX] {
            let out = adjust_difficulty(cur, avg, 150);
            assert!(
                (MIN_DIFFICULTY..=MAX_DIFFICULTY).contains(&out),
                "adjust_difficulty({cur}, {avg}) escaped the clamp: {out}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Finding T-1 (a defect — this test pins the defect, not correct behavior)
// ---------------------------------------------------------------------------

/// FINDING T-1, High. Block timestamps are entirely unvalidated: no
/// median-time-past, no future-drift bound, not even monotonicity. A block
/// timestamped 0 and a block timestamped `u64::MAX` are both accepted, in any
/// order.
///
/// This matters because `Chain::next_difficulty` derives the retarget input
/// from two block timestamps, so the input to every timestamp-driven retarget
/// algorithm is miner-controlled.
///
/// **Expected to fail once timestamp rules are added.** When it does, replace
/// it with assertions for the new rules — do not delete it.
#[test]
fn timestamps_are_currently_unvalidated() {
    let dir = temp_dir("ts");
    let mut chain =
        Chain::load_on_network_with_format(&dir, Network::Devnet, StorageFormat::V1).unwrap();
    let miner = Wallet::generate();

    // Far past, then far future, then the maximum — accepted in that order.
    for ts in [0u64, 1, u64::MAX / 1_000_000, u64::MAX] {
        let b = mine_at(&chain, &miner, ts);
        assert!(
            chain.validate_next_block(&b).is_ok(),
            "FINDING T-1 no longer reproduces at ts={ts}: timestamp rules may have \
             been added. Rewrite this test to assert the new rules."
        );
        chain.add_block(b).unwrap();
    }

    assert_eq!(chain.height(), 4);
    assert_eq!(
        chain.tip().timestamp,
        u64::MAX,
        "the chain tip carries u64::MAX, immediately after a block timestamped 0"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The retarget input is a difference between two miner-chosen timestamps, and
/// a backwards jump saturates to zero rather than erroring — so a miner at a
/// window boundary controls the value the retarget reads.
#[test]
fn the_retarget_input_is_miner_controlled() {
    // avg below target raises difficulty, above lowers it, both by exactly 1.
    assert_eq!(adjust_difficulty(6, 0, 150), 7, "span 0 => raise");
    assert_eq!(adjust_difficulty(6, 149, 150), 7);
    assert_eq!(adjust_difficulty(6, 150, 150), 6, "exact target holds");
    assert_eq!(adjust_difficulty(6, 151, 150), 5, "slow => lower");
    assert_eq!(adjust_difficulty(6, u64::MAX, 150), 5);

    // Repeated application walks difficulty to a bound, so the +/-1 clamp
    // limits the rate of manipulation but not its destination.
    let mut d = MAX_DIFFICULTY;
    for _ in 0..64 {
        d = adjust_difficulty(d, u64::MAX, 150);
    }
    assert_eq!(
        d, MIN_DIFFICULTY,
        "a miner able to choose timestamps reaches minimum difficulty"
    );
}
