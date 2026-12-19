//! Persistence for the explorer index (Phase 117).
//!
//! The index is a **read model**, so this file is a cache, not a ledger: losing
//! it costs a rebuild and nothing more. It still follows the same discipline as
//! the chain stores — magic, explicit version, a trailing BLAKE3 checked *before*
//! any field is interpreted, and an atomic temp + `fsync` + rename write — so a
//! crash can never leave a half-written index that is silently believed.
//!
//! ```text
//! magic    [4]  "VEXI"
//! version  u32  = 1
//! network  u8   0 mainnet | 1 testnet | 2 devnet
//! reserved [3]  zero
//! powlimit [32] big-endian
//! genesis  [32]
//! tip      u64 height ‖ [32] hash
//! issuance u64
//! bytes    u128 (16, little-endian)
//! blocks · transactions · addresses · outputs   (each: count then records)
//! digest   [32]  BLAKE3("Veltris/explorer-index/1" ‖ everything above)
//! ```
//!
//! Every index is a `BTreeMap`, so the encoding is canonical: the same chain
//! always produces the same bytes, and [`commitment`] over those bytes is a
//! fingerprint two nodes can compare.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::econ_address::AddressNetwork;
use crate::u256::U256;
use crate::utxo::OutPoint;

use super::{
    AddressIndex, BlockIndex, CorruptReason, Explorer, ExplorerConfig, ExplorerError, TxIndex,
    UtxoIndex,
};

/// File magic.
pub const INDEX_MAGIC: [u8; 4] = *b"VEXI";
/// The format version this build writes and accepts.
pub const INDEX_VERSION: u32 = 1;
/// Domain tag for the trailing digest and for [`commitment`].
const TAG_INDEX: &[u8] = b"Veltris/explorer-index/1";
/// Maximum accepted index file size.
pub const MAX_INDEX_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;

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
    /// Bytes consumed so far.
    pub fn offset(&self) -> usize {
        self.offset
    }
    /// Whether every byte has been consumed.
    pub fn done(&self) -> bool {
        self.offset == self.bytes.len()
    }
    /// Bytes not yet consumed.
    pub fn remaining(&self) -> usize {
        self.bytes.len() - self.offset
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ExplorerError> {
        if self.offset + n > self.bytes.len() {
            return Err(ExplorerError::CorruptIndex(CorruptReason::Truncated {
                needed: self.offset + n,
                available: self.bytes.len(),
            }));
        }
        let slice = &self.bytes[self.offset..self.offset + n];
        self.offset += n;
        Ok(slice)
    }

    /// One byte.
    pub fn u8(&mut self) -> Result<u8, ExplorerError> {
        Ok(self.take(1)?[0])
    }
    /// A boolean (`0` or `1`; anything else is corruption).
    pub fn bool(&mut self) -> Result<bool, ExplorerError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ExplorerError::CorruptIndex(CorruptReason::BadField {
                field: "bool",
            })),
        }
    }
    /// A little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, ExplorerError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    /// A little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, ExplorerError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    /// A little-endian `u128`.
    pub fn u128(&mut self) -> Result<u128, ExplorerError> {
        Ok(u128::from_le_bytes(self.take(16)?.try_into().unwrap()))
    }
    /// A 32-byte value.
    pub fn hash(&mut self) -> Result<[u8; 32], ExplorerError> {
        Ok(self.take(32)?.try_into().unwrap())
    }
    /// An outpoint (`txid ‖ index`).
    pub fn outpoint(&mut self) -> Result<OutPoint, ExplorerError> {
        let txid = self.hash()?;
        let index = self.u32()?;
        Ok(OutPoint::new(txid, index))
    }
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

/// The canonical byte form of the whole index (without the trailing digest).
pub fn encode_payload(e: &Explorer) -> Vec<u8> {
    let (blocks, txs, addresses, utxos, genesis, tip_height, tip_hash, issuance, bytes) =
        e.index_parts();
    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(&INDEX_MAGIC);
    out.extend_from_slice(&INDEX_VERSION.to_le_bytes());
    out.push(e.config().network.to_byte());
    out.extend_from_slice(&[0u8; 3]);
    out.extend_from_slice(&e.config().pow_limit.to_be_bytes());
    out.extend_from_slice(&genesis);
    out.extend_from_slice(&tip_height.to_le_bytes());
    out.extend_from_slice(&tip_hash);
    out.extend_from_slice(&issuance.to_le_bytes());
    out.extend_from_slice(&bytes.to_le_bytes());
    blocks.encode(&mut out);
    txs.encode(&mut out);
    addresses.encode(&mut out);
    utxos.encode(&mut out);
    out
}

/// The full file image: payload plus its digest.
pub fn encode(e: &Explorer) -> Vec<u8> {
    let mut out = encode_payload(e);
    let digest = digest_of(&out);
    out.extend_from_slice(&digest);
    out
}

/// A BLAKE3 fingerprint of the entire index. Identical chains yield identical
/// commitments; a rebuild yields the same commitment as incremental indexing.
pub fn commitment(e: &Explorer) -> [u8; 32] {
    digest_of(&encode_payload(e))
}

fn digest_of(payload: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(TAG_INDEX);
    h.update(payload);
    *h.finalize().as_bytes()
}

/// Parse a file image, verifying magic, version, and integrity first.
pub fn decode(bytes: &[u8]) -> Result<Explorer, ExplorerError> {
    if bytes.len() < 4 + 4 + 4 + 32 + 32 + 8 + 32 + 8 + 16 + 32 {
        return Err(ExplorerError::CorruptIndex(CorruptReason::Truncated {
            needed: 4 + 4 + 4 + 32 + 32 + 8 + 32 + 8 + 16 + 32,
            available: bytes.len(),
        }));
    }
    if bytes[0..4] != INDEX_MAGIC {
        return Err(ExplorerError::CorruptIndex(CorruptReason::BadMagic));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    if version != INDEX_VERSION {
        return Err(ExplorerError::UnsupportedVersion {
            got: version,
            expected: INDEX_VERSION,
        });
    }
    // Integrity before interpretation.
    let split = bytes.len() - 32;
    if digest_of(&bytes[..split]) != bytes[split..] {
        return Err(ExplorerError::CorruptIndex(CorruptReason::Integrity));
    }

    let mut r = Reader::new(&bytes[..split]);
    let _magic = r.take(4)?;
    let _version = r.u32()?;
    let network = AddressNetwork::from_byte(r.u8()?).ok_or(ExplorerError::CorruptIndex(
        CorruptReason::BadField { field: "network" },
    ))?;
    let reserved = r.take(3)?;
    if reserved != [0u8; 3] {
        return Err(ExplorerError::CorruptIndex(CorruptReason::BadField {
            field: "reserved",
        }));
    }
    let pow_limit = U256::from_be_bytes(r.hash()?);
    let genesis = r.hash()?;
    let tip_height = r.u64()?;
    let tip_hash = r.hash()?;
    let issuance = r.u64()?;
    let total_bytes = r.u128()?;
    let blocks = BlockIndex::decode(&mut r)?;
    let txs = TxIndex::decode(&mut r)?;
    let addresses = AddressIndex::decode(&mut r)?;
    let utxos = UtxoIndex::decode(&mut r)?;
    if !r.done() {
        return Err(ExplorerError::CorruptIndex(CorruptReason::TrailingBytes {
            count: r.remaining(),
        }));
    }
    Ok(Explorer::from_parts(
        ExplorerConfig { pow_limit, network },
        blocks,
        txs,
        addresses,
        utxos,
        genesis,
        tip_height,
        tip_hash,
        issuance,
        total_bytes,
    ))
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// Write the index to `path` atomically (temp + `fsync` + rename + directory
/// `fsync`). Errors never carry the path.
pub fn save(path: &Path, e: &Explorer) -> Result<(), ExplorerError> {
    let bytes = encode(e);
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir).map_err(|_| ExplorerError::Io("create directory"))?;
        }
    }
    {
        let mut f = File::create(&tmp).map_err(|_| ExplorerError::Io("create index file"))?;
        f.write_all(&bytes)
            .map_err(|_| ExplorerError::Io("write index file"))?;
        f.sync_all()
            .map_err(|_| ExplorerError::Io("sync index file"))?;
    }
    std::fs::rename(&tmp, path).map_err(|_| ExplorerError::Io("rename index file"))?;
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            let _ = File::open(dir).and_then(|f| f.sync_all());
        }
    }
    Ok(())
}

/// Read the index from `path`.
pub fn load(path: &Path) -> Result<Explorer, ExplorerError> {
    let meta = std::fs::metadata(path).map_err(|_| ExplorerError::Io("stat index file"))?;
    if meta.len() > MAX_INDEX_FILE_BYTES {
        return Err(ExplorerError::CorruptIndex(CorruptReason::BadField {
            field: "file size",
        }));
    }
    let bytes = std::fs::read(path).map_err(|_| ExplorerError::Io("read index file"))?;
    decode(&bytes)
}

/// Delete a stored index, so the next open rebuilds from the chain. Missing is
/// success: the goal is "no index on disk".
pub fn delete(path: &Path) -> Result<(), ExplorerError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ExplorerError::Io("delete index file")),
    }
}
