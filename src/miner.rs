//! Miner: builds candidate blocks from the mempool, performs proof-of-work
//! mining, and pays the emission-schedule reward plus fees to the miner.
//!
//! The reward schedule lives in [`crate::types::block_reward_stardust`]
//! (100 VLTR initial, halving every 210,000 blocks). Scheduled issuance
//! reaches exactly the 40,000,000 VLTR cap at height 940,000
//! ([`crate::types::FINAL_SUBSIDY_HEIGHT`]) and the reward is 0 after it; on top
//! of that, [`Chain::add_block`] independently rejects any block whose issuance
//! would exceed the cap.

use crate::chain::{Chain, ChainError};
use crate::mempool::Mempool;
use crate::types::{Block, Tx, block_reward_stardust, merkle_root_of};
use std::sync::Mutex;

/// Default maximum number of mempool transactions per block (excluding the
/// coinbase).
pub const DEFAULT_MAX_BLOCK_TXS: usize = 1_000;

/// An unmined block candidate handed to an external miner. It carries the
/// exact transactions (coinbase first) the miner must include; the miner only
/// needs to pick a timestamp and grind the nonce until the block hash meets
/// the difficulty, then submit the full block back.
#[derive(Debug, Clone)]
pub struct BlockTemplate {
    /// Height the mined block will occupy.
    pub height: u64,
    /// Hash of the block the candidate builds on (the current tip).
    pub previous_hash: String,
    /// Required leading zero hex digits.
    pub difficulty: u32,
    /// Scheduled block reward (Stardust) paid by the coinbase.
    pub coinbase_reward: u64,
    /// Total fees of the included transactions (Stardust).
    pub fees: u64,
    /// The transactions to mine, coinbase first.
    pub txs: Vec<Tx>,
    /// Merkle root over `txs` - the commitment the mined block must reproduce.
    pub merkle_root: String,
    /// Address the coinbase pays.
    pub miner_address: String,
}

/// Build an unmined [`BlockTemplate`] on the current tip: the same coinbase +
/// fee-ordered mempool selection that [`build_candidate_block`] uses, but
/// without grinding proof-of-work (the external miner does that).
pub fn build_block_template(
    chain: &Chain,
    mempool: &Mempool,
    miner_address: &str,
    max_txs: usize,
) -> BlockTemplate {
    let height = chain.height() + 1;
    let selected = mempool.select_for_block(max_txs);
    let fees = selected
        .iter()
        .try_fold(0u64, |acc, tx| acc.checked_add(tx.fee))
        .expect("mempool-admitted fees cannot overflow");
    let coinbase_reward = block_reward_stardust(height);

    let mut txs = vec![Tx::coinbase(miner_address.to_string(), height, fees)];
    txs.extend(selected);
    let tx_ids: Vec<String> = txs.iter().map(|tx| tx.id()).collect();

    BlockTemplate {
        height,
        previous_hash: chain.tip().hash.clone(),
        difficulty: chain.next_difficulty(),
        coinbase_reward,
        fees,
        merkle_root: merkle_root_of(&tx_ids),
        txs,
        miner_address: miner_address.to_string(),
    }
}

/// Build a candidate block on the current tip: coinbase first (paying the
/// height's reward plus the selected transactions' fees to `miner_address`),
/// then up to `max_txs` mempool transactions, highest fee first. The
/// returned block is already mined at the difficulty the chain expects
/// ([`Chain::next_difficulty`]).
pub fn build_candidate_block(
    chain: &Chain,
    mempool: &Mempool,
    miner_address: &str,
    max_txs: usize,
) -> Block {
    let height = chain.height() + 1;
    let selected = mempool.select_for_block(max_txs);
    let fees = selected
        .iter()
        .try_fold(0u64, |acc, tx| acc.checked_add(tx.fee))
        .expect("mempool-admitted fees cannot overflow");

    let mut txs = vec![Tx::coinbase(miner_address.to_string(), height, fees)];
    txs.extend(selected);
    Block::mine_with_pow(
        height,
        chain.tip().hash.clone(),
        txs,
        chain.next_difficulty(),
        chain.network().pow_algorithm(),
    )
}

/// True if mining now would be useful: there is a reward to claim or
/// pending transactions to confirm. Once the emission schedule reaches 0,
/// an empty block would mint nothing and confirm nothing, so the auto-miner
/// skips it (fee-paying transactions still make mining worthwhile).
pub fn should_mine(chain: &Chain, mempool: &Mempool) -> bool {
    block_reward_stardust(chain.height() + 1) > 0 || mempool.pending_count() > 0
}

/// One auto-miner tick against shared node state: skip if there is nothing
/// worth mining ([`should_mine`]), otherwise mine and submit one block.
/// Returns `None` when skipped. Lock order: chain before mempool.
pub fn auto_mine_tick(
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    miner_address: &str,
    max_txs: usize,
) -> Option<Result<Block, ChainError>> {
    auto_mine_tick_with(chain, mempool, miner_address, max_txs, |template, algo| {
        Block::mine_with_pow(
            template.height,
            template.previous_hash,
            template.txs,
            template.difficulty,
            algo,
        )
    })
}

// Separate the expensive search from template selection and admission so tests
// can pause search deterministically without changing PoW or difficulty.
fn auto_mine_tick_with(
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    miner_address: &str,
    max_txs: usize,
    mine: impl FnOnce(BlockTemplate, crate::network::PowAlgorithm) -> Block,
) -> Option<Result<Block, ChainError>> {
    let (template, algo) = {
        let chain = chain.lock().unwrap();
        let pool = mempool.lock().unwrap();
        if !should_mine(&chain, &pool) {
            return None;
        }
        (
            build_block_template(&chain, &pool, miner_address, max_txs),
            chain.network().pow_algorithm(),
        )
    };
    // Mining can take arbitrarily long. RPC, sync and admission must remain
    // available; add_block validates against the current tip after search.
    let block = mine(template, algo);
    let mut chain = chain.lock().unwrap();
    let mut pool = mempool.lock().unwrap();
    Some(chain.add_block(block.clone()).map(|()| {
        pool.remove_confirmed(&block);
        block
    }))
}

/// Mine one block and submit it to the chain. On acceptance, confirmed
/// transactions are removed from the mempool and the block is returned. If
/// the chain rejects the block (e.g. the supply cap would be exceeded), the
/// chain and mempool are left untouched and the error is returned.
pub fn mine_next_block(
    chain: &mut Chain,
    mempool: &mut Mempool,
    miner_address: &str,
    max_txs: usize,
) -> Result<Block, ChainError> {
    let block = build_candidate_block(chain, mempool, miner_address, max_txs);
    chain.add_block(block.clone())?;
    mempool.remove_confirmed(&block);
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{
        FINAL_SUBSIDY_HEIGHT, HALVING_INTERVAL_BLOCKS, block_reward_stardust, now_unix_seconds,
    };
    use crate::wallet::Wallet;
    use crate::{MAX_SUPPLY_STARDUST, STARDUST_PER_VLTR};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_data_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_miner_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn transfer(from: &Wallet, to: &str, vltr: u64, fee: u64, nonce: u64) -> Tx {
        let mut tx = Tx::new_unsigned(
            from.address(),
            to.to_string(),
            vltr * STARDUST_PER_VLTR,
            fee,
            nonce,
        );
        tx.sign(from);
        tx
    }

    #[test]
    fn auto_miner_search_releases_shared_state() {
        use std::sync::{Arc, mpsc};
        use std::time::Duration;
        let dir = temp_data_dir();
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let c = Arc::clone(&chain);
        let p = Arc::clone(&pool);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let address = Wallet::generate().address();
        let miner = std::thread::spawn(move || {
            auto_mine_tick_with(&c, &p, &address, 10, |t, algo| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Block::mine_with_pow(t.height, t.previous_hash, t.txs, t.difficulty, algo)
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let chain_available = chain.try_lock().is_ok();
        let pool_available = pool.try_lock().is_ok();
        release_tx.send(()).unwrap();
        let result = miner.join().unwrap();
        assert!(
            chain_available && pool_available,
            "proof-of-work search held shared state; RPC and sync cannot proceed"
        );
        assert!(result.unwrap().is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn auto_miner_rejects_stale_search_against_current_tip() {
        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        let address = Wallet::generate().address();
        let result = auto_mine_tick_with(&chain, &pool, &address, 10, |t, algo| {
            // Another producer advances the chain while the search is outside locks.
            mine_next_block(
                &mut chain.lock().unwrap(),
                &mut pool.lock().unwrap(),
                &address,
                10,
            )
            .unwrap();
            Block::mine_with_pow(t.height, t.previous_hash, t.txs, t.difficulty, algo)
        })
        .unwrap();
        assert!(result.is_err());
        assert_eq!(chain.lock().unwrap().height(), 1);
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn mine_block_with_coinbase_only() {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut pool = Mempool::new();
        let miner = Wallet::generate();

        let block = mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        assert_eq!(block.height, 1);
        assert_eq!(block.txs.len(), 1, "coinbase only");
        assert!(block.txs[0].is_coinbase());
        assert_eq!(chain.height(), 1);
        assert_eq!(chain.balance(&miner.address()), block_reward_stardust(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mine_block_including_tx() {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut pool = Mempool::new();
        let sender = Wallet::generate();
        let recipient = Wallet::generate().address();

        // Fund the sender by letting it mine block 1.
        mine_next_block(
            &mut chain,
            &mut pool,
            &sender.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        let tx = transfer(&sender, &recipient, 10, 5, 0);
        pool.add_tx(tx.clone(), &chain).unwrap();

        let miner = Wallet::generate();
        let block = mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        assert_eq!(block.txs.len(), 2);
        assert!(block.txs[0].is_coinbase());
        assert_eq!(block.txs[1], tx);
        assert_eq!(chain.balance(&recipient), 10 * STARDUST_PER_VLTR);
        assert_eq!(pool.pending_count(), 0, "confirmed tx evicted from pool");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn miner_collects_fees() {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut pool = Mempool::new();
        let sender = Wallet::generate();
        let recipient = Wallet::generate().address();
        mine_next_block(
            &mut chain,
            &mut pool,
            &sender.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        // 1 VLTR fee.
        let tx = transfer(&sender, &recipient, 10, STARDUST_PER_VLTR, 0);
        pool.add_tx(tx, &chain).unwrap();

        let miner = Wallet::generate();
        mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        assert_eq!(
            chain.balance(&miner.address()),
            block_reward_stardust(2) + STARDUST_PER_VLTR,
            "miner earns reward plus the tx fee"
        );
        // Fees are recycled, not minted.
        assert_eq!(
            chain.total_supply(),
            block_reward_stardust(1) + block_reward_stardust(2)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reward_halves_correctly() {
        let hundred = 100 * STARDUST_PER_VLTR;
        assert_eq!(block_reward_stardust(0), 0, "genesis mints nothing");
        assert_eq!(block_reward_stardust(1), hundred);
        assert_eq!(block_reward_stardust(HALVING_INTERVAL_BLOCKS), hundred);
        assert_eq!(
            block_reward_stardust(HALVING_INTERVAL_BLOCKS + 1),
            hundred / 2
        );
        assert_eq!(
            block_reward_stardust(2 * HALVING_INTERVAL_BLOCKS),
            hundred / 2
        );
        assert_eq!(
            block_reward_stardust(2 * HALVING_INTERVAL_BLOCKS + 1),
            hundred / 4
        );
    }

    #[test]
    fn reward_becomes_zero_at_cap() {
        // The last reward is at FINAL_SUBSIDY_HEIGHT (940,000, era 4, 6.25 VLTR);
        // every later height earns 0 forever.
        assert_eq!(block_reward_stardust(FINAL_SUBSIDY_HEIGHT), 625_000_000);
        assert_eq!(block_reward_stardust(FINAL_SUBSIDY_HEIGHT + 1), 0);
        assert_eq!(block_reward_stardust(FINAL_SUBSIDY_HEIGHT + 2), 0);
        assert_eq!(block_reward_stardust(34 * HALVING_INTERVAL_BLOCKS + 1), 0);
        assert_eq!(block_reward_stardust(u64::MAX), 0);

        // Total scheduled emission is exactly the 40,000,000 VLTR cap.
        let total: u128 = (1..=FINAL_SUBSIDY_HEIGHT)
            .map(|h| u128::from(block_reward_stardust(h)))
            .sum();
        assert_eq!(total, u128::from(MAX_SUPPLY_STARDUST));
        assert_eq!(total, u128::from(40_000_000 * STARDUST_PER_VLTR));
    }

    /// A fabricated chain whose next block earns no reward: the tip sits
    /// past the last emission era. Its coinbase funds `funded` with 100 VLTR
    /// so fee-paying transactions are still possible. Difficulty 1 keeps
    /// test mining fast; the tip height avoids a retarget boundary.
    fn post_emission_chain(funded: &Wallet, dir: &std::path::Path) -> Chain {
        let height = 34 * HALVING_INTERVAL_BLOCKS + 1; // not a multiple of 100
        assert_eq!(block_reward_stardust(height + 1), 0);
        let coinbase = Tx {
            amount: 100 * STARDUST_PER_VLTR,
            ..Tx::coinbase(funded.address(), height, 0)
        };
        let mut tip = Block {
            height,
            prev_hash: Block::genesis().hash,
            timestamp: now_unix_seconds(),
            nonce: 0,
            difficulty: 1,
            txs: vec![coinbase],
            hash: String::new(),
        };
        tip.hash = tip.compute_hash();
        Chain::from_blocks_unchecked(vec![Block::genesis(), tip], dir.join("chain.json"))
    }

    #[test]
    fn auto_mine_tick_mines_while_rewards_remain() {
        let dir = temp_data_dir();
        let chain = Mutex::new(Chain::load(&dir).unwrap());
        let pool = Mutex::new(Mempool::new());
        let miner = Wallet::generate();

        assert!(should_mine(&chain.lock().unwrap(), &pool.lock().unwrap()));
        let block = auto_mine_tick(&chain, &pool, &miner.address(), 10)
            .expect("reward available, must mine")
            .unwrap();
        assert_eq!(block.height, 1);
        assert_eq!(chain.lock().unwrap().height(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_mine_tick_skips_when_reward_zero_and_mempool_empty() {
        let dir = temp_data_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let sender = Wallet::generate();
        let chain = Mutex::new(post_emission_chain(&sender, &dir));
        let pool = Mutex::new(Mempool::new());
        let miner = Wallet::generate();

        assert!(!should_mine(&chain.lock().unwrap(), &pool.lock().unwrap()));
        assert!(auto_mine_tick(&chain, &pool, &miner.address(), 10).is_none());
        let height_before = 34 * HALVING_INTERVAL_BLOCKS + 1;
        assert_eq!(
            chain.lock().unwrap().height(),
            height_before,
            "no block mined"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_mine_tick_mines_fee_only_block_when_txs_pending() {
        let dir = temp_data_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let sender = Wallet::generate();
        let chain = Mutex::new(post_emission_chain(&sender, &dir));
        let pool = Mutex::new(Mempool::new());
        let miner = Wallet::generate();

        // A fee-paying tx makes mining worthwhile even with zero reward.
        let recipient = Wallet::generate().address();
        let tx = transfer(&sender, &recipient, 10, STARDUST_PER_VLTR, 0);
        pool.lock()
            .unwrap()
            .add_tx(tx.clone(), &chain.lock().unwrap())
            .unwrap();

        let block = auto_mine_tick(&chain, &pool, &miner.address(), 10)
            .expect("pending tx, must mine")
            .unwrap();
        assert_eq!(block.txs.len(), 2);
        assert_eq!(block.txs[1], tx);
        // Coinbase pays fees only: zero new issuance.
        assert_eq!(block.txs[0].amount, STARDUST_PER_VLTR);
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        assert_eq!(
            chain.lock().unwrap().balance(&miner.address()),
            STARDUST_PER_VLTR,
            "miner earned the fee and nothing else"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mined_block_rejected_if_exceeds_cap() {
        let dir = temp_data_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let miner = Wallet::generate();

        // Fabricate a chain whose recorded issuance sits 10 VLTR under the
        // cap - less than the 100 VLTR reward the next block would claim.
        let genesis = Block::genesis();
        let near_cap = {
            let coinbase = Tx {
                amount: MAX_SUPPLY_STARDUST - 10 * STARDUST_PER_VLTR,
                ..Tx::coinbase(miner.address(), 1, 0)
            };
            let mut block = Block {
                height: 1,
                prev_hash: genesis.hash.clone(),
                timestamp: now_unix_seconds(),
                nonce: 0,
                // Difficulty 1 keeps the next block's VeltrisHash grind cheap;
                // this fabricated tip is never itself proof-of-work validated.
                difficulty: 1,
                txs: vec![coinbase],
                hash: String::new(),
            };
            block.hash = block.compute_hash();
            block
        };
        let mut chain =
            Chain::from_blocks_unchecked(vec![genesis, near_cap], dir.join("chain.json"));
        let mut pool = Mempool::new();

        let result = mine_next_block(&mut chain, &mut pool, &miner.address(), 10);
        assert!(matches!(result, Err(ChainError::SupplyCapExceeded)));
        assert_eq!(chain.height(), 1, "rejected block never enters the chain");
        assert!(chain.total_supply() <= MAX_SUPPLY_STARDUST);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
