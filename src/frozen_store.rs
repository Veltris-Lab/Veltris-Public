//! Durable on-disk persistence for the generic [`crate::frozen_chain::FrozenChain`]
//! (Phase 99b). **Storage only** — it modifies no consensus and no live-node code.
//!
//! # Authoritative state is always recomputed, never trusted
//!
//! The store persists **only immutable serialized headers plus minimal metadata**
//! (network magic, pow-limit, VeltrisHash params, and the genesis header). It does
//! **not** persist cumulative chain work, any validation cache, ASERT state, or the
//! median-time window. [`load`] rebuilds the [`GenesisSpec`], constructs a fresh
//! [`FrozenChain`], and **replays every stored header through the frozen §17
//! pipeline** (`FrozenChain::append`), recomputing work, the tip, and every derived
//! quantity. A file whose headers do not re-validate is rejected with an explicit
//! error — the loader never silently repairs.
//!
//! # On-disk format (little-endian unless noted)
//!
//! ```text
//! header section (160 bytes):
//!   0..4    file magic  "VFCS"
//!   4..8    format version (= 1)
//!   8..12   network magic
//!   12..44  pow-limit (U256, big-endian, 32 bytes)
//!   44..52  scratchpad bytes (u64)
//!   52..56  iterations (u32)
//!   56..148 genesis header (canonical 92 bytes)
//!   148..156 child record count (u64)
//!   156..160 CRC-32C over bytes 0..156
//! then `count` records (100 bytes each):
//!   0..4    record magic "VFRC"
//!   4..96   child header (canonical 92 bytes)
//!   96..100 CRC-32C over bytes 0..96
//! ```
//!
//! # Atomicity
//!
//! [`save`] writes the whole image to a sibling `*.tmp`, `fsync`s it, and atomically
//! `rename`s it over the target (then best-effort `fsync`s the directory). A crash
//! before the rename leaves the previous file intact; after it, the new file is
//! complete. A reader therefore never observes a partially-written chain — matching
//! the atomic-rename strategy of the existing `storage_v2` layer.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::frozen_chain::{AppendError, FrozenChain, GenesisError, GenesisSpec};
use crate::header::{CanonicalHeader, HEADER_LEN, HeaderError};
use crate::u256::U256;
use crate::veltrishash::VeltrisHashParams;

const FILE_MAGIC: [u8; 4] = *b"VFCS"; // Veltris Frozen Chain Store
const RECORD_MAGIC: [u8; 4] = *b"VFRC"; // Veltris Frozen ReCord
const FORMAT_VERSION: u32 = 1;

const HEADER_SECTION_LEN: usize = 160;
const HEADER_CRC_COVER: usize = 156; // header CRC is over bytes [0, 156)
const RECORD_LEN: usize = 100;
const RECORD_CRC_COVER: usize = 96; // record CRC is over bytes [0, 96)

/// Why loading or persisting a frozen-chain database failed. Every failure is
/// explicit; the loader never repairs.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum StoreError {
    /// An I/O error (message form, since `std::io::Error` is not comparable).
    Io(String),
    /// The file did not begin with the expected store magic.
    BadFileMagic,
    /// The file's format version is not supported.
    UnsupportedVersion(u32),
    /// The file (or a final record) ended before a complete structure could be
    /// read — a truncated database or torn tail.
    Truncated,
    /// Extra bytes remained after the declared number of records.
    TrailingBytes,
    /// The header-section CRC did not match (metadata corruption).
    HeaderCrcMismatch,
    /// A record's CRC did not match (record corruption / torn tail).
    RecordCrcMismatch { index: u64 },
    /// A record did not begin with the expected record magic.
    BadRecordMagic { index: u64 },
    /// A stored header was not a canonical 92-byte header.
    BadHeader(HeaderError),
    /// The stored genesis is invalid (bad shape, undecodable target, or failed
    /// proof-of-work).
    BadGenesis(GenesisError),
    /// A stored child header failed frozen re-validation during replay — this
    /// covers invalid ancestry (`WrongPrevHash`/`WrongHeight`, incl. duplicate
    /// heights), invalid PoW (`InsufficientPow`), invalid ASERT (`WrongDifficulty`),
    /// and invalid MTP (`TimestampTooOld`).
    Replay(AppendError),
    /// The database was written for a different network than expected.
    WrongNetwork,
}

impl core::fmt::Display for StoreError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            StoreError::Io(m) => write!(f, "io error: {m}"),
            StoreError::BadFileMagic => write!(f, "not a frozen-chain store (bad magic)"),
            StoreError::UnsupportedVersion(v) => write!(f, "unsupported store version {v}"),
            StoreError::Truncated => write!(f, "truncated database / torn tail"),
            StoreError::TrailingBytes => write!(f, "trailing bytes after last record"),
            StoreError::HeaderCrcMismatch => write!(f, "header-section CRC mismatch"),
            StoreError::RecordCrcMismatch { index } => write!(f, "record {index} CRC mismatch"),
            StoreError::BadRecordMagic { index } => write!(f, "record {index} bad magic"),
            StoreError::BadHeader(e) => write!(f, "bad header: {e}"),
            StoreError::BadGenesis(e) => write!(f, "bad genesis: {e}"),
            StoreError::Replay(e) => write!(f, "header failed re-validation: {e:?}"),
            StoreError::WrongNetwork => write!(f, "database is for a different network"),
        }
    }
}

impl std::error::Error for StoreError {}

fn io_err(e: std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

// ---------------------------------------------------------------------------
// CRC-32C (Castagnoli), matching the repo's storage layer convention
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
// Encode / decode
// ---------------------------------------------------------------------------

/// Serialize a chain to its on-disk image. Deterministic: the same chain always
/// yields the same bytes. Stores only headers + metadata — never work or caches.
pub fn encode(chain: &FrozenChain) -> Vec<u8> {
    let spec = chain.genesis_spec();
    let headers = chain.headers(); // [genesis, child1, ...]
    let child_count = (headers.len() as u64).saturating_sub(1);

    let mut buf: Vec<u8> = Vec::with_capacity(HEADER_SECTION_LEN + headers.len() * RECORD_LEN);
    buf.extend_from_slice(&FILE_MAGIC);
    buf.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    buf.extend_from_slice(&spec.params().network_magic().to_le_bytes());
    buf.extend_from_slice(&spec.params().pow_limit().to_be_bytes());
    buf.extend_from_slice(&(spec.pow_params().scratchpad_bytes as u64).to_le_bytes());
    buf.extend_from_slice(&spec.pow_params().iterations.to_le_bytes());
    buf.extend_from_slice(&spec.header().serialize());
    buf.extend_from_slice(&child_count.to_le_bytes());
    let header_crc = crc32c(&buf[..HEADER_CRC_COVER]);
    buf.extend_from_slice(&header_crc.to_le_bytes());

    for header in headers.iter().skip(1) {
        let start = buf.len();
        buf.extend_from_slice(&RECORD_MAGIC);
        buf.extend_from_slice(&header.serialize());
        let record_crc = crc32c(&buf[start..start + RECORD_CRC_COVER]);
        buf.extend_from_slice(&record_crc.to_le_bytes());
    }
    buf
}

/// Reconstruct a chain from its on-disk image, verifying every CRC and replaying
/// every header through the frozen §17 pipeline. Never trusts stored work/tip.
pub fn decode(bytes: &[u8]) -> Result<FrozenChain, StoreError> {
    if bytes.len() < HEADER_SECTION_LEN {
        return Err(StoreError::Truncated);
    }
    if bytes[0..4] != FILE_MAGIC {
        return Err(StoreError::BadFileMagic);
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != FORMAT_VERSION {
        return Err(StoreError::UnsupportedVersion(version));
    }
    let stored_header_crc = u32::from_le_bytes([bytes[156], bytes[157], bytes[158], bytes[159]]);
    if crc32c(&bytes[..HEADER_CRC_COVER]) != stored_header_crc {
        return Err(StoreError::HeaderCrcMismatch);
    }

    let network_magic = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    let mut pow_limit_bytes = [0u8; 32];
    pow_limit_bytes.copy_from_slice(&bytes[12..44]);
    let pow_limit = U256::from_be_bytes(pow_limit_bytes);
    let scratchpad = u64::from_le_bytes([
        bytes[44], bytes[45], bytes[46], bytes[47], bytes[48], bytes[49], bytes[50], bytes[51],
    ]) as usize;
    let iterations = u32::from_le_bytes([bytes[52], bytes[53], bytes[54], bytes[55]]);
    let genesis_header =
        CanonicalHeader::deserialize(&bytes[56..148]).map_err(StoreError::BadHeader)?;
    let child_count = u64::from_le_bytes([
        bytes[148], bytes[149], bytes[150], bytes[151], bytes[152], bytes[153], bytes[154],
        bytes[155],
    ]);

    let pow_params = VeltrisHashParams::new(scratchpad, iterations);
    let spec = GenesisSpec::from_header(genesis_header, network_magic, pow_limit, pow_params)
        .map_err(StoreError::BadGenesis)?;
    let mut chain = FrozenChain::new(spec).map_err(StoreError::BadGenesis)?;

    let records = &bytes[HEADER_SECTION_LEN..];
    let need = (child_count as usize)
        .checked_mul(RECORD_LEN)
        .ok_or(StoreError::Truncated)?;
    if records.len() < need {
        return Err(StoreError::Truncated);
    }
    if records.len() > need {
        return Err(StoreError::TrailingBytes);
    }

    for i in 0..child_count {
        let off = (i as usize) * RECORD_LEN;
        let rec = &records[off..off + RECORD_LEN];
        if rec[0..4] != RECORD_MAGIC {
            return Err(StoreError::BadRecordMagic { index: i });
        }
        let stored_crc = u32::from_le_bytes([rec[96], rec[97], rec[98], rec[99]]);
        if crc32c(&rec[..RECORD_CRC_COVER]) != stored_crc {
            return Err(StoreError::RecordCrcMismatch { index: i });
        }
        // Re-validate through the frozen pipeline; this recomputes work, the tip,
        // ASERT, and MTP, and rejects invalid ancestry/PoW/difficulty/timestamp.
        chain
            .append(&rec[4..4 + HEADER_LEN])
            .map_err(StoreError::Replay)?;
    }
    Ok(chain)
}

// ---------------------------------------------------------------------------
// File I/O (atomic)
// ---------------------------------------------------------------------------

fn tmp_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".tmp");
    PathBuf::from(s)
}

/// Atomically persist `chain` to `path`: write the full image to a sibling
/// `*.tmp`, `fsync` it, and `rename` it over `path`. A crash never leaves a
/// partially-written database in place.
pub fn save(path: &Path, chain: &FrozenChain) -> Result<(), StoreError> {
    let bytes = encode(chain);
    let tmp = tmp_path(path);
    // Clear any stale temp from a previous interrupted write; it is only ever the
    // source of a rename, never read.
    let _ = std::fs::remove_file(&tmp);
    {
        let mut f = std::fs::File::create(&tmp).map_err(io_err)?;
        f.write_all(&bytes).map_err(io_err)?;
        f.sync_all().map_err(io_err)?;
    }
    std::fs::rename(&tmp, path).map_err(io_err)?;
    // Best-effort: fsync the directory so the rename itself is durable.
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = std::fs::File::open(dir).and_then(|f| f.sync_all());
        }
    }
    Ok(())
}

/// Load a chain from `path`, reconstructing and re-validating it entirely.
pub fn load(path: &Path) -> Result<FrozenChain, StoreError> {
    let bytes = std::fs::read(path).map_err(io_err)?;
    decode(&bytes)
}

/// Load a chain and verify it was written for the `expected` network (same magic,
/// pow-limit, genesis header, and VeltrisHash params). Returns
/// [`StoreError::WrongNetwork`] on mismatch.
pub fn load_for(path: &Path, expected: &GenesisSpec) -> Result<FrozenChain, StoreError> {
    let chain = load(path)?;
    let got = chain.genesis_spec();
    let same = got.params().network_magic() == expected.params().network_magic()
        && got.params().pow_limit() == expected.params().pow_limit()
        && got.header() == expected.header()
        && got.pow_params().scratchpad_bytes == expected.pow_params().scratchpad_bytes
        && got.pow_params().iterations == expected.pow_params().iterations;
    if !same {
        return Err(StoreError::WrongNetwork);
    }
    Ok(chain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asert::asert_next_target;
    use crate::block_validation::{ConsensusError, header_pow_hash};
    use crate::compact_target::{decode_compact_target, encode_compact_target};
    use crate::pow_compare::hash_meets_target;
    use crate::types::median_time_past;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn cheap() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }

    const SYN_MAGIC: u32 = 0x5445_5354; // "TEST"
    const SYN_MAGIC_B: u32 = 0x564C_5444; // "VLTD"
    const SYN_POW_LIMIT: U256 = U256::pow2(255);
    const T0: u64 = 1_700_000_000;

    fn syn_genesis_nbits() -> u32 {
        encode_compact_target(U256::pow2(254)).expect("2^254 encodes")
    }

    fn grind_genesis(magic: u32, pow_params: &VeltrisHashParams) -> CanonicalHeader {
        let nbits = syn_genesis_nbits();
        let target = decode_compact_target(nbits, SYN_POW_LIMIT).unwrap();
        let mut nonce = 0u64;
        loop {
            let h = CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp: T0,
                nbits,
                nonce,
            };
            if hash_meets_target(&header_pow_hash(magic, &h.serialize(), pow_params), target) {
                return h;
            }
            nonce += 1;
        }
    }

    fn syn_chain(magic: u32, children: usize) -> FrozenChain {
        let params = cheap();
        let genesis = grind_genesis(magic, &params);
        let spec = GenesisSpec::from_header(genesis, magic, SYN_POW_LIMIT, params).unwrap();
        let mut chain = FrozenChain::new(spec).unwrap();
        let mut t = T0 + 600;
        for _ in 0..children {
            let child = mine_child(&chain, t);
            chain.append(&child).unwrap();
            t += 600;
        }
        chain
    }

    fn mine_child(chain: &FrozenChain, timestamp: u64) -> [u8; HEADER_LEN] {
        let params = chain.params();
        let anchor = params.anchor();
        let tip = chain.tip();
        let ancestors = chain.ancestor_timestamps();
        let mtp = median_time_past(&ancestors);
        let expected = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            tip.height,
            mtp as i64,
            params.pow_limit(),
        );
        let nbits = encode_compact_target(expected).unwrap();
        let target = decode_compact_target(nbits, params.pow_limit()).unwrap();
        let mut nonce = 0u64;
        loop {
            let h = CanonicalHeader {
                height: tip.height + 1,
                prev_hash: tip.hash,
                merkle_root: [0u8; 32],
                timestamp,
                nbits,
                nonce,
            };
            let s = h.serialize();
            if hash_meets_target(
                &header_pow_hash(params.network_magic(), &s, chain.pow_params()),
                target,
            ) {
                return s;
            }
            nonce += 1;
        }
    }

    fn tmp(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_fstore_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("chain.vfcs")
    }

    fn assert_equal_chains(a: &FrozenChain, b: &FrozenChain) {
        assert_eq!(a.height(), b.height());
        assert_eq!(a.tip().hash, b.tip().hash);
        assert_eq!(a.total_work(), b.total_work());
        assert_eq!(a.genesis_hash(), b.genesis_hash());
        assert_eq!(encode(a), encode(b));
    }

    // -- empty (genesis-only) + genesis-only reload -------------------------

    #[test]
    fn genesis_only_chain_round_trips() {
        let chain = syn_chain(SYN_MAGIC, 0);
        assert_eq!(chain.len(), 1); // genesis only, no children ("empty" of blocks)
        let path = tmp("genesis_only");
        save(&path, &chain).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_equal_chains(&chain, &loaded);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn load_recomputes_work_and_tip_not_from_stored_state() {
        // The file stores no work/tip; the loaded chain must still have them.
        let chain = syn_chain(SYN_MAGIC, 3);
        let path = tmp("recompute");
        save(&path, &chain).unwrap();
        let loaded = load(&path).unwrap();
        assert!(loaded.total_work() > U256::ZERO);
        assert_eq!(loaded.height(), 3);
        assert_equal_chains(&chain, &loaded);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // -- multiple valid headers + reload equality ---------------------------

    #[test]
    fn multiple_headers_reload_is_equal() {
        let chain = syn_chain(SYN_MAGIC, 6);
        let path = tmp("multi");
        save(&path, &chain).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.height(), 6);
        assert_equal_chains(&chain, &loaded);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // -- deterministic serialization + replay -------------------------------

    #[test]
    fn serialization_is_deterministic() {
        let chain = syn_chain(SYN_MAGIC, 4);
        assert_eq!(encode(&chain), encode(&chain));
        // decode(encode(x)) reproduces x.
        let back = decode(&encode(&chain)).unwrap();
        assert_equal_chains(&chain, &back);
    }

    #[test]
    fn replay_is_deterministic_across_two_loads() {
        let chain = syn_chain(SYN_MAGIC, 5);
        let path = tmp("replay");
        save(&path, &chain).unwrap();
        let a = load(&path).unwrap();
        let b = load(&path).unwrap();
        assert_equal_chains(&a, &b);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // -- restart after clean shutdown ---------------------------------------

    #[test]
    fn restart_after_clean_shutdown_reopens_the_same_chain() {
        let chain = syn_chain(SYN_MAGIC, 4);
        let path = tmp("restart");
        save(&path, &chain).unwrap();
        drop(chain);
        // "Process restart": a fresh load from disk with no in-memory state.
        let reopened = load(&path).unwrap();
        let expected = syn_chain(SYN_MAGIC, 0); // same deterministic genesis
        assert_eq!(reopened.genesis_hash(), expected.genesis_hash());
        assert_eq!(reopened.height(), 4);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // -- truncated database + torn tail -------------------------------------

    #[test]
    fn truncated_header_section_is_rejected() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let bytes = encode(&chain);
        assert_eq!(decode(&bytes[..100]).unwrap_err(), StoreError::Truncated);
    }

    #[test]
    fn torn_tail_final_record_is_rejected() {
        let chain = syn_chain(SYN_MAGIC, 3);
        let bytes = encode(&chain);
        // Cut the last record in half: count says 3, only 2.5 records present.
        let cut = bytes.len() - RECORD_LEN / 2;
        assert_eq!(decode(&bytes[..cut]).unwrap_err(), StoreError::Truncated);
    }

    #[test]
    fn trailing_bytes_are_rejected() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let mut bytes = encode(&chain);
        bytes.extend_from_slice(&[0u8; 10]);
        assert_eq!(decode(&bytes).unwrap_err(), StoreError::TrailingBytes);
    }

    // -- corrupted bytes ----------------------------------------------------

    #[test]
    fn corrupted_header_section_fails_crc() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let mut bytes = encode(&chain);
        bytes[60] ^= 0xFF; // flip a byte inside the genesis header region
        assert_eq!(decode(&bytes).unwrap_err(), StoreError::HeaderCrcMismatch);
    }

    #[test]
    fn corrupted_record_fails_crc() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let mut bytes = encode(&chain);
        // Flip a byte inside the first record's header.
        let off = HEADER_SECTION_LEN + 10;
        bytes[off] ^= 0xFF;
        assert_eq!(
            decode(&bytes).unwrap_err(),
            StoreError::RecordCrcMismatch { index: 0 }
        );
    }

    #[test]
    fn bad_file_magic_is_rejected() {
        let chain = syn_chain(SYN_MAGIC, 1);
        let mut bytes = encode(&chain);
        bytes[0] = b'X';
        assert_eq!(decode(&bytes).unwrap_err(), StoreError::BadFileMagic);
    }

    // -- duplicate records / heights ----------------------------------------

    #[test]
    fn duplicate_height_records_are_rejected_by_replay() {
        // Craft a file that claims 2 children but stores the height-1 record twice.
        let chain = syn_chain(SYN_MAGIC, 1);
        let bytes = encode(&chain);
        let record = bytes[HEADER_SECTION_LEN..HEADER_SECTION_LEN + RECORD_LEN].to_vec();
        // Rebuild header section with child_count = 2 and a fixed header CRC.
        let mut hs = bytes[..HEADER_SECTION_LEN].to_vec();
        hs[148..156].copy_from_slice(&2u64.to_le_bytes());
        let crc = crc32c(&hs[..HEADER_CRC_COVER]);
        hs[156..160].copy_from_slice(&crc.to_le_bytes());
        let mut forged = hs;
        forged.extend_from_slice(&record);
        forged.extend_from_slice(&record); // duplicate height-1 record
        // Replay: the second append expects height 2 but gets height 1.
        assert_eq!(
            decode(&forged).unwrap_err(),
            StoreError::Replay(AppendError::Rejected(ConsensusError::WrongHeight {
                got: 1,
                expected: 2
            }))
        );
    }

    // -- consensus-invalid records surfaced by replay -----------------------

    /// Rebuild a single-child file whose child header has one field tampered, with
    /// a correct record CRC (so framing passes and replay is exercised).
    fn forge_single_child(mutate: impl Fn(&mut CanonicalHeader)) -> Vec<u8> {
        let base = syn_chain(SYN_MAGIC, 1);
        let bytes = encode(&base);
        let mut header =
            CanonicalHeader::deserialize(&bytes[HEADER_SECTION_LEN + 4..HEADER_SECTION_LEN + 96])
                .unwrap();
        mutate(&mut header);
        let mut rec = Vec::new();
        rec.extend_from_slice(&RECORD_MAGIC);
        rec.extend_from_slice(&header.serialize());
        let crc = crc32c(&rec[..RECORD_CRC_COVER]);
        rec.extend_from_slice(&crc.to_le_bytes());
        let mut out = bytes[..HEADER_SECTION_LEN].to_vec();
        out.extend_from_slice(&rec);
        out
    }

    #[test]
    fn invalid_ancestry_is_rejected_by_replay() {
        let forged = forge_single_child(|h| h.prev_hash[0] ^= 0xFF);
        assert_eq!(
            decode(&forged).unwrap_err(),
            StoreError::Replay(AppendError::Rejected(ConsensusError::WrongPrevHash))
        );
    }

    #[test]
    fn invalid_asert_difficulty_is_rejected_by_replay() {
        // Change nBits away from the ASERT-required value (still canonical).
        let forged = forge_single_child(|h| {
            let bumped = decode_compact_target(h.nbits, SYN_POW_LIMIT)
                .unwrap()
                .shr(1);
            h.nbits = encode_compact_target(bumped).unwrap();
        });
        assert!(matches!(
            decode(&forged).unwrap_err(),
            StoreError::Replay(AppendError::Rejected(
                ConsensusError::WrongDifficulty { .. }
            ))
        ));
    }

    #[test]
    fn invalid_mtp_timestamp_is_rejected_by_replay() {
        let forged = forge_single_child(|h| h.timestamp = T0); // == genesis time
        assert!(matches!(
            decode(&forged).unwrap_err(),
            StoreError::Replay(AppendError::Rejected(
                ConsensusError::TimestampTooOld { .. }
            ))
        ));
    }

    #[test]
    fn invalid_pow_is_rejected_by_replay() {
        // Keep nBits (so ASERT passes) but break the nonce so PoW fails.
        let forged = forge_single_child(|h| h.nonce = h.nonce.wrapping_add(1));
        assert!(matches!(
            decode(&forged).unwrap_err(),
            StoreError::Replay(AppendError::Rejected(ConsensusError::InsufficientPow))
        ));
    }

    // -- wrong-network database ---------------------------------------------

    #[test]
    fn wrong_network_database_is_rejected_by_load_for() {
        let chain_a = syn_chain(SYN_MAGIC, 2);
        let path = tmp("wrongnet");
        save(&path, &chain_a).unwrap();
        // Expect network B: same everything except magic.
        let genesis_b = grind_genesis(SYN_MAGIC_B, &cheap());
        let spec_b =
            GenesisSpec::from_header(genesis_b, SYN_MAGIC_B, SYN_POW_LIMIT, cheap()).unwrap();
        assert_eq!(
            load_for(&path, &spec_b).unwrap_err(),
            StoreError::WrongNetwork
        );
        // The matching network loads fine.
        let genesis_a = grind_genesis(SYN_MAGIC, &cheap());
        let spec_a =
            GenesisSpec::from_header(genesis_a, SYN_MAGIC, SYN_POW_LIMIT, cheap()).unwrap();
        assert!(load_for(&path, &spec_a).is_ok());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // -- atomicity: a stale temp does not affect the committed file ----------

    #[test]
    fn a_stale_temp_file_does_not_corrupt_a_load() {
        let chain = syn_chain(SYN_MAGIC, 2);
        let path = tmp("stale_tmp");
        save(&path, &chain).unwrap();
        // Simulate a crashed write: leave garbage in the sibling temp.
        std::fs::write(tmp_path(&path), b"partial garbage").unwrap();
        // The committed file still loads correctly; the temp is never read.
        let loaded = load(&path).unwrap();
        assert_equal_chains(&chain, &loaded);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn crc32c_known_vector() {
        assert_eq!(crc32c(b"123456789"), 0xE306_9283);
    }

    #[test]
    fn missing_file_is_an_io_error() {
        let path = tmp("missing");
        // No save; the file does not exist.
        assert!(matches!(load(&path).unwrap_err(), StoreError::Io(_)));
    }
}
