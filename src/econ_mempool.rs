//! Deterministic transaction mempool for the frozen economic layer (Phase 112).
//!
//! **The mempool is not consensus.** It holds transactions that are *currently* valid
//! under the active economic chain so a future miner and relay layer can use them;
//! consensus ([`crate::econ_block`], [`crate::utxo`], [`crate::authorization`]) remains
//! the sole authority. This module changes **no** consensus rule: admission validates
//! each candidate by reusing [`crate::utxo::apply_block_authorized`] (authorization,
//! UTXO availability, amounts, no double-spend, locktime) against a per-transaction
//! UTXO view — it never re-implements or mutates any consensus state — plus a coinbase
//! maturity check (the frozen [`crate::econ_block::COINBASE_MATURITY`]) and mempool
//! *policy* (minimum relay fee, size, ancestor/descendant, and resource bounds).
//!
//! It is separate from the legacy account/nonce [`crate::mempool`], which serves the
//! incompatible legacy block/transaction stack.
//!
//! # Determinism
//!
//! Every ordering is deterministic and independent of insertion order: entries and
//! orphans live in [`BTreeMap`]s keyed by `txid`; ties in fee rate break by `txid`;
//! the block template is a deterministic dependency-respecting greedy selection. The
//! same set of transactions over the same active chain always yields the same mempool
//! and the same template.
//!
//! # Scope
//!
//! In-memory only (nothing is persisted; a restart begins empty). No relay is
//! performed — only the *interfaces* a relay layer will use are exposed
//! ([`Mempool::pending_relay`], [`Mempool::contains`], [`Mempool::get`]). Actual relay
//! is Phase 113.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use crate::block_body::{BlockBody, MAX_BLOCK_BODY_BYTES, Transaction, TxOutput};
use crate::econ_block::COINBASE_MATURITY;
use crate::utxo::{BlockAuthError, OutPoint, Utxo, UtxoSet, apply_block_authorized};

/// A transaction identity (`txid`).
pub type Txid = [u8; 32];

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Deterministic mempool policy limits.
#[derive(Clone, Copy, Debug)]
pub struct MempoolConfig {
    /// Maximum total serialized bytes of admitted (non-orphan) transactions.
    pub max_bytes: usize,
    /// Maximum number of admitted transactions.
    pub max_txs: usize,
    /// Minimum relay fee rate, in Stardust per serialized byte.
    pub min_relay_fee_rate: u64,
    /// Maximum serialized size of a single transaction.
    pub max_tx_bytes: usize,
    /// Maximum number of in-mempool ancestors of a transaction (including itself).
    pub max_ancestors: usize,
    /// Maximum number of in-mempool descendants any ancestor may accrue.
    pub max_descendants: usize,
    /// Maximum number of buffered orphan transactions.
    pub max_orphans: usize,
    /// Maximum total serialized bytes of buffered orphans.
    pub max_orphan_bytes: usize,
    /// Orphan lifetime in logical ticks (one tick per admission call).
    pub orphan_expiry_ticks: u64,
    /// Maximum serialized weight of a block template's transactions (excludes the
    /// coinbase the miner adds).
    pub max_block_weight: usize,
    /// Maximum number of transactions in a block template.
    pub max_block_txs: usize,
}

impl Default for MempoolConfig {
    fn default() -> MempoolConfig {
        MempoolConfig {
            max_bytes: 300_000_000,
            max_txs: 100_000,
            min_relay_fee_rate: 1,
            max_tx_bytes: MAX_BLOCK_BODY_BYTES,
            max_ancestors: 25,
            max_descendants: 25,
            max_orphans: 100,
            max_orphan_bytes: 20 * 1024 * 1024,
            orphan_expiry_ticks: 600,
            max_block_weight: MAX_BLOCK_BODY_BYTES - 10_000,
            max_block_txs: 10_000,
        }
    }
}

impl MempoolConfig {
    /// Small bounds for exercising limits in tests.
    pub fn testing() -> MempoolConfig {
        MempoolConfig {
            max_bytes: 100_000,
            max_txs: 50,
            min_relay_fee_rate: 1,
            max_tx_bytes: MAX_BLOCK_BODY_BYTES,
            max_ancestors: 5,
            max_descendants: 5,
            max_orphans: 8,
            max_orphan_bytes: 100_000,
            orphan_expiry_ticks: 10,
            max_block_weight: 2_000,
            max_block_txs: 10,
        }
    }
}

// ---------------------------------------------------------------------------
// Errors & results
// ---------------------------------------------------------------------------

/// Why a transaction was not admitted. Every class is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MempoolError {
    /// The transaction is already in the mempool.
    Duplicate,
    /// An input is already spent by another mempool transaction.
    DoubleSpend { conflict: Txid },
    /// One or more inputs are unavailable and the transaction cannot be orphaned.
    MissingInputs,
    /// The fee is below the minimum relay fee for the transaction's size.
    InsufficientFee { fee: u64, min: u64 },
    /// The serialized transaction exceeds the per-transaction size limit.
    Oversized { size: usize, max: usize },
    /// Admitting would exceed the ancestor limit.
    TooManyAncestors { count: usize, max: usize },
    /// Admitting would exceed a descendant limit.
    TooManyDescendants { count: usize, max: usize },
    /// A non-coinbase input failed cryptographic authorization.
    InvalidAuthorization,
    /// The transaction is economically invalid under the active chain (amounts,
    /// locktime, immature coinbase spend, …).
    EconomicallyInvalid(String),
    /// A mempool resource bound was exhausted.
    ResourceLimit(String),
    /// Admitting would create an ancestor cycle (structurally impossible; defensive).
    Cycle,
    /// The transaction is not canonically serialized.
    NonCanonical,
    /// A coinbase transaction was offered (the mempool holds none).
    IsCoinbase,
}

impl core::fmt::Display for MempoolError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for MempoolError {}

/// The outcome of an admission attempt.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TxAdmissionResult {
    /// Accepted into the mempool.
    Accepted {
        /// The admitted transaction id.
        txid: Txid,
        /// Its fee in Stardust.
        fee: u64,
        /// Orphans this admission unblocked and promoted, in deterministic order.
        promoted: Vec<Txid>,
    },
    /// Held as an orphan because some inputs are not yet available.
    Orphan {
        /// The orphaned transaction id.
        txid: Txid,
        /// The unavailable input outpoints.
        missing: Vec<OutPoint>,
    },
}

/// A snapshot of pending relay inventory (Phase 113 will act on it).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TransactionRelaySet {
    /// Transaction ids eligible for relay, sorted (deterministic).
    pub txids: Vec<Txid>,
}

/// Aggregate mempool statistics.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct MempoolStats {
    /// Number of admitted transactions.
    pub tx_count: usize,
    /// Total serialized bytes of admitted transactions.
    pub total_bytes: usize,
    /// Number of buffered orphans.
    pub orphan_count: usize,
    /// Total serialized bytes of buffered orphans.
    pub orphan_bytes: usize,
}

// ---------------------------------------------------------------------------
// Entries
// ---------------------------------------------------------------------------

/// An admitted mempool transaction with its cached metadata and graph edges.
#[derive(Clone, Debug)]
pub struct MempoolEntry {
    /// The transaction.
    pub tx: Transaction,
    /// Its `txid`.
    pub txid: Txid,
    /// Serialized size in bytes.
    pub size: usize,
    /// Fee in Stardust (`Σinputs − Σoutputs`).
    pub fee: u64,
    /// In-mempool parents (transactions whose outputs this one spends).
    pub parents: BTreeSet<Txid>,
    /// In-mempool children (transactions that spend this one's outputs).
    pub children: BTreeSet<Txid>,
}

#[derive(Clone, Debug)]
struct OrphanEntry {
    tx: Transaction,
    size: usize,
    missing: Vec<OutPoint>,
    added_tick: u64,
}

// ---------------------------------------------------------------------------
// The mempool
// ---------------------------------------------------------------------------

/// A deterministic, in-memory transaction mempool.
#[derive(Debug)]
pub struct Mempool {
    config: MempoolConfig,
    chain_id: u32,
    /// Active-chain confirmed UTXO set (the mempool's view of spendable coins).
    confirmed: UtxoSet,
    /// Active-chain height (transactions target `confirmed_height + 1`).
    confirmed_height: u64,
    /// Admitted transactions, keyed by `txid` (deterministic iteration).
    entries: BTreeMap<Txid, MempoolEntry>,
    /// Outpoint → spending mempool `txid` (double-spend detection).
    spent: BTreeMap<OutPoint, Txid>,
    /// Outpoint → coin created by a mempool transaction (unconfirmed parents).
    outputs: BTreeMap<OutPoint, Utxo>,
    /// Buffered orphans, keyed by `txid`.
    orphans: BTreeMap<Txid, OrphanEntry>,
    total_bytes: usize,
    orphan_bytes: usize,
    /// Logical clock (one tick per admission call), for orphan lifetime.
    tick: u64,
}

impl Mempool {
    /// A new, empty mempool for `chain_id` (the sighash/network magic).
    pub fn new(config: MempoolConfig, chain_id: u32) -> Mempool {
        Mempool {
            config,
            chain_id,
            confirmed: UtxoSet::new(),
            confirmed_height: 0,
            entries: BTreeMap::new(),
            spent: BTreeMap::new(),
            outputs: BTreeMap::new(),
            orphans: BTreeMap::new(),
            total_bytes: 0,
            orphan_bytes: 0,
            tick: 0,
        }
    }

    // -- read accessors ----------------------------------------------------

    /// The number of admitted transactions.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Whether the mempool holds no admitted transactions.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
    /// Whether `txid` is an admitted transaction.
    pub fn contains(&self, txid: &Txid) -> bool {
        self.entries.contains_key(txid)
    }
    /// Whether `txid` is buffered as an orphan.
    pub fn contains_orphan(&self, txid: &Txid) -> bool {
        self.orphans.contains_key(txid)
    }
    /// The admitted transaction for `txid`, if any.
    pub fn get(&self, txid: &Txid) -> Option<&Transaction> {
        self.entries.get(txid).map(|e| &e.tx)
    }
    /// The full entry for `txid`, if admitted.
    pub fn entry(&self, txid: &Txid) -> Option<&MempoolEntry> {
        self.entries.get(txid)
    }
    /// Aggregate statistics.
    pub fn stats(&self) -> MempoolStats {
        MempoolStats {
            tx_count: self.entries.len(),
            total_bytes: self.total_bytes,
            orphan_count: self.orphans.len(),
            orphan_bytes: self.orphan_bytes,
        }
    }
    /// The active-chain height the mempool is tracking.
    pub fn confirmed_height(&self) -> u64 {
        self.confirmed_height
    }

    /// Pending relay inventory (sorted `txid`s). Phase 113 will act on it; this phase
    /// only exposes the interface.
    pub fn pending_relay(&self) -> TransactionRelaySet {
        TransactionRelaySet {
            txids: self.entries.keys().copied().collect(),
        }
    }

    #[cfg(feature = "experimental-ap1")]
    pub(crate) fn ap1_inventory(&self, after: Option<Txid>) -> Vec<Txid> {
        use std::ops::Bound::{Excluded, Unbounded};
        self.entries
            .range((after.map_or(Unbounded, Excluded), Unbounded))
            .take(128)
            .map(|(id, _)| *id)
            .collect()
    }

    /// The transitive in-mempool ancestors of `txid` (excluding it). Deterministic.
    pub fn ancestors(&self, txid: &Txid) -> BTreeSet<Txid> {
        let mut acc = BTreeSet::new();
        if let Some(e) = self.entries.get(txid) {
            self.collect_ancestors(&e.parents, &mut acc);
        }
        acc
    }

    /// The transitive in-mempool descendants of `txid` (excluding it). Deterministic.
    pub fn descendants(&self, txid: &Txid) -> BTreeSet<Txid> {
        let mut acc = BTreeSet::new();
        if let Some(e) = self.entries.get(txid) {
            let kids: BTreeSet<Txid> = e.children.clone();
            self.collect_descendants(&kids, &mut acc);
        }
        acc
    }

    /// Whether the ancestor graph contains a cycle (an invariant check; always
    /// `false` for a mempool built through [`admit`](Mempool::admit)).
    pub fn has_cycle(&self) -> bool {
        // Kahn's algorithm: a DAG fully reduces; a leftover means a cycle.
        let mut indeg: BTreeMap<Txid, usize> = self
            .entries
            .iter()
            .map(|(t, e)| (*t, e.parents.len()))
            .collect();
        let mut queue: Vec<Txid> = indeg
            .iter()
            .filter(|(_, d)| **d == 0)
            .map(|(t, _)| *t)
            .collect();
        let mut removed = 0usize;
        while let Some(t) = queue.pop() {
            removed += 1;
            if let Some(e) = self.entries.get(&t) {
                for c in &e.children {
                    if let Some(d) = indeg.get_mut(c) {
                        *d -= 1;
                        if *d == 0 {
                            queue.push(*c);
                        }
                    }
                }
            }
        }
        removed != self.entries.len()
    }

    // -- admission ---------------------------------------------------------

    /// Attempt to admit `tx` under the current active chain. On success, any orphans
    /// this transaction unblocks are promoted (recursively) and reported. An
    /// unavailable-input transaction is buffered as an orphan (bounded) and retried
    /// automatically when its parents arrive.
    pub fn admit(&mut self, tx: Transaction) -> Result<TxAdmissionResult, MempoolError> {
        self.tick = self.tick.wrapping_add(1);
        self.prune_expired_orphans();
        let outcome = self.admit_one(tx)?;
        match outcome {
            TxAdmissionResult::Accepted { txid, fee, .. } => {
                let promoted = self.process_orphans();
                Ok(TxAdmissionResult::Accepted {
                    txid,
                    fee,
                    promoted,
                })
            }
            other => Ok(other),
        }
    }

    /// Validate and insert exactly one transaction (no orphan cascade).
    fn admit_one(&mut self, tx: Transaction) -> Result<TxAdmissionResult, MempoolError> {
        let bytes = tx.serialize();
        if Transaction::deserialize(&bytes).ok().as_ref() != Some(&tx) {
            return Err(MempoolError::NonCanonical);
        }
        if tx.is_coinbase() {
            return Err(MempoolError::IsCoinbase);
        }
        let txid = tx.txid();
        if self.entries.contains_key(&txid) {
            return Err(MempoolError::Duplicate);
        }
        let size = bytes.len();
        if size > self.config.max_tx_bytes {
            return Err(MempoolError::Oversized {
                size,
                max: self.config.max_tx_bytes,
            });
        }

        // Resolve every input against (spent → conflict) / mempool outputs / confirmed.
        let mut resolved: Vec<(OutPoint, Utxo)> = Vec::with_capacity(tx.inputs.len());
        let mut parents: BTreeSet<Txid> = BTreeSet::new();
        let mut missing: Vec<OutPoint> = Vec::new();
        for inp in &tx.inputs {
            let op = OutPoint::new(inp.prev_txid, inp.prev_index);
            if let Some(conflict) = self.spent.get(&op) {
                return Err(MempoolError::DoubleSpend {
                    conflict: *conflict,
                });
            } else if let Some(coin) = self.outputs.get(&op) {
                parents.insert(inp.prev_txid);
                resolved.push((op, coin.clone()));
            } else if let Some(coin) = self.confirmed.get(&op) {
                resolved.push((op, coin.clone()));
            } else {
                missing.push(op);
            }
        }

        if !missing.is_empty() {
            // Unavailable inputs: buffer as an orphan, or reject if we cannot.
            if self.try_buffer_orphan(tx, txid, size, &missing) {
                return Ok(TxAdmissionResult::Orphan { txid, missing });
            }
            return Err(MempoolError::MissingInputs);
        }

        // Reuse the frozen validator: wrap the candidate with a synthetic coinbase and
        // validate authorization + UTXO transitions + amounts + locktime against a
        // minimal view of exactly this transaction's inputs.
        let mut view = UtxoSet::new();
        for (op, coin) in &resolved {
            view.insert(*op, coin.clone());
        }
        let next_height = self.confirmed_height + 1;
        let coinbase = Transaction::new_coinbase(
            next_height,
            [0u8; 24],
            vec![TxOutput {
                amount: 1,
                output_type: 0,
                pkh: [0u8; 32],
            }],
        );
        let body = BlockBody {
            transactions: vec![coinbase, tx.clone()],
        };
        let fee = match apply_block_authorized(&view, &body, next_height, self.chain_id) {
            Ok(o) => o.total_fees,
            Err(BlockAuthError::Authorization { .. }) => {
                return Err(MempoolError::InvalidAuthorization);
            }
            Err(BlockAuthError::State(e)) => {
                return Err(MempoolError::EconomicallyInvalid(format!("{e}")));
            }
        };

        // Coinbase maturity (E5.3): a spent coinbase coin must be mature at the height
        // this transaction would be mined at.
        for (_, coin) in &resolved {
            if coin.is_coinbase {
                let matures_at = coin
                    .height_created
                    .checked_add(COINBASE_MATURITY)
                    .ok_or_else(|| MempoolError::EconomicallyInvalid("maturity overflow".into()))?;
                if next_height < matures_at {
                    return Err(MempoolError::EconomicallyInvalid(
                        "immature coinbase spend".into(),
                    ));
                }
            }
        }

        // Minimum relay fee (policy).
        let min = (self.config.min_relay_fee_rate as u128) * (size as u128);
        if (fee as u128) < min {
            return Err(MempoolError::InsufficientFee {
                fee,
                min: min.min(u64::MAX as u128) as u64,
            });
        }

        // Ancestor / descendant limits (policy).
        let mut ancestors = BTreeSet::new();
        self.collect_ancestors(&parents, &mut ancestors);
        if ancestors.contains(&txid) {
            return Err(MempoolError::Cycle);
        }
        if ancestors.len() + 1 > self.config.max_ancestors {
            return Err(MempoolError::TooManyAncestors {
                count: ancestors.len() + 1,
                max: self.config.max_ancestors,
            });
        }
        for a in &ancestors {
            let d = self.descendants(a).len() + 1; // + this new descendant
            if d > self.config.max_descendants {
                return Err(MempoolError::TooManyDescendants {
                    count: d,
                    max: self.config.max_descendants,
                });
            }
        }

        self.insert_entry(txid, tx, size, fee, parents, next_height);
        self.evict_to_bounds();
        Ok(TxAdmissionResult::Accepted {
            txid,
            fee,
            promoted: Vec::new(),
        })
    }

    fn insert_entry(
        &mut self,
        txid: Txid,
        tx: Transaction,
        size: usize,
        fee: u64,
        parents: BTreeSet<Txid>,
        created_height: u64,
    ) {
        for inp in &tx.inputs {
            self.spent
                .insert(OutPoint::new(inp.prev_txid, inp.prev_index), txid);
        }
        for (j, out) in tx.outputs.iter().enumerate() {
            self.outputs.insert(
                OutPoint::new(txid, j as u32),
                Utxo {
                    amount: out.amount,
                    output_type: out.output_type,
                    pkh: out.pkh,
                    height_created: created_height,
                    is_coinbase: false,
                },
            );
        }
        for p in &parents {
            if let Some(pe) = self.entries.get_mut(p) {
                pe.children.insert(txid);
            }
        }
        self.total_bytes += size;
        self.entries.insert(
            txid,
            MempoolEntry {
                tx,
                txid,
                size,
                fee,
                parents,
                children: BTreeSet::new(),
            },
        );
    }

    /// Remove one admitted transaction (assumes it has no in-mempool children).
    fn remove_entry(&mut self, txid: &Txid) -> Option<MempoolEntry> {
        let e = self.entries.remove(txid)?;
        for inp in &e.tx.inputs {
            self.spent
                .remove(&OutPoint::new(inp.prev_txid, inp.prev_index));
        }
        for j in 0..e.tx.outputs.len() {
            self.outputs.remove(&OutPoint::new(*txid, j as u32));
        }
        for p in &e.parents {
            if let Some(pe) = self.entries.get_mut(p) {
                pe.children.remove(txid);
            }
        }
        self.total_bytes -= e.size;
        Some(e)
    }

    // -- ancestor / descendant traversal -----------------------------------

    fn collect_ancestors(&self, parents: &BTreeSet<Txid>, acc: &mut BTreeSet<Txid>) {
        for p in parents {
            if acc.insert(*p) {
                if let Some(pe) = self.entries.get(p) {
                    self.collect_ancestors(&pe.parents, acc);
                }
            }
        }
    }

    fn collect_descendants(&self, children: &BTreeSet<Txid>, acc: &mut BTreeSet<Txid>) {
        for c in children {
            if acc.insert(*c) {
                if let Some(ce) = self.entries.get(c) {
                    self.collect_descendants(&ce.children, acc);
                }
            }
        }
    }

    // -- orphans -----------------------------------------------------------

    fn try_buffer_orphan(
        &mut self,
        tx: Transaction,
        txid: Txid,
        size: usize,
        missing: &[OutPoint],
    ) -> bool {
        if self.config.max_orphans == 0 || size > self.config.max_orphan_bytes {
            return false;
        }
        // At most one orphan per `txid`. The same exact transaction is a harmless
        // duplicate; a different one with the same `txid` (other signature bytes,
        // unverifiable until the parent arrives) replaces it, so a bad signature
        // buffered first cannot keep out a correct one (H-3).
        if let Some(existing) = self.orphans.get(&txid) {
            if existing.tx.wtxid() == tx.wtxid() {
                return true;
            }
            if let Some(old) = self.orphans.remove(&txid) {
                self.orphan_bytes -= old.size;
            }
        }
        // Evict oldest orphans until there is room.
        while (self.orphans.len() + 1 > self.config.max_orphans
            || self.orphan_bytes + size > self.config.max_orphan_bytes)
            && !self.orphans.is_empty()
        {
            let victim = self
                .orphans
                .iter()
                .min_by(|a, b| {
                    a.1.added_tick
                        .cmp(&b.1.added_tick)
                        .then_with(|| a.0.cmp(b.0))
                })
                .map(|(t, _)| *t);
            match victim {
                Some(v) => {
                    if let Some(o) = self.orphans.remove(&v) {
                        self.orphan_bytes -= o.size;
                    }
                }
                None => break,
            }
        }
        if self.orphans.len() + 1 > self.config.max_orphans
            || self.orphan_bytes + size > self.config.max_orphan_bytes
        {
            return false;
        }
        self.orphan_bytes += size;
        self.orphans.insert(
            txid,
            OrphanEntry {
                tx,
                size,
                missing: missing.to_vec(),
                added_tick: self.tick,
            },
        );
        true
    }

    /// Retry buffered orphans whose inputs may now be available, promoting any that
    /// admit. Runs to a fixed point; deterministic (sorted by `txid`).
    fn process_orphans(&mut self) -> Vec<Txid> {
        let mut promoted = Vec::new();
        loop {
            let candidates: Vec<Txid> = self.orphans.keys().copied().collect();
            let mut progressed = false;
            for txid in candidates {
                let Some(orphan) = self.orphans.get(&txid) else {
                    continue;
                };
                // Only retry when every previously-missing input is now resolvable.
                let ready = orphan.missing.iter().all(|op| {
                    !self.spent.contains_key(op)
                        && (self.outputs.contains_key(op) || self.confirmed.contains(op))
                });
                if !ready {
                    continue;
                }
                let o = self.orphans.remove(&txid).unwrap();
                self.orphan_bytes -= o.size;
                if let Ok(TxAdmissionResult::Accepted { txid, .. }) = self.admit_one(o.tx) {
                    promoted.push(txid);
                    progressed = true;
                }
                // Re-orphaned (still missing something else) or rejected: admit_one
                // re-buffers a genuine orphan itself; nothing else to do here.
            }
            if !progressed {
                break;
            }
        }
        promoted.sort_unstable();
        promoted
    }

    fn prune_expired_orphans(&mut self) {
        let expiry = self.config.orphan_expiry_ticks;
        let now = self.tick;
        let expired: Vec<Txid> = self
            .orphans
            .iter()
            .filter(|(_, o)| now.saturating_sub(o.added_tick) > expiry)
            .map(|(t, _)| *t)
            .collect();
        for t in expired {
            if let Some(o) = self.orphans.remove(&t) {
                self.orphan_bytes -= o.size;
            }
        }
    }

    // -- eviction ----------------------------------------------------------

    /// Evict lowest-fee-rate leaf transactions until within the size/count bounds.
    /// Only leaves (no in-mempool children) are evicted, so no child is ever orphaned.
    fn evict_to_bounds(&mut self) {
        while self.total_bytes > self.config.max_bytes || self.entries.len() > self.config.max_txs {
            // Pick the lowest-fee-rate leaf; tie-break by the larger txid (deterministic).
            let victim = self
                .entries
                .values()
                .filter(|e| e.children.is_empty())
                .min_by(|a, b| {
                    fee_rate_cmp(a.fee, a.size, b.fee, b.size).then_with(|| b.txid.cmp(&a.txid))
                })
                .map(|e| e.txid);
            match victim {
                Some(v) => {
                    self.remove_entry(&v);
                }
                None => break,
            }
        }
    }

    // -- chain events ------------------------------------------------------

    /// Re-point the mempool at a new active-chain state, removing `removed`
    /// transactions (e.g. those just confirmed) and reconsidering `restored`
    /// transactions (e.g. those from a disconnected block). Every retained and
    /// reconsidered transaction is re-validated against the new confirmed set;
    /// transactions no longer valid are dropped, and unavailable-input ones become
    /// orphans. Deterministic and convergent.
    pub fn update_chain(
        &mut self,
        confirmed: UtxoSet,
        height: u64,
        removed: &[Txid],
        restored: &[Transaction],
    ) {
        // Gather every candidate transaction (retained + reconsidered), then rebuild.
        let removed_set: BTreeSet<Txid> = removed.iter().copied().collect();
        let mut candidates: BTreeMap<Txid, Transaction> = BTreeMap::new();
        for (txid, e) in &self.entries {
            if !removed_set.contains(txid) {
                candidates.insert(*txid, e.tx.clone());
            }
        }
        for (txid, o) in &self.orphans {
            if !removed_set.contains(txid) {
                candidates.insert(*txid, o.tx.clone());
            }
        }
        for tx in restored {
            let txid = tx.txid();
            if !removed_set.contains(&txid) {
                candidates.insert(txid, tx.clone());
            }
        }

        // Reset and re-admit deterministically (BTreeMap iteration is txid-sorted; the
        // orphan mechanism resolves any child that precedes its parent).
        self.confirmed = confirmed;
        self.confirmed_height = height;
        self.entries.clear();
        self.spent.clear();
        self.outputs.clear();
        self.orphans.clear();
        self.total_bytes = 0;
        self.orphan_bytes = 0;

        for (_, tx) in candidates {
            self.tick = self.tick.wrapping_add(1);
            let _ = self.admit_one(tx);
        }
        let _ = self.process_orphans();
    }

    /// A block was connected: drop the transactions it confirmed and revalidate.
    pub fn on_block_connected(
        &mut self,
        confirmed: UtxoSet,
        height: u64,
        confirmed_txids: &[Txid],
    ) {
        self.update_chain(confirmed, height, confirmed_txids, &[]);
    }

    /// A block was disconnected: reconsider its (non-coinbase) transactions.
    pub fn on_block_disconnected(
        &mut self,
        confirmed: UtxoSet,
        height: u64,
        restored_txs: &[Transaction],
    ) {
        self.update_chain(confirmed, height, &[], restored_txs);
    }

    /// A reorganization occurred: drop newly-confirmed transactions and reconsider
    /// disconnected ones against the new active chain.
    pub fn on_reorg(
        &mut self,
        confirmed: UtxoSet,
        height: u64,
        confirmed_txids: &[Txid],
        restored_txs: &[Transaction],
    ) {
        self.update_chain(confirmed, height, confirmed_txids, restored_txs);
    }

    // -- block template ----------------------------------------------------

    /// A deterministic block-candidate transaction list: a dependency-respecting
    /// greedy selection ordered primarily by fee rate, bounded by `max_block_weight`
    /// and `max_block_txs`. Does **not** mine and does **not** include a coinbase.
    ///
    /// Clones every candidate. [`Mempool::template_candidates`] is the same
    /// selection without the clones, and is what the template builder uses.
    pub fn block_template(&self) -> Vec<Transaction> {
        self.template_candidates()
            .into_iter()
            .map(|c| c.tx.clone())
            .collect()
    }

    /// The same selection as [`Mempool::block_template`], borrowed rather than
    /// cloned, and carrying the size and fee the mempool already knows.
    ///
    /// # The selection rule (unchanged)
    ///
    /// Repeatedly take the **best** entry among those that are not yet selected,
    /// have all their in-mempool parents already selected, and still fit inside
    /// `max_block_weight` and `max_block_txs`. Best means highest fee rate, ties
    /// broken by smallest `txid`. Stop when no entry qualifies.
    ///
    /// # How it is computed (Phase 124, finding P-1)
    ///
    /// That rule used to be implemented by rescanning **every** entry on every
    /// pick, which is O(n²) — and a template is rebuilt on every mempool change.
    /// The rule is now maintained incrementally instead:
    ///
    /// * `unmet` counts each entry's not-yet-selected parents; an entry becomes
    ///   *ready* exactly when that count reaches zero;
    /// * `ready` is a `BTreeSet` ordered by fee rate descending then `txid`
    ///   ascending, so its first element **is** the best ready entry;
    /// * selecting an entry decrements its children's counts, which is the only
    ///   way an entry can newly become ready.
    ///
    /// The one subtlety is the size test. `weight` never decreases, so an entry
    /// that does not fit now can never fit later, and dropping it from `ready`
    /// permanently is equivalent to skipping it on every future pass. Its
    /// children keep a parent that is never selected, so they never become
    /// ready — which is exactly what the rescan did with them.
    ///
    /// Selection order, contents, and the tie-break are therefore identical; the
    /// cost is O(n log n) in entries plus O(e log n) in parent→child edges.
    pub fn template_candidates(&self) -> Vec<TemplateCandidate<'_>> {
        // Parents that are not (yet) selected. A parent that is not in the
        // mempool at all is counted too, and never decremented: the rescan could
        // never have seen it as selected either, so its children are unselectable
        // in both implementations.
        let mut unmet: BTreeMap<Txid, usize> = BTreeMap::new();
        let mut ready: BTreeSet<ReadyKey> = BTreeSet::new();
        for e in self.entries.values() {
            let pending = e.parents.len();
            unmet.insert(e.txid, pending);
            if pending == 0 {
                ready.insert(ReadyKey::of(e));
            }
        }

        let mut selected: Vec<TemplateCandidate<'_>> = Vec::new();
        let mut weight = 0usize;
        while selected.len() + 1 <= self.config.max_block_txs {
            // The best ready entry that fits. Anything ahead of it in the order
            // is too big to ever fit, so it leaves the set for good.
            let chosen = loop {
                let Some(key) = ready.iter().next().copied() else {
                    break None;
                };
                if weight + key.size > self.config.max_block_weight {
                    ready.remove(&key);
                    continue;
                }
                break Some(key);
            };
            let Some(key) = chosen else { break };
            ready.remove(&key);

            let entry = &self.entries[&key.txid];
            weight += entry.size;
            selected.push(TemplateCandidate {
                txid: entry.txid,
                size: entry.size,
                fee: entry.fee,
                tx: &entry.tx,
            });

            for child in &entry.children {
                let Some(count) = unmet.get_mut(child) else {
                    continue;
                };
                *count = count.saturating_sub(1);
                if *count == 0 {
                    if let Some(ce) = self.entries.get(child) {
                        ready.insert(ReadyKey::of(ce));
                    }
                }
            }
        }
        selected
    }
}

/// One selected candidate, with everything a template builder needs about it.
///
/// Borrowed on purpose: the builder decides how many candidates fit its own
/// budget, and only what it keeps is ever cloned.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TemplateCandidate<'a> {
    /// The transaction's identity, as the mempool recorded it.
    pub txid: Txid,
    /// Its serialized size in bytes — the number the builder would otherwise
    /// re-derive by serializing the transaction again.
    pub size: usize,
    /// Its fee in Stardust, as computed at admission.
    pub fee: u64,
    /// The transaction itself.
    pub tx: &'a Transaction,
}

/// A ready entry's position in the selection order: fee rate descending, then
/// `txid` ascending — the template's tie-break, expressed as an ordering so a
/// `BTreeSet` can hold the answer instead of a scan recomputing it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct ReadyKey {
    fee: u64,
    size: usize,
    txid: Txid,
}

impl ReadyKey {
    fn of(e: &MempoolEntry) -> ReadyKey {
        ReadyKey {
            fee: e.fee,
            size: e.size,
            txid: e.txid,
        }
    }
}

impl Ord for ReadyKey {
    fn cmp(&self, other: &ReadyKey) -> Ordering {
        // `Less` means "comes first", so a *higher* fee rate is `Less`.
        match fee_rate_cmp(self.fee, self.size, other.fee, other.size) {
            Ordering::Greater => Ordering::Less,
            Ordering::Less => Ordering::Greater,
            Ordering::Equal => self.txid.cmp(&other.txid),
        }
    }
}

impl PartialOrd for ReadyKey {
    fn partial_cmp(&self, other: &ReadyKey) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compare two transactions by fee rate (`fee / size`); `Greater` means a higher rate.
fn fee_rate_cmp(fee_a: u64, size_a: usize, fee_b: u64, size_b: usize) -> Ordering {
    // fee_a/size_a vs fee_b/size_b  ⇔  fee_a*size_b vs fee_b*size_a (avoid division).
    let lhs = (fee_a as u128) * (size_b.max(1) as u128);
    let rhs = (fee_b as u128) * (size_a.max(1) as u128);
    lhs.cmp(&rhs)
}

#[cfg(test)]
mod tests {
    include!("econ_mempool_tests.rs");
}
