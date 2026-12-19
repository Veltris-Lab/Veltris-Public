//! Chain: block storage, validation, chain state, and fork handling.
//!
//! The active chain is a `Vec<Block>` persisted as JSON at
//! `data_dir/chain.json`. Balances are account-based and derived purely from
//! confirmed blocks: an address's balance is everything it received minus
//! everything it spent (amount + fee). Replay protection: a transaction's
//! nonce must equal the number of transactions its sender has already
//! confirmed on chain.
//!
//! Supply rule: new issuance per block is the coinbase amount minus the
//! block's fees (fees are recycled, not minted). Cumulative issuance can
//! never exceed [`MAX_SUPPLY_STARDUST`](crate::MAX_SUPPLY_STARDUST).
//!
//! Difficulty rule: every [`DIFFICULTY_WINDOW`] blocks the average block
//! time of the closed window is compared to the target and the difficulty
//! moves one step, clamped to [[`MIN_DIFFICULTY`], [`MAX_DIFFICULTY`]].
//!
//! Fork rule: the best chain is the one with the highest cumulative work
//! ([`block_work`] per block, i.e. 16^difficulty), not the greatest height.
//! [`Chain::submit_block`] accepts blocks that extend the tip, stores
//! competing side-chain blocks, holds orphans until their parent arrives,
//! and reorganizes to a heavier branch after fully re-validating it from
//! the common ancestor. Transactions knocked off the old branch are handed
//! back to the caller so the mempool can re-admit the still-valid ones.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::MAX_SUPPLY_STARDUST;
use crate::activation;
use crate::network::{
    MAX_SUPPORTED_PROTOCOL, MIN_SUPPORTED_PROTOCOL, Network, NetworkIdentity, PROTOCOL_VERSION,
};
use crate::storage_v2::{self, DirLock, StorageV2};
use crate::types::{
    Block, BlockError, Header, MAX_DIFFICULTY, MIN_DIFFICULTY, MerkleProof, Tx, adjust_difficulty,
    block_work,
};

/// File name of the persisted chain inside the data directory.
pub const CHAIN_FILE: &str = "chain.json";

/// The on-disk storage format the node uses for a data directory. v2 is the
/// default append-only store; v1 is the legacy `chain.json` full-rewrite format
/// ([`crate::storage_v2`]). Selecting the wrong format for a directory fails
/// clearly rather than reinterpreting one format as another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageFormat {
    V1,
    V2,
}

impl StorageFormat {
    pub fn parse(s: &str) -> Result<StorageFormat, String> {
        match s {
            "v1" | "V1" => Ok(StorageFormat::V1),
            "v2" | "V2" => Ok(StorageFormat::V2),
            other => Err(format!(
                "unknown storage format '{other}' (expected v1 or v2)"
            )),
        }
    }
    pub fn version(self) -> u16 {
        match self {
            StorageFormat::V1 => 1,
            StorageFormat::V2 => storage_v2::STORAGE_FORMAT_VERSION,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            StorageFormat::V1 => "v1",
            StorageFormat::V2 => "v2",
        }
    }
}

/// How the loaded chain persists: v1 rewrites `chain.json`; v2 appends to the
/// [`StorageV2`] store. Persistence dispatches on this; consensus does not.
enum StorageMode {
    V1,
    V2(Box<StorageV2>),
}

impl fmt::Debug for StorageMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageMode::V1 => write!(f, "StorageMode::V1"),
            StorageMode::V2(_) => write!(f, "StorageMode::V2"),
        }
    }
}

/// Maximum number of parentless blocks held while waiting for their parent.
pub const ORPHAN_POOL_LIMIT: usize = 256;

/// OPERATIONAL CAPABILITY BOUND — **not a consensus rule**.
///
/// The largest serialized block this node will *persist or relay*. It is the
/// smallest bound any supported storage backend can hold, so storage v1 and
/// storage v2 accept and refuse exactly the same blocks instead of partitioning
/// the network by storage class (Phase 82 finding B-4).
///
/// Derived from, and deliberately equal to, [`storage_v2::MAX_RECORD_BYTES`]:
/// aligning on the *smaller* of the two capabilities is what makes the two
/// backends agree. Raising v2 instead would mean a format change.
///
/// What this is NOT:
/// - it does not make an oversized block *invalid* — such a block still passes
///   [`Chain::validate_next_block`] and remains a consensus-valid object;
/// - it is not routed through the Phase 81 activation registry, because that
///   registry is for consensus rules and this is not one;
/// - `BlockSizeLimit` and `TransactionCountLimit` remain unscheduled on every
///   network, and governance item G-02 remains open.
///
/// It is enforced only when *accepting a new block* (the persistence seam), and
/// never on the load path, so a data directory that already contains a larger
/// block stays readable.
pub const MAX_OPERATIONAL_BLOCK_BYTES: usize = storage_v2::MAX_RECORD_BYTES;

/// Errors produced by chain operations.
#[derive(Debug)]
pub enum ChainError {
    /// Reading or writing the chain file failed.
    Io(std::io::Error),
    /// The chain file is not valid JSON.
    Json(serde_json::Error),
    /// The chain file is empty or its first block is not the genesis block.
    CorruptChainFile,
    /// The block's height is not tip height + 1.
    WrongHeight { expected: u64, got: u64 },
    /// The block's prev_hash is not the tip's hash.
    WrongPrevHash,
    /// The block's difficulty is not what the chain expects at this height.
    WrongDifficulty { expected: u32, got: u32 },
    /// The block's timestamp is not strictly greater than the median time past
    /// of its recent ancestors (spec R1 / `TIMESTAMP_TOO_OLD`). Permanent
    /// invalidity — median time past never decreases along a chain.
    TimestampTooOld { got: u64, mtp: u64 },
    /// The block failed its own validation ([`Block::validate`]).
    Block(BlockError),
    /// The same transaction id appears twice in one block.
    DuplicateTxId(String),
    /// A transaction's nonce does not match the sender's account nonce
    /// (replayed or out-of-order transaction).
    NonceMismatch {
        address: String,
        expected: u64,
        got: u64,
    },
    /// A sender spends more than its confirmed balance.
    Overspend { address: String },
    /// Accepting the block's coinbase would push issuance past the 40M cap.
    SupplyCapExceeded,
    /// A Storage v2 error (I/O, corruption, wrong network, or format mismatch).
    Storage(String),
    /// The block is consensus-valid but larger than this node can persist or
    /// relay ([`MAX_OPERATIONAL_BLOCK_BYTES`]). An operational capability limit,
    /// **not** a validity judgement — see the constant's documentation.
    ExceedsOperationalCapacity {
        height: u64,
        bytes: usize,
        limit: usize,
    },
    /// The data directory holds a different storage format than requested.
    StorageFormatMismatch(String),
}

impl fmt::Display for ChainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChainError::Io(err) => write!(f, "chain file I/O error: {err}"),
            ChainError::Json(err) => write!(f, "chain file JSON error: {err}"),
            ChainError::CorruptChainFile => write!(f, "chain file is corrupt"),
            ChainError::WrongHeight { expected, got } => {
                write!(f, "wrong block height: expected {expected}, got {got}")
            }
            ChainError::WrongPrevHash => write!(f, "block does not extend the current tip"),
            ChainError::WrongDifficulty { expected, got } => {
                write!(f, "wrong difficulty: expected {expected}, got {got}")
            }
            ChainError::TimestampTooOld { got, mtp } => write!(
                f,
                "block timestamp {got} is not greater than median time past {mtp}"
            ),
            ChainError::Block(err) => write!(f, "invalid block: {err}"),
            ChainError::DuplicateTxId(id) => write!(f, "duplicate transaction in block: {id}"),
            ChainError::NonceMismatch {
                address,
                expected,
                got,
            } => write!(
                f,
                "nonce mismatch for {address}: expected {expected}, got {got}"
            ),
            ChainError::Overspend { address } => {
                write!(f, "{address} spends more than its balance")
            }
            ChainError::SupplyCapExceeded => {
                write!(f, "block reward would exceed the 40,000,000 VLTR cap")
            }
            ChainError::Storage(m) => write!(f, "storage v2 error: {m}"),
            ChainError::ExceedsOperationalCapacity {
                height,
                bytes,
                limit,
            } => write!(
                f,
                "block at height {height} serializes to {bytes} bytes, over this node's \
                 {limit}-byte operational limit for storing and relaying a block. The block \
                 is not invalid; this node cannot handle it (see docs/Operational-Size-Policy.md)"
            ),
            ChainError::StorageFormatMismatch(m) => write!(f, "{m}"),
        }
    }
}

impl From<storage_v2::StorageError> for ChainError {
    fn from(e: storage_v2::StorageError) -> Self {
        ChainError::Storage(e.to_string())
    }
}

impl std::error::Error for ChainError {}

impl From<std::io::Error> for ChainError {
    fn from(err: std::io::Error) -> Self {
        ChainError::Io(err)
    }
}

impl From<serde_json::Error> for ChainError {
    fn from(err: serde_json::Error) -> Self {
        ChainError::Json(err)
    }
}

/// What happened to a block offered via [`Chain::submit_block`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockStatus {
    /// Appended to the active tip.
    Extended,
    /// Valid-looking fork block stored; the active chain is unchanged
    /// because the branch does not (yet) have more work.
    SideChain,
    /// Parent unknown; held in the orphan pool until the parent arrives.
    Orphaned,
    /// A block with this hash is already known.
    AlreadyKnown,
    /// The block completed a branch with more cumulative work: the chain
    /// reorganized onto it.
    Reorged,
}

/// Full result of [`Chain::submit_block`], including any follow-on effects
/// from orphans that connected afterwards.
#[derive(Debug)]
pub struct SubmitOutcome {
    /// Primary status of the submitted block itself.
    pub status: BlockStatus,
    /// Blocks newly added to the active chain (the submitted block, blocks
    /// adopted during a reorg, and any orphans that connected). Feed each to
    /// `Mempool::remove_confirmed`.
    pub connected: Vec<Block>,
    /// Non-coinbase transactions knocked off the active chain by a reorg.
    /// Re-offer each to `Mempool::add_tx`; ones already confirmed on the new
    /// branch fail their nonce check and drop out naturally.
    pub disconnected_txs: Vec<Tx>,
}

/// File name of the persisted chain index inside the data directory.
pub const INDEX_FILE: &str = "index.json";

/// Where a transaction was confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TxLocation {
    /// Height of the block containing the transaction.
    pub block_height: u64,
    /// Hash of that block.
    pub block_hash: String,
}

/// Persistent indexes over the active chain so wallet, explorer, and RPC
/// queries are O(1) instead of rescanning every block: an account balance
/// index, an account nonce index, a transaction location index, and a
/// per-address transaction history. Maintained incrementally as blocks are
/// appended, and rebuilt on a reorg or when the persisted copy is missing
/// or corrupt.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChainIndex {
    /// The tip this index reflects (a sanity marker in the persisted file).
    tip_height: u64,
    tip_hash: String,
    /// Cumulative issued supply in Stardust.
    total_supply: u64,
    /// Confirmed account balances (Stardust).
    balances: HashMap<String, u64>,
    /// Confirmed account nonces.
    nonces: HashMap<String, u64>,
    /// Where each confirmed transaction is located.
    tx_index: HashMap<String, TxLocation>,
    /// Per address, the (height, txid) of every transaction touching it, in
    /// chain order - so the first entry is "first seen" and the last is
    /// "last activity".
    address_txs: HashMap<String, Vec<(u64, String)>>,
}

impl ChainIndex {
    /// Build a fresh index by folding in every block (genesis first).
    fn build(blocks: &[Block]) -> Self {
        let mut index = ChainIndex::default();
        for block in blocks {
            index.apply_block(block);
        }
        index
    }

    /// Fold one newly-appended, already-validated block into the index.
    fn apply_block(&mut self, block: &Block) {
        self.total_supply = self.total_supply.saturating_add(block_issuance(block));
        for tx in &block.txs {
            let txid = tx.id();
            self.tx_index.insert(
                txid.clone(),
                TxLocation {
                    block_height: block.height,
                    block_hash: block.hash.clone(),
                },
            );
            if !tx.is_coinbase() {
                let cost = tx.total_cost().expect("validated chain has no overflow");
                let sender = self.balances.entry(tx.from.clone()).or_insert(0);
                *sender = sender
                    .checked_sub(cost)
                    .expect("validated chain never overspends");
                *self.nonces.entry(tx.from.clone()).or_insert(0) += 1;
                self.address_txs
                    .entry(tx.from.clone())
                    .or_default()
                    .push((block.height, txid.clone()));
            }
            *self.balances.entry(tx.to.clone()).or_insert(0) += tx.amount;
            // Record the recipient once (a coinbase has only `to`; a normal
            // self-send is already recorded under `from`).
            if tx.is_coinbase() || tx.to != tx.from {
                self.address_txs
                    .entry(tx.to.clone())
                    .or_default()
                    .push((block.height, txid));
            }
        }
        self.tip_height = block.height;
        self.tip_hash = block.hash.clone();
    }

    fn balance(&self, address: &str) -> u64 {
        self.balances.get(address).copied().unwrap_or(0)
    }

    fn nonce(&self, address: &str) -> u64 {
        self.nonces.get(address).copied().unwrap_or(0)
    }

    fn history(&self, address: &str) -> Vec<(u64, String)> {
        self.address_txs.get(address).cloned().unwrap_or_default()
    }

    fn first_seen(&self, address: &str) -> Option<u64> {
        self.address_txs
            .get(address)
            .and_then(|v| v.first())
            .map(|e| e.0)
    }

    fn last_activity(&self, address: &str) -> Option<u64> {
        self.address_txs
            .get(address)
            .and_then(|v| v.last())
            .map(|e| e.0)
    }

    fn tx_location(&self, txid: &str) -> Option<TxLocation> {
        self.tx_index.get(txid).cloned()
    }

    fn save(&self, path: &Path) -> Result<(), ChainError> {
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json + "\n")?;
        Ok(())
    }
}

/// The Veltris blockchain: a fully validated active chain persisted to
/// disk, plus persistent indexes and in-memory side blocks and orphans for
/// fork handling.
#[derive(Debug)]
pub struct Chain {
    blocks: Vec<Block>,
    path: PathBuf,
    index_path: PathBuf,
    /// O(1) query indexes over the active chain (see [`ChainIndex`]).
    index: ChainIndex,
    /// Which Veltris network this chain belongs to (fixes the genesis and
    /// the P2P identity).
    network: Network,
    /// Known valid-shaped blocks that are not on the active chain, by hash.
    side_blocks: HashMap<String, Block>,
    /// Blocks whose parent is unknown, keyed by the missing parent's hash.
    orphans: HashMap<String, Vec<Block>>,
    /// How this chain persists (v1 `chain.json` or v2 append-only store).
    storage: StorageMode,
    /// When true, a durable-persistence failure is treated as fatal: the node
    /// halts rather than continuing with in-memory state that is not on disk
    /// (Phase 57 persistence policy). The runtime enables this after load;
    /// tests and the migration verifier leave it off so failures surface as
    /// `Result`s.
    fatal_persist: bool,
    /// Held single-writer lock on the data directory (v2 only). Released on
    /// drop (graceful shutdown) and by the OS on abnormal termination.
    _lock: Option<DirLock>,
}

impl Chain {
    fn new_with_blocks(blocks: Vec<Block>, path: PathBuf, network: Network) -> Self {
        let index = ChainIndex::build(&blocks);
        let index_path = path
            .parent()
            .map(|p| p.join(INDEX_FILE))
            .unwrap_or_else(|| PathBuf::from(INDEX_FILE));
        Chain {
            blocks,
            path,
            index_path,
            index,
            network,
            side_blocks: HashMap::new(),
            orphans: HashMap::new(),
            storage: StorageMode::V1,
            fatal_persist: false,
            _lock: None,
        }
    }

    /// Enable the Phase 57 persistence-failure policy: once set, a failure to
    /// durably persist an accepted block halts the process instead of returning
    /// an error to a caller that would keep running on non-durable state. The
    /// node enables this immediately after load.
    pub fn set_persist_fatal(&mut self, fatal: bool) {
        self.fatal_persist = fatal;
    }

    /// Load the devnet chain from `data_dir/chain.json`. Equivalent to
    /// [`Chain::load_on_network`]`(data_dir, Network::Devnet)`.
    pub fn load(data_dir: &Path) -> Result<Self, ChainError> {
        Self::load_on_network(data_dir, Network::Devnet)
    }

    /// Load the chain for `network` from `data_dir/chain.json`. If the file
    /// does not exist, a new chain containing only that network's genesis is
    /// created and saved. A loaded chain is re-validated block by block, and
    /// its stored genesis must match this network's genesis - so pointing a
    /// node at another network's data directory is rejected.
    pub fn load_on_network(data_dir: &Path, network: Network) -> Result<Self, ChainError> {
        // Before the directory is created: legacy mainnet fails closed.
        storage_v2::refuse_legacy_mainnet(network)?;
        std::fs::create_dir_all(data_dir)?;
        // A v1 load must never silently ignore a v2 store sitting in the same
        // directory, and must never create a fresh v1 genesis over one. If
        // there is no chain.json but a v2 committed store OR raw block data is
        // present, fail clearly and point at the right flag (without touching
        // blocks.dat).
        if !data_dir.join(CHAIN_FILE).exists()
            && (StorageV2::is_v2_dir(data_dir) || StorageV2::has_block_data(data_dir))
        {
            return Err(ChainError::StorageFormatMismatch(
                "this data directory holds storage v2 block data; start the node with \
                 --storage-format v2 (or migrate-storage --rollback to restore v1)"
                    .into(),
            ));
        }
        let path = data_dir.join(CHAIN_FILE);
        let expected_genesis = Block::genesis_for(network);

        if !path.exists() {
            let chain = Self::new_with_blocks(vec![expected_genesis], path, network);
            chain.save()?;
            chain.save_index()?;
            return Ok(chain);
        }

        let contents = std::fs::read_to_string(&path)?;
        let blocks: Vec<Block> = serde_json::from_str(&contents)?;
        let mut iter = blocks.into_iter();
        let genesis = iter.next().ok_or(ChainError::CorruptChainFile)?;
        if genesis != expected_genesis {
            return Err(ChainError::CorruptChainFile);
        }
        // Re-validate every block for safety, rebuilding the index as we go,
        // so a missing or stale index.json is always reconstructed correctly.
        let mut chain = Self::new_with_blocks(vec![genesis], path, network);
        for block in iter {
            chain.validate_next_block(&block)?;
            chain.index.apply_block(&block);
            chain.blocks.push(block);
        }
        chain.save_index()?;
        Ok(chain)
    }

    /// Load the chain for `network` using the selected storage `format`. v1 is
    /// the current `chain.json` path; v2 opens (or creates) the append-only
    /// [`StorageV2`] store. Selecting a format that disagrees with the data on
    /// disk fails clearly and points at the fix (migration or the right flag).
    pub fn load_on_network_with_format(
        data_dir: &Path,
        network: Network,
        format: StorageFormat,
    ) -> Result<Self, ChainError> {
        match format {
            StorageFormat::V1 => Self::load_on_network(data_dir, network),
            StorageFormat::V2 => Self::load_v2(data_dir, network),
        }
    }

    /// Open or create a v2 store and build the in-memory chain from it.
    ///
    /// `blocks.dat` is authoritative: it is never truncated or recreated when it
    /// already holds data. The active tip is selected by deterministic
    /// fork-choice over the branches in `blocks.dat` and validated through the
    /// full consensus path (same as a v1 load). `metadata.json` is only a hint;
    /// if it is missing, corrupt, or disagrees with fork-choice it is rebuilt.
    fn load_v2(data_dir: &Path, network: Network) -> Result<Self, ChainError> {
        // Before the directory is created or its lock taken.
        storage_v2::refuse_legacy_mainnet(network)?;
        std::fs::create_dir_all(data_dir)?;

        // Single-writer lock: a second node on this directory fails immediately.
        let lock = DirLock::acquire(data_dir)?;

        let path = data_dir.join(CHAIN_FILE);
        let index_path = data_dir.join(INDEX_FILE);

        let has_v1 = path.exists();
        let has_meta = StorageV2::is_v2_dir(data_dir);
        let has_blocks = StorageV2::has_block_data(data_dir);

        // No block data and no committed store: either migrate a v1 dir, or
        // create a fresh v2 store. NEVER create (which truncates blocks.dat)
        // when block data is already present.
        if !has_blocks && !has_meta {
            if has_v1 {
                return Err(ChainError::StorageFormatMismatch(
                    "this data directory uses storage v1; run `node migrate-storage --data <dir>` \
                     to convert it to v2 (or start with --storage-format v1)"
                        .into(),
                ));
            }
            let store = StorageV2::create(data_dir, network)?;
            let genesis = Block::genesis_for(network);
            let index = ChainIndex::build(std::slice::from_ref(&genesis));
            return Ok(Chain {
                blocks: vec![genesis],
                path,
                index_path,
                index,
                network,
                side_blocks: HashMap::new(),
                orphans: HashMap::new(),
                storage: StorageMode::V2(Box::new(store)),
                fatal_persist: false,
                _lock: Some(lock),
            });
        }

        // Metadata present but no block data at all: refuse without touching
        // anything (a marker pointing at data that is gone).
        if !has_blocks {
            return Err(ChainError::Storage(
                "metadata.json is present but blocks.dat holds no data; refusing to load \
                 (nothing to recover — restore blocks.dat or migrate-storage --rollback)"
                    .into(),
            ));
        }

        // Authoritative path: recover blocks.dat, then choose the highest-work
        // FULLY-VALID chain by fork-choice + full consensus validation. A branch
        // that fails consensus (e.g. a CRC-consistent but forged block) is
        // rejected in favour of its longest valid prefix — never trusted, and
        // never silently preferred over a valid lower-work chain.
        let opened = StorageV2::open(data_dir, network)?;
        let mut best: Option<Vec<Block>> = None;
        let mut best_work: u128 = 0;
        let mut last_err: Option<ChainError> = None;
        for tip in &opened.candidate_tips {
            let blocks = match opened.store.reconstruct_chain(tip) {
                Ok(b) => b,
                Err(e) => {
                    last_err = Some(e.into());
                    continue;
                }
            };
            match Self::build_longest_valid(&blocks, network, &path) {
                Ok(valid) => {
                    let work: u128 = valid.iter().map(|b| block_work(b.difficulty)).sum();
                    if best.is_none() || work > best_work {
                        best_work = work;
                        best = Some(valid);
                    }
                }
                Err(e) => {
                    last_err = Some(e);
                }
            }
        }
        let blocks = best.ok_or_else(|| {
            ChainError::Storage(format!(
                "no valid chain could be reconstructed from blocks.dat: {}",
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "empty store".into())
            ))
        })?;
        let tip_hash = blocks
            .last()
            .expect("validated chain is non-empty")
            .hash
            .clone();

        let index = ChainIndex::build(&blocks);
        let mut store = opened.store;
        // metadata is a rebuildable hint: if it is absent, corrupt, or names a
        // tip other than the fork-choice winner, rewrite it to the truth.
        if opened.metadata_tip.as_deref() != Some(tip_hash.as_str()) {
            let work: u128 = blocks.iter().map(|b| block_work(b.difficulty)).sum();
            let tip = blocks.last().expect("validated chain is non-empty");
            store.commit_tip(tip.height, &tip.hash, work)?;
        }

        Ok(Chain {
            blocks,
            path,
            index_path,
            index,
            network,
            side_blocks: HashMap::new(),
            orphans: HashMap::new(),
            storage: StorageMode::V2(Box::new(store)),
            fatal_persist: false,
            _lock: Some(lock),
        })
    }

    /// Validate a reconstructed chain (genesis..=tip) through the full consensus
    /// path — identical checks to a v1 load — and return its longest valid
    /// prefix. The root must be this network's genesis (else `Err`). Each
    /// following block is validated in order; the first block that fails
    /// consensus stops the prefix, so a CRC-consistent but forged block is
    /// dropped rather than trusted. Returns at least `[genesis]` on success.
    fn build_longest_valid(
        blocks: &[Block],
        network: Network,
        path: &Path,
    ) -> Result<Vec<Block>, ChainError> {
        let expected_genesis = Block::genesis_for(network);
        let Some(genesis) = blocks.first() else {
            return Err(ChainError::CorruptChainFile);
        };
        if *genesis != expected_genesis {
            return Err(ChainError::CorruptChainFile);
        }
        let mut chain = Self::new_with_blocks(vec![genesis.clone()], path.to_path_buf(), network);
        for block in &blocks[1..] {
            if chain.validate_next_block(block).is_err() {
                break; // longest valid prefix ends here
            }
            chain.index.apply_block(block);
            chain.blocks.push(block.clone());
        }
        Ok(chain.blocks)
    }

    /// The storage format this chain is using.
    pub fn storage_format(&self) -> StorageFormat {
        match self.storage {
            StorageMode::V1 => StorageFormat::V1,
            StorageMode::V2(_) => StorageFormat::V2,
        }
    }

    /// OPERATIONAL CAPABILITY GATE — identical for storage v1 and v2.
    ///
    /// Refuse a block this node cannot persist or relay, *before* it is written
    /// anywhere. Placed at the persistence seam so it inherits the Phase 82A
    /// ordering guarantee (nothing has mutated yet) and so it can never affect
    /// the load path, keeping existing data directories readable.
    ///
    /// Serializing here is not wasted work: every persist path serializes the
    /// block anyway, and this bounds the size before any allocation downstream.
    fn check_operational_capacity(block: &Block) -> Result<(), ChainError> {
        let bytes = serde_json::to_vec(block).map(|v| v.len()).unwrap_or(0);
        if bytes > MAX_OPERATIONAL_BLOCK_BYTES {
            crate::metrics::inc(&crate::metrics::BLOCKS_OVERSIZED_REJECTED);
            crate::logging::warn(&format!(
                "refusing block {} at height {}: {bytes} bytes exceeds the \
                 {MAX_OPERATIONAL_BLOCK_BYTES}-byte operational limit. The block is \
                 consensus-valid; this node cannot store or relay it.",
                &block.hash[..8.min(block.hash.len())],
                block.height
            ));
            return Err(ChainError::ExceedsOperationalCapacity {
                height: block.height,
                bytes,
                limit: MAX_OPERATIONAL_BLOCK_BYTES,
            });
        }
        Ok(())
    }

    /// DURABLE COMMIT BOUNDARY — do not reorder the callers of this.
    ///
    /// Write `block` to storage as the new tip **before** any in-memory state is
    /// touched. Returning `Ok` means the block is durable and it is now safe to
    /// make it visible; returning `Err` means nothing anywhere has changed and
    /// the caller must leave the chain exactly as it was.
    ///
    /// The candidate is deliberately *not* pushed onto `self.blocks` first: v1
    /// serializes the active chain plus the borrowed candidate, and v2 appends
    /// the record and only then moves the tip marker. Persisting after mutating
    /// (the pre-Phase-82A order) let a failed write leave height, balances and
    /// nonces advanced past disk.
    ///
    /// `index.json` is not written here: it is a derived cache rebuilt from the
    /// chain on every load, so it is refreshed after the commit succeeds by
    /// [`Chain::refresh_index_cache`].
    fn persist_new_tip(&mut self, block: &Block) -> Result<(), ChainError> {
        Self::check_operational_capacity(block)?;
        let work_after = self
            .total_work()
            .saturating_add(block_work(block.difficulty));
        match &mut self.storage {
            StorageMode::V1 => {
                let all: Vec<&Block> = self.blocks.iter().chain(std::iter::once(block)).collect();
                let json = serde_json::to_string_pretty(&all)?;
                std::fs::write(&self.path, json + "\n")?;
                Ok(())
            }
            StorageMode::V2(store) => {
                // Any active block not yet in the store (tail scan), oldest
                // first, then the candidate — block data before the tip marker.
                let mut pending: Vec<&Block> = Vec::new();
                for b in self.blocks.iter().rev() {
                    if store.has_block(&b.hash) {
                        break;
                    }
                    pending.push(b);
                }
                for b in pending.iter().rev() {
                    store.append_block(b)?;
                }
                store.append_block(block)?;
                store.commit_tip(block.height, &block.hash, work_after)?;
                Ok(())
            }
        }
    }

    /// DURABLE COMMIT BOUNDARY for a reorg: write `new_chain` as the active
    /// chain before switching to it, so a failed write leaves the old chain
    /// fully intact and observable.
    fn persist_reorged_chain(&mut self, new_chain: &[Block]) -> Result<(), ChainError> {
        let tip = new_chain.last().expect("a reorg target always has a tip");
        let work: u128 = new_chain.iter().map(|b| block_work(b.difficulty)).sum();
        let (tip_height, tip_hash) = (tip.height, tip.hash.clone());
        match &mut self.storage {
            StorageMode::V1 => {
                let json = serde_json::to_string_pretty(new_chain)?;
                std::fs::write(&self.path, json + "\n")?;
                Ok(())
            }
            StorageMode::V2(store) => {
                for b in new_chain {
                    if !store.has_block(&b.hash) {
                        store.append_block(b)?;
                    }
                }
                store.commit_tip(tip_height, &tip_hash, work)?;
                Ok(())
            }
        }
    }

    /// Commit an already-validated block that extends the current tip.
    ///
    /// Durability first, visibility second. A persistence failure leaves height,
    /// tip, balances, nonces, cumulative work and every index untouched, and
    /// under the Phase 57 policy ([`Chain::set_persist_fatal`]) the process
    /// halts *before* any of them is mutated.
    fn commit_extend(&mut self, block: Block) -> Result<(), ChainError> {
        let r = self.persist_new_tip(&block);
        self.guard_persist(r)?;
        // Durable from here on; making the block visible is now safe.
        self.index.apply_block(&block);
        self.blocks.push(block);
        self.refresh_index_cache();
        Ok(())
    }

    /// Refresh the derived `index.json` cache after a commit that already
    /// succeeded. The index is rebuilt from the chain on every load, so a
    /// failure here loses nothing and must not undo a durable commit — it is
    /// reported and the commit stands.
    fn refresh_index_cache(&self) {
        if matches!(self.storage, StorageMode::V1) {
            if let Err(e) = self.save_index() {
                crate::logging::warn(&format!(
                    "could not refresh the index cache ({e}); it is rebuilt from the \
                     chain on the next start, so no committed data is at risk"
                ));
            }
        }
    }

    /// Persist a newly-stored side/fork block. v1 keeps side blocks in memory
    /// only (unchanged); v2 appends the block to `blocks.dat` so branches survive
    /// a restart. Does not change the tip.
    fn persist_side(&mut self, block: &Block) -> Result<(), ChainError> {
        // Same gate as the extend path: a side block this node could not later
        // activate must not be stored, or a reorg could strand the node on a
        // branch it cannot follow.
        Self::check_operational_capacity(block)?;
        let tip_height = self.tip().height;
        let tip_hash = self.tip().hash.clone();
        let work = self.total_work();
        let r = match &mut self.storage {
            // Append the record, then advance the storage commit watermark
            // *without moving the tip*. Phase 82B treats anything past the
            // watermark as an uncommitted tail to be discarded on restart, so a
            // side block has to be committed explicitly to keep the documented
            // "branches survive a restart" behavior. The active tip is
            // deliberately re-committed unchanged.
            StorageMode::V2(store) => store
                .append_block(block)
                .and_then(|()| store.commit_tip(tip_height, &tip_hash, work))
                .map_err(Into::into),
            StorageMode::V1 => Ok(()),
        };
        self.guard_persist(r)
    }

    /// Apply the persistence-failure policy. When `fatal_persist` is enabled and
    /// durable persistence failed, log a FATAL diagnostic and halt the process
    /// so nothing keeps running on state that is not on disk. On the next start,
    /// recovery loads the last durable tip from `blocks.dat`. When the policy is
    /// off (tests, migration verifier), the error is returned as usual.
    fn guard_persist(&self, r: Result<(), ChainError>) -> Result<(), ChainError> {
        match r {
            Ok(()) => Ok(()),
            Err(e) if self.fatal_persist => {
                eprintln!(
                    "FATAL: durable block persistence failed ({e}); halting so the node does \
                     not continue on non-durable state. Restart to recover to the last \
                     committed tip."
                );
                std::process::exit(70); // EX_SOFTWARE
            }
            Err(e) => Err(e),
        }
    }

    /// Persist the index to `data_dir/index.json`.
    fn save_index(&self) -> Result<(), ChainError> {
        self.index.save(&self.index_path)
    }

    /// Rebuild the index from the active chain and persist it. Recovery for
    /// a missing or corrupt index (and the node's `reindex` command).
    pub fn rebuild_index(&mut self) -> Result<(), ChainError> {
        self.index = ChainIndex::build(&self.blocks);
        self.save_index()
    }

    /// Number of confirmed transactions in the transaction index.
    pub fn indexed_tx_count(&self) -> usize {
        self.index.tx_index.len()
    }

    /// Confirmed history of `address`: (block height, txid) in chain order.
    pub fn address_history(&self, address: &str) -> Vec<(u64, String)> {
        self.index.history(address)
    }

    /// Height at which `address` first appeared on chain, if ever.
    pub fn first_seen(&self, address: &str) -> Option<u64> {
        self.index.first_seen(address)
    }

    /// Height of the most recent block touching `address`, if any.
    pub fn last_activity(&self, address: &str) -> Option<u64> {
        self.index.last_activity(address)
    }

    /// Where `txid` is confirmed, if it is on the active chain.
    pub fn tx_location(&self, txid: &str) -> Option<TxLocation> {
        self.index.tx_location(txid)
    }

    /// The network this chain belongs to.
    pub fn network(&self) -> Network {
        self.network
    }

    /// Hash of this chain's genesis block.
    pub fn genesis_hash(&self) -> String {
        self.blocks[0].hash.clone()
    }

    /// This node's network identity for the P2P handshake.
    pub fn identity(&self) -> NetworkIdentity {
        NetworkIdentity {
            protocol_version: PROTOCOL_VERSION,
            min_supported_protocol: MIN_SUPPORTED_PROTOCOL,
            max_supported_protocol: MAX_SUPPORTED_PROTOCOL,
            chain_id: self.network.chain_id().to_string(),
            network_magic: self.network.network_magic(),
            genesis_hash: self.genesis_hash(),
        }
    }

    /// Persist the active chain to its data directory.
    fn save(&self) -> Result<(), ChainError> {
        let json = serde_json::to_string_pretty(&self.blocks)?;
        std::fs::write(&self.path, json + "\n")?;
        Ok(())
    }

    /// The most recent block. The chain always contains at least genesis.
    pub fn tip(&self) -> &Block {
        self.blocks.last().expect("chain always contains genesis")
    }

    /// Height of the tip (genesis is 0).
    pub fn height(&self) -> u64 {
        self.tip().height
    }

    /// All active-chain blocks, genesis first.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The data directory backing this chain.
    pub fn data_dir(&self) -> &Path {
        self.path.parent().unwrap_or_else(|| Path::new("."))
    }

    /// On-disk storage size in bytes: `(authoritative_store, blocks_dat)`. The
    /// authoritative store is `chain.json` (v1) or `blocks.dat` (v2). The second
    /// value is the `blocks.dat` size (0 under v1). Observability only.
    pub fn storage_bytes(&self) -> (u64, u64) {
        let dir = self.data_dir();
        let blocks_dat = std::fs::metadata(dir.join(storage_v2::BLOCKS_DAT))
            .map(|m| m.len())
            .unwrap_or(0);
        let authoritative = match self.storage_format() {
            StorageFormat::V2 => blocks_dat,
            StorageFormat::V1 => std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0),
        };
        (authoritative, blocks_dat)
    }

    /// Cumulative proof-of-work of the active chain.
    pub fn total_work(&self) -> u128 {
        self.blocks
            .iter()
            .map(|block| block_work(block.difficulty))
            .sum()
    }

    /// Up to `limit` blocks starting at `start_height` (for serving sync
    /// requests from peers).
    pub fn blocks_from(&self, start_height: u64, limit: usize) -> Vec<Block> {
        let start = usize::try_from(start_height)
            .unwrap_or(self.blocks.len())
            .min(self.blocks.len());
        self.blocks[start..].iter().take(limit).cloned().collect()
    }

    /// Up to `limit` headers starting at `start_height` (header-first sync).
    pub fn headers_from(&self, start_height: u64, limit: usize) -> Vec<Header> {
        let start = usize::try_from(start_height)
            .unwrap_or(self.blocks.len())
            .min(self.blocks.len());
        self.blocks[start..]
            .iter()
            .take(limit)
            .map(Block::header)
            .collect()
    }

    /// The active-chain block with this hash, if any (for serving a
    /// header-first block request).
    pub fn block_by_hash(&self, hash: &str) -> Option<Block> {
        self.blocks.iter().find(|b| b.hash == hash).cloned()
    }

    /// A Merkle proof that `txid` is confirmed on the active chain, or
    /// `None` if no block contains it (SPV / light-client support).
    pub fn tx_proof(&self, txid: &str) -> Option<MerkleProof> {
        self.blocks
            .iter()
            .find_map(|block| block.merkle_proof(txid))
    }

    /// True if a block with this hash is known anywhere - on the active
    /// chain, in the side-block pool, or held as an orphan. A syncing node
    /// uses this to skip blocks it already has and never redownload them.
    pub fn has_block(&self, hash: &str) -> bool {
        self.blocks.iter().any(|b| b.hash == hash)
            || self.side_blocks.contains_key(hash)
            || self.orphans.values().flatten().any(|b| b.hash == hash)
    }

    /// Confirmed balance of `address` in Stardust (O(1) index lookup).
    pub fn balance(&self, address: &str) -> u64 {
        self.index.balance(address)
    }

    /// The nonce the next transaction from `address` must use: the number of
    /// transactions this address has already confirmed on chain (O(1)).
    pub fn account_nonce(&self, address: &str) -> u64 {
        self.index.nonce(address)
    }

    /// Total issued supply in Stardust (maintained in the index).
    pub fn total_supply(&self) -> u64 {
        self.index.total_supply
    }

    /// The difficulty the next block must carry, using this network's retarget
    /// window and target block time.
    pub fn next_difficulty(&self) -> u32 {
        let window = self.network.difficulty_window();
        let tip = self.tip();
        let current = tip.difficulty.clamp(MIN_DIFFICULTY, MAX_DIFFICULTY);
        if tip.height < window || tip.height % window != 0 {
            return current;
        }
        let window_start = &self.blocks[(tip.height - window) as usize];
        let span = tip.timestamp.saturating_sub(window_start.timestamp);
        adjust_difficulty(
            current,
            span / window,
            self.network.target_block_time_secs(),
        )
    }

    /// Validate `block` as the next block on the current tip:
    /// 1. height is tip height + 1,
    /// 2. prev_hash is the tip's hash,
    /// 3. difficulty is exactly what the chain expects at this height,
    /// 4. the block itself is valid ([`Block::validate`]),
    /// 5. no duplicate transaction ids inside the block,
    /// 6. issuance stays within the 40,000,000 VLTR cap,
    /// 7. every sender's nonce is correct (no replays) and no sender spends
    ///    more than its balance. Funds received earlier in the same block are
    ///    spendable; the block's own coinbase is not (it matures next block).
    /// Spec R1: the block's timestamp must be strictly greater than the median
    /// time past of its recent ancestors (spec §2, §3). `active` is the
    /// activation-framework decision for [`Rule::TimestampBounds`]; when the
    /// rule is inactive this is a no-op, which is why enforcement is inert until
    /// a genesis decision schedules the rule.
    ///
    /// The ancestor window is the tip and the blocks below it — the last
    /// [`MEDIAN_TIME_SPAN`](crate::types::MEDIAN_TIME_SPAN) timestamps in chain
    /// order — since the block being validated extends the current tip. This is
    /// the objective half of the timestamp rules; the future-drift half (R2)
    /// reads the clock and is not part of deterministic validation.
    ///
    /// Separated from [`Chain::validate_next_block`] so the active behaviour can
    /// be tested directly without scheduling the rule, mirroring how
    /// [`activation::active_at`] is factored out of the registry.
    fn check_timestamp_r1(&self, block: &Block, active: bool) -> Result<(), ChainError> {
        if !active {
            return Ok(());
        }
        let n = self.blocks.len();
        let start = n.saturating_sub(crate::types::MEDIAN_TIME_SPAN);
        let ancestors: Vec<u64> = self.blocks[start..].iter().map(|b| b.timestamp).collect();
        let mtp = crate::types::median_time_past(&ancestors);
        if block.timestamp <= mtp {
            return Err(ChainError::TimestampTooOld {
                got: block.timestamp,
                mtp,
            });
        }
        Ok(())
    }

    pub fn validate_next_block(&self, block: &Block) -> Result<(), ChainError> {
        // 1. Height.
        let expected = self.tip().height + 1;
        if block.height != expected {
            return Err(ChainError::WrongHeight {
                expected,
                got: block.height,
            });
        }

        // 2. Linkage.
        if block.prev_hash != self.tip().hash {
            return Err(ChainError::WrongPrevHash);
        }

        // 3. Timestamp lower bound — spec R1 (`ts > MTP`). The objective,
        // chain-only timestamp rule; it reads no clock, so validation stays a
        // pure function of (state, block). The future-drift rule (R2) is
        // non-objective (spec §2) and is applied by the node at acceptance
        // time, not in this deterministic path. Gated behind the currently
        // unscheduled `TimestampBounds` rule, so this is inert until a genesis
        // decision schedules it.
        self.check_timestamp_r1(
            block,
            activation::is_active(
                self.network,
                activation::Rule::TimestampBounds,
                block.height,
            ),
        )?;

        // 4. Difficulty must match the chain's schedule.
        let expected_difficulty = self.next_difficulty();
        if block.difficulty != expected_difficulty {
            return Err(ChainError::WrongDifficulty {
                expected: expected_difficulty,
                got: block.difficulty,
            });
        }

        // 5. Intrinsic block validity (hash, PoW, coinbase, tx signatures)
        // under this network's proof-of-work algorithm.
        block
            .validate_with_pow(self.network.pow_algorithm())
            .map_err(ChainError::Block)?;

        // 6. No duplicate tx ids within the block. Queried through the
        // activation framework; scheduled at genesis on every network, so this
        // is in force for every block exactly as before.
        if activation::is_active(self.network, activation::Rule::DuplicateTxId, block.height) {
            let mut seen = HashSet::new();
            for tx in &block.txs {
                if !seen.insert(tx.id()) {
                    return Err(ChainError::DuplicateTxId(tx.id()));
                }
            }
        }

        // 7. Supply cap: cumulative issuance must never exceed the cap. Also
        // genesis-scheduled, so unconditional in practice.
        if activation::is_active(self.network, activation::Rule::SupplyCap, block.height) {
            let issuance = block_issuance(block);
            match self.index.total_supply.checked_add(issuance) {
                Some(supply) if supply <= MAX_SUPPLY_STARDUST => {}
                _ => return Err(ChainError::SupplyCapExceeded),
            }
        }

        // 8. Nonces and balances are read from the O(1) index (the active
        // chain's confirmed state) through small per-block overlays, so we touch
        // only the addresses this block moves instead of cloning the whole
        // balance/nonce maps. Funds received from a *non-coinbase* tx earlier in
        // the same block are spendable via the overlay.
        //
        // CONSENSUS RULE — do not "simplify" this: the coinbase is deliberately
        // excluded from the overlay below, so a coinbase output is NOT spendable
        // by a later tx in the same block (such a block is rejected as an
        // overspend). `IndexState::apply_block` does credit the coinbase
        // recipient, so apply is more permissive than validate — that asymmetry
        // is intentional and safe (validate runs first and rejects). Including
        // the coinbase here would make previously invalid blocks valid: a
        // hard-forking consensus change.
        let base_bal = &self.index.balances;
        let base_non = &self.index.nonces;
        let mut bal_overlay: HashMap<&str, u64> = HashMap::new();
        let mut non_overlay: HashMap<&str, u64> = HashMap::new();
        for tx in block.txs.iter().filter(|tx| !tx.is_coinbase()) {
            let expected_nonce = non_overlay
                .get(tx.from.as_str())
                .copied()
                .unwrap_or_else(|| base_non.get(tx.from.as_str()).copied().unwrap_or(0));
            if tx.nonce != expected_nonce {
                return Err(ChainError::NonceMismatch {
                    address: tx.from.clone(),
                    expected: expected_nonce,
                    got: tx.nonce,
                });
            }
            let cost = tx.total_cost().ok_or_else(|| ChainError::Overspend {
                address: tx.from.clone(),
            })?;
            let balance = bal_overlay
                .get(tx.from.as_str())
                .copied()
                .unwrap_or_else(|| base_bal.get(tx.from.as_str()).copied().unwrap_or(0));
            if balance < cost {
                return Err(ChainError::Overspend {
                    address: tx.from.clone(),
                });
            }
            bal_overlay.insert(tx.from.as_str(), balance - cost);
            let to_bal = bal_overlay
                .get(tx.to.as_str())
                .copied()
                .unwrap_or_else(|| base_bal.get(tx.to.as_str()).copied().unwrap_or(0));
            bal_overlay.insert(tx.to.as_str(), to_bal + tx.amount);
            non_overlay.insert(tx.from.as_str(), expected_nonce + 1);
        }

        Ok(())
    }

    /// Validate and append one block onto the tip, then persist the chain.
    /// Extend-only: fork blocks are rejected here (use [`Chain::submit_block`]).
    pub fn add_block(&mut self, block: Block) -> Result<(), ChainError> {
        self.validate_next_block(&block)?;
        self.commit_extend(block)
    }

    /// Append a batch of blocks in order onto the tip. Stops at the first
    /// invalid block; blocks accepted before the failure are kept and
    /// persisted. Returns how many blocks were accepted. Extend-only.
    pub fn apply_blocks(&mut self, blocks: Vec<Block>) -> Result<usize, ChainError> {
        let mut accepted = 0;
        let mut failure = None;
        for block in blocks {
            // Each block is committed durably before the next is validated, so
            // a failure part-way through leaves the chain at the last durable
            // block rather than ahead of disk.
            match self
                .validate_next_block(&block)
                .and_then(|()| self.commit_extend(block))
            {
                Ok(()) => accepted += 1,
                Err(err) => {
                    failure = Some(err);
                    break;
                }
            }
        }
        match failure {
            Some(err) => Err(err),
            None => Ok(accepted),
        }
    }

    /// General block entry point with fork handling. Extends the tip when
    /// possible; otherwise stores the block as a side-chain block (reorging
    /// if its branch has more cumulative work) or holds it as an orphan
    /// until its parent arrives. Errors are returned for invalid blocks and
    /// for branches that fail full validation during a reorg attempt.
    pub fn submit_block(&mut self, block: Block) -> Result<SubmitOutcome, ChainError> {
        let mut connected = Vec::new();
        let mut disconnected = Vec::new();
        let status = self.submit_inner(block, &mut connected, &mut disconnected)?;
        if !matches!(status, BlockStatus::Orphaned | BlockStatus::AlreadyKnown) {
            // A newly known block may be the missing parent of held orphans.
            self.connect_orphans(&mut connected, &mut disconnected);
        }
        Ok(SubmitOutcome {
            status,
            connected,
            disconnected_txs: disconnected,
        })
    }

    fn submit_inner(
        &mut self,
        block: Block,
        connected: &mut Vec<Block>,
        disconnected: &mut Vec<Tx>,
    ) -> Result<BlockStatus, ChainError> {
        if self.block_known(&block.hash) {
            return Ok(BlockStatus::AlreadyKnown);
        }

        // Fast path: extends the active tip.
        if block.prev_hash == self.tip().hash && block.height == self.tip().height + 1 {
            self.validate_next_block(&block)?;
            self.commit_extend(block.clone())?;
            connected.push(block);
            return Ok(BlockStatus::Extended);
        }

        // Intrinsic checks only; contextual checks run at reorg time.
        block
            .validate_with_pow(self.network.pow_algorithm())
            .map_err(ChainError::Block)?;

        // Parent unknown: hold as an orphan (bounded pool).
        if !self.block_known(&block.prev_hash) {
            let held: usize = self.orphans.values().map(Vec::len).sum();
            if held < ORPHAN_POOL_LIMIT {
                self.orphans
                    .entry(block.prev_hash.clone())
                    .or_default()
                    .push(block);
            }
            return Ok(BlockStatus::Orphaned);
        }

        // Side-chain block with a known parent. Persist it (v2) so branches
        // survive a restart; v1 keeps it in memory only.
        // Durable first here too: a side block only becomes known to this node
        // once storage has accepted it, so a failed append cannot leave a block
        // visible to `block_known`/`trace_branch` that is not on disk.
        self.persist_side(&block)?;
        self.side_blocks.insert(block.hash.clone(), block.clone());
        let Some((fork_height, branch)) = self.trace_branch(&block) else {
            // Broken ancestry link; treat as a stored side block.
            return Ok(BlockStatus::SideChain);
        };

        // Compare cumulative work: shared prefix + branch vs. active chain.
        let prefix_work: u128 = self.blocks[..=fork_height as usize]
            .iter()
            .map(|b| block_work(b.difficulty))
            .sum();
        let branch_work: u128 = branch.iter().map(|b| block_work(b.difficulty)).sum();
        if prefix_work + branch_work <= self.total_work() {
            return Ok(BlockStatus::SideChain);
        }

        self.reorg_to(fork_height, branch, connected, disconnected)?;
        Ok(BlockStatus::Reorged)
    }

    /// True if a block with this hash is on the active chain or stored as a
    /// side block.
    fn block_known(&self, hash: &str) -> bool {
        self.side_blocks.contains_key(hash) || self.blocks.iter().any(|b| b.hash == hash)
    }

    /// Walk parent links from `tip_block` through the side pool back to the
    /// active chain. Returns the fork height on the active chain and the
    /// branch blocks in ascending order (fork_height+1 ..= tip_block).
    fn trace_branch(&self, tip_block: &Block) -> Option<(u64, Vec<Block>)> {
        let mut branch = vec![tip_block.clone()];
        let mut parent_hash = tip_block.prev_hash.clone();
        loop {
            if let Some(active) = self.blocks.iter().find(|b| b.hash == parent_hash) {
                branch.reverse();
                return Some((active.height, branch));
            }
            match self.side_blocks.get(&parent_hash) {
                Some(parent) => {
                    branch.push(parent.clone());
                    parent_hash = parent.prev_hash.clone();
                }
                None => return None,
            }
        }
    }

    /// Switch the active chain to `branch` on top of `fork_height`, after
    /// fully re-validating the branch from the common ancestor on a
    /// temporary chain. On failure the active chain is untouched and the
    /// branch blocks are dropped from the side pool.
    fn reorg_to(
        &mut self,
        fork_height: u64,
        branch: Vec<Block>,
        connected: &mut Vec<Block>,
        disconnected: &mut Vec<Tx>,
    ) -> Result<(), ChainError> {
        // Full contextual validation on a candidate chain (difficulty
        // schedule, nonces, balances, supply cap - everything).
        let mut candidate = Self::new_with_blocks(
            self.blocks[..=fork_height as usize].to_vec(),
            self.path.clone(),
            self.network,
        );
        for block in &branch {
            if let Err(err) = candidate.validate_next_block(block) {
                for bad in &branch {
                    self.side_blocks.remove(&bad.hash);
                }
                return Err(err);
            }
            candidate.index.apply_block(block);
            candidate.blocks.push(block.clone());
        }

        // Branch is valid. Durable first: write the new active chain before
        // switching to it, so a persistence failure leaves the old chain — its
        // height, tip, balances, nonces and side pool — completely untouched.
        let r = self.persist_reorged_chain(&candidate.blocks);
        self.guard_persist(r)?;

        // Durable from here on: the in-memory swap is now safe.
        // Abandoned suffix goes to the side pool and its transactions are
        // handed back for mempool restoration.
        let abandoned: Vec<Block> = self.blocks.drain(fork_height as usize + 1..).collect();
        for block in abandoned {
            disconnected.extend(block.txs.iter().filter(|tx| !tx.is_coinbase()).cloned());
            self.side_blocks.insert(block.hash.clone(), block);
        }
        for block in &branch {
            self.side_blocks.remove(&block.hash);
        }
        connected.extend(branch.iter().cloned());
        self.blocks.extend(branch);
        // The active chain changed non-trivially; rebuild the index over it.
        self.index = ChainIndex::build(&self.blocks);
        self.refresh_index_cache();
        Ok(())
    }

    /// Repeatedly re-submit orphans whose parent has become known. Invalid
    /// orphans are dropped silently.
    fn connect_orphans(&mut self, connected: &mut Vec<Block>, disconnected: &mut Vec<Tx>) {
        loop {
            let ready: Vec<String> = self
                .orphans
                .keys()
                .filter(|parent| self.block_known(parent))
                .cloned()
                .collect();
            if ready.is_empty() {
                return;
            }
            for parent in ready {
                let Some(children) = self.orphans.remove(&parent) else {
                    continue;
                };
                for child in children {
                    let _ = self.submit_inner(child, connected, disconnected);
                }
            }
        }
    }

    /// Test-only: assemble a chain from pre-made blocks without validation,
    /// for exercising edge states (e.g. near the supply cap).
    #[cfg(test)]
    pub(crate) fn from_blocks_unchecked(blocks: Vec<Block>, path: PathBuf) -> Self {
        Self::new_with_blocks(blocks, path, Network::Devnet)
    }

    /// Certification/fixture construction only: validate `block` as the next
    /// block on the active chain, then append it **in memory** without
    /// persisting anything.
    ///
    /// Nothing is written to disk — no chain file, storage record, or index
    /// cache. The in-memory chain therefore runs ahead of what is on disk.
    /// Callers must explicitly persist the resulting chain themselves and then
    /// reopen it through the normal [`Chain::load_on_network`], which
    /// re-validates the full chain, before relying on it.
    pub fn append_validated_in_memory_for_certification(
        &mut self,
        block: Block,
    ) -> Result<(), ChainError> {
        self.validate_next_block(&block)?;
        self.index.apply_block(&block);
        self.blocks.push(block);
        Ok(())
    }

    /// Certification/fixture construction only: mine a coinbase-only block on
    /// the current tip at `timestamp` and append it **in memory**.
    ///
    /// The block carries real proof of work at [`Chain::next_difficulty`] under
    /// this network's PoW algorithm, and goes through the normal next-block
    /// validation (via [`Chain::append_validated_in_memory_for_certification`]).
    /// Per-block disk persistence is deliberately skipped: nothing is written.
    /// Persist the result with [`Chain::persist_certification_fixture`] and reopen
    /// it through [`Chain::load_on_network`] before relying on it.
    ///
    /// Returns the mined block.
    pub fn mine_and_append_in_memory_for_certification(
        &mut self,
        miner_address: String,
        timestamp: u64,
    ) -> Result<Block, ChainError> {
        let height = self.height() + 1;
        let block = Block::mine_with_timestamp_pow(
            height,
            self.tip().hash.clone(),
            vec![Tx::coinbase(miner_address, height, 0)],
            timestamp,
            self.next_difficulty(),
            self.network().pow_algorithm(),
        );
        self.append_validated_in_memory_for_certification(block.clone())?;
        Ok(block)
    }

    /// Certification/fixture construction only: persist a chain built with
    /// [`Chain::append_validated_in_memory_for_certification`] by writing the
    /// active chain and then its index.
    ///
    /// This is not a substitute for normal persistence. The resulting store must
    /// be reopened through [`Chain::load_on_network`], which re-validates the
    /// full chain from disk, before it is relied on.
    pub fn persist_certification_fixture(&self) -> Result<(), ChainError> {
        if !matches!(self.storage, StorageMode::V1) {
            return Err(ChainError::StorageFormatMismatch(
                "persist_certification_fixture requires storage v1".to_string(),
            ));
        }
        self.save()?;
        self.save_index()?;
        Ok(())
    }
}

/// New Stardust issued by a block: coinbase amount minus recycled fees.
fn block_issuance(block: &Block) -> u64 {
    match block.txs.first() {
        Some(coinbase) if coinbase.is_coinbase() => {
            let fees = block.total_fees().unwrap_or(0);
            coinbase.amount.saturating_sub(fees)
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STARDUST_PER_VLTR;
    use crate::types::{DIFFICULTY_WINDOW, GENESIS_DIFFICULTY, block_reward_stardust};
    use crate::wallet::Wallet;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A fresh, empty data directory unique to this test.
    fn temp_data_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_chain_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn fresh_chain() -> (Chain, PathBuf) {
        let dir = temp_data_dir();
        let chain = Chain::load(&dir).unwrap();
        (chain, dir)
    }

    /// A fresh chain on a specific network. Used to keep the heavy 100-block
    /// difficulty-retarget tests on the fast legacy SHA-256 proof of work:
    /// the difficulty schedule is network-agnostic, and devnet's VeltrisHash
    /// would make grinding a full retarget window needlessly slow. Testnet, not
    /// legacy mainnet: it has the same algorithm, starting difficulty, target,
    /// and window, and legacy mainnet storage is refused.
    fn fresh_chain_on(network: Network) -> (Chain, PathBuf) {
        let dir = temp_data_dir();
        let chain = Chain::load_on_network(&dir, network).unwrap();
        (chain, dir)
    }

    #[test]
    fn legacy_mainnet_load_refuses_before_creating_the_directory() {
        // Both storage formats fail closed before any filesystem change: the
        // legacy mainnet genesis is not the mainnet consensus.
        for (format, label) in [(StorageFormat::V1, "v1"), (StorageFormat::V2, "v2")] {
            let dir = temp_data_dir();
            let Err(ChainError::Storage(m)) =
                Chain::load_on_network_with_format(&dir, Network::Mainnet, format)
            else {
                panic!("{label}: legacy mainnet must be refused");
            };
            assert!(m.contains("legacy mainnet"), "{label}: {m}");
            assert!(!dir.exists(), "{label}: refused before create_dir_all");
        }
        // And the plain v1 entry point.
        let dir = temp_data_dir();
        assert!(Chain::load_on_network(&dir, Network::Mainnet).is_err());
        assert!(!dir.exists(), "refused before create_dir_all");
    }

    /// Mine a block paying the coinbase to `miner`, carrying `txs`, under the
    /// chain's proof-of-work algorithm.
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

    /// Mine an empty (coinbase-only) block with a chosen timestamp, for
    /// simulating fast or slow block production, under the chain's algorithm.
    fn mine_next_at(chain: &Chain, miner: &Wallet, timestamp: u64) -> Block {
        let height = chain.height() + 1;
        Block::mine_with_timestamp_pow(
            height,
            chain.tip().hash.clone(),
            vec![Tx::coinbase(miner.address(), height, 0)],
            timestamp,
            chain.next_difficulty(),
            chain.network().pow_algorithm(),
        )
    }

    /// A second chain in its own directory sharing this chain's blocks, for
    /// mining competing forks.
    fn fork_of(chain: &Chain) -> (Chain, PathBuf) {
        let dir = temp_data_dir();
        let mut fork = Chain::load(&dir).unwrap();
        fork.apply_blocks(chain.blocks_from(1, usize::MAX)).unwrap();
        (fork, dir)
    }

    #[test]
    fn genesis_chain_valid_at_devnet_difficulty() {
        let (chain, dir) = fresh_chain();
        let devnet_difficulty = Network::Devnet.genesis_difficulty();
        assert_eq!(chain.height(), 0);
        assert_eq!(chain.tip(), &Block::genesis());
        assert_eq!(chain.total_supply(), 0, "no premine");
        assert_eq!(chain.next_difficulty(), devnet_difficulty);
        assert_eq!(chain.total_work(), block_work(devnet_difficulty));
        assert!(dir.join(CHAIN_FILE).exists());

        // Reload from disk: same chain.
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(reloaded.blocks(), chain.blocks());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_valid_block() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let block = mine_next(&chain, &miner, vec![]);
        chain.add_block(block).unwrap();

        assert_eq!(chain.height(), 1);
        assert_eq!(chain.balance(&miner.address()), block_reward_stardust(1));
        assert_eq!(chain.total_supply(), block_reward_stardust(1));

        // Persisted: a reload sees the new block.
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(reloaded.height(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_wrong_height() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let block = Block::mine(
            5, // tip is genesis, so expected height is 1
            chain.tip().hash.clone(),
            vec![Tx::coinbase(miner.address(), 5, 0)],
            GENESIS_DIFFICULTY,
        );
        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::WrongHeight {
                expected: 1,
                got: 5
            })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_wrong_prev_hash() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let block = Block::mine(
            1,
            "0".repeat(64), // not the tip's hash
            vec![Tx::coinbase(miner.address(), 1, 0)],
            GENESIS_DIFFICULTY,
        );
        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::WrongPrevHash)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_wrong_difficulty() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let expected = Network::Devnet.genesis_difficulty(); // 2
        // The chain expects `expected`; offer a difficulty-1 block. The
        // schedule mismatch is caught before the (algorithm-specific) PoW check,
        // so a cheap legacy block suffices to exercise it.
        let block = Block::mine(
            1,
            chain.tip().hash.clone(),
            vec![Tx::coinbase(miner.address(), 1, 0)],
            1,
        );
        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::WrongDifficulty { expected: e, got: 1 }) if e == expected
        ));
        assert_eq!(chain.height(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn difficulty_increases_when_blocks_are_too_fast() {
        let (mut chain, dir) = fresh_chain_on(Network::Testnet);
        let miner = Wallet::generate();
        let base = chain.blocks()[0].timestamp; // this network's genesis time
        // 100 blocks spaced 10s apart: far faster than the 150s target.
        for i in 1..=DIFFICULTY_WINDOW {
            let block = mine_next_at(&chain, &miner, base + i * 10);
            chain.add_block(block).unwrap();
        }
        assert_eq!(chain.next_difficulty(), GENESIS_DIFFICULTY + 1);

        // The next block must carry the raised difficulty to be accepted.
        let block = mine_next_at(&chain, &miner, base + 101 * 10);
        assert_eq!(block.difficulty, GENESIS_DIFFICULTY + 1);
        chain.add_block(block).unwrap();
        // Mid-window: difficulty holds steady.
        assert_eq!(chain.next_difficulty(), GENESIS_DIFFICULTY + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn difficulty_decreases_when_blocks_are_too_slow() {
        let (mut chain, dir) = fresh_chain_on(Network::Testnet);
        let miner = Wallet::generate();
        let base = chain.blocks()[0].timestamp; // this network's genesis time
        // 100 blocks spaced 300s apart: slower than the 150s target.
        for i in 1..=DIFFICULTY_WINDOW {
            let block = mine_next_at(&chain, &miner, base + i * 300);
            chain.add_block(block).unwrap();
        }
        assert_eq!(chain.next_difficulty(), GENESIS_DIFFICULTY - 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn devnet_difficulty_adjusts_on_its_own_window() {
        // Devnet retargets over its short window (20) toward its short target
        // (15s), and mines VeltrisHash at its reduced starting difficulty.
        let (mut chain, dir) = fresh_chain(); // devnet
        let miner = Wallet::generate();
        let window = Network::Devnet.difficulty_window();
        let start_difficulty = chain.next_difficulty();
        assert_eq!(start_difficulty, Network::Devnet.genesis_difficulty());
        let base = chain.blocks()[0].timestamp;
        // A full window of blocks 10s apart: faster than the 15s devnet target.
        for i in 1..=window {
            let block = mine_next_at(&chain, &miner, base + i * 10);
            chain.add_block(block).unwrap();
        }
        assert_eq!(
            chain.next_difficulty(),
            start_difficulty + 1,
            "devnet difficulty retargets up over its own window"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_overspend() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();
        // Miner holds 100 VLTR; try to send 200 VLTR.
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 200 * STARDUST_PER_VLTR, 0, 0);
        tx.sign(&miner);
        let block = mine_next(&chain, &miner, vec![tx]);
        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::Overspend { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_duplicate_tx() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();

        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        let block = mine_next(&chain, &miner, vec![tx.clone(), tx]);
        assert!(matches!(
            chain.add_block(block),
            Err(ChainError::DuplicateTxId(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reject_replayed_tx_in_later_block() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();

        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, STARDUST_PER_VLTR, 0, 0);
        tx.sign(&miner);
        chain
            .add_block(mine_next(&chain, &miner, vec![tx.clone()]))
            .unwrap();

        // Replay the identical signed tx in the next block: nonce 0 is spent.
        let replay_block = mine_next(&chain, &miner, vec![tx]);
        assert!(matches!(
            chain.add_block(replay_block),
            Err(ChainError::NonceMismatch { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn total_supply_never_exceeds_cap() {
        let (chain, dir) = fresh_chain();
        let miner = Wallet::generate();

        // Fabricate a tip whose recorded issuance sits just under the cap
        // (10 VLTR of headroom, less than one 100 VLTR reward).
        let near_cap_coinbase = Tx::coinbase(miner.address(), 1, 0);
        let mut near_cap = Block {
            height: 1,
            prev_hash: chain.tip().hash.clone(),
            timestamp: crate::types::now_unix_seconds(),
            nonce: 0,
            // Difficulty 1 keeps the next block's VeltrisHash grind cheap; this
            // fabricated tip is never itself proof-of-work validated.
            difficulty: 1,
            txs: vec![Tx {
                amount: MAX_SUPPLY_STARDUST - 10 * STARDUST_PER_VLTR,
                ..near_cap_coinbase
            }],
            hash: String::new(),
        };
        near_cap.hash = near_cap.compute_hash();
        let stacked =
            Chain::from_blocks_unchecked(vec![Block::genesis(), near_cap], dir.join(CHAIN_FILE));
        assert!(stacked.total_supply() <= MAX_SUPPLY_STARDUST);

        // A normal 100 VLTR reward would push issuance past 40,000,000 VLTR.
        let block = mine_next(&stacked, &miner, vec![]);
        assert!(matches!(
            stacked.validate_next_block(&block),
            Err(ChainError::SupplyCapExceeded)
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn balances_update_after_tx() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let alice = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();

        // Miner sends Alice 10 VLTR with a 1 VLTR fee.
        let mut tx = Tx::new_unsigned(
            miner.address(),
            alice.address(),
            10 * STARDUST_PER_VLTR,
            STARDUST_PER_VLTR,
            0,
        );
        tx.sign(&miner);
        chain
            .add_block(mine_next(&chain, &miner, vec![tx]))
            .unwrap();

        // Miner: 100 (block 1) - 10 - 1 (spend) + 100 + 1 (block 2 reward+fee).
        assert_eq!(chain.balance(&miner.address()), 190 * STARDUST_PER_VLTR);
        assert_eq!(chain.balance(&alice.address()), 10 * STARDUST_PER_VLTR);
        assert_eq!(chain.account_nonce(&miner.address()), 1);
        assert_eq!(chain.account_nonce(&alice.address()), 0);
        // Issuance counts rewards only, never fees.
        assert_eq!(
            chain.total_supply(),
            block_reward_stardust(1) + block_reward_stardust(2)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_blocks_and_blocks_from() {
        let (mut source, source_dir) = fresh_chain();
        let miner = Wallet::generate();
        for _ in 0..3 {
            let block = mine_next(&source, &miner, vec![]);
            source.add_block(block).unwrap();
        }

        // A fresh node syncs from the source chain.
        let (mut node, node_dir) = fresh_chain();
        let batch = source.blocks_from(node.height() + 1, 100);
        assert_eq!(batch.len(), 3);
        assert_eq!(node.apply_blocks(batch).unwrap(), 3);
        assert_eq!(node.height(), 3);
        assert_eq!(node.tip(), source.tip());

        // A batch with a bad block keeps the good prefix and reports the error.
        let mut good = mine_next(&source, &miner, vec![]);
        source.add_block(good.clone()).unwrap();
        good.hash.truncate(10); // corrupt a copy for the second batch entry
        let result = node.apply_blocks(vec![source.blocks()[4].clone(), good]);
        assert!(matches!(result, Err(ChainError::WrongHeight { .. })));
        assert_eq!(node.height(), 4);

        let _ = std::fs::remove_dir_all(&source_dir);
        let _ = std::fs::remove_dir_all(&node_dir);
    }

    // ---- Persistent index tests (Phase 28) ----

    /// A signed miner -> `to` payment of `vltr` VLTR with `fee` VLTR fee.
    fn payment(from: &Wallet, to: &str, vltr: u64, fee_vltr: u64, nonce: u64) -> Tx {
        let mut tx = Tx::new_unsigned(
            from.address(),
            to.to_string(),
            vltr * STARDUST_PER_VLTR,
            fee_vltr * STARDUST_PER_VLTR,
            nonce,
        );
        tx.sign(from);
        tx
    }

    #[test]
    fn index_build_balance_and_address_history() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let alice = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap(); // block 1
        let tx = payment(&miner, &alice.address(), 10, 1, 0);
        chain
            .add_block(mine_next(&chain, &miner, vec![tx.clone()]))
            .unwrap(); // block 2

        // Balance correctness (index-backed): 100 - 10 - 1 + 100 + 1 = 190.
        assert_eq!(chain.balance(&miner.address()), 190 * STARDUST_PER_VLTR);
        assert_eq!(chain.balance(&alice.address()), 10 * STARDUST_PER_VLTR);
        assert_eq!(chain.account_nonce(&miner.address()), 1);
        assert_eq!(
            chain.total_supply(),
            block_reward_stardust(1) + block_reward_stardust(2)
        );

        // Tx location index.
        let loc = chain.tx_location(&tx.id()).unwrap();
        assert_eq!(loc.block_height, 2);
        assert_eq!(loc.block_hash, chain.blocks()[2].hash);
        assert!(chain.tx_location(&"00".repeat(32)).is_none());

        // Address history + first seen / last activity.
        assert_eq!(chain.address_history(&alice.address()), vec![(2, tx.id())]);
        assert_eq!(chain.first_seen(&alice.address()), Some(2));
        assert_eq!(chain.last_activity(&alice.address()), Some(2));
        assert_eq!(chain.first_seen(&miner.address()), Some(1)); // coinbase block 1
        assert_eq!(chain.last_activity(&miner.address()), Some(2));
        assert!(chain.first_seen("nobody").is_none());

        // The index is persisted to disk.
        assert!(dir.join(INDEX_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_reload_persistence() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let alice = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();
        let tx = payment(&miner, &alice.address(), 10, 1, 0);
        chain
            .add_block(mine_next(&chain, &miner, vec![tx.clone()]))
            .unwrap();

        let miner_bal = chain.balance(&miner.address());
        let alice_hist = chain.address_history(&alice.address());
        let supply = chain.total_supply();
        drop(chain);

        // Reload from disk: index reconstructed identically.
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(reloaded.balance(&miner.address()), miner_bal);
        assert_eq!(reloaded.balance(&alice.address()), 10 * STARDUST_PER_VLTR);
        assert_eq!(reloaded.total_supply(), supply);
        assert_eq!(reloaded.address_history(&alice.address()), alice_hist);
        assert_eq!(reloaded.first_seen(&miner.address()), Some(1));
        assert_eq!(reloaded.account_nonce(&miner.address()), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reorg_updates_indexes() {
        let (mut chain, dir) = fresh_chain();
        let miner_a = Wallet::generate();
        let miner_b = Wallet::generate();
        chain
            .add_block(mine_next(&chain, &miner_a, vec![]))
            .unwrap();
        assert_eq!(chain.balance(&miner_a.address()), 100 * STARDUST_PER_VLTR);
        assert_eq!(chain.first_seen(&miner_a.address()), Some(1));

        // Heavier competing branch (2 blocks) mined elsewhere.
        let (mut fork, fork_dir) = fresh_chain();
        let b1 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(b1.clone()).unwrap();
        let b2 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(b2.clone()).unwrap();

        chain.submit_block(b1).unwrap();
        chain.submit_block(b2).unwrap(); // triggers reorg

        // The index tracks the new branch: A's reward is gone, B's stands.
        assert_eq!(chain.balance(&miner_a.address()), 0);
        assert_eq!(chain.balance(&miner_b.address()), 200 * STARDUST_PER_VLTR);
        assert!(
            chain.first_seen(&miner_a.address()).is_none(),
            "abandoned branch cleared from the address index"
        );
        assert_eq!(chain.first_seen(&miner_b.address()), Some(1));
        assert_eq!(chain.last_activity(&miner_b.address()), Some(2));

        // Persisted post-reorg index survives a reload.
        drop(chain);
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(
            reloaded.balance(&miner_b.address()),
            200 * STARDUST_PER_VLTR
        );
        assert_eq!(reloaded.balance(&miner_a.address()), 0);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fork_dir);
    }

    #[test]
    fn rebuild_index_matches_incremental_and_recovers() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let alice = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();
        let tx = payment(&miner, &alice.address(), 10, 1, 0);
        chain
            .add_block(mine_next(&chain, &miner, vec![tx.clone()]))
            .unwrap();

        // Snapshot the incrementally-maintained index.
        let (bal_m, bal_a) = (
            chain.balance(&miner.address()),
            chain.balance(&alice.address()),
        );
        let (supply, nonce_m) = (chain.total_supply(), chain.account_nonce(&miner.address()));
        let hist_a = chain.address_history(&alice.address());

        // A full rebuild from the active chain yields the same answers.
        chain.rebuild_index().unwrap();
        assert_eq!(chain.balance(&miner.address()), bal_m);
        assert_eq!(chain.balance(&alice.address()), bal_a);
        assert_eq!(chain.total_supply(), supply);
        assert_eq!(chain.account_nonce(&miner.address()), nonce_m);
        assert_eq!(chain.address_history(&alice.address()), hist_a);

        // A missing index file is transparently rebuilt on the next load.
        std::fs::remove_file(dir.join(INDEX_FILE)).unwrap();
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(reloaded.balance(&miner.address()), bal_m);
        assert_eq!(reloaded.balance(&alice.address()), bal_a);
        assert_eq!(reloaded.address_history(&alice.address()), hist_a);
        assert!(dir.join(INDEX_FILE).exists(), "index rewritten on load");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_or_partial_index_file_recovers_on_load() {
        // A truncated / garbage index.json must not break startup: load always
        // rebuilds the index from the (validated) chain and overwrites it.
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();
        let alice = Wallet::generate();
        chain.add_block(mine_next(&chain, &miner, vec![])).unwrap();
        let tx = payment(&miner, &alice.address(), 10, 1, 0);
        chain
            .add_block(mine_next(&chain, &miner, vec![tx]))
            .unwrap();
        let (bal_m, bal_a) = (
            chain.balance(&miner.address()),
            chain.balance(&alice.address()),
        );
        let supply = chain.total_supply();

        // Corrupt the persisted index with garbage bytes.
        std::fs::write(dir.join(INDEX_FILE), b"{ this is not valid json \x00\xff").unwrap();
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(reloaded.balance(&miner.address()), bal_m);
        assert_eq!(reloaded.balance(&alice.address()), bal_a);
        assert_eq!(reloaded.total_supply(), supply);
        // The rewritten index is valid JSON again.
        let rewritten = std::fs::read_to_string(dir.join(INDEX_FILE)).unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&rewritten).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- Fork / reorg tests (Phase 17) ----

    #[test]
    fn block_work_scales_with_difficulty() {
        assert_eq!(block_work(1), 16);
        assert_eq!(block_work(4), 16 * block_work(3));
        // Two difficulty-5 blocks outwork three difficulty-3 blocks even at
        // lower height: work decides, not height.
        assert!(2 * block_work(5) > 3 * block_work(3));
    }

    #[test]
    fn reject_lower_work_fork() {
        let (mut chain, dir) = fresh_chain();
        let miner_a = Wallet::generate();
        let miner_b = Wallet::generate();
        chain
            .add_block(mine_next(&chain, &miner_a, vec![]))
            .unwrap();
        chain
            .add_block(mine_next(&chain, &miner_a, vec![]))
            .unwrap();
        let tip_before = chain.tip().clone();

        // A competing height-1 block at the schedule's difficulty: its branch
        // (genesis + 1 block) has strictly less work than the active 2 blocks.
        let fork_block = Block::mine_with_pow(
            1,
            chain.blocks()[0].hash.clone(),
            vec![Tx::coinbase(miner_b.address(), 1, 0)],
            chain.network().genesis_difficulty(),
            chain.network().pow_algorithm(),
        );
        let outcome = chain.submit_block(fork_block).unwrap();
        assert_eq!(outcome.status, BlockStatus::SideChain);
        assert!(outcome.connected.is_empty());
        assert_eq!(chain.tip(), &tip_before, "active chain unchanged");
        assert_eq!(chain.height(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accept_higher_work_fork_and_reorg() {
        let (mut chain, dir) = fresh_chain();
        let miner_a = Wallet::generate();
        let miner_b = Wallet::generate();
        chain
            .add_block(mine_next(&chain, &miner_a, vec![]))
            .unwrap();

        // Mine a longer competing branch from genesis on a scratch chain.
        let (mut fork, fork_dir) = fresh_chain();
        let b1 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(b1.clone()).unwrap();
        let b2 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(b2.clone()).unwrap();

        // Equal work at height 1: first-seen chain stays active.
        let outcome = chain.submit_block(b1.clone()).unwrap();
        assert_eq!(outcome.status, BlockStatus::SideChain);
        assert_eq!(chain.height(), 1);

        // The second fork block tips the work balance: reorg.
        let outcome = chain.submit_block(b2.clone()).unwrap();
        assert_eq!(outcome.status, BlockStatus::Reorged);
        assert_eq!(chain.height(), 2);
        assert_eq!(chain.tip(), &b2);
        assert_eq!(chain.blocks()[1], b1);
        assert_eq!(
            outcome
                .connected
                .iter()
                .map(|b| b.hash.clone())
                .collect::<Vec<_>>(),
            vec![b1.hash.clone(), b2.hash.clone()]
        );
        assert!(chain.total_work() > 0);

        // Persisted: reload lands on the new branch.
        let reloaded = Chain::load(&dir).unwrap();
        assert_eq!(reloaded.tip(), &b2);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fork_dir);
    }

    #[test]
    fn orphan_block_accepted_when_parent_arrives() {
        let (mut chain, dir) = fresh_chain();
        let miner = Wallet::generate();

        // Mine 1 and 2 elsewhere, deliver them out of order.
        let (mut source, source_dir) = fresh_chain();
        let b1 = mine_next(&source, &miner, vec![]);
        source.add_block(b1.clone()).unwrap();
        let b2 = mine_next(&source, &miner, vec![]);
        source.add_block(b2.clone()).unwrap();

        let outcome = chain.submit_block(b2.clone()).unwrap();
        assert_eq!(outcome.status, BlockStatus::Orphaned);
        assert_eq!(chain.height(), 0, "orphan held, chain unchanged");

        // Parent arrives: both connect.
        let outcome = chain.submit_block(b1.clone()).unwrap();
        assert_eq!(outcome.status, BlockStatus::Extended);
        assert_eq!(outcome.connected.len(), 2);
        assert_eq!(chain.height(), 2);
        assert_eq!(chain.tip(), &b2);

        // Re-offering a known block is a no-op.
        let outcome = chain.submit_block(b1).unwrap();
        assert_eq!(outcome.status, BlockStatus::AlreadyKnown);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&source_dir);
    }

    #[test]
    fn balances_correct_after_reorg() {
        let (mut chain, dir) = fresh_chain();
        let miner_a = Wallet::generate();
        let miner_b = Wallet::generate();
        chain
            .add_block(mine_next(&chain, &miner_a, vec![]))
            .unwrap();
        assert_eq!(chain.balance(&miner_a.address()), 100 * STARDUST_PER_VLTR);

        let (mut fork, fork_dir) = fresh_chain();
        let b1 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(b1.clone()).unwrap();
        let b2 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(b2.clone()).unwrap();

        chain.submit_block(b1).unwrap();
        chain.submit_block(b2).unwrap();
        assert_eq!(chain.height(), 2);

        // The abandoned branch's reward is gone; the new branch's stands.
        assert_eq!(chain.balance(&miner_a.address()), 0);
        assert_eq!(chain.balance(&miner_b.address()), 200 * STARDUST_PER_VLTR);
        assert_eq!(
            chain.total_supply(),
            block_reward_stardust(1) + block_reward_stardust(2)
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fork_dir);
    }

    #[test]
    fn mempool_restored_for_txs_dropped_by_reorg() {
        use crate::mempool::Mempool;

        let (mut chain, dir) = fresh_chain();
        let miner_a = Wallet::generate();
        let miner_b = Wallet::generate();
        let alice = Wallet::generate();

        // Shared prefix: block 1 funds miner_a on BOTH branches.
        let shared = mine_next(&chain, &miner_a, vec![]);
        chain.add_block(shared).unwrap();
        let (mut fork, fork_dir) = fork_of(&chain);

        // Active branch confirms miner_a's payment to Alice in block 2.
        let mut pool = Mempool::new();
        let mut tx = Tx::new_unsigned(
            miner_a.address(),
            alice.address(),
            10 * STARDUST_PER_VLTR,
            5,
            0,
        );
        tx.sign(&miner_a);
        pool.add_tx(tx.clone(), &chain).unwrap();
        let block2 = mine_next(&chain, &miner_a, vec![tx.clone()]);
        chain.add_block(block2.clone()).unwrap();
        pool.remove_confirmed(&block2);
        assert_eq!(pool.pending_count(), 0);
        assert_eq!(chain.balance(&alice.address()), 10 * STARDUST_PER_VLTR);

        // Competing branch (no txs) grows heavier: blocks 2' and 3'.
        let f2 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(f2.clone()).unwrap();
        let f3 = mine_next(&fork, &miner_b, vec![]);
        fork.add_block(f3.clone()).unwrap();

        chain.submit_block(f2).unwrap();
        let outcome = chain.submit_block(f3).unwrap();
        assert_eq!(outcome.status, BlockStatus::Reorged);
        assert_eq!(outcome.disconnected_txs, vec![tx.clone()]);
        assert_eq!(chain.balance(&alice.address()), 0, "payment unconfirmed");

        // Restore the mempool the way node/p2p code does.
        for block in &outcome.connected {
            pool.remove_confirmed(block);
        }
        for dropped in outcome.disconnected_txs {
            let _ = pool.add_tx(dropped, &chain);
        }
        assert_eq!(pool.pending_count(), 1, "tx back in the mempool");
        assert!(pool.contains(&tx.id()));

        // It can confirm again on the new branch.
        let block4 = mine_next(&chain, &miner_b, pool.select_for_block(10));
        chain.add_block(block4.clone()).unwrap();
        pool.remove_confirmed(&block4);
        assert_eq!(chain.balance(&alice.address()), 10 * STARDUST_PER_VLTR);
        assert_eq!(pool.pending_count(), 0);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fork_dir);
    }

    // ---- Storage v2 integration (Phase 56) ----

    fn v2_chain(dir: &Path) -> Chain {
        Chain::load_on_network_with_format(dir, Network::Devnet, StorageFormat::V2).unwrap()
    }

    #[test]
    fn v2_append_restart_round_trip() {
        let dir = temp_data_dir();
        let miner = Wallet::generate();
        {
            let mut chain = v2_chain(&dir);
            assert_eq!(chain.storage_format(), StorageFormat::V2);
            for _ in 0..5 {
                let b = mine_next(&chain, &miner, vec![]);
                chain.add_block(b).unwrap();
            }
            assert_eq!(chain.height(), 5);
        }
        // Reopen from the v2 store: state is reconstructed from blocks.dat.
        let reopened = v2_chain(&dir);
        assert_eq!(reopened.height(), 5);
        assert_eq!(
            reopened.total_supply(),
            5 * crate::types::INITIAL_BLOCK_REWARD_STARDUST
        );
        assert_eq!(
            reopened.balance(&miner.address()),
            5 * crate::types::INITIAL_BLOCK_REWARD_STARDUST
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_reorg_persists_across_restart() {
        let dir = temp_data_dir();
        let m1 = Wallet::generate();
        let m2 = Wallet::generate();
        let (tip_after_reorg, work_after) = {
            let mut chain = v2_chain(&dir);
            for _ in 0..3 {
                let b = mine_next(&chain, &m1, vec![]);
                chain.add_block(b).unwrap();
            }
            // Heavier branch from height 1: two alt blocks to m2.
            let fork_parent = chain.blocks()[1].clone();
            let algo = Network::Devnet.pow_algorithm();
            let alt2 = Block::mine_with_pow(
                2,
                fork_parent.hash.clone(),
                vec![Tx::coinbase(m2.address(), 2, 0)],
                chain.next_difficulty(),
                algo,
            );
            chain.submit_block(alt2.clone()).unwrap();
            let alt3 = Block::mine_with_pow(
                3,
                alt2.hash.clone(),
                vec![Tx::coinbase(m2.address(), 3, 0)],
                chain.next_difficulty(),
                algo,
            );
            let alt4 = Block::mine_with_pow(
                4,
                alt3.hash.clone(),
                vec![Tx::coinbase(m2.address(), 4, 0)],
                chain.next_difficulty(),
                algo,
            );
            chain.submit_block(alt3).unwrap();
            chain.submit_block(alt4).unwrap();
            (chain.tip().hash.clone(), chain.total_work())
        };
        // Reopen: the reorged active chain (the heavier m2 branch) persists.
        let reopened = v2_chain(&dir);
        assert_eq!(
            reopened.tip().hash,
            tip_after_reorg,
            "reorged tip survived restart"
        );
        assert_eq!(reopened.total_work(), work_after);
        assert!(
            reopened.balance(&m2.address()) > 0,
            "reorg winner's coins present"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v1_v2_format_mismatch_fails_clearly() {
        // A v1 directory opened as v2 demands migration.
        let d1 = temp_data_dir();
        Chain::load_on_network(&d1, Network::Devnet).unwrap(); // creates chain.json
        let err = Chain::load_on_network_with_format(&d1, Network::Devnet, StorageFormat::V2)
            .unwrap_err();
        assert!(matches!(err, ChainError::StorageFormatMismatch(_)));

        // A v2 directory opened as v1 fails clearly (does not create a fresh chain).
        let d2 = temp_data_dir();
        {
            let _ = v2_chain(&d2);
        }
        let err = Chain::load_on_network(&d2, Network::Devnet).unwrap_err();
        assert!(matches!(err, ChainError::StorageFormatMismatch(_)));
        let _ = std::fs::remove_dir_all(&d1);
        let _ = std::fs::remove_dir_all(&d2);
    }

    /// Build a valid v2 store, inject a CRC-valid but consensus-invalid block as
    /// the highest-work tip (built by `build`), and assert the node rejects it
    /// on load and falls back to the last valid tip. This proves v2 cold load
    /// runs the full consensus path over blocks.dat — CRC is not enough.
    fn v2_forged_fallback(build: impl FnOnce(&Chain, &Wallet) -> Block) {
        let dir = temp_data_dir();
        let miner = Wallet::generate();
        let real_tip;
        let forged;
        {
            let mut chain = v2_chain(&dir);
            for _ in 0..4 {
                let b = mine_next(&chain, &miner, vec![]);
                chain.add_block(b).unwrap();
            }
            real_tip = chain.tip().hash.clone();
            forged = build(&chain, &miner);
        } // chain dropped: single-writer lock released before we touch the store

        {
            // Append the forged record directly (frames + CRCs it like any real
            // block) and point metadata at it — the worst case for the loader.
            let mut store = StorageV2::open(&dir, Network::Devnet).unwrap().store;
            store.append_block(&forged).unwrap();
            store
                .commit_tip(forged.height, &forged.hash, u128::MAX)
                .unwrap();
        }

        let reopened = v2_chain(&dir);
        assert_eq!(
            reopened.tip().hash,
            real_tip,
            "forged tip must be rejected on load"
        );
        assert!(
            !reopened.blocks().iter().any(|b| b.hash == forged.hash),
            "forged block must not be on the active chain"
        );
        // Metadata was rebuilt to the valid tip (hint was overridden).
        assert_eq!(reopened.height(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v2_load_rejects_wrong_difficulty() {
        v2_forged_fallback(|c, m| {
            let h = c.height() + 1;
            Block::mine_with_pow(
                h,
                c.tip().hash.clone(),
                vec![Tx::coinbase(m.address(), h, 0)],
                c.next_difficulty() + 1, // not what the schedule expects
                c.network().pow_algorithm(),
            )
        });
    }

    #[test]
    fn v2_load_rejects_forged_coinbase() {
        v2_forged_fallback(|c, m| {
            let h = c.height() + 1;
            let mut cb = Tx::coinbase(m.address(), h, 0);
            cb.amount += 1_000_000; // pays more than the height's reward
            Block::mine_with_pow(
                h,
                c.tip().hash.clone(),
                vec![cb],
                c.next_difficulty(),
                c.network().pow_algorithm(),
            )
        });
    }

    #[test]
    fn v2_load_rejects_over_cap_issuance() {
        v2_forged_fallback(|c, m| {
            let h = c.height() + 1;
            let mut cb = Tx::coinbase(m.address(), h, 0);
            cb.amount = u64::MAX / 2; // issuance far beyond the 40M cap
            Block::mine_with_pow(
                h,
                c.tip().hash.clone(),
                vec![cb],
                c.next_difficulty(),
                c.network().pow_algorithm(),
            )
        });
    }

    #[test]
    fn v2_load_rejects_bad_nonce() {
        v2_forged_fallback(|c, m| {
            // A signed transfer from the funded miner but with a replayed/wrong
            // nonce (expected 0).
            let mut tx = Tx::new_unsigned(m.address(), Wallet::generate().address(), 1, 0, 99);
            tx.sign(m);
            mine_next(c, m, vec![tx])
        });
    }

    #[test]
    fn v2_load_rejects_bad_signature() {
        v2_forged_fallback(|c, m| {
            let mut tx = Tx::new_unsigned(m.address(), Wallet::generate().address(), 1, 0, 0);
            tx.sign(m);
            tx.signature_b64 = "AAAA".to_string(); // corrupt the signature
            mine_next(c, m, vec![tx])
        });
    }

    // -----------------------------------------------------------------------
    // G-03 timestamp rule R1 (spec §2, §3) wired into validate_next_block.
    //
    // `TimestampBounds` is unscheduled on every network, so the rule is inert
    // in production. These tests drive the private `check_timestamp_r1` helper
    // with an explicit `active` flag to exercise the enforced behaviour without
    // scheduling the rule — the same seam pattern the activation module uses.
    // -----------------------------------------------------------------------

    #[test]
    fn timestamp_r1_is_inert_while_the_rule_is_unscheduled() {
        // The rule is not scheduled anywhere, so validate_next_block must still
        // accept a block whose timestamp would fail R1 -- current behaviour is
        // unchanged until a genesis decision schedules TimestampBounds.
        let (chain, dir) = fresh_chain_on(Network::Devnet);
        assert!(
            !activation::is_active(Network::Devnet, activation::Rule::TimestampBounds, 1),
            "precondition: the rule must be unscheduled"
        );
        let miner = Wallet::generate();
        // Timestamp 0 is far below the genesis MTP, i.e. it would fail R1.
        let block = mine_next_at(&chain, &miner, 0);
        assert!(
            chain.validate_next_block(&block).is_ok(),
            "R1 must not be enforced while the rule is inactive"
        );
        // And the helper agrees: inactive is a no-op even for a too-old block.
        assert!(chain.check_timestamp_r1(&block, false).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamp_r1_rejects_at_or_below_mtp_when_active() {
        let (chain, dir) = fresh_chain_on(Network::Devnet);
        let genesis_ts = chain.tip().timestamp;
        let miner = Wallet::generate();

        // Single ancestor (genesis), so MTP == genesis timestamp. A block at or
        // below it must be rejected as TIMESTAMP_TOO_OLD.
        for ts in [0u64, 1, genesis_ts - 1, genesis_ts] {
            let block = mine_next_at(&chain, &miner, ts);
            match chain.check_timestamp_r1(&block, true) {
                Err(ChainError::TimestampTooOld { got, mtp }) => {
                    assert_eq!(got, ts);
                    assert_eq!(mtp, genesis_ts, "MTP of a single-ancestor chain is genesis");
                }
                other => panic!("ts={ts} expected TimestampTooOld, got {other:?}"),
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamp_r1_accepts_strictly_above_mtp_when_active() {
        let (chain, dir) = fresh_chain_on(Network::Devnet);
        let genesis_ts = chain.tip().timestamp;
        let miner = Wallet::generate();

        for ts in [genesis_ts + 1, genesis_ts + 150, u64::MAX] {
            let block = mine_next_at(&chain, &miner, ts);
            assert!(
                chain.check_timestamp_r1(&block, true).is_ok(),
                "ts={ts} is strictly above MTP {genesis_ts} and must pass R1"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamp_r1_uses_median_time_past_over_recent_ancestors() {
        // Build a real multi-block chain (monotone timestamps), then confirm the
        // helper's MTP matches median_time_past over the tip-ward window and that
        // the boundary is strict.
        let (mut chain, dir) = fresh_chain_on(Network::Devnet);
        let miner = Wallet::generate();
        let base = chain.tip().timestamp;
        for i in 1..=15u64 {
            let block = mine_next_at(&chain, &miner, base + i * 100);
            chain.add_block(block).unwrap();
        }

        let n = chain.blocks.len();
        let start = n.saturating_sub(crate::types::MEDIAN_TIME_SPAN);
        let ancestors: Vec<u64> = chain.blocks[start..].iter().map(|b| b.timestamp).collect();
        let mtp = crate::types::median_time_past(&ancestors);

        let miner2 = Wallet::generate();
        let at_mtp = mine_next_at(&chain, &miner2, mtp);
        assert!(
            matches!(
                chain.check_timestamp_r1(&at_mtp, true),
                Err(ChainError::TimestampTooOld { .. })
            ),
            "a timestamp equal to MTP must be rejected"
        );
        let above = mine_next_at(&chain, &miner2, mtp + 1);
        assert!(
            chain.check_timestamp_r1(&above, true).is_ok(),
            "one second above MTP must pass"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timestamp_r1_uses_the_branchs_own_ancestors() {
        // Two divergent branches from the same genesis, with different timestamp
        // histories, so their medians differ. Each branch's R1 is computed over
        // its OWN blocks -- the exact property the reorg path relies on, since
        // it validates a candidate branch on a Chain holding that branch's
        // blocks (see `reorg_to`).
        let tipward_mtp = |chain: &Chain| -> u64 {
            let n = chain.blocks.len();
            let start = n.saturating_sub(crate::types::MEDIAN_TIME_SPAN);
            let anc: Vec<u64> = chain.blocks[start..].iter().map(|b| b.timestamp).collect();
            crate::types::median_time_past(&anc)
        };

        let miner = Wallet::generate();
        let (mut low, low_dir) = fresh_chain_on(Network::Devnet);
        let (mut high, high_dir) = fresh_chain_on(Network::Devnet);
        let base = low.tip().timestamp;

        for i in 1..=11u64 {
            low.add_block(mine_next_at(&low, &miner, base + i)).unwrap();
            high.add_block(mine_next_at(&high, &miner, base + 1000 + i))
                .unwrap();
        }

        let low_mtp = tipward_mtp(&low);
        let high_mtp = tipward_mtp(&high);
        assert!(low_mtp < high_mtp, "branches must have distinct medians");

        // A timestamp between the two medians is valid on the low branch and
        // too old on the high branch — proving each uses its own ancestors.
        let t = low_mtp + 1;
        assert!(t <= high_mtp);

        let on_low = mine_next_at(&low, &miner, t);
        assert!(
            low.check_timestamp_r1(&on_low, true).is_ok(),
            "t is above the low branch's MTP"
        );
        let on_high = mine_next_at(&high, &miner, t);
        assert!(
            matches!(
                high.check_timestamp_r1(&on_high, true),
                Err(ChainError::TimestampTooOld { .. })
            ),
            "the same t is at/below the high branch's MTP"
        );

        let _ = std::fs::remove_dir_all(&low_dir);
        let _ = std::fs::remove_dir_all(&high_dir);
    }
}
