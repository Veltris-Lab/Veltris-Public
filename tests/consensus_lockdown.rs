//! Consensus lockdown regression tests (Phase 77).
//!
//! These tests exist to **pin the current consensus contract in place** so that
//! future maintenance cannot silently change protocol behavior. Each test is
//! named after the rule it protects. They assert the behavior that the
//! implementation has today — they are deliberately *not* an opinion about what
//! the rule ought to be.
//!
//! If one of these tests fails after a change, the change altered consensus.
//! That is a hard fork and must go through the governance process
//! (see `GOVERNANCE.md`), not a "test fix".
//!
//! Rules already locked elsewhere (wrong height/prev-hash/difficulty, overspend,
//! duplicate tx, replay, supply cap, fork choice, reorg, v2 load rejections, and
//! the intrinsic block rules in `types.rs`) are not duplicated here; see
//! `docs/Consensus-Test-Matrix.md` for the full map.
//!
//! These tests are pure library tests: no sockets, no fixed ports, no network,
//! and no reliance on wall-clock timing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use veltris::MAX_SUPPLY_STARDUST;
use veltris::chain::{Chain, ChainError};
use veltris::network::Network;
use veltris::types::{
    Block, BlockError, FINAL_SUBSIDY_HEIGHT, HALVING_INTERVAL_BLOCKS,
    INITIAL_BLOCK_REWARD_STARDUST, Tx, block_reward_stardust,
};
use veltris::wallet::Wallet;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A unique temp directory per test, so tests are isolated and parallel-safe.
fn temp_dir() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "vltr_consensus_lockdown_{}_{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A fresh chain on testnet (SHA-256 proof of work — cheap to mine in tests).
fn fresh_chain() -> (Chain, PathBuf) {
    let dir = temp_dir();
    let chain = Chain::load_on_network(&dir, Network::Testnet).unwrap();
    (chain, dir)
}

/// Mine the next block carrying `txs`, paying the coinbase to `miner`.
fn mine_next(chain: &Chain, miner: &Wallet, txs: Vec<Tx>) -> Block {
    let height = chain.tip().height + 1;
    let fees: u64 = txs.iter().map(|tx| tx.fee).sum();
    let mut all = vec![Tx::coinbase(miner.address(), height, fees)];
    all.extend(txs);
    mine_with(chain, height, all)
}

/// Mine a block with an exact transaction list (no coinbase inserted for you).
fn mine_with(chain: &Chain, height: u64, txs: Vec<Tx>) -> Block {
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        txs,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

/// A signed transfer.
fn signed(from: &Wallet, to: &Wallet, amount: u64, fee: u64, nonce: u64) -> Tx {
    let mut tx = Tx::new_unsigned(from.address(), to.address(), amount, fee, nonce);
    tx.sign(from);
    tx
}

/// Mine one block paying the reward to `w`, so `w` has spendable funds.
fn fund(chain: &mut Chain, w: &Wallet) -> u64 {
    let block = mine_next(chain, w, vec![]);
    let height = block.height;
    chain.add_block(block).unwrap();
    block_reward_stardust(height)
}

fn cleanup(dir: PathBuf) {
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// Coinbase rules
// ---------------------------------------------------------------------------

/// LOCKED RULE: a block's own coinbase output is NOT spendable by a later
/// transaction in the same block — the coinbase is excluded from the validation
/// overlay, so such a spend is rejected as an overspend.
///
/// This asymmetry (validation is stricter than `IndexState::apply_block`, which
/// does credit the coinbase) is intentional and documented in `src/chain.rs`.
/// Making the coinbase spendable in its own block would turn previously invalid
/// blocks into valid ones: a hard fork.
#[test]
fn own_block_coinbase_output_is_not_spendable_in_the_same_block() {
    let (chain, dir) = fresh_chain();
    let spender = Wallet::generate();
    let sink = Wallet::generate();

    let height = 1;
    let reward = block_reward_stardust(height);
    // The coinbase pays `spender`, and `spender` immediately tries to spend it
    // in the very same block.
    let spend = signed(&spender, &sink, reward / 2, 0, 0);
    let txs = vec![Tx::coinbase(spender.address(), height, 0), spend];
    let block = mine_with(&chain, height, txs);

    let err = chain
        .validate_next_block(&block)
        .expect_err("spending the block's own coinbase must be rejected");
    assert!(
        matches!(err, ChainError::Overspend { .. }),
        "expected Overspend, got {err:?}"
    );
    cleanup(dir);
}

/// LOCKED RULE: the coinbase must be the *first* transaction. A block whose
/// first transaction is an ordinary transfer is rejected even if a coinbase
/// appears later.
#[test]
fn coinbase_must_be_the_first_transaction_in_the_block() {
    let (mut chain, dir) = fresh_chain();
    let miner = Wallet::generate();
    let funded = Wallet::generate();
    fund(&mut chain, &funded);

    let height = chain.tip().height + 1;
    let transfer = signed(&funded, &miner, 1_000, 0, 0);
    // Coinbase present, but in second position.
    let txs = vec![transfer, Tx::coinbase(miner.address(), height, 0)];
    let block = mine_with(&chain, height, txs);

    let err = chain
        .validate_next_block(&block)
        .expect_err("a misplaced coinbase must be rejected");
    assert!(
        matches!(err, ChainError::Block(BlockError::MissingCoinbase)),
        "expected MissingCoinbase, got {err:?}"
    );
    cleanup(dir);
}

/// LOCKED RULE: a block with no transactions at all (no coinbase) is rejected
/// at any height above genesis.
#[test]
fn non_genesis_block_without_a_coinbase_is_rejected() {
    let (chain, dir) = fresh_chain();
    let block = mine_with(&chain, 1, vec![]);

    let err = chain
        .validate_next_block(&block)
        .expect_err("an empty non-genesis block must be rejected");
    assert!(
        matches!(err, ChainError::Block(BlockError::MissingCoinbase)),
        "expected MissingCoinbase, got {err:?}"
    );
    cleanup(dir);
}

/// LOCKED RULE: the coinbase must pay exactly subsidy + fees. One Stardust over
/// is rejected; the exact amount is accepted. This pins the emission boundary.
#[test]
fn coinbase_paying_one_stardust_over_subsidy_plus_fees_is_rejected() {
    let (mut chain, dir) = fresh_chain();
    let miner = Wallet::generate();
    let funded = Wallet::generate();
    fund(&mut chain, &funded);

    let height = chain.tip().height + 1;
    let fee = 500u64;
    let transfer = signed(&funded, &miner, 1_000, fee, 0);

    // Exactly subsidy + fees: accepted.
    let ok_block = mine_with(
        &chain,
        height,
        vec![Tx::coinbase(miner.address(), height, fee), transfer.clone()],
    );
    chain
        .validate_next_block(&ok_block)
        .expect("subsidy + fees exactly must be accepted");

    // One Stardust more: rejected.
    let mut greedy = Tx::coinbase(miner.address(), height, fee);
    greedy.amount += 1;
    let bad_block = mine_with(&chain, height, vec![greedy, transfer]);
    let err = chain
        .validate_next_block(&bad_block)
        .expect_err("an over-paying coinbase must be rejected");
    assert!(
        matches!(err, ChainError::Block(BlockError::InvalidCoinbase)),
        "expected InvalidCoinbase, got {err:?}"
    );
    cleanup(dir);
}

/// LOCKED RULE: the coinbase carries no fee of its own and uses the block
/// height as its nonce. Both are part of the coinbase shape check.
#[test]
fn coinbase_with_a_fee_or_wrong_nonce_is_rejected() {
    let (chain, dir) = fresh_chain();
    let miner = Wallet::generate();
    let height = 1;

    let mut with_fee = Tx::coinbase(miner.address(), height, 0);
    with_fee.fee = 1;
    let err = chain
        .validate_next_block(&mine_with(&chain, height, vec![with_fee]))
        .expect_err("a coinbase carrying a fee must be rejected");
    assert!(matches!(
        err,
        ChainError::Block(BlockError::InvalidCoinbase)
    ));

    let mut wrong_nonce = Tx::coinbase(miner.address(), height, 0);
    wrong_nonce.nonce = height + 7;
    let err = chain
        .validate_next_block(&mine_with(&chain, height, vec![wrong_nonce]))
        .expect_err("a coinbase whose nonce is not the height must be rejected");
    assert!(matches!(
        err,
        ChainError::Block(BlockError::InvalidCoinbase)
    ));
    cleanup(dir);
}

// ---------------------------------------------------------------------------
// Emission / supply schedule
// ---------------------------------------------------------------------------

/// LOCKED RULE: the halving schedule. Era 0 covers heights 1..=210_000 at the
/// initial reward; each subsequent era halves. Genesis mints nothing. These are
/// the exact boundary heights — changing any of them is a hard fork.
#[test]
fn block_reward_halving_boundaries_are_pinned() {
    // Genesis mints nothing (no premine).
    assert_eq!(block_reward_stardust(0), 0);

    // Era 0: first and last height inclusive.
    assert_eq!(block_reward_stardust(1), INITIAL_BLOCK_REWARD_STARDUST);
    assert_eq!(
        block_reward_stardust(HALVING_INTERVAL_BLOCKS),
        INITIAL_BLOCK_REWARD_STARDUST
    );

    // Era 1 starts one block later, at half.
    assert_eq!(
        block_reward_stardust(HALVING_INTERVAL_BLOCKS + 1),
        INITIAL_BLOCK_REWARD_STARDUST / 2
    );
    assert_eq!(
        block_reward_stardust(2 * HALVING_INTERVAL_BLOCKS),
        INITIAL_BLOCK_REWARD_STARDUST / 2
    );

    // Era 2.
    assert_eq!(
        block_reward_stardust(2 * HALVING_INTERVAL_BLOCKS + 1),
        INITIAL_BLOCK_REWARD_STARDUST / 4
    );

    // Era 4 is cut short: the last reward is at FINAL_SUBSIDY_HEIGHT (940,000,
    // 6.25 VLTR), and every later height earns 0.
    assert_eq!(FINAL_SUBSIDY_HEIGHT, 940_000);
    assert_eq!(
        block_reward_stardust(4 * HALVING_INTERVAL_BLOCKS + 1),
        INITIAL_BLOCK_REWARD_STARDUST / 16
    );
    assert_eq!(block_reward_stardust(FINAL_SUBSIDY_HEIGHT), 625_000_000);
    let first_dead_height = FINAL_SUBSIDY_HEIGHT + 1;
    assert_eq!(block_reward_stardust(first_dead_height), 0);
    assert_eq!(block_reward_stardust(first_dead_height + 1), 0);
    assert_eq!(block_reward_stardust(u64::MAX), 0);
}

/// LOCKED RULE: scheduled emission reaches `MAX_SUPPLY_STARDUST` **exactly**.
/// Heights 1..=940,000 follow the halving schedule and every later height earns
/// 0. Each halving through era 4 is an exact shift, so there is no truncation
/// residue and no partial final reward.
///
/// This pins subsidy, halving interval, the final height, and the cap against
/// each other: changing any one of them in isolation breaks this test.
#[test]
fn total_emission_equals_the_supply_cap_exactly() {
    let mut total: u128 = 0;
    for h in 1..=FINAL_SUBSIDY_HEIGHT {
        total += block_reward_stardust(h) as u128;
        assert!(
            total <= MAX_SUPPLY_STARDUST as u128,
            "emission must never exceed the supply cap (height {h})"
        );
    }

    // The exact terminal emission (pins the whole schedule).
    assert_eq!(
        total, 4_000_000_000_000_000u128,
        "terminal emission changed — subsidy, halving interval, or final height moved"
    );

    // Exactly the cap: nothing short, nothing over.
    assert_eq!(total, MAX_SUPPLY_STARDUST as u128);

    // And nothing more is ever issued.
    assert_eq!(block_reward_stardust(FINAL_SUBSIDY_HEIGHT + 1), 0);
}

// ---------------------------------------------------------------------------
// Balance / ordering rules
// ---------------------------------------------------------------------------

/// LOCKED RULE: a spend of exactly the whole balance (amount + fee == balance)
/// is accepted. This is the boundary next to the overspend rejection.
#[test]
fn spending_exactly_the_entire_balance_is_accepted() {
    let (mut chain, dir) = fresh_chain();
    let funded = Wallet::generate();
    let miner = Wallet::generate();
    let balance = fund(&mut chain, &funded);

    let fee = 1_000u64;
    let exact = signed(&funded, &miner, balance - fee, fee, 0);
    let block = mine_next(&chain, &miner, vec![exact]);
    chain
        .validate_next_block(&block)
        .expect("amount + fee == balance must be accepted");
    chain.add_block(block).unwrap();
    assert_eq!(chain.balance(&funded.address()), 0, "balance fully spent");

    // One Stardust more would have been an overspend.
    let over = signed(&funded, &miner, 1, 0, 1);
    let bad = mine_next(&chain, &miner, vec![over]);
    assert!(matches!(
        chain.validate_next_block(&bad).unwrap_err(),
        ChainError::Overspend { .. }
    ));
    cleanup(dir);
}

/// LOCKED RULE: funds received from a *non-coinbase* transaction earlier in the
/// same block ARE spendable by a later transaction in that block. This is the
/// counterpart to the coinbase rule above and pins in-block ordering semantics.
#[test]
fn funds_received_earlier_in_the_same_block_are_spendable() {
    let (mut chain, dir) = fresh_chain();
    let a = Wallet::generate();
    let b = Wallet::generate();
    let c = Wallet::generate();
    let miner = Wallet::generate();
    let balance = fund(&mut chain, &a);

    // In one block: A -> B, then B -> C spending what B just received.
    let a_to_b = signed(&a, &b, balance / 2, 0, 0);
    let b_to_c = signed(&b, &c, balance / 4, 0, 0);
    let block = mine_next(&chain, &miner, vec![a_to_b, b_to_c]);

    chain
        .validate_next_block(&block)
        .expect("in-block dependent transfers must be accepted in order");
    chain.add_block(block).unwrap();
    assert_eq!(chain.balance(&c.address()), balance / 4);
    cleanup(dir);
}

/// LOCKED RULE: the same two transactions in the *reverse* order are rejected —
/// B cannot spend before A has paid it. Ordering inside a block is significant.
#[test]
fn same_block_dependent_transactions_in_reverse_order_are_rejected() {
    let (mut chain, dir) = fresh_chain();
    let a = Wallet::generate();
    let b = Wallet::generate();
    let c = Wallet::generate();
    let miner = Wallet::generate();
    let balance = fund(&mut chain, &a);

    let a_to_b = signed(&a, &b, balance / 2, 0, 0);
    let b_to_c = signed(&b, &c, balance / 4, 0, 0);
    // Reversed: B spends first.
    let block = mine_next(&chain, &miner, vec![b_to_c, a_to_b]);

    let err = chain
        .validate_next_block(&block)
        .expect_err("spending before being paid, in-block, must be rejected");
    assert!(
        matches!(err, ChainError::Overspend { .. }),
        "expected Overspend, got {err:?}"
    );
    cleanup(dir);
}

/// LOCKED RULE: nonces must be exactly sequential per sender — a gap is
/// rejected, not queued.
#[test]
fn a_nonce_gap_is_rejected() {
    let (mut chain, dir) = fresh_chain();
    let funded = Wallet::generate();
    let miner = Wallet::generate();
    fund(&mut chain, &funded);

    // First spend must use nonce 0; nonce 1 skips ahead.
    let skipped = signed(&funded, &miner, 1_000, 0, 1);
    let block = mine_next(&chain, &miner, vec![skipped]);
    let err = chain
        .validate_next_block(&block)
        .expect_err("a nonce gap must be rejected");
    assert!(
        matches!(err, ChainError::NonceMismatch { .. }),
        "expected NonceMismatch, got {err:?}"
    );
    cleanup(dir);
}

// ---------------------------------------------------------------------------
// Determinism and replay
// ---------------------------------------------------------------------------

/// LOCKED RULE: validation is a pure function of (chain state, block) — the
/// same block validated repeatedly always yields the same verdict. Guards
/// against accidental dependence on iteration order, time, or randomness.
#[test]
fn repeated_validation_of_the_same_block_is_deterministic() {
    let (mut chain, dir) = fresh_chain();
    let a = Wallet::generate();
    let miner = Wallet::generate();
    let balance = fund(&mut chain, &a);

    let good = mine_next(&chain, &miner, vec![signed(&a, &miner, balance / 2, 0, 0)]);
    let bad = mine_next(&chain, &miner, vec![signed(&a, &miner, balance * 2, 0, 0)]);

    for _ in 0..25 {
        assert!(
            chain.validate_next_block(&good).is_ok(),
            "a valid block must stay valid"
        );
        assert!(
            chain.validate_next_block(&bad).is_err(),
            "an invalid block must stay invalid"
        );
    }
    cleanup(dir);
}

/// LOCKED RULE: replaying the chain from storage reconstructs exactly the same
/// consensus state — tip, height, cumulative work, total supply, and every
/// balance and nonce. Guards against divergence between live application and
/// startup replay.
#[test]
fn storage_replay_reproduces_identical_consensus_state() {
    let (mut chain, dir) = fresh_chain();
    let a = Wallet::generate();
    let b = Wallet::generate();
    let miner = Wallet::generate();

    let balance = fund(&mut chain, &a);
    let block = mine_next(&chain, &miner, vec![signed(&a, &b, balance / 3, 250, 0)]);
    chain.add_block(block).unwrap();
    let block = mine_next(&chain, &miner, vec![signed(&a, &b, balance / 4, 250, 1)]);
    chain.add_block(block).unwrap();

    let reloaded = Chain::load_on_network(&dir, Network::Testnet).unwrap();

    assert_eq!(reloaded.tip(), chain.tip(), "tip must match after replay");
    assert_eq!(reloaded.total_work(), chain.total_work());
    assert_eq!(reloaded.total_supply(), chain.total_supply());
    for w in [&a, &b, &miner] {
        assert_eq!(
            reloaded.balance(&w.address()),
            chain.balance(&w.address()),
            "balance must match after replay"
        );
        assert_eq!(
            reloaded.account_nonce(&w.address()),
            chain.account_nonce(&w.address()),
            "nonce must match after replay"
        );
    }
    cleanup(dir);
}

/// LOCKED RULE: malformed consensus payloads fail as errors, never panics.
#[test]
fn malformed_consensus_payloads_fail_safely() {
    for garbage in [
        "",
        "{}",
        "null",
        "[]",
        "not json at all",
        r#"{"height":"not-a-number"}"#,
        r#"{"height":1,"prev_hash":"x","timestamp":0,"nonce":0,"difficulty":1}"#,
    ] {
        assert!(
            serde_json::from_str::<Block>(garbage).is_err(),
            "malformed block payload must be rejected: {garbage}"
        );
        assert!(
            serde_json::from_str::<Tx>(garbage).is_err(),
            "malformed tx payload must be rejected: {garbage}"
        );
    }
}
