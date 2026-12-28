//! Deterministic UTXO state transition (Economic-Consensus-v1 §7, the
//! non-signature parts of §7.2 E1–E9).
//!
//! **Phase 103 scope.** Consumes the Phase-102 canonical block-body types
//! ([`crate::block_body`]) **without changing their serialization** and
//! implements a deterministic, atomic `(parent UTXO set, block body, height) →
//! (child UTXO set, undo)` transition covering every economic rule that does
//! **not** require a signature or the final coinbase reward accounting:
//!
//! - outpoint lookup, transaction-local and block-wide double-spend rejection,
//! - output creation, duplicate/overwrite-outpoint prevention,
//! - amount-range and dust (`≥ MIN_OUTPUT_STARDUST`) checks with **checked**
//!   arithmetic (E5.7, E7),
//! - `Σinputs ≥ Σoutputs` and `fee = Σinputs − Σoutputs` (E5.8),
//! - absolute-height locktime with sequence-finality (E5.6, §4.5),
//! - coinbase placement/uniqueness/height-binding (E2) and coinbase output
//!   creation with `is_coinbase`/`height_created` metadata,
//! - topological same-block spends (forward references and cycles rejected),
//! - deterministic undo data and exact `disconnect` (reorg rewind primitive),
//! - a diagnostic, domain-separated state commitment.
//!
//! **Phase 104 (this revision) adds signature authorization.**
//! [`apply_block_authorized`] runs the identical state transition **plus** the
//! per-input pubkey-hash ownership (E5.4) and strict Ed25519 signature
//! verification over the §4.4 sighash (E5.5), via [`crate::authorization`]. It
//! produces the **same** child/undo/fees as [`apply_block`] for a block whose
//! signatures are valid — only the accept/reject gate differs — and reports
//! [`ValidationLevel::FullTransactionAuthorization`]. [`apply_block`] itself is
//! unchanged (non-signature transition).
//!
//! **Still deferred (NOT validated here):** coinbase maturity **spending** (E5.3 —
//! the required metadata *is* stored), the coinbase reward ceiling `≤ subsidy +
//! fees` (E6), the issuance cap (E8), the header↔body Merkle check (E4),
//! persistence, and reorg/mempool. A block accepted here is therefore **not** yet
//! fully consensus-valid; the result carries an explicit [`ValidationLevel`].
//!
//! # Sequence note (spec reconciliation)
//!
//! Per §4.5 the `sequence` field is **reserved** and has *no consensus meaning in
//! v1 other than gating absolute locktime finality*; relative locktime is
//! deferred. There is therefore **no standalone "invalid sequence" rule** — the
//! sequence semantics implemented and tested here are exactly the locktime
//! finality interaction.

use std::collections::{BTreeMap, BTreeSet};

use crate::MAX_SUPPLY_STARDUST;
use crate::authorization::{AuthError, TxSighashCache, verify_input_authorization};
use crate::block_body::{BlockBody, SEQUENCE_FINAL};

/// Consensus dust floor (spec §1, §8): outputs must be `≥ 1` Stardust (no
/// zero-value outputs). This is the only spec-mandated "dust" rule.
pub const MIN_OUTPUT_STARDUST: u64 = 1;

const TAG_UTXO_COMMIT: &[u8] = b"Veltris/utxo-commitment/1";
const TAG_UNDO_COMMIT: &[u8] = b"Veltris/utxo-undo/1";

// ---------------------------------------------------------------------------
// OutPoint & UTXO entry
// ---------------------------------------------------------------------------

/// A reference to a specific transaction output (spec §7.1). Ordered
/// deterministically by `(txid, index)` — `txid` bytes compare lexicographically.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct OutPoint {
    /// The creating transaction's `txid`.
    pub txid: [u8; 32],
    /// The output index within that transaction.
    pub index: u32,
}

impl OutPoint {
    /// Construct an outpoint.
    pub fn new(txid: [u8; 32], index: u32) -> OutPoint {
        OutPoint { txid, index }
    }
}

/// An unspent transaction output (spec §7.1). Carries every field later
/// validation needs, including `height_created`/`is_coinbase` for the deferred
/// coinbase-maturity rule.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Utxo {
    /// Value in Stardust.
    pub amount: u64,
    /// Output type (`0` = P2PKH-Ed25519).
    pub output_type: u8,
    /// Locking public-key hash.
    pub pkh: [u8; 32],
    /// Height of the block that created this coin (for maturity, later).
    pub height_created: u64,
    /// Whether this coin is a coinbase output (for maturity, later).
    pub is_coinbase: bool,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// A typed UTXO-transition failure (spec §7). No panic on malformed input.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum UtxoError {
    /// The economic block had no transactions (spec §6: `tx_count ≥ 1`).
    EmptyBlock,
    /// Transaction index 0 is not a coinbase (spec §6, E2).
    CoinbaseNotFirst,
    /// A coinbase transaction appears at a non-zero index (spec §6.1, E2).
    MultipleCoinbase { index: usize },
    /// The coinbase's bound height ≠ the block height (spec §6.1, E2).
    CoinbaseHeightMismatch { expected: u64, got: Option<u64> },
    /// Two inputs of one transaction reference the same outpoint (E5-local).
    DuplicateInput { op: OutPoint },
    /// An input references an outpoint that does not exist (E5.1).
    MissingUtxo { op: OutPoint },
    /// An input references an outpoint already spent earlier in this block (E5.2).
    AlreadySpent { op: OutPoint },
    /// An input references an outpoint created later in the same block (§6
    /// topological order).
    ForwardReference {
        op: OutPoint,
        referenced_at: usize,
        created_at: usize,
    },
    /// An output amount is outside `[MIN_OUTPUT_STARDUST, MAX_SUPPLY_STARDUST]`
    /// (E5.7, §8).
    AmountOutOfRange { amount: u64 },
    /// Summing input values overflowed (E7).
    InputSumOverflow,
    /// Summing output values overflowed (E7).
    OutputSumOverflow,
    /// Summing fees overflowed (E7).
    FeeOverflow,
    /// A transaction's outputs exceed its inputs (value creation, E5.8).
    OutputsExceedInputs { sum_in: u64, sum_out: u64 },
    /// A locktime-height constraint was not met (E5.6, §4.5).
    LocktimeNotMet { locktime: u64, height: u64 },
    /// Creating an outpoint that already exists unspent in the parent state
    /// (BIP30-style overwrite).
    OverwriteExistingUtxo { op: OutPoint },
    /// The block attempted to create the same outpoint twice.
    DuplicateCreatedOutpoint { op: OutPoint },
    /// Undo data did not match the state it was applied against.
    StateUndoMismatch(&'static str),
}

impl core::fmt::Display for UtxoError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for UtxoError {}

// ---------------------------------------------------------------------------
// UTXO set
// ---------------------------------------------------------------------------

/// A deterministic UTXO set (spec §7.1). Backed by a [`BTreeMap`] so iteration,
/// the state commitment, and undo are independent of hash-map randomization.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct UtxoSet {
    map: BTreeMap<OutPoint, Utxo>,
}

impl UtxoSet {
    /// An empty set.
    pub fn new() -> UtxoSet {
        UtxoSet {
            map: BTreeMap::new(),
        }
    }
    /// Build a set from entries (for tests / genesis loading).
    pub fn from_entries<I: IntoIterator<Item = (OutPoint, Utxo)>>(entries: I) -> UtxoSet {
        UtxoSet {
            map: entries.into_iter().collect(),
        }
    }
    /// Number of unspent outputs.
    pub fn len(&self) -> usize {
        self.map.len()
    }
    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    /// Whether `op` is present (unspent).
    pub fn contains(&self, op: &OutPoint) -> bool {
        self.map.contains_key(op)
    }
    /// Look up a coin.
    pub fn get(&self, op: &OutPoint) -> Option<&Utxo> {
        self.map.get(op)
    }
    /// Insert a coin (test/loader helper; validation uses [`apply_block`]).
    pub fn insert(&mut self, op: OutPoint, coin: Utxo) -> Option<Utxo> {
        self.map.insert(op, coin)
    }
    /// Remove a coin, returning it if present.
    pub fn remove(&mut self, op: &OutPoint) -> Option<Utxo> {
        self.map.remove(op)
    }
    /// Deterministic ascending-outpoint iterator.
    pub fn iter(&self) -> impl Iterator<Item = (&OutPoint, &Utxo)> {
        self.map.iter()
    }
    /// Total value held, as `u128` (diagnostic; a real set stays `≤` the cap).
    pub fn total_value(&self) -> u128 {
        self.map.values().map(|c| c.amount as u128).sum()
    }

    /// A diagnostic, domain-separated commitment to the exact set contents
    /// (deterministic BTreeMap order). **Not consensus** and **not** placed in the
    /// frozen header — for tests/diagnostics only.
    pub fn commitment(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(TAG_UTXO_COMMIT);
        h.update(&(self.map.len() as u64).to_le_bytes());
        for (op, c) in &self.map {
            h.update(&op.txid);
            h.update(&op.index.to_le_bytes());
            h.update(&c.amount.to_le_bytes());
            h.update(&[c.output_type]);
            h.update(&c.pkh);
            h.update(&c.height_created.to_le_bytes());
            h.update(&[c.is_coinbase as u8]);
        }
        *h.finalize().as_bytes()
    }
}

// ---------------------------------------------------------------------------
// Undo data
// ---------------------------------------------------------------------------

/// Deterministic per-block undo (spec §12): enough to restore the exact parent
/// state. `remove` are the net-new outpoints the block created (that survived to
/// the child); `restore` are the parent coins the block consumed. A coin created
/// **and** spent within the same block is net-neutral and appears in neither.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BlockUndo {
    /// The block height this undo reverses.
    pub height: u64,
    /// Outpoints to delete on disconnect (net-new, surviving created coins), in
    /// creation order.
    pub remove: Vec<OutPoint>,
    /// Parent coins to reinsert on disconnect, in consumption order.
    pub restore: Vec<(OutPoint, Utxo)>,
}

impl BlockUndo {
    /// A deterministic, domain-separated commitment to the undo record
    /// (diagnostic/golden-vector use).
    pub fn commitment(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(TAG_UNDO_COMMIT);
        h.update(&self.height.to_le_bytes());
        h.update(&(self.remove.len() as u64).to_le_bytes());
        for op in &self.remove {
            h.update(&op.txid);
            h.update(&op.index.to_le_bytes());
        }
        h.update(&(self.restore.len() as u64).to_le_bytes());
        for (op, c) in &self.restore {
            h.update(&op.txid);
            h.update(&op.index.to_le_bytes());
            h.update(&c.amount.to_le_bytes());
            h.update(&[c.output_type]);
            h.update(&c.pkh);
            h.update(&c.height_created.to_le_bytes());
            h.update(&[c.is_coinbase as u8]);
        }
        *h.finalize().as_bytes()
    }
}

// ---------------------------------------------------------------------------
// Apply outcome
// ---------------------------------------------------------------------------

/// How much validation an apply performed. Neither level is **full** consensus
/// validity — the coinbase reward ceiling (E6), issuance cap (E8), coinbase
/// maturity spending (E5.3), and header↔body Merkle check (E4) remain deferred.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValidationLevel {
    /// [`apply_block`]: structure, UTXO transitions, amounts, fees, locktime, and
    /// coinbase placement were checked; **signatures and pubkey-hash ownership were
    /// NOT.**
    NonSignatureStateTransition,
    /// [`apply_block_authorized`]: everything in
    /// [`ValidationLevel::NonSignatureStateTransition`] **plus** per-input
    /// pubkey-hash ownership (E5.4) and strict Ed25519 signature verification over
    /// the §4.4 sighash (E5.5). Every non-coinbase input is cryptographically
    /// authorized.
    FullTransactionAuthorization,
}

/// The result of applying a block body to a parent UTXO set.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ApplyOutcome {
    /// The resulting child UTXO set.
    pub child: UtxoSet,
    /// The undo record that reverses this application exactly.
    pub undo: BlockUndo,
    /// Total transaction fees collected from non-coinbase transactions.
    pub total_fees: u64,
    /// Number of outputs created.
    pub created: usize,
    /// Number of inputs spent (parent + same-block coins).
    pub spent: usize,
    /// Inputs whose **signatures were not verified**. `apply_block` leaves this at
    /// the number of spent inputs; [`apply_block_authorized`] drives it to `0`.
    pub unverified_inputs: usize,
    /// The level of validation performed:
    /// [`ValidationLevel::NonSignatureStateTransition`] for [`apply_block`],
    /// [`ValidationLevel::FullTransactionAuthorization`] for
    /// [`apply_block_authorized`].
    pub level: ValidationLevel,
}

// ---------------------------------------------------------------------------
// Apply
// ---------------------------------------------------------------------------

/// Apply a canonical block `body` at `height` to `parent`, returning the child
/// set, undo, and fees — **atomically**: on any error the original `parent` is
/// untouched (validation runs on a clone). Implements the non-signature parts of
/// spec §7.2 in order (E2, E5.1/2/6/7/8/9, coinbase output creation, E7).
pub fn apply_block(
    parent: &UtxoSet,
    body: &BlockBody,
    height: u64,
) -> Result<ApplyOutcome, UtxoError> {
    let txs = &body.transactions;
    if txs.is_empty() {
        return Err(UtxoError::EmptyBlock);
    }

    // -- E2: coinbase placement, uniqueness, height binding. --
    if !txs[0].is_coinbase() {
        return Err(UtxoError::CoinbaseNotFirst);
    }
    for (i, tx) in txs.iter().enumerate().skip(1) {
        if tx.is_coinbase() {
            return Err(UtxoError::MultipleCoinbase { index: i });
        }
    }
    let cb_height = txs[0].coinbase_height();
    if cb_height != Some(height) {
        return Err(UtxoError::CoinbaseHeightMismatch {
            expected: height,
            got: cb_height,
        });
    }

    // Precompute every outpoint the block creates → its transaction index, for
    // topological (forward-reference) classification.
    let mut created_by: BTreeMap<OutPoint, usize> = BTreeMap::new();
    for (i, tx) in txs.iter().enumerate() {
        let txid = tx.txid();
        for j in 0..tx.outputs.len() {
            created_by.insert(OutPoint::new(txid, j as u32), i);
        }
    }

    // Atomicity: mutate a clone; on error `parent` is untouched.
    let mut working = parent.clone();
    let mut spent_this_block: BTreeSet<OutPoint> = BTreeSet::new();
    let mut created_this_block: BTreeSet<OutPoint> = BTreeSet::new();
    let mut consumed_created: BTreeSet<OutPoint> = BTreeSet::new();
    let mut created_order: Vec<OutPoint> = Vec::new();
    let mut restore: Vec<(OutPoint, Utxo)> = Vec::new();
    let mut total_fees: u64 = 0;
    let mut unverified_inputs: usize = 0;

    for (i, tx) in txs.iter().enumerate() {
        let is_cb = tx.is_coinbase();
        let mut sum_in: u64 = 0;

        if !is_cb {
            // Transaction-local duplicate-input check.
            let mut seen: BTreeSet<OutPoint> = BTreeSet::new();
            for inp in &tx.inputs {
                let op = OutPoint::new(inp.prev_txid, inp.prev_index);
                if !seen.insert(op) {
                    return Err(UtxoError::DuplicateInput { op });
                }
            }

            // Locktime (E5.6, §4.5): enforced only if any input is non-final.
            let any_non_final = tx.inputs.iter().any(|inp| inp.sequence != SEQUENCE_FINAL);
            if tx.locktime > 0 && any_non_final && height < tx.locktime {
                return Err(UtxoError::LocktimeNotMet {
                    locktime: tx.locktime,
                    height,
                });
            }

            // Resolve & spend each input (E5.1, E5.2), building undo.
            for inp in &tx.inputs {
                let op = OutPoint::new(inp.prev_txid, inp.prev_index);
                match working.get(&op).cloned() {
                    Some(coin) => {
                        sum_in = sum_in
                            .checked_add(coin.amount)
                            .ok_or(UtxoError::InputSumOverflow)?;
                        if created_this_block.contains(&op) {
                            // Created earlier in this block → net-neutral on undo.
                            consumed_created.insert(op);
                        } else {
                            restore.push((op, coin));
                        }
                        working.remove(&op);
                        spent_this_block.insert(op);
                        unverified_inputs += 1;
                    }
                    None => {
                        // Classify precisely.
                        if spent_this_block.contains(&op) {
                            return Err(UtxoError::AlreadySpent { op });
                        }
                        if let Some(&j) = created_by.get(&op) {
                            if j >= i {
                                return Err(UtxoError::ForwardReference {
                                    op,
                                    referenced_at: i,
                                    created_at: j,
                                });
                            }
                            // Created earlier and gone ⇒ already spent (defensive).
                            return Err(UtxoError::AlreadySpent { op });
                        }
                        if parent.contains(&op) {
                            return Err(UtxoError::AlreadySpent { op });
                        }
                        return Err(UtxoError::MissingUtxo { op });
                    }
                }
            }
        }

        // Output amounts (E5.7 range; universal monetary validity). Fees for
        // non-coinbase; the coinbase reward ceiling is deferred (E6).
        let mut sum_out: u64 = 0;
        for out in &tx.outputs {
            if out.amount < MIN_OUTPUT_STARDUST || out.amount > MAX_SUPPLY_STARDUST {
                return Err(UtxoError::AmountOutOfRange { amount: out.amount });
            }
            sum_out = sum_out
                .checked_add(out.amount)
                .ok_or(UtxoError::OutputSumOverflow)?;
        }
        if !is_cb {
            if sum_out > sum_in {
                return Err(UtxoError::OutputsExceedInputs { sum_in, sum_out });
            }
            let fee = sum_in - sum_out;
            total_fees = total_fees.checked_add(fee).ok_or(UtxoError::FeeOverflow)?;
        }

        // Create outputs (E5.9 / coinbase outputs).
        let txid = tx.txid();
        for (j, out) in tx.outputs.iter().enumerate() {
            let op = OutPoint::new(txid, j as u32);
            if created_this_block.contains(&op) {
                return Err(UtxoError::DuplicateCreatedOutpoint { op });
            }
            if working.contains(&op) {
                return Err(UtxoError::OverwriteExistingUtxo { op });
            }
            working.insert(
                op,
                Utxo {
                    amount: out.amount,
                    output_type: out.output_type,
                    pkh: out.pkh,
                    height_created: height,
                    is_coinbase: is_cb,
                },
            );
            created_this_block.insert(op);
            created_order.push(op);
        }
    }

    // Net-new (surviving) created outpoints, in creation order.
    let remove: Vec<OutPoint> = created_order
        .iter()
        .filter(|op| !consumed_created.contains(op))
        .copied()
        .collect();
    let spent = restore.len() + consumed_created.len();
    let undo = BlockUndo {
        height,
        remove,
        restore,
    };

    Ok(ApplyOutcome {
        child: working,
        undo,
        total_fees,
        created: created_order.len(),
        spent,
        unverified_inputs,
        level: ValidationLevel::NonSignatureStateTransition,
    })
}

/// Reverse [`apply_block`] using its exact undo record: restore the parent state
/// from the `child` state and `undo`. Undo is **not trusted blindly** — every
/// removed outpoint must currently exist, and every restored outpoint must not,
/// else [`UtxoError::StateUndoMismatch`]. `disconnect(apply(parent).child, undo)`
/// returns exactly `parent`.
pub fn disconnect_block(child: &UtxoSet, undo: &BlockUndo) -> Result<UtxoSet, UtxoError> {
    let mut working = child.clone();
    // Remove the net-new outputs the block created (must exist).
    for op in &undo.remove {
        if working.remove(op).is_none() {
            return Err(UtxoError::StateUndoMismatch(
                "undo.remove outpoint absent in child",
            ));
        }
    }
    // Restore the coins the block consumed (must not already exist).
    for (op, coin) in &undo.restore {
        if working.contains(op) {
            return Err(UtxoError::StateUndoMismatch(
                "undo.restore outpoint already present",
            ));
        }
        working.insert(*op, coin.clone());
    }
    Ok(working)
}

// ---------------------------------------------------------------------------
// Authorized apply (Phase 104: signatures)
// ---------------------------------------------------------------------------

/// A failure of [`apply_block_authorized`]. State-transition and authorization
/// failures are kept **distinct** — an authorization failure is never collapsed
/// into a generic validation error, and carries the offending transaction/input
/// indices.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BlockAuthError {
    /// A non-signature state-transition rule was violated (the same set
    /// [`apply_block`] enforces).
    State(UtxoError),
    /// A non-coinbase input failed cryptographic authorization (§4.4, E5.4/E5.5).
    Authorization {
        /// Index of the offending transaction in the block.
        tx_index: usize,
        /// Index of the offending input within that transaction.
        input_index: usize,
        /// The specific, typed authorization failure.
        source: AuthError,
    },
}

impl From<UtxoError> for BlockAuthError {
    fn from(e: UtxoError) -> BlockAuthError {
        BlockAuthError::State(e)
    }
}

impl core::fmt::Display for BlockAuthError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BlockAuthError::State(e) => write!(f, "state error: {e}"),
            BlockAuthError::Authorization {
                tx_index,
                input_index,
                source,
            } => write!(
                f,
                "authorization error at tx {tx_index} input {input_index}: {source}"
            ),
        }
    }
}

impl std::error::Error for BlockAuthError {}

/// Apply a canonical block `body` at `height` to `parent` **with full transaction
/// authorization** (spec §7.2 E1–E9 non-economic part **plus** E5.4/E5.5).
///
/// This performs the identical deterministic, atomic state transition as
/// [`apply_block`] and additionally, for every non-coinbase input, verifies
/// pubkey-hash ownership (E5.4) and a strict Ed25519 signature over the §4.4
/// sighash (E5.5) via [`crate::authorization`], binding `chain_id` for
/// cross-network replay protection. For a block whose signatures are all valid the
/// returned `child`/`undo`/`total_fees` are **byte-identical** to
/// [`apply_block`]'s (the state transition is unchanged; only the accept/reject
/// gate is stricter). The result reports
/// [`ValidationLevel::FullTransactionAuthorization`] and `unverified_inputs == 0`.
///
/// Atomic: on any error (state **or** authorization) the original `parent` is
/// untouched. Still deferred: coinbase maturity spending (E5.3), the reward
/// ceiling (E6), the issuance cap (E8), and the header↔body Merkle check (E4).
pub fn apply_block_authorized(
    parent: &UtxoSet,
    body: &BlockBody,
    height: u64,
    chain_id: u32,
) -> Result<ApplyOutcome, BlockAuthError> {
    let txs = &body.transactions;
    if txs.is_empty() {
        return Err(UtxoError::EmptyBlock.into());
    }

    // -- E2: coinbase placement, uniqueness, height binding. --
    if !txs[0].is_coinbase() {
        return Err(UtxoError::CoinbaseNotFirst.into());
    }
    for (i, tx) in txs.iter().enumerate().skip(1) {
        if tx.is_coinbase() {
            return Err(UtxoError::MultipleCoinbase { index: i }.into());
        }
    }
    let cb_height = txs[0].coinbase_height();
    if cb_height != Some(height) {
        return Err(UtxoError::CoinbaseHeightMismatch {
            expected: height,
            got: cb_height,
        }
        .into());
    }

    // Precompute every outpoint the block creates → its transaction index, for
    // topological (forward-reference) classification.
    let mut created_by: BTreeMap<OutPoint, usize> = BTreeMap::new();
    for (i, tx) in txs.iter().enumerate() {
        let txid = tx.txid();
        for j in 0..tx.outputs.len() {
            created_by.insert(OutPoint::new(txid, j as u32), i);
        }
    }

    // Atomicity: mutate a clone; on error `parent` is untouched.
    let mut working = parent.clone();
    let mut spent_this_block: BTreeSet<OutPoint> = BTreeSet::new();
    let mut created_this_block: BTreeSet<OutPoint> = BTreeSet::new();
    let mut consumed_created: BTreeSet<OutPoint> = BTreeSet::new();
    let mut created_order: Vec<OutPoint> = Vec::new();
    let mut restore: Vec<(OutPoint, Utxo)> = Vec::new();
    let mut total_fees: u64 = 0;

    for (i, tx) in txs.iter().enumerate() {
        let is_cb = tx.is_coinbase();
        let mut sum_in: u64 = 0;

        if !is_cb {
            // Transaction-local duplicate-input check.
            let mut seen: BTreeSet<OutPoint> = BTreeSet::new();
            for inp in &tx.inputs {
                let op = OutPoint::new(inp.prev_txid, inp.prev_index);
                if !seen.insert(op) {
                    return Err(UtxoError::DuplicateInput { op }.into());
                }
            }

            // Locktime (E5.6, §4.5): enforced only if any input is non-final.
            let any_non_final = tx.inputs.iter().any(|inp| inp.sequence != SEQUENCE_FINAL);
            if tx.locktime > 0 && any_non_final && height < tx.locktime {
                return Err(UtxoError::LocktimeNotMet {
                    locktime: tx.locktime,
                    height,
                }
                .into());
            }

            // Per-transaction sighash sub-digests (§4.4), reused for every input.
            let sig_cache = TxSighashCache::new(tx);

            // Resolve, authorize (E5.4/E5.5), then spend each input, building undo.
            for (input_index, inp) in tx.inputs.iter().enumerate() {
                let op = OutPoint::new(inp.prev_txid, inp.prev_index);
                match working.get(&op).cloned() {
                    Some(coin) => {
                        // Authorize the spend BEFORE mutating state (E5.4/E5.5).
                        verify_input_authorization(
                            tx,
                            &sig_cache,
                            input_index,
                            coin.amount,
                            coin.output_type,
                            &coin.pkh,
                            chain_id,
                        )
                        .map_err(|source| {
                            BlockAuthError::Authorization {
                                tx_index: i,
                                input_index,
                                source,
                            }
                        })?;
                        sum_in = sum_in
                            .checked_add(coin.amount)
                            .ok_or(UtxoError::InputSumOverflow)?;
                        if created_this_block.contains(&op) {
                            // Created earlier in this block → net-neutral on undo.
                            consumed_created.insert(op);
                        } else {
                            restore.push((op, coin));
                        }
                        working.remove(&op);
                        spent_this_block.insert(op);
                    }
                    None => {
                        // Classify precisely (identical to `apply_block`).
                        if spent_this_block.contains(&op) {
                            return Err(UtxoError::AlreadySpent { op }.into());
                        }
                        if let Some(&j) = created_by.get(&op) {
                            if j >= i {
                                return Err(UtxoError::ForwardReference {
                                    op,
                                    referenced_at: i,
                                    created_at: j,
                                }
                                .into());
                            }
                            return Err(UtxoError::AlreadySpent { op }.into());
                        }
                        if parent.contains(&op) {
                            return Err(UtxoError::AlreadySpent { op }.into());
                        }
                        return Err(UtxoError::MissingUtxo { op }.into());
                    }
                }
            }
        }

        // Output amounts (E5.7 range). Fees for non-coinbase; the coinbase reward
        // ceiling is deferred (E6).
        let mut sum_out: u64 = 0;
        for out in &tx.outputs {
            if out.amount < MIN_OUTPUT_STARDUST || out.amount > MAX_SUPPLY_STARDUST {
                return Err(UtxoError::AmountOutOfRange { amount: out.amount }.into());
            }
            sum_out = sum_out
                .checked_add(out.amount)
                .ok_or(UtxoError::OutputSumOverflow)?;
        }
        if !is_cb {
            if sum_out > sum_in {
                return Err(UtxoError::OutputsExceedInputs { sum_in, sum_out }.into());
            }
            let fee = sum_in - sum_out;
            total_fees = total_fees.checked_add(fee).ok_or(UtxoError::FeeOverflow)?;
        }

        // Create outputs (E5.9 / coinbase outputs).
        let txid = tx.txid();
        for (j, out) in tx.outputs.iter().enumerate() {
            let op = OutPoint::new(txid, j as u32);
            if created_this_block.contains(&op) {
                return Err(UtxoError::DuplicateCreatedOutpoint { op }.into());
            }
            if working.contains(&op) {
                return Err(UtxoError::OverwriteExistingUtxo { op }.into());
            }
            working.insert(
                op,
                Utxo {
                    amount: out.amount,
                    output_type: out.output_type,
                    pkh: out.pkh,
                    height_created: height,
                    is_coinbase: is_cb,
                },
            );
            created_this_block.insert(op);
            created_order.push(op);
        }
    }

    // Net-new (surviving) created outpoints, in creation order.
    let remove: Vec<OutPoint> = created_order
        .iter()
        .filter(|op| !consumed_created.contains(op))
        .copied()
        .collect();
    let spent = restore.len() + consumed_created.len();
    let undo = BlockUndo {
        height,
        remove,
        restore,
    };

    Ok(ApplyOutcome {
        child: working,
        undo,
        total_fees,
        created: created_order.len(),
        spent,
        // Every non-coinbase input was cryptographically authorized.
        unverified_inputs: 0,
        level: ValidationLevel::FullTransactionAuthorization,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{AuthError, TxSighashCache, pubkey_hash, sighash};
    use crate::block_body::{TX_VERSION, Transaction, TxInput, TxOutput};
    use ed25519_dalek::{Signer, SigningKey};

    /// Frozen testnet magic, used as the sighash `chain_id` in authorized tests.
    const CHAIN_ID: u32 = 0x564C_5454;

    fn hx(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn skey(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    /// A parent coin locked to `sk`'s pubkey hash (non-coinbase, height 0).
    fn coin_for(sk: &SigningKey, amount: u64) -> Utxo {
        Utxo {
            amount,
            output_type: 0,
            pkh: pubkey_hash(&sk.verifying_key().to_bytes()),
            height_created: 0,
            is_coinbase: false,
        }
    }

    /// A one-input transaction spending `(prev, index)` of value `spent_amount`,
    /// signed by `sk` over the §4.4 sighash for `chain_id`, paying `outs`.
    fn signed_spend(
        sk: &SigningKey,
        prev: [u8; 32],
        index: u32,
        spent_amount: u64,
        outs: Vec<TxOutput>,
        chain_id: u32,
    ) -> Transaction {
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: prev,
                prev_index: index,
                pubkey: pk,
                signature: [0u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: outs,
            locktime: 0,
        };
        let cache = TxSighashCache::new(&tx);
        let sh = sighash(&tx, &cache, 0, spent_amount, 0, &pkh, chain_id);
        tx.inputs[0].signature = sk.sign(&sh).to_bytes();
        tx
    }

    fn out(amount: u64, pkh_byte: u8) -> TxOutput {
        TxOutput {
            amount,
            output_type: 0,
            pkh: [pkh_byte; 32],
        }
    }

    fn coinbase(height: u64, amount: u64) -> Transaction {
        Transaction::new_coinbase(height, [0u8; 24], vec![out(amount, 0xC0)])
    }

    /// A transaction spending `(prev, index)` with `sequence` and `locktime`,
    /// paying `outs`.
    fn spend(
        prev: [u8; 32],
        index: u32,
        sequence: u32,
        locktime: u64,
        outs: Vec<TxOutput>,
    ) -> Transaction {
        Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: prev,
                prev_index: index,
                pubkey: [0x33u8; 32],
                signature: [0x44u8; 64],
                sequence,
            }],
            outputs: outs,
            locktime,
        }
    }

    fn coin(amount: u64, height: u64, is_coinbase: bool) -> Utxo {
        Utxo {
            amount,
            output_type: 0,
            pkh: [0x33u8; 32],
            height_created: height,
            is_coinbase,
        }
    }

    // A parent set with one spendable 1000-Stardust coin at a known outpoint.
    fn parent_with_one(op: OutPoint, amount: u64) -> UtxoSet {
        UtxoSet::from_entries([(op, coin(amount, 0, false))])
    }

    // ---- positive ----

    #[test]
    fn spend_one_preloaded_utxo_with_fee() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 10_000_000_000),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x55)]),
            ],
        };
        let r = apply_block(&parent, &body, 1).unwrap();
        assert_eq!(r.total_fees, 100); // 1000 in - 900 out
        assert_eq!(r.unverified_inputs, 1);
        assert_eq!(r.level, ValidationLevel::NonSignatureStateTransition);
        // The spent coin is gone; coinbase + payment outputs exist.
        assert!(!r.child.contains(&op));
        assert_eq!(r.child.len(), parent.len() - 1 + 2);
    }

    #[test]
    fn multiple_inputs_and_outputs_fee_is_correct() {
        let a = OutPoint::new([1u8; 32], 0);
        let b = OutPoint::new([2u8; 32], 1);
        let parent = UtxoSet::from_entries([(a, coin(700, 0, false)), (b, coin(400, 0, false))]);
        let tx = Transaction {
            version: TX_VERSION,
            inputs: vec![
                TxInput {
                    prev_txid: [1u8; 32],
                    prev_index: 0,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
                TxInput {
                    prev_txid: [2u8; 32],
                    prev_index: 1,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
            ],
            outputs: vec![out(600, 0x55), out(450, 0x66)],
            locktime: 0,
        };
        let body = BlockBody {
            transactions: vec![coinbase(5, 1), tx],
        };
        let r = apply_block(&parent, &body, 5).unwrap();
        assert_eq!(r.total_fees, 1100 - 1050);
    }

    #[test]
    fn chained_same_block_spend_is_allowed_topologically() {
        // tx1 (index 1) creates an output; tx2 (index 2) spends it in-block.
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let tx1 = spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x77)]);
        let tx1id = tx1.txid();
        let tx2 = spend(tx1id, 0, SEQUENCE_FINAL, 0, vec![out(800, 0x88)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), tx1, tx2],
        };
        let r = apply_block(&parent, &body, 1).unwrap();
        // tx1's output was created then spent in-block ⇒ not in the child, and not
        // in the undo (net-neutral).
        assert!(!r.child.contains(&OutPoint::new(tx1id, 0)));
        assert!(!r.undo.remove.contains(&OutPoint::new(tx1id, 0)));
        // Only the original coin is in undo.restore.
        assert_eq!(r.undo.restore.len(), 1);
        assert_eq!(r.undo.restore[0].0, op);
        // fees: (1000-900) + (900-800) = 200.
        assert_eq!(r.total_fees, 200);
    }

    #[test]
    fn coinbase_creates_flagged_outputs() {
        let parent = UtxoSet::new();
        let body = BlockBody {
            transactions: vec![coinbase(7, 10_000_000_000)],
        };
        let r = apply_block(&parent, &body, 7).unwrap();
        let cb_op = OutPoint::new(body.transactions[0].txid(), 0);
        let c = r.child.get(&cb_op).unwrap();
        assert!(c.is_coinbase);
        assert_eq!(c.height_created, 7);
        assert_eq!(r.total_fees, 0);
    }

    #[test]
    fn apply_then_disconnect_restores_exact_parent() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 5),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x55)]),
            ],
        };
        let r = apply_block(&parent, &body, 1).unwrap();
        let restored = disconnect_block(&r.child, &r.undo).unwrap();
        assert_eq!(restored, parent);
        assert_eq!(restored.commitment(), parent.commitment());
        assert_eq!(restored.total_value(), parent.total_value());
        assert_eq!(restored.len(), parent.len());
    }

    #[test]
    fn replay_is_deterministic_and_independent_of_construction() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 3),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x55)]),
            ],
        };
        let p1 = parent_with_one(op, 1000);
        // Independently built equivalent parent (insert order differs).
        let mut p2 = UtxoSet::new();
        p2.insert(op, coin(1000, 0, false));
        let a = apply_block(&p1, &body, 1).unwrap();
        let b = apply_block(&p2, &body, 1).unwrap();
        assert_eq!(a.child.commitment(), b.child.commitment());
        assert_eq!(a.undo.commitment(), b.undo.commitment());
        assert_eq!(a.child, b.child);
    }

    // ---- atomicity ----

    #[test]
    fn failure_leaves_parent_unchanged() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let before = parent.commitment();
        // outputs exceed inputs ⇒ error; parent must be untouched.
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(2000, 0x55)]),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::OutputsExceedInputs { .. })
        ));
        assert_eq!(parent.commitment(), before);
        assert!(parent.contains(&op));
    }

    // ---- negative ----

    fn parent1() -> (OutPoint, UtxoSet) {
        let op = OutPoint::new([0x22u8; 32], 0);
        (op, parent_with_one(op, 1000))
    }

    #[test]
    fn duplicate_input_in_one_transaction() {
        let (_op, parent) = parent1();
        let tx = Transaction {
            version: TX_VERSION,
            inputs: vec![
                TxInput {
                    prev_txid: [0x22u8; 32],
                    prev_index: 0,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
                TxInput {
                    prev_txid: [0x22u8; 32],
                    prev_index: 0,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
            ],
            outputs: vec![out(1, 0x55)],
            locktime: 0,
        };
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), tx],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::DuplicateInput { .. })
        ));
    }

    #[test]
    fn duplicate_spend_across_transactions() {
        let (_op, parent) = parent1();
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(500, 0x55)]),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(400, 0x66)]),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::AlreadySpent { .. })
        ));
    }

    #[test]
    fn missing_input() {
        let parent = UtxoSet::new();
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x99u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(1, 0x55)]),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::MissingUtxo { .. })
        ));
    }

    #[test]
    fn outputs_greater_than_inputs() {
        let (_op, parent) = parent1();
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(1001, 0x55)]),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::OutputsExceedInputs { .. })
        ));
    }

    #[test]
    fn input_sum_overflow() {
        let a = OutPoint::new([1u8; 32], 0);
        let b = OutPoint::new([2u8; 32], 0);
        let parent =
            UtxoSet::from_entries([(a, coin(u64::MAX, 0, false)), (b, coin(u64::MAX, 0, false))]);
        let tx = Transaction {
            version: TX_VERSION,
            inputs: vec![
                TxInput {
                    prev_txid: [1u8; 32],
                    prev_index: 0,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
                TxInput {
                    prev_txid: [2u8; 32],
                    prev_index: 0,
                    pubkey: [0u8; 32],
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
            ],
            outputs: vec![out(1, 0x55)],
            locktime: 0,
        };
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), tx],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::InputSumOverflow)
        ));
    }

    #[test]
    fn output_sum_overflow_and_amount_above_max() {
        // A single output above MAX_SUPPLY is out of range (before summing).
        let (_op, parent) = parent1();
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend(
                    [0x22u8; 32],
                    0,
                    SEQUENCE_FINAL,
                    0,
                    vec![out(MAX_SUPPLY_STARDUST + 1, 0x55)],
                ),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::AmountOutOfRange { .. })
        ));
    }

    #[test]
    fn zero_value_output_is_dust_rejected() {
        let (_op, parent) = parent1();
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(0, 0x55)]),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::AmountOutOfRange { amount: 0 })
        ));
    }

    #[test]
    fn overwrite_existing_utxo() {
        // A coinbase whose (txid,0) already exists in the parent state.
        let cb = coinbase(1, 500);
        let existing = OutPoint::new(cb.txid(), 0);
        let parent = UtxoSet::from_entries([(existing, coin(1, 0, true))]);
        let body = BlockBody {
            transactions: vec![cb],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::OverwriteExistingUtxo { .. })
        ));
    }

    #[test]
    fn forward_reference_is_rejected() {
        // tx at index 1 spends an output created by tx at index 2 (later).
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        // tx2 will create (tx2id,0); tx1 tries to spend it.
        let tx2 = spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x77)]);
        let tx2id = tx2.txid();
        let tx1 = spend(tx2id, 0, SEQUENCE_FINAL, 0, vec![out(1, 0x88)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), tx1, tx2],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::ForwardReference { .. })
        ));
    }

    #[test]
    fn unsatisfied_locktime_with_nonfinal_sequence() {
        let (_op, parent) = parent1();
        // locktime 100, non-final sequence, block height 1 ⇒ not met.
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, 0, 100, vec![out(900, 0x55)]),
            ],
        };
        assert!(matches!(
            apply_block(&parent, &body, 1),
            Err(UtxoError::LocktimeNotMet { .. })
        ));
    }

    #[test]
    fn locktime_ignored_when_all_inputs_final() {
        let (_op, parent) = parent1();
        // locktime 100 in the future, but sequence FINAL ⇒ locktime ignored.
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 100, vec![out(900, 0x55)]),
            ],
        };
        assert!(apply_block(&parent, &body, 1).is_ok());
    }

    #[test]
    fn coinbase_not_first_and_multiple_and_wrong_height() {
        let (_op, parent) = parent1();
        // not first: a normal tx at index 0.
        let b1 = BlockBody {
            transactions: vec![spend(
                [0x22u8; 32],
                0,
                SEQUENCE_FINAL,
                0,
                vec![out(1, 0x55)],
            )],
        };
        assert_eq!(
            apply_block(&parent, &b1, 1),
            Err(UtxoError::CoinbaseNotFirst)
        );
        // multiple coinbases.
        let b2 = BlockBody {
            transactions: vec![coinbase(1, 1), coinbase(1, 1)],
        };
        assert!(matches!(
            apply_block(&UtxoSet::new(), &b2, 1),
            Err(UtxoError::MultipleCoinbase { index: 1 })
        ));
        // wrong coinbase height.
        let b3 = BlockBody {
            transactions: vec![coinbase(9, 1)],
        };
        assert!(matches!(
            apply_block(&UtxoSet::new(), &b3, 1),
            Err(UtxoError::CoinbaseHeightMismatch { expected: 1, .. })
        ));
    }

    #[test]
    fn malformed_undo_and_wrong_state_are_rejected() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x55)]),
            ],
        };
        let r = apply_block(&parent, &body, 1).unwrap();
        // Undo with a bogus remove outpoint ⇒ mismatch.
        let mut bad = r.undo.clone();
        bad.remove.push(OutPoint::new([0xEEu8; 32], 7));
        assert!(matches!(
            disconnect_block(&r.child, &bad),
            Err(UtxoError::StateUndoMismatch(_))
        ));
        // Disconnecting against the wrong (parent) state ⇒ mismatch (remove ops
        // are not present in `parent`).
        assert!(matches!(
            disconnect_block(&parent, &r.undo),
            Err(UtxoError::StateUndoMismatch(_))
        ));
    }

    // ---- UTXO-count invariant ----

    #[test]
    fn utxo_count_change_matches_spent_and_created() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 1),
                spend(
                    [0x22u8; 32],
                    0,
                    SEQUENCE_FINAL,
                    0,
                    vec![out(500, 0x55), out(400, 0x66)],
                ),
            ],
        };
        let r = apply_block(&parent, &body, 1).unwrap();
        // child = parent - spent_parent + created_surviving.
        let created_surviving = r.undo.remove.len();
        let spent_parent = r.undo.restore.len();
        assert_eq!(
            r.child.len(),
            parent.len() - spent_parent + created_surviving
        );
    }

    // ---- authorized apply (Phase 104: signatures) ----

    #[test]
    fn authorized_valid_block_accepts_and_matches_the_unsigned_transition() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin_for(&sk, 1000))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        let body = BlockBody {
            transactions: vec![coinbase(1, 10_000_000_000), pay],
        };
        let r = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap();
        assert_eq!(r.level, ValidationLevel::FullTransactionAuthorization);
        assert_eq!(r.unverified_inputs, 0);
        assert_eq!(r.total_fees, 100);
        // The state transition is byte-identical to the non-signature apply — only
        // the accept/reject gate is stricter.
        let u = apply_block(&parent, &body, 1).unwrap();
        assert_eq!(r.child, u.child);
        assert_eq!(r.undo, u.undo);
        assert_eq!(r.total_fees, u.total_fees);
        assert_eq!(r.child.commitment(), u.child.commitment());
    }

    #[test]
    fn authorized_multi_input_spend_authorizes_each_input() {
        let sk0 = skey(7);
        let sk1 = skey(9);
        let a = OutPoint::new([1u8; 32], 0);
        let b = OutPoint::new([2u8; 32], 1);
        let parent = UtxoSet::from_entries([(a, coin_for(&sk0, 700)), (b, coin_for(&sk1, 400))]);
        let pk0 = sk0.verifying_key().to_bytes();
        let pk1 = sk1.verifying_key().to_bytes();
        let mut tx = Transaction {
            version: TX_VERSION,
            inputs: vec![
                TxInput {
                    prev_txid: [1u8; 32],
                    prev_index: 0,
                    pubkey: pk0,
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
                TxInput {
                    prev_txid: [2u8; 32],
                    prev_index: 1,
                    pubkey: pk1,
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
            ],
            outputs: vec![out(600, 0x55), out(450, 0x66)],
            locktime: 0,
        };
        let cache = TxSighashCache::new(&tx);
        let sh0 = sighash(&tx, &cache, 0, 700, 0, &pubkey_hash(&pk0), CHAIN_ID);
        let sh1 = sighash(&tx, &cache, 1, 400, 0, &pubkey_hash(&pk1), CHAIN_ID);
        tx.inputs[0].signature = sk0.sign(&sh0).to_bytes();
        tx.inputs[1].signature = sk1.sign(&sh1).to_bytes();
        let body = BlockBody {
            transactions: vec![coinbase(5, 1), tx],
        };
        let r = apply_block_authorized(&parent, &body, 5, CHAIN_ID).unwrap();
        assert_eq!(r.total_fees, 1100 - 1050);
        assert_eq!(r.unverified_inputs, 0);
    }

    #[test]
    fn authorized_apply_then_disconnect_restores_exact_parent() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin_for(&sk, 1000))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        let body = BlockBody {
            transactions: vec![coinbase(1, 5), pay],
        };
        let r = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap();
        let restored = disconnect_block(&r.child, &r.undo).unwrap();
        assert_eq!(restored, parent);
        assert_eq!(restored.commitment(), parent.commitment());
    }

    #[test]
    fn authorized_replay_is_deterministic() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin_for(&sk, 1000))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        let body = BlockBody {
            transactions: vec![coinbase(1, 3), pay],
        };
        let a = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap();
        let b = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap();
        assert_eq!(a.child.commitment(), b.child.commitment());
        assert_eq!(a.undo.commitment(), b.undo.commitment());
    }

    #[test]
    fn authorized_bad_signature_is_rejected_atomically() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin_for(&sk, 1000))]);
        let before = parent.commitment();
        let mut pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        pay.inputs[0].signature[0] ^= 0xFF; // corrupt after signing
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), pay],
        };
        let e = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap_err();
        assert!(matches!(
            e,
            BlockAuthError::Authorization {
                tx_index: 1,
                input_index: 0,
                source: AuthError::SignatureVerificationFailed,
            }
        ));
        // Authorization failure did not mutate state.
        assert_eq!(parent.commitment(), before);
        assert!(parent.contains(&op));
    }

    #[test]
    fn authorized_pubkey_hash_mismatch_is_classified_not_collapsed() {
        let sk = skey(7);
        let other = skey(8);
        let op = OutPoint::new([0x22u8; 32], 0);
        // The coin is locked to `other`, but the spend reveals/signs with `sk`.
        let parent = UtxoSet::from_entries([(op, coin_for(&other, 1000))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), pay],
        };
        let e = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap_err();
        assert!(matches!(
            e,
            BlockAuthError::Authorization {
                source: AuthError::PubkeyHashMismatch,
                ..
            }
        ));
    }

    #[test]
    fn authorized_wrong_chain_id_is_rejected_as_replay() {
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin_for(&sk, 1000))]);
        // Signed under CHAIN_ID; validated under a different network magic.
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), pay],
        };
        let e = apply_block_authorized(&parent, &body, 1, 0xDEAD_BEEF).unwrap_err();
        assert!(matches!(
            e,
            BlockAuthError::Authorization {
                source: AuthError::SignatureVerificationFailed,
                ..
            }
        ));
    }

    #[test]
    fn authorized_state_error_stays_a_state_error() {
        // A structurally-signed spend that creates value ⇒ a State (not
        // Authorization) failure: authorization must not mask economic rules.
        let sk = skey(7);
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = UtxoSet::from_entries([(op, coin_for(&sk, 1000))]);
        let pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(2000, 0x55)], CHAIN_ID);
        let body = BlockBody {
            transactions: vec![coinbase(1, 1), pay],
        };
        let e = apply_block_authorized(&parent, &body, 1, CHAIN_ID).unwrap_err();
        assert!(matches!(
            e,
            BlockAuthError::State(UtxoError::OutputsExceedInputs { .. })
        ));
    }

    #[test]
    fn signatures_do_not_change_txid_but_change_wtxid() {
        // Regression: the UTXO reference (txid) is stable under signature change,
        // while block identity (wtxid) is not.
        let sk = skey(7);
        let mut pay = signed_spend(&sk, [0x22u8; 32], 0, 1000, vec![out(900, 0x55)], CHAIN_ID);
        let txid_before = pay.txid();
        let wtxid_before = pay.wtxid();
        pay.inputs[0].signature[10] ^= 0xFF;
        assert_eq!(pay.txid(), txid_before, "txid excludes signatures");
        assert_ne!(pay.wtxid(), wtxid_before, "wtxid commits signatures");
    }

    // ---- golden vectors ----

    #[test]
    fn golden_outpoint_ordering() {
        // Deterministic ascending order: txid lexicographic, then index.
        let mut v = vec![
            OutPoint::new([0x02u8; 32], 0),
            OutPoint::new([0x01u8; 32], 5),
            OutPoint::new([0x01u8; 32], 2),
        ];
        v.sort();
        assert_eq!(
            v,
            vec![
                OutPoint::new([0x01u8; 32], 2),
                OutPoint::new([0x01u8; 32], 5),
                OutPoint::new([0x02u8; 32], 0),
            ]
        );
    }

    #[test]
    fn golden_state_and_undo_and_fee_vectors() {
        let op = OutPoint::new([0x22u8; 32], 0);
        let parent = parent_with_one(op, 1000);
        let body = BlockBody {
            transactions: vec![
                coinbase(1, 10_000_000_000),
                spend([0x22u8; 32], 0, SEQUENCE_FINAL, 0, vec![out(900, 0x55)]),
            ],
        };
        let r = apply_block(&parent, &body, 1).unwrap();
        assert_eq!(r.total_fees, 100);
        // Parent: one 1000-Stardust coin at (0x22×32, 0), height 0, non-coinbase.
        assert_eq!(
            hx(&parent.commitment()),
            "6380a05908358a7a6ea31c1216c50a25f363beabe641a7e8aa8a871e54153421"
        );
        // Child: coinbase output + the 900-Stardust payment output (spent coin gone).
        assert_eq!(
            hx(&r.child.commitment()),
            "6831bbcb6b9732116b04fbe509fecff09277eff49441545a075f5f978aea2949"
        );
        // Undo: remove the two created outpoints, restore the one spent coin.
        assert_eq!(
            hx(&r.undo.commitment()),
            "b87eca095d3d4e5e028eb12446513e784d620979961212bd1e506ff9b8d1ef25"
        );
    }

    /// M-09: THE EMPTY-BLOCK RULE WAS DOCUMENTED AS LOCKED AND ASSERTED BY
    /// NOTHING.
    ///
    /// `docs/Consensus-Surface-Shipping.md` §3 lists "a block with no
    /// transactions is rejected" with coverage **Locked**. Extending the
    /// per-rule citation audit to §3 and §6 on 2026-12-28 found no test
    /// anywhere in the tree that reaches either site enforcing it: `apply_block`
    /// and `apply_block_authorized` each return `EmptyBlock` from their own
    /// `txs.is_empty()` guard, and nothing passed an empty body to either. The
    /// "empty coinbase" tests nearby are a different rule — a coinbase with no
    /// *outputs*, not a body with no *transactions* — and the name is close
    /// enough that a reader scanning for coverage would take them for this.
    ///
    /// BOTH SITES, because the rule is enforced twice and a coverage claim that
    /// rests on one of them is half a claim. The authorized path wraps the error
    /// through `BlockAuthError::State`, so this also pins that an empty body is
    /// a state error there and not an authorization failure — the same
    /// distinction two citations in that document got wrong.
    #[test]
    fn m09_an_empty_body_is_rejected_by_both_apply_paths() {
        let parent = UtxoSet::new();
        let empty = BlockBody {
            transactions: Vec::new(),
        };

        assert!(
            matches!(apply_block(&parent, &empty, 1), Err(UtxoError::EmptyBlock)),
            "apply_block accepted a block with no transactions"
        );
        assert!(
            matches!(
                apply_block_authorized(&parent, &empty, 1, CHAIN_ID),
                Err(BlockAuthError::State(UtxoError::EmptyBlock))
            ),
            "apply_block_authorized accepted a block with no transactions, or classified an \
             empty body as something other than a state error"
        );

        // AND THE EMPTINESS IS WHAT WAS REJECTED. The same parent and the same
        // height with one coinbase in the body is accepted, so neither
        // rejection above can be the height or the empty UTXO set.
        let one = BlockBody {
            transactions: vec![coinbase(1, 10_000_000_000)],
        };
        apply_block(&parent, &one, 1).expect("a coinbase-only block at the same height is valid");
    }
}
