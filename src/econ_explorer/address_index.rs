//! The address index (Phase 117): deterministic ownership history per `pkh`.
//!
//! **Ownership is never inferred.** An output is attributed to exactly the 32-byte
//! `pkh` it locks to — the same value [`crate::authorization::pubkey_hash`]
//! produces and the same value consensus checks a spender against. No heuristic
//! clustering, no "probably the same owner", no change detection. An output whose
//! `output_type` this version cannot interpret is counted in the block and
//! transaction indexes but attributed to no address at all.

use std::collections::BTreeSet;

use crate::utxo::OutPoint;

use super::{ExplorerError, Map};

/// Everything the index knows about one `pkh`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct AddressRecord {
    /// Every output ever locked to this `pkh`, ordered by outpoint.
    pub received: BTreeSet<OutPoint>,
    /// Those of them that have been spent, ordered by outpoint.
    pub spent: BTreeSet<OutPoint>,
    /// Σ of every output ever received.
    pub total_received: u64,
    /// Σ of every output spent.
    pub total_sent: u64,
    /// Every transaction that created or spent one of these outputs.
    pub transactions: BTreeSet<[u8; 32]>,
}

impl AddressRecord {
    /// Confirmed balance: `total_received − total_sent`.
    pub fn balance(&self) -> u64 {
        self.total_received.saturating_sub(self.total_sent)
    }
    /// Outputs still unspent, ordered by outpoint.
    pub fn unspent(&self) -> Vec<OutPoint> {
        self.received
            .iter()
            .filter(|op| !self.spent.contains(op))
            .copied()
            .collect()
    }
    /// Number of transactions that touched this address.
    pub fn tx_count(&self) -> usize {
        self.transactions.len()
    }
}

/// Address history by `pkh`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct AddressIndex {
    by_pkh: Map<[u8; 32], AddressRecord>,
}

impl AddressIndex {
    /// An empty index.
    pub fn new() -> AddressIndex {
        AddressIndex::default()
    }

    /// Number of addresses that have ever appeared.
    pub fn len(&self) -> usize {
        self.by_pkh.len()
    }
    /// Whether nothing is indexed.
    pub fn is_empty(&self) -> bool {
        self.by_pkh.is_empty()
    }
    /// The record for `pkh`.
    pub fn get(&self, pkh: &[u8; 32]) -> Option<&AddressRecord> {
        self.by_pkh.get(pkh)
    }
    /// Every `pkh`, ordered.
    pub fn keys(&self) -> impl Iterator<Item = &[u8; 32]> {
        self.by_pkh.keys()
    }
    /// Every record, ordered by `pkh`.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8; 32], &AddressRecord)> {
        self.by_pkh.iter()
    }

    /// Record that `outpoint` worth `amount` was created for `pkh`.
    pub fn credit(&mut self, pkh: [u8; 32], outpoint: OutPoint, amount: u64) {
        let rec = self.by_pkh.entry(pkh).or_default();
        if rec.received.insert(outpoint) {
            rec.total_received = rec.total_received.saturating_add(amount);
        }
    }

    /// Record that `outpoint` worth `amount` was spent from `pkh`.
    pub fn debit(&mut self, pkh: [u8; 32], outpoint: OutPoint, amount: u64) {
        let rec = self.by_pkh.entry(pkh).or_default();
        if rec.spent.insert(outpoint) {
            rec.total_sent = rec.total_sent.saturating_add(amount);
        }
    }

    /// Undo a credit (a disconnected block).
    pub fn uncredit(&mut self, pkh: &[u8; 32], outpoint: &OutPoint, amount: u64) {
        if let Some(rec) = self.by_pkh.get_mut(pkh) {
            if rec.received.remove(outpoint) {
                rec.total_received = rec.total_received.saturating_sub(amount);
            }
            self.prune(*pkh);
        }
    }

    /// Undo a debit (a disconnected block).
    pub fn undebit(&mut self, pkh: &[u8; 32], outpoint: &OutPoint, amount: u64) {
        if let Some(rec) = self.by_pkh.get_mut(pkh) {
            if rec.spent.remove(outpoint) {
                rec.total_sent = rec.total_sent.saturating_sub(amount);
            }
            self.prune(*pkh);
        }
    }

    /// Note that `txid` touched `pkh`.
    pub fn touch(&mut self, pkh: [u8; 32], txid: [u8; 32]) {
        self.by_pkh
            .entry(pkh)
            .or_default()
            .transactions
            .insert(txid);
    }

    /// Forget that `txid` touched `pkh`.
    pub fn untouch(&mut self, pkh: &[u8; 32], txid: &[u8; 32]) {
        if let Some(rec) = self.by_pkh.get_mut(pkh) {
            rec.transactions.remove(txid);
            self.prune(*pkh);
        }
    }

    /// Drop an address that no longer has any history, so a disconnected block
    /// leaves the index byte-identical to one that never saw it.
    fn prune(&mut self, pkh: [u8; 32]) {
        let empty = self
            .by_pkh
            .get(&pkh)
            .map(|r| r.received.is_empty() && r.spent.is_empty() && r.transactions.is_empty())
            .unwrap_or(false);
        if empty {
            self.by_pkh.remove(&pkh);
        }
    }

    // -- encoding ----------------------------------------------------------

    /// Append the canonical encoding.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&(self.by_pkh.len() as u64).to_le_bytes());
        for (pkh, rec) in &self.by_pkh {
            out.extend_from_slice(pkh);
            out.extend_from_slice(&rec.total_received.to_le_bytes());
            out.extend_from_slice(&rec.total_sent.to_le_bytes());
            out.extend_from_slice(&(rec.received.len() as u64).to_le_bytes());
            for op in &rec.received {
                out.extend_from_slice(&op.txid);
                out.extend_from_slice(&op.index.to_le_bytes());
            }
            out.extend_from_slice(&(rec.spent.len() as u64).to_le_bytes());
            for op in &rec.spent {
                out.extend_from_slice(&op.txid);
                out.extend_from_slice(&op.index.to_le_bytes());
            }
            out.extend_from_slice(&(rec.transactions.len() as u64).to_le_bytes());
            for t in &rec.transactions {
                out.extend_from_slice(t);
            }
        }
    }

    /// Read the canonical encoding.
    pub fn decode(r: &mut super::store::Reader<'_>) -> Result<AddressIndex, ExplorerError> {
        let n = r.u64()?;
        let mut index = AddressIndex::new();
        for _ in 0..n {
            let pkh = r.hash()?;
            let mut rec = AddressRecord {
                total_received: r.u64()?,
                total_sent: r.u64()?,
                ..AddressRecord::default()
            };
            let received = r.u64()?;
            for _ in 0..received {
                rec.received.insert(r.outpoint()?);
            }
            let spent = r.u64()?;
            for _ in 0..spent {
                rec.spent.insert(r.outpoint()?);
            }
            let txs = r.u64()?;
            for _ in 0..txs {
                rec.transactions.insert(r.hash()?);
            }
            index.by_pkh.insert(pkh, rec);
        }
        Ok(index)
    }
}
