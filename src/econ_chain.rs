//! Header ↔ economic chain integration coordinator (Phase 108).
//!
//! **Coordination only — no new consensus rule.** This module wires together the
//! already-frozen and already-built pieces into one authoritative active-chain
//! coordinator, without changing any of them:
//!
//! - **headers** — validated through the frozen §17 pipeline
//!   ([`crate::block_validation::validate_header`]) and persisted as a
//!   [`crate::frozen_chain::FrozenChain`] via [`crate::frozen_store`];
//! - **bodies + economics** — [`crate::block_body`] / [`crate::econ_block`];
//! - **economic state** — [`crate::econ_store`] (UTXO/undo/issuance/height);
//! - **reorganization** — the Phase-107 [`crate::reorg`] driver;
//! - **single-writer lock** — the existing [`crate::frozen_runtime::FrozenDirLock`].
//!
//! # Authoritative sources
//!
//! - The **committed header chain** (`FrozenChain` in `headers.vfcs`) is
//!   authoritative for validated headers, ancestry, cumulative work, and the
//!   active header tip.
//! - The **economic store** (`econ-state.dat`) is authoritative for the active
//!   economic height, UTXO set, undo window, and cumulative issuance.
//! - A small coordinator meta file (`econ-chain.meta`) **binds** the economic tip
//!   to its header hash so the two stores can never silently disagree.
//!
//! # Block identity
//!
//! The canonical block identity is the **frozen header hash**
//! ([`crate::block_validation::header_pow_hash`]). No second identifier is
//! introduced.
//!
//! # Header/body state machine
//!
//! `HeaderOnly → BodyAvailable → EconomicallyValid → Active`, with `InvalidBody`
//! as a terminal side state. A missing body is **not** consensus-invalid; a body
//! whose Merkle root ≠ `header.merkle_root` is invalid and cannot attach.
//!
//! # Active tips
//!
//! Two tips are tracked: the **active header tip** (`FrozenChain` tip, may run
//! ahead as header-only blocks arrive) and the **active economic tip** (the
//! greatest-work fully-body-available economically-validated block, always
//! reproducible from persistent state). The economic tip is never the header tip.
//!
//! # Commit order & recovery
//!
//! For each block the **validated header is persisted before its economic state**:
//! `headers.vfcs` (header) → `econ-state.dat` (economics) → `econ-chain.meta`
//! (binding). A crash may leave a stored header without applied economics (header
//! ahead) — recoverable by re-supplying the body and resuming. A crash can never
//! leave economics ahead of stored headers; that is rejected on startup as a
//! storage inconsistency. Each individual store write is atomic (temp+fsync+rename).
//!
//! # Side branches
//!
//! An in-memory graph indexes every known valid header by hash (parent, height,
//! work, body availability, economic-invalid marker). It is the minimum index for
//! integration; header-only side branches are **not** persisted (re-received after
//! a restart) — a documented retention limit. Side state is bounded by a local
//! resource policy (H-7, `econ_chain_side.rs`): at most [`MAX_SIDE_HEADERS`]
//! side headers and [`MAX_SIDE_BODY_COST`] of side bodies, the lowest-work state
//! dropped first. Dropping is forgetting, never invalidity. Only when a heavier branch is
//! **complete** (all bodies from the common ancestor to its tip) is the Phase-107
//! reorg driver invoked; incomplete heavier branches never alter economic state.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::block_body::BlockBody;
use crate::block_validation::{
    AcceptedParent, BlockValidationRequest, ConsensusError, ValidationOutcome, validate_header,
};
use crate::body_store::{BodyStore, BodyStoreConfig, BodyStoreError};
use crate::econ_block::{EconBlockError, validate_economic_block};
use crate::econ_store::{
    EconStore, EconStoreError, ReplayedState, replay_economic_state, verify_replay_equivalence,
};
use crate::frozen_chain::{AppendError, FrozenChain, GenesisError, GenesisSpec};
use crate::frozen_runtime::FrozenDirLock;
use crate::frozen_store::{self, StoreError};
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::reorg::{self, EconBlock, ReorgError};
use crate::types::MEDIAN_TIME_SPAN;
use crate::u256::U256;
use crate::utxo::UtxoSet;

const HEADERS_FILE: &str = "headers.vfcs";
const ECON_FILE: &str = "econ-state.dat";
const META_FILE: &str = "econ-chain.meta";
const BODIES_FILE: &str = "bodies.vbss";

const META_MAGIC: [u8; 4] = *b"VECM"; // Veltris Econ Chain Meta
const META_VERSION: u32 = 1;
const META_TAG: &[u8] = b"Veltris/econ-chain-meta/1";

#[path = "econ_chain_txn.rs"]
mod txn;

#[path = "econ_chain_side.rs"]
mod side;
pub use side::{MAX_SIDE_BODY_COST, MAX_SIDE_HEADERS, SideLimits, body_cost};

/// A block identity (frozen header hash).
pub type HeaderId = [u8; 32];

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Whether a chain open may change what is on disk.
///
/// See [`EconomicChain::open_within_with_access`] for why a read-only mode is
/// a distinct thing rather than a convention.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChainAccess {
    /// The ordinary open: creates missing stores, installs a durable reorg
    /// marker, discards uncommitted staged files, retires the marker.
    ReadWrite,
    /// A reporting open: creates nothing, installs nothing, discards nothing,
    /// retires nothing, and refuses with a reason where any of those would
    /// have been needed.
    ReadOnly,
}

/// Why a chain-integration operation failed. Every failure class is distinct.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ChainIntegrationError {
    /// Another process holds the single-writer node lock.
    ///
    /// EVIDENCE THAT A NODE IS RUNNING, which is why callers are allowed to act
    /// on it -- `NodeError::is_lock_contention` turns it into "ask the running
    /// node" rather than "report a failure". That is only sound if nothing else
    /// is classified as this; see [`ChainIntegrationError::ChainLockUnavailable`].
    LockContention(String),
    /// The single-writer lock could not be ATTEMPTED: a read-only filesystem, a
    /// permission problem, a lock file that is not a file, or a data directory
    /// that is not there and may not be created.
    ///
    /// ADDED 2026-12-02 (Codex Cycle 12). Every one of these used to arrive as
    /// `LockContention`, so an operator with a permissions problem was told to
    /// stop a node that was not running, and a caller that treats contention as
    /// evidence of a live node would have asked a node that does not exist.
    ChainLockUnavailable(String),
    /// A [`ChainAccess::ReadOnly`] open would have had to change what is on
    /// disk: initialise a store, or install or discard a reorganisation.
    ///
    /// Carries which write would have been needed, because "start the node"
    /// and "check `--dir`" are different instructions and the operator cannot
    /// tell which applies from a refusal alone.
    WouldModifyReadOnly(String),
    /// A header failed the frozen §17 pipeline.
    InvalidHeader(ConsensusError),
    /// A header could not be judged yet (future timestamp under a clock).
    DeferredHeader,
    /// A header's parent is unknown to the coordinator.
    UnknownParent { parent: HeaderId },
    /// The header is already known.
    DuplicateHeader { hash: HeaderId },
    /// A body was supplied for an unknown header.
    UnknownHeader { hash: HeaderId },
    /// No body is available where one is required.
    MissingBody { hash: HeaderId },
    /// A body's Merkle root does not match its header (or it was attached to the
    /// wrong header).
    MerkleMismatch {
        hash: HeaderId,
        header_root: [u8; 32],
        body_root: [u8; 32],
    },
    /// A body is economically invalid; the header stays valid but cannot become
    /// active with this body.
    EconomicallyInvalidBody {
        hash: HeaderId,
        source: EconBlockError,
    },
    /// The preferred (greatest-work) header branch is not fully body-available.
    IncompletePreferredBranch,
    /// The persisted economic tip does not correspond to the expected header.
    TipLinkageCorrupt,
    /// A block on the branch being activated is missing.
    MissingBranchBlock { height: u64 },
    /// The two stores are irreconcilable (e.g. economics ahead of headers).
    StorageInconsistency(String),
    /// A reorganization failed.
    ReorgFailure(ReorgError),
    /// A header/economic store I/O or format error.
    Storage(StoreError),
    /// An economic-store error.
    EconStorage(EconStoreError),
    /// A block-body-store error.
    BodyStorage(BodyStoreError),
    /// A genesis construction/verification error.
    Genesis(GenesisError),
    /// The verified replay did not match the persisted economic state.
    ReplayMismatch(String),
    /// The crash-safe reorg commit failed, or its recovery could not complete.
    ReorgCommit(String),
}

impl core::fmt::Display for ChainIntegrationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ChainIntegrationError {}

impl From<StoreError> for ChainIntegrationError {
    fn from(e: StoreError) -> Self {
        ChainIntegrationError::Storage(e)
    }
}
impl From<EconStoreError> for ChainIntegrationError {
    fn from(e: EconStoreError) -> Self {
        ChainIntegrationError::EconStorage(e)
    }
}
impl From<BodyStoreError> for ChainIntegrationError {
    fn from(e: BodyStoreError) -> Self {
        ChainIntegrationError::BodyStorage(e)
    }
}
impl From<GenesisError> for ChainIntegrationError {
    fn from(e: GenesisError) -> Self {
        ChainIntegrationError::Genesis(e)
    }
}
impl From<ReorgError> for ChainIntegrationError {
    fn from(e: ReorgError) -> Self {
        ChainIntegrationError::ReorgFailure(e)
    }
}

// ---------------------------------------------------------------------------
// Header/body state machine & node
// ---------------------------------------------------------------------------

/// The integration state of a known block.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeaderBodyStatus {
    /// Header validated (§17); no body yet.
    HeaderOnly,
    /// Body present and Merkle-matched; not yet economically applied.
    BodyAvailable,
    /// Body economically validated on a side branch (not active).
    EconomicallyValid,
    /// On the active economic chain.
    Active,
    /// Body present but economically invalid (terminal for this body).
    InvalidBody,
}

#[derive(Clone, Debug)]
struct HeaderNode {
    header: CanonicalHeader,
    hash: HeaderId,
    parent: HeaderId,
    height: u64,
    total_work: U256,
    body: Option<BlockBody>,
    status: HeaderBodyStatus,
    /// Cached `branch_is_complete`: every block from genesis to here has a body and
    /// none is `InvalidBody` (H-2). Kept current by `refresh_complete`.
    complete: bool,
    /// Off the committed header chain: side state, bounded by the H-7 policy.
    side: bool,
    /// This block or an ancestor is `InvalidBody` (H-7 eviction rank).
    invalid_path: bool,
    /// [`body_cost`] of `body`, or 0 without one.
    body_cost: u64,
}

// ---------------------------------------------------------------------------
// Config, tips & status
// ---------------------------------------------------------------------------

/// Configuration for an [`EconomicChain`].
#[derive(Clone, Debug)]
pub struct EconomicChainConfig {
    /// The frozen genesis specification (network magic, pow-limit, params).
    pub spec: GenesisSpec,
    /// Sub-directory name for this network's node state.
    pub network_name: String,
    /// The economic sighash chain id (== network magic).
    pub chain_id: u32,
    /// The network proof-of-work limit (for chain-work fork choice).
    pub pow_limit: U256,
    /// The genesis UTXO set (empty for Veltris — no premine).
    pub genesis_utxos: UtxoSet,
}

/// The active header tip (may run ahead of the economic tip).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeaderTip {
    /// Header identity.
    pub hash: HeaderId,
    /// Header height.
    pub height: u64,
    /// Cumulative chain work.
    pub total_work: U256,
}

/// The active economic tip — always fully validated and body-available.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EconomicTip {
    /// The block identity at the economic tip.
    pub hash: HeaderId,
    /// Economic height.
    pub height: u64,
    /// Cumulative issuance (Stardust).
    pub cumulative_issuance: u64,
    /// A commitment to the UTXO set.
    pub utxo_commitment: [u8; 32],
}

/// A read-only status snapshot exposing both tips.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChainStatus {
    /// Genesis identity.
    pub genesis_hash: HeaderId,
    /// The active header tip.
    pub header_tip: HeaderTip,
    /// The active economic tip.
    pub economic_tip: EconomicTip,
}

/// The outcome of submitting a block or body.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConnectOutcome {
    /// A valid header was stored; no body yet.
    HeaderStored,
    /// A body was stored but the economic tip did not advance (waiting on a gap).
    BodyStored,
    /// The economic tip advanced by extending the active chain.
    Extended { new_height: u64 },
    /// A heavier complete branch triggered a reorganization.
    Reorganized {
        disconnected: u64,
        connected: u64,
        new_height: u64,
    },
    /// A side-branch block was recorded without changing the active economic state.
    SideBranch,
}

// ---------------------------------------------------------------------------
// Meta (econ tip ↔ header binding)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Meta {
    econ_height: u64,
    econ_tip: HeaderId,
    header_height: u64,
    header_tip: HeaderId,
    cumulative_issuance: u64,
}

impl Meta {
    fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128);
        buf.extend_from_slice(&META_MAGIC);
        buf.extend_from_slice(&META_VERSION.to_le_bytes());
        buf.extend_from_slice(&self.econ_height.to_le_bytes());
        buf.extend_from_slice(&self.econ_tip);
        buf.extend_from_slice(&self.header_height.to_le_bytes());
        buf.extend_from_slice(&self.header_tip);
        buf.extend_from_slice(&self.cumulative_issuance.to_le_bytes());
        let mut h = blake3::Hasher::new();
        h.update(META_TAG);
        h.update(&buf);
        buf.extend_from_slice(h.finalize().as_bytes());
        buf
    }

    fn decode(bytes: &[u8]) -> Result<Meta, ChainIntegrationError> {
        let bad = |m: &str| ChainIntegrationError::StorageInconsistency(format!("meta: {m}"));
        if bytes.len() != 4 + 4 + 8 + 32 + 8 + 32 + 8 + 32 {
            return Err(bad("bad length"));
        }
        if bytes[0..4] != META_MAGIC {
            return Err(bad("bad magic"));
        }
        let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
        if version != META_VERSION {
            return Err(bad("bad version"));
        }
        let payload = &bytes[..bytes.len() - 32];
        let stored = &bytes[bytes.len() - 32..];
        let mut h = blake3::Hasher::new();
        h.update(META_TAG);
        h.update(payload);
        if h.finalize().as_bytes() != stored {
            return Err(bad("integrity check failed"));
        }
        let econ_height = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
        let mut econ_tip = [0u8; 32];
        econ_tip.copy_from_slice(&bytes[16..48]);
        let header_height = u64::from_le_bytes(bytes[48..56].try_into().unwrap());
        let mut header_tip = [0u8; 32];
        header_tip.copy_from_slice(&bytes[56..88]);
        let cumulative_issuance = u64::from_le_bytes(bytes[88..96].try_into().unwrap());
        Ok(Meta {
            econ_height,
            econ_tip,
            header_height,
            header_tip,
            cumulative_issuance,
        })
    }
}

fn save_meta(path: &Path, meta: &Meta) -> Result<(), ChainIntegrationError> {
    let bytes = meta.encode();
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::File::create(&tmp)
            .map_err(|e| ChainIntegrationError::StorageInconsistency(e.to_string()))?;
        f.write_all(&bytes)
            .map_err(|e| ChainIntegrationError::StorageInconsistency(e.to_string()))?;
        f.sync_all()
            .map_err(|e| ChainIntegrationError::StorageInconsistency(e.to_string()))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| ChainIntegrationError::StorageInconsistency(e.to_string()))?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::File::open(dir).and_then(|f| f.sync_all());
    }
    Ok(())
}

fn load_meta(path: &Path) -> Result<Option<Meta>, ChainIntegrationError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(Meta::decode(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ChainIntegrationError::StorageInconsistency(e.to_string())),
    }
}

// ---------------------------------------------------------------------------
// The coordinator
// ---------------------------------------------------------------------------

/// The authoritative active-chain coordinator: header chain + economic state +
/// reorg driver behind a single-writer lock.
pub struct EconomicChain {
    config: EconomicChainConfig,
    dir: PathBuf,
    headers_path: PathBuf,
    meta_path: PathBuf,
    _lock: FrozenDirLock,
    frozen: FrozenChain,
    econ: EconStore,
    bodies: BodyStore,
    graph: HashMap<HeaderId, HeaderNode>,
    /// Each graph node's children, for pushing completeness changes downward.
    children: HashMap<HeaderId, Vec<HeaderId>>,
    /// The exact bytes of every header in the graph, mapped to its identity, so a
    /// header seen before is recognised without hashing it again.
    known_headers: HashMap<[u8; HEADER_LEN], HeaderId>,
    /// Side-branch retention accounting (H-7).
    side: side::SideState,
    active_econ_tip: HeaderId,
    genesis_hash: HeaderId,
    /// Set when a reorg passed its commit point but could not be installed.
    commit_pending: Option<String>,
}

impl EconomicChain {
    /// Open (or create) the coordinator under `base_dir/<network>/`, acquiring the
    /// single-writer lock and reconciling the header and economic stores.
    pub fn open(
        config: EconomicChainConfig,
        base_dir: &Path,
    ) -> Result<EconomicChain, ChainIntegrationError> {
        EconomicChain::open_within(config, base_dir, Duration::ZERO)
    }

    /// [`EconomicChain::open`], but waiting up to `lock_wait` for the
    /// single-writer lock before refusing.
    ///
    /// Only a long-lived writer passes anything but [`Duration::ZERO`]: a
    /// reader that waited would turn "a node is running here" into a pause.
    /// See [`FrozenDirLock::acquire_within`] for why a bounded wait exists and
    /// why it cannot admit a second writer.
    pub fn open_within(
        config: EconomicChainConfig,
        base_dir: &Path,
        lock_wait: Duration,
    ) -> Result<EconomicChain, ChainIntegrationError> {
        EconomicChain::open_within_with_access(config, base_dir, lock_wait, ChainAccess::ReadWrite)
    }

    /// As [`EconomicChain::open_within`], with an explicit statement of
    /// whether this open may change what is on disk.
    ///
    /// WHY [`ChainAccess::ReadOnly`] EXISTS (Codex Phase C, added 2026-12-02).
    /// `veltris-node status` is documented and understood as a read-only
    /// report, and it reached this function in the ordinary `ReadWrite` mode.
    /// In that mode an open is allowed to, and does:
    ///
    ///   * create the chain directory and all three stores when absent
    ///     (`frozen_store::save`, `EconStore::open_or_create`,
    ///     `BodyStore::open_or_create`);
    ///   * **install a durable reorg marker** — `txn::install` — which commits
    ///     a chain reorganisation;
    ///   * discard another process's staged files (`txn::discard_staged`);
    ///   * retire the marker afterwards (`txn::remove_marker`).
    ///
    /// So a `status` run against a directory whose node had been interrupted
    /// mid-reorg performed that node's recovery, and a `status` against an
    /// empty directory created a chain in it. Neither is something a reporting
    /// command may decide to do.
    ///
    /// `ReadOnly` refuses instead of doing any of it, and says which of them
    /// would have been needed. THE SINGLE-WRITER LOCK IS STILL TAKEN, with the
    /// same bounded wait: changing that is what cycle 10 measured and fixed
    /// (a read-only `status` must not kill a starting node), and this change
    /// deliberately leaves the locking exactly as it was and removes only the
    /// writes.
    pub fn open_within_with_access(
        config: EconomicChainConfig,
        base_dir: &Path,
        lock_wait: Duration,
        access: ChainAccess,
    ) -> Result<EconomicChain, ChainIntegrationError> {
        let dir = base_dir.join(&config.network_name);
        let read_only_access = access == ChainAccess::ReadOnly;
        // THE THREE LOCK OUTCOMES ARE KEPT APART HERE (Codex Cycle 12). This
        // was one `map_err` to `LockContention`, which is why a filesystem
        // error read as "another node is using this directory; stop it first".
        // A read-only open may not create the directory, so it asks not to.
        let lock = FrozenDirLock::acquire_within_typed(&dir, lock_wait, !read_only_access)
            .map_err(|f| match f {
                crate::frozen_runtime::DirLockFailure::Contention(m) => {
                    ChainIntegrationError::LockContention(m)
                }
                crate::frozen_runtime::DirLockFailure::Unavailable(m) => {
                    ChainIntegrationError::ChainLockUnavailable(m)
                }
                crate::frozen_runtime::DirLockFailure::MissingDirectory(m) => {
                    ChainIntegrationError::WouldModifyReadOnly(m)
                }
            })?;
        let headers_path = dir.join(HEADERS_FILE);
        let econ_path = dir.join(ECON_FILE);
        let meta_path = dir.join(META_FILE);
        let bodies_path = dir.join(BODIES_FILE);
        let read_only = access == ChainAccess::ReadOnly;

        // A durable reorg marker means its target is committed: install it before
        // anything else reads the stores (H-1). Without one, staged files are
        // uncommitted leftovers of an interrupted attempt.
        let txn_paths = txn::TxnPaths::new(&dir);
        let pending = txn::read_marker(&txn_paths)?;
        if read_only {
            // NEITHER INSTALLED NOR DISCARDED. A marker means this directory's
            // node was interrupted between committing a reorganisation and
            // retiring its marker; finishing that is the writer's job, and a
            // report that silently finished it would be making a consensus
            // decision. Refused with the reason, so the operator starts the
            // node rather than wondering.
            if pending.is_some() {
                return Err(ChainIntegrationError::WouldModifyReadOnly(format!(
                    "{} holds an uninstalled reorganisation marker. Installing it commits a \
                     chain reorganisation, which a read-only command must not do. Start the \
                     node on this directory (`veltris-node start`) and it will complete the \
                     recovery it began.",
                    dir.display()
                )));
            }
            for (what, p) in [
                ("its header store", &headers_path),
                ("its economic store", &econ_path),
                ("its block-body store", &bodies_path),
            ] {
                if !p.exists() {
                    return Err(ChainIntegrationError::WouldModifyReadOnly(format!(
                        "{} is missing {} ({}). Creating it is initialisation, which a \
                         read-only command must not do. Run `veltris-node start` to create \
                         the chain, or check that --dir names the directory you meant.",
                        dir.display(),
                        what,
                        p.display()
                    )));
                }
            }
        } else {
            match &pending {
                Some(m) => txn::install(&txn_paths, m)?,
                None => txn::discard_staged(&txn_paths)?,
            }
        }

        // THE STORES ARE OPENED WITH OPEN-EXISTING APIS IN READ-ONLY MODE, not
        // with an existence test in front of an open-or-create (Codex Cycle 12:
        // "If a store disappears between those operations, status can enter a
        // creation path").
        //
        // The comment that used to sit here said "In read-only mode the
        // `exists` branch is the only reachable one: a missing store was
        // refused above." That is a time-of-check-to-time-of-use assumption
        // written as a fact. The checks above still run, because they produce
        // the message an operator can act on -- "run `veltris-node start`" or
        // "check that --dir names the directory you meant" -- which a bare I/O
        // error does not. What has changed is that they are no longer what
        // makes the creation unreachable. The API is.
        let bodies_cfg = BodyStoreConfig {
            path: bodies_path,
            network_magic: config.spec.params().network_magic(),
            pow_params: *config.spec.pow_params(),
        };
        let (frozen, econ, bodies) = if read_only {
            (
                frozen_store::load_for(&headers_path, &config.spec)?,
                EconStore::open(&econ_path)?,
                // NOT `BodyStore::open`, WHICH RECOVERS. See
                // `BodyStore::open_read_only`: `open` truncates a torn tail and
                // `fsync`s, which is a write to chain data performed by a
                // command that reports on it.
                BodyStore::open_read_only(bodies_cfg)?,
            )
        } else {
            let frozen = if headers_path.exists() {
                frozen_store::load_for(&headers_path, &config.spec)?
            } else {
                let c = FrozenChain::new(config.spec.clone())?;
                frozen_store::save(&headers_path, &c)?;
                c
            };
            (
                frozen,
                EconStore::open_or_create(&econ_path, config.genesis_utxos.clone())?,
                BodyStore::open_or_create(bodies_cfg)?,
            )
        };
        let genesis_hash = frozen.genesis_hash();

        // Reconcile.
        let econ_h = econ.height();
        let frozen_h = frozen.height();
        if econ_h > frozen_h {
            return Err(ChainIntegrationError::StorageInconsistency(format!(
                "economic height {econ_h} exceeds header height {frozen_h}"
            )));
        }
        let hashes = frozen.block_hashes();
        let expected_econ_tip = hashes[econ_h as usize];

        match load_meta(&meta_path)? {
            Some(m) => {
                if m.econ_height > econ_h {
                    return Err(ChainIntegrationError::StorageInconsistency(
                        "meta economic height ahead of economic store".into(),
                    ));
                }
                if m.econ_height == econ_h && m.econ_tip != expected_econ_tip {
                    return Err(ChainIntegrationError::TipLinkageCorrupt);
                }
                // m.econ_height < econ_h: economics advanced past meta (crash
                // between the econ commit and the meta commit) — re-bind.
            }
            None => {}
        }
        // Retire the marker only once the loaded stores are exactly its target.
        // Unreachable in read-only mode, which refused a pending marker above
        // rather than installing it; `debug_assert` rather than a silent
        // `if !read_only` so that a future path reaching here with a marker is
        // a test failure and not a quiet write.
        debug_assert!(
            !(read_only && pending.is_some()),
            "a read-only open must have refused a pending marker"
        );
        if let Some(m) = pending {
            let t = frozen.tip();
            let matches = t.height == m.header_height
                && t.hash == m.header_tip
                && econ_h == m.econ_height
                && expected_econ_tip == m.econ_tip
                && econ.snapshot().state_commitment() == m.econ_commitment
                && econ.cumulative_issuance() == m.cumulative_issuance;
            if !matches {
                return Err(ChainIntegrationError::ReorgCommit(
                    "installed state does not match the reorg marker".into(),
                ));
            }
            txn::remove_marker(&txn_paths)?;
        }

        // Build the in-memory graph from the committed header chain. Bodies persisted
        // by the body store (Phase 109) are re-attached, so a restart no longer needs
        // bodies re-supplied: blocks up to the economic height are Active (their state
        // IS persisted); the rest are HeaderOnly, upgraded to BodyAvailable if their
        // body is on disk.
        // Cumulative work comes from the header chain just validated, and each
        // header's completeness follows from its parent's: O(n) in all (H-2).
        let headers = frozen.headers();
        let mut graph = HashMap::new();
        let mut children: HashMap<HeaderId, Vec<HeaderId>> = HashMap::new();
        let mut known_headers = HashMap::new();
        let mut parent_complete = true;
        for (i, header) in headers.iter().enumerate() {
            let hash = hashes[i];
            note_work();
            let total_work = frozen.total_work_at(i as u64).unwrap_or(U256::ZERO);
            let mut status = if (i as u64) <= econ_h {
                HeaderBodyStatus::Active
            } else {
                HeaderBodyStatus::HeaderOnly
            };
            // Genesis has no body; every other committed header may have a stored one.
            let body = if i > 0 && bodies.has_body(&hash) {
                bodies.load_body(&hash).ok().map(|sb| sb.body)
            } else {
                None
            };
            if body.is_some() && status == HeaderBodyStatus::HeaderOnly {
                status = HeaderBodyStatus::BodyAvailable;
            }
            let complete = i == 0 || (parent_complete && body.is_some());
            parent_complete = complete;
            let parent = if i == 0 { [0u8; 32] } else { hashes[i - 1] };
            if i > 0 {
                children.entry(parent).or_default().push(hash);
            }
            known_headers.insert(header.serialize(), hash);
            graph.insert(
                hash,
                HeaderNode {
                    header: *header,
                    hash,
                    parent,
                    height: header.height,
                    total_work,
                    body_cost: body.as_ref().map_or(0, body_cost),
                    body,
                    status,
                    complete,
                    side: false,
                    invalid_path: false,
                },
            );
        }

        let mut chain = EconomicChain {
            config,
            dir,
            headers_path,
            meta_path,
            _lock: lock,
            frozen,
            econ,
            bodies,
            graph,
            children,
            known_headers,
            side: side::SideState::default(),
            active_econ_tip: expected_econ_tip,
            genesis_hash,
            commit_pending: None,
        };
        // Resume any economics whose body was persisted but not yet applied before a
        // crash (header-and-body ahead of economics), using only on-disk bodies.
        chain.try_advance()?;
        // Re-bind meta to the reconciled (possibly advanced) state.
        chain.commit_meta()?;
        Ok(chain)
    }

    /// The resolved node directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Genesis identity.
    pub fn genesis_hash(&self) -> HeaderId {
        self.genesis_hash
    }

    /// The active header tip (committed header chain).
    pub fn header_tip(&self) -> HeaderTip {
        let t = self.frozen.tip();
        HeaderTip {
            hash: t.hash,
            height: t.height,
            total_work: t.total_work,
        }
    }

    /// The active economic tip.
    pub fn economic_tip(&self) -> EconomicTip {
        EconomicTip {
            hash: self.active_econ_tip,
            height: self.econ.height(),
            cumulative_issuance: self.econ.cumulative_issuance(),
            utxo_commitment: self.econ.utxos().commitment(),
        }
    }

    /// The active-chain UTXO set (read-only). Used by the block-template layer to
    /// re-point the mempool at the current economic state (Phase 114 accessor).
    pub fn utxo_set(&self) -> &UtxoSet {
        self.econ.utxos()
    }

    /// A read-only status snapshot with both tips.
    pub fn status(&self) -> ChainStatus {
        ChainStatus {
            genesis_hash: self.genesis_hash,
            header_tip: self.header_tip(),
            economic_tip: self.economic_tip(),
        }
    }

    /// The integration status of a known block, if any.
    pub fn block_status(&self, hash: &HeaderId) -> Option<HeaderBodyStatus> {
        self.graph.get(hash).map(|n| n.status)
    }

    /// Whether the canonical body for `hash` is durably persisted (Phase 109).
    pub fn has_persisted_body(&self, hash: &HeaderId) -> bool {
        self.bodies.has_body(hash)
    }

    /// The number of block bodies durably persisted.
    pub fn persisted_body_count(&self) -> usize {
        self.bodies.len()
    }

    /// Deeply verify every persisted block body: the store's file header, each
    /// record's CRC, the header and body decode, the Merkle binding between them,
    /// and that each record's key equals the recomputed `header_pow_hash`.
    /// Returns the number of bodies verified.
    ///
    /// Opening the chain does NOT do this. The open path replays header
    /// proof-of-work and checks the economic state's own checksum, but it indexes
    /// bodies on frame integrity alone and leaves the deep parse to whoever reads
    /// one. A chain can therefore open, report a correct height and tip, and serve
    /// `status` without any body ever having been validated. This is the operator's
    /// way to ask for that validation; nothing calls it on their behalf.
    pub fn verify_bodies(&self) -> Result<usize, ChainIntegrationError> {
        self.bodies.verify_store().map_err(Into::into)
    }

    /// The network magic (needed by the body-networking layer to derive identities).
    pub fn network_magic(&self) -> u32 {
        self.config.spec.params().network_magic()
    }

    /// The VeltrisHash parameters (needed by the body-networking layer).
    pub fn pow_params(&self) -> crate::veltrishash::VeltrisHashParams {
        *self.config.spec.pow_params()
    }

    /// The committed frozen header chain (authoritative for headers/ancestry/work).
    /// Used by the real-socket transport to serve header frames from the same node
    /// (Phase 111 accessor); read-only.
    pub fn frozen_chain(&self) -> &FrozenChain {
        &self.frozen
    }

    /// The validated header for `hash`, if this node knows it (Phase 110 accessor).
    pub fn header_by_hash(&self, hash: &HeaderId) -> Option<CanonicalHeader> {
        self.graph.get(hash).map(|n| n.header)
    }

    /// A block body this node can serve for `hash`: an in-memory graph body if
    /// present, else the durably persisted body; `None` if it holds neither.
    pub fn body_by_hash(&self, hash: &HeaderId) -> Option<BlockBody> {
        if let Some(n) = self.graph.get(hash) {
            if let Some(b) = &n.body {
                return Some(b.clone());
            }
        }
        self.bodies.load_body(hash).ok().map(|sb| sb.body)
    }

    /// Every block-body identity this node can serve (in-memory graph bodies ∪
    /// persisted bodies), sorted and de-duplicated (Phase 110 accessor).
    pub fn available_body_hashes(&self) -> Vec<HeaderId> {
        let mut set: std::collections::BTreeSet<HeaderId> = std::collections::BTreeSet::new();
        for (h, n) in self.graph.iter() {
            if n.body.is_some() {
                set.insert(*h);
            }
        }
        for h in self.bodies.body_hash_index() {
            set.insert(h);
        }
        set.into_iter().collect()
    }

    // -- header ingestion --------------------------------------------------

    /// Validate and store a candidate header (pipeline steps 1–3), judged against
    /// this machine's clock. Returns its identity. See [`Self::add_header_at`].
    pub fn add_header(&mut self, serialized: &[u8]) -> Result<HeaderId, ChainIntegrationError> {
        self.add_header_at(serialized, unix_now())
    }

    /// Validate and store a candidate header (pipeline steps 1–3) as of `now`,
    /// in Unix seconds. Returns its identity. The header is validated through the
    /// frozen §17 pipeline and, if it extends the committed chain, persisted before
    /// any economics.
    ///
    /// This is the live admission boundary, so `now` is supplied to the pipeline
    /// on both the committed-chain and the side-branch path, and the R2
    /// future-drift rule applies: a header stamped later than
    /// `now + MAX_FUTURE_DRIFT_SECS` is [`ChainIntegrationError::DeferredHeader`] —
    /// not stored, not invalid, judged again when it is offered again. Replaying
    /// the persisted header chain (`frozen_store::decode`, `rebuild_frozen`) passes
    /// no clock, so headers already accepted are never re-judged against a later
    /// clock.
    pub fn add_header_at(
        &mut self,
        serialized: &[u8],
        now: u64,
    ) -> Result<HeaderId, ChainIntegrationError> {
        self.ensure_writable()?;
        let header = CanonicalHeader::deserialize(serialized).map_err(|e| {
            ChainIntegrationError::InvalidHeader(ConsensusError::MalformedHeader(e))
        })?;
        let ser = header.serialize();
        // A block's identity is a function of exactly these bytes, so a header the
        // graph already holds is a duplicate without hashing it again (H-2).
        if let Some(&hash) = self.known_headers.get(&ser) {
            return Err(ChainIntegrationError::DuplicateHeader { hash });
        }
        let parent_hash = header.prev_hash;

        // Validation computes the identity; it is used as is, not recomputed.
        if parent_hash == self.frozen.tip().hash {
            // Extends the committed chain: validate + persist header first.
            match self.frozen.append_at(&ser, Some(now)) {
                Ok(tip) => {
                    let hash = tip.hash;
                    frozen_store::save(&self.headers_path, &self.frozen)?;
                    self.insert_node(HeaderNode {
                        header,
                        hash,
                        parent: parent_hash,
                        height: header.height,
                        total_work: tip.total_work,
                        body: None,
                        status: HeaderBodyStatus::HeaderOnly,
                        complete: false,
                        side: false,
                        invalid_path: false,
                        body_cost: 0,
                    });
                    // Refresh the header-tip fields of the meta binding (the economic
                    // binding is unchanged — this header carries no economics yet).
                    self.commit_meta()?;
                    Ok(hash)
                }
                Err(AppendError::Rejected(e)) => Err(ChainIntegrationError::InvalidHeader(e)),
                Err(AppendError::Deferred(_)) => Err(ChainIntegrationError::DeferredHeader),
            }
        } else {
            // Side branch (or a fork below the committed tip): validate against the
            // known parent via the frozen pipeline, keep it in-memory only.
            let parent = self
                .graph
                .get(&parent_hash)
                .ok_or(ChainIntegrationError::UnknownParent {
                    parent: parent_hash,
                })?
                .clone();
            let ancestor_timestamps = self.branch_timestamps(&parent_hash);
            let req = BlockValidationRequest {
                serialized_header: &ser,
                parent: AcceptedParent {
                    height: parent.height,
                    hash: parent.hash,
                },
                ancestor_timestamps: &ancestor_timestamps,
                parent_total_work: parent.total_work,
                now: Some(now),
                claimed_hash: None,
                params: self.config.spec.params(),
                pow_params: self.config.spec.pow_params(),
            };
            crate::frozen_chain::note_pow_hash();
            match validate_header(&req) {
                ValidationOutcome::Accepted(ah) => {
                    let hash = ah.hash;
                    self.insert_node(HeaderNode {
                        header,
                        hash,
                        parent: parent_hash,
                        height: header.height,
                        total_work: ah.total_work,
                        body: None,
                        status: HeaderBodyStatus::HeaderOnly,
                        complete: false,
                        side: true,
                        invalid_path: false,
                        body_cost: 0,
                    });
                    // Local resource policy (H-7): this header may itself be
                    // the lowest-ranked side state, and so not retained.
                    self.enforce_side_headers();
                    Ok(hash)
                }
                ValidationOutcome::Rejected(e) => Err(ChainIntegrationError::InvalidHeader(e)),
                ValidationOutcome::Deferred(_) => Err(ChainIntegrationError::DeferredHeader),
            }
        }
    }

    /// Attach the canonical body for a known header (pipeline steps 4–5) and try to
    /// advance/activate the economic state (steps 6–9). Only the unique body whose
    /// Merkle root matches `header.merkle_root` is accepted.
    pub fn add_body(
        &mut self,
        hash: HeaderId,
        body: BlockBody,
    ) -> Result<ConnectOutcome, ChainIntegrationError> {
        self.ensure_writable()?;
        let node = self
            .graph
            .get(&hash)
            .ok_or(ChainIntegrationError::UnknownHeader { hash })?;
        let header_root = node.header.merkle_root;
        let body_root = body.merkle_root();
        if body_root != header_root {
            return Err(ChainIntegrationError::MerkleMismatch {
                hash,
                header_root,
                body_root,
            });
        }
        // Store the (unique canonical) body. Idempotent for a repeated identical body.
        let (height, newly_bodied) = {
            let node = self.graph.get_mut(&hash).unwrap();
            let newly = node.body.is_none();
            if newly {
                node.body_cost = body_cost(&body);
                node.body = Some(body);
                if node.status == HeaderBodyStatus::HeaderOnly {
                    node.status = HeaderBodyStatus::BodyAvailable;
                }
            }
            (node.height, newly)
        };
        if newly_bodied {
            self.refresh_complete(hash);
            // Side bodies are bounded (H-7); this one may be the one dropped.
            self.side_body_attached(hash);
            self.enforce_side_bodies();
        }
        let before = self.econ.height();
        let reorg = self.try_advance()?;
        if let Some(out) = reorg {
            return Ok(out);
        }
        if self.econ.height() > before {
            Ok(ConnectOutcome::Extended {
                new_height: self.econ.height(),
            })
        } else if self.frozen.hash_at(height) != Some(hash) {
            Ok(ConnectOutcome::SideBranch)
        } else {
            Ok(ConnectOutcome::BodyStored)
        }
    }

    /// Submit a complete header+body block (convenience: [`add_header`] then
    /// [`add_body`]).
    pub fn connect_block(
        &mut self,
        serialized_header: &[u8],
        body: BlockBody,
    ) -> Result<ConnectOutcome, ChainIntegrationError> {
        let hash = self.add_header(serialized_header)?;
        self.add_body(hash, body)
    }

    // -- economic advancement / activation ---------------------------------

    /// Advance economics along the committed chain as far as bodies allow, then, if
    /// a heavier **complete** side branch exists, reorganize onto it. Returns
    /// `Some(Reorganized)` if a reorg occurred, else `None`.
    fn try_advance(&mut self) -> Result<Option<ConnectOutcome>, ChainIntegrationError> {
        // Part A: extend along the committed header chain while the next block has a
        // valid body.
        loop {
            let econ_h = self.econ.height();
            if econ_h >= self.frozen.height() {
                break;
            }
            let Some(next_hash) = self.frozen.hash_at(econ_h + 1) else {
                break;
            };
            let (header, body) = match self.graph.get(&next_hash) {
                Some(n) if n.status == HeaderBodyStatus::InvalidBody => break,
                Some(n) => match &n.body {
                    Some(b) => (n.header, b.clone()),
                    None => break, // waiting on a body
                },
                None => break,
            };
            // The economic state belongs to `active_econ_tip`; a block declaring any
            // other parent would be validated against the wrong state (C-2). Fail
            // closed: no economic change, and the body is not marked invalid.
            if header.prev_hash != self.active_econ_tip {
                return Err(ChainIntegrationError::TipLinkageCorrupt);
            }
            // Err on an economically invalid body — stops advancing; the header
            // stays valid (marked InvalidBody).
            self.apply_extend(next_hash, &header, &body)?;
        }

        // Part B: is there a heavier COMPLETE side branch? If so, reorganize.
        if let Some(best) = self.best_complete_tip() {
            let active_work = self
                .graph
                .get(&self.active_econ_tip)
                .map(|n| n.total_work)
                .unwrap_or(U256::ZERO);
            let best_node = self.graph.get(&best).unwrap();
            if best != self.active_econ_tip && best_node.total_work > active_work {
                let r = self.reorganize_to(best)?;
                return Ok(Some(r));
            }
        }
        Ok(None)
    }

    /// Apply one block that extends the active economic tip along the committed
    /// header chain: validate economics, commit econ, commit meta. Errors (marking
    /// the block `InvalidBody`) if the body is economically invalid.
    fn apply_extend(
        &mut self,
        hash: HeaderId,
        header: &CanonicalHeader,
        body: &BlockBody,
    ) -> Result<(), ChainIntegrationError> {
        // (Header already persisted in `add_header`.) Validate economics.
        match validate_economic_block(
            self.econ.utxos(),
            header,
            body,
            self.config.chain_id,
            self.econ.cumulative_issuance(),
        ) {
            Ok(o) => {
                // Persist the body durably BEFORE committing economics, so the body
                // store always covers the economic height and a crash between the two
                // resumes on restart from on-disk bodies alone.
                self.persist_body(hash, header, body)?;
                self.econ.connect(
                    o.child,
                    o.undo,
                    o.net_issuance,
                    header.height,
                    o.cumulative_issuance_after,
                )?;
                self.active_econ_tip = hash;
                if let Some(n) = self.graph.get_mut(&hash) {
                    n.status = HeaderBodyStatus::Active;
                }
                self.commit_meta()?;
                Ok(())
            }
            Err(source) => {
                if let Some(n) = self.graph.get_mut(&hash) {
                    n.status = HeaderBodyStatus::InvalidBody;
                }
                self.propagate_invalid(hash);
                self.refresh_complete(hash);
                Err(ChainIntegrationError::EconomicallyInvalidBody { hash, source })
            }
        }
    }

    /// Reorganize onto the complete branch ending at `target_tip`. The Phase-107
    /// driver runs on a scratch copy of the economic state, so nothing live changes
    /// unless the reorg succeeds; success is then committed through the crash-safe
    /// reorg transaction (H-1, [`txn`]).
    fn reorganize_to(
        &mut self,
        target_tip: HeaderId,
    ) -> Result<ConnectOutcome, ChainIntegrationError> {
        let active_branch = self.branch_econ_blocks(self.active_econ_tip)?;
        let (candidate_ids, candidate_branch) = self.branch_blocks(target_tip)?;
        let new_frozen = self.rebuild_frozen(target_tip)?;
        let mut scratch = self.econ.scratch();
        let out = match reorg::reorganize(
            &mut scratch,
            &active_branch,
            &candidate_branch,
            self.config.chain_id,
            self.config.pow_limit,
        ) {
            Ok(out) => out,
            Err(e) => {
                // Only `InvalidReplacementBlock` proves a candidate block invalid
                // (C-2): mark exactly that block, so its descendants become
                // incomplete while its ancestors and siblings stay eligible. Every
                // other error is local and marks nothing. Either way the scratch
                // state is dropped and the live files never left the original chain.
                if let ReorgError::InvalidReplacementBlock { height, .. } = &e {
                    self.mark_invalid_on_branch(target_tip, *height);
                }
                return Err(e.into());
            }
        };
        let (disconnected, connected, new_height) = match out {
            reorg::ReorgOutcome::Switched {
                disconnected,
                connected,
                new_height,
                ..
            } => (disconnected, connected, new_height),
            // Work said switch but the driver disagreed: nothing was staged.
            reorg::ReorgOutcome::NoChange { .. } => return Ok(ConnectOutcome::BodyStored),
        };
        // The staged header chain must carry the new economic tip at its height.
        if new_frozen.hash_at(scratch.height()) != Some(target_tip) {
            return Err(ChainIntegrationError::TipLinkageCorrupt);
        }
        // Persist the winning branch's bodies only now that the whole branch has
        // validated on scratch state (H-7): a branch that fails validation leaves
        // nothing in the body store. They are still durable before the marker,
        // so a committed reorg always finds its bodies on restart (H-1).
        for (id, eb) in candidate_ids.iter().zip(&candidate_branch) {
            self.persist_body(*id, &eb.header, &eb.body)?;
        }
        self.commit_reorg(new_frozen, scratch, target_tip)?;
        self.active_econ_tip = target_tip;
        self.remark_active_branch(target_tip);
        // Nodes moved between committed and side: recount, and re-bound (H-7).
        self.rebuild_side_state();
        Ok(ConnectOutcome::Reorganized {
            disconnected,
            connected,
            new_height,
        })
    }

    /// Mark the block at `height` on the branch ending at `tip` `InvalidBody`.
    fn mark_invalid_on_branch(&mut self, tip: HeaderId, height: u64) {
        let mut cur = tip;
        while let Some(n) = self.graph.get_mut(&cur) {
            if n.height == height {
                n.status = HeaderBodyStatus::InvalidBody;
                self.propagate_invalid(cur);
                self.refresh_complete(cur);
                return;
            }
            if n.height < height || n.parent == [0u8; 32] {
                return;
            }
            cur = n.parent;
        }
    }

    /// Commit a computed reorg: stage both components, make the marker durable
    /// (the point of no return), install, then switch the in-memory state. A
    /// failure before the marker leaves the original chain live; one after it
    /// blocks every further write, and the next startup finishes the install.
    fn commit_reorg(
        &mut self,
        new_frozen: FrozenChain,
        scratch: EconStore,
        target_tip: HeaderId,
    ) -> Result<(), ChainIntegrationError> {
        let paths = txn::TxnPaths::new(&self.dir);
        let headers = frozen_store::encode(&new_frozen);
        let econ = crate::econ_store::encode(scratch.snapshot());
        let tip = new_frozen.tip();
        let marker = txn::Marker {
            header_height: tip.height,
            header_tip: tip.hash,
            econ_height: scratch.height(),
            econ_tip: target_tip,
            econ_commitment: scratch.snapshot().state_commitment(),
            cumulative_issuance: scratch.cumulative_issuance(),
            headers_digest: txn::file_digest(&headers),
            econ_digest: txn::file_digest(&econ),
        };
        match txn::stage_and_commit(&paths, &headers, &econ, &marker) {
            Ok(()) => {}
            Err(txn::CommitFailure::Uncommitted(e)) => {
                let _ = txn::discard_staged(&paths);
                return Err(e);
            }
            Err(txn::CommitFailure::Pending(e)) => {
                self.commit_pending = Some(format!("{e}"));
                return Err(e);
            }
        }
        // Point of no return. The live components are verified against the marker
        // digests as they are installed, and the tip linkage was checked before
        // staging, so the marker can be retired once the install is durable.
        if let Err(e) = txn::install(&paths, &marker).and_then(|()| txn::remove_marker(&paths)) {
            self.commit_pending = Some(format!("{e}"));
            return Err(e);
        }
        self.frozen = new_frozen;
        self.econ = scratch.into_persistent();
        Ok(())
    }

    /// Refuse to write while a committed reorg has not been installed: only a
    /// restart may finish it.
    fn ensure_writable(&self) -> Result<(), ChainIntegrationError> {
        match &self.commit_pending {
            Some(m) => Err(ChainIntegrationError::ReorgCommit(format!(
                "a committed reorg is pending installation; restart required ({m})"
            ))),
            None => Ok(()),
        }
    }

    /// Re-mark statuses so exactly the active branch is `Active` and the rest of the
    /// graph's body-bearing nodes are `EconomicallyValid`/`BodyAvailable`.
    fn remark_active_branch(&mut self, tip: HeaderId) {
        let mut active: std::collections::HashSet<HeaderId> = std::collections::HashSet::new();
        let mut cur = tip;
        loop {
            active.insert(cur);
            match self.graph.get(&cur) {
                Some(n) if n.parent != [0u8; 32] => cur = n.parent,
                _ => break,
            }
        }
        for (h, n) in self.graph.iter_mut() {
            if n.status == HeaderBodyStatus::InvalidBody {
                continue;
            }
            if active.contains(h) {
                n.status = HeaderBodyStatus::Active;
            } else if n.body.is_some() {
                n.status = HeaderBodyStatus::EconomicallyValid;
            }
        }
    }

    // -- branch construction helpers ---------------------------------------

    /// The ancestor timestamps (oldest first, parent last) for the branch ending at
    /// `tip`: the last [`MEDIAN_TIME_SPAN`] of them, the only ones header validation
    /// reads (its median time past).
    fn branch_timestamps(&self, tip: &HeaderId) -> Vec<u64> {
        let mut ts = Vec::new();
        let mut cur = *tip;
        while ts.len() < MEDIAN_TIME_SPAN {
            match self.graph.get(&cur) {
                Some(n) => {
                    ts.push(n.header.timestamp);
                    if n.parent == [0u8; 32] {
                        break;
                    }
                    cur = n.parent;
                }
                None => break,
            }
        }
        ts.reverse();
        ts
    }

    /// Build the economic block list (heights 1..) for the branch ending at `tip`.
    /// Requires every non-genesis block on the path to have a body.
    fn branch_econ_blocks(&self, tip: HeaderId) -> Result<Vec<EconBlock>, ChainIntegrationError> {
        self.branch_blocks(tip).map(|(_, blocks)| blocks)
    }

    /// [`Self::branch_econ_blocks`] together with each block's identity.
    fn branch_blocks(
        &self,
        tip: HeaderId,
    ) -> Result<(Vec<HeaderId>, Vec<EconBlock>), ChainIntegrationError> {
        let mut nodes: Vec<&HeaderNode> = Vec::new();
        let mut cur = tip;
        loop {
            let n = self
                .graph
                .get(&cur)
                .ok_or(ChainIntegrationError::MissingBranchBlock { height: 0 })?;
            nodes.push(n);
            if n.parent == [0u8; 32] {
                break;
            }
            cur = n.parent;
        }
        nodes.reverse(); // genesis first
        let mut ids = Vec::new();
        let mut blocks = Vec::new();
        for n in nodes.into_iter().skip(1) {
            // skip genesis (no body)
            let body = n
                .body
                .clone()
                .ok_or(ChainIntegrationError::MissingBranchBlock { height: n.height })?;
            ids.push(n.hash);
            blocks.push(EconBlock {
                header: n.header,
                body,
            });
        }
        Ok((ids, blocks))
    }

    /// The greatest-work tip whose entire genesis→tip path has bodies and no
    /// economically-invalid block.
    fn best_complete_tip(&self) -> Option<HeaderId> {
        let mut best: Option<(&HeaderNode, u64)> = None; // (node, insertion tiebreak via height)
        for n in self.graph.values() {
            note_walk();
            if !n.complete {
                continue;
            }
            match best {
                None => best = Some((n, n.height)),
                Some((b, _)) => {
                    if n.total_work > b.total_work {
                        best = Some((n, n.height));
                    }
                }
            }
        }
        best.map(|(n, _)| n.hash)
    }

    /// Whether every non-genesis block on the branch ending at `tip` has a body and
    /// none is `InvalidBody`: the cached answer (H-2).
    #[cfg(test)]
    fn branch_is_complete(&self, tip: HeaderId) -> bool {
        self.graph.get(&tip).is_some_and(|n| n.complete)
    }

    /// Record a new graph node: index its bytes and parent, and derive its cached
    /// completeness from its parent's.
    fn insert_node(&mut self, mut node: HeaderNode) {
        let hash = node.hash;
        node.invalid_path = node.status == HeaderBodyStatus::InvalidBody
            || self.graph.get(&node.parent).is_some_and(|p| p.invalid_path);
        let side = node.side;
        self.known_headers.insert(node.header.serialize(), hash);
        self.children.entry(node.parent).or_default().push(hash);
        self.graph.insert(hash, node);
        self.refresh_complete(hash);
        if side {
            self.side_inserted(hash);
        }
    }

    /// Recompute `complete` for `start` after its body or status changed, pushing
    /// any change down to its descendants. A node's completeness depends only on
    /// its own body and status and on its parent's completeness, so propagation
    /// stops wherever a value does not change.
    fn refresh_complete(&mut self, start: HeaderId) {
        let mut work = vec![start];
        while let Some(h) = work.pop() {
            note_walk();
            let Some(n) = self.graph.get(&h) else {
                continue;
            };
            let complete = n.status != HeaderBodyStatus::InvalidBody
                && (n.parent == [0u8; 32]
                    || (n.body.is_some() && self.graph.get(&n.parent).is_some_and(|p| p.complete)));
            if complete != n.complete {
                if let Some(n) = self.graph.get_mut(&h) {
                    n.complete = complete;
                }
                if let Some(kids) = self.children.get(&h) {
                    work.extend(kids.iter().copied());
                }
            }
        }
    }

    /// The pre-H-2 completeness walk, kept as the test reference.
    #[cfg(test)]
    fn branch_is_complete_reference(&self, tip: HeaderId) -> bool {
        let mut cur = tip;
        loop {
            match self.graph.get(&cur) {
                Some(n) => {
                    if n.status == HeaderBodyStatus::InvalidBody {
                        return false;
                    }
                    if n.parent == [0u8; 32] {
                        return true; // reached genesis
                    }
                    if n.body.is_none() {
                        return false;
                    }
                    cur = n.parent;
                }
                None => return false,
            }
        }
    }

    /// The `FrozenChain` along the branch ending at `tip`: the committed chain's
    /// already-validated prefix up to the fork point, then the branch above it,
    /// each header re-validated through the frozen pipeline (H-2). The result is
    /// the chain a full rebuild from genesis produces.
    fn rebuild_frozen(&self, tip: HeaderId) -> Result<FrozenChain, ChainIntegrationError> {
        let mut branch: Vec<&HeaderNode> = Vec::new();
        let mut cur = tip;
        let fork_height = loop {
            let n = self
                .graph
                .get(&cur)
                .ok_or(ChainIntegrationError::MissingBranchBlock { height: 0 })?;
            if self.frozen.hash_at(n.height) == Some(n.hash) {
                break n.height;
            }
            if n.parent == [0u8; 32] {
                // A genesis other than the committed one: never in this graph.
                return Err(ChainIntegrationError::MissingBranchBlock { height: 0 });
            }
            branch.push(n);
            cur = n.parent;
        };
        let mut chain = self.frozen.clone();
        chain.truncate_to(fork_height);
        for n in branch.into_iter().rev() {
            chain.append(&n.header.serialize()).map_err(|e| {
                ChainIntegrationError::InvalidHeader(match e {
                    AppendError::Rejected(c) => c,
                    AppendError::Deferred(_) => ConsensusError::MissingAncestors,
                })
            })?;
        }
        Ok(chain)
    }

    /// The pre-H-2 full rebuild from genesis, kept as the test reference.
    #[cfg(test)]
    fn rebuild_frozen_reference(
        &self,
        tip: HeaderId,
    ) -> Result<FrozenChain, ChainIntegrationError> {
        let mut nodes: Vec<&HeaderNode> = Vec::new();
        let mut cur = tip;
        loop {
            let n = self
                .graph
                .get(&cur)
                .ok_or(ChainIntegrationError::MissingBranchBlock { height: 0 })?;
            nodes.push(n);
            if n.parent == [0u8; 32] {
                break;
            }
            cur = n.parent;
        }
        nodes.reverse();
        let mut chain = FrozenChain::new(self.config.spec.clone())?;
        for n in nodes.into_iter().skip(1) {
            chain.append(&n.header.serialize()).map_err(|e| {
                ChainIntegrationError::InvalidHeader(match e {
                    AppendError::Rejected(c) => c,
                    AppendError::Deferred(_) => ConsensusError::MissingAncestors,
                })
            })?;
        }
        Ok(chain)
    }

    // -- body persistence --------------------------------------------------

    /// Durably persist a validated body (Phase 109). Idempotent: a body already on
    /// disk from a previous attempt is treated as success, so restart/resume paths
    /// that re-apply an already-persisted body do not fail.
    /// `hash` is the block's graph identity, derived when its header was validated,
    /// so the store need not hash the header again to name the record (H-2).
    fn persist_body(
        &mut self,
        hash: HeaderId,
        header: &CanonicalHeader,
        body: &BlockBody,
    ) -> Result<(), ChainIntegrationError> {
        if self.bodies.has_body(&hash) {
            return Ok(());
        }
        match self.bodies.store_body_with_id(hash, header, body) {
            Ok(_) | Err(BodyStoreError::DuplicateBody(_)) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    // -- meta commit -------------------------------------------------------

    fn commit_meta(&self) -> Result<(), ChainIntegrationError> {
        let t = self.frozen.tip();
        let meta = Meta {
            econ_height: self.econ.height(),
            econ_tip: self.active_econ_tip,
            header_height: t.height,
            header_tip: t.hash,
            cumulative_issuance: self.econ.cumulative_issuance(),
        };
        save_meta(&self.meta_path, &meta)
    }

    // -- verification ------------------------------------------------------

    /// Deterministically verify that replaying the active economic branch from
    /// genesis equals the persisted economic state (requires the branch bodies to be
    /// in memory — a **live** check). Also confirms the header linkage.
    pub fn verify_replay(&self) -> Result<(), ChainIntegrationError> {
        let blocks = self.branch_econ_blocks(self.active_econ_tip)?;
        let pairs: Vec<(CanonicalHeader, BlockBody)> =
            blocks.iter().map(|b| (b.header, b.body.clone())).collect();
        let replayed: ReplayedState = replay_economic_state(
            self.config.genesis_utxos.clone(),
            &pairs,
            self.config.chain_id,
        )
        .map_err(|e| ChainIntegrationError::ReplayMismatch(format!("{e}")))?;
        verify_replay_equivalence(self.econ.snapshot(), &replayed)
            .map_err(|e| ChainIntegrationError::ReplayMismatch(format!("{e}")))?;
        // Economic tip must be an ancestor-or-equal of the header tip on the graph.
        if !self.is_ancestor_or_equal(self.active_econ_tip, self.frozen.tip().hash) {
            return Err(ChainIntegrationError::TipLinkageCorrupt);
        }
        Ok(())
    }

    /// Whether `a` is an ancestor of, or equal to, `b` in the header graph.
    fn is_ancestor_or_equal(&self, a: HeaderId, b: HeaderId) -> bool {
        let mut cur = b;
        loop {
            if cur == a {
                return true;
            }
            match self.graph.get(&cur) {
                Some(n) if n.parent != [0u8; 32] => cur = n.parent,
                _ => return false,
            }
        }
    }
}

/// Cumulative work at index `i` of the frozen chain (`i == 0` is genesis), summed
/// from genesis: the pre-H-2 startup computation, kept as the test reference.
#[cfg(test)]
fn frozen_total_work(frozen: &FrozenChain, i: usize) -> U256 {
    // The frozen chain exposes only the tip's total_work; recompute the prefix work
    // by summing per-block work up to `i` using the public tip after truncation is
    // not available, so we derive it from headers via the frozen block work formula.
    // For determinism we reuse chain-work over decoded targets.
    use crate::chain_work::{add_work, block_work};
    use crate::compact_target::decode_compact_target;
    let headers = frozen.headers();
    let pow_limit = frozen.params().pow_limit();
    let mut total = U256::ZERO;
    for header in headers.iter().take(i + 1) {
        if let Ok(target) = decode_compact_target(header.nbits, pow_limit) {
            if let Some(w) = block_work(target) {
                total = add_work(total, w);
            }
        }
    }
    total
}

/// Test-only structural operation counts (H-2): `walk` counts completeness
/// propagation steps and complete-tip scan steps; `work` counts cumulative-work
/// lookups while building the graph at startup.
#[cfg(test)]
pub(crate) mod ops {
    use std::cell::Cell;
    thread_local! {
        static WALK: Cell<u64> = const { Cell::new(0) };
        static WORK: Cell<u64> = const { Cell::new(0) };
    }
    pub(crate) fn walk() {
        WALK.with(|n| n.set(n.get() + 1));
    }
    pub(crate) fn work() {
        WORK.with(|n| n.set(n.get() + 1));
    }
    /// Reset and return `(walk, work)`.
    pub(crate) fn take() -> (u64, u64) {
        (WALK.with(|n| n.replace(0)), WORK.with(|n| n.replace(0)))
    }
}

#[inline]
fn note_walk() {
    #[cfg(test)]
    ops::walk();
}

#[inline]
fn note_work() {
    #[cfg(test)]
    ops::work();
}

/// This machine's clock in Unix seconds: the `now` live header admission is
/// judged against. A clock set before 1970 reads as 0, which fails closed —
/// every header later than `MAX_FUTURE_DRIFT_SECS` is deferred, never accepted.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---------------------------------------------------------------------------
// Read-only status (no lock; reads the persisted binding)
// ---------------------------------------------------------------------------

/// A read-only, lock-free status read of a node directory (safe during live
/// operation because each store write is atomic). Reports the persisted header and
/// economic tips from the meta binding + header store.
pub fn read_status(
    base_dir: &Path,
    network_name: &str,
) -> Result<Option<ChainStatus>, ChainIntegrationError> {
    let dir = base_dir.join(network_name);
    let meta_path = dir.join(META_FILE);
    let meta = match load_meta(&meta_path)? {
        Some(m) => m,
        None => return Ok(None),
    };
    let headers_path = dir.join(HEADERS_FILE);
    let bytes = std::fs::read(&headers_path)
        .map_err(|e| ChainIntegrationError::Storage(StoreError::Io(e.to_string())))?;
    let frozen = frozen_store::decode(&bytes)?;
    Ok(Some(ChainStatus {
        genesis_hash: frozen.genesis_hash(),
        header_tip: HeaderTip {
            hash: meta.header_tip,
            height: meta.header_height,
            total_work: frozen.total_work(),
        },
        economic_tip: EconomicTip {
            hash: meta.econ_tip,
            height: meta.econ_height,
            cumulative_issuance: meta.cumulative_issuance,
            utxo_commitment: [0u8; 32], // not exposed read-only without the econ store
        },
    }))
}

#[cfg(test)]
mod tests {
    include!("econ_chain_tests.rs");
}
