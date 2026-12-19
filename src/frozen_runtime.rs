//! Frozen-testnet runtime (Phase 99d1): a standalone runtime that boots the frozen
//! VeltrisHash testnet from the published Phase 98 genesis, persists it through
//! [`crate::frozen_store`], and mines valid frozen-consensus headers locally.
//!
//! **Local runtime only.** No peer sockets, no wallet/transactions/mempool/RPC/
//! explorer, no legacy-node coupling. It **consumes** the frozen consensus
//! ([`crate::frozen_chain`], [`crate::block_validation`]) and never re-implements
//! it: every locally mined header is accepted **only** through
//! [`FrozenChain::append_at`] before it is persisted.
//!
//! Network selection is restricted to the published frozen testnet; a frozen
//! **mainnet** mode is intentionally unavailable while its genesis is `Unset`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::asert::asert_next_target;
use crate::block_validation::header_pow_hash;
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::frozen_chain::{
    self, AppendError, FrozenChain, GenesisError, GenesisSpec, TESTNET_GENESIS_HASH_HEX,
    TESTNET_GENESIS_NBITS, TESTNET_GENESIS_NONCE, TESTNET_GENESIS_TIMESTAMP, TESTNET_MAGIC,
};
use crate::frozen_store::{self, StoreError};
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::proc_lock::{LockError, ProcessLock};
use crate::types::median_time_past;
use crate::u256::U256;

/// The store file name inside a frozen-testnet data directory.
pub const STORE_FILE: &str = "chain.vfcs";
/// The single-writer lock file name.
pub const LOCK_FILE: &str = ".frozen-lock";

// ---------------------------------------------------------------------------
// Network selection (frozen testnet only)
// ---------------------------------------------------------------------------

/// The only network this runtime serves. A frozen mainnet is deliberately absent.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrozenNetwork {
    /// The published Phase 98 frozen VeltrisHash testnet (VLTT).
    FrozenTestnet,
}

/// Why a network name was rejected.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum NetworkSelectError {
    /// A frozen mainnet was requested; unavailable while its genesis is `Unset`.
    MainnetUnavailable,
    /// A legacy network (legacy testnet / devnet / beta) was requested.
    LegacyRejected(String),
    /// An unknown network name.
    Unknown(String),
}

impl core::fmt::Display for NetworkSelectError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NetworkSelectError::MainnetUnavailable => write!(
                f,
                "frozen mainnet is unavailable (its genesis is Unset); only frozen-testnet is supported"
            ),
            NetworkSelectError::LegacyRejected(n) => {
                write!(
                    f,
                    "legacy network '{n}' is not served by the frozen runtime"
                )
            }
            NetworkSelectError::Unknown(n) => write!(f, "unknown network '{n}'"),
        }
    }
}

impl FrozenNetwork {
    /// Parse a network selection. Only `frozen-testnet` is accepted; mainnet,
    /// legacy testnet, devnet, beta, and unknown names are rejected.
    pub fn parse(s: &str) -> Result<FrozenNetwork, NetworkSelectError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "frozen-testnet" => Ok(FrozenNetwork::FrozenTestnet),
            "mainnet" | "frozen-mainnet" => Err(NetworkSelectError::MainnetUnavailable),
            legacy @ ("testnet" | "legacy-testnet" | "devnet" | "beta") => {
                Err(NetworkSelectError::LegacyRejected(legacy.to_string()))
            }
            other => Err(NetworkSelectError::Unknown(other.to_string())),
        }
    }

    /// The short name (`frozen-testnet`) — also the data-directory subfolder.
    pub fn name(self) -> &'static str {
        match self {
            FrozenNetwork::FrozenTestnet => "frozen-testnet",
        }
    }

    /// The immutable genesis spec for this network.
    pub fn genesis_spec(self) -> Result<GenesisSpec, GenesisError> {
        match self {
            FrozenNetwork::FrozenTestnet => frozen_chain::testnet_genesis_spec(),
        }
    }
}

// ---------------------------------------------------------------------------
// Published frozen-testnet genesis verification (fail-closed)
// ---------------------------------------------------------------------------

/// A published-genesis field that did not match the frozen Phase 98 constants.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum GenesisVerifyError {
    /// A header/consensus field disagreed with the published constant.
    FieldMismatch(&'static str),
    /// The genesis could not be constructed (bad shape or PoW).
    Genesis(GenesisError),
    /// The computed genesis hash did not equal the published hash.
    HashMismatch { got: String, want: String },
}

impl core::fmt::Display for GenesisVerifyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GenesisVerifyError::FieldMismatch(field) => {
                write!(f, "frozen-testnet genesis field mismatch: {field}")
            }
            GenesisVerifyError::Genesis(e) => write!(f, "frozen-testnet genesis invalid: {e}"),
            GenesisVerifyError::HashMismatch { got, want } => {
                write!(
                    f,
                    "frozen-testnet genesis hash mismatch: got {got}, want {want}"
                )
            }
        }
    }
}

fn hex32(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Verify a spec is exactly the published Phase 98 frozen testnet genesis, using
/// typed constants (never a mutable documentation file). Returns the computed
/// genesis hash. **Fails closed** on any disagreement.
pub fn verify_published_testnet_genesis(
    spec: &GenesisSpec,
) -> Result<[u8; 32], GenesisVerifyError> {
    let header = spec.header();
    if spec.params().network_magic() != TESTNET_MAGIC {
        return Err(GenesisVerifyError::FieldMismatch("network_magic"));
    }
    if header.height != 0 {
        return Err(GenesisVerifyError::FieldMismatch("height"));
    }
    if header.prev_hash != [0u8; 32] {
        return Err(GenesisVerifyError::FieldMismatch("prev_hash"));
    }
    if header.merkle_root != [0u8; 32] {
        return Err(GenesisVerifyError::FieldMismatch("merkle_root"));
    }
    if header.timestamp != TESTNET_GENESIS_TIMESTAMP {
        return Err(GenesisVerifyError::FieldMismatch("timestamp"));
    }
    if header.nbits != TESTNET_GENESIS_NBITS {
        return Err(GenesisVerifyError::FieldMismatch("nbits"));
    }
    if header.nonce != TESTNET_GENESIS_NONCE {
        return Err(GenesisVerifyError::FieldMismatch("nonce"));
    }
    // Construct (verifies the genesis PoW) and check the identity.
    let chain = FrozenChain::new(spec.clone()).map_err(GenesisVerifyError::Genesis)?;
    let got = hex32(&chain.genesis_hash());
    if got != TESTNET_GENESIS_HASH_HEX {
        return Err(GenesisVerifyError::HashMismatch {
            got,
            want: TESTNET_GENESIS_HASH_HEX.to_string(),
        });
    }
    Ok(chain.genesis_hash())
}

// ---------------------------------------------------------------------------
// Single-writer data-directory lock (repo convention: storage_v2::DirLock)
// ---------------------------------------------------------------------------

/// An exclusive single-writer lock over a data directory. Windows uses a true OS
/// kernel-managed lock on both platforms — see [`crate::proc_lock`] for the
/// mechanism and for why the file is never removed.
///
/// Before Phase 127 M3R this type carried its own platform-split implementation,
/// and on Unix that implementation was a sentinel file with no liveness check: a
/// node killed abruptly left the file behind and could not restart. The public
/// surface is unchanged — [`RuntimeError::Lock`] is still what a caller sees.
#[derive(Debug)]
pub struct FrozenDirLock {
    _inner: ProcessLock,
}

/// How often [`FrozenDirLock::acquire_within`] retries while it waits.
const LOCK_RETRY_EVERY: Duration = Duration::from_millis(50);

impl FrozenDirLock {
    /// Acquire the lock in `dir`, creating it if needed. Never waits.
    pub fn acquire(dir: &Path) -> Result<FrozenDirLock, RuntimeError> {
        FrozenDirLock::acquire_within(dir, Duration::ZERO)
    }

    /// Acquire the lock in `dir`, retrying for up to `wait` before refusing.
    ///
    /// WHY A BOUNDED WAIT EXISTS AT ALL, since [`crate::proc_lock`] is
    /// deliberately non-blocking (G-5).
    ///
    /// This lock is taken by every process that opens the chain, INCLUDING the
    /// read-only ones. `veltris-node status` on a directory with no running
    /// node opens the chain itself, holds this lock for the couple of hundred
    /// milliseconds that takes, and drops it. That is correct — it is a reader
    /// that must not race an appender — but it means a `status` in flight is
    /// indistinguishable, to a node that is *starting*, from a second node.
    /// With a non-blocking acquisition the starting node loses that coin flip
    /// and exits:
    ///
    /// ```text
    ///     error: the chain in this data directory could not be opened
    ///     (LockContention("another frozen node is using ...; stop it first"))
    /// ```
    ///
    /// Measured on 2026-12-01: starting a node while a `status` poll was in
    /// flight killed the node in 1 of 12 attempts, and that failure is the
    /// cause of the NL601-NL606 synchronization flake in the 2026-11-30 and
    /// 2026-12-01 consolidated regressions. See
    /// evidence/70-node-sync-lock-race-reproduced.txt.
    ///
    /// A bounded retry cannot admit a second writer: exclusion is the OS
    /// handle, and waiting only delays the refusal. What it buys is that a
    /// TRANSIENT holder — a reader that is about to drop the lock — no longer
    /// prevents a node from starting, while a genuine second node still gets
    /// the same refusal, with the same message, after `wait`.
    ///
    /// `Duration::ZERO` is one attempt and no sleep, which is what
    /// [`FrozenDirLock::acquire`] does and what every read-only caller uses:
    /// a reader that waited would turn "a node is running here" into a
    /// multi-second pause before saying so.
    pub fn acquire_within(dir: &Path, wait: Duration) -> Result<FrozenDirLock, RuntimeError> {
        FrozenDirLock::acquire_within_typed(dir, wait, true).map_err(|f| match f {
            DirLockFailure::Contention(m)
            | DirLockFailure::Unavailable(m)
            | DirLockFailure::MissingDirectory(m) => RuntimeError::Lock(m),
        })
    }

    /// As [`FrozenDirLock::acquire_within`], keeping WHY it failed.
    ///
    /// WHY THE DISTINCTION HAS TO SURVIVE THIS FUNCTION (Codex Cycle 12: "the
    /// same function maps every chain-lock acquisition error to
    /// `LockContention`, so genuine chain I/O failures can still get contention
    /// messaging"). `proc_lock::LockError` has always separated `Contention`
    /// from `Io`. `acquire_within` flattened both into one string, and
    /// `econ_chain::open_within_with_access` then called that string
    /// contention. So the type that knew the difference was three layers below
    /// the one that reported it, and the difference was destroyed at the first.
    ///
    /// What the operator saw: a read-only filesystem, a permission problem or a
    /// missing parent, reported as "another frozen node is using this
    /// directory; stop it first" -- advice that cannot help, for a condition
    /// that stopping a node will not change. It is the same shape of defect as
    /// cycle 10's LR103, one layer down.
    ///
    /// `create_dir` is false for a caller that must not write: a read-only
    /// command on a directory that does not exist gets
    /// [`DirLockFailure::MissingDirectory`] rather than creating the tree and
    /// then reporting that the chain inside it is missing.
    pub fn acquire_within_typed(
        dir: &Path,
        wait: Duration,
        create_dir: bool,
    ) -> Result<FrozenDirLock, DirLockFailure> {
        if create_dir {
            std::fs::create_dir_all(dir).map_err(|e| {
                DirLockFailure::Unavailable(format!(
                    "{} could not be created or opened: {e}",
                    dir.display()
                ))
            })?;
        } else if !dir.is_dir() {
            // CREATING IT IS A WRITE, and this caller said it may not make one.
            // Found in Cycle 13 while separating the two failures: a read-only
            // `status` on a path that does not exist used to create the whole
            // directory tree here and then refuse because the stores inside it
            // were missing. Codex carved out lock bookkeeping as not chain
            // state; a fabricated data directory is a different thing.
            return Err(DirLockFailure::MissingDirectory(format!(
                "{} does not exist. Creating it is initialisation, which a read-only command \
                 must not do. Run `veltris-node start` to create the chain, or check that \
                 --dir names the directory you meant.",
                dir.display()
            )));
        }
        let path = dir.join(LOCK_FILE);
        // A TEST'S CHANCE TO MAKE THE DIRECTORY DISAPPEAR, in exactly the
        // window the finding is about: after the precheck above and before the
        // acquire below. There is no other way to drive this race
        // deterministically, and a race a test cannot drive is one that comes
        // back.
        #[cfg(test)]
        AFTER_DIR_PRECHECK.with(|h| {
            if let Some(f) = h.borrow_mut().take() {
                f();
            }
        });
        let deadline = Instant::now() + wait;
        loop {
            // NON-CREATING WHEN THE CALLER SAID SO. `ProcessLock::acquire`
            // begins with `create_dir_all`, so the precheck above was advice
            // rather than a constraint: a directory that vanished in between
            // was recreated here, by a read-only command. See
            // `ProcessLock::acquire_in_existing_dir`.
            let attempt = if create_dir {
                ProcessLock::acquire(&path)
            } else {
                ProcessLock::acquire_in_existing_dir(&path)
            };
            match attempt {
                Ok(inner) => return Ok(FrozenDirLock { _inner: inner }),
                // The directory rather than the lock file, because the directory
                // is what the operator passed on the command line.
                Err(LockError::Contention { holder, .. }) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if !left.is_zero() {
                        std::thread::sleep(LOCK_RETRY_EVERY.min(left));
                        continue;
                    }
                    // THE WORDING IS UNCHANGED, deliberately: the lock-race
                    // suite's LR206 and LR209 assert this sentence, and this
                    // is the one condition for which it is true.
                    return Err(DirLockFailure::Contention(match holder {
                        Some(pid) => format!(
                            "another frozen node is using {} (pid {pid}); stop it first",
                            dir.display()
                        ),
                        None => format!(
                            "another frozen node is using {}; stop it first",
                            dir.display()
                        ),
                    }));
                }
                // A DISAPPEARED DIRECTORY IS ITS OWN OUTCOME, not an opaque
                // "unavailable" and certainly not contention. This is the
                // second half of the Cycle 13 finding: having stopped
                // recreating the directory, the failure that replaces the
                // recreation has to say what happened, or a read-only `status`
                // reports that a node is running when the directory simply is
                // not there any more.
                Err(e) if !create_dir && !dir.is_dir() => {
                    return Err(DirLockFailure::MissingDirectory(format!(
                        "{} is not there any more -- it disappeared while this command was \
                         reading it. Nothing was created: a read-only command does not \
                         bring a data directory back. ({e})",
                        dir.display()
                    )));
                }
                Err(e) => {
                    return Err(DirLockFailure::Unavailable(format!(
                        "the lock file for {} could not be opened: {e}",
                        dir.display()
                    )));
                }
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    /// Run once, immediately after the directory precheck in
    /// [`FrozenDirLock::acquire_within_typed`], so a test can remove the
    /// directory inside the window Codex's Cycle 13 finding names.
    pub(crate) static AFTER_DIR_PRECHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Why a data directory's single-writer lock could not be taken.
///
/// THREE OUTCOMES, NOT ONE. See [`FrozenDirLock::acquire_within_typed`] for
/// what was wrong with one.
#[derive(Debug)]
pub enum DirLockFailure {
    /// Another process holds it. The only case for which "stop it first" is
    /// true, and the only one a caller may read as evidence that a node is
    /// running.
    Contention(String),
    /// The lock could not be attempted at all: a read-only filesystem, a
    /// permission problem, a lock file that is not a file. Says nothing about
    /// whether a node is running.
    Unavailable(String),
    /// The directory is not there, and this caller may not create it.
    MissingDirectory(String),
}

// ---------------------------------------------------------------------------
// Runtime
// ---------------------------------------------------------------------------

/// Why a runtime operation failed.
#[derive(Debug)]
pub enum RuntimeError {
    /// Could not acquire the single-writer lock.
    Lock(String),
    /// A persistence load/verify error.
    Store(StoreError),
    /// The genesis could not be constructed.
    Genesis(GenesisError),
    /// The published-genesis verification failed.
    GenesisVerify(GenesisVerifyError),
    /// The ASERT-required target had no canonical encoding (unreachable).
    Unencodable,
    /// A locally-built candidate header was rejected by the frozen pipeline — a
    /// runtime bug, never silently retried.
    CandidateRejected(AppendError),
    /// Persisting an accepted header failed; it is **not** a committed block.
    Persist(StoreError),
}

impl core::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RuntimeError::Lock(m) => write!(f, "lock error: {m}"),
            RuntimeError::Store(e) => write!(f, "store error: {e}"),
            RuntimeError::Genesis(e) => write!(f, "genesis error: {e}"),
            RuntimeError::GenesisVerify(e) => write!(f, "genesis verification: {e}"),
            RuntimeError::Unencodable => write!(f, "ASERT target had no canonical encoding"),
            RuntimeError::CandidateRejected(e) => {
                write!(f, "locally built candidate rejected: {e:?}")
            }
            RuntimeError::Persist(e) => write!(f, "persistence failed (block NOT committed): {e}"),
        }
    }
}

impl std::error::Error for RuntimeError {}

/// The deterministic candidate-timestamp policy:
/// `max(now, parent_timestamp + 1, median_time_past + 1)`. This guarantees the
/// candidate is strictly greater than the MTP (frozen R1) and never rolled
/// backwards to make PoW easier, while advancing by wall time when it can.
pub fn candidate_timestamp(now: u64, parent_timestamp: u64, mtp: u64) -> u64 {
    now.max(parent_timestamp.saturating_add(1))
        .max(mtp.saturating_add(1))
}

/// A record of one locally mined header.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MinedHeader {
    /// Block height.
    pub height: u64,
    /// The nonce that satisfied the target.
    pub nonce: u64,
    /// Header timestamp.
    pub timestamp: u64,
    /// Compact target `nBits` (ASERT-derived).
    pub nbits: u32,
    /// Block identity.
    pub hash: [u8; 32],
    /// Cumulative chain work at this block.
    pub total_work: U256,
    /// Number of nonces tried to find this block.
    pub hashes: u64,
}

/// The outcome of a bounded mining run.
#[derive(Clone, Debug)]
pub struct MineReport {
    /// Headers mined **and persisted**, in order.
    pub mined: Vec<MinedHeader>,
    /// True if the run stopped early on an interruption signal.
    pub interrupted: bool,
    /// Wall-clock duration.
    pub elapsed: Duration,
}

/// A deterministic snapshot of runtime status.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Status {
    /// Network name (`frozen-testnet`).
    pub network: String,
    /// Genesis identity (hex).
    pub genesis_hash: String,
    /// Tip height.
    pub height: u64,
    /// Tip identity (hex).
    pub tip_hash: String,
    /// Cumulative chain work (hex).
    pub total_work: String,
    /// Number of blocks including genesis.
    pub blocks: usize,
    /// Resolved store path.
    pub store_path: String,
}

/// A booted frozen-testnet runtime holding the single-writer lock, the validated
/// chain, and the store path.
#[derive(Debug)]
pub struct FrozenRuntime {
    chain: FrozenChain,
    network_name: String,
    dir: PathBuf,
    store_path: PathBuf,
    // Held for a writer (`open`); `None` for a read-only inspection runtime
    // (`open_readonly`), which never mutates and so needs no single-writer lock.
    _lock: Option<FrozenDirLock>,
}

impl FrozenRuntime {
    /// Open (or create) the runtime for `spec` under `base_dir`. The store lives in
    /// a network-specific subdirectory (`base_dir/<network>/`) that cannot collide
    /// with a legacy data directory. On an existing store, every header is
    /// reloaded and re-validated and its network is checked against `spec`; a
    /// wrong-network or legacy store is rejected. A missing store yields a
    /// genesis-only chain, immediately persisted. Acquires the exclusive
    /// single-writer lock.
    pub fn open(
        spec: GenesisSpec,
        base_dir: &Path,
        network_name: &str,
    ) -> Result<FrozenRuntime, RuntimeError> {
        let dir = base_dir.join(network_name);
        let lock = FrozenDirLock::acquire(&dir)?;
        let store_path = dir.join(STORE_FILE);

        let chain = if store_path.exists() {
            // Reloads + revalidates every header and rejects a wrong-network store.
            frozen_store::load_for(&store_path, &spec).map_err(RuntimeError::Store)?
        } else {
            let c = FrozenChain::new(spec).map_err(RuntimeError::Genesis)?;
            frozen_store::save(&store_path, &c).map_err(RuntimeError::Persist)?;
            c
        };

        Ok(FrozenRuntime {
            chain,
            network_name: network_name.to_string(),
            dir,
            store_path,
            _lock: Some(lock),
        })
    }

    /// Open the runtime **read-only** for inspection (`status`, `verify-store`),
    /// without acquiring the single-writer lock — so it works while another
    /// process is serving/mining the same data directory. It reloads and
    /// re-validates every stored header (rejecting a wrong-network or corrupt
    /// store) but never creates or writes anything; a missing store is an error
    /// (`init` first). Reads observe a complete image because writes are atomic
    /// (temp + rename).
    pub fn open_readonly(
        spec: GenesisSpec,
        base_dir: &Path,
        network_name: &str,
    ) -> Result<FrozenRuntime, RuntimeError> {
        let dir = base_dir.join(network_name);
        let store_path = dir.join(STORE_FILE);
        if !store_path.exists() {
            return Err(RuntimeError::Store(StoreError::Io(format!(
                "no store at {} (run `init` first)",
                store_path.display()
            ))));
        }
        let chain = frozen_store::load_for(&store_path, &spec).map_err(RuntimeError::Store)?;
        Ok(FrozenRuntime {
            chain,
            network_name: network_name.to_string(),
            dir,
            store_path,
            _lock: None,
        })
    }

    /// The resolved data directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The store path.
    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    /// A read-only view of the chain.
    pub fn chain(&self) -> &FrozenChain {
        &self.chain
    }

    /// Mutable access to the validated chain, for the networking layer
    /// ([`crate::frozen_net`]) to drive the frozen header-first sync state
    /// machine. Mutation of the chain still occurs **only** through
    /// [`FrozenChain::append_at`], so every accepted header is validated by the
    /// frozen §17 pipeline — networking never bypasses it. Callers persist any
    /// advance through [`crate::frozen_store::save`].
    pub fn chain_mut(&mut self) -> &mut FrozenChain {
        &mut self.chain
    }

    /// A deterministic status snapshot.
    pub fn status(&self) -> Status {
        Status {
            network: self.network_name.clone(),
            genesis_hash: hex32(&self.chain.genesis_hash()),
            height: self.chain.height(),
            tip_hash: hex32(&self.chain.tip().hash),
            total_work: self.chain.total_work().to_hex(),
            blocks: self.chain.len(),
            store_path: self.store_path.display().to_string(),
        }
    }

    /// Re-verify the store on disk by reloading and re-validating it (independent
    /// of the in-memory chain). Returns the reloaded tip height.
    pub fn verify_store(&self, spec: &GenesisSpec) -> Result<u64, RuntimeError> {
        let reloaded =
            frozen_store::load_for(&self.store_path, spec).map_err(RuntimeError::Store)?;
        Ok(reloaded.height())
    }

    /// Mine up to `blocks` headers, persisting the whole chain after each accepted
    /// block. `now_fn` supplies the current Unix time (captured once per candidate
    /// and used both to build the timestamp and to enforce the frozen future-time
    /// rule). `stop` cancels a nonce search **between nonces**; on interruption no
    /// partial header is written and the store is left at the last accepted image.
    pub fn mine<F: Fn() -> u64>(
        &mut self,
        blocks: usize,
        now_fn: F,
        stop: &AtomicBool,
    ) -> Result<MineReport, RuntimeError> {
        let start = Instant::now();
        let mut mined = Vec::new();
        let mut interrupted = false;

        for _ in 0..blocks {
            if stop.load(Ordering::Relaxed) {
                interrupted = true;
                break;
            }
            // A candidate is built fresh per block with a captured `now`.
            let now = now_fn();
            let parent = self.chain.tip();
            let parent_ts = self
                .chain
                .headers()
                .last()
                .map(|h| h.timestamp)
                .unwrap_or(0);
            let mtp = median_time_past(&self.chain.ancestor_timestamps());
            let timestamp = candidate_timestamp(now, parent_ts, mtp);

            let anchor = self.chain.params().anchor();
            let pow_limit = self.chain.params().pow_limit();
            let target_u = asert_next_target(
                anchor.target,
                anchor.height,
                anchor.time,
                parent.height,
                mtp as i64,
                pow_limit,
            );
            let nbits = encode_compact_target(target_u).ok_or(RuntimeError::Unencodable)?;
            let target =
                decode_compact_target(nbits, pow_limit).map_err(|_| RuntimeError::Unencodable)?;

            let magic = self.chain.params().network_magic();
            let pow_params = *self.chain.pow_params();

            // Grind the nonce. Cancellation between nonces writes nothing.
            let mut nonce = 0u64;
            let mut hashes = 0u64;
            let found: Option<(u64, [u8; 32], [u8; crate::header::HEADER_LEN])> = loop {
                if stop.load(Ordering::Relaxed) {
                    break None;
                }
                let header = CanonicalHeader {
                    height: parent.height + 1,
                    prev_hash: parent.hash,
                    merkle_root: [0u8; 32],
                    timestamp,
                    nbits,
                    nonce,
                };
                let serialized = header.serialize();
                let digest = header_pow_hash(magic, &serialized, &pow_params);
                hashes += 1;
                if hash_meets_target(&digest, target) {
                    break Some((nonce, digest, serialized));
                }
                nonce = nonce.wrapping_add(1);
            };

            let (found_nonce, _digest, serialized) = match found {
                Some(v) => v,
                None => {
                    interrupted = true;
                    break;
                }
            };

            // Acceptance is decided ONLY by the frozen pipeline via append_at (it
            // re-hashes and re-validates PoW/ASERT/MTP/ancestry, recomputes work,
            // and enforces the future-time rule with the same captured `now`). A
            // digest found by the search loop is never accepted on its own.
            let tip = self
                .chain
                .append_at(&serialized, Some(now))
                .map_err(RuntimeError::CandidateRejected)?;

            // Persist the entire chain atomically; report success only after.
            frozen_store::save(&self.store_path, &self.chain).map_err(RuntimeError::Persist)?;

            mined.push(MinedHeader {
                height: tip.height,
                nonce: found_nonce,
                timestamp,
                nbits,
                hash: tip.hash,
                total_work: tip.total_work,
                hashes,
            });
        }

        Ok(MineReport {
            mined,
            interrupted,
            elapsed: start.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::veltrishash::VeltrisHashParams;
    use std::sync::atomic::AtomicU64;

    fn cheap() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }
    const SYN_MAGIC: u32 = 0x5445_5354;
    const SYN_MAGIC_B: u32 = 0x564C_5444;
    const SYN_POW_LIMIT: U256 = U256::pow2(255);
    const SYN_T0: u64 = 1_700_000_000;
    const NOW: u64 = 1_784_900_000;

    fn syn_nbits() -> u32 {
        encode_compact_target(U256::pow2(254)).unwrap()
    }
    fn grind_genesis(magic: u32) -> CanonicalHeader {
        let params = cheap();
        let nbits = syn_nbits();
        let target = decode_compact_target(nbits, SYN_POW_LIMIT).unwrap();
        let mut nonce = 0u64;
        loop {
            let h = CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp: SYN_T0,
                nbits,
                nonce,
            };
            if hash_meets_target(&header_pow_hash(magic, &h.serialize(), &params), target) {
                return h;
            }
            nonce += 1;
        }
    }
    fn syn_spec(magic: u32) -> GenesisSpec {
        GenesisSpec::from_header(grind_genesis(magic), magic, SYN_POW_LIMIT, cheap()).unwrap()
    }
    fn tmp(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "vltr_fruntime_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }
    fn no_stop() -> AtomicBool {
        AtomicBool::new(false)
    }

    // ---- network selection ----

    #[test]
    fn only_frozen_testnet_is_selectable() {
        assert_eq!(
            FrozenNetwork::parse("frozen-testnet"),
            Ok(FrozenNetwork::FrozenTestnet)
        );
        assert_eq!(
            FrozenNetwork::parse("mainnet"),
            Err(NetworkSelectError::MainnetUnavailable)
        );
        assert_eq!(
            FrozenNetwork::parse("frozen-mainnet"),
            Err(NetworkSelectError::MainnetUnavailable)
        );
        assert!(matches!(
            FrozenNetwork::parse("testnet"),
            Err(NetworkSelectError::LegacyRejected(_))
        ));
        assert!(matches!(
            FrozenNetwork::parse("devnet"),
            Err(NetworkSelectError::LegacyRejected(_))
        ));
        assert!(matches!(
            FrozenNetwork::parse("nope"),
            Err(NetworkSelectError::Unknown(_))
        ));
    }

    // ---- published genesis verification ----

    #[test]
    fn published_frozen_testnet_genesis_verifies() {
        let spec = FrozenNetwork::FrozenTestnet.genesis_spec().unwrap();
        let hash = verify_published_testnet_genesis(&spec).expect("published genesis verifies");
        assert_eq!(hex32(&hash), TESTNET_GENESIS_HASH_HEX);
    }

    #[test]
    fn a_tampered_testnet_spec_fails_verification() {
        // A synthetic spec is not the published testnet genesis.
        let spec = syn_spec(TESTNET_MAGIC); // magic ok, but timestamp/nonce/nbits differ
        assert!(verify_published_testnet_genesis(&spec).is_err());
    }

    // ---- boot: create / load / restart ----

    #[test]
    fn first_boot_creates_genesis_only_store() {
        let base = tmp("firstboot");
        let spec = syn_spec(SYN_MAGIC);
        let rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        assert_eq!(rt.chain().height(), 0);
        assert_eq!(rt.chain().len(), 1);
        assert!(rt.store_path().exists());
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn second_boot_loads_the_same_chain() {
        let base = tmp("secondboot");
        let spec = syn_spec(SYN_MAGIC);
        let g = {
            let rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
            rt.chain().genesis_hash()
        };
        let rt2 = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        assert_eq!(rt2.chain().genesis_hash(), g);
        drop(rt2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn wrong_network_store_is_rejected() {
        let base = tmp("wrongnet");
        // Create with network A.
        {
            let rt = FrozenRuntime::open(syn_spec(SYN_MAGIC), &base, "frozen-testnet").unwrap();
            drop(rt);
        }
        // Reopen the SAME dir/subdir with a different-network spec.
        let err = FrozenRuntime::open(syn_spec(SYN_MAGIC_B), &base, "frozen-testnet").unwrap_err();
        assert!(matches!(err, RuntimeError::Store(StoreError::WrongNetwork)));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_data_in_the_store_path_is_rejected() {
        let base = tmp("legacy");
        let dir = base.join("frozen-testnet");
        std::fs::create_dir_all(&dir).unwrap();
        // Put a legacy-looking file where the store belongs (>= header section so
        // it reaches the magic check, with a non-VFCS magic).
        std::fs::write(dir.join(STORE_FILE), vec![0xABu8; 256]).unwrap();
        let err = FrozenRuntime::open(syn_spec(SYN_MAGIC), &base, "frozen-testnet").unwrap_err();
        assert!(matches!(err, RuntimeError::Store(StoreError::BadFileMagic)));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stale_temp_file_is_ignored_on_boot() {
        let base = tmp("staletmp");
        let spec = syn_spec(SYN_MAGIC);
        {
            let rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
            drop(rt);
        }
        // Leave a garbage temp beside the committed store.
        let tmpf = base
            .join("frozen-testnet")
            .join(format!("{STORE_FILE}.tmp"));
        std::fs::write(&tmpf, b"partial garbage").unwrap();
        let rt = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(rt.chain().height(), 0);
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn exclusive_lock_prevents_a_second_runtime() {
        let base = tmp("lock");
        let spec = syn_spec(SYN_MAGIC);
        let rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        let err = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap_err();
        assert!(matches!(err, RuntimeError::Lock(_)));
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Phase 127 M3R / PE-5, at the lock the deployed economic node uses. A
    /// runtime killed rather than stopped left this file behind and could not be
    /// restarted; under a kernel lock the leftover means nothing.
    #[test]
    fn a_lock_file_left_by_a_pre_m3r_release_does_not_block_opening() {
        let base = tmp("legacylock");
        let dir = base.join("frozen-testnet");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(LOCK_FILE), b"424242").unwrap();

        let spec = syn_spec(SYN_MAGIC);
        let rt = FrozenRuntime::open(spec, &base, "frozen-testnet");
        assert!(
            rt.is_ok(),
            "a stale sentinel must not block a start: {:?}",
            rt.err()
        );
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_only_open_works_while_a_writer_holds_the_lock() {
        // An inspector (`status`/`verify-store`) must run against a live node.
        let base = tmp("rolive");
        let spec = syn_spec(SYN_MAGIC);
        let writer = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        // A second *writer* is refused...
        assert!(matches!(
            FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap_err(),
            RuntimeError::Lock(_)
        ));
        // ...but a read-only inspector succeeds and sees the same state.
        let ro = FrozenRuntime::open_readonly(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(ro.chain().genesis_hash(), writer.chain().genesis_hash());
        assert_eq!(ro.chain().height(), writer.chain().height());
        drop(ro);
        drop(writer);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn read_only_open_requires_an_initialized_store() {
        // Inspection never creates a store; a missing one is an error.
        let base = tmp("roempty");
        let spec = syn_spec(SYN_MAGIC);
        assert!(matches!(
            FrozenRuntime::open_readonly(spec, &base, "frozen-testnet").unwrap_err(),
            RuntimeError::Store(_)
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---- mining ----

    #[test]
    fn mines_one_synthetic_header_and_persists_it() {
        let base = tmp("mine1");
        let spec = syn_spec(SYN_MAGIC);
        let mut rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        let stop = no_stop();
        let report = rt.mine(1, || NOW, &stop).unwrap();
        assert_eq!(report.mined.len(), 1);
        assert!(!report.interrupted);
        assert_eq!(rt.chain().height(), 1);
        // Persisted: a fresh boot sees height 1.
        drop(rt);
        let rt2 = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(rt2.chain().height(), 1);
        drop(rt2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn mines_multiple_headers_and_restart_reproduces_tip_and_work() {
        let base = tmp("mineN");
        let spec = syn_spec(SYN_MAGIC);
        let (tip, work) = {
            let mut rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
            let stop = no_stop();
            let report = rt.mine(4, || NOW, &stop).unwrap();
            assert_eq!(report.mined.len(), 4);
            assert_eq!(rt.chain().height(), 4);
            // Strictly increasing work.
            for w in report.mined.windows(2) {
                assert!(w[1].total_work > w[0].total_work);
            }
            (rt.chain().tip().hash, rt.chain().total_work())
        };
        let rt2 = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(rt2.chain().tip().hash, tip);
        assert_eq!(rt2.chain().total_work(), work);
        assert_eq!(rt2.chain().height(), 4);
        drop(rt2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn mined_header_is_byte_identical_through_accept_and_persist() {
        // The central mining invariant (Phase 99d1.5 audit): the header whose
        // nonce satisfies PoW is *exactly* the header accepted by the frozen
        // pipeline and *exactly* the header written to disk — no timestamp/nonce
        // refresh or any other mutation occurs after the winning nonce is found.
        let base = tmp("byteid");
        let spec = syn_spec(SYN_MAGIC);
        let mut rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        let genesis_hash = rt.chain().genesis_hash(); // parent of block 1

        let stop = no_stop();
        let report = rt.mine(1, || NOW, &stop).unwrap();
        assert_eq!(report.mined.len(), 1);
        let m = report.mined[0];

        // Reconstruct the exact header the miner reports it mined, from the
        // reported fields alone.
        let mined_header = CanonicalHeader {
            height: m.height,
            prev_hash: genesis_hash,
            merkle_root: [0u8; 32],
            timestamp: m.timestamp,
            nbits: m.nbits,
            nonce: m.nonce,
        };
        let serialized = mined_header.serialize();

        // (a) The reported nonce is a genuine PoW solution: hashing the reported
        //     header yields the reported identity and meets the reported target.
        let digest = header_pow_hash(SYN_MAGIC, &serialized, &cheap());
        assert_eq!(
            digest, m.hash,
            "reported hash == hash of the reported header"
        );
        let target = decode_compact_target(m.nbits, SYN_POW_LIMIT).unwrap();
        assert!(
            hash_meets_target(&digest, target),
            "the reported nonce actually satisfies the target"
        );

        // (b) The in-memory tip header is byte-identical (append_at did not mutate).
        assert_eq!(rt.chain().headers().last().unwrap().serialize(), serialized);
        assert_eq!(rt.chain().tip().hash, m.hash);

        // (c) After a real reload from disk, the persisted tip header is still
        //     byte-identical — nothing was refreshed on the persist path.
        drop(rt);
        let rt2 = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(
            rt2.chain().headers().last().unwrap().serialize(),
            serialized
        );
        assert_eq!(rt2.chain().tip().hash, m.hash);
        assert_eq!(rt2.chain().height(), 1);

        drop(rt2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn timestamp_policy_is_deterministic() {
        // now dominates.
        assert_eq!(candidate_timestamp(1000, 500, 400), 1000);
        // parent+1 dominates when now is behind.
        assert_eq!(candidate_timestamp(100, 500, 400), 501);
        // mtp+1 dominates.
        assert_eq!(candidate_timestamp(100, 200, 999), 1000);
    }

    #[test]
    fn interruption_leaves_the_store_unchanged() {
        let base = tmp("interrupt");
        let spec = syn_spec(SYN_MAGIC);
        let mut rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        // Pre-set stop: mining does no work and writes nothing.
        let stop = AtomicBool::new(true);
        let report = rt.mine(3, || NOW, &stop).unwrap();
        assert!(report.interrupted);
        assert_eq!(report.mined.len(), 0);
        assert_eq!(rt.chain().height(), 0);
        drop(rt);
        // Store still genesis-only.
        let rt2 = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(rt2.chain().height(), 0);
        drop(rt2);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn status_fields_are_deterministic() {
        let base = tmp("status");
        let spec = syn_spec(SYN_MAGIC);
        let rt = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        let s1 = rt.status();
        let s2 = rt.status();
        assert_eq!(s1, s2);
        assert_eq!(s1.network, "frozen-testnet");
        assert_eq!(s1.height, 0);
        assert_eq!(s1.blocks, 1);
        assert_eq!(s1.genesis_hash, s1.tip_hash);
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn verify_store_reloads_and_revalidates() {
        let base = tmp("verify");
        let spec = syn_spec(SYN_MAGIC);
        let mut rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        let stop = no_stop();
        rt.mine(2, || NOW, &stop).unwrap();
        assert_eq!(rt.verify_store(&spec).unwrap(), 2);
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_invalid_locally_built_header_is_rejected_by_the_chain() {
        // Directly append a bogus child (wrong prev) to the runtime's chain proves
        // the frozen pipeline — not the miner's search — is the acceptance gate.
        let base = tmp("badheader");
        let spec = syn_spec(SYN_MAGIC);
        let rt = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        let bogus = CanonicalHeader {
            height: 1,
            prev_hash: [0x99u8; 32], // not the genesis hash
            merkle_root: [0u8; 32],
            timestamp: NOW,
            nbits: syn_nbits(),
            nonce: 0,
        };
        // Access the chain mutably via a fresh open is not possible; use a cloned
        // chain to demonstrate rejection through the same append path.
        let mut chain = rt.chain().clone();
        assert!(chain.append(&bogus.serialize()).is_err());
        drop(rt);
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---- expensive real-mining integration (excluded from the routine battery) ----

    #[test]
    #[ignore = "mines a real 16 MiB frozen-testnet child (~minutes); run explicitly"]
    fn real_frozen_testnet_child_mines_and_persists() {
        let base = tmp("realmine");
        let spec = FrozenNetwork::FrozenTestnet.genesis_spec().unwrap();
        verify_published_testnet_genesis(&spec).unwrap();
        let mut rt = FrozenRuntime::open(spec.clone(), &base, "frozen-testnet").unwrap();
        assert_eq!(hex32(&rt.chain().genesis_hash()), TESTNET_GENESIS_HASH_HEX);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let stop = no_stop();
        let report = rt.mine(1, || now, &stop).unwrap();
        assert_eq!(report.mined.len(), 1);
        assert_eq!(rt.chain().height(), 1);
        let tip = rt.chain().tip().hash;
        let work = rt.chain().total_work();
        drop(rt);
        let rt2 = FrozenRuntime::open(spec, &base, "frozen-testnet").unwrap();
        assert_eq!(rt2.chain().tip().hash, tip);
        assert_eq!(rt2.chain().total_work(), work);
        assert_eq!(rt2.chain().height(), 1);
        drop(rt2);
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---- the bounded lock wait (NL6xx lock race) ----

    /// The default is unchanged: one attempt, no sleep, immediate refusal.
    /// If this ever starts waiting, every read-only verb pauses before it can
    /// say "a node is running here".
    #[test]
    fn acquire_does_not_wait() {
        let d = tmp("lockzero");
        let held = FrozenDirLock::acquire(&d).unwrap();
        let t0 = Instant::now();
        let err = FrozenDirLock::acquire(&d).unwrap_err();
        let took = t0.elapsed();
        assert!(matches!(err, RuntimeError::Lock(_)));
        assert!(
            took < Duration::from_millis(250),
            "acquire waited {took:?}; it must not wait at all"
        );
        drop(held);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A bounded wait still REFUSES when the holder never goes away, with the
    /// same error, after about the budget. A wait that turned into a hang
    /// would be worse than the race it fixes.
    #[test]
    fn acquire_within_refuses_a_holder_that_stays() {
        let d = tmp("lockstays");
        let held = FrozenDirLock::acquire(&d).unwrap();
        let t0 = Instant::now();
        let err = FrozenDirLock::acquire_within(&d, Duration::from_millis(400)).unwrap_err();
        let took = t0.elapsed();
        match err {
            RuntimeError::Lock(m) => assert!(
                m.contains("another frozen node is using"),
                "the refusal must still name the holder: {m}"
            ),
            other => panic!("expected a lock error, got {other:?}"),
        }
        assert!(
            took >= Duration::from_millis(350),
            "it refused after {took:?}, so it did not wait the budget"
        );
        assert!(
            took < Duration::from_secs(5),
            "it waited {took:?}, far beyond the budget"
        );
        drop(held);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// THE FIX, as a property rather than a timing coincidence: a holder that
    /// releases the lock part-way through the budget is waited out, and the
    /// acquisition succeeds. This is the reader-in-flight case that killed a
    /// starting node in the 2026-11-30 and 2026-12-01 regressions.
    #[test]
    fn acquire_within_waits_out_a_transient_holder() {
        let d = tmp("locktransient");
        let held = FrozenDirLock::acquire(&d).unwrap();
        let dir = d.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
            dir
        });
        let t0 = Instant::now();
        let got = FrozenDirLock::acquire_within(&d, Duration::from_secs(5));
        let took = t0.elapsed();
        let _ = releaser.join();
        assert!(
            got.is_ok(),
            "a holder that let go after 300 ms should have been waited out, in {took:?}"
        );
        assert!(
            took >= Duration::from_millis(250),
            "it should have waited for the holder, not got it at once ({took:?})"
        );
        drop(got);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// And it does not wait when there is nothing to wait for.
    #[test]
    fn acquire_within_is_immediate_on_a_free_lock() {
        let d = tmp("lockfree");
        let t0 = Instant::now();
        let got = FrozenDirLock::acquire_within(&d, Duration::from_secs(5)).unwrap();
        assert!(
            t0.elapsed() < Duration::from_millis(250),
            "a free lock must be taken at once"
        );
        drop(got);
        let _ = std::fs::remove_dir_all(&d);
    }
}
