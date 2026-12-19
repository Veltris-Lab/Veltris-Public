//! Canonical block-header validation pipeline
//! (`Veltris-Consensus-Spec-v1.1` §17, validation order).
//!
//! This module contains **no new consensus rule**. It is the single canonical
//! wiring of the already-frozen, independently-verified components into one
//! ordered pipeline:
//!
//! | Spec §17 step | Component (frozen phase) |
//! |---|---|
//! | 1. Height | this module (`parent.height + 1`) |
//! | 2. Linkage | this module (`prev_hash == parent hash`) |
//! | 3. Timestamp R1 | [`crate::types::median_time_past`] (Phase 86B) |
//! | 4. Timestamp R2 | [`crate::types::MAX_FUTURE_DRIFT_SECS`] (Phase 86B) — **deferral** |
//! | 5. nBits canonical + bounds | [`crate::compact_target::decode_compact_target`] (Phase 87) |
//! | 6. nBits expected | [`crate::asert::asert_next_target`] + [`crate::compact_target::encode_compact_target`] (Phase 90/87) |
//! | 7. Header hash | [`crate::veltrishash::veltris_hash_from_seed`] over the frozen header-only preimage (Phase 91B) |
//! | 8. Proof of work | [`crate::pow_compare::hash_meets_target`] (Phase 88) |
//! | (post) Chain work | [`crate::chain_work::checked_block_work`] + [`crate::chain_work::add_work`] (Phase 89) |
//!
//! Merkle-root and transaction validation (§17.9–§17.10) are **out of scope for
//! v1.1** (§19) and are deliberately not part of this header pipeline.
//!
//! # Purity (no hidden state)
//!
//! [`validate_header`] consumes **only** its explicit inputs: the canonical
//! serialized header, a summary of the previous block, chain context (ancestor
//! timestamps, cumulative parent work, and an optional validator clock), and the
//! consensus constants. It reads no global, no environment, and — critically —
//! **no clock**: the validator's current time is passed in as `now`, so the
//! function is a pure, deterministic, platform-independent function of its
//! inputs. It is **panic-free** for every possible input, including a
//! byte-for-byte adversarial header.
//!
//! # The deferred class (spec §2, §18)
//!
//! The result is a three-way [`ValidationOutcome`]:
//! [`Accepted`](ValidationOutcome::Accepted),
//! [`Rejected`](ValidationOutcome::Rejected) (permanent invalidity), and
//! [`Deferred`](ValidationOutcome::Deferred). Only Timestamp R2
//! (`TOO_FAR_IN_FUTURE`) produces a deferral, and only when a clock is supplied.
//! Deferral is **not** invalidity and **not** peer misbehaviour; the caller must
//! retain the block and re-evaluate as its clock advances. Structurally
//! separating the deferred outcome from permanent rejection is the API's way of
//! satisfying the spec's requirement that the two classes be distinguishable.
//!
//! Deterministic re-validation of historical blocks passes `now = None`, which
//! disables R2 entirely — the objective rules (R1 and everything else) then
//! decide the block, so a replayed chain always reaches the same verdict.

use crate::asert::asert_next_target;
use crate::chain_work::{ChainWorkError, add_work, checked_block_work};
use crate::compact_target::{CompactTargetError, decode_compact_target, encode_compact_target};
use crate::genesis::{GenesisDescriptor, GenesisError, MAINNET_MAGIC, POW_LIMIT, Placeholder};
use crate::header::{CanonicalHeader, HEADER_LEN, HeaderError};
use crate::pow_compare::{digest_to_u256, hash_meets_target};
use crate::types::{MAX_FUTURE_DRIFT_SECS, median_time_past};
use crate::u256::U256;
use crate::veltrishash::VeltrisHashParams;

// ---------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------

/// An **already-accepted** parent block, summarized to exactly what §17.1 and
/// §17.2 require: its height and its canonical consensus identity.
///
/// # Trust boundary (read this)
///
/// [`validate_header`] validates a *candidate* against a parent that is assumed
/// to have **already been accepted** — either by a prior [`validate_header`] call
/// or by the frozen genesis path. The parent is **not** re-validated inside
/// `validate_header`; its `hash` is trusted to be the canonical VeltrisHash block
/// identity (`header_pow_hash(magic, parent_serialized_header, params)`) of that
/// accepted block, in internal byte order.
///
/// The name is deliberate: only the chain-storage layer may construct an
/// `AcceptedParent`, and it **must** do so solely from blocks that have
/// themselves passed validation (never from an arbitrary, unvalidated hash or a
/// peer-supplied claim). Passing an unaccepted hash here does not make this
/// function unsound — it will simply validate the candidate against the wrong
/// linkage — but it violates the contract and must not happen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AcceptedParent {
    /// The parent's height. The candidate must be `height + 1` (§17.1).
    pub height: u64,
    /// The parent's canonical block identity — the VeltrisHash digest it was
    /// accepted under (internal byte order). The candidate's `prev_hash` must
    /// equal this (§17.2). Produced by [`AcceptedHeader::hash`] when the parent
    /// was accepted, or [`crate::genesis::BuiltGenesis::digest`] for a genesis
    /// parent.
    pub hash: [u8; 32],
}

/// The ASERT anchor (spec §9): the genesis block's height, target, and reference
/// time. The genesis timestamp is a launch value, so an anchor can only be
/// derived once the genesis timestamp is decided — see [`Anchor::from_genesis`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Anchor {
    /// Anchor height (`0` for the genesis anchor).
    pub height: u64,
    /// Anchor target (`decode(genesis_nbits)` = `2^243` on mainnet).
    pub target: U256,
    /// Anchor reference time (`MTP` at the anchor; the genesis timestamp for a
    /// genesis anchor). Held as `i64` because ASERT's `Δt` may be negative.
    pub time: i64,
}

impl Anchor {
    /// Derive the ASERT anchor from a genesis descriptor. Returns
    /// [`GenesisError::TimestampUnset`] (never panics) if the genesis timestamp
    /// is still an unset launch blank — a chain cannot be validated against an
    /// undecided genesis.
    pub fn from_genesis(d: &GenesisDescriptor) -> Result<Anchor, GenesisError> {
        let time = match d.timestamp {
            Placeholder::Set(t) => t as i64,
            Placeholder::Unset => return Err(GenesisError::TimestampUnset),
        };
        Ok(Anchor {
            height: d.height,
            target: d.target,
            time,
        })
    }
}

/// The frozen consensus constants a validator applies (spec §5, §9, §15) — a
/// **typed network object**. Its fields are private: the network magic (which
/// defines block identity via the PoW preimage, §7) can only be set through a
/// named constructor, so a caller can never *silently* validate a block under an
/// arbitrary magic. Mainnet identity is available **only** through
/// [`ConsensusParams::mainnet`], which hard-wires the frozen mainnet magic and
/// `POW_LIMIT`; any other network must be selected deliberately with
/// [`ConsensusParams::for_network`]. The pipeline selects no network on its own
/// and holds no global state.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ConsensusParams {
    /// The network proof-of-work limit (= the genesis target). No decoded target
    /// may exceed it (§15), and it bounds chain work (§8).
    pow_limit: U256,
    /// The network magic, the domain separator prefixed to the PoW preimage
    /// (§7, §11). Private so it is never a raw, caller-mutable field.
    network_magic: u32,
    /// The ASERT anchor (§9).
    anchor: Anchor,
}

impl ConsensusParams {
    /// Frozen mainnet consensus parameters: the mainnet magic `0x564C544D` and
    /// `POW_LIMIT = 2^243` are the frozen constants; only the `anchor` (the
    /// decided genesis, via [`Anchor::from_genesis`]) is supplied. This is the
    /// **only** way to obtain mainnet magic/limit, so mainnet can never be
    /// selected with a mismatched limit or by accident.
    pub fn mainnet(anchor: Anchor) -> ConsensusParams {
        ConsensusParams {
            pow_limit: POW_LIMIT,
            network_magic: MAINNET_MAGIC,
            anchor,
        }
    }

    /// Parameters for a **non-mainnet** network (test/dev/other), with the magic
    /// and limit chosen explicitly. Returns `None` if `network_magic` is the
    /// frozen mainnet magic — mainnet must go through [`ConsensusParams::mainnet`]
    /// so its identity domain is never entered with a caller-chosen limit.
    pub fn for_network(
        network_magic: u32,
        pow_limit: U256,
        anchor: Anchor,
    ) -> Option<ConsensusParams> {
        if network_magic == MAINNET_MAGIC {
            return None;
        }
        Some(ConsensusParams {
            pow_limit,
            network_magic,
            anchor,
        })
    }

    /// The network proof-of-work limit.
    pub fn pow_limit(&self) -> U256 {
        self.pow_limit
    }

    /// The network magic (PoW preimage domain separator).
    pub fn network_magic(&self) -> u32 {
        self.network_magic
    }

    /// The ASERT anchor.
    pub fn anchor(&self) -> Anchor {
        self.anchor
    }
}

/// Everything [`validate_header`] consumes. All chain state is explicit; there
/// is no hidden or global input.
pub struct BlockValidationRequest<'a> {
    /// The candidate header, canonically serialized (§17 steps 1–2). Any length
    /// other than [`HEADER_LEN`] is rejected as malformed.
    pub serialized_header: &'a [u8],
    /// The already-accepted parent block (§17.1–17.2). See [`AcceptedParent`]
    /// for the trust boundary: it is assumed accepted and is not re-validated.
    pub parent: AcceptedParent,
    /// Ancestor timestamps in chain order, **oldest first, with the parent
    /// last** — the parent and all of its ancestors (spec §3). Their median is
    /// both the candidate's `MTP` (R1, §3) and the parent's ASERT time input
    /// (`t_parent`, §9); it is computed exactly once.
    pub ancestor_timestamps: &'a [u64],
    /// Cumulative chain work up to **and including** the parent (§8). The
    /// accepted header's `total_work` is this plus the candidate's block work.
    pub parent_total_work: U256,
    /// The validator's current Unix time, for Timestamp R2 (§4). `None` disables
    /// R2 (deterministic re-validation): a historical block is then decided
    /// solely by the objective rules and never deferred.
    pub now: Option<u64>,
    /// An **optional** externally-announced block identity (e.g. a hash a peer
    /// claimed in a P2P `inv`/`data` message), checked against the internally
    /// computed header hash (§17.7).
    ///
    /// It is **not a consensus input** and is never an alternate source of the
    /// hash: the canonical identity is always recomputed internally from the
    /// serialized header (see [`header_pow_hash`]) — the supplied header bytes are
    /// the sole authority. Concretely, `claimed_hash`:
    ///
    /// * never replaces the computed hash (the computed digest is what PoW uses
    ///   and what an accepted block is identified by);
    /// * never skips hashing (the header is always hashed);
    /// * `None` does not change validity — the block is decided exactly as if it
    ///   were present and matched;
    /// * creates no second acceptance path — it can only *add* an early
    ///   [`ConsensusError::BadHeaderHash`] rejection, never cause an acceptance.
    ///
    /// It exists purely as an integrity/misbehaviour check: catch a peer that
    /// announced hash *X* for a header that actually hashes to *Y*, before doing
    /// the expensive memory-hard work under a false identity.
    pub claimed_hash: Option<[u8; 32]>,
    /// The consensus constants (§5, §9, §15).
    pub params: &'a ConsensusParams,
    /// The VeltrisHash parameters (mainnet: 16 MiB scratchpad, `2^19`
    /// iterations). Passed explicitly so the memory-hard cost is a network
    /// parameter, not a hard-coded constant.
    pub pow_params: &'a VeltrisHashParams,
}

// ---------------------------------------------------------------------------
// Outputs
// ---------------------------------------------------------------------------

/// A fully-validated header and the consensus quantities derived from it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AcceptedHeader {
    /// The parsed canonical header.
    pub header: CanonicalHeader,
    /// The block identity: its VeltrisHash digest (internal byte order). This
    /// becomes the child's `prev_hash` and its [`AcceptedParent::hash`].
    pub hash: [u8; 32],
    /// The digest interpreted big-endian as a [`U256`] (§7 `be256(H)`).
    pub digest_be256: U256,
    /// The block's decoded target, `decode(nbits)` (§6).
    pub target: U256,
    /// The block's per-block work, `W(target)` (§8).
    pub block_work: U256,
    /// Cumulative work up to and including this block, saturating (§8):
    /// `parent_total_work + block_work`.
    pub total_work: U256,
}

/// Why a header is **permanently** invalid (spec §18, permanent class). Every
/// variant here is permanent; the one deferred outcome is [`DeferReason`], kept
/// deliberately separate.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ConsensusError {
    /// The bytes were not a canonical [`HEADER_LEN`]-byte header (§17 steps 1–2).
    MalformedHeader(HeaderError),
    /// `height != parent.height + 1` (§17.1, `WRONG_HEIGHT`).
    WrongHeight { got: u64, expected: u64 },
    /// `prev_hash != hash(parent)` (§17.2, `WRONG_PREV_HASH`).
    WrongPrevHash,
    /// No ancestor timestamps were supplied, so `MTP` is undefined. A context
    /// precondition failure (a non-genesis block always has at least the genesis
    /// ancestor); surfaced as a typed error rather than a panic.
    MissingAncestors,
    /// `ts <= MTP` (R1, §17.3, `TIMESTAMP_TOO_OLD`).
    TimestampTooOld { got: u64, mtp: u64 },
    /// A compact-target (`nBits`) decode/bounds failure (§17.5, §14).
    CompactTarget(CompactTargetError),
    /// `nbits` is canonical but does not equal the ASERT-required value
    /// (§17.6, §9, `WRONG_DIFFICULTY`).
    WrongDifficulty { got: u32, expected: u32 },
    /// The ASERT-required target had no canonical encoding. Unreachable — ASERT
    /// always returns a value in `[MIN_TARGET, POW_LIMIT]`, which is always
    /// encodable — but mapped to a deterministic error rather than unwrapped.
    Unencodable,
    /// The internally-computed header hash did not match a supplied
    /// `claimed_hash` (§17.7, `BAD_HEADER_HASH`). This is an integrity mismatch
    /// against an *announced* identity; it is only ever produced when a
    /// `claimed_hash` was supplied, and it never affects the identity or PoW,
    /// which are computed from the header bytes alone.
    BadHeaderHash,
    /// `be256(H) > target` — the proof of work is insufficient (§17.8, §7,
    /// `INSUFFICIENT_POW`).
    InsufficientPow,
    /// The block's target fell outside `[MIN_TARGET, POW_LIMIT]` at the chain-work
    /// step. Unreachable after a successful decode (which enforces exactly that
    /// range); mapped to an error rather than unwrapped.
    WorkOutOfDomain(ChainWorkError),
}

/// Why a header is **deferred** (spec §2, §18, deferred class): not invalid, not
/// misbehaviour. The caller must retain the block and re-evaluate later.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeferReason {
    /// `ts > now + MAX_DRIFT` (R2, §17.4, `TOO_FAR_IN_FUTURE`).
    TooFarInFuture { got: u64, limit: u64 },
}

/// The three-way verdict for a candidate header (spec §18): accepted, permanently
/// rejected, or deferred. The variants keep the deferred class structurally
/// distinct from permanent invalidity, as §18 requires.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ValidationOutcome {
    /// The header is valid; carries the derived consensus quantities.
    Accepted(AcceptedHeader),
    /// The header is permanently invalid.
    Rejected(ConsensusError),
    /// The header cannot be judged yet (future timestamp); retain and retry.
    Deferred(DeferReason),
}

// ---------------------------------------------------------------------------
// PoW preimage (frozen header-only construction, §7)
// ---------------------------------------------------------------------------

/// The block identity: `VeltrisHash(BLAKE3(network_magic_le ‖ serialized_header))`
/// (frozen header-only preimage, `docs/consensus/Genesis-Definition-v1.md` §7).
///
/// This is the single general form of the genesis-framework construction: for
/// the mainnet magic and the genesis header it reproduces exactly
/// [`crate::genesis::build_launch_genesis`]'s digest (proven by
/// `pipeline_hash_agrees_with_genesis_builder`). Integer/byte-only and
/// deterministic; the memory-hard cost is set by `pow_params`.
pub fn header_pow_hash(
    network_magic: u32,
    serialized_header: &[u8; HEADER_LEN],
    pow_params: &VeltrisHashParams,
) -> [u8; 32] {
    let mut preimage = [0u8; 4 + HEADER_LEN];
    preimage[0..4].copy_from_slice(&network_magic.to_le_bytes());
    preimage[4..].copy_from_slice(serialized_header);
    let seed = *blake3::hash(&preimage).as_bytes();
    crate::veltrishash::veltris_hash_from_seed(&seed, pow_params)
}

// ---------------------------------------------------------------------------
// The pipeline
// ---------------------------------------------------------------------------

/// Validate one candidate header against its parent and chain context, following
/// the spec §17 order exactly and returning the first failure encountered.
///
/// The order is normative — it determines which error a peer observes and, for
/// R2, whether a block is deferred rather than rejected. There is a single code
/// path: no rule is evaluated twice and there is no alternate branch. Every stage
/// returns a typed outcome; the function never panics.
///
/// # Non-genesis only (genesis boundary)
///
/// This validates an **ordinary child** header (height `>= 1`) against an
/// already-accepted [`AcceptedParent`]. The genesis block is **exempt** from §2
/// and §9 and is constructed and checked solely through the frozen genesis path
/// ([`crate::genesis`]); it must never be accepted here. A height-0 header cannot
/// enter this path: `expected_height = parent.height + 1 >= 1`, so height 0 is
/// always [`ConsensusError::WrongHeight`], never `Accepted`. There is no
/// "missing parent" sentinel — `parent` is a required value, so absence of a
/// parent can never be mistaken for genesis.
pub fn validate_header(req: &BlockValidationRequest) -> ValidationOutcome {
    use ValidationOutcome::{Accepted, Deferred, Rejected};

    // -- Steps 1–2: header length + canonical deserialization -----------------
    let header = match CanonicalHeader::deserialize(req.serialized_header) {
        Ok(h) => h,
        Err(e) => return Rejected(ConsensusError::MalformedHeader(e)),
    };

    // -- Step §17.1: height == parent.height + 1 ------------------------------
    let expected_height = req.parent.height.saturating_add(1);
    if header.height != expected_height {
        return Rejected(ConsensusError::WrongHeight {
            got: header.height,
            expected: expected_height,
        });
    }

    // -- Step §17.2: linkage — prev_hash == parent identity -------------------
    if header.prev_hash != req.parent.hash {
        return Rejected(ConsensusError::WrongPrevHash);
    }

    // -- Steps §17.3–§17.4: timestamp R1 (permanent), then R2 (deferral) ------
    // MTP over the parent and its ancestors serves both R1 (§3) and the ASERT
    // `t_parent` input (§9); it is computed exactly once here.
    if req.ancestor_timestamps.is_empty() {
        return Rejected(ConsensusError::MissingAncestors);
    }
    let mtp = median_time_past(req.ancestor_timestamps);
    if header.timestamp <= mtp {
        return Rejected(ConsensusError::TimestampTooOld {
            got: header.timestamp,
            mtp,
        });
    }
    // R2 is applied only when a clock is supplied. It is a deferral, evaluated
    // before the expensive steps so a far-future block is cheap to set aside.
    if let Some(now) = req.now {
        let limit = now.saturating_add(MAX_FUTURE_DRIFT_SECS);
        if header.timestamp > limit {
            return Deferred(DeferReason::TooFarInFuture {
                got: header.timestamp,
                limit,
            });
        }
    }

    // -- Steps §17.5: nBits canonical + within POW_LIMIT (decode enforces both).
    let target = match decode_compact_target(header.nbits, req.params.pow_limit) {
        Ok(t) => t,
        Err(e) => return Rejected(ConsensusError::CompactTarget(e)),
    };

    // -- Step §17.6: nBits must equal encode(ASERT(...)) exactly (§9) ----------
    let expected_target = asert_next_target(
        req.params.anchor.target,
        req.params.anchor.height,
        req.params.anchor.time,
        req.parent.height,
        mtp as i64, // t_parent = MTP over parent + ancestors (§9)
        req.params.pow_limit,
    );
    let expected_nbits = match encode_compact_target(expected_target) {
        Some(n) => n,
        None => return Rejected(ConsensusError::Unencodable),
    };
    if header.nbits != expected_nbits {
        return Rejected(ConsensusError::WrongDifficulty {
            got: header.nbits,
            expected: expected_nbits,
        });
    }

    // -- Step §17.7: header hash (frozen header-only preimage) -----------------
    // `header.serialize()` is byte-identical to the validated input; using it
    // yields a fixed 92-byte array without a fallible slice conversion.
    let serialized = header.serialize();
    let digest = header_pow_hash(req.params.network_magic, &serialized, req.pow_params);
    if let Some(claimed) = req.claimed_hash {
        if digest != claimed {
            return Rejected(ConsensusError::BadHeaderHash);
        }
    }

    // -- Big-endian digest interpretation (§7) --------------------------------
    let digest_be256 = digest_to_u256(&digest);

    // -- Step §17.8: proof of work — be256(H) <= target -----------------------
    if !hash_meets_target(&digest, target) {
        return Rejected(ConsensusError::InsufficientPow);
    }

    // -- Chain work (§8): per-block work and saturating cumulative ------------
    let block_work = match checked_block_work(target, req.params.pow_limit) {
        Ok(w) => w,
        Err(e) => return Rejected(ConsensusError::WorkOutOfDomain(e)),
    };
    let total_work = add_work(req.parent_total_work, block_work);

    Accepted(AcceptedHeader {
        header,
        hash: digest,
        digest_be256,
        target,
        block_work,
        total_work,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact_target::{MIN_TARGET, MIN_TARGET_NBITS};
    use crate::genesis::{GENESIS_NBITS, build_launch_genesis, mainnet_pow_params};

    // Cheap, still-conforming VeltrisHash parameters (64 KiB scratchpad, 256
    // iterations) so grinding a valid nonce is fast. The pipeline takes params as
    // input, so tests can use a cheap tier while production uses mainnet params;
    // the same params are used to build and to validate each fixture.
    fn cheap_params() -> VeltrisHashParams {
        VeltrisHashParams::new(64 * 1024, 256)
    }

    // A generous test network: pow_limit 2^255 (grindable targets), and a
    // deliberately NON-mainnet magic ("TEST") so fixtures live in a distinct
    // identity domain and cross-network separation can be exercised.
    const TEST_POW_LIMIT: U256 = U256::pow2(255);
    const TEST_MAGIC: u32 = 0x5445_5354; // "TEST"
    const T0: u64 = 1_700_000_000; // a realistic anchor/genesis time

    fn params_with(anchor_target: U256, anchor_time: u64, pow_limit: U256) -> ConsensusParams {
        // for_network rejects the mainnet magic, so mainnet can only come from
        // ConsensusParams::mainnet — proving the typed selection.
        ConsensusParams::for_network(
            TEST_MAGIC,
            pow_limit,
            Anchor {
                height: 0,
                target: anchor_target,
                time: anchor_time as i64,
            },
        )
        .expect("TEST_MAGIC is not the mainnet magic")
    }

    /// The ASERT-required `nBits` for a height-1 child of a genesis anchor whose
    /// only ancestor timestamp is the anchor time (Δt = 0, Δh = 0). Computed with
    /// the frozen §90/§87 functions — the pipeline recomputes and must match.
    fn expected_child_nbits(params: &ConsensusParams, parent_height: u64, mtp: u64) -> u32 {
        let t = asert_next_target(
            params.anchor.target,
            params.anchor.height,
            params.anchor.time,
            parent_height,
            mtp as i64,
            params.pow_limit,
        );
        encode_compact_target(t).expect("ASERT target is encodable")
    }

    /// Grind a nonce until the header's PoW satisfies its decoded target. Returns
    /// the winning header, serialized bytes, and identity. Bounded so a broken
    /// setup fails loudly instead of looping forever.
    fn grind_valid_header(
        height: u64,
        prev_hash: [u8; 32],
        merkle_root: [u8; 32],
        timestamp: u64,
        nbits: u32,
        pow_params: &VeltrisHashParams,
        magic: u32,
        pow_limit: U256,
    ) -> (CanonicalHeader, [u8; HEADER_LEN], [u8; 32]) {
        let target = decode_compact_target(nbits, pow_limit).expect("nbits decodes");
        for nonce in 0u64..2_000_000 {
            let header = CanonicalHeader {
                height,
                prev_hash,
                merkle_root,
                timestamp,
                nbits,
                nonce,
            };
            let serialized = header.serialize();
            let digest = header_pow_hash(magic, &serialized, pow_params);
            if hash_meets_target(&digest, target) {
                return (header, serialized, digest);
            }
        }
        panic!("no valid nonce found within bound (target too hard for the test)");
    }

    // A standard height-1 fixture: parent is the anchor (height 0, time T0, an
    // arbitrary identity), one ancestor timestamp T0, candidate time T0 + 300.
    struct Fixture {
        params: ConsensusParams,
        parent: AcceptedParent,
        ancestors: Vec<u64>,
        pow_params: VeltrisHashParams,
        cand_ts: u64,
        nbits: u32,
    }

    fn standard_fixture() -> Fixture {
        let pow_params = cheap_params();
        let params = params_with(TEST_POW_LIMIT, T0, TEST_POW_LIMIT);
        let parent = AcceptedParent {
            height: 0,
            hash: [0x11u8; 32],
        };
        let ancestors = vec![T0];
        let mtp = T0; // median of a single element
        let nbits = expected_child_nbits(&params, parent.height, mtp);
        Fixture {
            params,
            parent,
            ancestors,
            pow_params,
            cand_ts: T0 + 300,
            nbits,
        }
    }

    fn accept(o: ValidationOutcome) -> AcceptedHeader {
        match o {
            ValidationOutcome::Accepted(a) => a,
            other => panic!("expected Accepted, got {other:?}"),
        }
    }

    // -- 1. valid header ------------------------------------------------------

    #[test]
    fn valid_header_is_accepted() {
        let fx = standard_fixture();
        let (_h, serialized, digest) = grind_valid_header(
            1,
            fx.parent.hash,
            [0x22; 32],
            fx.cand_ts,
            fx.nbits,
            &fx.pow_params,
            fx.params.network_magic,
            fx.params.pow_limit,
        );
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: Some(fx.cand_ts + 10),
            claimed_hash: Some(digest),
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        let a = accept(validate_header(&req));
        assert_eq!(a.hash, digest, "identity is the VeltrisHash digest");
        assert_eq!(a.header.height, 1);
        assert_eq!(
            a.target,
            decode_compact_target(fx.nbits, fx.params.pow_limit).unwrap()
        );
        // Work is exactly W(target), cumulative from zero.
        assert_eq!(
            a.block_work,
            crate::chain_work::block_work(a.target).unwrap()
        );
        assert_eq!(a.total_work, a.block_work);
        // Determinism: a second run is identical.
        assert_eq!(validate_header(&req), ValidationOutcome::Accepted(a));
    }

    // -- 2. bad timestamp (R1, too old) ---------------------------------------

    #[test]
    fn timestamp_at_or_below_mtp_is_rejected() {
        let fx = standard_fixture();
        // Candidate timestamp exactly == MTP (T0): R1 requires strictly greater.
        let (_h, serialized, digest) = grind_valid_header(
            1,
            fx.parent.hash,
            [0x22; 32],
            T0,
            fx.nbits,
            &fx.pow_params,
            fx.params.network_magic,
            fx.params.pow_limit,
        );
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: Some(digest),
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::TimestampTooOld { got: T0, mtp: T0 })
        );
    }

    // -- 3. bad target (compact-target decode failure) ------------------------

    #[test]
    fn non_canonical_nbits_is_rejected_as_compact_target() {
        let fx = standard_fixture();
        // 0x0300FFFF: mantissa 0x00FFFF < 2^16 — non-canonical, fails decode.
        let bad_nbits = 0x0300_FFFFu32;
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: bad_nbits,
            nonce: 0,
        };
        let serialized = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::CompactTarget(
                CompactTargetError::NonCanonicalMantissa { mantissa: 0x00FFFF }
            ))
        );
    }

    // -- 4. bad nBits (canonical but != ASERT expected) -----------------------

    #[test]
    fn canonical_but_wrong_difficulty_is_rejected() {
        let fx = standard_fixture();
        // A canonical, in-limit nBits that is NOT the expected one. Genesis nBits
        // (2^243) is canonical and <= 2^255, but the expected child target here
        // is near 2^255, so they differ.
        let wrong = GENESIS_NBITS;
        assert_ne!(wrong, fx.nbits);
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: wrong,
            nonce: 0,
        };
        let serialized = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::WrongDifficulty {
                got: wrong,
                expected: fx.nbits
            })
        );
    }

    // -- 5. bad PoW -----------------------------------------------------------

    #[test]
    fn insufficient_pow_is_rejected() {
        let fx = standard_fixture();
        // Pick a nonce whose digest does NOT meet the target (the common case for
        // a ~2^255 target is ~50%; scan a few until one fails).
        let target = decode_compact_target(fx.nbits, fx.params.pow_limit).unwrap();
        let mut serialized = [0u8; HEADER_LEN];
        let mut found = false;
        for nonce in 0u64..1000 {
            let header = CanonicalHeader {
                height: 1,
                prev_hash: fx.parent.hash,
                merkle_root: [0x22; 32],
                timestamp: fx.cand_ts,
                nbits: fx.nbits,
                nonce,
            };
            let s = header.serialize();
            let digest = header_pow_hash(fx.params.network_magic, &s, &fx.pow_params);
            if !hash_meets_target(&digest, target) {
                serialized = s;
                found = true;
                break;
            }
        }
        assert!(found, "expected some nonce to miss a 2^255 target");
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::InsufficientPow)
        );
    }

    // -- 6. chain work (correct + saturating) ---------------------------------

    #[test]
    fn cumulative_work_is_correct_and_saturates() {
        let fx = standard_fixture();
        let (_h, serialized, digest) = grind_valid_header(
            1,
            fx.parent.hash,
            [0x22; 32],
            fx.cand_ts,
            fx.nbits,
            &fx.pow_params,
            fx.params.network_magic,
            fx.params.pow_limit,
        );
        // Correct accumulation from a non-zero base.
        let base = U256::pow2(100);
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: base,
            now: None,
            claimed_hash: Some(digest),
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        let a = accept(validate_header(&req));
        assert_eq!(a.total_work, add_work(base, a.block_work));
        // Saturation: from a MAX base the total clamps to MAX, never wraps to 0.
        let req_sat = BlockValidationRequest {
            parent_total_work: U256::MAX,
            ..req
        };
        let a2 = accept(validate_header(&req_sat));
        assert_eq!(
            a2.total_work,
            U256::MAX,
            "cumulative work saturates, no wrap"
        );
        assert_ne!(a2.total_work, U256::ZERO);
    }

    // -- 7. bad serialization -------------------------------------------------

    #[test]
    fn wrong_length_header_is_malformed() {
        let fx = standard_fixture();
        let short = [0u8; HEADER_LEN - 1];
        let req = BlockValidationRequest {
            serialized_header: &short,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::MalformedHeader(
                HeaderError::WrongLength {
                    got: HEADER_LEN - 1
                }
            ))
        );
    }

    // -- 8. bad previous hash -------------------------------------------------

    #[test]
    fn wrong_prev_hash_is_rejected() {
        let fx = standard_fixture();
        let header = CanonicalHeader {
            height: 1,
            prev_hash: [0x99; 32], // != parent.hash ([0x11; 32])
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: fx.nbits,
            nonce: 0,
        };
        let serialized = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::WrongPrevHash)
        );
    }

    // -- 9. future timestamp (deferred, not rejected) -------------------------

    #[test]
    fn far_future_timestamp_is_deferred() {
        let fx = standard_fixture();
        let future = T0 + 10_000; // well beyond now + MAX_DRIFT below
        let (_h, serialized, digest) = grind_valid_header(
            1,
            fx.parent.hash,
            [0x22; 32],
            future,
            fx.nbits,
            &fx.pow_params,
            fx.params.network_magic,
            fx.params.pow_limit,
        );
        let now = T0 + 100; // future > now + 1800
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: Some(now),
            claimed_hash: Some(digest),
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Deferred(DeferReason::TooFarInFuture {
                got: future,
                limit: now + MAX_FUTURE_DRIFT_SECS
            })
        );
        // With now = None, R2 is disabled: the same block is decided objectively
        // (accepted here, since everything else is valid).
        let req_hist = BlockValidationRequest { now: None, ..req };
        assert!(matches!(
            validate_header(&req_hist),
            ValidationOutcome::Accepted(_)
        ));
    }

    // -- 10. minimum-target boundary (decode stage) ---------------------------

    #[test]
    fn minimum_target_boundary_at_decode() {
        let fx = standard_fixture();
        // MIN_TARGET_NBITS is canonical and decodes to 2^16 (reaches the
        // difficulty stage rather than being rejected at decode).
        assert_eq!(
            decode_compact_target(MIN_TARGET_NBITS, fx.params.pow_limit).unwrap(),
            MIN_TARGET
        );
        // One representable step below the minimum mantissa is rejected at decode
        // as non-canonical (a full pipeline run reports it, no panic).
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: 0x0300_FFFF, // mantissa 0x00FFFF < 2^16
            nonce: 0,
        };
        let serialized = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert!(matches!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::CompactTarget(_))
        ));
    }

    // -- 11. POW_LIMIT scenario (accepted at the loosening clamp) -------------

    #[test]
    fn pow_limit_scenario_is_accepted() {
        // A far-behind-schedule parent drives ASERT's shift terminal-positive, so
        // the required target clamps to POW_LIMIT (spec §10, E-2). The expected
        // target IS the limit, which is grindable (probability ~1/2 at 2^255).
        let pow_params = cheap_params();
        let pow_limit = U256::pow2(255);
        let params = params_with(U256::pow2(100), T0, pow_limit); // anchor target irrelevant when terminal
        let parent = AcceptedParent {
            height: 3,
            hash: [0x11; 32],
        };
        // A whole window of huge timestamps -> huge MTP -> Δt ~ 2e9 -> terminal.
        let ancestors: Vec<u64> = (0..4u64).map(|i| T0 + 2_000_000_000 + i * 10).collect();
        let mtp = median_time_past(&ancestors);
        let expected = asert_next_target(
            params.anchor.target,
            params.anchor.height,
            params.anchor.time,
            parent.height,
            mtp as i64,
            params.pow_limit,
        );
        assert_eq!(
            expected, pow_limit,
            "terminal loosening clamps to POW_LIMIT"
        );
        let nbits = encode_compact_target(expected).unwrap();
        let (_h, serialized, digest) = grind_valid_header(
            4,
            parent.hash,
            [0x22; 32],
            mtp + 300,
            nbits,
            &pow_params,
            params.network_magic,
            params.pow_limit,
        );
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent,
            ancestor_timestamps: &ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: Some(digest),
            params: &params,
            pow_params: &pow_params,
        };
        let a = accept(validate_header(&req));
        assert_eq!(a.target, pow_limit);
        assert_eq!(
            a.block_work,
            crate::chain_work::block_work(pow_limit).unwrap()
        );
    }

    // -- 12. ASERT adjustment tracks the schedule -----------------------------

    #[test]
    fn asert_adjustment_is_enforced() {
        // Two schedules from the same anchor produce different expected nBits;
        // the pipeline demands the schedule-correct one and rejects the other.
        let pow_params = cheap_params();
        let pow_limit = U256::pow2(255);
        // Anchor near the limit so the schedule-adjusted target stays grindable.
        let anchor_target = U256::pow2(254);
        let params = params_with(anchor_target, T0, pow_limit);
        let parent = AcceptedParent {
            height: 10,
            hash: [0x11; 32],
        };
        // 11 timestamps, roughly on the 150 s schedule for a 10-block gap.
        let ancestors: Vec<u64> = (0..11u64).map(|i| T0 + i * 150).collect();
        let mtp = median_time_past(&ancestors);
        let expected_t = asert_next_target(
            anchor_target,
            0,
            T0 as i64,
            parent.height,
            mtp as i64,
            pow_limit,
        );
        let good_nbits = encode_compact_target(expected_t).unwrap();
        // A clearly different canonical target (half the expected) is the wrong,
        // schedule-ignoring difficulty. It is rejected before PoW, so it needs no
        // grinding.
        let wrong_nbits = encode_compact_target(expected_t.shr(1)).unwrap();
        assert_ne!(good_nbits, wrong_nbits);

        // Correctly-adjusted header is accepted.
        let cand_ts = mtp + 500;
        let (_h, serialized, digest) = grind_valid_header(
            11,
            parent.hash,
            [0x22; 32],
            cand_ts,
            good_nbits,
            &pow_params,
            params.network_magic,
            pow_limit,
        );
        let ok = BlockValidationRequest {
            serialized_header: &serialized,
            parent,
            ancestor_timestamps: &ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: Some(digest),
            params: &params,
            pow_params: &pow_params,
        };
        assert!(matches!(
            validate_header(&ok),
            ValidationOutcome::Accepted(_)
        ));

        // The unadjusted (wrong) difficulty is rejected.
        let bad_header = CanonicalHeader {
            height: 11,
            prev_hash: parent.hash,
            merkle_root: [0x22; 32],
            timestamp: cand_ts,
            nbits: wrong_nbits,
            nonce: 0,
        };
        let bad_ser = bad_header.serialize();
        let bad = BlockValidationRequest {
            serialized_header: &bad_ser,
            parent,
            ancestor_timestamps: &ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &params,
            pow_params: &pow_params,
        };
        assert_eq!(
            validate_header(&bad),
            ValidationOutcome::Rejected(ConsensusError::WrongDifficulty {
                got: wrong_nbits,
                expected: good_nbits
            })
        );
    }

    // -- 13. genesis placeholder rejection ------------------------------------

    #[test]
    fn anchor_from_unset_genesis_is_rejected() {
        // The mainnet descriptor's timestamp is an unset launch blank: an anchor
        // cannot be derived, so a chain cannot be validated against it.
        let d = GenesisDescriptor::mainnet();
        assert_eq!(Anchor::from_genesis(&d), Err(GenesisError::TimestampUnset));
        // Once the timestamp is decided, the anchor derives cleanly.
        let mut d2 = GenesisDescriptor::mainnet();
        d2.timestamp = Placeholder::Set(T0);
        let anchor = Anchor::from_genesis(&d2).expect("timestamp set");
        assert_eq!(anchor.height, 0);
        assert_eq!(anchor.target, U256::pow2(243));
        assert_eq!(anchor.time, T0 as i64);
    }

    // -- wiring integrity: pipeline hash == genesis builder digest ------------

    #[test]
    fn pipeline_hash_agrees_with_genesis_builder() {
        // For mainnet magic and the genesis header, the pipeline's header hash is
        // byte-identical to the frozen genesis builder — a single construction,
        // no divergent second path. Uses mainnet params for an exact match.
        let built = build_launch_genesis(T0, 12345);
        let params = mainnet_pow_params();
        let via_pipeline = header_pow_hash(MAINNET_MAGIC, &built.serialized, &params);
        assert_eq!(via_pipeline, built.digest);
    }

    // -- height check (spec §17.1) --------------------------------------------

    #[test]
    fn wrong_height_is_rejected() {
        let fx = standard_fixture();
        let header = CanonicalHeader {
            height: 5, // parent.height (0) + 1 == 1, not 5
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: fx.nbits,
            nonce: 0,
        };
        let serialized = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::WrongHeight {
                got: 5,
                expected: 1
            })
        );
    }

    // -- empty ancestors -> typed error, not panic ----------------------------

    #[test]
    fn empty_ancestors_is_a_typed_error() {
        let fx = standard_fixture();
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: fx.nbits,
            nonce: 0,
        };
        let serialized = header.serialize();
        let empty: [u64; 0] = [];
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &empty,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::MissingAncestors)
        );
    }

    // -- validation order: earliest failure wins ------------------------------

    #[test]
    fn validation_order_reports_the_first_failure() {
        // A header that is simultaneously wrong-height AND wrong-prev-hash AND
        // has a bad nBits must report WrongHeight (the earliest §17 step).
        let fx = standard_fixture();
        let header = CanonicalHeader {
            height: 9,
            prev_hash: [0x99; 32],
            merkle_root: [0x22; 32],
            timestamp: T0 - 1,  // also too old
            nbits: 0x0300_FFFF, // also non-canonical
            nonce: 0,
        };
        let serialized = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::WrongHeight {
                got: 9,
                expected: 1
            })
        );
    }

    // ===================================================================
    // Phase 92A audit reinforcement
    // ===================================================================

    // -- Area 2: network magic defines identity; mainnet is reserved ----------

    #[test]
    fn network_magic_defines_identity_and_mainnet_is_reserved() {
        let anchor = Anchor {
            height: 0,
            target: U256::pow2(243),
            time: 0,
        };
        // `for_network` refuses the mainnet magic: mainnet may only be selected
        // via `mainnet()`, so it can never be entered with a caller-chosen limit.
        assert!(ConsensusParams::for_network(MAINNET_MAGIC, U256::pow2(243), anchor).is_none());
        // A deliberate non-mainnet magic is accepted.
        assert!(ConsensusParams::for_network(TEST_MAGIC, TEST_POW_LIMIT, anchor).is_some());
        // `mainnet()` hard-wires the frozen magic and POW_LIMIT.
        let mp = ConsensusParams::mainnet(anchor);
        assert_eq!(mp.network_magic(), 0x564C_544D);
        assert_eq!(mp.network_magic().to_le_bytes(), [0x4D, 0x54, 0x4C, 0x56]);
        assert_eq!(mp.pow_limit(), U256::pow2(243));

        // The magic separates block identity: identical header bytes hash to
        // different digests under different magics (hash separation).
        let header = CanonicalHeader {
            height: 1,
            prev_hash: [7u8; 32],
            merkle_root: [9u8; 32],
            timestamp: T0,
            nbits: GENESIS_NBITS,
            nonce: 3,
        };
        let s = header.serialize();
        let p = cheap_params();
        let d_main = header_pow_hash(MAINNET_MAGIC, &s, &p);
        let d_test = header_pow_hash(TEST_MAGIC, &s, &p);
        assert_ne!(d_main, d_test, "network magic must separate block identity");
    }

    #[test]
    fn cross_network_identity_mismatch_is_rejected() {
        // A header ground valid on the TEST network is validated on a *second*,
        // distinct network (same limit, different magic) while announcing its
        // TEST-network identity. The recomputed digest differs, so the announced
        // identity mismatches -> deterministic cross-network rejection.
        let fx = standard_fixture();
        let (_h, serialized, digest) = grind_valid_header(
            1,
            fx.parent.hash,
            [0x22; 32],
            fx.cand_ts,
            fx.nbits,
            &fx.pow_params,
            fx.params.network_magic(),
            fx.params.pow_limit(),
        );
        let other = ConsensusParams::for_network(
            0x4E_45_54_32, // "NET2"
            fx.params.pow_limit(),
            fx.params.anchor(),
        )
        .expect("not mainnet magic");
        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: Some(digest), // the TEST-network identity
            params: &other,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::BadHeaderHash)
        );
    }

    // -- Area 4: MTP window, ordering, and candidate exclusion ----------------

    /// Observe the MTP the pipeline computes, via the `mtp` in a `TimestampTooOld`
    /// rejection (candidate timestamp `cand_ts` is forced `<= MTP`).
    fn mtp_seen(ancestors: &[u64], cand_ts: u64) -> u64 {
        let fx = standard_fixture();
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: cand_ts,
            nbits: fx.nbits,
            nonce: 0,
        };
        let s = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &s,
            parent: fx.parent,
            ancestor_timestamps: ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        match validate_header(&req) {
            ValidationOutcome::Rejected(ConsensusError::TimestampTooOld { mtp, .. }) => mtp,
            other => panic!("expected TimestampTooOld, got {other:?}"),
        }
    }

    #[test]
    fn mtp_window_ordering_and_candidate_exclusion() {
        // (a) A <=11 window: intra-window ordering cannot change the result. Lower
        // median of the 5 values is T0+30.
        let win = [T0 + 50, T0 + 10, T0 + 30, T0 + 20, T0 + 40];
        assert_eq!(mtp_seen(&win, 0), T0 + 30);
        let permuted = [T0 + 20, T0 + 40, T0 + 10, T0 + 50, T0 + 30];
        assert_eq!(mtp_seen(&permuted, 0), T0 + 30, "ordering must not matter");

        // (b) Even-sized window selects the LOWER of the two central values.
        // Sorted [10,20,30,40]+T0, index (4-1)/2 = 1 -> T0+20.
        assert_eq!(mtp_seen(&[T0 + 10, T0 + 20, T0 + 30, T0 + 40], 0), T0 + 20);

        // (c) Oversized (>11): only the LAST 11 form the window. 13 elements; the
        // last 11 are T0+100..T0+200 step 10 -> lower median (index 5) = T0+150.
        let mut big = vec![T0 + 1, T0 + 2];
        for i in 0..11u64 {
            big.push(T0 + 100 + i * 10);
        }
        assert_eq!(big.len(), 13);
        assert_eq!(mtp_seen(&big, 0), T0 + 150);
        // Changing only the DROPPED leading elements does not change the result.
        let mut big2 = vec![T0 + 9000, T0 + 9001];
        for i in 0..11u64 {
            big2.push(T0 + 100 + i * 10);
        }
        assert_eq!(mtp_seen(&big2, 0), T0 + 150, "dropped elements are ignored");

        // (d) The candidate timestamp is never part of its own MTP: two different
        // candidate timestamps (both <= MTP) yield the identical computed MTP.
        assert_eq!(mtp_seen(&win, 0), mtp_seen(&win, 5));
    }

    // -- Area 5: genesis boundary — height 0 cannot be a child ----------------

    #[test]
    fn genesis_height_cannot_be_validated_as_child() {
        let fx = standard_fixture();
        for parent_h in [0u64, 1, 41, u64::MAX] {
            let parent = AcceptedParent {
                height: parent_h,
                hash: fx.parent.hash,
            };
            let header = CanonicalHeader {
                height: 0, // genesis height, never a child
                prev_hash: fx.parent.hash,
                merkle_root: [0x22; 32],
                timestamp: fx.cand_ts,
                nbits: fx.nbits,
                nonce: 0,
            };
            let s = header.serialize();
            let req = BlockValidationRequest {
                serialized_header: &s,
                parent,
                ancestor_timestamps: &fx.ancestors,
                parent_total_work: U256::ZERO,
                now: None,
                claimed_hash: None,
                params: &fx.params,
                pow_params: &fx.pow_params,
            };
            let out = validate_header(&req);
            assert!(
                matches!(
                    out,
                    ValidationOutcome::Rejected(ConsensusError::WrongHeight { got: 0, .. })
                ),
                "height 0 must be WrongHeight (parent_h={parent_h}), got {out:?}"
            );
            assert!(
                !matches!(out, ValidationOutcome::Accepted(_)),
                "genesis height must never be accepted as a child"
            );
        }
    }

    // -- Area 7: error precedence at the §17 boundaries -----------------------

    #[test]
    fn old_timestamp_precedes_bad_nbits() {
        // R1 (§17.3) is checked before nBits (§17.5): a too-old timestamp wins
        // over a non-canonical nBits.
        let fx = standard_fixture();
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: T0,      // == MTP -> too old (R1 is strict)
            nbits: 0x0300_FFFF, // also non-canonical
            nonce: 0,
        };
        let s = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &s,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::TimestampTooOld { got: T0, mtp: T0 })
        );
    }

    #[test]
    fn wrong_difficulty_precedes_insufficient_pow() {
        // Difficulty (§17.6) is checked before PoW (§17.8): a canonical-but-wrong
        // nBits is reported as WrongDifficulty and the PoW is never evaluated
        // (the nonce here is irrelevant).
        let fx = standard_fixture();
        let wrong = GENESIS_NBITS; // canonical, <= 2^255, but != expected
        assert_ne!(wrong, fx.nbits);
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: fx.cand_ts,
            nbits: wrong,
            nonce: 0xDEAD_BEEF, // whatever; PoW is not reached
        };
        let s = header.serialize();
        let req = BlockValidationRequest {
            serialized_header: &s,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        assert_eq!(
            validate_header(&req),
            ValidationOutcome::Rejected(ConsensusError::WrongDifficulty {
                got: wrong,
                expected: fx.nbits
            })
        );
    }

    #[test]
    fn future_timestamp_precedes_later_invalid_fields_and_never_accepts() {
        // R2 (§17.4) short-circuits to Deferred before nBits/PoW: a future
        // timestamp defers even when nBits is also invalid, and the result is
        // never Accepted.
        let fx = standard_fixture();
        let future = T0 + 10_000;
        let header = CanonicalHeader {
            height: 1,
            prev_hash: fx.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: future,
            nbits: 0x0300_FFFF, // also non-canonical; must NOT be reached
            nonce: 0,
        };
        let s = header.serialize();
        let now = T0 + 100; // future > now + 1800
        let req = BlockValidationRequest {
            serialized_header: &s,
            parent: fx.parent,
            ancestor_timestamps: &fx.ancestors,
            parent_total_work: U256::ZERO,
            now: Some(now),
            claimed_hash: None,
            params: &fx.params,
            pow_params: &fx.pow_params,
        };
        let out = validate_header(&req);
        assert_eq!(
            out,
            ValidationOutcome::Deferred(DeferReason::TooFarInFuture {
                got: future,
                limit: now + MAX_FUTURE_DRIFT_SECS
            }),
            "R2 defers before the nBits check"
        );
        assert!(
            !matches!(out, ValidationOutcome::Accepted(_)),
            "a deferred header is never accepted"
        );
    }
}
