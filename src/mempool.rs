//! Mempool: pending transactions awaiting inclusion in a block.
//!
//! Admission re-checks everything a block would: signature validity, nonce
//! sequencing (continuing from the sender's confirmed nonce through its
//! already-pending txs), and affordability (confirmed balance minus the
//! sender's already-pending spends). Selection is highest-fee-first, but a
//! sender's transactions are only released in nonce order so the resulting
//! block always validates.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::chain::Chain;
use crate::types::{Block, Tx, TxError};

/// Errors produced when a transaction is offered to the mempool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MempoolError {
    /// The transaction failed [`Tx::verify`] (bad signature, malformed, ...).
    InvalidTx(TxError),
    /// Coinbase transactions are created by miners, never relayed.
    CoinbaseNotAllowed,
    /// A transaction with the same id is already pending.
    DuplicateTx,
    /// The nonce does not continue the sender's confirmed + pending sequence.
    WrongNonce { expected: u64, got: u64 },
    /// Confirmed balance minus pending spends cannot cover amount + fee.
    InsufficientBalance { available: u64, required: u64 },
    /// The fee is below the node's minimum relay fee (anti-spam policy).
    FeeBelowMinimum { min: u64, got: u64 },
    /// The sender already has the maximum pending transactions allowed.
    TooManyForAddress { max: usize },
    /// The mempool is full and this tx does not outbid the cheapest pending
    /// transaction, so there is no room to admit it.
    MempoolFull { capacity: usize },
}

impl fmt::Display for MempoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MempoolError::InvalidTx(err) => write!(f, "invalid transaction: {err}"),
            MempoolError::CoinbaseNotAllowed => {
                write!(f, "coinbase transactions cannot enter the mempool")
            }
            MempoolError::DuplicateTx => write!(f, "transaction is already pending"),
            MempoolError::WrongNonce { expected, got } => {
                write!(f, "wrong nonce: expected {expected}, got {got}")
            }
            MempoolError::InsufficientBalance {
                available,
                required,
            } => write!(
                f,
                "insufficient balance: {available} Stardust available, {required} required"
            ),
            MempoolError::FeeBelowMinimum { min, got } => write!(
                f,
                "fee below minimum relay fee: {got} Stardust offered, {min} required"
            ),
            MempoolError::TooManyForAddress { max } => write!(
                f,
                "address already has the maximum {max} pending transactions"
            ),
            MempoolError::MempoolFull { capacity } => write!(
                f,
                "mempool is full ({capacity} txs) and the fee does not outbid the cheapest tx"
            ),
        }
    }
}

impl std::error::Error for MempoolError {}

/// Default cap on the total number of pending transactions.
pub const DEFAULT_MAX_MEMPOOL_TXS: usize = 10_000;

/// Default cap on pending transactions from any single sender address.
pub const DEFAULT_MAX_MEMPOOL_PER_ADDRESS: usize = 100;

/// Default minimum relay fee: 0.000001 VLTR = 100 Stardust.
pub const DEFAULT_MIN_RELAY_FEE: u64 = 100;

/// Anti-spam limits enforced by [`Mempool::add_tx`]. A running node builds
/// this from its config/CLI (falling back to the `DEFAULT_*` constants);
/// [`MempoolPolicy::unlimited`] disables every limit for internal/test pools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MempoolPolicy {
    /// Maximum number of pending transactions held at once.
    pub max_pending: usize,
    /// Maximum pending transactions from any single sender address.
    pub max_per_address: usize,
    /// Minimum fee (Stardust) a transaction must pay to be admitted.
    pub min_relay_fee: u64,
}

impl MempoolPolicy {
    /// The spec default policy for a running node.
    pub const fn defaults() -> Self {
        MempoolPolicy {
            max_pending: DEFAULT_MAX_MEMPOOL_TXS,
            max_per_address: DEFAULT_MAX_MEMPOOL_PER_ADDRESS,
            min_relay_fee: DEFAULT_MIN_RELAY_FEE,
        }
    }

    /// No limits at all: any nonzero-count pool, no per-address cap, no
    /// minimum fee. Used by [`Mempool::new`] and by tests that predate the
    /// anti-spam policy.
    pub const fn unlimited() -> Self {
        MempoolPolicy {
            max_pending: usize::MAX,
            max_per_address: usize::MAX,
            min_relay_fee: 0,
        }
    }
}

impl Default for MempoolPolicy {
    fn default() -> Self {
        MempoolPolicy::defaults()
    }
}

/// Pool of valid, pending transactions keyed by tx id.
///
/// `sent_count` and `sent_spend` are per-sender aggregates maintained
/// incrementally so admission checks are O(1) instead of scanning the whole
/// pool. They are a performance cache only — every value equals what a full
/// scan of `txs` would compute, and the mempool is never serialized, so this
/// changes no consensus, wire, or on-disk behaviour.
#[derive(Debug)]
pub struct Mempool {
    txs: HashMap<String, Tx>,
    /// Pending tx count per sender address (== number of pending txs from it).
    sent_count: HashMap<String, u64>,
    /// Pending committed spend (Σ amount+fee) per sender address, in Stardust.
    sent_spend: HashMap<String, u64>,
    policy: MempoolPolicy,
}

impl Default for Mempool {
    fn default() -> Self {
        Mempool::new()
    }
}

impl Mempool {
    /// An empty mempool with no anti-spam limits. A node that wants to
    /// enforce policy uses [`Mempool::with_policy`] instead.
    pub fn new() -> Self {
        Mempool::with_policy(MempoolPolicy::unlimited())
    }

    /// An empty mempool that enforces `policy` on every admission.
    pub fn with_policy(policy: MempoolPolicy) -> Self {
        Mempool {
            txs: HashMap::new(),
            sent_count: HashMap::new(),
            sent_spend: HashMap::new(),
            policy,
        }
    }

    /// Insert an admitted tx and update the per-sender aggregates. `id` is the
    /// tx id (the map key), passed in so it is not recomputed. Callers must have
    /// already validated the tx (non-coinbase, no overflow).
    fn insert_tx(&mut self, id: String, tx: Tx) {
        let cost = tx.total_cost().expect("admitted txs never overflow");
        *self.sent_count.entry(tx.from.clone()).or_insert(0) += 1;
        *self.sent_spend.entry(tx.from.clone()).or_insert(0) += cost;
        self.txs.insert(id, tx);
    }

    /// Remove a tx by id, updating the per-sender aggregates. Returns it if present.
    fn remove_tx(&mut self, id: &str) -> Option<Tx> {
        let tx = self.txs.remove(id)?;
        let cost = tx.total_cost().expect("admitted txs never overflow");
        if let Some(c) = self.sent_count.get_mut(&tx.from) {
            *c -= 1;
            if *c == 0 {
                self.sent_count.remove(&tx.from);
            }
        }
        if let Some(s) = self.sent_spend.get_mut(&tx.from) {
            *s -= cost;
            if *s == 0 {
                self.sent_spend.remove(&tx.from);
            }
        }
        Some(tx)
    }

    /// The anti-spam limits this mempool enforces.
    pub fn policy(&self) -> MempoolPolicy {
        self.policy
    }

    /// Number of pending transactions.
    pub fn pending_count(&self) -> usize {
        self.txs.len()
    }

    /// True if a transaction with this id is pending.
    pub fn contains(&self, tx_id: &str) -> bool {
        self.txs.contains_key(tx_id)
    }

    /// The pending transaction with this id, if any.
    pub fn get(&self, tx_id: &str) -> Option<&Tx> {
        self.txs.get(tx_id)
    }

    /// All pending transactions (no particular order).
    pub fn pending_txs(&self) -> Vec<&Tx> {
        self.txs.values().collect()
    }

    /// Net pending impact on `address` in Stardust (positive: incoming,
    /// negative: outgoing amount + fees). The projected balance of an
    /// address is `chain.balance(address) as i128 + pending_balance(address)`.
    pub fn pending_balance(&self, address: &str) -> i128 {
        let mut delta: i128 = 0;
        for tx in self.txs.values() {
            if tx.to == address {
                delta += i128::from(tx.amount);
            }
            if tx.from == address {
                delta -= i128::from(tx.total_cost().expect("admitted txs never overflow"));
            }
        }
        delta
    }

    /// Total Stardust (amount + fee) the sender has committed in pending txs.
    /// O(1) via the `sent_spend` aggregate (equals a full scan of `txs`).
    fn pending_spend(&self, address: &str) -> u64 {
        self.sent_spend.get(address).copied().unwrap_or(0)
    }

    /// Number of pending transactions sent by `address`. O(1) via `sent_count`.
    fn pending_sent(&self, address: &str) -> u64 {
        self.sent_count.get(address).copied().unwrap_or(0)
    }

    /// Id and fee of the lowest-fee pending transaction, used to decide
    /// eviction when the pool is full. Ties break toward the newer tx, so an
    /// older cheap tx is evicted first. `None` only when the pool is empty.
    fn cheapest(&self) -> Option<(String, u64)> {
        self.txs
            .values()
            .min_by(|a, b| {
                a.fee
                    .cmp(&b.fee)
                    .then_with(|| b.timestamp.cmp(&a.timestamp))
                    .then_with(|| b.id().cmp(&a.id()))
            })
            .map(|tx| (tx.id(), tx.fee))
    }

    /// The nonce the next transaction from `address` must use, continuing
    /// the sequence across confirmed txs and this pool's pending txs.
    pub fn next_nonce(&self, chain: &Chain, address: &str) -> u64 {
        chain.account_nonce(address) + self.pending_sent(address)
    }

    /// Stardust `address` can still spend right now: its confirmed balance
    /// minus what its already-pending transactions have committed. This is the
    /// exact affordability figure [`Mempool::add_tx`] enforces, so a scheduler
    /// that keeps a sender's planned spend within this value never triggers an
    /// insufficient-balance rejection.
    pub fn spendable(&self, chain: &Chain, address: &str) -> u64 {
        chain
            .balance(address)
            .saturating_sub(self.pending_spend(address))
    }

    /// Offer a transaction to the pool, validating it against confirmed
    /// chain state and the pool's own pending spends.
    pub fn add_tx(&mut self, tx: Tx, chain: &Chain) -> Result<(), MempoolError> {
        if tx.is_coinbase() {
            return Err(MempoolError::CoinbaseNotAllowed);
        }

        // Signature, addresses, amount.
        tx.verify().map_err(MempoolError::InvalidTx)?;

        // Anti-spam: reject fees below the minimum relay fee.
        if tx.fee < self.policy.min_relay_fee {
            return Err(MempoolError::FeeBelowMinimum {
                min: self.policy.min_relay_fee,
                got: tx.fee,
            });
        }

        // Compute the tx id once (it is the map key and was previously hashed
        // twice per admission).
        let txid = tx.id();

        // Duplicate id.
        if self.txs.contains_key(&txid) {
            return Err(MempoolError::DuplicateTx);
        }

        // Nonce continues the confirmed + pending sequence.
        let expected = self.next_nonce(chain, &tx.from);
        if tx.nonce != expected {
            return Err(MempoolError::WrongNonce {
                expected,
                got: tx.nonce,
            });
        }

        // Anti-spam: cap the pending transactions from any one address.
        if self.pending_sent(&tx.from) as usize >= self.policy.max_per_address {
            return Err(MempoolError::TooManyForAddress {
                max: self.policy.max_per_address,
            });
        }

        // Affordability: confirmed balance minus already-pending spends.
        let required = tx.total_cost().ok_or(MempoolError::InsufficientBalance {
            available: chain.balance(&tx.from),
            required: u64::MAX,
        })?;
        let available = chain
            .balance(&tx.from)
            .saturating_sub(self.pending_spend(&tx.from));
        if available < required {
            return Err(MempoolError::InsufficientBalance {
                available,
                required,
            });
        }

        // Anti-spam: if the pool is at capacity, admit this tx only by
        // evicting the cheapest pending tx, and only if this one pays more.
        if self.txs.len() >= self.policy.max_pending {
            match self.cheapest() {
                Some((evict_id, low_fee)) if tx.fee > low_fee => {
                    self.remove_tx(&evict_id);
                }
                _ => {
                    return Err(MempoolError::MempoolFull {
                        capacity: self.policy.max_pending,
                    });
                }
            }
        }

        self.insert_tx(txid, tx);
        Ok(())
    }

    /// Select up to `max_txs` transactions for a new block, highest fee
    /// first. A sender's transactions are only released in nonce order, so a
    /// high-fee tx waits for its lower-nonce predecessors.
    pub fn select_for_block(&self, max_txs: usize) -> Vec<Tx> {
        // The map key IS the tx id, so we carry (id, tx) pairs and never
        // recompute `tx.id()` (a SHA-256) in the sort or the readiness scans —
        // the ordering and selection are byte-for-byte identical to hashing.
        let mut by_fee: Vec<(&String, &Tx)> = self.txs.iter().collect();
        by_fee.sort_by(|(ia, a), (ib, b)| {
            b.fee
                .cmp(&a.fee)
                .then_with(|| a.timestamp.cmp(&b.timestamp))
                .then_with(|| ia.cmp(ib))
        });

        // Readiness gate: a tx is ready once every pending lower-nonce tx from
        // the same sender is selected. Track this with a per-tx blocker count
        // (# unselected same-sender lower-nonce txs), decremented as blockers
        // are selected — identical to the previous O(n) rescan, but linear.
        let mut blockers: HashMap<&String, usize> = HashMap::with_capacity(by_fee.len());
        // Per sender: its pending txs as (nonce, id), sorted by nonce.
        let mut by_sender: HashMap<&str, Vec<(u64, &String)>> = HashMap::new();
        for (id, tx) in &by_fee {
            by_sender
                .entry(tx.from.as_str())
                .or_default()
                .push((tx.nonce, id));
        }
        for list in by_sender.values_mut() {
            list.sort_by_key(|(nonce, _)| *nonce);
            for (rank, (_, id)) in list.iter().enumerate() {
                blockers.insert(*id, rank); // rank == # lower-nonce same-sender txs
            }
        }

        let mut selected: Vec<Tx> = Vec::new();
        let mut selected_ids: HashSet<&String> = HashSet::new();
        loop {
            let before = selected.len();
            for (id, tx) in &by_fee {
                if selected.len() >= max_txs {
                    break;
                }
                if selected_ids.contains(id) {
                    continue;
                }
                if blockers.get(id).copied().unwrap_or(0) == 0 {
                    selected_ids.insert(id);
                    selected.push((*tx).clone());
                    // Unblock same-sender higher-nonce txs.
                    if let Some(list) = by_sender.get(tx.from.as_str()) {
                        for (nonce, other_id) in list {
                            if *nonce > tx.nonce {
                                if let Some(b) = blockers.get_mut(other_id) {
                                    *b = b.saturating_sub(1);
                                }
                            }
                        }
                    }
                }
            }
            if selected.len() == before || selected.len() >= max_txs {
                break;
            }
        }
        selected
    }

    /// Drop every pending transaction that was confirmed in `block`. Call
    /// after the chain accepts a block.
    pub fn remove_confirmed(&mut self, block: &Block) {
        for tx in &block.txs {
            self.remove_tx(&tx.id());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STARDUST_PER_VLTR;
    use crate::wallet::Wallet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_data_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_mempool_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn mine_next(chain: &Chain, miner: &Wallet, txs: Vec<Tx>) -> Block {
        let height = chain.height() + 1;
        let fees: u64 = txs.iter().map(|tx| tx.fee).sum();
        let mut all = vec![Tx::coinbase(miner.address(), height, fees)];
        all.extend(txs);
        Block::mine_with_pow(
            height,
            chain.tip().hash.clone(),
            all,
            chain.next_difficulty(),
            chain.network().pow_algorithm(),
        )
    }

    /// A chain where `wallet` has mined one block and holds 100 VLTR.
    fn funded_chain(wallet: &Wallet) -> (Chain, PathBuf) {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let block = mine_next(&chain, wallet, vec![]);
        chain.add_block(block).unwrap();
        (chain, dir)
    }

    /// Regression (Phase 53): the O(1) per-sender aggregates must always equal a
    /// full scan of `txs`, across admissions, evictions, and confirmations.
    #[test]
    fn sent_aggregates_match_full_scan() {
        let sender = Wallet::generate();
        let (mut chain, dir) = funded_chain(&sender);
        // Fund a second sender too, so two addresses are tracked.
        let sender2 = Wallet::generate();
        let block = mine_next(&chain, &sender2, vec![]);
        chain.add_block(block).unwrap();
        let to = Wallet::generate().address();

        let mut pool = Mempool::new();
        // Kept so the block below confirms this exact tx: a tx's id covers its
        // creation second, so rebuilding it could name a different tx.
        let first = transfer(&sender, &to, 1, 1, 0);
        pool.add_tx(first.clone(), &chain).unwrap();
        for n in 1..5u64 {
            pool.add_tx(transfer(&sender, &to, 1, 1, n), &chain)
                .unwrap();
        }
        for n in 0..3u64 {
            pool.add_tx(transfer(&sender2, &to, 1, 2, n), &chain)
                .unwrap();
        }
        let check = |pool: &Mempool| {
            for addr in [sender.address(), sender2.address()] {
                let scan_count = pool.txs.values().filter(|t| t.from == addr).count() as u64;
                let scan_spend: u64 = pool
                    .txs
                    .values()
                    .filter(|t| t.from == addr)
                    .map(|t| t.total_cost().unwrap())
                    .sum();
                assert_eq!(
                    pool.pending_sent(&addr),
                    scan_count,
                    "count aggregate drifted"
                );
                assert_eq!(
                    pool.pending_spend(&addr),
                    scan_spend,
                    "spend aggregate drifted"
                );
            }
        };
        check(&pool);

        // Confirm a block carrying the first sender's nonce-0 tx; aggregates
        // must follow.
        let confirmed = mine_next(&chain, &sender, vec![first]);
        pool.remove_confirmed(&confirmed);
        check(&pool);
        assert_eq!(pool.pending_sent(&sender.address()), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression (Phase 53): select_for_block still releases a sender's txs in
    /// strict nonce order after the readiness rewrite (no tx.id() rehashing).
    #[test]
    fn select_preserves_nonce_order_after_optimization() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let to = Wallet::generate().address();
        let mut pool = Mempool::new();
        // Varied fees so a fee-only sort would reorder; nonces admitted in order.
        for (n, fee) in [(0u64, 1u64), (1, 50), (2, 5), (3, 99), (4, 2)] {
            pool.add_tx(transfer(&sender, &to, 1, fee, n), &chain)
                .unwrap();
        }
        let selected = pool.select_for_block(100);
        let nonces: Vec<u64> = selected.iter().map(|t| t.nonce).collect();
        assert_eq!(
            nonces,
            vec![0, 1, 2, 3, 4],
            "sender txs not released in nonce order"
        );
        let _ = std::fs::remove_dir_all(&dir);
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
    fn accept_valid_tx() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        let tx = transfer(&sender, &recipient, 10, 5, 0);
        assert_eq!(pool.add_tx(tx.clone(), &chain), Ok(()));
        assert_eq!(pool.pending_count(), 1);
        assert!(pool.contains(&tx.id()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_duplicate_tx() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        let tx = transfer(&sender, &recipient, 10, 5, 0);
        pool.add_tx(tx.clone(), &chain).unwrap();
        assert_eq!(pool.add_tx(tx, &chain), Err(MempoolError::DuplicateTx));
        assert_eq!(pool.pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_bad_signature() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        let mut tx = transfer(&sender, &recipient, 10, 5, 0);
        tx.amount += 1; // break the signature
        assert_eq!(
            pool.add_tx(tx, &chain),
            Err(MempoolError::InvalidTx(TxError::BadSignature))
        );
        assert_eq!(pool.pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_insufficient_balance() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender); // holds 100 VLTR
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        // Single tx beyond the confirmed balance.
        let too_big = transfer(&sender, &recipient, 200, 0, 0);
        assert!(matches!(
            pool.add_tx(too_big, &chain),
            Err(MempoolError::InsufficientBalance { .. })
        ));

        // Two txs that individually fit but together overspend: the second
        // must be rejected against balance-after-pending-spends.
        pool.add_tx(transfer(&sender, &recipient, 60, 0, 0), &chain)
            .unwrap();
        let second = transfer(&sender, &recipient, 60, 0, 1);
        assert!(matches!(
            pool.add_tx(second, &chain),
            Err(MempoolError::InsufficientBalance { .. })
        ));
        assert_eq!(pool.pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_wrong_nonce() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        // Confirmed nonce is 0; a jump to 5 is rejected.
        let jumped = transfer(&sender, &recipient, 1, 0, 5);
        assert_eq!(
            pool.add_tx(jumped, &chain),
            Err(MempoolError::WrongNonce {
                expected: 0,
                got: 5
            })
        );

        // After one pending tx (nonce 0), reusing nonce 0 is rejected.
        pool.add_tx(transfer(&sender, &recipient, 1, 0, 0), &chain)
            .unwrap();
        let reused = transfer(&sender, &recipient, 2, 0, 0);
        assert_eq!(
            pool.add_tx(reused, &chain),
            Err(MempoolError::WrongNonce {
                expected: 1,
                got: 0
            })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_highest_fee_first() {
        let (a, b, c) = (Wallet::generate(), Wallet::generate(), Wallet::generate());
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        for miner in [&a, &b, &c] {
            let block = mine_next(&chain, miner, vec![]);
            chain.add_block(block).unwrap();
        }
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();
        pool.add_tx(transfer(&a, &recipient, 1, 5, 0), &chain)
            .unwrap();
        pool.add_tx(transfer(&b, &recipient, 1, 50, 0), &chain)
            .unwrap();
        pool.add_tx(transfer(&c, &recipient, 1, 20, 0), &chain)
            .unwrap();

        let selected = pool.select_for_block(10);
        let fees: Vec<u64> = selected.iter().map(|tx| tx.fee).collect();
        assert_eq!(fees, vec![50, 20, 5]);

        // Limit respected: only the two best fees.
        let top_two: Vec<u64> = pool.select_for_block(2).iter().map(|tx| tx.fee).collect();
        assert_eq!(top_two, vec![50, 20]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_sender_released_in_nonce_order() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        // Low-fee nonce 0, high-fee nonce 1: nonce 0 must still come first.
        pool.add_tx(transfer(&sender, &recipient, 1, 1, 0), &chain)
            .unwrap();
        pool.add_tx(transfer(&sender, &recipient, 1, 100, 1), &chain)
            .unwrap();

        let selected = pool.select_for_block(10);
        let nonces: Vec<u64> = selected.iter().map(|tx| tx.nonce).collect();
        assert_eq!(nonces, vec![0, 1]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_confirmed_tx_after_block() {
        let sender = Wallet::generate();
        let (mut chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        let tx = transfer(&sender, &recipient, 10, 5, 0);
        pool.add_tx(tx.clone(), &chain).unwrap();
        assert_eq!(pool.pending_balance(&recipient), i128::from(tx.amount));

        // Mine the pending txs into a block and accept it.
        let miner = Wallet::generate();
        let block = mine_next(&chain, &miner, pool.select_for_block(10));
        chain.add_block(block.clone()).unwrap();
        pool.remove_confirmed(&block);

        assert_eq!(pool.pending_count(), 0);
        assert_eq!(pool.pending_balance(&recipient), 0);
        assert_eq!(chain.balance(&recipient), 10 * STARDUST_PER_VLTR);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A chain where each wallet has mined one block (holds 100 VLTR).
    fn funded_chain_for(wallets: &[&Wallet]) -> (Chain, PathBuf) {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        for w in wallets {
            let block = mine_next(&chain, w, vec![]);
            chain.add_block(block).unwrap();
        }
        (chain, dir)
    }

    #[test]
    fn rejects_fee_below_minimum_relay_fee() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::with_policy(MempoolPolicy {
            min_relay_fee: 1_000,
            ..MempoolPolicy::unlimited()
        });

        // Below the floor: rejected, pool untouched.
        let cheap = transfer(&sender, &recipient, 1, 999, 0);
        assert_eq!(
            pool.add_tx(cheap, &chain),
            Err(MempoolError::FeeBelowMinimum {
                min: 1_000,
                got: 999,
            })
        );
        assert_eq!(pool.pending_count(), 0);

        // Exactly the floor is accepted.
        let ok = transfer(&sender, &recipient, 1, 1_000, 0);
        assert_eq!(pool.add_tx(ok, &chain), Ok(()));
        assert_eq!(pool.pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_per_address_limit() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::with_policy(MempoolPolicy {
            max_per_address: 2,
            ..MempoolPolicy::unlimited()
        });

        // Two pending txs from this sender are allowed.
        pool.add_tx(transfer(&sender, &recipient, 1, 1, 0), &chain)
            .unwrap();
        pool.add_tx(transfer(&sender, &recipient, 1, 1, 1), &chain)
            .unwrap();

        // The third (next in nonce order) trips the per-address cap.
        let third = transfer(&sender, &recipient, 1, 1, 2);
        assert_eq!(
            pool.add_tx(third, &chain),
            Err(MempoolError::TooManyForAddress { max: 2 })
        );
        assert_eq!(pool.pending_count(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn full_mempool_evicts_lower_fee_and_rejects_lower_bids() {
        let (a, b, c) = (Wallet::generate(), Wallet::generate(), Wallet::generate());
        let (chain, dir) = funded_chain_for(&[&a, &b, &c]);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::with_policy(MempoolPolicy {
            max_pending: 2,
            ..MempoolPolicy::unlimited()
        });

        // Fill the pool to its capacity of two.
        let tx_a = transfer(&a, &recipient, 1, 10, 0);
        let tx_b = transfer(&b, &recipient, 1, 20, 0);
        pool.add_tx(tx_a.clone(), &chain).unwrap();
        pool.add_tx(tx_b.clone(), &chain).unwrap();
        assert_eq!(pool.pending_count(), 2);

        // A tx that does not outbid the cheapest (fee 10) is rejected; the
        // pool is unchanged.
        let low = transfer(&c, &recipient, 1, 5, 0);
        assert_eq!(
            pool.add_tx(low, &chain),
            Err(MempoolError::MempoolFull { capacity: 2 })
        );
        assert_eq!(pool.pending_count(), 2);
        assert!(pool.contains(&tx_a.id()));

        // A higher-fee tx evicts the cheapest (tx_a, fee 10) and takes its slot.
        let high = transfer(&c, &recipient, 1, 15, 0);
        assert_eq!(pool.add_tx(high.clone(), &chain), Ok(()));
        assert_eq!(pool.pending_count(), 2);
        assert!(pool.contains(&high.id()), "higher-fee tx admitted");
        assert!(pool.contains(&tx_b.id()), "the pricier existing tx stays");
        assert!(!pool.contains(&tx_a.id()), "cheapest tx was evicted");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_and_unlimited_policies() {
        // The node default matches the spec anti-spam values.
        let d = MempoolPolicy::default();
        assert_eq!(d.max_pending, 10_000);
        assert_eq!(d.max_per_address, 100);
        assert_eq!(d.min_relay_fee, 100); // 0.000001 VLTR

        // Mempool::new() is permissive so nothing is rejected on fee/count.
        assert_eq!(Mempool::new().policy(), MempoolPolicy::unlimited());
    }

    #[test]
    fn pending_balance_tracks_both_directions() {
        let sender = Wallet::generate();
        let (chain, dir) = funded_chain(&sender);
        let recipient = Wallet::generate().address();
        let mut pool = Mempool::new();

        let tx = transfer(&sender, &recipient, 10, 5, 0);
        let cost = i128::from(tx.total_cost().unwrap());
        pool.add_tx(tx, &chain).unwrap();

        assert_eq!(pool.pending_balance(&sender.address()), -cost);
        assert_eq!(
            pool.pending_balance(&recipient),
            i128::from(10 * STARDUST_PER_VLTR)
        );
        assert_eq!(pool.pending_balance("somebody-else"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
