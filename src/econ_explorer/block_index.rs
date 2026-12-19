//! The block index (Phase 117): every indexed block by height and by hash.
//!
//! Derived entirely from the canonical header and body — nothing is recomputed
//! that consensus already decided. `work` is the cumulative chain work the frozen
//! chain reports; `nbits` is the header's own compact target; `difficulty` is a
//! **display** ratio computed on demand from the pow limit, never stored as a
//! consensus value.

use crate::u256::U256;

use super::{ExplorerError, Map};

/// One indexed block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BlockRecord {
    /// Block height.
    pub height: u64,
    /// Block identity (the frozen header hash).
    pub hash: [u8; 32],
    /// Its parent's identity.
    pub parent: [u8; 32],
    /// Header timestamp.
    pub timestamp: u64,
    /// Header compact target.
    pub nbits: u32,
    /// Cumulative chain work at this block.
    pub work: U256,
    /// Number of transactions in the body (`0` for the bodyless genesis).
    pub tx_count: u32,
    /// Serialized body size in bytes (`0` for genesis).
    pub size: u32,
    /// Σ fees of the block's non-coinbase transactions.
    pub fees: u64,
    /// Σ coinbase output amounts.
    pub coinbase_value: u64,
}

impl BlockRecord {
    /// The decoded target, or `None` if `nbits` is not decodable under
    /// `pow_limit` (genesis-only chains use a valid one, so this is defensive).
    pub fn target(&self, pow_limit: U256) -> Option<U256> {
        crate::compact_target::decode_compact_target(self.nbits, pow_limit).ok()
    }

    /// The **display** difficulty `pow_limit / target`. Consensus compares the
    /// digest against `target` and nothing else; this value is presentational.
    pub fn difficulty(&self, pow_limit: U256) -> Option<U256> {
        self.target(pow_limit)
            .and_then(|t| pow_limit.checked_div(t))
    }
}

/// Blocks by height, with a hash → height lookup.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct BlockIndex {
    by_height: Map<u64, BlockRecord>,
    by_hash: Map<[u8; 32], u64>,
}

impl BlockIndex {
    /// An empty index.
    pub fn new() -> BlockIndex {
        BlockIndex::default()
    }

    /// Number of indexed blocks.
    pub fn len(&self) -> usize {
        self.by_height.len()
    }
    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.by_height.is_empty()
    }

    /// Insert (or replace) a block.
    pub fn insert(&mut self, record: BlockRecord) {
        self.by_hash.insert(record.hash, record.height);
        self.by_height.insert(record.height, record);
    }

    /// Remove the block at `height`, if any.
    pub fn remove(&mut self, height: u64) -> Option<BlockRecord> {
        let r = self.by_height.remove(&height)?;
        self.by_hash.remove(&r.hash);
        Some(r)
    }

    /// The block at `height`.
    pub fn by_height(&self, height: u64) -> Option<&BlockRecord> {
        self.by_height.get(&height)
    }

    /// The block with `hash`.
    pub fn by_hash(&self, hash: &[u8; 32]) -> Option<&BlockRecord> {
        let h = self.by_hash.get(hash)?;
        self.by_height.get(h)
    }

    /// Whether `hash` is indexed.
    pub fn contains_hash(&self, hash: &[u8; 32]) -> bool {
        self.by_hash.contains_key(hash)
    }

    /// The highest indexed block.
    pub fn tip(&self) -> Option<&BlockRecord> {
        self.by_height.values().next_back()
    }

    /// The `count` most recent blocks, newest first.
    pub fn latest(&self, count: usize) -> Vec<&BlockRecord> {
        self.by_height.values().rev().take(count).collect()
    }

    /// Blocks in `[from, to]`, ascending. An out-of-range end is clamped; an
    /// inverted range is empty.
    pub fn range(&self, from: u64, to: u64) -> Vec<&BlockRecord> {
        if from > to {
            return Vec::new();
        }
        self.by_height.range(from..=to).map(|(_, v)| v).collect()
    }

    /// Every record, ascending by height.
    pub fn iter(&self) -> impl Iterator<Item = &BlockRecord> {
        self.by_height.values()
    }

    /// The largest indexed block by serialized size (ties by lowest height).
    pub fn largest(&self) -> Option<&BlockRecord> {
        self.by_height
            .values()
            .max_by(|a, b| a.size.cmp(&b.size).then_with(|| b.height.cmp(&a.height)))
    }

    // -- encoding ----------------------------------------------------------

    /// Append the canonical encoding.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.by_height.len() as u64).to_le_bytes());
        for r in self.by_height.values() {
            out.extend_from_slice(&r.height.to_le_bytes());
            out.extend_from_slice(&r.hash);
            out.extend_from_slice(&r.parent);
            out.extend_from_slice(&r.timestamp.to_le_bytes());
            out.extend_from_slice(&r.nbits.to_le_bytes());
            out.extend_from_slice(&r.work.to_be_bytes());
            out.extend_from_slice(&r.tx_count.to_le_bytes());
            out.extend_from_slice(&r.size.to_le_bytes());
            out.extend_from_slice(&r.fees.to_le_bytes());
            out.extend_from_slice(&r.coinbase_value.to_le_bytes());
        }
    }

    /// Read the canonical encoding.
    pub fn decode(r: &mut super::store::Reader<'_>) -> Result<BlockIndex, ExplorerError> {
        let n = r.u64()?;
        let mut index = BlockIndex::new();
        for _ in 0..n {
            let record = BlockRecord {
                height: r.u64()?,
                hash: r.hash()?,
                parent: r.hash()?,
                timestamp: r.u64()?,
                nbits: r.u32()?,
                work: U256::from_be_bytes(r.hash()?),
                tx_count: r.u32()?,
                size: r.u32()?,
                fees: r.u64()?,
                coinbase_value: r.u64()?,
            };
            index.insert(record);
        }
        Ok(index)
    }
}
