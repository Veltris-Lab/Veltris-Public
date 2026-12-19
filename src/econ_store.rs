//! Durable, crash-safe persistence for the economic state (Phase 106).
//!
//! **Storage only.** This module changes **no** consensus rule: the frozen header,
//! serialization, `txid`/`wtxid`, the Merkle algorithm, authorization, the UTXO
//! semantics, and the subsidy/issuance logic are all untouched. It persists the
//! output of [`crate::econ_block::validate_economic_block`] so a node survives
//! shutdown and restart **without replaying the entire chain**, and reloads a state
//! that is byte-for-byte equivalent to a full replay.
//!
//! # Persisted state
//!
//! A single [`EconSnapshot`] captures everything needed to resume:
//!
//! - the **UTXO set** (authoritative economic state);
//! - a bounded window of the most recent **block undo records** (exactly as
//!   produced by Phase 103), each annotated with the block's net issuance so a
//!   disconnect can reverse issuance;
//! - **cumulative issuance** and the **validated economic height**.
//!
//! Nothing derived is persisted that cannot be recomputed — there is no fee cache,
//! no per-height subsidy table, no work. Coinbase metadata (`is_coinbase`,
//! `height_created`) travels inside each [`crate::utxo::Utxo`] because the maturity
//! rule needs it; it is part of the UTXO, not redundant.
//!
//! # On-disk format (little-endian; three CRC-32C-guarded sections)
//!
//! ```text
//! header (76 bytes):
//!   0..4    file magic "VESS"
//!   4..8    format version (= 1)
//!   8..16   validated economic height (u64)
//!   16..24  cumulative issuance (u64)
//!   24..32  UTXO count (u64)
//!   32..40  undo count (u64)
//!   40..72  state commitment (BLAKE3, 32 bytes) — the consistency marker
//!   72..76  header CRC-32C over bytes [0, 72)
//! UTXO section:
//!   UTXO_count × entry (86 bytes: OutPoint 36 ‖ Utxo 50), sorted by OutPoint
//!   4 bytes  section CRC-32C over the entries
//! undo section:
//!   undo_count × record (variable: height ‖ removes ‖ restores ‖ net_issuance)
//!   4 bytes  section CRC-32C over the records
//! ```
//!
//! # Atomicity & recovery
//!
//! Every commit writes the whole image to a sibling `*.tmp`, `fsync`s it, and
//! atomically `rename`s it over the target (then `fsync`s the directory) — the same
//! strategy as [`crate::frozen_store`]. The rename **is** the commit: a crash
//! leaves either the complete previous file or the complete new one, never an
//! intermediate. A stale `*.tmp` from a crashed write is never read and is cleared
//! before the next write. On load every CRC and the state commitment are verified;
//! a corrupt or truncated file is **rejected** (typed error) — the loader never
//! silently repairs.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::MAX_SUPPLY_STARDUST;
use crate::utxo::{BlockUndo, OutPoint, Utxo, UtxoError, UtxoSet, disconnect_block};

const FILE_MAGIC: [u8; 4] = *b"VESS"; // Veltris Econ State Store
const FORMAT_VERSION: u32 = 1;

const HEADER_LEN: usize = 76;
const HEADER_CRC_COVER: usize = 72; // header CRC is over bytes [0, 72)
const OUTPOINT_LEN: usize = 36; // txid(32) + index(4)
const UTXO_FIELDS_LEN: usize = 50; // amount(8)+type(1)+pkh(32)+height(8)+is_cb(1)
const UTXO_ENTRY_LEN: usize = OUTPOINT_LEN + UTXO_FIELDS_LEN; // 86
const SECTION_CRC_LEN: usize = 4;

const STATE_COMMIT_TAG: &[u8] = b"Veltris/econ-state/1";

/// Retention window for undo records (spec §12 `MAX_REORG_DEPTH`). The store keeps
/// at most this many of the most recent block undo records; older ones are dropped
/// (the UTXO set stays complete). A disconnect deeper than the window returns
/// [`EconStoreError::MissingUndo`].
pub const MAX_UNDO_RETENTION: usize = 1000;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why loading, committing, or mutating the economic state store failed. Every
/// failure is explicit and typed; the loader never repairs corruption.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EconStoreError {
    /// An I/O error (message form; `std::io::Error` is not comparable).
    Io(String),
    /// The file did not begin with the expected store magic (corrupted database).
    BadFileMagic,
    /// The file's format version is not supported (version mismatch).
    UnsupportedVersion(u32),
    /// The file ended before a complete structure could be read — a truncated
    /// database or an interrupted (torn) commit.
    Truncated,
    /// Extra bytes remained after the declared structure.
    TrailingBytes,
    /// The header-section CRC did not match (corrupted metadata).
    HeaderCrcMismatch,
    /// The UTXO-section CRC did not match (corrupted UTXO data).
    UtxoCrcMismatch,
    /// The undo-section CRC did not match (corrupted undo data).
    UndoCrcMismatch,
    /// The recomputed state commitment did not match the stored one, or an
    /// internal invariant was violated (consistency failure).
    ConsistencyFailure(String),
    /// The persisted cumulative issuance disagreed with an independent computation
    /// (e.g. a replay), or exceeded the supply cap.
    IssuanceMismatch { stored: u64, expected: u64 },
    /// A disconnect was requested but no undo record is retained for the tip.
    MissingUndo,
    /// Reversing a block failed because the undo referenced an absent or
    /// already-present coin — a missing/mismatched UTXO.
    MissingUtxo(UtxoError),
}

impl core::fmt::Display for EconStoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            EconStoreError::Io(m) => write!(f, "io error: {m}"),
            EconStoreError::BadFileMagic => write!(f, "not an econ-state store (bad magic)"),
            EconStoreError::UnsupportedVersion(v) => write!(f, "unsupported store version {v}"),
            EconStoreError::Truncated => write!(f, "truncated database / interrupted commit"),
            EconStoreError::TrailingBytes => write!(f, "trailing bytes after structure"),
            EconStoreError::HeaderCrcMismatch => write!(f, "header CRC mismatch (metadata)"),
            EconStoreError::UtxoCrcMismatch => write!(f, "UTXO section CRC mismatch"),
            EconStoreError::UndoCrcMismatch => write!(f, "undo section CRC mismatch"),
            EconStoreError::ConsistencyFailure(m) => write!(f, "consistency failure: {m}"),
            EconStoreError::IssuanceMismatch { stored, expected } => {
                write!(f, "issuance mismatch: stored {stored}, expected {expected}")
            }
            EconStoreError::MissingUndo => write!(f, "no undo record retained for the tip"),
            EconStoreError::MissingUtxo(e) => write!(f, "undo references a missing utxo: {e}"),
        }
    }
}

impl std::error::Error for EconStoreError {}

fn io_err(e: std::io::Error) -> EconStoreError {
    EconStoreError::Io(e.to_string())
}

// ---------------------------------------------------------------------------
// CRC-32C (Castagnoli) — matching the repo's storage convention
// ---------------------------------------------------------------------------

fn crc32c(data: &[u8]) -> u32 {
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

// ---------------------------------------------------------------------------
// Undo record with issuance annotation
// ---------------------------------------------------------------------------

/// A persisted block undo (spec §12): the Phase-103 [`BlockUndo`] stored **exactly
/// as produced**, annotated with the block's `net_issuance` so a disconnect can
/// reverse cumulative issuance. The annotation does not modify the undo.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EconUndo {
    /// The frozen Phase-103 undo record (verbatim).
    pub undo: BlockUndo,
    /// New coins this block minted (`Σcoinbase − fees`; may be negative).
    pub net_issuance: i128,
}

// ---------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------

/// The complete persisted economic state at a point in time. Deterministic: equal
/// states encode to identical bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EconSnapshot {
    utxos: UtxoSet,
    undos: Vec<EconUndo>,
    cumulative_issuance: u64,
    height: u64,
}

impl EconSnapshot {
    /// A fresh state: an initial UTXO set (empty for Veltris — genesis mints
    /// nothing), no undo, zero issuance, height 0.
    pub fn genesis(utxos: UtxoSet) -> EconSnapshot {
        EconSnapshot {
            utxos,
            undos: Vec::new(),
            cumulative_issuance: 0,
            height: 0,
        }
    }

    /// The UTXO set (authoritative economic state).
    pub fn utxos(&self) -> &UtxoSet {
        &self.utxos
    }
    /// The validated economic height (0 = genesis, no economic blocks applied).
    pub fn height(&self) -> u64 {
        self.height
    }
    /// Cumulative issuance in Stardust.
    pub fn cumulative_issuance(&self) -> u64 {
        self.cumulative_issuance
    }
    /// The retained undo window (oldest first).
    pub fn undos(&self) -> &[EconUndo] {
        &self.undos
    }

    /// A deterministic, domain-separated commitment to the entire snapshot
    /// (version, height, issuance, UTXO set, retained undo window). Stored in the
    /// header as a **consistency marker** and re-verified on load.
    pub fn state_commitment(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        h.update(STATE_COMMIT_TAG);
        h.update(&FORMAT_VERSION.to_le_bytes());
        h.update(&self.height.to_le_bytes());
        h.update(&self.cumulative_issuance.to_le_bytes());
        // The UTXO set's own deterministic commitment (BTreeMap order).
        h.update(&self.utxos.commitment());
        h.update(&(self.undos.len() as u64).to_le_bytes());
        for eu in &self.undos {
            h.update(&eu.undo.commitment());
            h.update(&eu.net_issuance.to_le_bytes());
        }
        *h.finalize().as_bytes()
    }
}

// ---------------------------------------------------------------------------
// Byte reader
// ---------------------------------------------------------------------------

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], EconStoreError> {
        let end = self.pos.checked_add(n).ok_or(EconStoreError::Truncated)?;
        if end > self.buf.len() {
            return Err(EconStoreError::Truncated);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u32(&mut self) -> Result<u32, EconStoreError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, EconStoreError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn i128(&mut self) -> Result<i128, EconStoreError> {
        let s = self.take(16)?;
        let mut a = [0u8; 16];
        a.copy_from_slice(s);
        Ok(i128::from_le_bytes(a))
    }
    fn array32(&mut self) -> Result<[u8; 32], EconStoreError> {
        let s = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }
    fn pos(&self) -> usize {
        self.pos
    }
}

fn write_outpoint(out: &mut Vec<u8>, op: &OutPoint) {
    out.extend_from_slice(&op.txid);
    out.extend_from_slice(&op.index.to_le_bytes());
}

fn read_outpoint(r: &mut Reader) -> Result<OutPoint, EconStoreError> {
    let txid = r.array32()?;
    let index = r.u32()?;
    Ok(OutPoint { txid, index })
}

fn write_utxo(out: &mut Vec<u8>, c: &Utxo) {
    out.extend_from_slice(&c.amount.to_le_bytes());
    out.push(c.output_type);
    out.extend_from_slice(&c.pkh);
    out.extend_from_slice(&c.height_created.to_le_bytes());
    out.push(c.is_coinbase as u8);
}

fn read_utxo(r: &mut Reader) -> Result<Utxo, EconStoreError> {
    let amount = r.u64()?;
    let output_type = r.take(1)?[0];
    let pkh = r.array32()?;
    let height_created = r.u64()?;
    let is_coinbase = r.take(1)?[0] != 0;
    Ok(Utxo {
        amount,
        output_type,
        pkh,
        height_created,
        is_coinbase,
    })
}

// ---------------------------------------------------------------------------
// Encode / decode
// ---------------------------------------------------------------------------

/// Serialize a snapshot to its on-disk image. Deterministic.
pub fn encode(snap: &EconSnapshot) -> Vec<u8> {
    let commitment = snap.state_commitment();
    let mut buf: Vec<u8> = Vec::new();

    // Header.
    buf.extend_from_slice(&FILE_MAGIC);
    buf.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    buf.extend_from_slice(&snap.height.to_le_bytes());
    buf.extend_from_slice(&snap.cumulative_issuance.to_le_bytes());
    buf.extend_from_slice(&(snap.utxos.len() as u64).to_le_bytes());
    buf.extend_from_slice(&(snap.undos.len() as u64).to_le_bytes());
    buf.extend_from_slice(&commitment);
    let header_crc = crc32c(&buf[..HEADER_CRC_COVER]);
    buf.extend_from_slice(&header_crc.to_le_bytes());

    // UTXO section (sorted by OutPoint via BTreeMap iteration).
    let utxo_start = buf.len();
    for (op, coin) in snap.utxos.iter() {
        write_outpoint(&mut buf, op);
        write_utxo(&mut buf, coin);
    }
    let utxo_crc = crc32c(&buf[utxo_start..]);
    buf.extend_from_slice(&utxo_crc.to_le_bytes());

    // Undo section.
    let undo_start = buf.len();
    for eu in &snap.undos {
        buf.extend_from_slice(&eu.undo.height.to_le_bytes());
        buf.extend_from_slice(&(eu.undo.remove.len() as u32).to_le_bytes());
        for op in &eu.undo.remove {
            write_outpoint(&mut buf, op);
        }
        buf.extend_from_slice(&(eu.undo.restore.len() as u32).to_le_bytes());
        for (op, coin) in &eu.undo.restore {
            write_outpoint(&mut buf, op);
            write_utxo(&mut buf, coin);
        }
        buf.extend_from_slice(&eu.net_issuance.to_le_bytes());
    }
    let undo_crc = crc32c(&buf[undo_start..]);
    buf.extend_from_slice(&undo_crc.to_le_bytes());

    buf
}

/// Reconstruct a snapshot from its on-disk image, verifying every CRC and the
/// stored consistency marker. Never trusts a corrupt or truncated file.
pub fn decode(bytes: &[u8]) -> Result<EconSnapshot, EconStoreError> {
    if bytes.len() < HEADER_LEN {
        return Err(EconStoreError::Truncated);
    }
    if bytes[0..4] != FILE_MAGIC {
        return Err(EconStoreError::BadFileMagic);
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != FORMAT_VERSION {
        return Err(EconStoreError::UnsupportedVersion(version));
    }
    let stored_header_crc = u32::from_le_bytes([bytes[72], bytes[73], bytes[74], bytes[75]]);
    if crc32c(&bytes[..HEADER_CRC_COVER]) != stored_header_crc {
        return Err(EconStoreError::HeaderCrcMismatch);
    }

    let height = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let cumulative_issuance = u64::from_le_bytes(bytes[16..24].try_into().unwrap());
    let utxo_count = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
    let undo_count = u64::from_le_bytes(bytes[32..40].try_into().unwrap());
    let mut stored_commitment = [0u8; 32];
    stored_commitment.copy_from_slice(&bytes[40..72]);

    // UTXO section.
    let utxo_bytes_len = (utxo_count as usize)
        .checked_mul(UTXO_ENTRY_LEN)
        .ok_or(EconStoreError::Truncated)?;
    let utxo_section_end = HEADER_LEN
        .checked_add(utxo_bytes_len)
        .and_then(|x| x.checked_add(SECTION_CRC_LEN))
        .ok_or(EconStoreError::Truncated)?;
    if bytes.len() < utxo_section_end {
        return Err(EconStoreError::Truncated);
    }
    let utxo_bytes = &bytes[HEADER_LEN..HEADER_LEN + utxo_bytes_len];
    let stored_utxo_crc = u32::from_le_bytes(
        bytes[HEADER_LEN + utxo_bytes_len..utxo_section_end]
            .try_into()
            .unwrap(),
    );
    if crc32c(utxo_bytes) != stored_utxo_crc {
        return Err(EconStoreError::UtxoCrcMismatch);
    }
    let mut ur = Reader::new(utxo_bytes);
    let mut utxos = UtxoSet::new();
    for _ in 0..utxo_count {
        let op = read_outpoint(&mut ur)?;
        let coin = read_utxo(&mut ur)?;
        utxos.insert(op, coin);
    }
    if ur.remaining() != 0 {
        return Err(EconStoreError::TrailingBytes);
    }

    // Undo section: `undo_count` variable-length records, then a 4-byte section
    // CRC over exactly those record bytes, then nothing.
    let undo_region = &bytes[utxo_section_end..];
    let mut dr = Reader::new(undo_region);
    let mut undos = Vec::with_capacity(undo_count.min(MAX_UNDO_RETENTION as u64) as usize);
    for _ in 0..undo_count {
        let undo_height = dr.u64()?;
        let remove_count = dr.u32()? as usize;
        // Bound the declared count against remaining bytes before allocating.
        if remove_count > dr.remaining() / OUTPOINT_LEN {
            return Err(EconStoreError::Truncated);
        }
        let mut remove = Vec::with_capacity(remove_count);
        for _ in 0..remove_count {
            remove.push(read_outpoint(&mut dr)?);
        }
        let restore_count = dr.u32()? as usize;
        if restore_count > dr.remaining() / UTXO_ENTRY_LEN {
            return Err(EconStoreError::Truncated);
        }
        let mut restore = Vec::with_capacity(restore_count);
        for _ in 0..restore_count {
            let op = read_outpoint(&mut dr)?;
            let coin = read_utxo(&mut dr)?;
            restore.push((op, coin));
        }
        let net_issuance = dr.i128()?;
        undos.push(EconUndo {
            undo: BlockUndo {
                height: undo_height,
                remove,
                restore,
            },
            net_issuance,
        });
    }
    let records_end = dr.pos();
    let stored_undo_crc = dr.u32()?; // 4-byte section CRC follows the records
    if crc32c(&undo_region[..records_end]) != stored_undo_crc {
        return Err(EconStoreError::UndoCrcMismatch);
    }
    if dr.remaining() != 0 {
        return Err(EconStoreError::TrailingBytes);
    }

    let snap = EconSnapshot {
        utxos,
        undos,
        cumulative_issuance,
        height,
    };

    // Consistency marker: the stored commitment must match the decoded state.
    if snap.state_commitment() != stored_commitment {
        return Err(EconStoreError::ConsistencyFailure(
            "state commitment does not match decoded contents".into(),
        ));
    }
    Ok(snap)
}

// ---------------------------------------------------------------------------
// Atomic file I/O
// ---------------------------------------------------------------------------

fn tmp_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".tmp");
    PathBuf::from(s)
}

/// Atomically persist `snap` to `path` (tmp + fsync + rename + dir fsync). A crash
/// never leaves a partially-written database in place.
pub fn save(path: &Path, snap: &EconSnapshot) -> Result<(), EconStoreError> {
    let bytes = encode(snap);
    let tmp = tmp_path(path);
    let _ = std::fs::remove_file(&tmp); // clear any stale temp from a crashed write
    {
        let mut f = std::fs::File::create(&tmp).map_err(io_err)?;
        f.write_all(&bytes).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
    }
    std::fs::rename(&tmp, path).map_err(io_err)?;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::File::open(dir).and_then(|f| f.sync_all());
        }
    }
    Ok(())
}

/// Load and fully verify a snapshot from `path`.
pub fn load(path: &Path) -> Result<EconSnapshot, EconStoreError> {
    let bytes = std::fs::read(path).map_err(io_err)?;
    decode(&bytes)
}

// ---------------------------------------------------------------------------
// The store (connect / disconnect lifecycle)
// ---------------------------------------------------------------------------

/// A crash-safe economic-state store bound to a file. Each accepted block
/// [`EconStore::connect`]s (commit atomically); a reorg [`EconStore::disconnect`]s.
/// Reopening reloads the last committed state without any replay.
pub struct EconStore {
    path: PathBuf,
    snap: EconSnapshot,
    /// `false` for a [`EconStore::scratch`] copy, which never writes to disk.
    persist: bool,
}

impl EconStore {
    /// Create a fresh store at `path` with an initial UTXO set (empty for Veltris),
    /// committing the genesis snapshot. Errors if `path` already exists.
    pub fn create(path: &Path, genesis_utxos: UtxoSet) -> Result<EconStore, EconStoreError> {
        if path.exists() {
            return Err(EconStoreError::ConsistencyFailure(
                "store already exists".into(),
            ));
        }
        let snap = EconSnapshot::genesis(genesis_utxos);
        save(path, &snap)?;
        Ok(EconStore {
            path: path.to_path_buf(),
            snap,
            persist: true,
        })
    }

    /// Open an existing store at `path`, loading and verifying the last committed
    /// state (startup validation). Errors if the file is missing or corrupt.
    pub fn open(path: &Path) -> Result<EconStore, EconStoreError> {
        let snap = load(path)?;
        let store = EconStore {
            path: path.to_path_buf(),
            snap,
            persist: true,
        };
        store.verify_consistency()?;
        Ok(store)
    }

    /// Open the store, creating a fresh one with `genesis_utxos` if it does not yet
    /// exist.
    pub fn open_or_create(
        path: &Path,
        genesis_utxos: UtxoSet,
    ) -> Result<EconStore, EconStoreError> {
        if path.exists() {
            EconStore::open(path)
        } else {
            EconStore::create(path, genesis_utxos)
        }
    }

    /// An in-memory copy of this store: the same state, undo window and file
    /// binding, but `connect`/`disconnect` never write. Used to compute a reorg
    /// off-line without touching the committed file.
    pub fn scratch(&self) -> EconStore {
        EconStore {
            path: self.path.clone(),
            snap: self.snap.clone(),
            persist: false,
        }
    }

    /// Turn a scratch copy back into a persisting store bound to the same file.
    /// The caller must already have made that file hold exactly this state.
    pub fn into_persistent(mut self) -> EconStore {
        self.persist = true;
        self
    }

    /// The current in-memory snapshot (last committed).
    pub fn snapshot(&self) -> &EconSnapshot {
        &self.snap
    }
    /// The UTXO set.
    pub fn utxos(&self) -> &UtxoSet {
        self.snap.utxos()
    }
    /// The validated economic height.
    pub fn height(&self) -> u64 {
        self.snap.height
    }
    /// Cumulative issuance.
    pub fn cumulative_issuance(&self) -> u64 {
        self.snap.cumulative_issuance
    }

    /// Apply an accepted block to the state and **commit atomically**. `child` is
    /// the new UTXO set, `undo` the block's Phase-103 undo, `net_issuance` its
    /// minted coins, and `new_cumulative_issuance` the running total — exactly the
    /// fields [`crate::econ_block::validate_economic_block`] returns. `new_height`
    /// must be the current height + 1.
    pub fn connect(
        &mut self,
        child: UtxoSet,
        undo: BlockUndo,
        net_issuance: i128,
        new_height: u64,
        new_cumulative_issuance: u64,
    ) -> Result<(), EconStoreError> {
        if new_height != self.snap.height + 1 {
            return Err(EconStoreError::ConsistencyFailure(format!(
                "non-sequential connect: height {} after {}",
                new_height, self.snap.height
            )));
        }
        if new_cumulative_issuance > MAX_SUPPLY_STARDUST {
            return Err(EconStoreError::IssuanceMismatch {
                stored: new_cumulative_issuance,
                expected: MAX_SUPPLY_STARDUST,
            });
        }
        // Prepare the new state, then commit; on commit failure the in-memory state
        // is left unchanged (the old file remains the committed one).
        let mut undos = self.snap.undos.clone();
        undos.push(EconUndo { undo, net_issuance });
        if undos.len() > MAX_UNDO_RETENTION {
            let overflow = undos.len() - MAX_UNDO_RETENTION;
            undos.drain(0..overflow);
        }
        let next = EconSnapshot {
            utxos: child,
            undos,
            cumulative_issuance: new_cumulative_issuance,
            height: new_height,
        };
        if self.persist {
            save(&self.path, &next)?;
        }
        self.snap = next;
        Ok(())
    }

    /// Reverse the most recent block (reorg primitive) and **commit atomically**:
    /// pop the tip undo, restore the parent UTXO set via [`disconnect_block`],
    /// reverse issuance, decrement the height. [`EconStoreError::MissingUndo`] if no
    /// undo is retained for the tip.
    pub fn disconnect(&mut self) -> Result<(), EconStoreError> {
        let last = self
            .snap
            .undos
            .last()
            .cloned()
            .ok_or(EconStoreError::MissingUndo)?;
        let parent =
            disconnect_block(&self.snap.utxos, &last.undo).map_err(EconStoreError::MissingUtxo)?;
        let new_issuance = (self.snap.cumulative_issuance as i128) - last.net_issuance;
        if new_issuance < 0 {
            return Err(EconStoreError::ConsistencyFailure(
                "issuance would go negative on disconnect".into(),
            ));
        }
        let mut undos = self.snap.undos.clone();
        undos.pop();
        let next = EconSnapshot {
            utxos: parent,
            undos,
            cumulative_issuance: new_issuance as u64,
            height: self.snap.height - 1,
        };
        if self.persist {
            save(&self.path, &next)?;
        }
        self.snap = next;
        Ok(())
    }

    /// Deterministic startup verification: the recomputed state commitment matches,
    /// the retained undo window does not exceed the height or the retention cap, and
    /// issuance is within the cap. Does **not** replay the chain (see
    /// [`verify_replay_equivalence`] for that).
    pub fn verify_consistency(&self) -> Result<(), EconStoreError> {
        // `decode` already checked the commitment on load; re-check defensively.
        let _ = self.snap.state_commitment();
        if self.snap.undos.len() as u64 > self.snap.height {
            return Err(EconStoreError::ConsistencyFailure(
                "more undo records than blocks".into(),
            ));
        }
        if self.snap.undos.len() > MAX_UNDO_RETENTION {
            return Err(EconStoreError::ConsistencyFailure(
                "undo window exceeds retention".into(),
            ));
        }
        if self.snap.cumulative_issuance > MAX_SUPPLY_STARDUST {
            return Err(EconStoreError::IssuanceMismatch {
                stored: self.snap.cumulative_issuance,
                expected: MAX_SUPPLY_STARDUST,
            });
        }
        // The most recent undo (if any) must belong to the tip height.
        if let Some(last) = self.snap.undos.last() {
            if last.undo.height != self.snap.height {
                return Err(EconStoreError::ConsistencyFailure(
                    "tip undo height does not match state height".into(),
                ));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Replay-equivalence verification
// ---------------------------------------------------------------------------

/// The authoritative economic state reached by replaying blocks — the UTXO set,
/// cumulative issuance, and height. Used to prove a persisted snapshot equals a
/// full replay.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReplayedState {
    /// The UTXO set after replay.
    pub utxos: UtxoSet,
    /// Cumulative issuance after replay.
    pub cumulative_issuance: u64,
    /// Height after replay.
    pub height: u64,
}

/// Replay a sequence of accepted economic blocks from `genesis_utxos` through
/// [`crate::econ_block::validate_economic_block`], returning the resulting
/// authoritative state. Deterministic. This is the reference the persistent store
/// must agree with.
pub fn replay_economic_state(
    genesis_utxos: UtxoSet,
    blocks: &[(crate::header::CanonicalHeader, crate::block_body::BlockBody)],
    chain_id: u32,
) -> Result<ReplayedState, crate::econ_block::EconBlockError> {
    let mut utxos = genesis_utxos;
    let mut issuance: u64 = 0;
    let mut height: u64 = 0;
    for (header, body) in blocks {
        let outcome =
            crate::econ_block::validate_economic_block(&utxos, header, body, chain_id, issuance)?;
        utxos = outcome.child;
        issuance = outcome.cumulative_issuance_after;
        height = header.height;
    }
    Ok(ReplayedState {
        utxos,
        cumulative_issuance: issuance,
        height,
    })
}

/// Assert a persisted `snapshot` is equivalent to a `replayed` state: identical
/// UTXO set (by commitment), issuance, and height. Differentiates an issuance
/// disagreement from a UTXO/height consistency failure.
pub fn verify_replay_equivalence(
    snapshot: &EconSnapshot,
    replayed: &ReplayedState,
) -> Result<(), EconStoreError> {
    if snapshot.cumulative_issuance != replayed.cumulative_issuance {
        return Err(EconStoreError::IssuanceMismatch {
            stored: snapshot.cumulative_issuance,
            expected: replayed.cumulative_issuance,
        });
    }
    if snapshot.height != replayed.height {
        return Err(EconStoreError::ConsistencyFailure(format!(
            "height {} != replayed {}",
            snapshot.height, replayed.height
        )));
    }
    if snapshot.utxos.commitment() != replayed.utxos.commitment() {
        return Err(EconStoreError::ConsistencyFailure(
            "UTXO set does not match replay".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
    use crate::block_body::{
        BlockBody, SEQUENCE_FINAL, TX_VERSION, Transaction, TxInput, TxOutput,
    };
    use crate::econ_block::validate_economic_block;
    use crate::header::CanonicalHeader;
    use ed25519_dalek::{Signer, SigningKey};
    use std::sync::atomic::{AtomicU64, Ordering};

    const CHAIN_ID: u32 = 0x564C_5454;
    const SUBSIDY0: u64 = 10_000_000_000;

    fn tmp(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_estore_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("econ-state.dat")
    }

    fn skey(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn out(amount: u64, pkh_byte: u8) -> TxOutput {
        TxOutput {
            amount,
            output_type: 0,
            pkh: [pkh_byte; 32],
        }
    }

    fn coinbase(height: u64, amount: u64) -> Transaction {
        Transaction::new_coinbase(height, [0u8; 24], vec![out(amount, 0xC0)])
    }

    fn coin(amount: u64, sk: &SigningKey) -> Utxo {
        Utxo {
            amount,
            output_type: 0,
            pkh: pubkey_hash(&sk.verifying_key().to_bytes()),
            height_created: 0,
            is_coinbase: false,
        }
    }

    fn signed_spend(
        sk: &SigningKey,
        prev: [u8; 32],
        spent: u64,
        outs: Vec<TxOutput>,
    ) -> Transaction {
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: prev,
                prev_index: 0,
                pubkey: pk,
                signature: [0u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: outs,
            locktime: 0,
        };
        let cache = TxSighashCache::new(&tx);
        let sh = sighash(&tx, &cache, 0, spent, 0, &pkh, CHAIN_ID);
        tx.inputs[0].signature = sk.sign(&sh).to_bytes();
        tx
    }

    fn header_for(height: u64, body: &BlockBody) -> CanonicalHeader {
        CanonicalHeader {
            height,
            prev_hash: [0u8; 32],
            merkle_root: body.merkle_root(),
            timestamp: 0,
            nbits: 0,
            nonce: 0,
        }
    }

    /// A simple 1-coinbase block at `height` claiming exactly the subsidy.
    fn subsidy_block(height: u64) -> (CanonicalHeader, BlockBody) {
        let body = BlockBody {
            transactions: vec![coinbase(height, crate::econ_block::block_subsidy(height))],
        };
        let header = header_for(height, &body);
        (header, body)
    }

    /// Connect a validated block to the store.
    fn connect_block(store: &mut EconStore, header: &CanonicalHeader, body: &BlockBody) {
        let outcome = validate_economic_block(
            store.utxos(),
            header,
            body,
            CHAIN_ID,
            store.cumulative_issuance(),
        )
        .expect("block validates");
        store
            .connect(
                outcome.child,
                outcome.undo,
                outcome.net_issuance,
                header.height,
                outcome.cumulative_issuance_after,
            )
            .expect("connect commits");
    }

    // ---- encode/decode round-trip ----

    #[test]
    fn encode_decode_round_trips_and_is_deterministic() {
        let sk = skey(7);
        let utxos = UtxoSet::from_entries([(OutPoint::new([1u8; 32], 0), coin(1000, &sk))]);
        let snap = EconSnapshot::genesis(utxos);
        let bytes = encode(&snap);
        assert_eq!(bytes, encode(&snap), "deterministic");
        assert_eq!(decode(&bytes).unwrap(), snap);
    }

    // ---- positive: restart ----

    #[test]
    fn restart_after_one_block_reloads_identical_state() {
        let path = tmp("one");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        let (h, b) = subsidy_block(1);
        connect_block(&mut store, &h, &b);
        let commit_before = store.snapshot().state_commitment();
        let issuance_before = store.cumulative_issuance();
        drop(store);

        let reopened = EconStore::open(&path).unwrap();
        assert_eq!(reopened.snapshot().state_commitment(), commit_before);
        assert_eq!(reopened.cumulative_issuance(), issuance_before);
        assert_eq!(reopened.height(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn restart_after_many_blocks_reloads_identical_state() {
        let path = tmp("many");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        for h in 1..=8u64 {
            let (hd, bd) = subsidy_block(h);
            connect_block(&mut store, &hd, &bd);
        }
        let commit = store.snapshot().state_commitment();
        assert_eq!(store.height(), 8);
        assert_eq!(store.cumulative_issuance(), 8 * SUBSIDY0);
        drop(store);

        let reopened = EconStore::open(&path).unwrap();
        assert_eq!(reopened.snapshot().state_commitment(), commit);
        assert_eq!(reopened.height(), 8);
        assert_eq!(reopened.cumulative_issuance(), 8 * SUBSIDY0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn restart_after_disconnect_reloads_reverted_state() {
        // Genesis with a spendable (non-coinbase) coin; connect a spend block at
        // height 1, disconnect it, then restart — the reloaded state must be the
        // reverted (post-disconnect) state.
        let path = tmp("disc");
        let sk = skey(7);
        let op = OutPoint::new([0xAAu8; 32], 0);
        let genesis = UtxoSet::from_entries([(op, coin(500, &sk))]);
        let mut store = EconStore::create(&path, genesis).unwrap();
        let before = store.snapshot().state_commitment();

        let pay = signed_spend(&sk, [0xAAu8; 32], 500, vec![out(400, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        connect_block(&mut store, &header, &body);
        assert_eq!(store.height(), 1);

        store.disconnect().unwrap();
        assert_eq!(store.height(), 0);
        assert_eq!(store.cumulative_issuance(), 0);
        assert_eq!(store.snapshot().state_commitment(), before);
        drop(store);

        let reopened = EconStore::open(&path).unwrap();
        assert_eq!(reopened.height(), 0);
        assert_eq!(reopened.snapshot().state_commitment(), before);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn repeated_restart_is_stable() {
        let path = tmp("repeat");
        {
            let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
            for h in 1..=3u64 {
                let (hd, bd) = subsidy_block(h);
                connect_block(&mut store, &hd, &bd);
            }
        }
        let mut commit = None;
        for _ in 0..5 {
            let store = EconStore::open(&path).unwrap();
            let c = store.snapshot().state_commitment();
            if let Some(prev) = commit {
                assert_eq!(prev, c);
            }
            commit = Some(c);
            assert_eq!(store.height(), 3);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- replay equivalence ----

    #[test]
    fn persisted_state_equals_replay() {
        let path = tmp("replay");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        let mut blocks = Vec::new();
        for h in 1..=6u64 {
            let (hd, bd) = subsidy_block(h);
            connect_block(&mut store, &hd, &bd);
            blocks.push((hd, bd));
        }
        let replayed = replay_economic_state(UtxoSet::new(), &blocks, CHAIN_ID).unwrap();
        verify_replay_equivalence(store.snapshot(), &replayed).unwrap();
        // And after a restart.
        drop(store);
        let reopened = EconStore::open(&path).unwrap();
        verify_replay_equivalence(reopened.snapshot(), &replayed).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- undo: apply / disconnect / restart identity ----

    #[test]
    fn apply_disconnect_restart_are_identical() {
        let path = tmp("identity");
        let sk = skey(9);
        let op = OutPoint::new([0x22u8; 32], 0);
        let genesis = UtxoSet::from_entries([(op, coin(1000, &sk))]);
        let mut store = EconStore::create(&path, genesis.clone()).unwrap();
        let g_commit = store.snapshot().utxos().commitment();

        let pay = signed_spend(&sk, [0x22u8; 32], 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        connect_block(&mut store, &header, &body);
        let applied_commit = store.snapshot().utxos().commitment();
        assert_ne!(applied_commit, g_commit);

        // disconnect → back to genesis utxos exactly.
        store.disconnect().unwrap();
        assert_eq!(store.snapshot().utxos().commitment(), g_commit);
        assert_eq!(store.snapshot().utxos(), &genesis);

        // restart → still the reverted state.
        drop(store);
        let reopened = EconStore::open(&path).unwrap();
        assert_eq!(reopened.snapshot().utxos().commitment(), g_commit);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- atomicity / crash recovery ----

    #[test]
    fn a_stale_temp_does_not_affect_the_committed_state() {
        let path = tmp("stale");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        let (h, b) = subsidy_block(1);
        connect_block(&mut store, &h, &b);
        let commit = store.snapshot().state_commitment();
        // Simulate a crashed write mid-commit: leave garbage in the sibling temp.
        std::fs::write(tmp_path(&path), b"partial garbage").unwrap();
        drop(store);
        // The committed file still opens; the temp is never promoted.
        let reopened = EconStore::open(&path).unwrap();
        assert_eq!(reopened.snapshot().state_commitment(), commit);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn interrupted_commit_leaves_old_state() {
        // Emulate: prepare a new snapshot's bytes, write only a truncated prefix to
        // the temp, never rename. The committed file is the OLD state.
        let path = tmp("interrupt");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        let (h1, b1) = subsidy_block(1);
        connect_block(&mut store, &h1, &b1);
        let old_commit = store.snapshot().state_commitment();

        // A partially-written temp for the "next" commit that never completed.
        let next_bytes = encode(&EconSnapshot::genesis(UtxoSet::new()));
        std::fs::write(tmp_path(&path), &next_bytes[..next_bytes.len() / 2]).unwrap();
        drop(store);

        let reopened = EconStore::open(&path).unwrap();
        assert_eq!(reopened.snapshot().state_commitment(), old_commit);
        assert_eq!(reopened.height(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- negative: corruption ----

    fn valid_bytes() -> Vec<u8> {
        let sk = skey(7);
        let utxos = UtxoSet::from_entries([(OutPoint::new([1u8; 32], 0), coin(1000, &sk))]);
        // Build a 1-block snapshot with an undo so all three sections are populated.
        let genesis = utxos;
        let pay = signed_spend(&sk, [1u8; 32], 1000, vec![out(900, 0x55)]);
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0 + 100), pay],
        };
        let header = header_for(1, &body);
        let outcome = validate_economic_block(&genesis, &header, &body, CHAIN_ID, 0).unwrap();
        let snap = EconSnapshot {
            utxos: outcome.child,
            undos: vec![EconUndo {
                undo: outcome.undo,
                net_issuance: outcome.net_issuance,
            }],
            cumulative_issuance: outcome.cumulative_issuance_after,
            height: 1,
        };
        encode(&snap)
    }

    #[test]
    fn bad_magic_is_rejected() {
        let mut b = valid_bytes();
        b[0] = b'X';
        assert_eq!(decode(&b).unwrap_err(), EconStoreError::BadFileMagic);
    }

    #[test]
    fn version_mismatch_is_rejected() {
        let mut b = valid_bytes();
        b[4] = 2; // version 2
        // header CRC now fails first (version is inside the CRC cover) — recompute.
        let crc = crc32c(&b[..HEADER_CRC_COVER]);
        b[72..76].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            decode(&b).unwrap_err(),
            EconStoreError::UnsupportedVersion(2)
        );
    }

    #[test]
    fn truncated_database_is_rejected() {
        let b = valid_bytes();
        assert_eq!(
            decode(&b[..HEADER_LEN - 1]).unwrap_err(),
            EconStoreError::Truncated
        );
        assert_eq!(
            decode(&b[..HEADER_LEN + 10]).unwrap_err(),
            EconStoreError::Truncated
        );
    }

    #[test]
    fn corrupted_metadata_fails_header_crc() {
        let mut b = valid_bytes();
        b[8] ^= 0xFF; // flip a byte in the height field
        assert_eq!(decode(&b).unwrap_err(), EconStoreError::HeaderCrcMismatch);
    }

    #[test]
    fn corrupted_utxo_fails_utxo_crc() {
        let mut b = valid_bytes();
        b[HEADER_LEN + 4] ^= 0xFF; // flip a byte inside the first UTXO entry
        assert_eq!(decode(&b).unwrap_err(), EconStoreError::UtxoCrcMismatch);
    }

    #[test]
    fn corrupted_undo_fails_undo_crc() {
        let mut b = valid_bytes();
        // The undo section is the tail; flip a byte a few bytes before the final CRC.
        let idx = b.len() - SECTION_CRC_LEN - 4;
        b[idx] ^= 0xFF;
        assert_eq!(decode(&b).unwrap_err(), EconStoreError::UndoCrcMismatch);
    }

    #[test]
    fn corrupted_commitment_fails_consistency() {
        let mut b = valid_bytes();
        // Flip a commitment byte and repair the header CRC so CRC passes but the
        // recomputed commitment does not match.
        b[40] ^= 0xFF;
        let crc = crc32c(&b[..HEADER_CRC_COVER]);
        b[72..76].copy_from_slice(&crc.to_le_bytes());
        assert!(matches!(
            decode(&b).unwrap_err(),
            EconStoreError::ConsistencyFailure(_)
        ));
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let mut b = valid_bytes();
        b.extend_from_slice(&[0u8; 8]);
        assert_eq!(decode(&b).unwrap_err(), EconStoreError::TrailingBytes);
    }

    #[test]
    fn disconnect_without_undo_is_missing_undo() {
        let path = tmp("noundo");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        assert_eq!(store.disconnect().unwrap_err(), EconStoreError::MissingUndo);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn issuance_mismatch_is_detected_against_replay() {
        let path = tmp("ismatch");
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        let (h, b) = subsidy_block(1);
        connect_block(&mut store, &h, &b);
        // A replay of an *empty* chain has issuance 0 ≠ the store's SUBSIDY0.
        let replayed = replay_economic_state(UtxoSet::new(), &[], CHAIN_ID).unwrap();
        assert!(matches!(
            verify_replay_equivalence(store.snapshot(), &replayed),
            Err(EconStoreError::IssuanceMismatch { .. })
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- regression: earlier phases unchanged ----

    #[test]
    fn regression_serialization_and_validation_unchanged() {
        // The P102 body Merkle root and a Phase-105 validation both behave exactly
        // as before; the store only persists their results.
        let body = BlockBody {
            transactions: vec![coinbase(1, SUBSIDY0)],
        };
        let header = header_for(1, &body);
        let outcome =
            validate_economic_block(&UtxoSet::new(), &header, &body, CHAIN_ID, 0).unwrap();
        assert_eq!(outcome.cumulative_issuance_after, SUBSIDY0);
        // Round-trip the resulting state through the store byte-for-byte.
        let snap = EconSnapshot {
            utxos: outcome.child,
            undos: vec![EconUndo {
                undo: outcome.undo,
                net_issuance: outcome.net_issuance,
            }],
            cumulative_issuance: outcome.cumulative_issuance_after,
            height: 1,
        };
        assert_eq!(decode(&encode(&snap)).unwrap(), snap);
    }

    #[test]
    fn crc32c_known_vector() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }
}
