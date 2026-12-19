//! VeltrisHash v1 — reference implementation (NON-CONSENSUS).
//!
//! This module implements the memory-hard proof-of-work described in
//! `docs/VeltrisHash-v1.md` (rev. 2). It is a **standalone reference and
//! validation** implementation only: it is **not** wired into mining,
//! consensus, block validation, difficulty, the chain, RPC, or P2P. The live
//! proof of work is still SHA-256 (`Block::compute_hash`); nothing here
//! changes that. Integrating VeltrisHash into consensus is a later, separate
//! phase.
//!
//! Pipeline (per the spec):
//!   1. `per_block_key = BLAKE3(magic_LE ‖ height_LE ‖ prev_hash ‖ merkle_root)`
//!   2. `seed          = BLAKE3(per_block_key ‖ timestamp_LE ‖ nonce_LE)`
//!   3. scratchpad (8/16/32 MiB) filled by a BLAKE3 XOF keyed by the seed
//!   4. a 512-bit accumulator seeded by a BLAKE3 XOF keyed by the seed
//!   5. `ITERATIONS` rounds of: pick a data-dependent address from the
//!      accumulator, read a 64-byte block, mix it in with **one AES round +
//!      integer ALU ops**, and write a transformed value back (read-modify-
//!      write). The address chains on every prior read/write.
//!   6. finalize with `BLAKE3(acc ‖ BLAKE3(full scratchpad))`.
//!
//! Everything on the hash path is **integer-only** and deterministic; there
//! is no floating-point anywhere (the benchmark reporting in [`BenchReport`]
//! uses `f64`, but that is not part of the hash).

use std::time::{Duration, Instant};

/// One cache line: the width of each scratchpad read/write.
pub const ACCESS_BYTES: usize = 64;

/// Words (u64) per scratchpad access block.
const WORDS_PER_BLOCK: usize = ACCESS_BYTES / 8;

/// Minimum conforming scratchpad size (8 MiB).
pub const MIN_SCRATCHPAD_BYTES: usize = 8 * 1024 * 1024;

/// Recommended (mainnet) scratchpad size (16 MiB).
pub const DEFAULT_SCRATCHPAD_BYTES: usize = 16 * 1024 * 1024;

/// High-security reserve scratchpad size (32 MiB).
pub const HIGH_SCRATCHPAD_BYTES: usize = 32 * 1024 * 1024;

/// Default iteration count (2^19).
pub const DEFAULT_ITERATIONS: u32 = 1 << 19;

/// Reduced iteration tier for fast CI (2^10).
pub const CI_ITERATIONS: u32 = 1 << 10;

/// Iteration index at which the accumulator checkpoint is captured.
const CHECKPOINT_ITER: u32 = 1024;

// Domain-separation tags for the seed-keyed BLAKE3 expansions.
const PAD_DOMAIN: &[u8] = b"veltrishash-v1-pad";
const ACC_DOMAIN: &[u8] = b"veltrishash-v1-acc";
const FINAL_DOMAIN: &[u8] = b"veltrishash-v1-final";

/// The header fields VeltrisHash commits to. All integers are serialized
/// little-endian, fixed-width, in this order (see the spec's §4.5/§8).
#[derive(Debug, Clone)]
pub struct VeltrisHashInput {
    /// Per-network magic (u32), for domain separation across networks.
    pub network_magic: u32,
    /// Block height.
    pub height: u64,
    /// Previous block hash (32 bytes).
    pub prev_hash: [u8; 32],
    /// Transactions' Merkle root (32 bytes).
    pub merkle_root: [u8; 32],
    /// Block timestamp (unix seconds).
    pub timestamp: u64,
    /// Proof-of-work nonce.
    pub nonce: u64,
}

/// Tunable parameters. Deployments pick a `scratchpad_bytes` from the
/// spec's 8/16/32 MiB options; `iterations` is the dependency-chain length.
#[derive(Debug, Clone, Copy)]
pub struct VeltrisHashParams {
    pub scratchpad_bytes: usize,
    pub iterations: u32,
}

impl VeltrisHashParams {
    pub const fn new(scratchpad_bytes: usize, iterations: u32) -> Self {
        VeltrisHashParams {
            scratchpad_bytes,
            iterations,
        }
    }

    /// Recommended mainnet parameters: 16 MiB, 2^19 iterations.
    pub const fn recommended() -> Self {
        Self::new(DEFAULT_SCRATCHPAD_BYTES, DEFAULT_ITERATIONS)
    }

    /// Minimum conforming parameters: 8 MiB, 2^19 iterations.
    pub const fn minimum() -> Self {
        Self::new(MIN_SCRATCHPAD_BYTES, DEFAULT_ITERATIONS)
    }

    /// High-security reserve parameters: 32 MiB, 2^19 iterations.
    pub const fn high_security() -> Self {
        Self::new(HIGH_SCRATCHPAD_BYTES, DEFAULT_ITERATIONS)
    }
}

/// Per-stage outputs, used by the mandatory test vectors (spec §8.2) so a
/// mismatch localizes to a single stage.
#[derive(Debug, Clone)]
pub struct Stages {
    pub per_block_key: [u8; 32],
    pub seed: [u8; 32],
    pub pad_init_head: [u8; 64],
    pub pad_init_tail: [u8; 64],
    /// Accumulator after `min(1024, iterations)` rounds.
    pub acc_checkpoint: [u8; 64],
    pub acc_final: [u8; 64],
    pub pad_digest: [u8; 32],
    pub digest: [u8; 32],
}

/// Compute VeltrisHash v1 for `input` under `params`. Deterministic and
/// integer-only. Returns the 32-byte proof-of-work digest.
pub fn veltris_hash(input: &VeltrisHashInput, params: &VeltrisHashParams) -> [u8; 32] {
    hash_with_stages(input, params).digest
}

/// Like [`veltris_hash`] but also returns every intermediate stage. Uses the
/// fastest available AES backend; output is identical to the software path.
pub fn hash_with_stages(input: &VeltrisHashInput, params: &VeltrisHashParams) -> Stages {
    hash_with_stages_impl(input, params, aesni_enabled())
}

/// Core hasher, parameterized by AES backend so both paths (and the frozen
/// vectors) can be tested for bit-identical output. `use_aesni` must only be
/// `true` when [`aesni_enabled`] confirmed the CPU feature.
fn hash_with_stages_impl(
    input: &VeltrisHashInput,
    params: &VeltrisHashParams,
    use_aesni: bool,
) -> Stages {
    // 1. per-block key and seed (little-endian, fixed field order). Fixed-size
    //    stack buffers — same bytes as before, but no per-hash heap allocation.
    let mut key_buf = [0u8; 4 + 8 + 32 + 32];
    key_buf[0..4].copy_from_slice(&input.network_magic.to_le_bytes());
    key_buf[4..12].copy_from_slice(&input.height.to_le_bytes());
    key_buf[12..44].copy_from_slice(&input.prev_hash);
    key_buf[44..76].copy_from_slice(&input.merkle_root);
    let per_block_key = *blake3::hash(&key_buf).as_bytes();

    let mut seed_buf = [0u8; 32 + 8 + 8];
    seed_buf[0..32].copy_from_slice(&per_block_key);
    seed_buf[32..40].copy_from_slice(&input.timestamp.to_le_bytes());
    seed_buf[40..48].copy_from_slice(&input.nonce.to_le_bytes());
    let seed = *blake3::hash(&seed_buf).as_bytes();

    // Steps 2–5 are the seed-driven memory-hard core, shared with the
    // header-only seed derivation used by genesis (see `core_from_seed`).
    let mut stages = core_from_seed(&seed, params, use_aesni);
    stages.per_block_key = per_block_key;
    stages.seed = seed;
    stages
}

/// VeltrisHash from a precomputed 32-byte seed. The `Veltris-Consensus-Spec`
/// genesis header-only preimage supplies `seed = BLAKE3(network_magic ‖ header)`
/// (see `docs/consensus/Genesis-Definition-v1.md` §7); this runs the identical
/// memory-hard core over that seed. The core (scratchpad → RMW → finalize) is
/// byte-for-byte the same one [`veltris_hash`] uses; only the seed derivation
/// differs.
pub fn veltris_hash_from_seed(seed: &[u8; 32], params: &VeltrisHashParams) -> [u8; 32] {
    core_from_seed(seed, params, aesni_enabled()).digest
}

/// The seed-driven memory-hard core: scratchpad fill, 512-bit accumulator,
/// dependency-chained read-modify-write loop, and finalize (spec steps 2–5).
/// `per_block_key` is left zero here; callers that have one fill it in. This is
/// the single implementation of the core — both the legacy per-block seed and
/// the header-only genesis seed run through it, so they can never drift.
fn core_from_seed(seed: &[u8; 32], params: &VeltrisHashParams, use_aesni: bool) -> Stages {
    assert!(
        params.scratchpad_bytes >= ACCESS_BYTES && params.scratchpad_bytes % ACCESS_BYTES == 0,
        "scratchpad size must be a positive multiple of {ACCESS_BYTES} bytes"
    );

    // 2. scratchpad, filled by a seed-keyed BLAKE3 XOF (whole pad written).
    let mut pad = vec![0u8; params.scratchpad_bytes];
    seed_xof(seed, PAD_DOMAIN, &mut pad);
    let pad_len = pad.len();
    let mut pad_init_head = [0u8; 64];
    pad_init_head.copy_from_slice(&pad[0..64]);
    let mut pad_init_tail = [0u8; 64];
    pad_init_tail.copy_from_slice(&pad[pad_len - 64..pad_len]);

    // 3. 512-bit accumulator from a separate seed-keyed XOF.
    let mut acc_bytes = [0u8; 64];
    seed_xof(seed, ACC_DOMAIN, &mut acc_bytes);
    let mut acc = [0u64; 8];
    for (word, chunk) in acc.iter_mut().zip(acc_bytes.chunks_exact(8)) {
        *word = u64::from_le_bytes(chunk.try_into().unwrap());
    }

    // 4. dependency-chained read-modify-write loop.
    let num_blocks = (params.scratchpad_bytes / ACCESS_BYTES) as u64;
    let mut acc_checkpoint = [0u8; 64];
    for i in 0..params.iterations {
        if i == CHECKPOINT_ITER {
            acc_checkpoint = acc_to_bytes(&acc);
        }
        // Address depends on the whole prior chain (acc[0]).
        let off = ((acc[0] % num_blocks) as usize) * ACCESS_BYTES;
        let v = read_block(&pad, off);
        mix(&mut acc, &v, i, use_aesni);
        // Read-modify-write: the value written back depends on the read and
        // the mixed accumulator, so the pad cannot be shared or recomputed.
        let mut nb = [0u64; 8];
        for k in 0..WORDS_PER_BLOCK {
            nb[k] = acc[k] ^ v[k];
        }
        write_block(&mut pad, off, &nb);
    }
    if params.iterations <= CHECKPOINT_ITER {
        acc_checkpoint = acc_to_bytes(&acc);
    }

    // 5. finalize over the accumulator and the full (mutated) scratchpad.
    let acc_final = acc_to_bytes(&acc);
    let pad_digest = *blake3::hash(&pad).as_bytes();
    let mut fin = blake3::Hasher::new();
    fin.update(FINAL_DOMAIN);
    fin.update(&acc_final);
    fin.update(&pad_digest);
    let digest = *fin.finalize().as_bytes();

    Stages {
        per_block_key: [0u8; 32],
        seed: *seed,
        pad_init_head,
        pad_init_tail,
        acc_checkpoint,
        acc_final,
        pad_digest,
        digest,
    }
}

/// Fill `out` with a BLAKE3 XOF keyed by `seed` and domain-separated by `tag`.
fn seed_xof(seed: &[u8; 32], tag: &[u8], out: &mut [u8]) {
    let mut hasher = blake3::Hasher::new_keyed(seed);
    hasher.update(tag);
    hasher.finalize_xof().fill(out);
}

/// The per-round mixing: one AES round on lane 0 plus integer ALU mixing.
/// Integer-only and wrapping; no floating point. `use_aesni` only selects the
/// AES backend and does not affect the result.
#[inline]
fn mix(acc: &mut [u64; 8], v: &[u64; 8], i: u32, use_aesni: bool) {
    // 1. One AES round on the 128-bit lane 0 (acc[0]||acc[1]), keyed by the
    //    read data (v[0]||v[1]).
    let state = lane_bytes(acc[0], acc[1]);
    let round_key = lane_bytes(v[0], v[1]);
    let (a0, a1) = lane_words(aes_round(state, round_key, use_aesni));
    acc[0] = a0;
    acc[1] = a1;

    // 2. Integer ALU mixing across the remaining words.
    let r = (acc[0] & 63) as u32;
    acc[2] = acc[2].wrapping_add(v[2]).rotate_left(r);
    acc[3] ^= v[3].wrapping_mul(v[2] | 1);
    let prod = (acc[4] as u128) * ((v[4] as u128) | 1);
    acc[4] = prod as u64;
    acc[5] = acc[5]
        .wrapping_add((prod >> 64) as u64)
        .rotate_left((v[5] & 63) as u32);
    acc[6] = (acc[6] ^ v[6]).wrapping_add(i as u64);
    acc[7] = acc[7].rotate_right((v[7] & 63) as u32).wrapping_add(v[7]);

    // 3. Fold the AES lane back so its output diffuses into the next address.
    acc[2] ^= acc[0];
    acc[3] = acc[3].wrapping_add(acc[1]);
}

fn lane_bytes(a: u64, b: u64) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[0..8].copy_from_slice(&a.to_le_bytes());
    out[8..16].copy_from_slice(&b.to_le_bytes());
    out
}

fn lane_words(bytes: [u8; 16]) -> (u64, u64) {
    (
        u64::from_le_bytes(bytes[0..8].try_into().unwrap()),
        u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
    )
}

fn acc_to_bytes(acc: &[u64; 8]) -> [u8; 64] {
    let mut out = [0u8; 64];
    for (k, word) in acc.iter().enumerate() {
        out[k * 8..k * 8 + 8].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// Read one 64-byte block as eight little-endian u64s. Slicing the block once
/// and iterating `chunks_exact(8)` lets the compiler drop the per-word bounds
/// checks (the offset is always in range: `off + 64 <= scratchpad_bytes`).
#[inline]
fn read_block(pad: &[u8], off: usize) -> [u64; 8] {
    let mut w = [0u64; 8];
    let block = &pad[off..off + ACCESS_BYTES];
    for (word, chunk) in w.iter_mut().zip(block.chunks_exact(8)) {
        *word = u64::from_le_bytes(chunk.try_into().unwrap());
    }
    w
}

#[inline]
fn write_block(pad: &mut [u8], off: usize, w: &[u64; 8]) {
    let block = &mut pad[off..off + ACCESS_BYTES];
    for (word, chunk) in w.iter().zip(block.chunks_exact_mut(8)) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
}

// ---- AES round: AES-NI when available, portable software fallback ----
//
// Both backends compute exactly one standard AES round (SubBytes, ShiftRows,
// MixColumns, AddRoundKey) and produce bit-identical output, so the frozen
// test vectors hold on every CPU (proven by `aes_ni_matches_software` and
// `software_and_hardware_paths_agree_on_every_vector`).

#[cfg(target_arch = "x86")]
use std::arch::x86 as aes_simd;
#[cfg(target_arch = "x86_64")]
use std::arch::x86_64 as aes_simd;

/// Whether this CPU exposes AES-NI. Detected once and cached. The result only
/// selects an implementation; it never changes the hash output.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub fn aesni_enabled() -> bool {
    use std::sync::OnceLock;
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| std::arch::is_x86_feature_detected!("aes"))
}

#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
pub fn aesni_enabled() -> bool {
    false
}

/// One AES round, dispatching to AES-NI when `use_aesni` is set (only when the
/// feature was detected) and to the software round otherwise.
#[inline]
fn aes_round(input: [u8; 16], round_key: [u8; 16], use_aesni: bool) -> [u8; 16] {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    if use_aesni {
        // SAFETY: `use_aesni` is only true when `aesni_enabled()` confirmed the
        // `aes` (and baseline `sse2`) CPU features at runtime.
        return unsafe { aes_round_ni(input, round_key) };
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    let _ = use_aesni;
    aes_round_soft(input, round_key)
}

/// Hardware AES round via AES-NI (`_mm_aesenc_si128`). The state is loaded in
/// the same column-major, little-endian byte order the software round uses, so
/// the two agree bit-for-bit.
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
#[target_feature(enable = "aes,sse2")]
unsafe fn aes_round_ni(input: [u8; 16], round_key: [u8; 16]) -> [u8; 16] {
    unsafe {
        let state = aes_simd::_mm_loadu_si128(input.as_ptr() as *const aes_simd::__m128i);
        let key = aes_simd::_mm_loadu_si128(round_key.as_ptr() as *const aes_simd::__m128i);
        let mixed = aes_simd::_mm_aesenc_si128(state, key);
        let mut out = [0u8; 16];
        aes_simd::_mm_storeu_si128(out.as_mut_ptr() as *mut aes_simd::__m128i, mixed);
        out
    }
}

/// The Rijndael S-box.
#[rustfmt::skip]
const SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

/// GF(2^8) multiply-by-2 with the AES reduction polynomial.
fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0x00 }
}

/// One full AES round in portable software: SubBytes, ShiftRows, MixColumns,
/// AddRoundKey. The 16-byte block is in AES column-major order (`s[row + 4*col]`).
fn aes_round_soft(input: [u8; 16], round_key: [u8; 16]) -> [u8; 16] {
    let mut s = input;
    // SubBytes.
    for b in s.iter_mut() {
        *b = SBOX[*b as usize];
    }
    // ShiftRows: row r rotates left by r.
    let old = s;
    for r in 0..4 {
        for c in 0..4 {
            s[r + 4 * c] = old[r + 4 * ((c + r) % 4)];
        }
    }
    // MixColumns.
    for c in 0..4 {
        let i = 4 * c;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        let t = a0 ^ a1 ^ a2 ^ a3;
        s[i] = a0 ^ t ^ xtime(a0 ^ a1);
        s[i + 1] = a1 ^ t ^ xtime(a1 ^ a2);
        s[i + 2] = a2 ^ t ^ xtime(a2 ^ a3);
        s[i + 3] = a3 ^ t ^ xtime(a3 ^ a0);
    }
    // AddRoundKey.
    for i in 0..16 {
        s[i] ^= round_key[i];
    }
    s
}

// ---- reference test vectors (spec §8) ----

/// Devnet/testnet/mainnet magics (mirror `Network::network_magic`).
const DEVNET_MAGIC: u32 = 0x564C_5444;
const TESTNET_MAGIC: u32 = 0x564C_5454;
const MAINNET_MAGIC: u32 = 0x564C_544D;

/// A named canonical test vector: fixed inputs and parameters. The expected
/// digest is frozen in [`frozen_vectors`].
#[derive(Debug, Clone)]
pub struct CanonicalVector {
    pub name: &'static str,
    pub input: VeltrisHashInput,
    pub params: VeltrisHashParams,
}

fn cv(
    name: &'static str,
    network_magic: u32,
    height: u64,
    prev_hash: [u8; 32],
    merkle_root: [u8; 32],
    timestamp: u64,
    nonce: u64,
    scratchpad_bytes: usize,
    iterations: u32,
) -> CanonicalVector {
    CanonicalVector {
        name,
        input: VeltrisHashInput {
            network_magic,
            height,
            prev_hash,
            merkle_root,
            timestamp,
            nonce,
        },
        params: VeltrisHashParams::new(scratchpad_bytes, iterations),
    }
}

/// The canonical reference inputs (spec §8.1/§8.3 coverage). Expected digests
/// are frozen in [`frozen_vectors`]; the two must stay in lock-step.
pub fn canonical_vectors() -> Vec<CanonicalVector> {
    let prev = [0x11u8; 32];
    let merkle = [0x22u8; 32];
    let mut merkle_flip = merkle;
    merkle_flip[0] = 0x23; // one-bit flip vs `merkle`
    let ts = 1_735_689_600u64;
    let m8 = 8 * 1024 * 1024;
    let m16 = 16 * 1024 * 1024;
    let m32 = 32 * 1024 * 1024;
    let r = CI_ITERATIONS;
    vec![
        cv(
            "v1-devnet-8MiB-r1024-nonce0",
            DEVNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            0,
            m8,
            r,
        ),
        cv(
            "v1-devnet-16MiB-r1024-nonce0",
            DEVNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            0,
            m16,
            r,
        ),
        cv(
            "v1-devnet-32MiB-r1024-nonce0",
            DEVNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            0,
            m32,
            r,
        ),
        cv(
            "v1-devnet-8MiB-r1024-nonce1",
            DEVNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            1,
            m8,
            r,
        ),
        cv(
            "v1-devnet-8MiB-r1024-nonceMAX",
            DEVNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            u64::MAX,
            m8,
            r,
        ),
        cv(
            "v1-testnet-8MiB-r1024-nonce0",
            TESTNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            0,
            m8,
            r,
        ),
        cv(
            "v1-mainnet-8MiB-r1024-nonce0",
            MAINNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            0,
            m8,
            r,
        ),
        cv(
            "v1-devnet-8MiB-r1024-merkleflip",
            DEVNET_MAGIC,
            1,
            prev,
            merkle_flip,
            ts,
            0,
            m8,
            r,
        ),
        cv(
            "v1-mainnet-16MiB-full-nonce0",
            MAINNET_MAGIC,
            1,
            prev,
            merkle,
            ts,
            0,
            m16,
            DEFAULT_ITERATIONS,
        ),
    ]
}

/// Frozen expected digests (hex) for [`canonical_vectors`]. Generated by the
/// reference implementation and committed so every future build re-proves
/// bit-for-bit conformance. **Do not edit by hand** except when regenerating
/// via `cargo run --release --bin veltrishash -- --test-vectors`.
pub fn frozen_vectors() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "v1-devnet-8MiB-r1024-nonce0",
            "45a97215a1329deb024bc11573eed8675c64cafcab54cae74045c62c3582d285",
        ),
        (
            "v1-devnet-16MiB-r1024-nonce0",
            "3dfd412fbe543815b2dfe6e24429903abb69cf44cb903576616886bc964a794b",
        ),
        (
            "v1-devnet-32MiB-r1024-nonce0",
            "b37b12226059fd296769121ae7ebf5adc0b7dc61ac2ddf30e680d72f24baaa6b",
        ),
        (
            "v1-devnet-8MiB-r1024-nonce1",
            "4258bf7d574846a44aadbdf348066bb3a21b72aca2becfdbc460e670ba923fb0",
        ),
        (
            "v1-devnet-8MiB-r1024-nonceMAX",
            "0a93cd2ebf6bbdf1bc09d8fcfbf149203071c4026f7949a79cf9ef4892f6c181",
        ),
        (
            "v1-testnet-8MiB-r1024-nonce0",
            "9e750ed8aa6bb7e3a88df2c3c4393eb3b91d6a91ba82920cb5037226bbecdf48",
        ),
        (
            "v1-mainnet-8MiB-r1024-nonce0",
            "f85fb1c3657d7619d486ae0e963fbfdb403f1afecc508fd2488906c51b0eac7d",
        ),
        (
            "v1-devnet-8MiB-r1024-merkleflip",
            "04e9ddd1090a3f89aa2b8dd07aa1b05bd891a88df52123bf3b2e4064b70e67d1",
        ),
        (
            "v1-mainnet-16MiB-full-nonce0",
            "0c8b364626a77dd3980fa10b773320be6c732aee3e52b1493691623306419107",
        ),
    ]
}

/// Look up the frozen expected digest for a vector name.
pub fn expected_digest(name: &str) -> Option<&'static str> {
    frozen_vectors()
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, d)| *d)
}

// ---- benchmark helpers ----

/// A benchmark report. The `f64` fields are reporting only and are not part
/// of the hash computation.
#[derive(Debug, Clone)]
pub struct BenchReport {
    pub samples: u32,
    pub scratchpad_bytes: usize,
    pub iterations: u32,
    pub alloc_avg: Duration,
    pub hash_avg: Duration,
    pub verify_avg: Duration,
    pub total: Duration,
    pub hashes_per_sec: f64,
    pub memory_bytes: usize,
}

/// Measure scratchpad allocation, hashing, and verification over `samples`
/// runs. `samples` must be at least 1.
pub fn benchmark(
    input: &VeltrisHashInput,
    params: &VeltrisHashParams,
    samples: u32,
) -> BenchReport {
    assert!(samples >= 1, "samples must be at least 1");

    // Scratchpad allocation time (allocation only, not init).
    let t = Instant::now();
    for _ in 0..samples {
        let pad = vec![0u8; params.scratchpad_bytes];
        std::hint::black_box(&pad);
    }
    let alloc_avg = t.elapsed() / samples;

    // Hashing time.
    let t = Instant::now();
    let mut last = [0u8; 32];
    for _ in 0..samples {
        last = veltris_hash(input, params);
        std::hint::black_box(&last);
    }
    let total = t.elapsed();
    let hash_avg = total / samples;

    // Verification time (recompute and confirm equality — symmetric cost).
    let t = Instant::now();
    for _ in 0..samples {
        let d = veltris_hash(input, params);
        assert_eq!(d, last, "verification must reproduce the hash");
    }
    let verify_avg = t.elapsed() / samples;

    let secs = total.as_secs_f64();
    let hashes_per_sec = if secs > 0.0 {
        samples as f64 / secs
    } else {
        samples as f64
    };

    BenchReport {
        samples,
        scratchpad_bytes: params.scratchpad_bytes,
        iterations: params.iterations,
        alloc_avg,
        hash_avg,
        verify_avg,
        total,
        hashes_per_sec,
        memory_bytes: params.scratchpad_bytes,
    }
}

/// A multi-threaded benchmark report. Each thread runs its **own** scratchpad
/// (memory-hard PoW is parallelized by running independent instances, not by
/// sharing a pad), so `total_memory = memory_per_thread * threads`. The `f64`
/// fields are reporting only and are not part of the hash.
#[derive(Debug, Clone)]
pub struct ThreadedBenchReport {
    pub threads: u32,
    pub samples_per_thread: u32,
    pub scratchpad_bytes: usize,
    pub iterations: u32,
    /// Wall-clock time for all threads to finish their samples.
    pub wall: Duration,
    pub total_hashes: u32,
    /// Aggregate hashrate across all threads (total hashes / wall time).
    pub total_hashes_per_sec: f64,
    /// Average per-thread contribution (`total_hashes_per_sec / threads`).
    pub per_thread_hashes_per_sec: f64,
    pub memory_per_thread: usize,
    pub total_memory: usize,
}

/// Run `threads` independent hashers concurrently, each with its own
/// scratchpad, hashing `samples_per_thread` times. Measures the wall-clock
/// time and derives the aggregate and per-thread hashrate. This models real
/// multi-core mining, where each core needs its own memory-hard scratchpad.
pub fn benchmark_threaded(
    input: &VeltrisHashInput,
    params: &VeltrisHashParams,
    samples_per_thread: u32,
    threads: u32,
) -> ThreadedBenchReport {
    assert!(threads >= 1, "threads must be at least 1");
    assert!(
        samples_per_thread >= 1,
        "samples_per_thread must be at least 1"
    );

    let start = Instant::now();
    std::thread::scope(|scope| {
        for t in 0..threads {
            // Each thread gets a distinct nonce range so they don't all grind
            // the identical input; each still allocates a separate scratchpad.
            let base = input.clone();
            let params = *params;
            scope.spawn(move || {
                for s in 0..samples_per_thread {
                    let mut inp = base.clone();
                    inp.nonce = inp
                        .nonce
                        .wrapping_add((t as u64) << 32)
                        .wrapping_add(s as u64);
                    std::hint::black_box(veltris_hash(&inp, &params));
                }
            });
        }
    });
    let wall = start.elapsed();

    let total_hashes = threads * samples_per_thread;
    let secs = wall.as_secs_f64();
    let total_hashes_per_sec = if secs > 0.0 {
        total_hashes as f64 / secs
    } else {
        total_hashes as f64
    };
    let per_thread_hashes_per_sec = total_hashes_per_sec / threads as f64;

    ThreadedBenchReport {
        threads,
        samples_per_thread,
        scratchpad_bytes: params.scratchpad_bytes,
        iterations: params.iterations,
        wall,
        total_hashes,
        total_hashes_per_sec,
        per_thread_hashes_per_sec,
        memory_per_thread: params.scratchpad_bytes,
        total_memory: params.scratchpad_bytes * threads as usize,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_input(nonce: u64) -> VeltrisHashInput {
        VeltrisHashInput {
            network_magic: DEVNET_MAGIC,
            height: 7,
            prev_hash: [0xAB; 32],
            merkle_root: [0xCD; 32],
            timestamp: 1_735_689_600,
            nonce,
        }
    }

    /// Small, fast parameters for property tests (not a frozen vector).
    const FAST: VeltrisHashParams = VeltrisHashParams::new(MIN_SCRATCHPAD_BYTES, 512);

    #[test]
    fn deterministic_same_input_same_output() {
        let input = sample_input(42);
        let a = veltris_hash(&input, &FAST);
        let b = veltris_hash(&input, &FAST);
        assert_eq!(a, b);
    }

    #[test]
    fn identical_output_across_repeated_runs() {
        let input = sample_input(1);
        let first = veltris_hash(&input, &FAST);
        for _ in 0..4 {
            assert_eq!(veltris_hash(&input, &FAST), first, "output must be stable");
        }
    }

    #[test]
    fn one_bit_input_changes_change_the_output() {
        let base_input = sample_input(100);
        let base = veltris_hash(&base_input, &FAST);

        // Flip a bit in each committed field; every one must change the output.
        let mut n = base_input.clone();
        n.nonce ^= 1;
        assert_ne!(veltris_hash(&n, &FAST), base, "nonce bit");

        let mut h = base_input.clone();
        h.height ^= 1;
        assert_ne!(veltris_hash(&h, &FAST), base, "height bit");

        let mut t = base_input.clone();
        t.timestamp ^= 1;
        assert_ne!(veltris_hash(&t, &FAST), base, "timestamp bit");

        let mut m = base_input.clone();
        m.network_magic ^= 1;
        assert_ne!(veltris_hash(&m, &FAST), base, "magic bit");

        let mut p = base_input.clone();
        p.prev_hash[0] ^= 1;
        assert_ne!(veltris_hash(&p, &FAST), base, "prev_hash bit");

        let mut r = base_input.clone();
        r.merkle_root[31] ^= 1;
        assert_ne!(veltris_hash(&r, &FAST), base, "merkle_root bit");
    }

    #[test]
    fn seed_derivation_is_little_endian_and_ordered() {
        let input = sample_input(9);
        let stages = hash_with_stages(&input, &FAST);

        // per_block_key = BLAKE3(magic_LE ‖ height_LE ‖ prev ‖ merkle).
        let mut key_buf = Vec::new();
        key_buf.extend_from_slice(&input.network_magic.to_le_bytes());
        key_buf.extend_from_slice(&input.height.to_le_bytes());
        key_buf.extend_from_slice(&input.prev_hash);
        key_buf.extend_from_slice(&input.merkle_root);
        assert_eq!(stages.per_block_key, *blake3::hash(&key_buf).as_bytes());

        // seed = BLAKE3(per_block_key ‖ timestamp_LE ‖ nonce_LE).
        let mut seed_buf = Vec::new();
        seed_buf.extend_from_slice(&stages.per_block_key);
        seed_buf.extend_from_slice(&input.timestamp.to_le_bytes());
        seed_buf.extend_from_slice(&input.nonce.to_le_bytes());
        assert_eq!(stages.seed, *blake3::hash(&seed_buf).as_bytes());

        // Big-endian ordering would produce a different key: confirms LE.
        let mut be_buf = Vec::new();
        be_buf.extend_from_slice(&input.network_magic.to_be_bytes());
        be_buf.extend_from_slice(&input.height.to_be_bytes());
        be_buf.extend_from_slice(&input.prev_hash);
        be_buf.extend_from_slice(&input.merkle_root);
        assert_ne!(stages.per_block_key, *blake3::hash(&be_buf).as_bytes());
    }

    #[test]
    fn scratchpad_is_read_modify_written() {
        let input = sample_input(5);
        // Zero iterations: the pad is only the fresh keystream.
        let untouched = hash_with_stages(&input, &VeltrisHashParams::new(MIN_SCRATCHPAD_BYTES, 0));
        // Many iterations: the RMW loop must mutate the pad.
        let worked = hash_with_stages(&input, &VeltrisHashParams::new(MIN_SCRATCHPAD_BYTES, 2048));

        // Same seed ⇒ identical initial pad.
        assert_eq!(untouched.pad_init_head, worked.pad_init_head);
        assert_eq!(untouched.pad_init_tail, worked.pad_init_tail);
        // But the mutated pad hashes differently, and so does the digest.
        assert_ne!(
            untouched.pad_digest, worked.pad_digest,
            "pad must be mutated"
        );
        assert_ne!(untouched.digest, worked.digest);
    }

    #[test]
    fn cross_network_magic_separates_domains() {
        let mut a = sample_input(0);
        a.network_magic = DEVNET_MAGIC;
        let mut b = a.clone();
        b.network_magic = MAINNET_MAGIC;
        assert_ne!(
            veltris_hash(&a, &FAST),
            veltris_hash(&b, &FAST),
            "same block on different networks must hash differently"
        );
    }

    #[test]
    fn digest_is_thirty_two_bytes_and_not_trivial() {
        let d = veltris_hash(&sample_input(3), &FAST);
        assert_eq!(d.len(), 32);
        assert_ne!(d, [0u8; 32]);
    }

    #[test]
    fn hardware_scratchpad_sizes_all_run() {
        // All three spec sizes produce distinct, valid digests at 1024 iters.
        let input = sample_input(11);
        let d8 = veltris_hash(
            &input,
            &VeltrisHashParams::new(MIN_SCRATCHPAD_BYTES, CI_ITERATIONS),
        );
        let d16 = veltris_hash(
            &input,
            &VeltrisHashParams::new(DEFAULT_SCRATCHPAD_BYTES, CI_ITERATIONS),
        );
        let d32 = veltris_hash(
            &input,
            &VeltrisHashParams::new(HIGH_SCRATCHPAD_BYTES, CI_ITERATIONS),
        );
        assert_ne!(d8, d16);
        assert_ne!(d16, d32);
        assert_ne!(d8, d32);
    }

    #[test]
    fn every_published_test_vector_matches() {
        for vector in canonical_vectors() {
            let got = hex::encode(veltris_hash(&vector.input, &vector.params));
            let want = expected_digest(vector.name)
                .unwrap_or_else(|| panic!("no frozen digest for {}", vector.name));
            assert_eq!(got, want, "vector {} digest mismatch", vector.name);
        }
    }

    #[test]
    fn benchmark_helper_reports_sane_numbers() {
        let report = benchmark(&sample_input(0), &FAST, 2);
        assert_eq!(report.samples, 2);
        assert_eq!(report.scratchpad_bytes, MIN_SCRATCHPAD_BYTES);
        assert_eq!(report.memory_bytes, MIN_SCRATCHPAD_BYTES);
        assert!(report.hashes_per_sec > 0.0);
    }

    #[test]
    fn aes_ni_matches_software() {
        // The hardware and software AES rounds must be bit-identical, or the
        // frozen vectors would diverge across CPUs. Compare over a stream of
        // deterministic pseudo-random (input, key) pairs.
        if !aesni_enabled() {
            // No AES-NI on this target: nothing to compare, software is used.
            return;
        }
        let mut stream = blake3::Hasher::new();
        stream.update(b"veltrishash-aes-roundtrip");
        let mut xof = stream.finalize_xof();
        let mut buf = [0u8; 32];
        for _ in 0..2000 {
            xof.fill(&mut buf);
            let input: [u8; 16] = buf[0..16].try_into().unwrap();
            let key: [u8; 16] = buf[16..32].try_into().unwrap();
            let soft = aes_round_soft(input, key);
            // SAFETY: guarded by aesni_enabled() above.
            let hw = unsafe { aes_round_ni(input, key) };
            assert_eq!(soft, hw, "AES-NI must equal software for {buf:02x?}");
            // And the dispatcher must agree with both.
            assert_eq!(aes_round(input, key, true), soft);
            assert_eq!(aes_round(input, key, false), soft);
        }
    }

    #[test]
    fn software_and_hardware_paths_agree_on_every_vector() {
        // Force the software path and confirm every frozen vector; if AES-NI is
        // present, the hardware path must produce the identical digest. This is
        // the core guarantee that optimization did not change consensus output.
        for vector in canonical_vectors() {
            let soft = hash_with_stages_impl(&vector.input, &vector.params, false).digest;
            let want = expected_digest(vector.name)
                .unwrap_or_else(|| panic!("no frozen digest for {}", vector.name));
            assert_eq!(hex::encode(soft), want, "software path {}", vector.name);
            if aesni_enabled() {
                let hw = hash_with_stages_impl(&vector.input, &vector.params, true).digest;
                assert_eq!(hw, soft, "hw vs soft digest {}", vector.name);
            }
        }
    }

    #[test]
    fn fallback_path_still_works() {
        // The software fallback alone must still be deterministic and non-trivial.
        let input = sample_input(77);
        let a = hash_with_stages_impl(&input, &FAST, false).digest;
        let b = hash_with_stages_impl(&input, &FAST, false).digest;
        assert_eq!(a, b, "software fallback must be deterministic");
        assert_ne!(a, [0u8; 32]);
        // And it must equal the public entry point on a software-only CPU.
        if !aesni_enabled() {
            assert_eq!(a, veltris_hash(&input, &FAST));
        }
    }

    #[test]
    fn threaded_benchmark_accounts_for_per_thread_memory() {
        // Two threads, each with its own scratchpad: total memory is doubled.
        let report = benchmark_threaded(&sample_input(0), &FAST, 2, 2);
        assert_eq!(report.threads, 2);
        assert_eq!(report.samples_per_thread, 2);
        assert_eq!(report.total_hashes, 4);
        assert_eq!(report.memory_per_thread, MIN_SCRATCHPAD_BYTES);
        assert_eq!(report.total_memory, MIN_SCRATCHPAD_BYTES * 2);
        assert!(report.total_hashes_per_sec > 0.0);
        assert!(report.per_thread_hashes_per_sec > 0.0);
    }
}
