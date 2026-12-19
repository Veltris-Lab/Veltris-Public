//! Genesis nonce-search engine (`docs/launch/Genesis-Search-Procedure-v1.md`,
//! Phase 96 implementation of the Phase 94 interface).
//!
//! This is the standalone, **offline** proof-of-work search that finds the
//! **smallest valid nonce** for a genesis header. It has **no** network, wallet,
//! mining-pool, chain-database, or RPC dependency: it reads its inputs, hashes
//! candidate headers with the frozen [`crate::block_validation::header_pow_hash`],
//! and reports the lowest nonce whose digest satisfies the target.
//!
//! # What "smallest valid nonce" means and how it is proven
//!
//! The canonical nonce is the smallest `nonce >= start` with
//! `be256(VeltrisHash(header(nonce))) <= target` (Genesis-Search-Procedure §4).
//! Parallelism must never let a *larger* valid nonce win a race. The engine
//! partitions the nonce space into **ordered fixed-size chunks** and maintains a
//! **completion barrier**: a valid nonce may be finalized only once every lower
//! chunk has been fully scanned and rejected (§4.1). The result is therefore a
//! pure function of `(magic, timestamp, start, chunk_size)` and is identical for
//! any worker count, any chunk-dispatch order, and any hardware — see
//! [`combine`], which derives the answer only from the gap-free completed prefix
//! and never from a chunk beyond the finalizing one.
//!
//! # Determinism
//!
//! VeltrisHash is integer-only and its AES-NI and portable backends produce
//! bit-identical digests (`Consensus-Freeze-Report.md`), so each per-nonce
//! validity is a fixed boolean. [`search_single`] (ordered, one thread) is the
//! ground truth; [`search`] (multi-threaded) must return an identical
//! [`SearchResult`]. The engine is generic over an oracle `Fn(u64) -> bool`, so
//! tests exercise the scheduler with cheap artificial fixtures instead of the
//! real memory-hard search.
//!
//! This module chooses no timestamp, no nonce, and computes no canonical genesis
//! hash: those are launch-time acts performed by running the built binary, never
//! here.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use crate::genesis::{GENESIS_HEIGHT, GENESIS_MERKLE_ROOT, GENESIS_PREV_HASH, MAINNET_MAGIC};
use crate::header::{CanonicalHeader, HEADER_LEN};
use crate::pow_compare::{digest_to_u256, hash_meets_target};
use crate::u256::U256;
use crate::veltrishash::VeltrisHashParams;

// ---------------------------------------------------------------------------
// Parameters and errors
// ---------------------------------------------------------------------------

/// The canonical fixed chunk size `C`: `2^20` nonces per chunk
/// (Genesis-Search-Procedure §4.1). Fixed and recorded; it affects performance
/// and the audit granularity, never the result.
pub const DEFAULT_CHUNK_SIZE: u64 = 1 << 20;

/// The ordered, bounded nonce space the search covers, partitioned into
/// fixed-size chunks. `[start_nonce, end_nonce)` is a half-open range;
/// `end_nonce` defaults to `u64::MAX` for an effectively unbounded search.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SearchParams {
    /// First nonce to try (canonical ceremony uses 0).
    pub start_nonce: u64,
    /// Exclusive upper bound.
    pub end_nonce: u64,
    /// Chunk size `C` (nonces per chunk).
    pub chunk_size: u64,
}

impl SearchParams {
    /// Construct and validate. The range must be non-empty and the chunk size
    /// non-zero.
    pub fn new(
        start_nonce: u64,
        end_nonce: u64,
        chunk_size: u64,
    ) -> Result<SearchParams, SearchError> {
        if start_nonce >= end_nonce {
            return Err(SearchError::EmptyRange);
        }
        if chunk_size == 0 {
            return Err(SearchError::ZeroChunkSize);
        }
        Ok(SearchParams {
            start_nonce,
            end_nonce,
            chunk_size,
        })
    }
}

/// Why a search could not be set up or a record could not be produced.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchError {
    /// `start_nonce >= end_nonce`: nothing to search.
    EmptyRange,
    /// `chunk_size == 0`: the partition is undefined.
    ZeroChunkSize,
    /// A mainnet record was requested with a magic other than the frozen
    /// [`MAINNET_MAGIC`] (Genesis-Search-Procedure §1.2). Mainnet identity is
    /// available only through the frozen mainnet magic.
    MainnetMagicMismatch,
    /// A completed search record was requested but no valid nonce was found in
    /// the covered range (nonce exhaustion — an explicit failure, never a
    /// timestamp roll).
    NoValidNonce,
}

impl core::fmt::Display for SearchError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SearchError::EmptyRange => write!(f, "empty nonce range (start >= end)"),
            SearchError::ZeroChunkSize => write!(f, "chunk size must be non-zero"),
            SearchError::MainnetMagicMismatch => {
                write!(f, "mainnet record requires the frozen mainnet magic")
            }
            SearchError::NoValidNonce => write!(f, "no valid nonce found in the covered range"),
        }
    }
}

impl std::error::Error for SearchError {}

// ---------------------------------------------------------------------------
// Chunks
// ---------------------------------------------------------------------------

/// The half-open nonce range of chunk `index`, or `None` if the chunk starts at
/// or beyond `end_nonce` (i.e. the chunk is empty / off the end of the space).
pub fn chunk_range(p: &SearchParams, index: u64) -> Option<(u64, u64)> {
    let offset = index.checked_mul(p.chunk_size)?;
    let lo = p.start_nonce.checked_add(offset)?;
    if lo >= p.end_nonce {
        return None;
    }
    let hi = match lo.checked_add(p.chunk_size) {
        Some(h) => h.min(p.end_nonce),
        None => p.end_nonce,
    };
    Some((lo, hi))
}

/// The outcome of fully scanning one chunk: its range, the **lowest** valid
/// nonce found within it (if any), and how many nonces were examined.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ChunkOutcome {
    /// The chunk index.
    pub index: u64,
    /// The chunk's half-open nonce range `[lo, hi)`.
    pub range: (u64, u64),
    /// The lowest valid nonce in the chunk, or `None` if none is valid.
    pub lowest_valid: Option<u64>,
    /// Number of nonces examined (stops early at the first valid nonce).
    pub scanned: u64,
}

/// Scan one chunk in **strictly increasing** nonce order, returning its lowest
/// valid nonce (Genesis-Search-Procedure §4.1 step 2). Scanning stops at the
/// first valid nonce, which — because the scan is in order — is the lowest valid
/// nonce in the chunk. Deterministic and panic-free.
pub fn scan_chunk<O: Fn(u64) -> bool>(p: &SearchParams, oracle: &O, index: u64) -> ChunkOutcome {
    let (lo, hi) = match chunk_range(p, index) {
        Some(r) => r,
        None => {
            return ChunkOutcome {
                index,
                range: (p.end_nonce, p.end_nonce),
                lowest_valid: None,
                scanned: 0,
            };
        }
    };
    let mut scanned = 0u64;
    let mut nonce = lo;
    while nonce < hi {
        scanned += 1;
        if oracle(nonce) {
            return ChunkOutcome {
                index,
                range: (lo, hi),
                lowest_valid: Some(nonce),
                scanned,
            };
        }
        nonce += 1;
    }
    ChunkOutcome {
        index,
        range: (lo, hi),
        lowest_valid: None,
        scanned,
    }
}

// ---------------------------------------------------------------------------
// Result and finalization
// ---------------------------------------------------------------------------

/// The finalized result of a search, derived **only** from the gap-free
/// completed prefix up to the finalizing chunk. Identical for any worker count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SearchResult {
    /// The smallest valid nonce, if one has been finalized.
    pub found: Option<u64>,
    /// The fully-scanned watermark `W`: **every** nonce in `[start, watermark)`
    /// has actually been examined, with no gaps. For a found result this is
    /// `found + 1` (the scan short-circuits at the valid nonce, so nonces above
    /// it were never examined and must not be claimed as covered); for an
    /// exhausted/interrupted prefix it is the top of the fully-scanned prefix.
    /// The invariant `scanned_count == watermark - confirmed_from` holds in every
    /// branch.
    pub watermark: u64,
    /// The start of the confirmed cover (`= start_nonce`).
    pub confirmed_from: u64,
    /// `true` iff every nonce in `[start, found)` was scanned and rejected, so
    /// no smaller valid nonce can exist. Only set when `found` is `Some`.
    pub no_smaller_confirmed: bool,
    /// Total nonces scanned across the finalized prefix.
    pub scanned_count: u64,
    /// Number of chunks in the finalized prefix.
    pub completed_chunk_count: u64,
    /// The chunk size used.
    pub chunk_size: u64,
    /// The worker count that produced this result (filled by the orchestrator).
    pub worker_count: u32,
}

/// Derive the canonical result from a set of completed chunk outcomes.
///
/// The answer depends **only** on the gap-free completed prefix starting at
/// chunk 0 (the "completion barrier"): a valid nonce is finalized only when every
/// lower chunk is complete. Chunks beyond the first valid chunk are ignored, so
/// the result is independent of how many extra chunks a parallel run happened to
/// scan — guaranteeing worker-count independence.
pub fn combine(p: &SearchParams, completed: &BTreeMap<u64, ChunkOutcome>) -> SearchResult {
    // Walk the contiguous completed prefix from chunk 0 and locate the first
    // chunk that reported a valid nonce.
    let mut prefix_scanned = 0u64;
    let mut prefix_len = 0u64;
    let mut idx = 0u64;
    while let Some(c) = completed.get(&idx) {
        prefix_scanned += c.scanned;
        prefix_len += 1;
        if let Some(v) = c.lowest_valid {
            // First valid chunk in order: its lowest nonce is the global minimum
            // because every lower chunk is present and reported no valid nonce.
            //
            // The watermark is `v + 1`, NOT the chunk's `hi`: `scan_chunk`
            // short-circuits at the valid nonce, so `(v, hi)` was never examined
            // and must not be claimed as covered. `[start, v]` — every nonce
            // below `v` rejected and `v` itself accepted — is exactly what was
            // scanned, so `v + 1` is the honest exclusive upper bound. `v < end`,
            // so `v + 1` cannot overflow, but saturate defensively.
            return SearchResult {
                found: Some(v),
                watermark: v.saturating_add(1),
                confirmed_from: p.start_nonce,
                no_smaller_confirmed: true,
                scanned_count: prefix_scanned,
                completed_chunk_count: prefix_len,
                chunk_size: p.chunk_size,
                worker_count: 0,
            };
        }
        idx = match idx.checked_add(1) {
            Some(v) => v,
            None => break,
        };
    }
    // No valid nonce in the contiguous prefix: report the scanned watermark.
    let watermark = if prefix_len == 0 {
        p.start_nonce
    } else {
        completed
            .get(&(prefix_len - 1))
            .map(|c| c.range.1)
            .unwrap_or(p.start_nonce)
    };
    SearchResult {
        found: None,
        watermark,
        confirmed_from: p.start_nonce,
        no_smaller_confirmed: false,
        scanned_count: prefix_scanned,
        completed_chunk_count: prefix_len,
        chunk_size: p.chunk_size,
        worker_count: 0,
    }
}

/// The lowest index among completed chunks that reported a valid nonce.
fn lowest_valid_chunk_index(completed: &BTreeMap<u64, ChunkOutcome>) -> Option<u64> {
    completed
        .iter()
        .filter(|(_, c)| c.lowest_valid.is_some())
        .map(|(i, _)| *i)
        .min()
}

// ---------------------------------------------------------------------------
// Orchestrators
// ---------------------------------------------------------------------------

/// Single-threaded ordered search — the deterministic ground truth. Scans chunks
/// `0, 1, 2, …` in order, stopping at the first chunk that contains a valid nonce
/// (all lower chunks are then complete, so that nonce is canonical).
pub fn search_single<O: Fn(u64) -> bool>(p: &SearchParams, oracle: &O) -> SearchResult {
    search_single_with(p, oracle, |_, _| {})
}

/// Single-threaded ordered search that invokes `on_chunk(outcome, snapshot)` after
/// each completed chunk — used to emit a machine-readable progress log while
/// preserving the exact ordered semantics of [`search_single`].
pub fn search_single_with<O, F>(p: &SearchParams, oracle: &O, mut on_chunk: F) -> SearchResult
where
    O: Fn(u64) -> bool,
    F: FnMut(&ChunkOutcome, &SearchResult),
{
    let mut completed: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
    let mut idx = 0u64;
    loop {
        if chunk_range(p, idx).is_none() {
            break; // exhausted the bounded space
        }
        let outcome = scan_chunk(p, oracle, idx);
        let has_valid = outcome.lowest_valid.is_some();
        completed.insert(idx, outcome);
        let snapshot = combine(p, &completed);
        if let Some(o) = completed.get(&idx) {
            on_chunk(o, &snapshot);
        }
        if has_valid {
            break; // first valid chunk in order — finalized
        }
        idx = match idx.checked_add(1) {
            Some(v) => v,
            None => break,
        };
    }
    let mut result = combine(p, &completed);
    result.worker_count = 1;
    result
}

/// Multi-threaded search. Dispatches ordered chunks to `workers` threads that may
/// finish out of order; the result is finalized by [`combine`] from the completed
/// prefix, so it is **identical** to [`search_single`] regardless of `workers`.
pub fn search<O: Fn(u64) -> bool + Sync>(
    p: &SearchParams,
    oracle: &O,
    workers: u32,
) -> SearchResult {
    let (_, result) = search_resume(p, oracle, workers, BTreeMap::new());
    result
}

/// Resume a search from a set of previously-completed chunks, dispatching only
/// the not-yet-completed chunks. The watermark and lowest-valid selection are
/// recomputed from the merged completed set, so the result is identical to an
/// uninterrupted run (Genesis-Search-Procedure §4.1 step 6). Returns the merged
/// completed set (for checkpointing) and the finalized result.
pub fn search_resume<O: Fn(u64) -> bool + Sync>(
    p: &SearchParams,
    oracle: &O,
    workers: u32,
    prior: BTreeMap<u64, ChunkOutcome>,
) -> (BTreeMap<u64, ChunkOutcome>, SearchResult) {
    let stop = AtomicBool::new(false);
    search_interruptible(p, oracle, workers, prior, &stop)
}

/// Resume-capable, interruptible search. If `stop` becomes `true`, workers finish
/// their in-flight chunk (chunks are atomic) and stop claiming new ones; the
/// returned completed set can be persisted and passed back later to resume. The
/// result reflects whatever was finalized (possibly `found: None` if interrupted
/// early).
pub fn search_interruptible<O: Fn(u64) -> bool + Sync>(
    p: &SearchParams,
    oracle: &O,
    workers: u32,
    mut completed: BTreeMap<u64, ChunkOutcome>,
    stop: &AtomicBool,
) -> (BTreeMap<u64, ChunkOutcome>, SearchResult) {
    // If the prior set already finalizes a nonce, do no further work.
    if combine(p, &completed).found.is_none() {
        run_workers(p, oracle, workers, &mut completed, stop);
    }
    let mut result = combine(p, &completed);
    result.worker_count = workers.max(1);
    (completed, result)
}

/// The shared work loop used by every parallel orchestrator. Threads claim
/// ordered chunk indices via a shared counter; once any chunk reports a valid
/// nonce at index `k`, `needed_limit` drops to `k` so no thread scans beyond the
/// first valid chunk. All chunks `0..=k` are still claimed (the counter is
/// monotonic) and scanned, satisfying the completion barrier.
fn run_workers<O: Fn(u64) -> bool + Sync>(
    p: &SearchParams,
    oracle: &O,
    workers: u32,
    completed: &mut BTreeMap<u64, ChunkOutcome>,
    stop: &AtomicBool,
) {
    let next = AtomicU64::new(0);
    let needed_limit = AtomicU64::new(lowest_valid_chunk_index(completed).unwrap_or(u64::MAX));
    let shared = Mutex::new(std::mem::take(completed));
    let n_workers = workers.max(1);

    thread::scope(|scope| {
        for _ in 0..n_workers {
            scope.spawn(|| {
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx > needed_limit.load(Ordering::Relaxed) {
                        break;
                    }
                    if chunk_range(p, idx).is_none() {
                        break; // beyond the bounded space
                    }
                    // Skip chunks already recorded (resume) without rescanning.
                    match shared.lock() {
                        Ok(guard) => {
                            if guard.contains_key(&idx) {
                                continue;
                            }
                        }
                        Err(_) => break,
                    }
                    let outcome = scan_chunk(p, oracle, idx);
                    let has_valid = outcome.lowest_valid.is_some();
                    match shared.lock() {
                        Ok(mut guard) => {
                            guard.insert(idx, outcome);
                        }
                        Err(_) => break,
                    }
                    if has_valid {
                        needed_limit.fetch_min(idx, Ordering::Relaxed);
                    }
                }
            });
        }
    });

    if let Ok(map) = shared.into_inner() {
        *completed = map;
    }
}

// ---------------------------------------------------------------------------
// The production header oracle
// ---------------------------------------------------------------------------

/// The frozen genesis-header proof-of-work oracle. It builds the canonical
/// 92-byte genesis header for a candidate nonce (all fields frozen except the
/// launch `timestamp` and the searched `nonce`), computes the header-only PoW
/// digest with [`header_pow_hash`](crate::block_validation::header_pow_hash), and
/// tests `be256(digest) <= target`. This is the only place the search touches the
/// real hash; the scheduler is generic so tests never need it.
#[derive(Clone, Copy, Debug)]
pub struct HeaderSearchInput {
    /// The network magic (PoW domain separator).
    pub network_magic: u32,
    /// The frozen, publicly-announced launch timestamp.
    pub timestamp: u64,
    /// The compact target `nBits` (frozen `0x1F080000`).
    pub nbits: u32,
    /// The decoded target (`decode(nbits)`).
    pub target: U256,
    /// The VeltrisHash parameters (mainnet: 16 MiB, `2^19`).
    pub pow_params: VeltrisHashParams,
}

impl HeaderSearchInput {
    /// The canonical genesis header for a candidate `nonce` (frozen fields plus
    /// this input's timestamp and the candidate nonce).
    pub fn header_for(&self, nonce: u64) -> CanonicalHeader {
        CanonicalHeader {
            height: GENESIS_HEIGHT,
            prev_hash: GENESIS_PREV_HASH,
            merkle_root: GENESIS_MERKLE_ROOT,
            timestamp: self.timestamp,
            nbits: self.nbits,
            nonce,
        }
    }

    /// The frozen header-only PoW preimage `magic_le ‖ header` for a candidate.
    pub fn preimage(&self, nonce: u64) -> [u8; 4 + HEADER_LEN] {
        let serialized = self.header_for(nonce).serialize();
        let mut preimage = [0u8; 4 + HEADER_LEN];
        preimage[0..4].copy_from_slice(&self.network_magic.to_le_bytes());
        preimage[4..].copy_from_slice(&serialized);
        preimage
    }

    /// The BLAKE3 seed `BLAKE3(magic_le ‖ header)` for a candidate nonce.
    pub fn seed(&self, nonce: u64) -> [u8; 32] {
        *blake3::hash(&self.preimage(nonce)).as_bytes()
    }

    /// The VeltrisHash digest (block identity) for a candidate nonce.
    pub fn digest(&self, nonce: u64) -> [u8; 32] {
        let serialized = self.header_for(nonce).serialize();
        crate::block_validation::header_pow_hash(self.network_magic, &serialized, &self.pow_params)
    }

    /// Whether a candidate nonce is valid: `be256(digest) <= target`.
    pub fn is_valid(&self, nonce: u64) -> bool {
        hash_meets_target(&self.digest(nonce), self.target)
    }
}

// ---------------------------------------------------------------------------
// Search record
// ---------------------------------------------------------------------------

/// Build the machine-readable JSON search record for a finalized result
/// (Genesis-Search-Procedure §1.3). Fails with [`SearchError::NoValidNonce`] if
/// the search did not finalize a nonce, and with [`SearchError::MainnetMagicMismatch`]
/// if a mainnet record is requested with a non-mainnet magic.
pub fn build_record(
    network_name: &str,
    input: &HeaderSearchInput,
    params: &SearchParams,
    result: &SearchResult,
    elapsed_seconds: f64,
    source_commit: Option<&str>,
) -> Result<serde_json::Value, SearchError> {
    if network_name == "mainnet" && input.network_magic != MAINNET_MAGIC {
        return Err(SearchError::MainnetMagicMismatch);
    }
    let found = match result.found {
        Some(n) => n,
        None => return Err(SearchError::NoValidNonce),
    };

    let serialized = input.header_for(found).serialize();
    let preimage = input.preimage(found);
    let seed = input.seed(found);
    let digest = input.digest(found);
    let digest_be256 = digest_to_u256(&digest);
    let proof = digest_be256 <= input.target;

    let record = serde_json::json!({
        "schema": "veltris-genesis-search-record",
        "schema_version": 1,
        "specification": "Genesis-Definition-v1 (PRE-LAUNCH FROZEN)",
        "network": network_name,
        "network_magic_u32_hex": format!("{:08x}", input.network_magic),
        "network_magic_le_prefix_hex": hex::encode(input.network_magic.to_le_bytes()),
        "source_commit_hash": source_commit,
        "height": GENESIS_HEIGHT,
        "previous_block_hash_hex": hex::encode(GENESIS_PREV_HASH),
        "merkle_root_hex": hex::encode(GENESIS_MERKLE_ROOT),
        "genesis_timestamp": input.timestamp,
        "nbits_u32_hex": format!("{:08x}", input.nbits),
        "decoded_target_hex": input.target.to_hex(),
        "pow_scratchpad_bytes": input.pow_params.scratchpad_bytes,
        "pow_iterations": input.pow_params.iterations,
        "genesis_nonce": found,
        "canonical_header_hex": hex::encode(serialized),
        "pow_input_hex": hex::encode(preimage),
        "blake3_seed_hex": hex::encode(seed),
        "veltrishash_digest_hex": hex::encode(digest),
        "digest_be256_u256_hex": digest_be256.to_hex(),
        "proof_digest_le_or_eq_target": proof,
        "cpu_result_digest_hex": hex::encode(digest),
        "independent_result_digest_hex": serde_json::Value::Null,
        "searched_nonce_range": {
            "start": params.start_nonce,
            "end_exclusive": result.watermark,
            "requested_end_exclusive": params.end_nonce,
        },
        "chunk_size": result.chunk_size,
        "scanned_count": result.scanned_count,
        "worker_count": result.worker_count,
        "elapsed_seconds": elapsed_seconds,
        "no_smaller_nonce_confirmed": result.no_smaller_confirmed,
    });
    Ok(record)
}

/// Build a deterministic, human-readable transcript of a finalized search
/// (Genesis-Search-Procedure §1.3, "exact transcript generation"). It records the
/// full search parameters and result so the run is reproducible and auditable.
pub fn build_transcript(
    network_name: &str,
    input: &HeaderSearchInput,
    params: &SearchParams,
    result: &SearchResult,
) -> String {
    let mut out = String::new();
    out.push_str("veltris-genesis-search transcript\n");
    out.push_str(&format!("network: {network_name}\n"));
    out.push_str(&format!("network_magic: {:#010x}\n", input.network_magic));
    out.push_str(&format!("timestamp: {}\n", input.timestamp));
    out.push_str(&format!("nbits: {:#010x}\n", input.nbits));
    out.push_str(&format!("target: {}\n", input.target.to_hex()));
    out.push_str(&format!(
        "pow_params: {} bytes, {} iterations\n",
        input.pow_params.scratchpad_bytes, input.pow_params.iterations
    ));
    out.push_str(&format!(
        "range: [{}, {}) chunk_size {} workers {}\n",
        params.start_nonce, params.end_nonce, params.chunk_size, result.worker_count
    ));
    match result.found {
        Some(nonce) => {
            out.push_str(&format!("genesis_nonce: {nonce}\n"));
            out.push_str(&format!(
                "veltrishash_digest: {}\n",
                hex::encode(input.digest(nonce))
            ));
            out.push_str(&format!(
                "proof be256(H) <= target: {}\n",
                digest_to_u256(&input.digest(nonce)) <= input.target
            ));
        }
        None => out.push_str("genesis_nonce: NONE (nonce exhaustion — search failed)\n"),
    }
    out.push_str(&format!("watermark: {}\n", result.watermark));
    out.push_str(&format!("scanned_count: {}\n", result.scanned_count));
    out.push_str(&format!(
        "no_smaller_nonce_confirmed: {}\n",
        result.no_smaller_confirmed
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::genesis::GENESIS_NBITS;

    // A generous, grindable frozen-network fixture: a real header input with
    // cheap VeltrisHash parameters and an easy target, so a valid nonce appears
    // within a handful of hashes. This is an ARTIFICIAL fixture — never the real
    // mainnet search.
    fn cheap_input(magic: u32, target_bit: u32) -> HeaderSearchInput {
        HeaderSearchInput {
            network_magic: magic,
            timestamp: 1_700_000_000,
            nbits: GENESIS_NBITS,
            target: U256::pow2(target_bit),
            pow_params: VeltrisHashParams::new(64 * 1024, 256),
        }
    }

    fn params(start: u64, end: u64, chunk: u64) -> SearchParams {
        SearchParams::new(start, end, chunk).expect("valid params")
    }

    // A purely synthetic oracle: nonce is "valid" iff it is in a fixed set. This
    // exercises the scheduler with no hashing at all.
    fn set_oracle(valid: &'static [u64]) -> impl Fn(u64) -> bool {
        move |n: u64| valid.contains(&n)
    }

    // ---- unit tests: chunk math ----

    #[test]
    fn chunk_ranges_tile_the_space_without_gaps_or_overlap() {
        let p = params(0, 25, 10);
        assert_eq!(chunk_range(&p, 0), Some((0, 10)));
        assert_eq!(chunk_range(&p, 1), Some((10, 20)));
        assert_eq!(chunk_range(&p, 2), Some((20, 25))); // clipped to end
        assert_eq!(chunk_range(&p, 3), None); // off the end
    }

    #[test]
    fn chunk_range_respects_a_nonzero_start() {
        let p = params(100, 130, 10);
        assert_eq!(chunk_range(&p, 0), Some((100, 110)));
        assert_eq!(chunk_range(&p, 2), Some((120, 130)));
        assert_eq!(chunk_range(&p, 3), None);
    }

    #[test]
    fn chunk_range_never_overflows_at_the_top_of_the_space() {
        let p = params(0, u64::MAX, DEFAULT_CHUNK_SIZE);
        // A gigantic index multiplies past u64 and must yield None, not panic.
        assert_eq!(chunk_range(&p, u64::MAX), None);
    }

    #[test]
    fn empty_and_zero_params_are_rejected() {
        assert_eq!(SearchParams::new(5, 5, 10), Err(SearchError::EmptyRange));
        assert_eq!(SearchParams::new(9, 5, 10), Err(SearchError::EmptyRange));
        assert_eq!(SearchParams::new(0, 10, 0), Err(SearchError::ZeroChunkSize));
    }

    // ---- unit tests: single-chunk scan ----

    #[test]
    fn scan_chunk_reports_the_lowest_valid_nonce_in_order() {
        let p = params(0, 100, 100);
        let oracle = set_oracle(&[37, 42, 99]);
        let outcome = scan_chunk(&p, &oracle, 0);
        assert_eq!(outcome.lowest_valid, Some(37));
        assert_eq!(outcome.scanned, 38); // stopped at the first valid nonce
        assert_eq!(outcome.range, (0, 100));
    }

    #[test]
    fn scan_chunk_with_no_valid_nonce_scans_the_whole_chunk() {
        let p = params(0, 10, 10);
        let oracle = set_oracle(&[999]);
        let outcome = scan_chunk(&p, &oracle, 0);
        assert_eq!(outcome.lowest_valid, None);
        assert_eq!(outcome.scanned, 10);
    }

    // ---- reference tests: smallest valid nonce (synthetic + real hash) ----

    #[test]
    fn single_thread_finds_the_globally_smallest_valid_nonce() {
        let p = params(0, 1_000, 16);
        // Valid nonces span multiple chunks; the smallest (also not chunk-first)
        // must win.
        let oracle = set_oracle(&[19, 20, 500, 3]);
        let r = search_single(&p, &oracle);
        assert_eq!(r.found, Some(3));
        assert!(r.no_smaller_confirmed);
        // Chunk 0 covers [0,16) but the scan stops at nonce 3, so the honest
        // watermark is 4 (every nonce in [0,4) examined), NOT the chunk's hi 16.
        assert_eq!(r.watermark, 4);
        // The universal invariant: scanned_count == watermark - confirmed_from.
        assert_eq!(r.scanned_count, r.watermark - r.confirmed_from);
    }

    #[test]
    fn a_later_valid_nonce_never_shadows_an_earlier_one() {
        let p = params(0, 1_000, 4); // many small chunks
        let oracle = set_oracle(&[2, 3, 900]); // 2 is smallest
        let r = search_single(&p, &oracle);
        assert_eq!(r.found, Some(2));
    }

    #[test]
    fn real_header_oracle_finds_a_small_valid_nonce() {
        // Artificial fixture: easy target 2^250 + cheap params -> a valid nonce
        // exists within the first chunk. This exercises the real header build +
        // hash + target compare, not the mainnet search.
        let input = cheap_input(MAINNET_MAGIC, 250);
        let p = params(0, 1_000_000, 4_096);
        let r = search_single(&p, &|n| input.is_valid(n));
        let nonce = r.found.expect("a valid nonce exists for the easy target");
        assert!(input.is_valid(nonce));
        // Canonicality: no smaller nonce is valid.
        for n in 0..nonce {
            assert!(!input.is_valid(n), "nonce {n} < {nonce} must be invalid");
        }
        assert!(r.no_smaller_confirmed);
    }

    // ---- scheduler tests: worker-count independence ----

    #[test]
    fn parallel_matches_single_thread_for_every_worker_count() {
        let p = params(0, 5_000, 32);
        let oracle = set_oracle(&[70, 71, 2_500, 40]); // smallest is 40, in chunk 1
        let baseline = search_single(&p, &oracle);
        assert_eq!(baseline.found, Some(40));
        for workers in [1u32, 2, 3, 4, 8, 16] {
            let r = search(&p, &oracle, workers);
            assert_eq!(r.found, baseline.found, "workers={workers}");
            assert_eq!(r.watermark, baseline.watermark, "workers={workers}");
            assert_eq!(
                r.no_smaller_confirmed, baseline.no_smaller_confirmed,
                "workers={workers}"
            );
            assert_eq!(
                r.scanned_count, baseline.scanned_count,
                "scanned_count workers={workers}"
            );
            assert_eq!(
                r.completed_chunk_count, baseline.completed_chunk_count,
                "completed_chunk_count workers={workers}"
            );
        }
    }

    #[test]
    fn parallel_first_valid_chunk_is_never_shadowed_by_a_faster_later_chunk() {
        // The smallest valid nonce sits in a late-ish chunk while an even later
        // chunk also has a valid nonce; many workers race, but the barrier keeps
        // the answer canonical.
        let p = params(0, 100_000, 8);
        let oracle = set_oracle(&[801, 802, 5_000, 6_000, 800]);
        let baseline = search_single(&p, &oracle);
        assert_eq!(baseline.found, Some(800));
        for workers in [2u32, 4, 8, 16, 32] {
            assert_eq!(
                search(&p, &oracle, workers).found,
                Some(800),
                "workers={workers}"
            );
        }
    }

    #[test]
    fn exhaustion_without_a_valid_nonce_reports_no_finding() {
        let p = params(0, 64, 8);
        let oracle = set_oracle(&[999]); // never in range
        let r = search(&p, &oracle, 4);
        assert_eq!(r.found, None);
        assert!(!r.no_smaller_confirmed);
        assert_eq!(r.watermark, 64); // whole bounded space scanned
    }

    // ---- resume tests ----

    #[test]
    fn resume_from_a_partial_scan_equals_an_uninterrupted_run() {
        let p = params(0, 10_000, 16);
        let oracle = set_oracle(&[321, 322, 900]); // smallest 321 is in chunk 20
        let full = search_single(&p, &oracle);
        assert_eq!(full.found, Some(321));

        // Simulate an interruption after the first 5 chunks by scanning only
        // those into a completed set (none contain the answer yet).
        let mut partial: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
        for idx in 0..5u64 {
            partial.insert(idx, scan_chunk(&p, &oracle, idx));
        }
        assert!(combine(&p, &partial).found.is_none());

        // Resume and confirm the finalized result is identical.
        let (_, resumed) = search_resume(&p, &oracle, 4, partial);
        assert_eq!(resumed.found, full.found);
        assert_eq!(resumed.watermark, full.watermark);
        assert_eq!(resumed.scanned_count, full.scanned_count);
        assert_eq!(resumed.no_smaller_confirmed, full.no_smaller_confirmed);
    }

    #[test]
    fn resume_from_a_set_that_already_contains_the_answer_does_no_work() {
        let p = params(0, 10_000, 16);
        let oracle = set_oracle(&[5]);
        // Pre-scan the finalizing chunk 0.
        let mut prior: BTreeMap<u64, ChunkOutcome> = BTreeMap::new();
        prior.insert(0, scan_chunk(&p, &oracle, 0));
        // An oracle that would panic if consulted proves no rescanning happens.
        let (_, r) = search_resume(&p, &|_| panic!("must not rescan"), 4, prior);
        assert_eq!(r.found, Some(5));
    }

    #[test]
    fn interrupt_flag_stops_the_search_and_the_result_can_be_resumed() {
        let p = params(0, 10_000, 8);
        let oracle = set_oracle(&[7_777]); // deep in the space
        let stop = AtomicBool::new(true); // pre-stopped: no chunks get scanned
        let (partial, interrupted) = search_interruptible(&p, &oracle, 4, BTreeMap::new(), &stop);
        assert_eq!(interrupted.found, None);
        // Resuming (no stop) from the (empty) partial set completes the search.
        let (_, done) = search_resume(&p, &oracle, 4, partial);
        assert_eq!(done.found, Some(7_777));
        assert_eq!(done.found, search_single(&p, &oracle).found);
    }

    // ---- determinism tests ----

    #[test]
    fn repeated_runs_are_byte_identical() {
        let p = params(0, 20_000, 64);
        let oracle = set_oracle(&[1_234, 1_235, 9_000]);
        let a = search(&p, &oracle, 8);
        let b = search(&p, &oracle, 8);
        let c = search_single(&p, &oracle);
        assert_eq!(a, b);
        assert_eq!(a.found, c.found);
        assert_eq!(a.watermark, c.watermark);
        assert_eq!(a.scanned_count, c.scanned_count);
    }

    #[test]
    fn many_synthetic_layouts_agree_across_worker_counts() {
        // A deterministic pseudo-random sweep of valid-nonce layouts and chunk
        // sizes; single-thread and every parallel run must agree.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        for _ in 0..40 {
            let smallest = next() % 500;
            let extra1 = smallest + 1 + next() % 500;
            let extra2 = smallest + 1 + next() % 2_000;
            let valid: Vec<u64> = vec![smallest, extra1, extra2];
            let chunk = 1 + next() % 33;
            let p = params(0, 4_000, chunk);
            let oracle = move |n: u64| valid.contains(&n);
            let base = search_single(&p, &oracle);
            assert_eq!(base.found, Some(smallest));
            for workers in [2u32, 5, 9] {
                assert_eq!(search(&p, &oracle, workers).found, base.found);
            }
        }
    }

    // ---- record + transcript ----

    #[test]
    fn record_reflects_the_found_nonce_and_proof() {
        let input = cheap_input(MAINNET_MAGIC, 250);
        let p = params(0, 1_000_000, 4_096);
        let r = search_single(&p, &|n| input.is_valid(n));
        let nonce = r.found.expect("valid nonce");
        let record =
            build_record("mainnet", &input, &p, &r, 0.5, Some("deadbeef")).expect("record builds");
        assert_eq!(record["genesis_nonce"], serde_json::json!(nonce));
        assert_eq!(
            record["proof_digest_le_or_eq_target"],
            serde_json::json!(true)
        );
        assert_eq!(
            record["no_smaller_nonce_confirmed"],
            serde_json::json!(true)
        );
        assert_eq!(
            record["network_magic_u32_hex"],
            serde_json::json!("564c544d")
        );
        // Header hex is the 92-byte serialization (184 hex chars).
        assert_eq!(record["canonical_header_hex"].as_str().unwrap().len(), 184);
    }

    #[test]
    fn mainnet_record_requires_the_mainnet_magic() {
        // A non-mainnet magic must not be able to produce a "mainnet" record.
        let input = cheap_input(0x564C_5454 /* testnet */, 250);
        let p = params(0, 1_000_000, 4_096);
        let r = search_single(&p, &|n| input.is_valid(n));
        assert!(r.found.is_some());
        assert_eq!(
            build_record("mainnet", &input, &p, &r, 0.1, None),
            Err(SearchError::MainnetMagicMismatch)
        );
        // The same result IS a valid testnet record.
        assert!(build_record("testnet", &input, &p, &r, 0.1, None).is_ok());
    }

    #[test]
    fn record_errors_when_no_nonce_was_found() {
        let input = cheap_input(MAINNET_MAGIC, 250);
        let p = params(0, 8, 8);
        // Force a no-find by using an impossible synthetic oracle over the range.
        let r = search_single(&p, &|_| false);
        assert_eq!(r.found, None);
        assert_eq!(
            build_record("mainnet", &input, &p, &r, 0.0, None),
            Err(SearchError::NoValidNonce)
        );
    }

    #[test]
    fn progress_callback_sees_chunks_in_order() {
        let p = params(0, 1_000, 16);
        let oracle = set_oracle(&[300]); // in chunk 18
        let mut seen: Vec<u64> = Vec::new();
        let r = search_single_with(&p, &oracle, |o, _snap| seen.push(o.index));
        assert_eq!(r.found, Some(300));
        // Chunks reported strictly in increasing order, up to the finalizing one.
        assert!(seen.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(*seen.first().unwrap(), 0);
        assert_eq!(*seen.last().unwrap(), 300 / 16);
    }

    #[test]
    fn transcript_is_deterministic_and_records_the_result() {
        let input = cheap_input(MAINNET_MAGIC, 250);
        let p = params(0, 1_000_000, 4_096);
        let r = search_single(&p, &|n| input.is_valid(n));
        let a = build_transcript("mainnet", &input, &p, &r);
        let b = build_transcript("mainnet", &input, &p, &r);
        assert_eq!(a, b);
        assert!(a.contains("genesis_nonce:"));
        assert!(a.contains("no_smaller_nonce_confirmed: true"));
    }
}
