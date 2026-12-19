//! Deterministic explorer backend and indexing engine (Phase 117).
//!
//! **A read model, never the source of truth.** The canonical chain
//! ([`crate::econ_chain::EconomicChain`]) remains authoritative; everything here
//! is derived from it and can be thrown away and rebuilt byte-for-byte at any
//! time. No index value ever feeds back into consensus, the wallet, the mempool,
//! templates, or relay — the data flows one way:
//!
//! ```text
//! EconomicChain (authoritative)
//!        │  headers + bodies + the active UTXO set
//!        ▼
//!   Explorer ── block_index · tx_index · address_index · utxo_index
//!        ▼
//!   stats + typed query APIs   (Rust only — no REST, no HTML, no frontend)
//! ```
//!
//! It is named `econ_explorer` because [`crate::explorer`] is the **legacy**
//! account/nonce HTML explorer of the incompatible legacy stack, which this phase
//! does not touch.
//!
//! # Determinism
//!
//! Every collection is a [`BTreeMap`](std::collections::BTreeMap) or
//! [`BTreeSet`](std::collections::BTreeSet) keyed by a canonical identity
//! (height, hash, `txid`, `pkh`, outpoint), so iteration, serialization, and every
//! query answer in a fixed order. [`Explorer::commitment`] is a BLAKE3 over the
//! canonical encoding of the whole index: **two nodes with the same chain produce
//! the same commitment**, and a rebuild produces the same commitment as
//! incremental indexing.
//!
//! # Ownership
//!
//! Ownership is **never inferred**. An output is attributed to exactly the `pkh`
//! it locks to and to nothing else; an output type this version cannot interpret
//! is counted in the block and transaction indexes but attributed to no address.
//!
//! # Scope
//!
//! Indexing and typed Rust queries only. Building a REST surface, HTML, or a
//! frontend on top of this is explicitly out of scope for this phase.

pub mod address_index;
pub mod block_index;
pub mod rebuild;
pub mod stats;
pub mod store;
pub mod tx_index;
pub mod utxo_index;

use std::collections::BTreeMap;

use crate::econ_address::{Address, AddressNetwork};
use crate::u256::U256;
use crate::utxo::{OutPoint, UtxoSet};

pub use address_index::{AddressIndex, AddressRecord};
pub use block_index::{BlockIndex, BlockRecord};
pub use stats::ChainStats;
pub use tx_index::{TxIndex, TxRecord};
pub use utxo_index::{UtxoIndex, UtxoRecord};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why an on-disk index could not be read. Structured, never a bare string.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CorruptReason {
    /// The file does not begin with the index magic.
    BadMagic,
    /// The file ended before the format did.
    Truncated {
        /// Bytes the format needed at that point.
        needed: usize,
        /// Bytes available.
        available: usize,
    },
    /// The trailing integrity digest does not match the payload.
    Integrity,
    /// A field held a value the format does not allow.
    BadField {
        /// Which field.
        field: &'static str,
    },
    /// Bytes remained after the last record.
    TrailingBytes {
        /// How many.
        count: usize,
    },
}

/// Why the index must be discarded and rebuilt.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum RebuildReason {
    /// The index describes a different genesis (a different network).
    GenesisMismatch,
    /// The index's tip is not on the chain's active branch.
    TipNotOnChain,
    /// The index is ahead of the chain.
    IndexAheadOfChain {
        /// The index height.
        index_height: u64,
        /// The chain height.
        chain_height: u64,
    },
    /// The index was never built.
    Empty,
}

/// Why a verification pass failed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VerificationFailure {
    /// The index tip differs from the chain tip.
    TipMismatch {
        /// The index height.
        index_height: u64,
        /// The chain height.
        chain_height: u64,
    },
    /// The live UTXO set differs from the chain's.
    UtxoCountMismatch {
        /// Live outputs the index holds.
        index_count: usize,
        /// Outputs the chain holds.
        chain_count: usize,
    },
    /// A specific output disagrees with the chain.
    UtxoMismatch {
        /// The offending outpoint.
        outpoint: OutPoint,
    },
    /// Indexed issuance disagrees with the chain.
    IssuanceMismatch {
        /// What the index computed.
        index: u64,
        /// What the chain reports.
        chain: u64,
    },
}

/// Why an explorer operation failed. Every class is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExplorerError {
    /// The stored index is corrupt.
    CorruptIndex(CorruptReason),
    /// A block the operation needs is not indexed or not on the chain.
    MissingBlock {
        /// The height that is missing.
        height: u64,
    },
    /// A block hash the operation needs is unknown.
    MissingBlockHash {
        /// The hash that is missing.
        hash: [u8; 32],
    },
    /// A transaction the operation needs is not indexed.
    MissingTransaction {
        /// The `txid` that is missing.
        txid: [u8; 32],
    },
    /// A block body the chain does not have (a pruned node).
    MissingBody {
        /// The height whose body is unavailable.
        height: u64,
        /// The block identity.
        hash: [u8; 32],
    },
    /// An output an indexed input spends is not in the index.
    MissingOutput {
        /// The offending outpoint.
        outpoint: OutPoint,
    },
    /// The stored index format is not one this build understands.
    UnsupportedVersion {
        /// The version in the file.
        got: u32,
        /// The version this build writes.
        expected: u32,
    },
    /// The index cannot be advanced and must be rebuilt.
    RebuildRequired(RebuildReason),
    /// A verification pass found a disagreement with the chain.
    VerificationFailed(VerificationFailure),
    /// An I/O failure. The message never contains an internal path.
    Io(&'static str),
}

impl core::fmt::Display for ExplorerError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ExplorerError {}

// ---------------------------------------------------------------------------
// Configuration & the explorer
// ---------------------------------------------------------------------------

/// What the index needs to know about the network it describes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ExplorerConfig {
    /// The network proof-of-work limit (for the difficulty display value).
    pub pow_limit: U256,
    /// The address network, so queries can render addresses.
    pub network: AddressNetwork,
}

/// The deterministic read model over the canonical chain.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Explorer {
    config: ExplorerConfig,
    blocks: BlockIndex,
    txs: TxIndex,
    addresses: AddressIndex,
    utxos: UtxoIndex,
    genesis_hash: [u8; 32],
    tip_height: u64,
    tip_hash: [u8; 32],
    /// Σ (coinbase outputs − fees) over indexed blocks: the issuance the index
    /// derived for itself, checked against the chain by verification.
    issuance: u64,
    /// Σ serialized body sizes, for the average-size statistic.
    total_block_bytes: u128,
}

impl Explorer {
    /// An empty index for `config`.
    pub fn new(config: ExplorerConfig) -> Explorer {
        Explorer {
            config,
            blocks: BlockIndex::new(),
            txs: TxIndex::new(),
            addresses: AddressIndex::new(),
            utxos: UtxoIndex::new(),
            genesis_hash: [0u8; 32],
            tip_height: 0,
            tip_hash: [0u8; 32],
            issuance: 0,
            total_block_bytes: 0,
        }
    }

    /// The configuration in force.
    pub fn config(&self) -> &ExplorerConfig {
        &self.config
    }
    /// The block index.
    pub fn blocks(&self) -> &BlockIndex {
        &self.blocks
    }
    /// The transaction index.
    pub fn transactions(&self) -> &TxIndex {
        &self.txs
    }
    /// The address index.
    pub fn addresses(&self) -> &AddressIndex {
        &self.addresses
    }
    /// The output index.
    pub fn outputs(&self) -> &UtxoIndex {
        &self.utxos
    }
    /// The indexed tip height.
    pub fn tip_height(&self) -> u64 {
        self.tip_height
    }
    /// The indexed tip identity.
    pub fn tip_hash(&self) -> [u8; 32] {
        self.tip_hash
    }
    /// TEST ONLY. Force the recorded index tip.
    ///
    /// CYCLE 22, PRIORITY 2. The two states the corrected
    /// `Node::was_ever_confirmed` has to classify -- an index entry naming a
    /// block the active chain does not have at that height, and an index whose
    /// tip is at the chain's height on a DIFFERENT branch -- are reachable in
    /// production only through a reorganization whose index rebuild also
    /// failed. Constructing that end to end would be a test about the chain and
    /// the rebuilder; these two setters let the DECISION be tested directly,
    /// which is what the correction is about. The limitation is recorded in the
    /// cycle-22 handoff rather than left for a reviewer to notice.
    #[cfg(test)]
    pub(crate) fn set_tip_for_tests(&mut self, height: u64, hash: [u8; 32]) {
        self.tip_height = height;
        self.tip_hash = hash;
    }
    /// TEST ONLY. Plant or remove transaction-index rows. See
    /// [`Explorer::set_tip_for_tests`].
    #[cfg(test)]
    pub(crate) fn transactions_mut_for_tests(&mut self) -> &mut TxIndex {
        &mut self.txs
    }
    /// The genesis this index describes.
    pub fn genesis_hash(&self) -> [u8; 32] {
        self.genesis_hash
    }
    /// Whether nothing has been indexed yet.
    pub fn is_empty(&self) -> bool {
        self.blocks.len() == 0
    }
    /// The issuance the index derived (Σ coinbase outputs − Σ fees).
    pub fn indexed_issuance(&self) -> u64 {
        self.issuance
    }
    /// Σ serialized body bytes over indexed blocks.
    pub fn total_block_bytes(&self) -> u128 {
        self.total_block_bytes
    }

    // -- queries -----------------------------------------------------------

    /// The block at `height`.
    pub fn block_at(&self, height: u64) -> Result<&BlockRecord, ExplorerError> {
        self.blocks
            .by_height(height)
            .ok_or(ExplorerError::MissingBlock { height })
    }

    /// The block with `hash`.
    pub fn block(&self, hash: &[u8; 32]) -> Result<&BlockRecord, ExplorerError> {
        self.blocks
            .by_hash(hash)
            .ok_or(ExplorerError::MissingBlockHash { hash: *hash })
    }

    /// The transaction `txid`, with its confirmation count at the indexed tip.
    pub fn transaction(&self, txid: &[u8; 32]) -> Result<&TxRecord, ExplorerError> {
        self.txs
            .get(txid)
            .ok_or(ExplorerError::MissingTransaction { txid: *txid })
    }

    /// Confirmations for `txid` at the indexed tip (`0` if not indexed).
    pub fn confirmations(&self, txid: &[u8; 32]) -> u64 {
        match self.txs.get(txid) {
            Some(r) => self.tip_height.saturating_sub(r.height) + 1,
            None => 0,
        }
    }

    /// The address record for `pkh`, if that `pkh` has ever appeared.
    pub fn address(&self, pkh: &[u8; 32]) -> Option<&AddressRecord> {
        self.addresses.get(pkh)
    }

    /// The address record for a decoded [`Address`].
    pub fn address_of(&self, address: &Address) -> Option<&AddressRecord> {
        self.addresses.get(&address.pkh())
    }

    /// Every live (unspent) output of `pkh`, ordered by outpoint, with the coin.
    pub fn address_utxos(&self, pkh: &[u8; 32]) -> Vec<(OutPoint, &UtxoRecord)> {
        match self.addresses.get(pkh) {
            None => Vec::new(),
            Some(rec) => rec
                .received
                .iter()
                .filter_map(|op| self.utxos.get(op).map(|u| (*op, u)))
                .filter(|(_, u)| u.is_live())
                .collect(),
        }
    }

    /// The output at `outpoint`, live or spent.
    pub fn output(&self, outpoint: &OutPoint) -> Option<&UtxoRecord> {
        self.utxos.get(outpoint)
    }

    /// The rendered address for a `pkh` on this index's network.
    pub fn render_address(&self, pkh: [u8; 32]) -> Address {
        Address::p2pkh(self.config.network, pkh)
    }

    /// Statistics over the indexed chain. `mempool_size` is supplied by the
    /// caller (the mempool is not persisted and is read-only to the explorer).
    pub fn stats(&self, mempool_size: usize) -> ChainStats {
        stats::compute(self, mempool_size)
    }

    /// A BLAKE3 commitment to the entire index. Identical chains yield identical
    /// commitments, so it doubles as a determinism and rebuild check.
    pub fn commitment(&self) -> [u8; 32] {
        store::commitment(self)
    }

    // -- construction ------------------------------------------------------

    /// Seed the outputs that exist at genesis (the chain's genesis allocation),
    /// before any block is indexed. Veltris mainnet has none — no premine — so
    /// this is a no-op there; test and devnet chains may allocate.
    pub fn seed_genesis(&mut self, genesis_utxos: &UtxoSet) {
        for (op, coin) in genesis_utxos.iter() {
            self.utxos.create(*op, coin, 0, false);
            self.addresses.credit(coin.pkh, *op, coin.amount);
        }
    }

    /// Internal mutable access for the indexing engine in [`rebuild`].
    pub(crate) fn parts(
        &mut self,
    ) -> (
        &mut BlockIndex,
        &mut TxIndex,
        &mut AddressIndex,
        &mut UtxoIndex,
    ) {
        (
            &mut self.blocks,
            &mut self.txs,
            &mut self.addresses,
            &mut self.utxos,
        )
    }

    pub(crate) fn set_tip(&mut self, height: u64, hash: [u8; 32]) {
        self.tip_height = height;
        self.tip_hash = hash;
    }
    pub(crate) fn set_genesis(&mut self, hash: [u8; 32]) {
        self.genesis_hash = hash;
    }
    pub(crate) fn add_issuance(&mut self, delta: i128) {
        let next = self.issuance as i128 + delta;
        self.issuance = next.max(0) as u64;
    }
    pub(crate) fn add_block_bytes(&mut self, delta: i128) {
        let next = self.total_block_bytes as i128 + delta;
        self.total_block_bytes = next.max(0) as u128;
    }
    pub(crate) fn from_parts(
        config: ExplorerConfig,
        blocks: BlockIndex,
        txs: TxIndex,
        addresses: AddressIndex,
        utxos: UtxoIndex,
        genesis_hash: [u8; 32],
        tip_height: u64,
        tip_hash: [u8; 32],
        issuance: u64,
        total_block_bytes: u128,
    ) -> Explorer {
        Explorer {
            config,
            blocks,
            txs,
            addresses,
            utxos,
            genesis_hash,
            tip_height,
            tip_hash,
            issuance,
            total_block_bytes,
        }
    }
    pub(crate) fn index_parts(
        &self,
    ) -> (
        &BlockIndex,
        &TxIndex,
        &AddressIndex,
        &UtxoIndex,
        [u8; 32],
        u64,
        [u8; 32],
        u64,
        u128,
    ) {
        (
            &self.blocks,
            &self.txs,
            &self.addresses,
            &self.utxos,
            self.genesis_hash,
            self.tip_height,
            self.tip_hash,
            self.issuance,
            self.total_block_bytes,
        )
    }
}

/// A shorthand used across the index modules.
pub(crate) type Map<K, V> = BTreeMap<K, V>;

#[cfg(test)]
mod tests;
