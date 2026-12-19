//! Phase 92 — independent reference for the canonical header-validation pipeline
//! (`Veltris-Consensus-Spec-v1.1` §17).
//!
//! This verifier re-derives the accept / reject / defer verdict **independently**
//! of [`veltris::block_validation::validate_header`]:
//!
//! * The header is parsed by hand from the byte string (manual little-endian
//!   reads), not via the production deserializer.
//! * Median time past, compact-target decode/encode, and the ASERT retarget are
//!   recomputed on **big-endian base-256 byte arrays** (a different
//!   representation from production's `u64` limbs), the same independent style
//!   used by `tests/asert_reference.rs`. The spec-pinned scalar exponent
//!   derivation and `poly` are transcribed from the spec text.
//! * `be256(H) <= target` is decided by a byte-wise array compare.
//!
//! # Scope of independence (read this)
//!
//! This reference is independent for **serialization parsing, MTP, compact-target
//! decode/encode, ASERT, big-endian comparison, and the §17 acceptance
//! ordering** — each is re-implemented here from the spec text on a different
//! representation.
//!
//! It is **NOT** an independent VeltrisHash implementation: to obtain the block
//! digest it calls the production primitive
//! ([`veltris::block_validation::header_pow_hash`] /
//! [`veltris::veltrishash::veltris_hash_from_seed`]). Re-implementing the
//! memory-hard hash is out of scope for a validation-*wiring* reference. So this
//! verifier is an independent check of the **validation logic**, not a
//! cryptographically independent verifier — do not describe it as the latter.
//! Every *decision* is made by this file's own code, and it never calls
//! `validate_header` to compute an expected verdict.
//!
//! Most scenarios use reduced VeltrisHash parameters for speed;
//! `valid_header_with_mainnet_params_agrees` uses the frozen mainnet parameters.

use std::cmp::Ordering::{self, Greater, Less};
use veltris::block_validation::{
    AcceptedParent, Anchor, BlockValidationRequest, ConsensusParams, ValidationOutcome,
    header_pow_hash, validate_header,
};
use veltris::header::{CanonicalHeader, HEADER_LEN};
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

// ---------------------------------------------------------------------------
// Independent big-endian base-256 wide integer (72 bytes > 2^505)
// ---------------------------------------------------------------------------

const W: usize = 72;
type Big = [u8; W];

fn zero() -> Big {
    [0u8; W]
}

/// Embed a 32-byte big-endian value at the low end.
fn from_be32(v: &[u8; 32]) -> Big {
    let mut out = zero();
    out[W - 32..].copy_from_slice(v);
    out
}

/// Narrow to 32 big-endian bytes; the caller has established the value fits.
fn to_be32(a: &Big) -> [u8; 32] {
    assert!(
        a[..W - 32].iter().all(|&b| b == 0),
        "value exceeds 256 bits"
    );
    let mut out = [0u8; 32];
    out.copy_from_slice(&a[W - 32..]);
    out
}

fn mul_small(a: &Big, m: u64) -> Big {
    let mut out = zero();
    let mut carry = 0u64;
    for i in (0..W).rev() {
        let prod = a[i] as u64 * m + carry;
        out[i] = (prod & 0xFF) as u8;
        carry = prod >> 8;
    }
    out
}

/// Logical left shift by `n` bits (multiply); bits past the top are dropped.
fn shl_bits(a: &Big, n: u32) -> Big {
    let byte_shift = (n / 8) as usize;
    let bit = n % 8;
    let mut t = zero();
    for i in 0..W {
        if i + byte_shift < W {
            t[i] = a[i + byte_shift];
        }
    }
    if bit == 0 {
        return t;
    }
    let mut out = zero();
    for i in 0..W {
        let hi = (t[i] as u32) << bit;
        let lo = if i + 1 < W {
            (t[i + 1] as u32) >> (8 - bit)
        } else {
            0
        };
        out[i] = ((hi | lo) & 0xFF) as u8;
    }
    out
}

/// Logical right shift by `n` bits (divide).
fn shr_bits(a: &Big, n: u32) -> Big {
    let byte_shift = (n / 8) as usize;
    let bit = n % 8;
    let mut t = zero();
    for i in 0..W {
        if i >= byte_shift {
            t[i] = a[i - byte_shift];
        }
    }
    if bit == 0 {
        return t;
    }
    let mut out = zero();
    for i in 0..W {
        let lo = (t[i] as u32) >> bit;
        let hi = if i >= 1 {
            (t[i - 1] as u32) << (8 - bit)
        } else {
            0
        };
        out[i] = ((hi | lo) & 0xFF) as u8;
    }
    out
}

fn cmp72(a: &Big, b: &Big) -> Ordering {
    a.cmp(b)
}

/// 2^16 as 32 big-endian bytes (MIN_TARGET).
fn min_target_be() -> [u8; 32] {
    let mut a = [0u8; 32];
    a[29] = 0x01; // bit 16
    a
}

/// Numeric compare of two 32-byte big-endian values.
fn be_cmp(a: &[u8; 32], b: &[u8; 32]) -> Ordering {
    a.cmp(b)
}

// ---------------------------------------------------------------------------
// Independent primitives
// ---------------------------------------------------------------------------

/// Independent median time past (spec §3): last min(len, 11), sorted, lower
/// median.
fn mtp_ref(anc: &[u64]) -> u64 {
    let start = anc.len().saturating_sub(11);
    let mut w: Vec<u64> = anc[start..].to_vec();
    w.sort_unstable();
    w[(w.len() - 1) / 2]
}

/// Independent `poly` (spec §10/§12), transcribed constants, `u128`.
fn poly_ref(f: u64) -> u128 {
    let f = f as u128;
    let s = 195_766_423_245_049u128 * f
        + 971_821_376u128 * f * f
        + 5_127u128 * f * f * f
        + (1u128 << 47);
    s >> 48
}

/// Independent compact-target decode + bounds (spec §6/§14). Returns the 32-byte
/// big-endian target or a rejection category.
fn decode_ref(nbits: u32, pow_limit: &[u8; 32]) -> Result<[u8; 32], &'static str> {
    let e = nbits >> 24;
    let m = nbits & 0x00FF_FFFF;
    if !(m >= (1 << 16) && m < (1 << 24)) {
        return Err("compact"); // non-canonical mantissa
    }
    if e < 3 {
        return Err("compact"); // invalid exponent
    }
    let shift = 8 * (e - 3);
    if shift >= 512 {
        return Err("compact"); // definitely overflows 256 bits (m != 0)
    }
    let mut big = zero();
    big[W - 1] = (m & 0xFF) as u8;
    big[W - 2] = ((m >> 8) & 0xFF) as u8;
    big[W - 3] = ((m >> 16) & 0xFF) as u8;
    let shifted = shl_bits(&big, shift);
    if shifted[..W - 32].iter().any(|&b| b != 0) {
        return Err("compact"); // overflow past 256 bits
    }
    let mut target = [0u8; 32];
    target.copy_from_slice(&shifted[W - 32..]);
    if be_cmp(&target, &min_target_be()) == Less {
        return Err("compact"); // below minimum
    }
    if be_cmp(&target, pow_limit) == Greater {
        return Err("compact"); // above POW_LIMIT
    }
    Ok(target)
}

/// Independent compact-target encode (spec §5). `None` iff below MIN_TARGET.
fn encode_ref(target: &[u8; 32]) -> Option<u32> {
    if be_cmp(target, &min_target_be()) == Less {
        return None;
    }
    let big = from_be32(target);
    let mut e = 3u32;
    loop {
        let shift = 8 * (e - 3);
        let s = shr_bits(&big, shift);
        if s[..W - 3].iter().all(|&b| b == 0) {
            let m = ((s[W - 3] as u32) << 16) | ((s[W - 2] as u32) << 8) | (s[W - 1] as u32);
            if m >= (1 << 16) {
                return Some((e << 24) | m);
            }
        }
        e += 1;
        if e > 255 {
            return None;
        }
    }
}

/// Independent ASERT (spec §10), base-256 wide path. Returns the 32-byte
/// big-endian target.
#[allow(clippy::too_many_arguments)]
fn asert_ref(
    anchor_be: &[u8; 32],
    ah: u64,
    at: i64,
    ph: u64,
    pt: i64,
    pow_be: &[u8; 32],
) -> [u8; 32] {
    let dt = pt as i128 - at as i128;
    let dh = ph as i128 - ah as i128;
    let ideal = 150i128 * (dh + 1); // TARGET_SPACING = 150 (spec §10)
    let exp_num = (dt - ideal) * 65536;
    let exponent = exp_num / 3600; // HALF_LIFE = 3600, trunc toward zero (§11.1)
    let frac = (exponent & 0xFFFF) as u64;
    let shifts = (exponent - frac as i128) >> 16; // arithmetic (§11.2)

    if shifts > 232 {
        return *pow_be;
    }
    if shifts < -232 {
        return min_target_be();
    }
    let factor = 65536u64 + poly_ref(frac) as u64;
    let p = mul_small(&from_be32(anchor_be), factor);
    let q = if shifts >= 0 {
        shl_bits(&p, shifts as u32)
    } else {
        shr_bits(&p, (-shifts) as u32)
    };
    let next = shr_bits(&q, 16);

    let min_b = from_be32(&min_target_be());
    let pow_b = from_be32(pow_be);
    if cmp72(&next, &min_b) == Less {
        min_target_be()
    } else if cmp72(&next, &pow_b) == Greater {
        *pow_be
    } else {
        to_be32(&next)
    }
}

// ---------------------------------------------------------------------------
// Independent full-pipeline verdict
// ---------------------------------------------------------------------------

/// A comparable verdict category (accept carries identity + target).
#[derive(PartialEq, Eq, Debug)]
enum Cat {
    Accept([u8; 32], [u8; 32]),
    Defer,
    Reject(&'static str),
}

#[allow(clippy::too_many_arguments)]
fn validate_ref(
    bytes: &[u8],
    parent_height: u64,
    parent_hash: &[u8; 32],
    ancestors: &[u64],
    now: Option<u64>,
    claimed: Option<[u8; 32]>,
    anchor_be: &[u8; 32],
    anchor_h: u64,
    anchor_t: i64,
    pow_be: &[u8; 32],
    magic: u32,
    pow_params: &VeltrisHashParams,
) -> Cat {
    // Step 1–2: length + manual little-endian field parse.
    if bytes.len() != HEADER_LEN {
        return Cat::Reject("malformed");
    }
    let rd_u64 = |o: usize| -> u64 {
        let mut v = 0u64;
        for k in 0..8 {
            v |= (bytes[o + k] as u64) << (8 * k);
        }
        v
    };
    let rd_u32 = |o: usize| -> u32 {
        let mut v = 0u32;
        for k in 0..4 {
            v |= (bytes[o + k] as u32) << (8 * k);
        }
        v
    };
    let height = rd_u64(0);
    let mut prev_hash = [0u8; 32];
    prev_hash.copy_from_slice(&bytes[8..40]);
    let timestamp = rd_u64(72);
    let nbits = rd_u32(80);

    // §17.1 height.
    let expected_height = parent_height.saturating_add(1);
    if height != expected_height {
        return Cat::Reject("height");
    }
    // §17.2 linkage.
    if &prev_hash != parent_hash {
        return Cat::Reject("prev");
    }
    // §17.3–17.4 timestamp.
    if ancestors.is_empty() {
        return Cat::Reject("ancestors");
    }
    let mtp = mtp_ref(ancestors);
    if timestamp <= mtp {
        return Cat::Reject("too_old");
    }
    if let Some(n) = now {
        if timestamp > n.saturating_add(1800) {
            return Cat::Defer;
        }
    }
    // §17.5 decode + bounds.
    let target = match decode_ref(nbits, pow_be) {
        Ok(t) => t,
        Err(c) => return Cat::Reject(c),
    };
    // §17.6 expected difficulty.
    let expected_t = asert_ref(
        anchor_be,
        anchor_h,
        anchor_t,
        parent_height,
        mtp as i64,
        pow_be,
    );
    let expected_nbits = match encode_ref(&expected_t) {
        Some(n) => n,
        None => return Cat::Reject("unencodable"),
    };
    if nbits != expected_nbits {
        return Cat::Reject("difficulty");
    }
    // §17.7 header hash (independent preimage; production hash primitive).
    let mut header_arr = [0u8; HEADER_LEN];
    header_arr.copy_from_slice(bytes);
    let mut preimage = [0u8; 4 + HEADER_LEN];
    preimage[0..4].copy_from_slice(&magic.to_le_bytes());
    preimage[4..].copy_from_slice(&header_arr);
    let seed = *blake3::hash(&preimage).as_bytes();
    let digest = veltris::veltrishash::veltris_hash_from_seed(&seed, pow_params);
    if let Some(c) = claimed {
        if digest != c {
            return Cat::Reject("bad_hash");
        }
    }
    // §17.8 PoW: be256(H) <= target.
    if be_cmp(&digest, &target) == Greater {
        return Cat::Reject("insufficient_pow");
    }
    Cat::Accept(digest, target)
}

// ---------------------------------------------------------------------------
// Map production outcome to the comparable category
// ---------------------------------------------------------------------------

fn prod_cat(o: &ValidationOutcome) -> Cat {
    use veltris::block_validation::ConsensusError as E;
    match o {
        ValidationOutcome::Accepted(a) => Cat::Accept(a.hash, a.target.to_be_bytes()),
        ValidationOutcome::Deferred(_) => Cat::Defer,
        ValidationOutcome::Rejected(e) => Cat::Reject(match e {
            E::MalformedHeader(_) => "malformed",
            E::WrongHeight { .. } => "height",
            E::WrongPrevHash => "prev",
            E::MissingAncestors => "ancestors",
            E::TimestampTooOld { .. } => "too_old",
            E::CompactTarget(_) => "compact",
            E::WrongDifficulty { .. } => "difficulty",
            E::Unencodable => "unencodable",
            E::BadHeaderHash => "bad_hash",
            E::InsufficientPow => "insufficient_pow",
            E::WorkOutOfDomain(_) => "work",
        }),
    }
}

// ---------------------------------------------------------------------------
// Shared scenario scaffolding
// ---------------------------------------------------------------------------

fn cheap() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

const T0: u64 = 1_700_000_000;
/// A deliberately non-mainnet test magic ("TEST"); mainnet magic is reserved for
/// [`ConsensusParams::mainnet`].
const REF_MAGIC: u32 = 0x5445_5354;

/// A standard scenario: anchor at height 0 / 2^255 / T0, pow_limit 2^255, parent
/// = the anchor (height 0), single ancestor T0, on a non-mainnet test network.
struct Scn {
    params: ConsensusParams,
    parent: AcceptedParent,
    ancestors: Vec<u64>,
    pow_params: VeltrisHashParams,
    anchor_be: [u8; 32],
    pow_be: [u8; 32],
    expected_nbits: u32,
    mtp: u64,
}

fn standard_scn() -> Scn {
    let pow_params = cheap();
    let pow_limit = U256::pow2(255);
    let anchor_target = U256::pow2(255);
    let anchor = Anchor {
        height: 0,
        target: anchor_target,
        time: T0 as i64,
    };
    let params = ConsensusParams::for_network(REF_MAGIC, pow_limit, anchor)
        .expect("REF_MAGIC is not the mainnet magic");
    let parent = AcceptedParent {
        height: 0,
        hash: [0x11u8; 32],
    };
    let ancestors = vec![T0];
    let mtp = T0;
    let anchor_be = anchor_target.to_be_bytes();
    let pow_be = pow_limit.to_be_bytes();
    let expected_t = asert_ref(&anchor_be, 0, T0 as i64, 0, mtp as i64, &pow_be);
    let expected_nbits = encode_ref(&expected_t).unwrap();
    Scn {
        params,
        parent,
        ancestors,
        pow_params,
        anchor_be,
        pow_be,
        expected_nbits,
        mtp,
    }
}

/// Grind a nonce until PoW is satisfied, using the independent byte compare.
fn grind(
    height: u64,
    prev_hash: [u8; 32],
    merkle_root: [u8; 32],
    timestamp: u64,
    nbits: u32,
    scn: &Scn,
) -> ([u8; HEADER_LEN], [u8; 32]) {
    let target = decode_ref(nbits, &scn.pow_be).expect("nbits decodes");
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
        let digest = header_pow_hash(scn.params.network_magic(), &serialized, &scn.pow_params);
        if be_cmp(&digest, &target) != Greater {
            return (serialized, digest);
        }
    }
    panic!("no valid nonce found within bound");
}

/// Run both validators on the same inputs and assert they agree.
#[allow(clippy::too_many_arguments)]
fn assert_agree(serialized: &[u8], scn: &Scn, now: Option<u64>, claimed: Option<[u8; 32]>) {
    let req = BlockValidationRequest {
        serialized_header: serialized,
        parent: scn.parent,
        ancestor_timestamps: &scn.ancestors,
        parent_total_work: U256::ZERO,
        now,
        claimed_hash: claimed,
        params: &scn.params,
        pow_params: &scn.pow_params,
    };
    let prod = prod_cat(&validate_header(&req));
    let refv = validate_ref(
        serialized,
        scn.parent.height,
        &scn.parent.hash,
        &scn.ancestors,
        now,
        claimed,
        &scn.anchor_be,
        scn.params.anchor().height,
        scn.params.anchor().time,
        &scn.pow_be,
        scn.params.network_magic(),
        &scn.pow_params,
    );
    assert_eq!(prod, refv, "production vs reference verdict mismatch");
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

#[test]
fn valid_header_agrees() {
    let scn = standard_scn();
    let (serialized, digest) = grind(
        1,
        scn.parent.hash,
        [0x22; 32],
        T0 + 300,
        scn.expected_nbits,
        &scn,
    );
    assert_agree(&serialized, &scn, Some(T0 + 400), Some(digest));
    // And that it is genuinely an accept with the right identity.
    match validate_ref(
        &serialized,
        scn.parent.height,
        &scn.parent.hash,
        &scn.ancestors,
        None,
        None,
        &scn.anchor_be,
        0,
        scn.params.anchor().time,
        &scn.pow_be,
        scn.params.network_magic(),
        &scn.pow_params,
    ) {
        Cat::Accept(h, _) => assert_eq!(h, digest),
        other => panic!("expected accept, got {other:?}"),
    }
}

#[test]
fn too_old_agrees() {
    let scn = standard_scn();
    // Timestamp == MTP fails R1; grind so PoW would otherwise pass.
    let (serialized, _d) = grind(
        1,
        scn.parent.hash,
        [0x22; 32],
        scn.mtp,
        scn.expected_nbits,
        &scn,
    );
    assert_agree(&serialized, &scn, None, None);
}

#[test]
fn wrong_prev_agrees() {
    let scn = standard_scn();
    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x99; 32],
        merkle_root: [0x22; 32],
        timestamp: T0 + 300,
        nbits: scn.expected_nbits,
        nonce: 0,
    };
    assert_agree(&header.serialize(), &scn, None, None);
}

#[test]
fn wrong_height_agrees() {
    let scn = standard_scn();
    let header = CanonicalHeader {
        height: 7,
        prev_hash: scn.parent.hash,
        merkle_root: [0x22; 32],
        timestamp: T0 + 300,
        nbits: scn.expected_nbits,
        nonce: 0,
    };
    assert_agree(&header.serialize(), &scn, None, None);
}

#[test]
fn non_canonical_nbits_agrees() {
    let scn = standard_scn();
    let header = CanonicalHeader {
        height: 1,
        prev_hash: scn.parent.hash,
        merkle_root: [0x22; 32],
        timestamp: T0 + 300,
        nbits: 0x0300_FFFF,
        nonce: 0,
    };
    assert_agree(&header.serialize(), &scn, None, None);
}

#[test]
fn wrong_difficulty_agrees() {
    let scn = standard_scn();
    // Genesis nBits (2^243) is canonical and <= 2^255, but != expected.
    let header = CanonicalHeader {
        height: 1,
        prev_hash: scn.parent.hash,
        merkle_root: [0x22; 32],
        timestamp: T0 + 300,
        nbits: 0x1F08_0000,
        nonce: 0,
    };
    assert_agree(&header.serialize(), &scn, None, None);
}

#[test]
fn insufficient_pow_agrees() {
    let scn = standard_scn();
    let target = decode_ref(scn.expected_nbits, &scn.pow_be).unwrap();
    // Find a nonce that misses the target.
    let mut serialized = [0u8; HEADER_LEN];
    let mut found = false;
    for nonce in 0u64..2000 {
        let header = CanonicalHeader {
            height: 1,
            prev_hash: scn.parent.hash,
            merkle_root: [0x22; 32],
            timestamp: T0 + 300,
            nbits: scn.expected_nbits,
            nonce,
        };
        let s = header.serialize();
        let digest = header_pow_hash(scn.params.network_magic(), &s, &scn.pow_params);
        if be_cmp(&digest, &target) == Greater {
            serialized = s;
            found = true;
            break;
        }
    }
    assert!(found);
    assert_agree(&serialized, &scn, None, None);
}

#[test]
fn future_timestamp_agrees() {
    let scn = standard_scn();
    let future = T0 + 10_000;
    let (serialized, digest) = grind(
        1,
        scn.parent.hash,
        [0x22; 32],
        future,
        scn.expected_nbits,
        &scn,
    );
    // now + 1800 < future -> both defer.
    assert_agree(&serialized, &scn, Some(T0 + 100), Some(digest));
}

#[test]
fn malformed_length_agrees() {
    let scn = standard_scn();
    let short = [0u8; HEADER_LEN - 1];
    assert_agree(&short, &scn, None, None);
}

#[test]
fn deterministic_random_sweep_agrees() {
    // Broad structured/random sweep. Most headers reject before PoW (usually at
    // difficulty or compact), so production and the independent reference must
    // agree on the category across many anchors, schedules, and nBits without
    // needing to grind PoW each time.
    let pow_params = cheap();
    let mut state = 0xC0FF_EE12_3456_789Au64;
    let mut next = || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        state
    };
    let mut checked = 0u64;
    for _ in 0..4000 {
        let pow_bits = 240 + (next() % 16) as u32; // [2^240, 2^255]
        let pow_limit = U256::pow2(pow_bits);
        let anchor_bits = 16 + (next() % (pow_bits as u64 - 16 + 1)) as u32;
        let anchor_target = U256::pow2(anchor_bits);
        let anchor = Anchor {
            height: 0,
            target: anchor_target,
            time: T0 as i64,
        };
        let params = ConsensusParams::for_network(REF_MAGIC, pow_limit, anchor)
            .expect("REF_MAGIC is not the mainnet magic");
        let parent_height = next() % 50;
        let parent = AcceptedParent {
            height: parent_height,
            hash: [(next() % 256) as u8; 32],
        };
        // A small ancestor window with varied timestamps.
        let base = T0 + (next() % 1_000_000);
        let ancestors: Vec<u64> = (0..(1 + next() % 12))
            .map(|i| base + i * (1 + next() % 500))
            .collect();
        let height = parent_height + 1;
        let timestamp = base + (next() % 4000);
        let nbits = (next() >> 8) as u32; // arbitrary, often non-canonical
        let nonce = next();
        let header = CanonicalHeader {
            height,
            prev_hash: parent.hash,
            merkle_root: [(next() % 256) as u8; 32],
            timestamp,
            nbits,
            nonce,
        };
        let serialized = header.serialize();
        let anchor_be = anchor_target.to_be_bytes();
        let pow_be = pow_limit.to_be_bytes();

        let req = BlockValidationRequest {
            serialized_header: &serialized,
            parent,
            ancestor_timestamps: &ancestors,
            parent_total_work: U256::ZERO,
            now: None,
            claimed_hash: None,
            params: &params,
            pow_params: &pow_params,
        };
        let prod = prod_cat(&validate_header(&req));
        let refv = validate_ref(
            &serialized,
            parent.height,
            &parent.hash,
            &ancestors,
            None,
            None,
            &anchor_be,
            0,
            T0 as i64,
            &pow_be,
            REF_MAGIC,
            &pow_params,
        );
        assert_eq!(
            prod, refv,
            "mismatch on random header (nbits={nbits:#010x})"
        );
        checked += 1;
    }
    assert_eq!(checked, 4000);
}

#[test]
fn valid_header_with_mainnet_params_agrees() {
    // The frozen mainnet VeltrisHash parameters (16 MiB scratchpad, 2^19
    // iterations). Slower per hash, but with a 2^255 target ~half of nonces pass,
    // so a valid header is found within a couple of tries. Proves production and
    // the independent reference agree under the production hash parameters.
    let pow_params = VeltrisHashParams::recommended();
    let pow_limit = U256::pow2(255);
    let anchor_target = U256::pow2(255);
    let anchor = Anchor {
        height: 0,
        target: anchor_target,
        time: T0 as i64,
    };
    let params = ConsensusParams::for_network(REF_MAGIC, pow_limit, anchor)
        .expect("REF_MAGIC is not the mainnet magic");
    let parent = AcceptedParent {
        height: 0,
        hash: [0x11u8; 32],
    };
    let ancestors = vec![T0];
    let anchor_be = anchor_target.to_be_bytes();
    let pow_be = pow_limit.to_be_bytes();
    let expected_t = asert_ref(&anchor_be, 0, T0 as i64, 0, T0 as i64, &pow_be);
    let nbits = encode_ref(&expected_t).unwrap();
    let target = decode_ref(nbits, &pow_be).unwrap();

    // Grind a valid header under mainnet params (bounded; ~2 tries expected).
    let mut serialized = [0u8; HEADER_LEN];
    let mut digest = [0u8; 32];
    let mut found = false;
    for nonce in 0u64..64 {
        let header = CanonicalHeader {
            height: 1,
            prev_hash: parent.hash,
            merkle_root: [0x22; 32],
            timestamp: T0 + 300,
            nbits,
            nonce,
        };
        let s = header.serialize();
        let d = header_pow_hash(params.network_magic(), &s, &pow_params);
        if be_cmp(&d, &target) != Greater {
            serialized = s;
            digest = d;
            found = true;
            break;
        }
    }
    assert!(found, "no valid nonce under mainnet params within bound");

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
    let prod = prod_cat(&validate_header(&req));
    let refv = validate_ref(
        &serialized,
        parent.height,
        &parent.hash,
        &ancestors,
        None,
        Some(digest),
        &anchor_be,
        0,
        T0 as i64,
        &pow_be,
        params.network_magic(),
        &pow_params,
    );
    assert_eq!(prod, refv, "mainnet-params verdict mismatch");
    assert_eq!(prod, Cat::Accept(digest, target), "must be an accept");
}
