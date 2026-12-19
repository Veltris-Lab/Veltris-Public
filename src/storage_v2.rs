//! storage_v2: append-only, crash-safe block storage (Phase 56, hardened Phase 57).
//!
//! An append-only `blocks.dat` log is the ONLY authoritative store. Everything
//! else — the `blocks.idx` locator and the `metadata.json` tip pointer — is a
//! rebuildable cache/hint derived from `blocks.dat`. Block payloads are the
//! EXISTING `serde_json` block bytes, so nothing about consensus, the block
//! hash, or wire serialization changes — this is a new container around the
//! same bytes.
//!
//! Authority model (Phase 57): the active tip is chosen by deterministic
//! fork-choice over the branches present in `blocks.dat`, then validated by the
//! caller ([`crate::chain`]) through the full consensus path. `metadata.json`
//! is only a hint: if it is missing, corrupt, or disagrees with fork-choice it
//! is rebuilt, never trusted blindly. Losing `metadata.json` can therefore
//! never destroy or misrepresent a chain that still lives in `blocks.dat`.
//!
//! Storage v2 is the node's default storage format. Storage v1 (`chain.json`)
//! remains explicitly selectable (`--storage-format v1`) for compatibility and
//! migration.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::network::{Network, PROTOCOL_VERSION};
use crate::proc_lock::{LockError, ProcessLock};
use crate::types::{Block, block_work};

/// On-disk storage format version (distinct from the P2P protocol version).
pub const STORAGE_FORMAT_VERSION: u16 = 2;

/// Record magic: ASCII "VBLK".
pub const RECORD_MAGIC: [u8; 4] = *b"VBLK";

/// Hard cap on one framed record; a larger `payload_length` is treated as
/// corruption. 32 MiB comfortably exceeds any legitimate block.
pub const MAX_RECORD_BYTES: usize = 32 * 1024 * 1024;

/// Fixed record header size in bytes (before the payload).
/// magic(4)+ver(2)+type(1)+flags(1)+seq(8)+height(8)+hash(32)+prev(32)+len(4).
const HEADER_LEN: usize = 92;

pub const BLOCKS_DAT: &str = "blocks.dat";
pub const BLOCKS_IDX: &str = "blocks.idx";
pub const CHAINSTATE_DAT: &str = "chainstate.dat";
pub const METADATA_JSON: &str = "metadata.json";
pub const LOCK_FILE: &str = ".lock";

// ---------------- errors ----------------

#[derive(Debug)]
pub enum StorageError {
    Io(std::io::Error),
    /// Committed (interior) data failed an integrity check — fail clearly.
    Corrupt(String),
    /// The store is intact, but it cannot represent this object — a capability
    /// limit, not damage. Distinct from [`StorageError::Corrupt`] because the
    /// operator response is completely different: nothing needs repairing.
    Unsupported(String),
    /// The stored network identity does not match the running network.
    WrongNetwork {
        expected: String,
        found: String,
    },
    /// The directory holds a different storage format than expected.
    WrongFormat(String),
    /// Another process holds the single-writer lock on this data directory.
    Locked(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::Io(e) => write!(f, "storage I/O error: {e}"),
            StorageError::Corrupt(m) => write!(f, "storage corruption: {m}"),
            StorageError::Unsupported(m) => write!(f, "storage cannot store this object: {m}"),
            StorageError::WrongNetwork { expected, found } => write!(
                f,
                "storage belongs to network '{found}', expected '{expected}'"
            ),
            StorageError::WrongFormat(m) => write!(f, "storage format mismatch: {m}"),
            StorageError::Locked(m) => write!(f, "data directory is locked: {m}"),
        }
    }
}
impl std::error::Error for StorageError {}

/// Refuse the legacy [`Network::Mainnet`] before any filesystem access.
///
/// The legacy mainnet definition still carries stale SHA-256 proof-of-work and
/// genesis values, and it is not launchable in this build. Mainnet will run on
/// the frozen economic consensus path (`veltris-node`, network
/// `veltris-mainnet`), never on this storage. Every entry point that could
/// create, open, or mutate a data directory calls this first, so a mainnet
/// request fails closed and leaves the directory exactly as it was.
pub(crate) fn refuse_legacy_mainnet(network: Network) -> Result<()> {
    if network == Network::Mainnet {
        return Err(StorageError::Unsupported(
            "legacy mainnet storage is not supported or launchable in this build; the \
             legacy mainnet genesis is not the mainnet consensus. Mainnet will use the \
             frozen economic consensus path (veltris-node, network `veltris-mainnet`)"
                .into(),
        ));
    }
    Ok(())
}
impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        StorageError::Io(e)
    }
}

type Result<T> = std::result::Result<T, StorageError>;

// ---------------- CRC-32C (Castagnoli), software table ----------------

fn crc32c(data: &[u8]) -> u32 {
    // Table built once. Castagnoli polynomial 0x1EDC6F41, reflected 0x82F63B78.
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        let mut i = 0usize;
        while i < 256 {
            let mut crc = i as u32;
            let mut j = 0;
            while j < 8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0x82F6_3B78
                } else {
                    crc >> 1
                };
                j += 1;
            }
            t[i] = crc;
            i += 1;
        }
        t
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = (crc >> 8) ^ table[((crc ^ b as u32) & 0xFF) as usize];
    }
    crc ^ 0xFFFF_FFFF
}

// ---------------- metadata ----------------

#[derive(Debug, Clone, Serialize, Deserialize)]
struct NetworkIdent {
    chain_id: String,
    network_magic: u32,
    genesis_hash: String,
    protocol_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TipRecord {
    height: u64,
    hash: String,
    cumulative_work: String, // u128 as decimal string
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Metadata {
    storage_format_version: u16,
    network: NetworkIdent,
    tip: TipRecord,
    highest_sequence: u64,
    /// Bytes of `blocks.dat` already verified by a prior clean run; recovery may
    /// scan only from here forward.
    blocks_dat_verified_len: u64,
    written_unix: u64,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn ident_for(network: Network) -> NetworkIdent {
    let g = Block::genesis_for(network);
    NetworkIdent {
        chain_id: network.chain_id().to_string(),
        network_magic: network.network_magic(),
        genesis_hash: g.hash,
        protocol_version: PROTOCOL_VERSION,
    }
}

// ---------------- record framing ----------------

fn hash_to_bytes(hex: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    if let Ok(b) = hex::decode(hex) {
        if b.len() == 32 {
            out.copy_from_slice(&b);
        }
    }
    out
}

/// A framed block record ready to append. Returns the bytes.
fn frame_record(seq: u64, block: &Block) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(block)
        .map_err(|e| StorageError::Corrupt(format!("serialize block: {e}")))?;
    // A block larger than the record cap is not corruption: the store is
    // intact and the input is well-formed, this backend simply cannot hold an
    // object that big. Reported as `Unsupported` so an operator is not sent
    // down the storage-repair runbook for what is a capability limit.
    if payload.len() > MAX_RECORD_BYTES {
        return Err(StorageError::Unsupported(format!(
            "block {} at height {} serializes to {} bytes, over the {}-byte \
             storage v2 record cap (MAX_RECORD_BYTES)",
            &block.hash[..8.min(block.hash.len())],
            block.height,
            payload.len(),
            MAX_RECORD_BYTES
        )));
    }
    let mut buf = Vec::with_capacity(HEADER_LEN + payload.len() + 8);
    buf.extend_from_slice(&RECORD_MAGIC);
    buf.extend_from_slice(&STORAGE_FORMAT_VERSION.to_le_bytes());
    buf.push(0u8); // record_type = block
    buf.push(0u8); // flags
    buf.extend_from_slice(&seq.to_le_bytes());
    buf.extend_from_slice(&block.height.to_le_bytes());
    buf.extend_from_slice(&hash_to_bytes(&block.hash));
    buf.extend_from_slice(&hash_to_bytes(&block.prev_hash));
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    debug_assert_eq!(buf.len(), HEADER_LEN);
    buf.extend_from_slice(&payload);
    let payload_crc = crc32c(&payload);
    buf.extend_from_slice(&payload_crc.to_le_bytes());
    let record_crc = crc32c(&buf); // over header + payload + payload_crc
    buf.extend_from_slice(&record_crc.to_le_bytes());
    Ok(buf)
}

/// A parsed record and how many bytes it consumed.
struct ParsedRecord {
    height: u64,
    hash: String,
    prev_hash: String,
    block: Block,
    total_len: usize,
}

/// Try to parse one record at the start of `buf`. Returns:
/// - Ok(Some(rec)) on a complete, checksum-valid record;
/// - Ok(None) when `buf` is too short to hold a complete record (a torn tail);
/// - Err(Corrupt) when the framing is present but invalid (bad magic/len/CRC).
fn parse_record(buf: &[u8]) -> Result<Option<ParsedRecord>> {
    if buf.len() < HEADER_LEN + 8 {
        return Ok(None); // not enough for header + crcs yet
    }
    if buf[0..4] != RECORD_MAGIC {
        return Err(StorageError::Corrupt("bad record magic".into()));
    }
    let ver = u16::from_le_bytes([buf[4], buf[5]]);
    if ver != STORAGE_FORMAT_VERSION {
        return Err(StorageError::Corrupt(format!(
            "unsupported record version {ver}"
        )));
    }
    let payload_len = u32::from_le_bytes([buf[88], buf[89], buf[90], buf[91]]) as usize;
    if payload_len > MAX_RECORD_BYTES {
        return Err(StorageError::Corrupt("record length exceeds cap".into()));
    }
    let total = HEADER_LEN + payload_len + 8;
    if buf.len() < total {
        return Ok(None); // partial trailing record
    }
    let payload = &buf[HEADER_LEN..HEADER_LEN + payload_len];
    let payload_crc = u32::from_le_bytes(
        buf[HEADER_LEN + payload_len..HEADER_LEN + payload_len + 4]
            .try_into()
            .unwrap(),
    );
    if crc32c(payload) != payload_crc {
        return Err(StorageError::Corrupt("payload checksum mismatch".into()));
    }
    let rec_crc = u32::from_le_bytes(buf[total - 4..total].try_into().unwrap());
    if crc32c(&buf[..total - 4]) != rec_crc {
        return Err(StorageError::Corrupt("record checksum mismatch".into()));
    }
    let height = u64::from_le_bytes(buf[16..24].try_into().unwrap());
    let hash = hex::encode(&buf[24..56]);
    let prev_hash = hex::encode(&buf[56..88]);
    let block: Block = serde_json::from_slice(payload)
        .map_err(|e| StorageError::Corrupt(format!("decode block payload: {e}")))?;
    // Header/payload consistency: the framed hash must match the block's hash.
    if block.hash != hash {
        return Err(StorageError::Corrupt(
            "record hash does not match payload block".into(),
        ));
    }
    Ok(Some(ParsedRecord {
        height,
        hash,
        prev_hash,
        block,
        total_len: total,
    }))
}

// ---------------- single-writer directory lock ----------------

/// An OS-backed exclusive lock on a data directory. Held for the lifetime of a
/// running node so a second process pointed at the same directory fails
/// immediately instead of corrupting the append-only log.
///
/// The lock is the open descriptor, on **both** platforms since Phase 127 M3R —
/// Windows through `FILE_SHARE_NONE`, Unix through `flock(2)`. It is released by
/// the operating system on graceful shutdown *and* on abnormal termination, so a
/// leftover `.lock` file never blocks the next start. See [`crate::proc_lock`].
#[derive(Debug)]
pub struct DirLock {
    _inner: ProcessLock,
}

impl DirLock {
    pub fn acquire(dir: &Path) -> Result<DirLock> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(LOCK_FILE);
        match ProcessLock::acquire(&path) {
            Ok(inner) => Ok(DirLock { _inner: inner }),
            Err(LockError::Contention { holder, .. }) => Err(StorageError::Locked(match holder {
                Some(pid) => format!("another node is using {} (pid {pid})", dir.display()),
                None => format!("another node is using {}", dir.display()),
            })),
            Err(LockError::Io(e)) => Err(StorageError::Io(e)),
        }
    }
}

// ---------------- locator ----------------

/// A record's location + linkage, captured during the scan (no payload held).
#[derive(Clone)]
struct Locator {
    offset: u64,
    height: u64,
    prev: String,
    difficulty: u32,
}

// ---------------- the store ----------------

#[derive(Debug)]
pub struct StorageV2 {
    dir: PathBuf,
    network: Network,
    blocks_path: PathBuf,
    idx_path: PathBuf,
    /// hash(hex) -> record location + linkage in blocks.dat.
    locators: HashMap<String, Locator>,
    next_seq: u64,
    blocks_len: u64,
}

impl std::fmt::Debug for Locator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Locator(h={}, off={})", self.height, self.offset)
    }
}

/// Result of opening a v2 store: the recovered store plus fork-choice inputs.
/// The caller selects and validates the active chain (consensus lives in
/// [`crate::chain`], not here).
#[derive(Debug)]
pub struct OpenedV2 {
    pub store: StorageV2,
    /// The tip named by `metadata.json`, if that file was present and readable.
    /// Only a hint — the caller must validate it against fork-choice.
    pub metadata_tip: Option<String>,
    /// Candidate branch tips, best deterministic fork-choice (structural
    /// cumulative work desc, then hash asc) first. Always at least genesis.
    pub candidate_tips: Vec<String>,
}

impl StorageV2 {
    /// True if `dir` is a committed v2 store. Only `metadata.json` (written last
    /// and atomically) marks a store as live, so a migration interrupted before
    /// its metadata lands is NOT mistaken for a committed v2 store.
    pub fn is_v2_dir(dir: &Path) -> bool {
        dir.join(METADATA_JSON).exists()
    }

    /// True if `blocks.dat` exists and holds at least one record's worth of data.
    pub fn has_block_data(dir: &Path) -> bool {
        std::fs::metadata(dir.join(BLOCKS_DAT))
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    }

    fn read_metadata(dir: &Path) -> Result<Metadata> {
        let raw = std::fs::read_to_string(dir.join(METADATA_JSON))?;
        serde_json::from_str(&raw).map_err(|e| StorageError::Corrupt(format!("metadata.json: {e}")))
    }

    /// THE COMMIT WATERMARK (Phase 82B).
    ///
    /// `blocks_dat_verified_len` from the last successfully committed metadata:
    /// the length `blocks.dat` had at the instant of that commit. Records that
    /// begin at or after it were appended but never committed, so they are a
    /// *speculative tail* and must not be adopted on restart.
    ///
    /// `commit_tip` writes `self.blocks_len`, which already includes the record
    /// appended immediately before it, so the field means exactly this with no
    /// format change and no migration.
    ///
    /// `None` means "no usable watermark" — metadata missing, unreadable, or
    /// from another format version. Recovery then falls back to the historical
    /// record-authoritative behavior, which is the least destructive choice: it
    /// never discards bytes it cannot prove are uncommitted.
    fn commit_watermark(dir: &Path) -> Option<u64> {
        match Self::read_metadata(dir) {
            Ok(meta) if meta.storage_format_version == STORAGE_FORMAT_VERSION => {
                Some(meta.blocks_dat_verified_len)
            }
            _ => None,
        }
    }

    /// Atomically write metadata: temp + fsync + rename.
    fn write_metadata(dir: &Path, meta: &Metadata) -> Result<()> {
        let tmp = dir.join(format!("{METADATA_JSON}.tmp"));
        let final_path = dir.join(METADATA_JSON);
        let json = serde_json::to_vec_pretty(meta)
            .map_err(|e| StorageError::Corrupt(format!("encode metadata: {e}")))?;
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&json)?;
            f.sync_all()?; // FlushFileBuffers on Windows
        }
        std::fs::rename(&tmp, &final_path)?; // atomic replace
        // The rename is the durable commit point, so the directory entry that
        // records it has to be flushed too. Unix only — see `sync_dir`.
        Self::sync_dir(dir)?;
        Ok(())
    }

    /// fsync the *directory*, so the rename that just happened inside it is
    /// durable rather than merely visible (Phase 82C).
    ///
    /// POSIX is explicit that syncing a renamed file is not enough: the
    /// directory entry is separate metadata and needs its own fsync, or a power
    /// cut can lose the rename while keeping the file. On Linux (ext4, XFS) and
    /// macOS (APFS) `File::open(dir).sync_all()` is exactly that fsync.
    ///
    /// On Windows there is no equivalent reachable through `std`, and this is a
    /// measured result rather than an assumption: `File::open` on a directory
    /// fails with ERROR_ACCESS_DENIED, and opening one with
    /// `FILE_FLAG_BACKUP_SEMANTICS` succeeds but then `FlushFileBuffers` also
    /// fails with ERROR_ACCESS_DENIED, because it requires `GENERIC_WRITE`,
    /// which a directory handle cannot carry. The documented Win32 mechanism is
    /// `MoveFileEx(.., MOVEFILE_WRITE_THROUGH)`, which needs a Win32 binding
    /// this crate deliberately does not take. See
    /// `docs/Filesystem-Durability.md`; the no-op is honest, not an oversight.
    #[cfg(unix)]
    fn sync_dir(dir: &Path) -> Result<()> {
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    #[cfg(not(unix))]
    fn sync_dir(_dir: &Path) -> Result<()> {
        Ok(())
    }

    /// Remove stale temp files left by an interrupted metadata/index write.
    /// Safe: these are only ever the *source* of an atomic rename, never a
    /// committed file, so a leftover cannot represent live data.
    fn clean_stale_temps(dir: &Path) {
        let _ = std::fs::remove_file(dir.join(format!("{METADATA_JSON}.tmp")));
        // rebuild_idx_if_needed writes "blocks.idx.tmp" (idx + ".tmp").
        let _ = std::fs::remove_file(dir.join(format!("{BLOCKS_IDX}.tmp")));
    }

    /// Create a fresh v2 store containing only `genesis`. This TRUNCATES any
    /// existing `blocks.dat`, so callers must only invoke it for a directory
    /// that holds no block data (see [`StorageV2::has_block_data`]).
    pub fn create(dir: &Path, network: Network) -> Result<StorageV2> {
        // Before the directory is created or any file truncated.
        refuse_legacy_mainnet(network)?;
        std::fs::create_dir_all(dir)?;
        let genesis = Block::genesis_for(network);
        let blocks_path = dir.join(BLOCKS_DAT);
        let idx_path = dir.join(BLOCKS_IDX);
        // Fresh files.
        File::create(&blocks_path)?;
        File::create(&idx_path)?;
        let mut store = StorageV2 {
            dir: dir.to_path_buf(),
            network,
            blocks_path,
            idx_path,
            locators: HashMap::new(),
            next_seq: 0,
            blocks_len: 0,
        };
        store.append_block(&genesis)?;
        store.commit_tip(0, &genesis.hash, block_work(genesis.difficulty))?;
        Ok(store)
    }

    /// Open an existing v2 store for `network`: recover the tail of `blocks.dat`,
    /// verify network identity, and compute fork-choice candidates. Does NOT
    /// trust `metadata.json` for tip selection — that is returned only as a hint.
    ///
    /// `blocks.dat` is treated as authoritative and is never truncated to zero
    /// or recreated here; only a torn *tail* is trimmed.
    pub fn open(dir: &Path, network: Network) -> Result<OpenedV2> {
        // Before stale temps are removed, blocks.dat is scanned, or a tail is
        // trimmed: a refused open must not have mutated anything.
        refuse_legacy_mainnet(network)?;
        Self::clean_stale_temps(dir);

        let blocks_path = dir.join(BLOCKS_DAT);
        let idx_path = dir.join(BLOCKS_IDX);

        // Recover blocks.dat: verify every record, trim a torn tail, fail on
        // interior corruption. This is the authoritative pass.
        let (mut locators, mut next_seq, mut good_len) = Self::scan_blocks(&blocks_path)?;

        // Phase 82B — discard any *uncommitted* tail before it can reach fork
        // choice. Records past the watermark were appended by a submission
        // whose commit never completed; adopting them would make "submission
        // failed" and "block active after restart" both true.
        if let Some(watermark) = Self::commit_watermark(dir) {
            match good_len.cmp(&watermark) {
                std::cmp::Ordering::Greater => {
                    crate::logging::warn(&format!(
                        "storage v2: discarding {} uncommitted byte(s) of blocks.dat past the \
                         last committed length {watermark} — a block was appended but its \
                         commit did not complete. This is an expected, non-corrupt recovery.",
                        good_len - watermark
                    ));
                    Self::truncate_to(&blocks_path, watermark)?;
                    // Re-derive from the truncated file so locators, next_seq
                    // and the length are all consistent with what is committed.
                    let rescanned = Self::scan_blocks(&blocks_path)?;
                    locators = rescanned.0;
                    next_seq = rescanned.1;
                    good_len = rescanned.2;
                }
                std::cmp::Ordering::Less => {
                    // The file is shorter than the last commit: bytes that were
                    // committed are gone (external truncation or media loss).
                    // Nothing here can bring them back, so recover as far as the
                    // data allows — but say so loudly rather than continuing
                    // quietly on a chain that lost committed blocks.
                    crate::logging::error(&format!(
                        "storage v2: blocks.dat is {} byte(s) SHORTER than the last committed \
                         length {watermark}. Committed data appears to have been lost outside \
                         this node; recovering to the furthest verifiable record.",
                        watermark - good_len
                    ));
                }
                std::cmp::Ordering::Equal => {}
            }
        }

        let store = StorageV2 {
            dir: dir.to_path_buf(),
            network,
            blocks_path,
            idx_path,
            locators,
            next_seq,
            blocks_len: good_len,
        };

        // Network identity: the stored genesis record must match this network's
        // genesis. This holds even when metadata.json is absent.
        let genesis = Block::genesis_for(network);
        match store.locators.get(&genesis.hash) {
            Some(loc) => {
                let mut f = File::open(&store.blocks_path)?;
                let g = read_block_at(&mut f, loc.offset)?;
                if g != genesis {
                    return Err(StorageError::Corrupt("stored genesis is foreign".into()));
                }
            }
            None => {
                // No genesis for this network. If a different genesis is present,
                // this is another network's store; otherwise it is corrupt/empty.
                if let Some(other) = store.locators.values().find(|l| l.height == 0) {
                    let mut f = File::open(&store.blocks_path)?;
                    let g = read_block_at(&mut f, other.offset)?;
                    return Err(StorageError::WrongNetwork {
                        expected: network.chain_id().to_string(),
                        found: g.hash,
                    });
                }
                return Err(StorageError::Corrupt("genesis record missing".into()));
            }
        }

        // Optional metadata hint (tolerate missing/corrupt: it is only a hint).
        let metadata_tip = if Self::is_v2_dir(dir) {
            match Self::read_metadata(dir) {
                Ok(meta) => {
                    if meta.storage_format_version != STORAGE_FORMAT_VERSION {
                        return Err(StorageError::WrongFormat(format!(
                            "on-disk storage format version {} (this build supports {})",
                            meta.storage_format_version, STORAGE_FORMAT_VERSION
                        )));
                    }
                    let want = ident_for(network);
                    if meta.network.chain_id != want.chain_id
                        || meta.network.genesis_hash != want.genesis_hash
                        || meta.network.network_magic != want.network_magic
                    {
                        return Err(StorageError::WrongNetwork {
                            expected: want.chain_id,
                            found: meta.network.chain_id,
                        });
                    }
                    Some(meta.tip.hash)
                }
                // Corrupt metadata is a hint we simply drop; blocks.dat rules.
                Err(_) => None,
            }
        } else {
            None
        };

        // Rebuild blocks.idx if it disagrees with the recovered record set.
        store.rebuild_idx_if_needed()?;

        let candidate_tips = store.candidate_tips();

        Ok(OpenedV2 {
            store,
            metadata_tip,
            candidate_tips,
        })
    }

    /// Stream blocks.dat, verifying every record. Returns (locators, next_seq,
    /// verified_len). A torn *tail* (short read, or a framing/checksum failure
    /// with no valid record after it) is truncated. A framing/checksum failure
    /// that DOES have a valid record after it is interior corruption — a hard
    /// error (we never silently drop committed data).
    fn scan_blocks(path: &Path) -> Result<(HashMap<String, Locator>, u64, u64)> {
        let mut locators: HashMap<String, Locator> = HashMap::new();
        if !path.exists() {
            return Ok((locators, 0, 0));
        }
        let file_len = std::fs::metadata(path)?.len();
        let mut reader = BufReader::new(File::open(path)?);
        let mut pos = 0u64;
        let mut next_seq = 0u64;

        loop {
            if pos >= file_len {
                break;
            }
            let remaining = file_len - pos;
            if remaining < (HEADER_LEN + 8) as u64 {
                // Too short to be a whole record → torn tail.
                Self::truncate_to(path, pos)?;
                break;
            }
            let mut header = [0u8; HEADER_LEN];
            if reader.read_exact(&mut header).is_err() {
                Self::truncate_to(path, pos)?;
                break;
            }
            // Cheap framing checks before trusting the length field.
            let framing_ok = header[0..4] == RECORD_MAGIC
                && u16::from_le_bytes([header[4], header[5]]) == STORAGE_FORMAT_VERSION;
            let payload_len =
                u32::from_le_bytes([header[88], header[89], header[90], header[91]]) as usize;
            let total = HEADER_LEN + payload_len + 8;
            if !framing_ok || payload_len > MAX_RECORD_BYTES || (total as u64) > remaining {
                // Framing invalid at pos. Interior vs. torn tail is decided by
                // whether any valid record exists later in the file.
                return Self::resolve_break(path, file_len, pos, locators, next_seq);
            }
            let mut rest = vec![0u8; payload_len + 8];
            if reader.read_exact(&mut rest).is_err() {
                Self::truncate_to(path, pos)?;
                break;
            }
            let mut whole = Vec::with_capacity(HEADER_LEN + rest.len());
            whole.extend_from_slice(&header);
            whole.extend_from_slice(&rest);
            match parse_record(&whole) {
                Ok(Some(rec)) => {
                    locators.insert(
                        rec.hash.clone(),
                        Locator {
                            offset: pos,
                            height: rec.height,
                            prev: rec.prev_hash,
                            difficulty: rec.block.difficulty,
                        },
                    );
                    next_seq += 1;
                    pos += rec.total_len as u64;
                }
                Ok(None) => {
                    Self::truncate_to(path, pos)?;
                    break;
                }
                Err(_) => {
                    // A fully-present record failed its checksum. Interior vs.
                    // torn tail decided by resync.
                    return Self::resolve_break(path, file_len, pos, locators, next_seq);
                }
            }
        }
        Ok((locators, next_seq, pos))
    }

    /// Called when scanning hits a bad region at `pos`. If a valid record starts
    /// anywhere after `pos`, this is interior corruption (fatal). Otherwise the
    /// region from `pos` to EOF is a torn tail and is truncated.
    fn resolve_break(
        path: &Path,
        file_len: u64,
        pos: u64,
        locators: HashMap<String, Locator>,
        next_seq: u64,
    ) -> Result<(HashMap<String, Locator>, u64, u64)> {
        if find_next_valid_record(path, file_len, pos + 1)?.is_some() {
            return Err(StorageError::Corrupt(format!(
                "interior corruption at offset {pos}: a valid record follows, so this \
                 is not a recoverable torn tail"
            )));
        }
        Self::truncate_to(path, pos)?;
        Ok((locators, next_seq, pos))
    }

    fn truncate_to(path: &Path, len: u64) -> Result<()> {
        let f = OpenOptions::new().write(true).open(path)?;
        f.set_len(len)?;
        f.sync_all()?;
        Ok(())
    }

    /// Candidate branch tips, ordered by deterministic fork-choice: structural
    /// cumulative work descending, then tip hash ascending. A tip is any stored
    /// block that no other stored block names as its parent.
    fn candidate_tips(&self) -> Vec<String> {
        let referenced: HashSet<&str> = self.locators.values().map(|l| l.prev.as_str()).collect();
        let mut tips: Vec<String> = self
            .locators
            .keys()
            .filter(|h| !referenced.contains(h.as_str()))
            .cloned()
            .collect();
        tips.sort_by(|a, b| {
            let wa = self.structural_work(a);
            let wb = self.structural_work(b);
            wb.cmp(&wa).then_with(|| a.cmp(b))
        });
        tips
    }

    /// Sum of block_work along the branch from `tip` back to genesis, using the
    /// in-memory locators (no payload reads). Stops at a missing parent.
    fn structural_work(&self, tip: &str) -> u128 {
        let mut work: u128 = 0;
        let mut cursor = tip.to_string();
        let mut guard = 0u64;
        loop {
            let Some(loc) = self.locators.get(&cursor) else {
                break;
            };
            work = work.saturating_add(block_work(loc.difficulty));
            if loc.height == 0 {
                break;
            }
            cursor = loc.prev.clone();
            guard += 1;
            if guard > self.locators.len() as u64 + 1 {
                break; // cycle guard
            }
        }
        work
    }

    /// Reconstruct the chain genesis..=`tip_hash` by walking parent pointers and
    /// reading each block from `blocks.dat` through a single reused handle.
    /// Verifies linkage and that the root is genesis height 0.
    pub fn reconstruct_chain(&self, tip_hash: &str) -> Result<Vec<Block>> {
        let mut f = File::open(&self.blocks_path)?;
        let mut chain = Vec::new();
        let mut cursor = tip_hash.to_string();
        let mut guard = 0u64;
        loop {
            let loc = self.locators.get(&cursor).ok_or_else(|| {
                StorageError::Corrupt(format!("chain references missing block {cursor}"))
            })?;
            let block = read_block_at(&mut f, loc.offset)?;
            let is_genesis = block.height == 0;
            let prev = block.prev_hash.clone();
            chain.push(block);
            if is_genesis {
                break;
            }
            cursor = prev;
            guard += 1;
            if guard > self.locators.len() as u64 + 1 {
                return Err(StorageError::Corrupt(
                    "cycle while reconstructing chain".into(),
                ));
            }
        }
        chain.reverse();
        if chain.first().map(|b| b.height) != Some(0) {
            return Err(StorageError::Corrupt(
                "reconstructed chain root is not genesis".into(),
            ));
        }
        for i in 1..chain.len() {
            if chain[i].prev_hash != chain[i - 1].hash || chain[i].height != chain[i - 1].height + 1
            {
                return Err(StorageError::Corrupt(
                    "reconstructed chain linkage broken".into(),
                ));
            }
        }
        Ok(chain)
    }

    fn rebuild_idx_if_needed(&self) -> Result<()> {
        let expected = (self.locators.len() * IDX_ENTRY_LEN) as u64;
        let have = std::fs::metadata(&self.idx_path)
            .map(|m| m.len())
            .unwrap_or(0);
        if have == expected {
            return Ok(());
        }
        let mut entries: Vec<(&String, &Locator)> = self.locators.iter().collect();
        entries.sort_by_key(|(_, l)| l.offset);
        let mut buf = Vec::with_capacity(expected as usize);
        for (hash, loc) in entries {
            buf.extend_from_slice(&hash_to_bytes(hash));
            buf.extend_from_slice(&hash_to_bytes(&loc.prev));
            buf.extend_from_slice(&loc.height.to_le_bytes());
            buf.extend_from_slice(&loc.offset.to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
        let tmp = self.idx_path.with_extension("idx.tmp");
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&buf)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.idx_path)?;
        Ok(())
    }

    /// Append a block record (idempotent by hash). Flushes blocks.dat and idx.
    pub fn append_block(&mut self, block: &Block) -> Result<()> {
        if self.locators.contains_key(&block.hash) {
            return Ok(()); // already stored — dedup
        }
        let rec = frame_record(self.next_seq, block)?;
        let offset = self.blocks_len;
        {
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.blocks_path)?;
            f.write_all(&rec)?;
            f.sync_all()?; // durable before we advance any pointer
        }
        // Append the idx entry (fixed width). Rebuildable, but kept in step.
        {
            let mut e = Vec::with_capacity(IDX_ENTRY_LEN);
            e.extend_from_slice(&hash_to_bytes(&block.hash));
            e.extend_from_slice(&hash_to_bytes(&block.prev_hash));
            e.extend_from_slice(&block.height.to_le_bytes());
            e.extend_from_slice(&offset.to_le_bytes());
            e.extend_from_slice(&(rec.len() as u32).to_le_bytes());
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.idx_path)?;
            f.write_all(&e)?;
            f.sync_all()?;
        }
        self.locators.insert(
            block.hash.clone(),
            Locator {
                offset,
                height: block.height,
                prev: block.prev_hash.clone(),
                difficulty: block.difficulty,
            },
        );
        self.next_seq += 1;
        self.blocks_len += rec.len() as u64;
        Ok(())
    }

    /// Atomically commit the active tip to metadata (written last).
    pub fn commit_tip(&mut self, height: u64, hash: &str, work: u128) -> Result<()> {
        let meta = Metadata {
            storage_format_version: STORAGE_FORMAT_VERSION,
            network: ident_for(self.network),
            tip: TipRecord {
                height,
                hash: hash.to_string(),
                cumulative_work: work.to_string(),
            },
            highest_sequence: self.next_seq,
            blocks_dat_verified_len: self.blocks_len,
            written_unix: now_unix(),
        };
        Self::write_metadata(&self.dir, &meta)
    }

    pub fn has_block(&self, hash: &str) -> bool {
        self.locators.contains_key(hash)
    }

    pub fn block_count(&self) -> usize {
        self.locators.len()
    }
}

/// Read and CRC-verify a single record at `offset` through an already-open
/// handle (reused across a whole reconstruction — no per-block reopen).
fn read_block_at(f: &mut File, offset: u64) -> Result<Block> {
    f.seek(SeekFrom::Start(offset))?;
    let mut header = [0u8; HEADER_LEN];
    f.read_exact(&mut header)?;
    let payload_len = u32::from_le_bytes([header[88], header[89], header[90], header[91]]) as usize;
    if payload_len > MAX_RECORD_BYTES {
        return Err(StorageError::Corrupt("record length exceeds cap".into()));
    }
    let mut rest = vec![0u8; payload_len + 8];
    f.read_exact(&mut rest)?;
    let mut whole = Vec::with_capacity(HEADER_LEN + rest.len());
    whole.extend_from_slice(&header);
    whole.extend_from_slice(&rest);
    match parse_record(&whole)? {
        Some(rec) => Ok(rec.block),
        None => Err(StorageError::Corrupt("short record at offset".into())),
    }
}

/// Search for the next byte offset at or after `from` where a complete, valid
/// record begins. Used to tell interior corruption (a valid record follows a
/// bad region) from a torn tail (nothing valid follows).
fn find_next_valid_record(path: &Path, file_len: u64, from: u64) -> Result<Option<u64>> {
    if from >= file_len {
        return Ok(None);
    }
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(from))?;
    let mut buf = Vec::new();
    f.take(file_len - from).read_to_end(&mut buf)?;
    let min = HEADER_LEN + 8;
    if buf.len() < min {
        return Ok(None);
    }
    let mut i = 0usize;
    while i + min <= buf.len() {
        if buf[i..i + 4] == RECORD_MAGIC {
            if let Ok(Some(_)) = parse_record(&buf[i..]) {
                return Ok(Some(from + i as u64));
            }
        }
        i += 1;
    }
    Ok(None)
}

const IDX_ENTRY_LEN: usize = 84; // hash32 + prev32 + height8 + offset8 + len4

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mempool::Mempool;
    use crate::miner::mine_next_block;
    use crate::wallet::Wallet;

    fn tmp(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "vltr_sv2_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// Reconstruct the best fork-choice chain (structural only — tests build
    /// valid chains, so the best structural tip is the real tip).
    fn best_chain(opened: &OpenedV2) -> Vec<Block> {
        opened
            .store
            .reconstruct_chain(&opened.candidate_tips[0])
            .unwrap()
    }

    #[test]
    fn crc32c_known_vector() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    // ---- legacy mainnet fails closed, before any filesystem access ----

    #[test]
    fn legacy_mainnet_create_refuses_before_creating_the_directory() {
        let d = tmp("mainnet_create");
        let Err(StorageError::Unsupported(m)) = StorageV2::create(&d, Network::Mainnet) else {
            panic!("legacy mainnet storage must be refused");
        };
        assert!(m.contains("legacy mainnet"), "{m}");
        assert!(!d.exists(), "refused before create_dir_all");
    }

    #[test]
    fn legacy_mainnet_open_refuses_without_touching_the_directory() {
        // Sentinels for everything open() would otherwise touch: the stale
        // temps it deletes first, and the blocks.dat it scans and may trim.
        let sentinels = [
            (BLOCKS_DAT.to_string(), b"sentinel: not a record".to_vec()),
            (
                format!("{METADATA_JSON}.tmp"),
                b"sentinel: stale temp".to_vec(),
            ),
            (
                format!("{BLOCKS_IDX}.tmp"),
                b"sentinel: stale temp".to_vec(),
            ),
        ];
        let fixture = |tag: &str| {
            let d = tmp(tag);
            std::fs::create_dir_all(&d).unwrap();
            for (name, bytes) in &sentinels {
                std::fs::write(d.join(name), bytes).unwrap();
            }
            d
        };
        let listing = |d: &Path| {
            let mut names: Vec<_> = std::fs::read_dir(d)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            names
        };

        let d = fixture("mainnet_open");
        let before = listing(&d);
        let Err(StorageError::Unsupported(m)) = StorageV2::open(&d, Network::Mainnet) else {
            panic!("legacy mainnet storage must be refused");
        };
        assert!(m.contains("legacy mainnet"), "{m}");
        assert_eq!(listing(&d), before, "no file created or removed");
        for (name, bytes) in &sentinels {
            assert_eq!(
                &std::fs::read(d.join(name)).unwrap(),
                bytes,
                "{name} changed"
            );
        }

        // Control: the same fixture opened as devnet IS mutated (its stale temp
        // is deleted), so the assertions above can see a mutation when one
        // happens.
        let control = fixture("mainnet_open_control");
        let _ = StorageV2::open(&control, Network::Devnet);
        assert!(!control.join(format!("{METADATA_JSON}.tmp")).exists());

        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&control);
    }

    #[test]
    fn record_round_trips() {
        let g = Block::genesis_for(Network::Devnet);
        let rec = frame_record(0, &g).unwrap();
        let parsed = parse_record(&rec).unwrap().unwrap();
        assert_eq!(parsed.block, g);
        assert_eq!(parsed.hash, g.hash);
        assert_eq!(parsed.total_len, rec.len());
        assert!(parse_record(&rec[..rec.len() - 5]).unwrap().is_none());
        let mut bad = rec.clone();
        bad[HEADER_LEN + 2] ^= 0xFF;
        assert!(parse_record(&bad).is_err());
    }

    /// Build a v2 store with `n` real blocks, returning its dir + mined blocks.
    fn store_with_blocks(tag: &str, n: usize) -> (PathBuf, Vec<Block>) {
        let d = tmp(tag);
        let mut store = StorageV2::create(&d, Network::Devnet).unwrap();
        let cdir = tmp(&format!("{tag}c"));
        let mut chain = crate::chain::Chain::load_on_network(&cdir, Network::Devnet).unwrap();
        let miner = Wallet::generate();
        let mut pool = Mempool::new();
        let mut blocks = Vec::new();
        for _ in 0..n {
            let b = mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
            store.append_block(&b).unwrap();
            store
                .commit_tip(b.height, &b.hash, store.structural_work(&b.hash))
                .unwrap();
            blocks.push(b);
        }
        let _ = std::fs::remove_dir_all(&cdir);
        (d, blocks)
    }

    #[test]
    fn create_append_reopen() {
        let (d, mined) = store_with_blocks("car", 4);
        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        let active = best_chain(&opened);
        assert_eq!(active.len(), 5); // genesis + 4
        assert_eq!(active.last().unwrap().hash, mined.last().unwrap().hash);
        assert_eq!(opened.store.block_count(), 5);
        assert_eq!(
            opened.metadata_tip.as_deref(),
            Some(mined.last().unwrap().hash.as_str())
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn wrong_network_rejected() {
        let d = tmp("wn");
        StorageV2::create(&d, Network::Devnet).unwrap();
        let err = StorageV2::open(&d, Network::Testnet).unwrap_err();
        assert!(matches!(err, StorageError::WrongNetwork { .. }));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn corrupt_interior_checksum_fails_clearly() {
        let (d, _blocks) = store_with_blocks("ci", 3);
        let mut data = std::fs::read(d.join(BLOCKS_DAT)).unwrap();
        let mid = data.len() / 2;
        data[mid] ^= 0xFF;
        std::fs::write(d.join(BLOCKS_DAT), &data).unwrap();
        let err = StorageV2::open(&d, Network::Devnet).unwrap_err();
        assert!(
            matches!(err, StorageError::Corrupt(_)),
            "interior corruption must fail: {err:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn oversized_length_rejected() {
        let (d, _blocks) = store_with_blocks("ol", 2);
        let mut data = std::fs::read(d.join(BLOCKS_DAT)).unwrap();
        let huge = (MAX_RECORD_BYTES as u32 + 1).to_le_bytes();
        data[88..92].copy_from_slice(&huge);
        std::fs::write(d.join(BLOCKS_DAT), &data).unwrap();
        let err = StorageV2::open(&d, Network::Devnet).unwrap_err();
        assert!(matches!(err, StorageError::Corrupt(_)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_index_is_rebuilt() {
        let (d, blocks) = store_with_blocks("mi", 3);
        std::fs::remove_file(d.join(BLOCKS_IDX)).unwrap();
        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        assert_eq!(
            best_chain(&opened).last().unwrap().hash,
            blocks.last().unwrap().hash
        );
        assert!(d.join(BLOCKS_IDX).exists());
        let expected = (opened.store.block_count() * IDX_ENTRY_LEN) as u64;
        assert_eq!(
            std::fs::metadata(d.join(BLOCKS_IDX)).unwrap().len(),
            expected
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn deleted_metadata_does_not_destroy_or_mislead() {
        // The core Phase 57 guarantee: losing metadata.json must not truncate
        // blocks.dat, and fork-choice must still recover the exact same tip.
        let (d, blocks) = store_with_blocks("delmeta", 4);
        let before = std::fs::read(d.join(BLOCKS_DAT)).unwrap();
        std::fs::remove_file(d.join(METADATA_JSON)).unwrap();
        assert!(!StorageV2::is_v2_dir(&d));
        assert!(StorageV2::has_block_data(&d));

        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        assert_eq!(opened.metadata_tip, None, "hint gone");
        let active = best_chain(&opened);
        assert_eq!(
            active.last().unwrap().hash,
            blocks.last().unwrap().hash,
            "fork-choice recovers the same tip without metadata"
        );
        // blocks.dat is byte-for-byte intact (never truncated/recreated).
        let after = std::fs::read(d.join(BLOCKS_DAT)).unwrap();
        assert_eq!(before, after, "blocks.dat must not be modified by open()");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn wrong_metadata_tip_ignored_in_favor_of_fork_choice() {
        // A metadata hint that names a real-but-not-best block is only a hint;
        // fork-choice still returns the highest-work tip.
        let (d, blocks) = store_with_blocks("wrongtip", 4);
        // Corrupt metadata to point at an earlier block (still a real block).
        let raw = std::fs::read_to_string(d.join(METADATA_JSON)).unwrap();
        let mut meta: serde_json::Value = serde_json::from_str(&raw).unwrap();
        meta["tip"]["hash"] = serde_json::Value::String(blocks[0].hash.clone());
        std::fs::write(
            d.join(METADATA_JSON),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();

        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        assert_eq!(
            opened.metadata_tip.as_deref(),
            Some(blocks[0].hash.as_str())
        );
        // But the best candidate is the true tip, not the stale hint.
        assert_eq!(opened.candidate_tips[0], blocks.last().unwrap().hash);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn kill_after_block_write_before_tip_commit() {
        let d = tmp("ktip");
        let mut store = StorageV2::create(&d, Network::Devnet).unwrap();
        let cdir = tmp("ktipc");
        let mut chain = crate::chain::Chain::load_on_network(&cdir, Network::Devnet).unwrap();
        let miner = Wallet::generate();
        let mut pool = Mempool::new();
        for _ in 0..2 {
            let b = mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
            store.append_block(&b).unwrap();
            store
                .commit_tip(b.height, &b.hash, store.structural_work(&b.hash))
                .unwrap();
        }
        let committed_tip = chain.tip().hash.clone();
        let committed_len = store.blocks_len;

        // One more append with NO tip commit.
        let uncommitted = mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
        store.append_block(&uncommitted).unwrap();
        drop(store);

        // REVERSED BY PHASE 82B. This test previously asserted that fork choice
        // adopted the uncommitted block "because it is durable". That conflated
        // two different things: the *record* was durable, but the *commit* never
        // happened. Adopting it made "submission failed" and "block active after
        // restart" both true, which is the ambiguity Phase 82B removes.
        //
        // A block is now active after restart only if the commit marker covers
        // it, so this record is an uncommitted tail: discarded, not adopted.
        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        assert!(
            !opened.store.has_block(&uncommitted.hash),
            "a record whose commit never completed must not survive recovery"
        );
        assert_eq!(
            opened.candidate_tips[0], committed_tip,
            "recovery must return the last committed tip"
        );
        assert_eq!(
            std::fs::metadata(d.join(BLOCKS_DAT)).unwrap().len(),
            committed_len,
            "the uncommitted tail must be trimmed to the committed length"
        );
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&cdir);
    }

    #[test]
    fn torn_tail_truncated_on_open() {
        let (d, blocks) = store_with_blocks("pt", 3);
        // Append garbage that DOES begin with the magic (a torn record header).
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(d.join(BLOCKS_DAT))
                .unwrap();
            f.write_all(&[0x56, 0x42, 0x4C, 0x4B, 1, 2, 3, 4, 5, 6, 7, 8])
                .unwrap();
        }
        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        assert_eq!(
            best_chain(&opened).last().unwrap().hash,
            blocks.last().unwrap().hash
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn non_magic_tail_garbage_is_recovered() {
        // Regression: tail garbage that does NOT start with VBLK must be treated
        // as a torn tail, not a fatal boot error.
        let (d, blocks) = store_with_blocks("ngt", 3);
        {
            let mut f = OpenOptions::new()
                .append(true)
                .open(d.join(BLOCKS_DAT))
                .unwrap();
            f.write_all(&[
                0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99,
            ])
            .unwrap();
        }
        let opened = StorageV2::open(&d, Network::Devnet).unwrap();
        assert_eq!(
            best_chain(&opened).last().unwrap().hash,
            blocks.last().unwrap().hash
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn random_bytes_tail_recovered_at_many_lengths() {
        // Append 1..=40 random-ish trailing bytes and confirm every length
        // recovers cleanly to the same committed tip.
        for extra in 1..=40usize {
            let (d, blocks) = store_with_blocks(&format!("rt{extra}"), 2);
            let junk: Vec<u8> = (0..extra)
                .map(|i| (i as u8).wrapping_mul(37).wrapping_add(5))
                .collect();
            {
                let mut f = OpenOptions::new()
                    .append(true)
                    .open(d.join(BLOCKS_DAT))
                    .unwrap();
                f.write_all(&junk).unwrap();
            }
            let opened = StorageV2::open(&d, Network::Devnet)
                .unwrap_or_else(|e| panic!("extra={extra} should recover: {e}"));
            assert_eq!(
                best_chain(&opened).last().unwrap().hash,
                blocks.last().unwrap().hash,
                "extra={extra}"
            );
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn interior_truncated_header_is_fatal_not_silent() {
        // Corrupt the MAGIC of an interior record (not the last). A valid record
        // follows, so this must be a hard error, never a silent truncation.
        let (d, _blocks) = store_with_blocks("ith", 4);
        // Find the second record's offset by scanning, then break its magic.
        let (locs, _, _) = StorageV2::scan_blocks(&d.join(BLOCKS_DAT)).unwrap();
        let mut offs: Vec<u64> = locs.values().map(|l| l.offset).collect();
        offs.sort_unstable();
        let interior = offs[1] as usize; // second record
        let mut data = std::fs::read(d.join(BLOCKS_DAT)).unwrap();
        data[interior] ^= 0xFF; // break its magic
        std::fs::write(d.join(BLOCKS_DAT), &data).unwrap();
        let err = StorageV2::open(&d, Network::Devnet).unwrap_err();
        assert!(matches!(err, StorageError::Corrupt(_)), "got {err:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn single_writer_lock_excludes_second_holder() {
        let d = tmp("lock");
        std::fs::create_dir_all(&d).unwrap();
        let l1 = DirLock::acquire(&d).unwrap();
        // A second acquire must fail while the first is held.
        let l2 = DirLock::acquire(&d);
        assert!(
            matches!(l2, Err(StorageError::Locked(_))),
            "second lock should fail: {l2:?}"
        );
        drop(l1);
        // After release, acquiring again succeeds (stale .lock is fine).
        let l3 = DirLock::acquire(&d);
        assert!(
            l3.is_ok(),
            "lock should be re-acquirable after release: {l3:?}"
        );
        drop(l3);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Phase 127 M3R / PE-5. A pre-M3R release left this file behind whenever it
    /// was killed rather than stopped, and the next start was refused because the
    /// file existed. The lock is the descriptor now, so the file is inert.
    #[test]
    fn a_lock_file_left_by_a_pre_m3r_release_does_not_block_acquisition() {
        let d = tmp("legacylock");
        std::fs::create_dir_all(&d).unwrap();
        // Exactly what the old implementation wrote: the dead owner's pid.
        std::fs::write(d.join(LOCK_FILE), b"424242").unwrap();

        let l = DirLock::acquire(&d);
        assert!(l.is_ok(), "a stale sentinel must not block a start: {l:?}");
        drop(l);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_temp_files_are_cleaned_on_open() {
        let (d, _blocks) = store_with_blocks("tmpclean", 2);
        std::fs::write(d.join(format!("{METADATA_JSON}.tmp")), b"garbage").unwrap();
        std::fs::write(d.join(format!("{BLOCKS_IDX}.tmp")), b"garbage").unwrap();
        StorageV2::open(&d, Network::Devnet).unwrap();
        assert!(!d.join(format!("{METADATA_JSON}.tmp")).exists());
        assert!(!d.join(format!("{BLOCKS_IDX}.tmp")).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn synthetic_index_scales_without_block_payloads() {
        let n = 300_000usize;
        let d = tmp("scale");
        std::fs::create_dir_all(&d).unwrap();
        let idx = d.join(BLOCKS_IDX);
        let mut buf = Vec::with_capacity(n * IDX_ENTRY_LEN);
        for i in 0..n {
            let h = format!("{i:064x}");
            buf.extend_from_slice(&hash_to_bytes(&h));
            buf.extend_from_slice(&[0u8; 32]);
            buf.extend_from_slice(&(i as u64).to_le_bytes());
            buf.extend_from_slice(&((i as u64) * 100).to_le_bytes());
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
        std::fs::write(&idx, &buf).unwrap();
        assert_eq!(
            std::fs::metadata(&idx).unwrap().len(),
            (n * IDX_ENTRY_LEN) as u64
        );
        let start = std::time::Instant::now();
        let data = std::fs::read(&idx).unwrap();
        let mut map: HashMap<String, u64> = HashMap::with_capacity(n);
        for chunk in data.chunks_exact(IDX_ENTRY_LEN) {
            let hash = hex::encode(&chunk[0..32]);
            let offset = u64::from_le_bytes(chunk[72..80].try_into().unwrap());
            map.insert(hash, offset);
        }
        let elapsed = start.elapsed();
        assert_eq!(map.len(), n);
        assert_eq!(
            map.get(&format!("{:064x}", n / 2)).copied(),
            Some(((n / 2) as u64) * 100)
        );
        assert!(elapsed.as_secs() < 5, "index load too slow: {elapsed:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
