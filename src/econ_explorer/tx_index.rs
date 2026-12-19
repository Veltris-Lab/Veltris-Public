//! The transaction index (Phase 117): every confirmed transaction, where it
//! lives, and what it cost.
//!
//! Sizes come from [`crate::block_body::Transaction::serialize`] and identities
//! from `txid` — the frozen functions, never a re-implementation. The fee is
//! `Σ inputs − Σ outputs`, with input values resolved from the output index the
//! engine maintains as it walks the chain; a coinbase has no fee and is flagged.

use super::{ExplorerError, Map};

/// One indexed transaction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxRecord {
    /// The transaction identity.
    pub txid: [u8; 32],
    /// The block that contains it.
    pub block_hash: [u8; 32],
    /// That block's height (the confirmation height).
    pub height: u64,
    /// Its position in the block (`0` is the coinbase).
    pub position: u32,
    /// Whether it is the coinbase.
    pub is_coinbase: bool,
    /// Serialized size in bytes.
    pub size: u32,
    /// Fee in Stardust (`0` for a coinbase).
    pub fee: u64,
    /// Number of inputs.
    pub input_count: u32,
    /// Number of outputs.
    pub output_count: u32,
    /// Σ output amounts.
    pub output_value: u64,
}

impl TxRecord {
    /// Confirmations at `tip_height`.
    pub fn confirmations(&self, tip_height: u64) -> u64 {
        tip_height.saturating_sub(self.height) + 1
    }
}

/// Transactions by `txid`, with a per-block listing.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TxIndex {
    by_txid: Map<[u8; 32], TxRecord>,
    by_block: Map<[u8; 32], Vec<[u8; 32]>>,
}

impl TxIndex {
    /// An empty index.
    pub fn new() -> TxIndex {
        TxIndex::default()
    }

    /// Number of indexed transactions.
    pub fn len(&self) -> usize {
        self.by_txid.len()
    }
    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.by_txid.is_empty()
    }

    /// Insert (or replace) a transaction.
    pub fn insert(&mut self, record: TxRecord) {
        let list = self.by_block.entry(record.block_hash).or_default();
        if !list.contains(&record.txid) {
            list.push(record.txid);
        }
        self.by_txid.insert(record.txid, record);
    }

    /// Remove one transaction.
    pub fn remove(&mut self, txid: &[u8; 32]) -> Option<TxRecord> {
        let r = self.by_txid.remove(txid)?;
        if let Some(list) = self.by_block.get_mut(&r.block_hash) {
            list.retain(|t| t != txid);
            if list.is_empty() {
                self.by_block.remove(&r.block_hash);
            }
        }
        Some(r)
    }

    /// The transaction `txid`.
    pub fn get(&self, txid: &[u8; 32]) -> Option<&TxRecord> {
        self.by_txid.get(txid)
    }

    /// Whether `txid` is indexed.
    pub fn contains(&self, txid: &[u8; 32]) -> bool {
        self.by_txid.contains_key(txid)
    }

    /// The transactions of a block, in block order.
    pub fn in_block(&self, block_hash: &[u8; 32]) -> Vec<&TxRecord> {
        match self.by_block.get(block_hash) {
            None => Vec::new(),
            Some(list) => list.iter().filter_map(|t| self.by_txid.get(t)).collect(),
        }
    }

    /// Every record, ordered by `txid`.
    pub fn iter(&self) -> impl Iterator<Item = &TxRecord> {
        self.by_txid.values()
    }

    /// Σ fees over every indexed transaction.
    pub fn total_fees(&self) -> u128 {
        self.by_txid.values().map(|r| r.fee as u128).sum()
    }

    // -- encoding ----------------------------------------------------------

    /// Append the canonical encoding.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.by_txid.len() as u64).to_le_bytes());
        for r in self.by_txid.values() {
            out.extend_from_slice(&r.txid);
            out.extend_from_slice(&r.block_hash);
            out.extend_from_slice(&r.height.to_le_bytes());
            out.extend_from_slice(&r.position.to_le_bytes());
            out.push(u8::from(r.is_coinbase));
            out.extend_from_slice(&r.size.to_le_bytes());
            out.extend_from_slice(&r.fee.to_le_bytes());
            out.extend_from_slice(&r.input_count.to_le_bytes());
            out.extend_from_slice(&r.output_count.to_le_bytes());
            out.extend_from_slice(&r.output_value.to_le_bytes());
        }
    }

    /// Read the canonical encoding. Per-block listings are rebuilt in block order
    /// (by position), so the decoded index equals the encoded one exactly.
    pub fn decode(r: &mut super::store::Reader<'_>) -> Result<TxIndex, ExplorerError> {
        let n = r.u64()?;
        let mut records = Vec::with_capacity(n.min(1 << 20) as usize);
        for _ in 0..n {
            records.push(TxRecord {
                txid: r.hash()?,
                block_hash: r.hash()?,
                height: r.u64()?,
                position: r.u32()?,
                is_coinbase: r.bool()?,
                size: r.u32()?,
                fee: r.u64()?,
                input_count: r.u32()?,
                output_count: r.u32()?,
                output_value: r.u64()?,
            });
        }
        // Insert in block order so `by_block` lists match the original.
        records.sort_by(|a, b| {
            a.height
                .cmp(&b.height)
                .then_with(|| a.position.cmp(&b.position))
        });
        let mut index = TxIndex::new();
        for record in records {
            index.insert(record);
        }
        Ok(index)
    }
}
