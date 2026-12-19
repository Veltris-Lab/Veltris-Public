//! Restart-safe accounting persistence (Phase 118).
//!
//! Pool accounting is **not** chain state, so it lives in its own file, separate
//! from the chain store, the body store, the wallet, and the explorer index. It
//! still follows the same discipline those stores use — magic, explicit version,
//! network and chain identity, canonical ordering, a trailing BLAKE3 verified
//! *before* any field is interpreted, an atomic temp + `fsync` + rename write, and
//! a directory lock — so a crash can never leave a half-written ledger that is
//! silently believed.
//!
//! ```text
//! magic     [4]   "VPAC"
//! version   u32   = 1
//! network   u8    0 mainnet | 1 testnet | 2 devnet
//! reserved  [3]   zero
//! chain_id  u32
//! genesis   [32]
//! started   u64
//! totals    submissions ‖ accepted ‖ rejected ‖ stale ‖ duplicate
//!           ‖ blocks_found ‖ blocks_rejected ‖ work[32]
//! workers   u32 count, then per worker (ascending by name):
//!           name ‖ accepted ‖ rejected ‖ by_reason[20] ‖ stale ‖ duplicate
//!           ‖ blocks_found ‖ work[32] ‖ last_share ‖ first_seen ‖ sessions
//! blocks    u32 count, then per solution:
//!           height ‖ hash[32] ‖ worker ‖ job_id ‖ nonce ‖ found_at ‖ accepted
//! digest    [32]  BLAKE3("Veltris/pool-accounting/1" ‖ everything above)
//! ```
//!
//! # What is deliberately absent
//!
//! **No credential, no token key, no key material of any kind.** Authentication
//! is configuration, not accounting, and it never reaches this file. Live
//! sessions are absent too: a session is a socket, and a socket does not survive
//! a restart, so nothing is ever restored as "connected". Jobs are absent by the
//! same argument — after a restart every previously issued job id is unknown, so
//! an old share cannot be replayed into a second credit.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::econ_address::AddressNetwork;
use crate::proc_lock::{LockError, ProcessLock};
use crate::u256::U256;

use super::accounting::{Accounting, BlockSolution, PoolTotals, WorkerStats};
use super::errors::{CorruptReason, PoolError, REJECT_REASON_COUNT};
use super::{Pool, PoolLimits};

/// File magic.
pub const STORE_MAGIC: [u8; 4] = *b"VPAC";
/// The format version this build writes and accepts.
pub const STORE_VERSION: u32 = 1;
/// Domain tag for the trailing digest and for [`commitment`].
const TAG_STORE: &[u8] = b"Veltris/pool-accounting/1";
/// Maximum accepted accounting file size.
pub const MAX_STORE_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum records either list may declare (an allocation guard).
pub const MAX_RECORDS: u32 = 1_000_000;
/// Maximum stored worker-name length.
pub const MAX_NAME_BYTES: usize = 64;
/// Suffix of the lock file guarding an accounting file.
pub const LOCK_SUFFIX: &str = ".lock";

/// The identity an accounting file is bound to. A file from another network or
/// another chain is refused rather than merged.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StoreIdentity {
    /// The address network the pool serves.
    pub network: AddressNetwork,
    /// The sighash chain id.
    pub chain_id: u32,
    /// The genesis identity of the chain being mined.
    pub genesis: [u8; 32],
}

// ---------------------------------------------------------------------------
// Reader
// ---------------------------------------------------------------------------

/// A bounds-checked cursor. Every accessor returns a typed error rather than
/// panicking, so a truncated or hostile file can never take the process down.
pub struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `bytes`.
    pub fn new(bytes: &'a [u8]) -> Reader<'a> {
        Reader { bytes, offset: 0 }
    }
    /// Whether every byte has been consumed.
    pub fn done(&self) -> bool {
        self.offset == self.bytes.len()
    }
    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], PoolError> {
        if n > self.bytes.len() - self.offset {
            return Err(PoolError::AccountingCorruption(CorruptReason::Truncated {
                needed: self.offset + n,
                available: self.bytes.len(),
            }));
        }
        let s = &self.bytes[self.offset..self.offset + n];
        self.offset += n;
        Ok(s)
    }

    /// One byte.
    pub fn u8(&mut self) -> Result<u8, PoolError> {
        Ok(self.take(1)?[0])
    }
    /// A boolean (`0` or `1`; anything else is corruption).
    pub fn bool(&mut self) -> Result<bool, PoolError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(PoolError::AccountingCorruption(CorruptReason::BadField {
                field: "bool",
            })),
        }
    }
    /// A little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, PoolError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    /// A little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, PoolError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    /// A 32-byte value.
    pub fn hash(&mut self) -> Result<[u8; 32], PoolError> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    /// A length-prefixed worker name.
    pub fn name(&mut self) -> Result<String, PoolError> {
        let n = u16::from_le_bytes(self.take(2)?.try_into().unwrap()) as usize;
        if n > MAX_NAME_BYTES {
            return Err(PoolError::AccountingCorruption(CorruptReason::BadField {
                field: "worker name length",
            }));
        }
        let raw = self.take(n)?;
        core::str::from_utf8(raw)
            .map(|s| s.to_string())
            .map_err(|_| {
                PoolError::AccountingCorruption(CorruptReason::BadField {
                    field: "worker name",
                })
            })
    }
    /// A declared record count, bounded before it can drive an allocation.
    pub fn count(&mut self, field: &'static str) -> Result<u32, PoolError> {
        let n = self.u32()?;
        if n > MAX_RECORDS {
            return Err(PoolError::AccountingCorruption(CorruptReason::BadField {
                field,
            }));
        }
        Ok(n)
    }
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

fn put_name(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(MAX_NAME_BYTES);
    out.extend_from_slice(&(n as u16).to_le_bytes());
    out.extend_from_slice(&b[..n]);
}

/// The canonical byte form of an accounting file, without the trailing digest.
pub fn encode_payload(identity: &StoreIdentity, acc: &Accounting) -> Vec<u8> {
    let (workers, totals, blocks) = acc.parts();
    let mut out = Vec::with_capacity(256 + workers.len() * 256);
    out.extend_from_slice(&STORE_MAGIC);
    out.extend_from_slice(&STORE_VERSION.to_le_bytes());
    out.push(identity.network.to_byte());
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&identity.chain_id.to_le_bytes());
    out.extend_from_slice(&identity.genesis);
    out.extend_from_slice(&acc.started_at().to_le_bytes());

    out.extend_from_slice(&totals.submissions.to_le_bytes());
    out.extend_from_slice(&totals.accepted.to_le_bytes());
    out.extend_from_slice(&totals.rejected.to_le_bytes());
    out.extend_from_slice(&totals.stale.to_le_bytes());
    out.extend_from_slice(&totals.duplicate.to_le_bytes());
    out.extend_from_slice(&totals.blocks_found.to_le_bytes());
    out.extend_from_slice(&totals.blocks_rejected.to_le_bytes());
    out.extend_from_slice(&totals.work.to_be_bytes());

    out.extend_from_slice(&(workers.len() as u32).to_le_bytes());
    for w in workers.values() {
        put_name(&mut out, &w.worker);
        out.extend_from_slice(&w.accepted.to_le_bytes());
        out.extend_from_slice(&w.rejected.to_le_bytes());
        for c in &w.by_reason {
            out.extend_from_slice(&c.to_le_bytes());
        }
        out.extend_from_slice(&w.stale.to_le_bytes());
        out.extend_from_slice(&w.duplicate.to_le_bytes());
        out.extend_from_slice(&w.blocks_found.to_le_bytes());
        out.extend_from_slice(&w.work.to_be_bytes());
        out.extend_from_slice(&w.last_share_time.to_le_bytes());
        out.extend_from_slice(&w.first_seen.to_le_bytes());
        out.extend_from_slice(&w.sessions.to_le_bytes());
    }

    out.extend_from_slice(&(blocks.len() as u32).to_le_bytes());
    for b in blocks {
        out.extend_from_slice(&b.height.to_le_bytes());
        out.extend_from_slice(&b.hash);
        put_name(&mut out, &b.worker);
        out.extend_from_slice(&b.job_id.to_le_bytes());
        out.extend_from_slice(&b.nonce.to_le_bytes());
        out.extend_from_slice(&b.found_at.to_le_bytes());
        out.push(u8::from(b.accepted));
    }
    out
}

/// The full file image: payload plus its digest.
pub fn encode(identity: &StoreIdentity, acc: &Accounting) -> Vec<u8> {
    let mut out = encode_payload(identity, acc);
    let d = digest_of(&out);
    out.extend_from_slice(&d);
    out
}

/// A BLAKE3 fingerprint of the whole ledger. Two pools that saw the same
/// submissions produce the same commitment.
pub fn commitment(identity: &StoreIdentity, acc: &Accounting) -> [u8; 32] {
    digest_of(&encode_payload(identity, acc))
}

fn digest_of(payload: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(TAG_STORE);
    h.update(payload);
    *h.finalize().as_bytes()
}

/// The smallest possible file (empty ledger, no records).
const MIN_LEN: usize = 4 + 4 + 4 + 4 + 32 + 8 + 7 * 8 + 32 + 4 + 4 + 32;

/// Parse a file image, verifying magic, version, and integrity **before** any
/// field is interpreted.
pub fn decode(bytes: &[u8], limits: &PoolLimits) -> Result<(StoreIdentity, Accounting), PoolError> {
    if bytes.len() < MIN_LEN {
        return Err(PoolError::AccountingCorruption(CorruptReason::Truncated {
            needed: MIN_LEN,
            available: bytes.len(),
        }));
    }
    if bytes[0..4] != STORE_MAGIC {
        return Err(PoolError::AccountingCorruption(CorruptReason::BadMagic));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != STORE_VERSION {
        return Err(PoolError::UnsupportedStoreVersion {
            got: version,
            expected: STORE_VERSION,
        });
    }
    let split = bytes.len() - 32;
    if digest_of(&bytes[..split]) != bytes[split..] {
        return Err(PoolError::AccountingCorruption(CorruptReason::Integrity));
    }

    let mut r = Reader::new(&bytes[..split]);
    let _magic = r.take(4)?;
    let _version = r.u32()?;
    let network = AddressNetwork::from_byte(r.u8()?).ok_or(PoolError::AccountingCorruption(
        CorruptReason::BadField { field: "network" },
    ))?;
    let reserved = r.take(3)?;
    if reserved != [0u8; 3] {
        return Err(PoolError::AccountingCorruption(CorruptReason::BadField {
            field: "reserved",
        }));
    }
    let chain_id = r.u32()?;
    let genesis = r.hash()?;
    let started_at = r.u64()?;

    let totals = PoolTotals {
        submissions: r.u64()?,
        accepted: r.u64()?,
        rejected: r.u64()?,
        stale: r.u64()?,
        duplicate: r.u64()?,
        blocks_found: r.u64()?,
        blocks_rejected: r.u64()?,
        work: U256::from_be_bytes(r.hash()?),
    };

    let worker_count = r.count("worker count")?;
    let mut workers: BTreeMap<String, WorkerStats> = BTreeMap::new();
    for _ in 0..worker_count {
        let worker = r.name()?;
        let accepted = r.u64()?;
        let rejected = r.u64()?;
        let mut by_reason = [0u64; REJECT_REASON_COUNT];
        for slot in by_reason.iter_mut() {
            *slot = r.u64()?;
        }
        let stats = WorkerStats {
            worker: worker.clone(),
            accepted,
            rejected,
            by_reason,
            stale: r.u64()?,
            duplicate: r.u64()?,
            blocks_found: r.u64()?,
            work: U256::from_be_bytes(r.hash()?),
            last_share_time: r.u64()?,
            first_seen: r.u64()?,
            sessions: r.u64()?,
        };
        workers.insert(worker, stats);
    }

    let block_count = r.count("block count")?;
    let mut blocks = Vec::with_capacity(block_count.min(4096) as usize);
    for _ in 0..block_count {
        blocks.push(BlockSolution {
            height: r.u64()?,
            hash: r.hash()?,
            worker: r.name()?,
            job_id: r.u64()?,
            nonce: r.u64()?,
            found_at: r.u64()?,
            accepted: r.bool()?,
        });
    }

    if !r.done() {
        return Err(PoolError::AccountingCorruption(
            CorruptReason::TrailingBytes {
                count: r.remaining(),
            },
        ));
    }

    Ok((
        StoreIdentity {
            network,
            chain_id,
            genesis,
        },
        Accounting::from_parts(
            workers,
            totals,
            blocks,
            started_at,
            limits.max_workers,
            limits.max_block_records,
        ),
    ))
}

// ---------------------------------------------------------------------------
// Directory lock
// ---------------------------------------------------------------------------

/// An exclusive lock over one accounting file, so two pools cannot interleave
/// writes into the same ledger. The same mechanism the wallet store uses —
/// see [`crate::proc_lock`].
pub struct StoreLock {
    _inner: ProcessLock,
}

impl StoreLock {
    /// Acquire the lock for `store_path`.
    pub fn acquire(store_path: &Path) -> Result<StoreLock, PoolError> {
        let mut name = store_path.as_os_str().to_os_string();
        name.push(LOCK_SUFFIX);
        let path = PathBuf::from(name);

        match ProcessLock::acquire(&path) {
            Ok(inner) => Ok(StoreLock { _inner: inner }),
            // `PoolError` carries no detail for either case, and did not before.
            Err(LockError::Contention { .. }) => Err(PoolError::LockContention),
            Err(LockError::Io(_)) => Err(PoolError::Io("open lock file")),
        }
    }
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// Write the ledger to `path` atomically (temp + `fsync` + rename + directory
/// `fsync`). Errors never carry the path.
pub fn save(path: &Path, identity: &StoreIdentity, acc: &Accounting) -> Result<(), PoolError> {
    let bytes = encode(identity, acc);
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|_| PoolError::Io("create directory"))?;
        }
    }
    {
        let mut f = File::create(&tmp).map_err(|_| PoolError::Io("create accounting file"))?;
        f.write_all(&bytes)
            .map_err(|_| PoolError::Io("write accounting file"))?;
        f.sync_all()
            .map_err(|_| PoolError::Io("sync accounting file"))?;
    }
    std::fs::rename(&tmp, path).map_err(|_| PoolError::Io("rename accounting file"))?;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = File::open(dir).and_then(|f| f.sync_all());
        }
    }
    Ok(())
}

/// Read the ledger at `path`.
pub fn load(path: &Path, limits: &PoolLimits) -> Result<(StoreIdentity, Accounting), PoolError> {
    let meta = std::fs::metadata(path).map_err(|_| PoolError::Io("stat accounting file"))?;
    if meta.len() > MAX_STORE_BYTES {
        return Err(PoolError::AccountingCorruption(CorruptReason::BadField {
            field: "file size",
        }));
    }
    let bytes = std::fs::read(path).map_err(|_| PoolError::Io("read accounting file"))?;
    decode(&bytes, limits)
}

/// Read the ledger at `path`, requiring it to belong to `expected`.
pub fn load_for(
    path: &Path,
    expected: &StoreIdentity,
    limits: &PoolLimits,
) -> Result<Accounting, PoolError> {
    let (identity, acc) = load(path, limits)?;
    if identity.network != expected.network {
        return Err(PoolError::WrongNetwork {
            expected: expected.network.name(),
            got: identity.network.name(),
        });
    }
    if identity.chain_id != expected.chain_id || identity.genesis != expected.genesis {
        return Err(PoolError::WrongNetwork {
            expected: expected.network.name(),
            got: "another chain",
        });
    }
    Ok(acc)
}

/// Delete a stored ledger. Missing is success: the goal is "no ledger on disk".
pub fn delete(path: &Path) -> Result<(), PoolError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(PoolError::Io("delete accounting file")),
    }
}

// ---------------------------------------------------------------------------
// Pool integration
// ---------------------------------------------------------------------------

impl Pool {
    /// The identity this pool's accounting belongs to.
    pub fn store_identity(&self) -> StoreIdentity {
        StoreIdentity {
            network: self.config.network,
            chain_id: self.config.chain_id,
            genesis: self.node.chain.genesis_hash(),
        }
    }

    /// Persist the accounting ledger.
    pub fn save_accounting(&self, path: &Path) -> Result<(), PoolError> {
        save(path, &self.store_identity(), &self.accounting)
    }

    /// Restore the accounting ledger, requiring it to belong to this chain.
    ///
    /// Only totals are restored. Sessions come back disconnected, the job table
    /// starts empty, and every previously issued job id is therefore unknown — so
    /// no share submitted before the restart can be credited twice.
    pub fn load_accounting(&mut self, path: &Path) -> Result<(), PoolError> {
        let identity = self.store_identity();
        let acc = load_for(path, &identity, &self.config.limits)?;
        self.accounting = acc;
        Ok(())
    }

    /// A BLAKE3 commitment to this pool's accounting.
    pub fn accounting_commitment(&self) -> [u8; 32] {
        commitment(&self.store_identity(), &self.accounting)
    }
}
