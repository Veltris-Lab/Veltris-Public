//! The output index (Phase 117): every output the chain has created, live or
//! spent, with its creation and spend heights.
//!
//! Live entries are exactly the chain's active UTXO set — a verification pass
//! compares the two entry by entry, which is what proves the index has not
//! drifted. Maturity is evaluated with the frozen
//! [`crate::econ_block::COINBASE_MATURITY`]; nothing about spendability is
//! re-decided here.

use crate::econ_block::COINBASE_MATURITY;
use crate::utxo::{OutPoint, Utxo};

use super::{ExplorerError, Map};

/// One indexed output.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UtxoRecord {
    /// Amount in Stardust.
    pub amount: u64,
    /// The consensus output type.
    pub output_type: u8,
    /// The `pkh` it locks to.
    pub pkh: [u8; 32],
    /// The height of the block that created it.
    pub created_height: u64,
    /// Whether it was created by a coinbase.
    pub is_coinbase: bool,
    /// The height of the block that spent it, if any.
    pub spent_height: Option<u64>,
    /// The transaction that spent it, if any.
    pub spent_by: Option<[u8; 32]>,
}

impl UtxoRecord {
    /// Whether this output is still unspent.
    pub fn is_live(&self) -> bool {
        self.spent_height.is_none()
    }

    /// Whether it could be spent in a block at `next_height`, using the frozen
    /// maturity rule. A non-coinbase output is always mature.
    pub fn is_mature_at(&self, next_height: u64) -> bool {
        if !self.is_coinbase {
            return true;
        }
        match self.created_height.checked_add(COINBASE_MATURITY) {
            Some(matures_at) => next_height >= matures_at,
            None => false,
        }
    }

    /// The coin as consensus models it.
    pub fn as_utxo(&self) -> Utxo {
        Utxo {
            amount: self.amount,
            output_type: self.output_type,
            pkh: self.pkh,
            height_created: self.created_height,
            is_coinbase: self.is_coinbase,
        }
    }
}

/// Outputs by outpoint, live and spent.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct UtxoIndex {
    by_outpoint: Map<OutPoint, UtxoRecord>,
    live: usize,
}

impl UtxoIndex {
    /// An empty index.
    pub fn new() -> UtxoIndex {
        UtxoIndex::default()
    }

    /// Total outputs indexed (live + spent).
    pub fn len(&self) -> usize {
        self.by_outpoint.len()
    }
    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.by_outpoint.is_empty()
    }
    /// Number of live (unspent) outputs.
    pub fn live_count(&self) -> usize {
        self.live
    }
    /// Number of spent outputs.
    pub fn spent_count(&self) -> usize {
        self.by_outpoint.len() - self.live
    }

    /// The record at `outpoint`, live or spent.
    pub fn get(&self, outpoint: &OutPoint) -> Option<&UtxoRecord> {
        self.by_outpoint.get(outpoint)
    }

    /// Whether `outpoint` is indexed and unspent.
    pub fn is_live(&self, outpoint: &OutPoint) -> bool {
        self.by_outpoint.get(outpoint).is_some_and(|r| r.is_live())
    }

    /// Every live output, ordered by outpoint.
    pub fn live(&self) -> impl Iterator<Item = (&OutPoint, &UtxoRecord)> {
        self.by_outpoint.iter().filter(|(_, r)| r.is_live())
    }

    /// Every record, ordered by outpoint.
    pub fn iter(&self) -> impl Iterator<Item = (&OutPoint, &UtxoRecord)> {
        self.by_outpoint.iter()
    }

    /// Σ of live output amounts.
    pub fn live_value(&self) -> u128 {
        self.live().map(|(_, r)| r.amount as u128).sum()
    }

    /// Σ of live coinbase outputs not yet mature at `next_height`.
    pub fn immature_value(&self, next_height: u64) -> u128 {
        self.live()
            .filter(|(_, r)| !r.is_mature_at(next_height))
            .map(|(_, r)| r.amount as u128)
            .sum()
    }

    /// Record a newly created output.
    pub fn create(&mut self, outpoint: OutPoint, coin: &Utxo, height: u64, is_coinbase: bool) {
        let record = UtxoRecord {
            amount: coin.amount,
            output_type: coin.output_type,
            pkh: coin.pkh,
            created_height: height,
            is_coinbase,
            spent_height: None,
            spent_by: None,
        };
        if let Some(previous) = self.by_outpoint.insert(outpoint, record) {
            if previous.is_live() {
                self.live -= 1;
            }
        }
        self.live += 1;
    }

    /// Mark `outpoint` spent. Returns the record as it was before, so the caller
    /// can attribute the spend to its address.
    pub fn spend(
        &mut self,
        outpoint: &OutPoint,
        height: u64,
        txid: [u8; 32],
    ) -> Result<UtxoRecord, ExplorerError> {
        let record = self
            .by_outpoint
            .get_mut(outpoint)
            .ok_or(ExplorerError::MissingOutput {
                outpoint: *outpoint,
            })?;
        if record.is_live() {
            self.live -= 1;
        }
        record.spent_height = Some(height);
        record.spent_by = Some(txid);
        Ok(*record)
    }

    /// Undo a spend (a disconnected block).
    pub fn unspend(&mut self, outpoint: &OutPoint) -> Option<UtxoRecord> {
        let record = self.by_outpoint.get_mut(outpoint)?;
        if !record.is_live() {
            self.live += 1;
        }
        record.spent_height = None;
        record.spent_by = None;
        Some(*record)
    }

    /// Remove an output entirely (a disconnected block's creations).
    pub fn remove(&mut self, outpoint: &OutPoint) -> Option<UtxoRecord> {
        let record = self.by_outpoint.remove(outpoint)?;
        if record.is_live() {
            self.live -= 1;
        }
        Some(record)
    }

    // -- encoding ----------------------------------------------------------

    /// Append the canonical encoding.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.by_outpoint.len() as u64).to_le_bytes());
        for (op, r) in &self.by_outpoint {
            out.extend_from_slice(&op.txid);
            out.extend_from_slice(&op.index.to_le_bytes());
            out.extend_from_slice(&r.amount.to_le_bytes());
            out.push(r.output_type);
            out.extend_from_slice(&r.pkh);
            out.extend_from_slice(&r.created_height.to_le_bytes());
            out.push(u8::from(r.is_coinbase));
            match (r.spent_height, r.spent_by) {
                (Some(h), Some(t)) => {
                    out.push(1);
                    out.extend_from_slice(&h.to_le_bytes());
                    out.extend_from_slice(&t);
                }
                _ => {
                    out.push(0);
                    out.extend_from_slice(&0u64.to_le_bytes());
                    out.extend_from_slice(&[0u8; 32]);
                }
            }
        }
    }

    /// Read the canonical encoding.
    pub fn decode(r: &mut super::store::Reader<'_>) -> Result<UtxoIndex, ExplorerError> {
        let n = r.u64()?;
        let mut index = UtxoIndex::new();
        for _ in 0..n {
            let outpoint = r.outpoint()?;
            let amount = r.u64()?;
            let output_type = r.u8()?;
            let pkh = r.hash()?;
            let created_height = r.u64()?;
            let is_coinbase = r.bool()?;
            let spent = r.bool()?;
            let spent_h = r.u64()?;
            let spent_t = r.hash()?;
            let record = UtxoRecord {
                amount,
                output_type,
                pkh,
                created_height,
                is_coinbase,
                spent_height: if spent { Some(spent_h) } else { None },
                spent_by: if spent { Some(spent_t) } else { None },
            };
            if record.is_live() {
                index.live += 1;
            }
            index.by_outpoint.insert(outpoint, record);
        }
        Ok(index)
    }
}
