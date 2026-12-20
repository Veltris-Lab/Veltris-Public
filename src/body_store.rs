//! Durable, crash-safe persistence for canonical block bodies (Phase 109).
//!
//! **Storage only.** This module changes **no** consensus rule: the frozen header,
//! serialization, `txid`/`wtxid`, the Merkle algorithm, authorization, the UTXO
//! semantics, subsidy/issuance, economic validation, and reorganization are all
//! untouched. It persists validated [`crate::block_body::BlockBody`] bytes so a node
//! retains block bodies across restart and can drive the economic pipeline (and a
//! future networking layer) **without requiring bodies to be re-supplied**.
//!
//! # Identity
//!
//! A body is keyed **only** by its header's proof-of-work hash
//! ([`crate::block_validation::header_pow_hash`]) — the same block identity the rest
//! of the node uses. No second identifier is introduced. Because the header commits
//! the canonical body through its Merkle root, at most one canonical body can exist
//! for a given header.
//!
//! # On-disk format (little-endian; append-only log)
//!
//! ```text
//! file header (12 bytes, written once):
//!   0..4    file magic "VBSS"
//!   4..8    format version (= 1)
//!   8..12   header CRC-32C over bytes [0, 8)
//! then a sequence of records, each:
//!   0..4    record magic "VBRC"
//!   4..36   key = header_pow_hash (32 bytes)
//!   36..40  payload length (u32) = 92 (header) + body length
//!   40..40+payload   canonical 92-byte header ‖ serialized BlockBody
//!   ..+4    record CRC-32C over bytes [record_start, end of payload)
//! ```
//!
//! # Atomicity & recovery
//!
//! `store_body` **appends** a fully-formed, CRC-guarded record and `fsync`s it: a
//! crash mid-append leaves an incomplete final record (a *torn tail*) that fails its
//! CRC and is dropped on the next open — never a corrupt earlier record. `remove_body`
//! rewrites the whole log to a sibling `*.tmp`, `fsync`s, and atomically `rename`s it
//! over the target (the same strategy as [`crate::frozen_store`]/[`crate::econ_store`]).
//! On open, every record's CRC is verified; a torn tail is truncated away
//! (crash recovery); a corrupt file header, bad magic, or unsupported version is
//! **rejected** with a typed error — the loader never silently repairs earlier data.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::block_body::{BlockBody, BodyError, MAX_BLOCK_BODY_BYTES};
use crate::block_validation::header_pow_hash;
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::veltrishash::VeltrisHashParams;

const FILE_MAGIC: [u8; 4] = *b"VBSS"; // Veltris Block-body Store
const RECORD_MAGIC: [u8; 4] = *b"VBRC"; // Veltris Body ReCord
const FORMAT_VERSION: u32 = 1;

const FILE_HEADER_LEN: usize = 12; // magic(4) + version(4) + crc(4)
const FILE_HEADER_CRC_COVER: usize = 8; // header CRC is over bytes [0, 8)
const RECORD_PREFIX: usize = 40; // magic(4) + key(32) + payload_len(4)
const RECORD_CRC_LEN: usize = 4;
/// The largest a record payload can legitimately be: a full header plus the
/// maximum body. Used to reject absurd length fields before indexing.
const MAX_RECORD_PAYLOAD: usize = HEADER_LEN + MAX_BLOCK_BODY_BYTES;

/// A block identity (frozen header proof-of-work hash).
pub type HeaderId = [u8; 32];

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why storing, loading, removing, or verifying a block body failed. Every failure
/// class is distinct and typed; the loader never repairs corruption.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BodyStoreError {
    /// An I/O error (message form; `std::io::Error` is not comparable).
    Io(String),
    /// The file did not begin with the expected store magic (storage corruption).
    BadFileMagic,
    /// The file's format version is not supported (version mismatch).
    UnsupportedVersion(u32),
    /// The file ended before a complete structure could be read (a truncated file).
    Truncated,
    /// A record did not begin with the expected record magic (storage corruption).
    BadRecordMagic { offset: u64 },
    /// A record's CRC did not match (corruption of the record's bytes).
    CrcMismatch { offset: u64 },
    /// A stored body's Merkle root does not match its header's `merkle_root`.
    MerkleMismatch {
        key: HeaderId,
        header_root: [u8; 32],
        body_root: [u8; 32],
    },
    /// No body is stored for the requested header.
    MissingBody(HeaderId),
    /// A body already exists for this header (only one canonical body may exist).
    DuplicateBody(HeaderId),
    /// A record's payload was too short to contain the block header.
    HeaderMissing(HeaderId),
    /// A stored body's bytes are not a canonical block body (corruption).
    BadBody(BodyError),
    /// A structural inconsistency not covered by the classes above.
    Corruption(String),
}

impl core::fmt::Display for BodyStoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BodyStoreError::Io(m) => write!(f, "io error: {m}"),
            BodyStoreError::BadFileMagic => write!(f, "not a body store (bad magic)"),
            BodyStoreError::UnsupportedVersion(v) => write!(f, "unsupported store version {v}"),
            BodyStoreError::Truncated => write!(f, "truncated body-store file"),
            BodyStoreError::BadRecordMagic { offset } => {
                write!(f, "bad record magic at offset {offset}")
            }
            BodyStoreError::CrcMismatch { offset } => {
                write!(f, "record CRC mismatch at offset {offset}")
            }
            BodyStoreError::MerkleMismatch { .. } => {
                write!(f, "body Merkle root does not match header")
            }
            BodyStoreError::MissingBody(_) => write!(f, "no body stored for header"),
            BodyStoreError::DuplicateBody(_) => write!(f, "a body already exists for header"),
            BodyStoreError::HeaderMissing(_) => write!(f, "record too short to contain a header"),
            BodyStoreError::BadBody(e) => write!(f, "stored body is not canonical: {e}"),
            BodyStoreError::Corruption(m) => write!(f, "storage corruption: {m}"),
        }
    }
}

impl std::error::Error for BodyStoreError {}

fn io_err(e: std::io::Error) -> BodyStoreError {
    BodyStoreError::Io(e.to_string())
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

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

// ---------------------------------------------------------------------------
// Stored body
// ---------------------------------------------------------------------------

/// A block body loaded from the store, together with its identity and header. The
/// header is retained so the body↔header Merkle binding is independently verifiable.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StoredBody {
    /// The block identity (`header_pow_hash`).
    pub hash: HeaderId,
    /// The canonical 92-byte header.
    pub header: CanonicalHeader,
    /// The canonical block body.
    pub body: BlockBody,
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Configuration for a [`BodyStore`]: the backing file plus the network parameters
/// needed to derive a body's identity ([`header_pow_hash`]).
#[derive(Clone, Debug)]
pub struct BodyStoreConfig {
    /// Path to the body-store file.
    pub path: PathBuf,
    /// The network magic (part of the proof-of-work hash preimage).
    pub network_magic: u32,
    /// The VeltrisHash parameters (part of the proof-of-work hash).
    pub pow_params: VeltrisHashParams,
}

// ---------------------------------------------------------------------------
// Record encode / decode
// ---------------------------------------------------------------------------

/// Serialize one record for `key` over `header_bytes ‖ body_bytes`. Deterministic.
fn encode_record(key: &HeaderId, header_bytes: &[u8], body_bytes: &[u8]) -> Vec<u8> {
    let payload_len = header_bytes.len() + body_bytes.len();
    let mut r = Vec::with_capacity(RECORD_PREFIX + payload_len + RECORD_CRC_LEN);
    r.extend_from_slice(&RECORD_MAGIC);
    r.extend_from_slice(key);
    r.extend_from_slice(&(payload_len as u32).to_le_bytes());
    r.extend_from_slice(header_bytes);
    r.extend_from_slice(body_bytes);
    let crc = crc32c(&r); // over [magic .. end of payload]
    r.extend_from_slice(&crc.to_le_bytes());
    r
}

/// Deep-parse a single complete record slice, verifying its CRC and reconstructing
/// the header + body. `expected_key` is the key the caller looked it up under.
fn decode_record(rec: &[u8], expected_key: HeaderId) -> Result<StoredBody, BodyStoreError> {
    if rec.len() < RECORD_PREFIX + RECORD_CRC_LEN {
        return Err(BodyStoreError::Corruption(
            "record shorter than framing".into(),
        ));
    }
    if rec[0..4] != RECORD_MAGIC {
        return Err(BodyStoreError::BadRecordMagic { offset: 0 });
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&rec[4..36]);
    if key != expected_key {
        return Err(BodyStoreError::Corruption(
            "record key does not match the index".into(),
        ));
    }
    let payload_len = read_u32(rec, 36) as usize;
    let expected_total = RECORD_PREFIX + payload_len + RECORD_CRC_LEN;
    if rec.len() != expected_total {
        return Err(BodyStoreError::Corruption("record length mismatch".into()));
    }
    let crc_off = RECORD_PREFIX + payload_len;
    let stored_crc = read_u32(rec, crc_off);
    if crc32c(&rec[..crc_off]) != stored_crc {
        return Err(BodyStoreError::CrcMismatch { offset: 0 });
    }
    if payload_len < HEADER_LEN {
        return Err(BodyStoreError::HeaderMissing(key));
    }
    let header_bytes = &rec[RECORD_PREFIX..RECORD_PREFIX + HEADER_LEN];
    let body_bytes = &rec[RECORD_PREFIX + HEADER_LEN..crc_off];
    let header = CanonicalHeader::deserialize(header_bytes)
        .map_err(|_| BodyStoreError::HeaderMissing(key))?;
    let body = BlockBody::deserialize(body_bytes).map_err(BodyStoreError::BadBody)?;
    if body.merkle_root() != header.merkle_root {
        return Err(BodyStoreError::MerkleMismatch {
            key,
            header_root: header.merkle_root,
            body_root: body.merkle_root(),
        });
    }
    Ok(StoredBody {
        hash: key,
        header,
        body,
    })
}

/// The location of a record within the backing file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct RecordLoc {
    offset: u64,
    len: u64,
}

/// Light scan of a whole file image: builds the key→location index and returns the
/// logical end of intact data (`good_end`). Stops at the first structurally broken
/// record (a torn tail) without touching earlier records. Only frame integrity and
/// the record CRC are checked here — the deep header/body parse happens on read.
///
/// The third element distinguishes WHY the scan stopped. A torn tail — the file
/// ends part-way through a record — is `None`: that is the ordinary state of a
/// store whose node was interrupted mid-append, and it is recoverable by
/// truncation. A record that is PRESENT IN FULL but whose CRC does not match is
/// `Some(CrcMismatch)`: every byte the writer meant to write is there, so the
/// bytes were altered after they were committed. The two must not be conflated.
/// Treating the second as a torn tail made `open` truncate committed bodies away
/// and `fsync` the loss without an error — directly against this module's own
/// contract that "the loader never silently repairs earlier data". Measured on
/// the recovered historical testnet: flipping ONE payload byte took a 349-byte
/// store with the only block's body down to a 12-byte file header, while the node
/// still started and reported the correct height and tip.
fn scan_bytes(buf: &[u8]) -> (HashMap<HeaderId, RecordLoc>, usize, Option<BodyStoreError>) {
    let mut index: HashMap<HeaderId, RecordLoc> = HashMap::new();
    let n = buf.len();
    let mut pos = FILE_HEADER_LEN;
    loop {
        if pos == n {
            break; // clean end
        }
        if n - pos < RECORD_PREFIX {
            break; // torn tail
        }
        if buf[pos..pos + 4] != RECORD_MAGIC {
            break; // torn / corrupt tail
        }
        let payload_len = read_u32(buf, pos + 36) as usize;
        if payload_len > MAX_RECORD_PAYLOAD {
            break; // absurd length: treat as a torn tail
        }
        let rec_len = RECORD_PREFIX + payload_len + RECORD_CRC_LEN;
        if n - pos < rec_len {
            break; // torn tail
        }
        let crc_off = pos + RECORD_PREFIX + payload_len;
        let stored_crc = read_u32(buf, crc_off);
        if crc32c(&buf[pos..crc_off]) != stored_crc {
            // The length check above already established that this record is
            // present in full, so this is NOT a torn tail: the bytes were
            // altered after the writer committed them. Report it instead of
            // silently dropping the record and every record after it.
            return (
                index,
                pos,
                Some(BodyStoreError::CrcMismatch { offset: pos as u64 }),
            );
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&buf[pos + 4..pos + 36]);
        // A later record for the same key supersedes an earlier one (compaction keeps
        // at most one, but overriding here is defensively correct).
        index.insert(
            key,
            RecordLoc {
                offset: pos as u64,
                len: rec_len as u64,
            },
        );
        pos += rec_len;
    }
    (index, pos, None)
}

// ---------------------------------------------------------------------------
// File header + atomic write
// ---------------------------------------------------------------------------

fn file_header_bytes() -> Vec<u8> {
    let mut h = Vec::with_capacity(FILE_HEADER_LEN);
    h.extend_from_slice(&FILE_MAGIC);
    h.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    let crc = crc32c(&h[..FILE_HEADER_CRC_COVER]);
    h.extend_from_slice(&crc.to_le_bytes());
    h
}

/// Validate the 12-byte file header prefix, returning a typed error on any problem.
fn check_file_header(bytes: &[u8]) -> Result<(), BodyStoreError> {
    if bytes.len() < FILE_HEADER_LEN {
        return Err(BodyStoreError::Truncated);
    }
    if bytes[0..4] != FILE_MAGIC {
        return Err(BodyStoreError::BadFileMagic);
    }
    let version = read_u32(bytes, 4);
    if version != FORMAT_VERSION {
        return Err(BodyStoreError::UnsupportedVersion(version));
    }
    let stored_crc = read_u32(bytes, 8);
    if crc32c(&bytes[..FILE_HEADER_CRC_COVER]) != stored_crc {
        return Err(BodyStoreError::Corruption(
            "file header CRC mismatch".into(),
        ));
    }
    Ok(())
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".tmp");
    PathBuf::from(s)
}

/// Atomically (over)write `path` with `bytes` (tmp + fsync + rename + dir fsync).
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), BodyStoreError> {
    let tmp = tmp_path(path);
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::File::create(&tmp).map_err(io_err)?;
        f.write_all(bytes).map_err(io_err)?;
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

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// A crash-safe, append-only block-body store keyed by header proof-of-work hash.
#[derive(Debug)]
pub struct BodyStore {
    cfg: BodyStoreConfig,
    index: HashMap<HeaderId, RecordLoc>,
    /// Logical end of intact data — the offset the next record is appended at.
    valid_len: u64,
}

impl BodyStore {
    /// Create a fresh store, writing the file header. Errors if the file exists.
    pub fn create(cfg: BodyStoreConfig) -> Result<BodyStore, BodyStoreError> {
        if cfg.path.exists() {
            return Err(BodyStoreError::Corruption("store already exists".into()));
        }
        atomic_write(&cfg.path, &file_header_bytes())?;
        Ok(BodyStore {
            cfg,
            index: HashMap::new(),
            valid_len: FILE_HEADER_LEN as u64,
        })
    }

    /// Open an existing store, verifying the file header, rebuilding the index, and
    /// truncating away any torn tail from an interrupted append (crash recovery).
    pub fn open(cfg: BodyStoreConfig) -> Result<BodyStore, BodyStoreError> {
        let bytes = std::fs::read(&cfg.path).map_err(io_err)?;
        check_file_header(&bytes)?;
        let (index, good_end, corrupt) = scan_bytes(&bytes);
        // Corruption of a COMMITTED record is not recoverable by truncation, and
        // truncating it would destroy that record and every record after it. Fail
        // before touching the file; `verify_store` names what is wrong, and the
        // operator decides. Only a torn tail is recovered below.
        if let Some(e) = corrupt {
            return Err(e);
        }
        // Recovery: drop a torn tail so subsequent appends start from clean data.
        if bytes.len() > good_end {
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(&cfg.path)
                .map_err(io_err)?;
            f.set_len(good_end as u64).map_err(io_err)?;
            f.sync_all().map_err(io_err)?;
        }
        Ok(BodyStore {
            cfg,
            index,
            valid_len: good_end as u64,
        })
    }

    /// Open an existing store WITHOUT changing the file, for a read-only
    /// command.
    ///
    /// WHY [`BodyStore::open`] WILL NOT DO (found in Cycle 13 while making
    /// read-only status use open-existing APIs; not in the Codex list, though
    /// the directive names it: "status does not create, RECOVER, modify or
    /// delete blockchain state"). `open` is not a read: on a store whose last
    /// append was interrupted it truncates the torn tail and `fsync`s, which is
    /// crash recovery and a write to chain data. Reporting on a directory must
    /// not perform it -- the writer's recovery is the writer's to perform, and
    /// a report that silently completed it would be deciding something.
    ///
    /// A torn tail is not an error here either. It is the ordinary state of a
    /// store whose node was interrupted, and refusing to report on it would
    /// make `status` fail exactly when an operator most wants an answer. The
    /// bodies up to the last good record are what is committed, and they are
    /// what this returns; the file is left for the node to tidy when it starts.
    pub fn open_read_only(cfg: BodyStoreConfig) -> Result<BodyStore, BodyStoreError> {
        let bytes = std::fs::read(&cfg.path).map_err(io_err)?;
        check_file_header(&bytes)?;
        let (index, good_end, corrupt) = scan_bytes(&bytes);
        // A torn tail is still reported rather than refused, for the reason
        // above. Corruption of a committed record is different: reporting a
        // smaller body count as though the store were merely interrupted would
        // hide it, so it is surfaced. Nothing is written either way.
        if let Some(e) = corrupt {
            return Err(e);
        }
        Ok(BodyStore {
            cfg,
            index,
            valid_len: good_end as u64,
        })
    }

    /// Open the store, creating it if it does not yet exist.
    pub fn open_or_create(cfg: BodyStoreConfig) -> Result<BodyStore, BodyStoreError> {
        if cfg.path.exists() {
            BodyStore::open(cfg)
        } else {
            BodyStore::create(cfg)
        }
    }

    /// The number of bodies currently stored.
    pub fn len(&self) -> usize {
        self.index.len()
    }

    /// Whether the store holds no bodies.
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }

    /// Whether a body is stored for `key`.
    pub fn has_body(&self, key: &HeaderId) -> bool {
        self.index.contains_key(key)
    }

    /// The identities of all stored bodies, sorted (deterministic).
    pub fn body_hash_index(&self) -> Vec<HeaderId> {
        let mut keys: Vec<HeaderId> = self.index.keys().copied().collect();
        keys.sort_unstable();
        keys
    }

    /// Persist the canonical `body` for `header`, returning its identity. Before
    /// persistence it verifies the serialize/deserialize round-trip and that the
    /// body's Merkle root matches `header.merkle_root`. Rejects a second body for an
    /// existing header ([`BodyStoreError::DuplicateBody`]).
    pub fn store_body(
        &mut self,
        header: &CanonicalHeader,
        body: &BlockBody,
    ) -> Result<HeaderId, BodyStoreError> {
        // Round-trip: the body must re-parse to itself from its canonical bytes.
        let body_bytes = body.serialize();
        let reparsed = BlockBody::deserialize(&body_bytes).map_err(BodyStoreError::BadBody)?;
        if reparsed != *body {
            return Err(BodyStoreError::Corruption(
                "body serialize/deserialize round-trip mismatch".into(),
            ));
        }
        // Merkle binding: the header must commit exactly this body.
        let body_root = body.merkle_root();
        if body_root != header.merkle_root {
            return Err(BodyStoreError::MerkleMismatch {
                key: header_pow_hash(
                    self.cfg.network_magic,
                    &header.serialize(),
                    &self.cfg.pow_params,
                ),
                header_root: header.merkle_root,
                body_root,
            });
        }
        // Identity: keyed only by header_pow_hash.
        let header_bytes = header.serialize();
        crate::frozen_chain::note_pow_hash();
        let key = header_pow_hash(self.cfg.network_magic, &header_bytes, &self.cfg.pow_params);
        self.append_record(key, &header_bytes, &body_bytes)
    }

    /// [`BodyStore::store_body`] for a caller that already holds the header's
    /// identity, derived by validating that exact header (the coordinator's graph
    /// key): the same round-trip and Merkle checks, without hashing the header a
    /// second time just to name the record.
    pub(crate) fn store_body_with_id(
        &mut self,
        key: HeaderId,
        header: &CanonicalHeader,
        body: &BlockBody,
    ) -> Result<HeaderId, BodyStoreError> {
        let body_bytes = body.serialize();
        let reparsed = BlockBody::deserialize(&body_bytes).map_err(BodyStoreError::BadBody)?;
        if reparsed != *body {
            return Err(BodyStoreError::Corruption(
                "body serialize/deserialize round-trip mismatch".into(),
            ));
        }
        let body_root = body.merkle_root();
        if body_root != header.merkle_root {
            return Err(BodyStoreError::MerkleMismatch {
                key,
                header_root: header.merkle_root,
                body_root,
            });
        }
        self.append_record(key, &header.serialize(), &body_bytes)
    }

    /// Append one record keyed by `key` (shared tail of the two store paths).
    fn append_record(
        &mut self,
        key: HeaderId,
        header_bytes: &[u8],
        body_bytes: &[u8],
    ) -> Result<HeaderId, BodyStoreError> {
        if self.index.contains_key(&key) {
            return Err(BodyStoreError::DuplicateBody(key));
        }

        let record = encode_record(&key, header_bytes, body_bytes);
        // Append at the logical end (torn tails were truncated on open).
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.cfg.path)
            .map_err(io_err)?;
        f.seek(SeekFrom::Start(self.valid_len)).map_err(io_err)?;
        f.write_all(&record).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;

        self.index.insert(
            key,
            RecordLoc {
                offset: self.valid_len,
                len: record.len() as u64,
            },
        );
        self.valid_len += record.len() as u64;
        Ok(key)
    }

    /// Load and fully verify the stored body for `key`.
    pub fn load_body(&self, key: &HeaderId) -> Result<StoredBody, BodyStoreError> {
        let loc = *self
            .index
            .get(key)
            .ok_or(BodyStoreError::MissingBody(*key))?;
        let mut f = std::fs::File::open(&self.cfg.path).map_err(io_err)?;
        f.seek(SeekFrom::Start(loc.offset)).map_err(io_err)?;
        let mut rec = vec![0u8; loc.len as usize];
        f.read_exact(&mut rec).map_err(io_err)?;
        decode_record(&rec, *key)
    }

    /// Remove the body for `key`, compacting the log (atomic whole-file rewrite).
    /// [`BodyStoreError::MissingBody`] if none is stored.
    pub fn remove_body(&mut self, key: &HeaderId) -> Result<(), BodyStoreError> {
        if !self.index.contains_key(key) {
            return Err(BodyStoreError::MissingBody(*key));
        }
        let bytes = std::fs::read(&self.cfg.path).map_err(io_err)?;
        let mut out = file_header_bytes();
        // Copy every intact record except the one being removed, preserving order.
        let mut pos = FILE_HEADER_LEN;
        let end = self.valid_len as usize;
        while pos < end {
            let payload_len = read_u32(&bytes, pos + 36) as usize;
            let rec_len = RECORD_PREFIX + payload_len + RECORD_CRC_LEN;
            if bytes[pos + 4..pos + 36] != key[..] {
                out.extend_from_slice(&bytes[pos..pos + rec_len]);
            }
            pos += rec_len;
        }
        atomic_write(&self.cfg.path, &out)?;
        // The image was rebuilt from records this store had already verified, so
        // a corruption report here would mean a defect in the rebuild rather than
        // damage on disk. Surface it either way instead of discarding it.
        let (index, good_end, corrupt) = scan_bytes(&out);
        if let Some(e) = corrupt {
            return Err(e);
        }
        self.index = index;
        self.valid_len = good_end as u64;
        Ok(())
    }

    /// Deeply verify the entire store: the file header, every record's CRC, the
    /// header/body decode, the Merkle binding, and that each record's key equals the
    /// recomputed `header_pow_hash`. Also confirms the on-disk record set matches the
    /// in-memory index. Returns the number of verified bodies. Strict: a torn tail
    /// (unlike [`open`], which recovers) is reported as [`BodyStoreError::Truncated`].
    ///
    /// [`open`]: BodyStore::open
    pub fn verify_store(&self) -> Result<usize, BodyStoreError> {
        let bytes = std::fs::read(&self.cfg.path).map_err(io_err)?;
        check_file_header(&bytes)?;
        let n = bytes.len();
        let mut pos = FILE_HEADER_LEN;
        let mut count = 0usize;
        let mut seen: HashSet<HeaderId> = HashSet::new();
        while pos < n {
            if n - pos < RECORD_PREFIX {
                return Err(BodyStoreError::Truncated);
            }
            if bytes[pos..pos + 4] != RECORD_MAGIC {
                return Err(BodyStoreError::BadRecordMagic { offset: pos as u64 });
            }
            let payload_len = read_u32(&bytes, pos + 36) as usize;
            if payload_len > MAX_RECORD_PAYLOAD {
                return Err(BodyStoreError::Corruption(
                    "record payload length out of range".into(),
                ));
            }
            let rec_len = RECORD_PREFIX + payload_len + RECORD_CRC_LEN;
            if n - pos < rec_len {
                return Err(BodyStoreError::Truncated);
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes[pos + 4..pos + 36]);
            let rec = &bytes[pos..pos + rec_len];
            // Deep parse (checks CRC, header/body decode, Merkle binding).
            let sb = decode_record(rec, key).map_err(|e| match e {
                // Localize the CRC/framing offset to this record.
                BodyStoreError::CrcMismatch { .. } => {
                    BodyStoreError::CrcMismatch { offset: pos as u64 }
                }
                BodyStoreError::BadRecordMagic { .. } => {
                    BodyStoreError::BadRecordMagic { offset: pos as u64 }
                }
                other => other,
            })?;
            // Identity: the key must equal the recomputed proof-of-work hash.
            let recomputed = header_pow_hash(
                self.cfg.network_magic,
                &sb.header.serialize(),
                &self.cfg.pow_params,
            );
            if recomputed != key {
                return Err(BodyStoreError::Corruption(
                    "record key does not match header_pow_hash".into(),
                ));
            }
            if !seen.insert(key) {
                return Err(BodyStoreError::Corruption(
                    "duplicate record for one header".into(),
                ));
            }
            count += 1;
            pos += rec_len;
        }
        // Cross-check: the intact record set equals the in-memory index.
        if seen.len() != self.index.len() || !self.index.keys().all(|k| seen.contains(k)) {
            return Err(BodyStoreError::Corruption(
                "on-disk record set does not match the index".into(),
            ));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_body::{TX_VERSION, Transaction, TxInput, TxOutput};
    use std::sync::atomic::{AtomicU64, Ordering};

    const MAGIC: u32 = 0x5445_5354; // "TEST"

    fn cheap() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }

    fn tmp(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_bodystore_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("bodies.vbss")
    }

    fn cfg(path: PathBuf) -> BodyStoreConfig {
        BodyStoreConfig {
            path,
            network_magic: MAGIC,
            pow_params: cheap(),
        }
    }

    /// A coinbase-only body for `height` tagged with `tag` (distinct per (height,tag)).
    fn coinbase_body(height: u64, tag: u8) -> BlockBody {
        let mut t = [0u8; 24];
        t[0] = tag;
        t[1] = height as u8;
        BlockBody {
            transactions: vec![Transaction::new_coinbase(
                height,
                t,
                vec![TxOutput {
                    amount: 10_000_000_000,
                    output_type: 0,
                    pkh: [0xC0; 32],
                }],
            )],
        }
    }

    /// A header whose `merkle_root` commits `body` (no proof-of-work is needed — the
    /// store never checks PoW, only the header→body Merkle binding and the identity).
    fn header_for(height: u64, nonce: u64, body: &BlockBody) -> CanonicalHeader {
        CanonicalHeader {
            height,
            prev_hash: [height as u8; 32],
            merkle_root: body.merkle_root(),
            timestamp: 1_700_000_000 + height,
            nbits: 0x0100_0000,
            nonce,
        }
    }

    fn key_of(header: &CanonicalHeader) -> HeaderId {
        header_pow_hash(MAGIC, &header.serialize(), &cheap())
    }

    // ---- positive: store / load ----

    #[test]
    fn store_and_load_one_body() {
        let path = tmp("one");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let body = coinbase_body(1, 1);
        let header = header_for(1, 7, &body);
        let key = store.store_body(&header, &body).unwrap();
        assert_eq!(key, key_of(&header));
        assert!(store.has_body(&key));
        let sb = store.load_body(&key).unwrap();
        assert_eq!(sb.hash, key);
        assert_eq!(sb.header, header);
        assert_eq!(sb.body, body);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn store_many_bodies_and_index_is_sorted() {
        let path = tmp("many");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let mut keys = Vec::new();
        for h in 1..=8u64 {
            let body = coinbase_body(h, 1);
            let header = header_for(h, h, &body);
            keys.push(store.store_body(&header, &body).unwrap());
        }
        assert_eq!(store.len(), 8);
        for k in &keys {
            assert!(store.has_body(k));
        }
        let idx = store.body_hash_index();
        assert_eq!(idx.len(), 8);
        let mut sorted = idx.clone();
        sorted.sort_unstable();
        assert_eq!(idx, sorted, "index is returned sorted");
        assert_eq!(store.verify_store().unwrap(), 8);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- positive: restart ----

    #[test]
    fn restart_reloads_all_bodies() {
        let path = tmp("restart");
        let mut expected = Vec::new();
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            for h in 1..=5u64 {
                let body = coinbase_body(h, 2);
                let header = header_for(h, h * 3, &body);
                let key = store.store_body(&header, &body).unwrap();
                expected.push((key, header, body));
            }
        }
        // Reopen: every body reloads identically.
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 5);
        for (key, header, body) in &expected {
            let sb = store.load_body(key).unwrap();
            assert_eq!(&sb.header, header);
            assert_eq!(&sb.body, body);
        }
        assert_eq!(store.verify_store().unwrap(), 5);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn append_after_restart_extends_cleanly() {
        let path = tmp("append_restart");
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            let b = coinbase_body(1, 1);
            store.store_body(&header_for(1, 1, &b), &b).unwrap();
        }
        let mut store = BodyStore::open(cfg(path.clone())).unwrap();
        let b2 = coinbase_body(2, 1);
        let h2 = header_for(2, 2, &b2);
        let k2 = store.store_body(&h2, &b2).unwrap();
        assert_eq!(store.len(), 2);
        assert_eq!(store.load_body(&k2).unwrap().body, b2);
        // Reopen once more: both survive.
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 2);
        assert_eq!(store.verify_store().unwrap(), 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn open_or_create_creates_then_opens() {
        let path = tmp("ooc");
        {
            let mut store = BodyStore::open_or_create(cfg(path.clone())).unwrap();
            let b = coinbase_body(1, 5);
            store.store_body(&header_for(1, 1, &b), &b).unwrap();
        }
        let store = BodyStore::open_or_create(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- remove ----

    #[test]
    fn remove_body_compacts_and_keeps_the_rest() {
        let path = tmp("remove");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let mut keys = Vec::new();
        for h in 1..=4u64 {
            let b = coinbase_body(h, 1);
            keys.push(store.store_body(&header_for(h, h, &b), &b).unwrap());
        }
        store.remove_body(&keys[1]).unwrap();
        assert!(!store.has_body(&keys[1]));
        assert_eq!(store.len(), 3);
        // The others still load, and the removed one is gone.
        assert!(store.load_body(&keys[0]).is_ok());
        assert!(store.load_body(&keys[2]).is_ok());
        assert!(store.load_body(&keys[3]).is_ok());
        assert_eq!(
            store.load_body(&keys[1]).unwrap_err(),
            BodyStoreError::MissingBody(keys[1])
        );
        // Survives a restart with the compacted layout.
        drop(store);
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 3);
        assert_eq!(store.verify_store().unwrap(), 3);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn remove_absent_is_missing_body() {
        let path = tmp("rmabsent");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let absent = [9u8; 32];
        assert_eq!(
            store.remove_body(&absent).unwrap_err(),
            BodyStoreError::MissingBody(absent)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- crash recovery: torn tail ----

    #[test]
    fn torn_tail_from_interrupted_append_is_recovered() {
        let path = tmp("torn");
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            let b = coinbase_body(1, 1);
            store.store_body(&header_for(1, 1, &b), &b).unwrap();
        }
        // Simulate a crash mid-append: append a half-written (garbage) record tail.
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            f.write_all(&RECORD_MAGIC).unwrap();
            f.write_all(&[0xAB; 20]).unwrap(); // incomplete record
            f.sync_all().unwrap();
        }
        // Open recovers: the torn tail is dropped, the intact record remains.
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 1);
        assert_eq!(store.verify_store().unwrap(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- negative: corruption / framing ----

    #[test]
    fn bad_file_magic_is_rejected() {
        let path = tmp("badmagic");
        {
            let _ = BodyStore::create(cfg(path.clone())).unwrap();
        }
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[0] = b'X';
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            BodyStore::open(cfg(path.clone())).unwrap_err(),
            BodyStoreError::BadFileMagic
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn unsupported_version_is_rejected() {
        let path = tmp("badver");
        {
            let _ = BodyStore::create(cfg(path.clone())).unwrap();
        }
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[4] = 2; // version 2
        let crc = crc32c(&bytes[..FILE_HEADER_CRC_COVER]);
        bytes[8..12].copy_from_slice(&crc.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(
            BodyStore::open(cfg(path.clone())).unwrap_err(),
            BodyStoreError::UnsupportedVersion(2)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn truncated_file_header_is_rejected() {
        let path = tmp("trunchdr");
        {
            let _ = BodyStore::create(cfg(path.clone())).unwrap();
        }
        let bytes = std::fs::read(&path).unwrap();
        std::fs::write(&path, &bytes[..FILE_HEADER_LEN - 1]).unwrap();
        assert_eq!(
            BodyStore::open(cfg(path.clone())).unwrap_err(),
            BodyStoreError::Truncated
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn corrupted_file_header_crc_is_rejected() {
        let path = tmp("hdrcrc");
        {
            let _ = BodyStore::create(cfg(path.clone())).unwrap();
        }
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[5] ^= 0xFF; // flip a version byte without repairing the CRC
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(
            BodyStore::open(cfg(path.clone())).unwrap_err(),
            BodyStoreError::UnsupportedVersion(_) | BodyStoreError::Corruption(_)
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn record_crc_corruption_is_caught_by_verify_store() {
        let path = tmp("reccrc");
        let key;
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            let b = coinbase_body(1, 1);
            key = store.store_body(&header_for(1, 1, &b), &b).unwrap();
        }
        // Flip a byte inside the first record's payload (not the torn-tail position).
        let mut bytes = std::fs::read(&path).unwrap();
        let off = FILE_HEADER_LEN + RECORD_PREFIX + 4;
        bytes[off] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();
        // open() USED TO treat this broken record as a torn tail and recover to
        // empty -- silently destroying the committed body. It must refuse, and it
        // must leave the file alone so the bytes can still be examined.
        assert!(matches!(
            BodyStore::open(cfg(path.clone())).unwrap_err(),
            BodyStoreError::CrcMismatch { .. }
        ));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            bytes,
            "a refused open must not have truncated or otherwise rewritten the store"
        );
        // A store that still indexes it (constructed directly) fails verify_store.
        let store = BodyStore {
            cfg: cfg(path.clone()),
            index: {
                let mut m = HashMap::new();
                m.insert(
                    key,
                    RecordLoc {
                        offset: FILE_HEADER_LEN as u64,
                        len: (bytes.len() - FILE_HEADER_LEN) as u64,
                    },
                );
                m
            },
            valid_len: bytes.len() as u64,
        };
        assert!(matches!(
            store.verify_store().unwrap_err(),
            BodyStoreError::CrcMismatch { .. }
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// POSITIVE CONTROL. Intact historical-shaped data must still open, index
    /// every body, verify deeply, and come back off disk byte-for-byte unchanged.
    /// Without this, a loader that refused everything would pass the negatives.
    #[test]
    fn an_intact_store_opens_verifies_and_is_not_rewritten() {
        let path = tmp("intact");
        let mut keys = Vec::new();
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            for h in 1..=3u64 {
                let b = coinbase_body(h, h as u8);
                keys.push(store.store_body(&header_for(h, h, &b), &b).unwrap());
            }
        }
        let before = std::fs::read(&path).unwrap();
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 3);
        assert_eq!(store.verify_store().unwrap(), 3);
        for k in &keys {
            let loaded = store.load_body(k).unwrap();
            assert_eq!(&loaded.hash, k);
            assert_eq!(loaded.body.merkle_root(), loaded.header.merkle_root);
        }
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "opening an intact store must not rewrite it"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// NEGATIVE CONTROL, and the one that matters. Corruption of an EARLY record
    /// must not be mistaken for a torn tail: the records after it are committed
    /// data and truncating to the corrupt record's offset would destroy them all.
    /// Measured against the recovered historical testnet before the correction:
    /// one flipped byte reduced the body store to its 12-byte file header while
    /// the node started and reported the correct height and tip.
    #[test]
    fn corruption_of_an_early_record_never_destroys_the_records_after_it() {
        let path = tmp("earlycorrupt");
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            for h in 1..=3u64 {
                let b = coinbase_body(h, h as u8);
                store.store_body(&header_for(h, h, &b), &b).unwrap();
            }
        }
        let mut bytes = std::fs::read(&path).unwrap();
        let len_before = bytes.len();
        // Inside the FIRST record's payload, with two whole records following it.
        bytes[FILE_HEADER_LEN + RECORD_PREFIX + 8] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();

        let err = BodyStore::open(cfg(path.clone())).unwrap_err();
        assert!(
            matches!(err, BodyStoreError::CrcMismatch { offset } if offset == FILE_HEADER_LEN as u64),
            "a complete-but-altered record must be reported as corruption at its own \
             offset, not swallowed as a torn tail: got {err:?}"
        );
        let after = std::fs::read(&path).unwrap();
        assert_eq!(
            after.len(),
            len_before,
            "the store was truncated: records committed AFTER the corrupt one were destroyed"
        );
        assert_eq!(after, bytes, "the store was rewritten by a failed open");
        // The read-only path must not hide it either, and must not write.
        assert!(matches!(
            BodyStore::open_read_only(cfg(path.clone())).unwrap_err(),
            BodyStoreError::CrcMismatch { .. }
        ));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// The correction must NOT have turned ordinary crash recovery into a refusal.
    /// A genuinely incomplete trailing record -- fewer bytes than its own framing
    /// declares -- is still a torn tail, still recovered, and the intact records
    /// before it are still there.
    #[test]
    fn a_genuinely_incomplete_trailing_record_is_still_recovered() {
        let path = tmp("stilltorn");
        {
            let mut store = BodyStore::create(cfg(path.clone())).unwrap();
            for h in 1..=2u64 {
                let b = coinbase_body(h, h as u8);
                store.store_body(&header_for(h, h, &b), &b).unwrap();
            }
        }
        // A record that declares a payload but stops part-way through it: the
        // writer was interrupted, and the missing bytes are the proof.
        {
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap();
            f.write_all(&RECORD_MAGIC).unwrap();
            f.write_all(&[0x11; 32]).unwrap(); // key
            f.write_all(&4096u32.to_le_bytes()).unwrap(); // payload_len it never wrote
            f.write_all(&[0x22; 64]).unwrap(); // only a fragment of it
            f.sync_all().unwrap();
        }
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert_eq!(store.len(), 2, "the intact records must survive recovery");
        assert_eq!(store.verify_store().unwrap(), 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn header_missing_when_payload_too_short() {
        // Forge a well-framed record whose payload is shorter than a header.
        let path = tmp("hmissing");
        let mut bytes = file_header_bytes();
        let key = [0x33u8; 32];
        let payload = [0u8; 10]; // < HEADER_LEN
        let mut rec = Vec::new();
        rec.extend_from_slice(&RECORD_MAGIC);
        rec.extend_from_slice(&key);
        rec.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        rec.extend_from_slice(&payload);
        let crc = crc32c(&rec);
        rec.extend_from_slice(&crc.to_le_bytes());
        bytes.extend_from_slice(&rec);
        std::fs::write(&path, &bytes).unwrap();
        // The record survives framing (valid CRC) and is indexed, but fails the deep
        // parse with HeaderMissing.
        let store = BodyStore::open(cfg(path.clone())).unwrap();
        assert!(store.has_body(&key));
        assert_eq!(
            store.load_body(&key).unwrap_err(),
            BodyStoreError::HeaderMissing(key)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- negative: store-time validation ----

    #[test]
    fn store_wrong_header_is_merkle_mismatch() {
        let path = tmp("wrongheader");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let body = coinbase_body(1, 1);
        // A header committing a DIFFERENT body's Merkle root.
        let other = coinbase_body(1, 99);
        let header = header_for(1, 1, &other);
        assert!(matches!(
            store.store_body(&header, &body),
            Err(BodyStoreError::MerkleMismatch { .. })
        ));
        assert!(store.is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn duplicate_body_is_rejected() {
        let path = tmp("dup");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let body = coinbase_body(1, 1);
        let header = header_for(1, 1, &body);
        let key = store.store_body(&header, &body).unwrap();
        assert_eq!(
            store.store_body(&header, &body).unwrap_err(),
            BodyStoreError::DuplicateBody(key)
        );
        assert_eq!(store.len(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn load_missing_body_is_missing_body() {
        let path = tmp("loadmissing");
        let store = BodyStore::create(cfg(path.clone())).unwrap();
        let absent = [7u8; 32];
        assert_eq!(
            store.load_body(&absent).unwrap_err(),
            BodyStoreError::MissingBody(absent)
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- multi-tx body (larger payload) round-trips ----

    #[test]
    fn multi_transaction_body_round_trips() {
        let path = tmp("multitx");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        // Coinbase + a payment transaction.
        let coinbase = Transaction::new_coinbase(
            1,
            [1u8; 24],
            vec![TxOutput {
                amount: 10_000_000_000,
                output_type: 0,
                pkh: [0x11; 32],
            }],
        );
        let payment = Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: [0x22; 32],
                prev_index: 0,
                pubkey: [0x33; 32],
                signature: [0x44; 64],
                sequence: 0xFFFF_FFFF,
            }],
            outputs: vec![TxOutput {
                amount: 5_000_000_000,
                output_type: 0,
                pkh: [0x55; 32],
            }],
            locktime: 0,
        };
        let body = BlockBody {
            transactions: vec![coinbase, payment],
        };
        let header = header_for(1, 1, &body);
        let key = store.store_body(&header, &body).unwrap();
        let sb = store.load_body(&key).unwrap();
        assert_eq!(sb.body, body);
        assert_eq!(store.verify_store().unwrap(), 1);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- regression: serialization / Merkle unchanged ----

    #[test]
    fn regression_body_serialization_is_untouched() {
        // The store persists exactly what BlockBody::serialize produces and returns a
        // byte-identical body — the P102 serialization is not altered.
        let path = tmp("regress");
        let mut store = BodyStore::create(cfg(path.clone())).unwrap();
        let body = coinbase_body(3, 1);
        let header = header_for(3, 1, &body);
        let key = store.store_body(&header, &body).unwrap();
        let sb = store.load_body(&key).unwrap();
        assert_eq!(sb.body.serialize(), body.serialize());
        assert_eq!(sb.body.merkle_root(), header.merkle_root);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn crc32c_known_vector() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }
}
