//! Canonical economic block-body serialization (Economic-Consensus-v1 §2, §4–§6).
//!
//! **Phase 102 scope: serialization and commitments ONLY.** This module
//! implements the data structures, the fixed-width canonical byte encoding, the
//! `txid`/`wtxid` transaction identifiers, and the Merkle-root body commitment
//! **exactly** as frozen in `docs/consensus/Economic-Consensus-v1.md`. It does
//! **not** implement any economic rule: no UTXO set, no signature verification,
//! no fees, no subsidy, no coinbase-position/maturity checks, no ordering
//! semantics — those are later phases (see the module tail for the stub map).
//!
//! The existing 92-byte frozen header ([`crate::header`]) is unchanged; its
//! `merkle_root` field is the commitment produced by [`BlockBody::merkle_root`].
//!
//! # Canonical encoding (spec §2)
//!
//! Fixed-width, little-endian, **exactly one valid encoding**, no varints. All
//! counts are `u32`, amounts `u64` Stardust, hashes/public keys 32 bytes,
//! signatures 64 bytes. Any non-canonical input (wrong length, unknown version,
//! unknown output type, trailing bytes, oversized body) is rejected (fail closed).

use std::collections::HashSet;

// ---------------------------------------------------------------------------
// Frozen constants (spec §1, §4)
// ---------------------------------------------------------------------------

/// The only accepted transaction version (spec §4.2).
pub const TX_VERSION: u32 = 1;
/// Maximum serialized block-body size in bytes (spec §1, §11).
pub const MAX_BLOCK_BODY_BYTES: usize = 1_000_000;
/// The sentinel `prev_index` of the coinbase input (spec §1, §6.1).
pub const COINBASE_PREV_INDEX: u32 = 0xFFFF_FFFF;
/// The `sequence` value meaning "final" (spec §1, §4.5).
pub const SEQUENCE_FINAL: u32 = 0xFFFF_FFFF;
/// The only defined output type: P2PKH-Ed25519 (spec §3, §4.1).
pub const OUTPUT_TYPE_P2PKH_ED25519: u8 = 0;

/// Serialized length of one [`TxInput`] (spec §4.1).
pub const INPUT_LEN: usize = 136;
/// Serialized length of one [`TxOutput`] (spec §4.1).
pub const OUTPUT_LEN: usize = 41;

/// The genesis (height 0) body commitment: all-zero, since genesis has no body
/// (spec §0, §5).
pub const GENESIS_MERKLE_ROOT: [u8; 32] = [0u8; 32];

// Domain-separation tags (spec §2). Hashed as `TAG ‖ payload`.
const TAG_TXID: &[u8] = b"Veltris/txid/1";
const TAG_WTXID: &[u8] = b"Veltris/wtxid/1";
const TAG_MERKLE_LEAF: &[u8] = b"Veltris/merkle-leaf/1";
const TAG_MERKLE_NODE: &[u8] = b"Veltris/merkle-node/1";

fn tagged_hash(tag: &[u8], data: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(tag);
    h.update(data);
    *h.finalize().as_bytes()
}

fn tagged_hash2(tag: &[u8], a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(tag);
    h.update(a);
    h.update(b);
    *h.finalize().as_bytes()
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a byte string is not a canonical transaction or block body. Structural
/// (encoding) errors only; no economic rule is evaluated here.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum BodyError {
    /// The buffer ended before a fixed-size field could be read.
    Truncated,
    /// Extra bytes remained after the declared structure.
    TrailingBytes,
    /// The serialized body exceeds [`MAX_BLOCK_BODY_BYTES`].
    TooLarge { got: usize },
    /// A body declared zero transactions (spec §6: `tx_count ≥ 1`).
    ZeroTransactions,
    /// A transaction version other than [`TX_VERSION`].
    BadVersion { got: u32 },
    /// A transaction declared zero inputs (spec §4.1: `input_count ≥ 1`).
    ZeroInputs,
    /// A transaction declared zero outputs (spec §4.1: `output_count ≥ 1`).
    ZeroOutputs,
    /// An output used an unknown `output_type` (spec §4.1 decoder rule).
    UnknownOutputType { got: u8 },
    /// Two transactions in one body share a `txid` (spec §5, §7.2 E3). Rejecting
    /// duplicate `txid`s also rejects byte-identical (duplicate `wtxid`)
    /// transactions.
    DuplicateTxid { index: usize },
}

impl core::fmt::Display for BodyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            BodyError::Truncated => write!(f, "truncated: buffer ended mid-field"),
            BodyError::TrailingBytes => write!(f, "trailing bytes after structure"),
            BodyError::TooLarge { got } => {
                write!(f, "body too large: {got} > {MAX_BLOCK_BODY_BYTES}")
            }
            BodyError::ZeroTransactions => write!(f, "body has zero transactions"),
            BodyError::BadVersion { got } => write!(f, "bad tx version {got} (want {TX_VERSION})"),
            BodyError::ZeroInputs => write!(f, "transaction has zero inputs"),
            BodyError::ZeroOutputs => write!(f, "transaction has zero outputs"),
            BodyError::UnknownOutputType { got } => write!(f, "unknown output_type {got}"),
            BodyError::DuplicateTxid { index } => {
                write!(f, "duplicate txid at transaction index {index}")
            }
        }
    }
}

impl std::error::Error for BodyError {}

// ---------------------------------------------------------------------------
// Byte reader (panic-free, fixed-size)
// ---------------------------------------------------------------------------

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], BodyError> {
        let end = self.pos.checked_add(n).ok_or(BodyError::Truncated)?;
        if end > self.buf.len() {
            return Err(BodyError::Truncated);
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, BodyError> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, BodyError> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, BodyError> {
        let s = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(s);
        Ok(u64::from_le_bytes(a))
    }
    fn array32(&mut self) -> Result<[u8; 32], BodyError> {
        let s = self.take(32)?;
        let mut a = [0u8; 32];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn array64(&mut self) -> Result<[u8; 64], BodyError> {
        let s = self.take(64)?;
        let mut a = [0u8; 64];
        a.copy_from_slice(s);
        Ok(a)
    }
    fn done(&self) -> bool {
        self.pos == self.buf.len()
    }
}

// ---------------------------------------------------------------------------
// TxInput / TxOutput
// ---------------------------------------------------------------------------

/// A transaction input (spec §4.1). For a coinbase, `pubkey` carries the
/// `coinbase_data` (height in bytes 0..8) and `signature` is all zero.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TxInput {
    /// Previously created transaction id being spent (coinbase: 32 zero bytes).
    pub prev_txid: [u8; 32],
    /// Output index within `prev_txid` (coinbase: [`COINBASE_PREV_INDEX`]).
    pub prev_index: u32,
    /// Spender's Ed25519 public key (coinbase: `coinbase_data`).
    pub pubkey: [u8; 32],
    /// Ed25519 signature over the sighash (coinbase: 64 zero bytes). **Not
    /// verified in this phase.**
    pub signature: [u8; 64],
    /// Sequence field, reserved (spec §4.5).
    pub sequence: u32,
}

impl TxInput {
    fn write(&self, out: &mut Vec<u8>, include_signature: bool) {
        out.extend_from_slice(&self.prev_txid);
        out.extend_from_slice(&self.prev_index.to_le_bytes());
        out.extend_from_slice(&self.pubkey);
        if include_signature {
            out.extend_from_slice(&self.signature);
        } else {
            out.extend_from_slice(&[0u8; 64]); // id-serialization zeroes signatures
        }
        out.extend_from_slice(&self.sequence.to_le_bytes());
    }
    fn read(r: &mut Reader) -> Result<TxInput, BodyError> {
        let prev_txid = r.array32()?;
        let prev_index = r.u32()?;
        let pubkey = r.array32()?;
        let signature = r.array64()?;
        let sequence = r.u32()?;
        Ok(TxInput {
            prev_txid,
            prev_index,
            pubkey,
            signature,
            sequence,
        })
    }
}

/// A transaction output (spec §4.1): a value locked to a public-key hash.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TxOutput {
    /// Value in Stardust. **Amount-range/dust rules are not enforced here.**
    pub amount: u64,
    /// Output type ([`OUTPUT_TYPE_P2PKH_ED25519`]).
    pub output_type: u8,
    /// Locking public-key hash (`BLAKE3("Veltris/pkh/1" ‖ pubkey)`).
    pub pkh: [u8; 32],
}

impl TxOutput {
    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.amount.to_le_bytes());
        out.push(self.output_type);
        out.extend_from_slice(&self.pkh);
    }
    fn read(r: &mut Reader) -> Result<TxOutput, BodyError> {
        let amount = r.u64()?;
        let output_type = r.u8()?;
        if output_type != OUTPUT_TYPE_P2PKH_ED25519 {
            return Err(BodyError::UnknownOutputType { got: output_type });
        }
        let pkh = r.array32()?;
        Ok(TxOutput {
            amount,
            output_type,
            pkh,
        })
    }
}

// ---------------------------------------------------------------------------
// Transaction
// ---------------------------------------------------------------------------

/// A canonical transaction (spec §4). Structural only — signatures/UTXOs/fees
/// are not evaluated in this phase.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Transaction {
    /// Transaction version (must be [`TX_VERSION`]).
    pub version: u32,
    /// Inputs (at least one).
    pub inputs: Vec<TxInput>,
    /// Outputs (at least one).
    pub outputs: Vec<TxOutput>,
    /// Absolute block-height locktime (spec §4.5). **Not enforced here.**
    pub locktime: u64,
}

impl Transaction {
    /// Build the coinbase transaction for `height` (spec §6.1): a single input
    /// with a null prevout and `coinbase_data = height_le(8) ‖ tag(24)`, a zero
    /// signature, and a final sequence. Structural representation only — subsidy
    /// and fees are **not** computed here.
    pub fn new_coinbase(height: u64, tag: [u8; 24], outputs: Vec<TxOutput>) -> Transaction {
        let mut coinbase_data = [0u8; 32];
        coinbase_data[0..8].copy_from_slice(&height.to_le_bytes());
        coinbase_data[8..32].copy_from_slice(&tag);
        Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: [0u8; 32],
                prev_index: COINBASE_PREV_INDEX,
                pubkey: coinbase_data,
                signature: [0u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs,
            locktime: 0,
        }
    }

    /// Structural coinbase predicate (spec §6.1): exactly one input with a null
    /// prevout and the coinbase sentinel index. Does **not** validate position,
    /// height binding, subsidy, or fees.
    pub fn is_coinbase(&self) -> bool {
        self.inputs.len() == 1
            && self.inputs[0].prev_txid == [0u8; 32]
            && self.inputs[0].prev_index == COINBASE_PREV_INDEX
    }

    /// The height bound into a coinbase's `coinbase_data` (bytes 0..8), if this is
    /// structurally a coinbase (spec §6.1). Structural read only.
    pub fn coinbase_height(&self) -> Option<u64> {
        if !self.is_coinbase() {
            return None;
        }
        let d = &self.inputs[0].pubkey;
        let mut h = [0u8; 8];
        h.copy_from_slice(&d[0..8]);
        Some(u64::from_le_bytes(h))
    }

    fn write(&self, out: &mut Vec<u8>, include_signatures: bool) {
        out.extend_from_slice(&self.version.to_le_bytes());
        out.extend_from_slice(&(self.inputs.len() as u32).to_le_bytes());
        for i in &self.inputs {
            i.write(out, include_signatures);
        }
        out.extend_from_slice(&(self.outputs.len() as u32).to_le_bytes());
        for o in &self.outputs {
            o.write(out);
        }
        out.extend_from_slice(&self.locktime.to_le_bytes());
    }

    /// Canonical full serialization including signatures (spec §4.1). This is the
    /// on-wire form used in the block body and for [`Transaction::wtxid`].
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out, true);
        out
    }

    /// Id-serialization: the canonical form with every input signature replaced by
    /// 64 zero bytes (spec §4.3). Preimage for [`Transaction::txid`].
    pub fn id_serialization(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(&mut out, false);
        out
    }

    /// Transaction id (spec §4.3): `BLAKE3("Veltris/txid/1" ‖ id_serialization)`.
    /// Independent of signatures — this is what UTXO references use.
    pub fn txid(&self) -> [u8; 32] {
        tagged_hash(TAG_TXID, &self.id_serialization())
    }

    /// Witness transaction id (spec §4.3):
    /// `BLAKE3("Veltris/wtxid/1" ‖ full_serialization)`. Commits signatures; this
    /// is what the Merkle tree (block commitment) is built over.
    pub fn wtxid(&self) -> [u8; 32] {
        tagged_hash(TAG_WTXID, &self.serialize())
    }

    fn read(r: &mut Reader) -> Result<Transaction, BodyError> {
        Transaction::read_in(r, false)
    }

    /// Read one transaction. `coinbase_slot` is true only for a block body's
    /// first transaction: there, and only for a coinbase-shaped transaction, an
    /// output count of zero is structurally readable. Whether it is *valid* is
    /// decided in context by economic validation (E6: only when the block's
    /// subsidy plus fees is zero). Everywhere else a transaction needs an output.
    fn read_in(r: &mut Reader, coinbase_slot: bool) -> Result<Transaction, BodyError> {
        let version = r.u32()?;
        if version != TX_VERSION {
            return Err(BodyError::BadVersion { got: version });
        }
        let input_count = r.u32()? as usize;
        if input_count == 0 {
            return Err(BodyError::ZeroInputs);
        }
        let mut inputs = Vec::new();
        for _ in 0..input_count {
            inputs.push(TxInput::read(r)?);
        }
        let output_count = r.u32()? as usize;
        let coinbase_shaped = inputs.len() == 1
            && inputs[0].prev_txid == [0u8; 32]
            && inputs[0].prev_index == COINBASE_PREV_INDEX;
        if output_count == 0 && !(coinbase_slot && coinbase_shaped) {
            return Err(BodyError::ZeroOutputs);
        }
        let mut outputs = Vec::new();
        for _ in 0..output_count {
            outputs.push(TxOutput::read(r)?);
        }
        let locktime = r.u64()?;
        Ok(Transaction {
            version,
            inputs,
            outputs,
            locktime,
        })
    }

    /// Parse a single canonical transaction, requiring no trailing bytes.
    pub fn deserialize(bytes: &[u8]) -> Result<Transaction, BodyError> {
        let mut r = Reader::new(bytes);
        let tx = Transaction::read(&mut r)?;
        if !r.done() {
            return Err(BodyError::TrailingBytes);
        }
        Ok(tx)
    }
}

// ---------------------------------------------------------------------------
// Merkle tree (spec §5)
// ---------------------------------------------------------------------------

/// The Merkle root over a list of `wtxid`s (spec §5). Domain-separated leaves and
/// nodes; on an **odd** level the last element is **promoted unchanged** (never
/// duplicated) — this, with duplicate rejection, defeats CVE-2012-2459. An empty
/// list yields [`GENESIS_MERKLE_ROOT`] (the no-body convention). A single element
/// yields its **leaf** hash.
pub fn merkle_root_of_wtxids(wtxids: &[[u8; 32]]) -> [u8; 32] {
    if wtxids.is_empty() {
        return GENESIS_MERKLE_ROOT;
    }
    let mut level: Vec<[u8; 32]> = wtxids
        .iter()
        .map(|w| tagged_hash(TAG_MERKLE_LEAF, w))
        .collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut i = 0;
        while i + 1 < level.len() {
            next.push(tagged_hash2(TAG_MERKLE_NODE, &level[i], &level[i + 1]));
            i += 2;
        }
        if i < level.len() {
            // Odd tail: promote unchanged (no duplication).
            next.push(level[i]);
        }
        level = next;
    }
    level[0]
}

// ---------------------------------------------------------------------------
// BlockBody
// ---------------------------------------------------------------------------

/// A canonical block body (spec §6): the ordered transaction list a header's
/// `merkle_root` commits to. **Serialization/commitment only** — coinbase
/// position, ordering, and every economic rule are deferred to later phases.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BlockBody {
    /// The transactions, in block order (the coinbase is expected first, but that
    /// is an economic rule not enforced here).
    pub transactions: Vec<Transaction>,
}

impl BlockBody {
    /// Serialize the body (spec §6): `tx_count u32 LE ‖ tx[0].. (full)`.
    pub fn serialize(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.transactions.len() as u32).to_le_bytes());
        for tx in &self.transactions {
            tx.write(&mut out, true);
        }
        out
    }

    /// The `wtxid`s of the body's transactions, in order.
    pub fn wtxids(&self) -> Vec<[u8; 32]> {
        self.transactions.iter().map(|t| t.wtxid()).collect()
    }

    /// The body commitment stored in `header.merkle_root` (spec §5).
    pub fn merkle_root(&self) -> [u8; 32] {
        merkle_root_of_wtxids(&self.wtxids())
    }

    /// Parse a canonical body: enforces size ≤ [`MAX_BLOCK_BODY_BYTES`],
    /// `tx_count ≥ 1`, canonical per-transaction encoding, no duplicate `txid`,
    /// and no trailing bytes. **No economic rule is evaluated.**
    pub fn deserialize(bytes: &[u8]) -> Result<BlockBody, BodyError> {
        if bytes.len() > MAX_BLOCK_BODY_BYTES {
            return Err(BodyError::TooLarge { got: bytes.len() });
        }
        let mut r = Reader::new(bytes);
        let tx_count = r.u32()? as usize;
        if tx_count == 0 {
            return Err(BodyError::ZeroTransactions);
        }
        let mut transactions = Vec::new();
        let mut seen: HashSet<[u8; 32]> = HashSet::with_capacity(tx_count.min(4096));
        for index in 0..tx_count {
            let tx = Transaction::read_in(&mut r, index == 0)?;
            if !seen.insert(tx.txid()) {
                return Err(BodyError::DuplicateTxid { index });
            }
            transactions.push(tx);
        }
        if !r.done() {
            return Err(BodyError::TrailingBytes);
        }
        Ok(BlockBody { transactions })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hx(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    // ---- canonical fixtures for reference vectors ----

    fn sample_coinbase() -> Transaction {
        Transaction::new_coinbase(
            1,
            [0u8; 24],
            vec![TxOutput {
                amount: 10_000_000_000, // era-0 subsidy, Stardust
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: [0x11u8; 32],
            }],
        )
    }

    fn sample_payment() -> Transaction {
        Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: [0x22u8; 32],
                prev_index: 0,
                pubkey: [0x33u8; 32],
                signature: [0x44u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: vec![TxOutput {
                amount: 5_000_000_000,
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: [0x55u8; 32],
            }],
            locktime: 0,
        }
    }

    // ---- structural sizes ----

    #[test]
    fn field_and_record_sizes_match_spec() {
        assert_eq!(INPUT_LEN, 136);
        assert_eq!(OUTPUT_LEN, 41);
        let cb = sample_coinbase();
        // version(4)+in_count(4)+1*input(136)+out_count(4)+1*output(41)+locktime(8)
        assert_eq!(cb.serialize().len(), 4 + 4 + 136 + 4 + 41 + 8);
        // id-serialization has the same length (signatures are zeroed, not removed).
        assert_eq!(cb.id_serialization().len(), cb.serialize().len());
    }

    // ---- deterministic serialization + round-trips ----

    #[test]
    fn transaction_round_trip_and_determinism() {
        for tx in [sample_coinbase(), sample_payment()] {
            let bytes = tx.serialize();
            assert_eq!(bytes, tx.serialize(), "serialize is deterministic");
            let back = Transaction::deserialize(&bytes).unwrap();
            assert_eq!(back, tx, "round-trips to an identical transaction");
            assert_eq!(back.serialize(), bytes, "re-serialize is byte-identical");
        }
    }

    #[test]
    fn body_round_trip_and_determinism() {
        let body = BlockBody {
            transactions: vec![sample_coinbase(), sample_payment()],
        };
        let bytes = body.serialize();
        assert_eq!(bytes, body.serialize());
        let back = BlockBody::deserialize(&bytes).unwrap();
        assert_eq!(back, body);
        assert_eq!(back.serialize(), bytes);
        assert_eq!(back.merkle_root(), body.merkle_root());
    }

    // ---- coinbase structure ----

    #[test]
    fn coinbase_is_structurally_recognized() {
        let cb = sample_coinbase();
        assert!(cb.is_coinbase());
        assert_eq!(cb.coinbase_height(), Some(1));
        let pay = sample_payment();
        assert!(!pay.is_coinbase());
        assert_eq!(pay.coinbase_height(), None);
        // The coinbase input carries the sentinel prevout.
        assert_eq!(cb.inputs[0].prev_txid, [0u8; 32]);
        assert_eq!(cb.inputs[0].prev_index, COINBASE_PREV_INDEX);
        assert_eq!(cb.inputs[0].signature, [0u8; 64]);
    }

    // ---- txid excludes signatures; wtxid commits them ----

    #[test]
    fn txid_ignores_signatures_wtxid_commits_them() {
        let mut a = sample_payment();
        let mut b = a.clone();
        b.inputs[0].signature = [0x99u8; 64]; // only the signature differs
        assert_eq!(a.txid(), b.txid(), "txid is independent of the signature");
        assert_ne!(a.wtxid(), b.wtxid(), "wtxid commits the signature");
        // txid and wtxid differ even when signatures are all-zero (distinct tags).
        a.inputs[0].signature = [0u8; 64];
        assert_ne!(a.txid(), a.wtxid());
    }

    // ---- Merkle edge cases (spec §5) ----

    #[test]
    fn merkle_empty_is_zero() {
        assert_eq!(merkle_root_of_wtxids(&[]), GENESIS_MERKLE_ROOT);
    }

    #[test]
    fn merkle_single_is_the_leaf_hash() {
        let w = [0xABu8; 32];
        let expect = tagged_hash(TAG_MERKLE_LEAF, &w);
        assert_eq!(merkle_root_of_wtxids(&[w]), expect);
    }

    #[test]
    fn merkle_odd_promotes_last_unchanged_not_duplicated() {
        let w = [[1u8; 32], [2u8; 32], [3u8; 32]];
        let l0 = tagged_hash(TAG_MERKLE_LEAF, &w[0]);
        let l1 = tagged_hash(TAG_MERKLE_LEAF, &w[1]);
        let l2 = tagged_hash(TAG_MERKLE_LEAF, &w[2]);
        // level1 = [node(l0,l1), l2(promoted)]; root = node(node(l0,l1), l2).
        let n01 = tagged_hash2(TAG_MERKLE_NODE, &l0, &l1);
        let expect = tagged_hash2(TAG_MERKLE_NODE, &n01, &l2);
        assert_eq!(merkle_root_of_wtxids(&w), expect);
        // A duplicated-last construction would differ (proving no duplication).
        let dup = tagged_hash2(TAG_MERKLE_NODE, &l2, &l2);
        let dup_root = tagged_hash2(TAG_MERKLE_NODE, &n01, &dup);
        assert_ne!(merkle_root_of_wtxids(&w), dup_root);
    }

    #[test]
    fn merkle_leaf_and_node_domains_are_separated() {
        // A leaf hash can never collide with a node hash: distinct tags.
        let x = [7u8; 32];
        let leaf = tagged_hash(TAG_MERKLE_LEAF, &x);
        let node = tagged_hash2(TAG_MERKLE_NODE, &x, &x);
        assert_ne!(leaf, node);
    }

    #[test]
    fn merkle_is_deterministic() {
        let ws: Vec<[u8; 32]> = (0..5u8).map(|i| [i; 32]).collect();
        assert_eq!(merkle_root_of_wtxids(&ws), merkle_root_of_wtxids(&ws));
    }

    // ---- empty-block (coinbase-only) behavior ----

    #[test]
    fn coinbase_only_block_root_is_its_leaf() {
        let cb = sample_coinbase();
        let body = BlockBody {
            transactions: vec![cb.clone()],
        };
        assert_eq!(
            body.merkle_root(),
            tagged_hash(TAG_MERKLE_LEAF, &cb.wtxid())
        );
        // round-trips as the minimal (single-transaction) body.
        let bytes = body.serialize();
        assert_eq!(BlockBody::deserialize(&bytes).unwrap(), body);
    }

    // ---- malformed / rejection ----

    #[test]
    fn rejects_zero_transactions() {
        let bytes = 0u32.to_le_bytes().to_vec();
        assert_eq!(
            BlockBody::deserialize(&bytes),
            Err(BodyError::ZeroTransactions)
        );
    }

    #[test]
    fn rejects_trailing_bytes() {
        let body = BlockBody {
            transactions: vec![sample_coinbase()],
        };
        let mut bytes = body.serialize();
        bytes.push(0x00);
        assert_eq!(
            BlockBody::deserialize(&bytes),
            Err(BodyError::TrailingBytes)
        );
    }

    #[test]
    fn rejects_truncated_body() {
        let body = BlockBody {
            transactions: vec![sample_payment()],
        };
        let bytes = body.serialize();
        assert_eq!(
            BlockBody::deserialize(&bytes[..bytes.len() - 1]),
            Err(BodyError::Truncated)
        );
    }

    #[test]
    fn rejects_bad_version_and_zero_counts_and_unknown_output_type() {
        // bad version
        let mut tx = sample_payment();
        tx.version = 2;
        assert_eq!(
            Transaction::deserialize(&tx.serialize()),
            Err(BodyError::BadVersion { got: 2 })
        );
        // unknown output type (hand-craft: flip the output_type byte)
        let good = sample_payment();
        let mut bytes = good.serialize();
        // output_type sits right after version(4)+in_count(4)+input(136)+out_count(4)+amount(8)
        let off = 4 + 4 + 136 + 4 + 8;
        bytes[off] = 9;
        assert_eq!(
            Transaction::deserialize(&bytes),
            Err(BodyError::UnknownOutputType { got: 9 })
        );
        // zero inputs / zero outputs are structurally impossible to build via the
        // public API, so craft the bytes directly:
        // version(1) + input_count(0)
        let mut zin = Vec::new();
        zin.extend_from_slice(&TX_VERSION.to_le_bytes());
        zin.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(Transaction::deserialize(&zin), Err(BodyError::ZeroInputs));
    }

    #[test]
    fn rejects_duplicate_txid() {
        // Two byte-identical transactions share a txid.
        let pay = sample_payment();
        let body = BlockBody {
            transactions: vec![pay.clone(), pay],
        };
        let bytes = body.serialize();
        assert_eq!(
            BlockBody::deserialize(&bytes),
            Err(BodyError::DuplicateTxid { index: 1 })
        );
    }

    #[test]
    fn rejects_oversized_body_before_parsing() {
        let bytes = vec![0u8; MAX_BLOCK_BODY_BYTES + 1];
        assert_eq!(
            BlockBody::deserialize(&bytes),
            Err(BodyError::TooLarge {
                got: MAX_BLOCK_BODY_BYTES + 1
            })
        );
    }

    #[test]
    fn max_size_boundary_is_accepted_structurally() {
        // A valid body padded (with extra outputs) to just under the cap parses.
        let mut outs = Vec::new();
        // Each output is 41 bytes; build a large but < 1 MB coinbase.
        for _ in 0..1000 {
            outs.push(TxOutput {
                amount: 1,
                output_type: OUTPUT_TYPE_P2PKH_ED25519,
                pkh: [0u8; 32],
            });
        }
        let body = BlockBody {
            transactions: vec![Transaction::new_coinbase(1, [0u8; 24], outs)],
        };
        let bytes = body.serialize();
        assert!(bytes.len() < MAX_BLOCK_BODY_BYTES);
        assert_eq!(BlockBody::deserialize(&bytes).unwrap(), body);
    }

    // ---- golden reference vectors (lock the byte format forever) ----
    //
    // These are the BLAKE3 domain-tagged commitments of the canonical fixtures
    // above. If any of these change, the serialization has changed incompatibly.

    // ---- golden reference vectors (lock the byte format & commitments forever) ----
    //
    // Canonical fixtures: sample_coinbase() (height 1, 10_000_000_000 Stardust to
    // pkh=0x11×32) and sample_payment() (spends 0x22×32:0 with sig 0x44×64, pays
    // 5_000_000_000 to pkh=0x55×32). Any change here means the serialization or a
    // commitment changed incompatibly. Mirrored in
    // docs/consensus/Block-Body-Reference-Vectors-v1.md.

    #[test]
    fn reference_vectors_are_stable() {
        let cb = sample_coinbase();
        let pay = sample_payment();
        let body = BlockBody {
            transactions: vec![cb.clone(), pay.clone()],
        };

        assert_eq!(
            hx(&cb.serialize()),
            "01000000010000000000000000000000000000000000000000000000000000000000000000000000ffffffff010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000ffffffff0100000000e40b54020000000011111111111111111111111111111111111111111111111111111111111111110000000000000000"
        );
        assert_eq!(
            hx(&cb.txid()),
            "88aa218a61b4ecbfe33f656f0bdadec50f7becf40876c38aab4b66a4cbb93660"
        );
        assert_eq!(
            hx(&cb.wtxid()),
            "e2820e0c4a603d0eea782ecad6bf67ee4d55336d97be9e042512248fffc86cf7"
        );
        assert_eq!(
            hx(&pay.serialize()),
            "0100000001000000222222222222222222222222222222222222222222222222222222222222222200000000333333333333333333333333333333333333333333333333333333333333333344444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444ffffffff0100000000f2052a010000000055555555555555555555555555555555555555555555555555555555555555550000000000000000"
        );
        assert_eq!(
            hx(&pay.txid()),
            "78283bceeb22b0fafd4013399ff4685e85815f151273076249483781b26892c1"
        );
        assert_eq!(
            hx(&pay.wtxid()),
            "a52fc5dc85ffc27c9d75b989366748366edb62eeea952a81c956db8426bf052b"
        );
        assert_eq!(
            hx(&body.merkle_root()),
            "3258066711fd1dee39e6fbf5e5c494e4d17b5228c06d4b1c925683330bbe75fd"
        );
    }

    // ---- the empty-coinbase slot: structural only, and only at position 0 ----

    fn empty_coinbase() -> Transaction {
        Transaction::new_coinbase(940_001, [0u8; 24], Vec::new())
    }

    fn zero_output_spend() -> Transaction {
        Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: [0x44; 32],
                prev_index: 0,
                pubkey: [1; 32],
                signature: [2; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: Vec::new(),
            locktime: 0,
        }
    }

    #[test]
    fn an_empty_coinbase_reads_only_as_a_bodys_first_transaction() {
        // First in a body: readable, and the encoding round-trips exactly.
        let body = BlockBody {
            transactions: vec![empty_coinbase()],
        };
        let bytes = body.serialize();
        assert_eq!(BlockBody::deserialize(&bytes), Ok(body.clone()));
        assert_eq!(BlockBody::deserialize(&bytes).unwrap().serialize(), bytes);
        // Same layout as always: the output count is simply 0.
        let tx = empty_coinbase().serialize();
        let count_at = 4 + 4 + INPUT_LEN;
        assert_eq!(&tx[count_at..count_at + 4], &0u32.to_le_bytes());
        assert_eq!(tx.len(), count_at + 4 + 8);

        // On its own, a transaction still needs an output -- even a coinbase.
        assert_eq!(Transaction::deserialize(&tx), Err(BodyError::ZeroOutputs));
        // Anywhere but first in a body, too.
        let later = BlockBody {
            transactions: vec![
                Transaction::new_coinbase(
                    1,
                    [0u8; 24],
                    vec![TxOutput {
                        amount: 1,
                        output_type: 0,
                        pkh: [3; 32],
                    }],
                ),
                empty_coinbase(),
            ],
        };
        assert_eq!(
            BlockBody::deserialize(&later.serialize()),
            Err(BodyError::ZeroOutputs)
        );
    }

    #[test]
    fn an_ordinary_transaction_with_no_outputs_never_reads() {
        assert_eq!(
            Transaction::deserialize(&zero_output_spend().serialize()),
            Err(BodyError::ZeroOutputs)
        );
        for txs in [
            vec![zero_output_spend()],
            vec![empty_coinbase(), zero_output_spend()],
        ] {
            let bytes = BlockBody { transactions: txs }.serialize();
            assert_eq!(BlockBody::deserialize(&bytes), Err(BodyError::ZeroOutputs));
        }
    }
}
