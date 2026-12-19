//! Deterministic chain statistics derived from the indexes (Phase 117).
//!
//! Every figure is a pure function of the index, so the same chain always yields
//! the same statistics. Nothing here re-derives a consensus quantity: subsidy and
//! issuance come from what the coinbase actually claimed in indexed blocks, and
//! maturity uses the frozen [`crate::econ_block::COINBASE_MATURITY`].

use crate::u256::U256;

use super::Explorer;

/// A snapshot of the indexed chain.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChainStats {
    /// The indexed tip height.
    pub height: u64,
    /// Cumulative chain work at the tip.
    pub chain_work: U256,
    /// The tip's compact target.
    pub nbits: u32,
    /// The **display** difficulty at the tip (`pow_limit / target`).
    pub difficulty: Option<U256>,
    /// Blocks indexed (including genesis).
    pub block_count: usize,
    /// Transactions indexed (including coinbases).
    pub transaction_count: usize,
    /// Σ serialized body bytes.
    pub total_block_bytes: u128,
    /// Mean serialized body size over indexed blocks, truncated.
    pub average_block_size: u64,
    /// The largest indexed body, in bytes.
    pub largest_block_size: u32,
    /// The height of that block.
    pub largest_block_height: u64,
    /// Σ fees over indexed transactions.
    pub total_fees: u128,
    /// Coins ever issued: Σ (coinbase outputs − fees) over indexed blocks.
    pub total_supply: u128,
    /// Σ live output amounts — every coin that exists right now.
    pub utxo_value: u128,
    /// Live coins that are still immature coinbase output.
    pub immature_supply: u128,
    /// Live coins spendable at `height + 1`.
    pub circulating_supply: u128,
    /// Live outputs.
    pub utxo_count: usize,
    /// Outputs that have been spent.
    pub spent_output_count: usize,
    /// Addresses that have ever appeared.
    pub address_count: usize,
    /// Mempool transactions, supplied by the caller (read-only to the explorer).
    pub mempool_size: usize,
}

/// Compute statistics over `e`.
pub fn compute(e: &Explorer, mempool_size: usize) -> ChainStats {
    let pow_limit = e.config().pow_limit;
    let tip = e.blocks().tip();
    let largest = e.blocks().largest();
    let block_count = e.blocks().len();
    let next_height = e.tip_height().saturating_add(1);

    let utxo_value = e.outputs().live_value();
    let immature_supply = e.outputs().immature_value(next_height);

    ChainStats {
        height: e.tip_height(),
        chain_work: tip.map(|b| b.work).unwrap_or(U256::ZERO),
        nbits: tip.map(|b| b.nbits).unwrap_or(0),
        difficulty: tip.and_then(|b| b.difficulty(pow_limit)),
        block_count,
        transaction_count: e.transactions().len(),
        total_block_bytes: e.total_block_bytes(),
        average_block_size: if block_count == 0 {
            0
        } else {
            (e.total_block_bytes() / block_count as u128).min(u64::MAX as u128) as u64
        },
        largest_block_size: largest.map(|b| b.size).unwrap_or(0),
        largest_block_height: largest.map(|b| b.height).unwrap_or(0),
        total_fees: e.transactions().total_fees(),
        total_supply: e.indexed_issuance() as u128,
        utxo_value,
        immature_supply,
        circulating_supply: utxo_value.saturating_sub(immature_supply),
        utxo_count: e.outputs().live_count(),
        spent_output_count: e.outputs().spent_count(),
        address_count: e.addresses().len(),
        mempool_size,
    }
}
