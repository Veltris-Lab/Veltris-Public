//! Frozen-consensus chain core (Phase 99a): a **generic, network-agnostic**
//! in-memory header chain built entirely on the frozen consensus library.
//!
//! This is the first rung of wiring the frozen VeltrisHash consensus into the
//! node. It owns accepted-header state, validates each new header through the
//! frozen [`crate::block_validation`] pipeline (spec §17), maintains cumulative
//! chain work, exposes the current tip, rejects wrong-network and invalid-ancestry
//! headers, and supports deterministic serialization/deserialization.
//!
//! # Network-agnostic by construction
//!
//! The chain is parameterized by an immutable [`GenesisSpec`] supplied at
//! construction — it hard-codes **no** network. The same code serves the frozen
//! testnet ([`testnet`]), a future mainnet (via a mainnet [`GenesisSpec`]), and
//! synthetic test chains. The Phase 98 testnet genesis is provided only by the
//! dedicated [`testnet_genesis_spec`]/[`testnet`] fixtures, never baked into the
//! core.
//!
//! # What this rung is *not*
//!
//! No on-disk persistence, no p2p, no mining loop, no wallet, no RPC — those are
//! later rungs. This module **consumes** the frozen consensus; it modifies no
//! frozen-consensus code and touches no mainnet placeholder.

use crate::block_validation::{
    AcceptedParent, Anchor, BlockValidationRequest, ConsensusError, ConsensusParams, DeferReason,
    ValidationOutcome, header_pow_hash, validate_header,
};
use crate::chain_work::checked_block_work;
use crate::compact_target::{CompactTargetError, decode_compact_target};
use crate::genesis::{MAINNET_MAGIC, POW_LIMIT};
use crate::header::{CanonicalHeader, HEADER_LEN, HeaderError};
use crate::pow_compare::hash_meets_target;
use crate::types::MEDIAN_TIME_SPAN;
use crate::u256::U256;
use crate::veltrishash::VeltrisHashParams;

/// Test-only count of header proof-of-work hashes performed through the frozen
/// pipeline and the stores (H-2). Each `validate_header` call is counted once: it
/// computes at most one VeltrisHash.
#[cfg(test)]
pub(crate) mod pow_count {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<u64> = const { Cell::new(0) };
    }
    pub(crate) fn bump() {
        N.with(|n| n.set(n.get() + 1));
    }
    /// Reset and return the count so far.
    pub(crate) fn take() -> u64 {
        N.with(|n| n.replace(0))
    }
}

/// Record one header proof-of-work hash (test builds only).
#[inline]
pub(crate) fn note_pow_hash() {
    #[cfg(test)]
    pow_count::bump();
}

// ---------------------------------------------------------------------------
// Genesis specification (immutable, network-agnostic)
// ---------------------------------------------------------------------------

/// An immutable genesis descriptor for a frozen-consensus chain: the genesis
/// header, the derived consensus parameters (magic, pow-limit, ASERT anchor), and
/// the VeltrisHash parameters. Construct with [`GenesisSpec::from_header`], which
/// derives the ASERT anchor from the header so the anchor can never disagree with
/// the genesis.
#[derive(Clone, Debug)]
pub struct GenesisSpec {
    header: CanonicalHeader,
    params: ConsensusParams,
    pow_params: VeltrisHashParams,
}

/// Why a [`GenesisSpec`] or [`FrozenChain`] genesis is invalid.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum GenesisError {
    /// The genesis header height is not 0.
    NotHeightZero { got: u64 },
    /// The genesis header has a non-zero previous hash (a genesis has no parent).
    NonZeroPrevHash,
    /// The genesis `nBits` does not decode to a canonical in-bounds target.
    UnencodableTarget(CompactTargetError),
    /// The mainnet magic was used with a `pow_limit` other than the frozen
    /// `POW_LIMIT`; mainnet identity is only valid at the frozen limit.
    MainnetLimitMismatch,
    /// The genesis proof-of-work is not satisfied: `be256(H) > target`.
    PowInsufficient,
    /// The genesis target is outside `[MIN_TARGET, pow_limit]` at the work step.
    /// Unreachable after a successful decode; surfaced as an error, never a panic.
    WorkOutOfDomain,
}

impl core::fmt::Display for GenesisError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GenesisError::NotHeightZero { got } => write!(f, "genesis height must be 0, got {got}"),
            GenesisError::NonZeroPrevHash => write!(f, "genesis prev_hash must be all zero"),
            GenesisError::UnencodableTarget(e) => write!(f, "genesis nbits undecodable: {e:?}"),
            GenesisError::MainnetLimitMismatch => {
                write!(f, "mainnet magic requires the frozen POW_LIMIT")
            }
            GenesisError::PowInsufficient => write!(f, "genesis proof-of-work not satisfied"),
            GenesisError::WorkOutOfDomain => write!(f, "genesis target out of work domain"),
        }
    }
}

impl std::error::Error for GenesisError {}

impl GenesisSpec {
    /// Build a genesis spec from a genesis header, network magic, pow-limit, and
    /// VeltrisHash parameters. The ASERT anchor is derived from the header
    /// (`height 0`, `target = decode(nbits)`, `time = timestamp`) so it always
    /// agrees with the genesis. Does **not** verify the genesis proof-of-work —
    /// [`FrozenChain::new`] does that.
    pub fn from_header(
        header: CanonicalHeader,
        network_magic: u32,
        pow_limit: U256,
        pow_params: VeltrisHashParams,
    ) -> Result<GenesisSpec, GenesisError> {
        if header.height != 0 {
            return Err(GenesisError::NotHeightZero { got: header.height });
        }
        if header.prev_hash != [0u8; 32] {
            return Err(GenesisError::NonZeroPrevHash);
        }
        let target = decode_compact_target(header.nbits, pow_limit)
            .map_err(GenesisError::UnencodableTarget)?;
        let anchor = Anchor {
            height: 0,
            target,
            time: header.timestamp as i64,
        };
        let params = if network_magic == MAINNET_MAGIC {
            // A future mainnet chain: the frozen limit is mandatory.
            if pow_limit != POW_LIMIT {
                return Err(GenesisError::MainnetLimitMismatch);
            }
            ConsensusParams::mainnet(anchor)
        } else {
            // `for_network` only rejects the mainnet magic, handled above.
            match ConsensusParams::for_network(network_magic, pow_limit, anchor) {
                Some(p) => p,
                None => return Err(GenesisError::MainnetLimitMismatch),
            }
        };
        Ok(GenesisSpec {
            header,
            params,
            pow_params,
        })
    }

    /// The genesis header.
    pub fn header(&self) -> CanonicalHeader {
        self.header
    }

    /// The consensus parameters (magic, pow-limit, ASERT anchor).
    pub fn params(&self) -> &ConsensusParams {
        &self.params
    }

    /// The VeltrisHash parameters.
    pub fn pow_params(&self) -> &VeltrisHashParams {
        &self.pow_params
    }
}

// ---------------------------------------------------------------------------
// Chain state
// ---------------------------------------------------------------------------

/// One accepted block in the chain: its header, canonical identity, decoded
/// target, per-block work, and cumulative work up to and including it.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Entry {
    header: CanonicalHeader,
    hash: [u8; 32],
    target: U256,
    block_work: U256,
    total_work: U256,
}

/// The current chain tip: height, identity, and cumulative chain work.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Tip {
    /// Tip height (`0` for a genesis-only chain).
    pub height: u64,
    /// Tip block identity (VeltrisHash digest, internal byte order).
    pub hash: [u8; 32],
    /// Cumulative chain work up to and including the tip.
    pub total_work: U256,
}

/// Why appending a header failed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AppendError {
    /// The header is permanently invalid (frozen §17 rejection).
    Rejected(ConsensusError),
    /// The header cannot be judged yet (future timestamp under a supplied clock).
    Deferred(DeferReason),
}

/// A generic frozen-consensus header chain. Always holds at least the genesis
/// block; every subsequent block was accepted by the frozen §17 pipeline.
#[derive(Clone, Debug)]
pub struct FrozenChain {
    spec: GenesisSpec,
    /// `entries[0]` is the genesis; `entries[i>0]` are accepted children in order.
    entries: Vec<Entry>,
}

impl FrozenChain {
    /// Create a chain from a genesis spec. Verifies the genesis proof-of-work
    /// (`be256(H) <= target`) and computes the genesis identity and its chain
    /// work. Returns a typed [`GenesisError`] (never panics) if the genesis is
    /// invalid.
    pub fn new(spec: GenesisSpec) -> Result<FrozenChain, GenesisError> {
        let serialized = spec.header.serialize();
        note_pow_hash();
        let hash = header_pow_hash(spec.params.network_magic(), &serialized, &spec.pow_params);
        let target = spec.params.anchor().target;
        if !hash_meets_target(&hash, target) {
            return Err(GenesisError::PowInsufficient);
        }
        let block_work = match checked_block_work(target, spec.params.pow_limit()) {
            Ok(w) => w,
            Err(_) => return Err(GenesisError::WorkOutOfDomain),
        };
        let genesis = Entry {
            header: spec.header,
            hash,
            target,
            block_work,
            total_work: block_work,
        };
        Ok(FrozenChain {
            spec,
            entries: vec![genesis],
        })
    }

    /// Append a canonical serialized header as the next block, validating it with
    /// the frozen §17 pipeline against the current tip. `now` enables Timestamp R2
    /// (future-drift deferral); pass `None` for deterministic (replay) validation.
    /// On success returns the new [`Tip`]; otherwise the chain is unchanged.
    pub fn append_at(
        &mut self,
        serialized_header: &[u8],
        now: Option<u64>,
    ) -> Result<Tip, AppendError> {
        let parent = match self.entries.last() {
            Some(e) => e,
            // Unreachable: the chain always holds the genesis.
            None => return Err(AppendError::Rejected(ConsensusError::MissingAncestors)),
        };
        let parent_summary = AcceptedParent {
            height: parent.header.height,
            hash: parent.hash,
        };
        let parent_total_work = parent.total_work;
        // Validation reads the ancestors only through the median-time-past window.
        let ancestor_timestamps = self.recent_timestamps();

        let req = BlockValidationRequest {
            serialized_header,
            parent: parent_summary,
            ancestor_timestamps: &ancestor_timestamps,
            parent_total_work,
            now,
            claimed_hash: None,
            params: &self.spec.params,
            pow_params: &self.spec.pow_params,
        };
        note_pow_hash();
        match validate_header(&req) {
            ValidationOutcome::Accepted(ah) => {
                self.entries.push(Entry {
                    header: ah.header,
                    hash: ah.hash,
                    target: ah.target,
                    block_work: ah.block_work,
                    total_work: ah.total_work,
                });
                Ok(self.tip())
            }
            ValidationOutcome::Rejected(e) => Err(AppendError::Rejected(e)),
            ValidationOutcome::Deferred(d) => Err(AppendError::Deferred(d)),
        }
    }

    /// Deterministic append (`now = None`): decides the header by the objective
    /// rules only, never deferring.
    pub fn append(&mut self, serialized_header: &[u8]) -> Result<Tip, AppendError> {
        self.append_at(serialized_header, None)
    }

    /// The current tip.
    pub fn tip(&self) -> Tip {
        // The chain always holds at least the genesis, so `last` is `Some`; the
        // fallback keeps this total and panic-free.
        match self.entries.last() {
            Some(e) => Tip {
                height: e.header.height,
                hash: e.hash,
                total_work: e.total_work,
            },
            None => Tip {
                height: 0,
                hash: [0u8; 32],
                total_work: U256::ZERO,
            },
        }
    }

    /// The genesis block identity.
    pub fn genesis_hash(&self) -> [u8; 32] {
        match self.entries.first() {
            Some(e) => e.hash,
            None => [0u8; 32],
        }
    }

    /// The tip height (genesis-only chain is 0).
    pub fn height(&self) -> u64 {
        self.tip().height
    }

    /// Cumulative chain work at the tip.
    pub fn total_work(&self) -> U256 {
        self.tip().total_work
    }

    /// The number of blocks including the genesis (always `>= 1`).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Always `false` — a chain always contains the genesis. Present so `len` has
    /// its conventional companion.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The consensus parameters.
    pub fn params(&self) -> &ConsensusParams {
        &self.spec.params
    }

    /// The VeltrisHash parameters.
    pub fn pow_params(&self) -> &VeltrisHashParams {
        &self.spec.pow_params
    }

    /// The genesis spec.
    pub fn genesis_spec(&self) -> &GenesisSpec {
        &self.spec
    }

    /// All accepted block timestamps, oldest first with the tip last — exactly the
    /// ancestor slice the frozen pipeline expects (§3/§9).
    pub fn ancestor_timestamps(&self) -> Vec<u64> {
        self.entries.iter().map(|e| e.header.timestamp).collect()
    }

    /// All accepted block headers, genesis first and the tip last. Read-only view
    /// used by the persistence layer to serialize the chain.
    pub fn headers(&self) -> Vec<CanonicalHeader> {
        self.entries.iter().map(|e| e.header).collect()
    }

    /// AP-1 read-only bounded serving; avoids cloning the entire chain.
    #[cfg(feature = "experimental-ap1")]
    pub(crate) fn header_at(&self, height: u64) -> Option<CanonicalHeader> {
        usize::try_from(height)
            .ok()
            .and_then(|i| self.entries.get(i))
            .map(|e| e.header)
    }

    /// The timestamps of the last [`MEDIAN_TIME_SPAN`] blocks, oldest first: the
    /// only part of the ancestry the frozen pipeline reads (its median time past).
    fn recent_timestamps(&self) -> Vec<u64> {
        let start = self.entries.len().saturating_sub(MEDIAN_TIME_SPAN);
        self.entries[start..]
            .iter()
            .map(|e| e.header.timestamp)
            .collect()
    }

    /// The identity of the block at `height`, if the chain reaches it.
    pub fn hash_at(&self, height: u64) -> Option<[u8; 32]> {
        self.entries.get(height as usize).map(|e| e.hash)
    }

    /// The cumulative chain work up to and including the block at `height`, as
    /// derived when that header was validated.
    pub fn total_work_at(&self, height: u64) -> Option<U256> {
        self.entries.get(height as usize).map(|e| e.total_work)
    }

    /// Drop every block above `height`, keeping the validated prefix. Used to
    /// extend a chain from a fork point without re-validating that prefix.
    pub(crate) fn truncate_to(&mut self, height: u64) {
        self.entries.truncate(height as usize + 1);
    }

    /// All accepted block identities (VeltrisHash digests), genesis first and the
    /// tip last — index `i` is the identity of the block at height `i`. Read-only
    /// view used by the p2p layer to build and resolve locators without rehashing.
    pub fn block_hashes(&self) -> Vec<[u8; 32]> {
        self.entries.iter().map(|e| e.hash).collect()
    }

    // -- deterministic serialization ---------------------------------------

    /// Serialize the chain to a deterministic byte form: the network parameters,
    /// the genesis header, and every child header (each canonical 92 bytes). The
    /// hashes and work are **not** stored — they are recomputed on load, so a
    /// round-trip re-validates rather than trusting cached values.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.spec.params.network_magic().to_le_bytes());
        out.extend_from_slice(&self.spec.params.pow_limit().to_be_bytes());
        out.extend_from_slice(&(self.spec.pow_params.scratchpad_bytes as u64).to_le_bytes());
        out.extend_from_slice(&self.spec.pow_params.iterations.to_le_bytes());
        out.extend_from_slice(&self.spec.header.serialize());
        let child_count = (self.entries.len() as u64).saturating_sub(1);
        out.extend_from_slice(&child_count.to_le_bytes());
        for entry in self.entries.iter().skip(1) {
            out.extend_from_slice(&entry.header.serialize());
        }
        out
    }

    /// Reconstruct a chain from [`to_bytes`](FrozenChain::to_bytes), re-validating
    /// every child through the frozen pipeline. The result is identical to the
    /// original chain (same tip and work) for authentic bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<FrozenChain, DecodeError> {
        let mut pos = 0usize;
        let magic = read_u32_le(bytes, &mut pos)?;
        let pow_limit = U256::from_be_bytes(read_array32(bytes, &mut pos)?);
        let scratchpad = read_u64_le(bytes, &mut pos)? as usize;
        let iterations = read_u32_le(bytes, &mut pos)?;
        let genesis_header = CanonicalHeader::deserialize(read_header(bytes, &mut pos)?)
            .map_err(DecodeError::BadHeader)?;
        let child_count = read_u64_le(bytes, &mut pos)?;

        let pow_params = VeltrisHashParams::new(scratchpad, iterations);
        let spec = GenesisSpec::from_header(genesis_header, magic, pow_limit, pow_params)
            .map_err(DecodeError::BadGenesis)?;
        let mut chain = FrozenChain::new(spec).map_err(DecodeError::BadGenesis)?;

        for _ in 0..child_count {
            let header_bytes = read_header(bytes, &mut pos)?;
            chain.append(header_bytes).map_err(DecodeError::BadChild)?;
        }
        if pos != bytes.len() {
            return Err(DecodeError::TrailingBytes);
        }
        Ok(chain)
    }
}

/// Why deserializing a chain failed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// The buffer ended before a field could be read.
    TooShort,
    /// Extra bytes remained after the last child.
    TrailingBytes,
    /// A header was not a canonical 92-byte header.
    BadHeader(HeaderError),
    /// The stored genesis is invalid.
    BadGenesis(GenesisError),
    /// A stored child header failed re-validation.
    BadChild(AppendError),
}

impl core::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            DecodeError::TooShort => write!(f, "truncated chain bytes"),
            DecodeError::TrailingBytes => write!(f, "trailing bytes after chain"),
            DecodeError::BadHeader(e) => write!(f, "bad header: {e}"),
            DecodeError::BadGenesis(e) => write!(f, "bad genesis: {e}"),
            DecodeError::BadChild(e) => write!(f, "bad child: {e:?}"),
        }
    }
}

impl std::error::Error for DecodeError {}

// -- panic-free byte readers ------------------------------------------------

fn take<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8], DecodeError> {
    let end = pos.checked_add(n).ok_or(DecodeError::TooShort)?;
    if end > buf.len() {
        return Err(DecodeError::TooShort);
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Ok(slice)
}

fn read_u32_le(buf: &[u8], pos: &mut usize) -> Result<u32, DecodeError> {
    let s = take(buf, pos, 4)?;
    let arr: [u8; 4] = s.try_into().map_err(|_| DecodeError::TooShort)?;
    Ok(u32::from_le_bytes(arr))
}

fn read_u64_le(buf: &[u8], pos: &mut usize) -> Result<u64, DecodeError> {
    let s = take(buf, pos, 8)?;
    let arr: [u8; 8] = s.try_into().map_err(|_| DecodeError::TooShort)?;
    Ok(u64::from_le_bytes(arr))
}

fn read_array32(buf: &[u8], pos: &mut usize) -> Result<[u8; 32], DecodeError> {
    let s = take(buf, pos, 32)?;
    s.try_into().map_err(|_| DecodeError::TooShort)
}

fn read_header<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a [u8], DecodeError> {
    take(buf, pos, HEADER_LEN)
}

// ---------------------------------------------------------------------------
// Frozen testnet fixture (Phase 98 published genesis — provided separately)
// ---------------------------------------------------------------------------

/// Frozen testnet network magic (`VLTT`).
pub const TESTNET_MAGIC: u32 = 0x564C_5454;
/// Frozen testnet genesis timestamp (Phase 98, `2026-07-23T15:59:48Z`).
pub const TESTNET_GENESIS_TIMESTAMP: u64 = 1_784_822_388;
/// Frozen testnet genesis nonce (Phase 98 smallest valid nonce).
pub const TESTNET_GENESIS_NONCE: u64 = 1614;
/// Frozen testnet genesis `nBits` (`0x1F080000` → target `2^243`).
pub const TESTNET_GENESIS_NBITS: u32 = 0x1F08_0000;
/// The published Phase 98 testnet genesis identity (big-endian hex),
/// `docs/testnet/genesis-hash-testnet.txt`.
pub const TESTNET_GENESIS_HASH_HEX: &str =
    "0006e0b3f2785a88fe88e5275573628821dbcbbfe434b961a0706fba11d67fcd";

/// The Phase 98 testnet genesis header (all frozen fields plus the published
/// timestamp and nonce).
pub fn testnet_genesis_header() -> CanonicalHeader {
    CanonicalHeader {
        height: 0,
        prev_hash: [0u8; 32],
        merkle_root: [0u8; 32],
        timestamp: TESTNET_GENESIS_TIMESTAMP,
        nbits: TESTNET_GENESIS_NBITS,
        nonce: TESTNET_GENESIS_NONCE,
    }
}

/// The frozen testnet genesis spec: VLTT magic, pow-limit `2^243`, mainnet
/// VeltrisHash parameters (16 MiB / `2^19`).
pub fn testnet_genesis_spec() -> Result<GenesisSpec, GenesisError> {
    GenesisSpec::from_header(
        testnet_genesis_header(),
        TESTNET_MAGIC,
        U256::pow2(243),
        VeltrisHashParams::recommended(),
    )
}

/// A fresh frozen testnet chain booted from the published Phase 98 genesis.
/// Verifies the genesis proof-of-work at construction (one VeltrisHash).
pub fn testnet() -> Result<FrozenChain, GenesisError> {
    FrozenChain::new(testnet_genesis_spec()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asert::asert_next_target;
    use crate::compact_target::encode_compact_target;
    use crate::types::median_time_past;

    // Cheap, still-conforming VeltrisHash params so grinding is fast in tests.
    fn cheap() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }

    const SYN_MAGIC: u32 = 0x5445_5354; // "TEST"
    const SYN_MAGIC_B: u32 = 0x564C_5444; // "VLTD" (a different network)
    const SYN_POW_LIMIT: U256 = U256::pow2(255);
    const T0: u64 = 1_700_000_000;

    // A grindable synthetic genesis nBits: target 2^254 (easy under pow_limit 2^255).
    fn syn_genesis_nbits() -> u32 {
        encode_compact_target(U256::pow2(254)).expect("2^254 encodes")
    }

    /// Grind a valid synthetic genesis header for the given magic.
    fn grind_genesis(
        magic: u32,
        timestamp: u64,
        pow_params: &VeltrisHashParams,
    ) -> CanonicalHeader {
        let nbits = syn_genesis_nbits();
        let target = decode_compact_target(nbits, SYN_POW_LIMIT).unwrap();
        let mut nonce = 0u64;
        loop {
            let h = CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp,
                nbits,
                nonce,
            };
            if hash_meets_target(&header_pow_hash(magic, &h.serialize(), pow_params), target) {
                return h;
            }
            nonce += 1;
        }
    }

    fn syn_chain(magic: u32) -> FrozenChain {
        let params = cheap();
        let genesis = grind_genesis(magic, T0, &params);
        let spec = GenesisSpec::from_header(genesis, magic, SYN_POW_LIMIT, params).unwrap();
        FrozenChain::new(spec).expect("valid synthetic genesis")
    }

    /// Mine a valid child for the chain at `timestamp`, using the frozen ASERT
    /// expected target (matching the pipeline's §17.6 computation exactly).
    fn mine_child(chain: &FrozenChain, timestamp: u64) -> [u8; HEADER_LEN] {
        let params = chain.params();
        let anchor = params.anchor();
        let tip = chain.tip();
        let ancestors = chain.ancestor_timestamps();
        let mtp = median_time_past(&ancestors);
        let expected_target = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            tip.height,
            mtp as i64,
            params.pow_limit(),
        );
        let nbits = encode_compact_target(expected_target).expect("asert target encodes");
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

    // -- genesis acceptance -------------------------------------------------

    #[test]
    fn synthetic_genesis_is_accepted_and_is_the_tip() {
        let chain = syn_chain(SYN_MAGIC);
        assert_eq!(chain.height(), 0);
        assert_eq!(chain.len(), 1);
        assert_eq!(chain.tip().hash, chain.genesis_hash());
        assert!(chain.total_work() > U256::ZERO);
    }

    #[test]
    fn a_genesis_with_invalid_pow_is_rejected() {
        // A genesis header whose nonce does not satisfy the target.
        let params = cheap();
        let nbits = syn_genesis_nbits();
        let target = decode_compact_target(nbits, SYN_POW_LIMIT).unwrap();
        // Find a nonce that does NOT meet the (easy) target.
        let mut nonce = 0u64;
        let bad = loop {
            let h = CanonicalHeader {
                height: 0,
                prev_hash: [0u8; 32],
                merkle_root: [0u8; 32],
                timestamp: T0,
                nbits,
                nonce,
            };
            if !hash_meets_target(&header_pow_hash(SYN_MAGIC, &h.serialize(), &params), target) {
                break h;
            }
            nonce += 1;
        };
        let spec = GenesisSpec::from_header(bad, SYN_MAGIC, SYN_POW_LIMIT, params).unwrap();
        assert_eq!(
            FrozenChain::new(spec).unwrap_err(),
            GenesisError::PowInsufficient
        );
    }

    #[test]
    fn genesis_shape_is_enforced() {
        let mut h = testnet_genesis_header();
        h.height = 1;
        assert!(matches!(
            GenesisSpec::from_header(h, TESTNET_MAGIC, U256::pow2(243), cheap()),
            Err(GenesisError::NotHeightZero { .. })
        ));
        let mut h2 = testnet_genesis_header();
        h2.prev_hash[0] = 1;
        assert_eq!(
            GenesisSpec::from_header(h2, TESTNET_MAGIC, U256::pow2(243), cheap()).unwrap_err(),
            GenesisError::NonZeroPrevHash
        );
    }

    // -- the published Phase 98 testnet genesis -----------------------------

    #[test]
    fn published_testnet_genesis_boots_and_matches_the_published_hash() {
        let chain = testnet().expect("published Phase 98 genesis is valid");
        assert_eq!(chain.height(), 0);
        assert_eq!(chain.len(), 1);
        // Identity equals the published Phase 98 hash.
        let hex_hash: String = chain
            .genesis_hash()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex_hash, TESTNET_GENESIS_HASH_HEX);
        // And it is a valid proof of work under target 2^243.
        assert!(chain.total_work() > U256::ZERO);
        // The tip is the genesis; no migration, no fallback.
        assert_eq!(chain.tip().hash, chain.genesis_hash());
    }

    #[test]
    fn testnet_genesis_header_serializes_to_the_published_header_hex() {
        let published = "000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000743a626a000000000000081f4e06000000000000";
        assert_eq!(hex_encode(&testnet_genesis_header().serialize()), published);
    }

    // -- append valid child + chain work ------------------------------------

    #[test]
    fn appending_valid_children_accumulates_chain_work() {
        let mut chain = syn_chain(SYN_MAGIC);
        let w0 = chain.total_work();
        let mut prev_work = w0;
        let mut t = T0 + 600;
        for expected_height in 1..=5u64 {
            let child = mine_child(&chain, t);
            let tip = chain.append(&child).expect("valid child accepted");
            assert_eq!(tip.height, expected_height);
            assert_eq!(chain.height(), expected_height);
            assert!(tip.total_work > prev_work, "chain work strictly increases");
            prev_work = tip.total_work;
            t += 600;
        }
        assert_eq!(chain.len(), 6); // genesis + 5
    }

    // -- reject invalid child (ancestry / timestamp) ------------------------

    #[test]
    fn rejects_a_child_with_wrong_prev_hash() {
        let mut chain = syn_chain(SYN_MAGIC);
        let mut child = mine_child(&chain, T0 + 600);
        // Corrupt the prev_hash (offset 8..40) so linkage breaks; re-mining not
        // needed — linkage is checked before PoW.
        child[8] ^= 0xFF;
        assert!(matches!(
            chain.append(&child),
            Err(AppendError::Rejected(ConsensusError::WrongPrevHash))
        ));
        assert_eq!(chain.height(), 0, "chain unchanged after rejection");
    }

    #[test]
    fn rejects_a_child_with_a_too_old_timestamp() {
        let mut chain = syn_chain(SYN_MAGIC);
        // timestamp == genesis time violates R1 (must be strictly greater than MTP).
        let child = mine_child(&chain, T0);
        assert!(matches!(
            chain.append(&child),
            Err(AppendError::Rejected(
                ConsensusError::TimestampTooOld { .. }
            ))
        ));
    }

    #[test]
    fn rejects_a_malformed_header() {
        let mut chain = syn_chain(SYN_MAGIC);
        assert!(matches!(
            chain.append(&[0u8; 10]),
            Err(AppendError::Rejected(ConsensusError::MalformedHeader(_)))
        ));
    }

    // -- reject wrong network -----------------------------------------------

    #[test]
    fn rejects_a_foreign_network_block() {
        // Networks A and B differ only in magic; each has its own genesis. A block
        // validly mined on B links to B's genesis, so it cannot extend A's chain:
        // its prev_hash is B's genesis identity, never A's tip. (Magic-level PoW
        // separation of the SAME header bytes is proven in tests/testnet_isolation.rs;
        // at the chain level a foreign block manifests as broken linkage, which is
        // deterministic and independent of any benign easy-target PoW collision.)
        let mut chain_a = syn_chain(SYN_MAGIC);
        let mut chain_b = syn_chain(SYN_MAGIC_B);
        assert_ne!(
            chain_a.genesis_hash(),
            chain_b.genesis_hash(),
            "different magics => different genesis identities"
        );
        let b_child = mine_child(&chain_b, T0 + 600);
        chain_b.append(&b_child).expect("valid child on network B");

        // The same block offered to network A is rejected: it links to B's genesis.
        assert!(matches!(
            chain_a.append(&b_child),
            Err(AppendError::Rejected(ConsensusError::WrongPrevHash))
        ));
        assert_eq!(chain_a.height(), 0, "chain A unchanged after rejection");
    }

    // -- restart round-trip + deterministic tip identity --------------------

    #[test]
    fn serialize_round_trip_reproduces_the_chain() {
        let mut chain = syn_chain(SYN_MAGIC);
        let mut t = T0 + 600;
        for _ in 0..4 {
            let child = mine_child(&chain, t);
            chain.append(&child).unwrap();
            t += 600;
        }
        let bytes = chain.to_bytes();
        // Deterministic: serializing twice yields identical bytes.
        assert_eq!(bytes, chain.to_bytes());

        let reloaded = FrozenChain::from_bytes(&bytes).expect("round-trip decodes");
        assert_eq!(reloaded.height(), chain.height());
        assert_eq!(reloaded.tip().hash, chain.tip().hash);
        assert_eq!(reloaded.total_work(), chain.total_work());
        assert_eq!(reloaded.genesis_hash(), chain.genesis_hash());
        assert_eq!(reloaded.to_bytes(), bytes);
    }

    #[test]
    fn round_trip_of_the_published_testnet_genesis_is_identical() {
        let chain = testnet().expect("valid");
        let bytes = chain.to_bytes();
        let reloaded = FrozenChain::from_bytes(&bytes).expect("decodes");
        assert_eq!(reloaded.genesis_hash(), chain.genesis_hash());
        let hex_hash: String = reloaded
            .genesis_hash()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(hex_hash, TESTNET_GENESIS_HASH_HEX);
        assert_eq!(reloaded.height(), 0);
        assert_eq!(reloaded.total_work(), chain.total_work());
    }

    #[test]
    fn from_bytes_rejects_trailing_and_truncated_input() {
        let chain = syn_chain(SYN_MAGIC);
        let mut bytes = chain.to_bytes();
        bytes.push(0x00);
        assert_eq!(
            FrozenChain::from_bytes(&bytes).unwrap_err(),
            DecodeError::TrailingBytes
        );
        let short = &chain.to_bytes()[..10];
        assert_eq!(
            FrozenChain::from_bytes(short).unwrap_err(),
            DecodeError::TooShort
        );
    }

    #[test]
    fn deterministic_tip_identity_is_independent_of_who_built_the_chain() {
        // Two independently-built chains from the same synthetic genesis + same
        // children reach the same tip identity and work.
        let params = cheap();
        let genesis = grind_genesis(SYN_MAGIC, T0, &params);
        let build = || {
            let spec = GenesisSpec::from_header(genesis, SYN_MAGIC, SYN_POW_LIMIT, params).unwrap();
            let mut c = FrozenChain::new(spec).unwrap();
            let mut t = T0 + 600;
            for _ in 0..3 {
                let child = mine_child(&c, t);
                c.append(&child).unwrap();
                t += 600;
            }
            c
        };
        let a = build();
        let b = build();
        assert_eq!(a.tip().hash, b.tip().hash);
        assert_eq!(a.total_work(), b.total_work());
        assert_eq!(a.to_bytes(), b.to_bytes());
    }

    // -- future-mainnet parameter branch (construction only; no grind) ------

    #[test]
    fn from_header_supports_the_mainnet_branch() {
        // A mainnet-magic genesis spec builds mainnet params at the frozen limit.
        let h = CanonicalHeader {
            height: 0,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: T0,
            nbits: TESTNET_GENESIS_NBITS, // decodes to 2^243 = POW_LIMIT
            nonce: 0,
        };
        let spec = GenesisSpec::from_header(h, MAINNET_MAGIC, POW_LIMIT, cheap())
            .expect("mainnet params build");
        assert_eq!(spec.params().network_magic(), MAINNET_MAGIC);
        assert_eq!(spec.params().pow_limit(), POW_LIMIT);
        // A wrong limit under the mainnet magic is rejected.
        assert_eq!(
            GenesisSpec::from_header(h, MAINNET_MAGIC, U256::pow2(255), cheap()).unwrap_err(),
            GenesisError::MainnetLimitMismatch
        );
    }

    fn hex_encode(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
}
