// VeltrisHash v1 — CUDA device implementation + host C ABI.
//
// This kernel recomputes the EXACT function defined by the Rust reference in
// `src/veltrishash.rs` (per docs/VeltrisHash-v1.md): per-nonce BLAKE3 seed ->
// BLAKE3-XOF scratchpad fill -> dependency-chained AES+integer RMW loop ->
// BLAKE3 over the whole final pad -> BLAKE3 digest. It changes no consensus
// rule; it is only a faster way to evaluate the same hash. Any solution it
// finds is re-verified on the CPU (by the Rust caller) with the reference
// hasher before it is ever submitted, so a device miscompute can never produce
// an invalid share or block.
//
// -------------------------------------------------------------------------
// PROTOTYPE STATUS / CORRECTNESS
// -------------------------------------------------------------------------
// The mapping is warp-per-hash: each warp owns one mining context (one private
// scratchpad in global memory). For this first prototype the per-hash pipeline
// is driven by lane 0 of the warp (correctness-first); using the other 31 lanes
// to cooperate on the 64-byte loads, the BLAKE3 passes, and the AES round is the
// documented next optimization and does NOT change the result. Every operation
// mirrors the Rust byte order (little-endian words, AES column-major state) so
// the device digest is bit-identical to the reference. The bit-exactness is
// GATED by the `#[cfg(cuda)]` frozen-vector / GPU-vs-CPU tests in
// `src/gpu_miner.rs`, which must pass on a CUDA machine before any performance
// claim; on hardware without the toolkit the CPU fallback is used instead.

#include <cuda_runtime.h>
#include <stdint.h>
#include <string.h>
#include <stdio.h>
#include <mutex>
#include <new>
#include "veltrishash.h"

typedef unsigned char u8;
typedef unsigned int  u32;
typedef unsigned long long u64;

#define ACCESS_BYTES 64u
#define WORDS_PER_BLOCK 8u   // 64 / 8

// Most nonces one economic batch may hold. The finish kernel runs one block of
// exactly this many threads, so the limit and that launch must change together.
#define VH_ECON_MAX_BATCH 128u
// Largest scratchpad any GPU path accepts (the 32 MiB high-security tier).
#define VH_MAX_SCRATCHPAD_BYTES (32ULL * 1024 * 1024)

// ---------------------------------------------------------------------------
// BLAKE3 (device) — enough of it for VeltrisHash: unkeyed hash of arbitrary
// length (the pad, up to 32 MiB, needs the tree), and a single-block keyed XOF
// (the domain-tagged pad/acc fills). Constants and operations follow the spec.
// ---------------------------------------------------------------------------

__constant__ u32 BLAKE3_IV[8] = {
    0x6A09E667u, 0xBB67AE85u, 0x3C6EF372u, 0xA54FF53Au,
    0x510E527Fu, 0x9B05688Cu, 0x1F83D9ABu, 0x5BE0CD19u
};

// The BLAKE3 message permutation {2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9,
// 14, 15, 8}: m'[i] = m[PERM[i]]. Written out with constant indices so the
// message stays in registers; indexing through a table puts it in local memory.
__device__ __forceinline__ void b3_permute(u32 m[16]) {
    u32 t0 = m[2], t1 = m[6], t2 = m[3], t3 = m[10], t4 = m[7], t5 = m[0], t6 = m[4], t7 = m[13];
    u32 t8 = m[1], t9 = m[11], t10 = m[12], t11 = m[5], t12 = m[9], t13 = m[14], t14 = m[15], t15 = m[8];
    m[0] = t0; m[1] = t1; m[2] = t2; m[3] = t3; m[4] = t4; m[5] = t5; m[6] = t6; m[7] = t7;
    m[8] = t8; m[9] = t9; m[10] = t10; m[11] = t11; m[12] = t12; m[13] = t13; m[14] = t14; m[15] = t15;
}

#define B3_CHUNK_START (1u << 0)
#define B3_CHUNK_END   (1u << 1)
#define B3_PARENT      (1u << 2)
#define B3_ROOT        (1u << 3)
#define B3_KEYED_HASH  (1u << 4)

__device__ __forceinline__ u32 rotr32(u32 x, int n) { return (x >> n) | (x << (32 - n)); }

__device__ __forceinline__ void b3_g(u32 *s, int a, int b, int c, int d, u32 mx, u32 my) {
    s[a] = s[a] + s[b] + mx; s[d] = rotr32(s[d] ^ s[a], 16);
    s[c] = s[c] + s[d];      s[b] = rotr32(s[b] ^ s[c], 12);
    s[a] = s[a] + s[b] + my; s[d] = rotr32(s[d] ^ s[a], 8);
    s[c] = s[c] + s[d];      s[b] = rotr32(s[b] ^ s[c], 7);
}

__device__ void b3_round(u32 s[16], const u32 m[16]) {
    b3_g(s, 0, 4, 8, 12, m[0], m[1]);
    b3_g(s, 1, 5, 9, 13, m[2], m[3]);
    b3_g(s, 2, 6, 10, 14, m[4], m[5]);
    b3_g(s, 3, 7, 11, 15, m[6], m[7]);
    b3_g(s, 0, 5, 10, 15, m[8], m[9]);
    b3_g(s, 1, 6, 11, 12, m[10], m[11]);
    b3_g(s, 2, 7, 8, 13, m[12], m[13]);
    b3_g(s, 3, 4, 9, 14, m[14], m[15]);
}

// Full 16-word compression output (out[0..8] = chaining value; out[8..16] used
// for extended/XOF output).
__device__ void b3_compress(const u32 cv[8], const u32 block[16], u64 counter,
                            u32 block_len, u32 flags, u32 out[16]) {
    u32 s[16];
    s[0] = cv[0]; s[1] = cv[1]; s[2] = cv[2]; s[3] = cv[3];
    s[4] = cv[4]; s[5] = cv[5]; s[6] = cv[6]; s[7] = cv[7];
    s[8] = BLAKE3_IV[0]; s[9] = BLAKE3_IV[1]; s[10] = BLAKE3_IV[2]; s[11] = BLAKE3_IV[3];
    s[12] = (u32)counter; s[13] = (u32)(counter >> 32); s[14] = block_len; s[15] = flags;

    u32 m[16];
#pragma unroll
    for (int i = 0; i < 16; i++) m[i] = block[i];
#pragma unroll
    for (int r = 0; r < 7; r++) {
        b3_round(s, m);
        if (r < 6) b3_permute(m);
    }
    for (int i = 0; i < 8; i++) { out[i] = s[i] ^ s[i + 8]; out[i + 8] = s[i + 8] ^ cv[i]; }
}

// Load up to 64 bytes at `p` (with `len` valid, rest zero) as 16 LE words.
__device__ void b3_load_block(const u8 *p, u32 len, u32 block[16]) {
    // A full block at a 16-byte-aligned address (every block of the scratchpad)
    // loads as four 16-byte vectors. CUDA devices are little-endian, so each
    // word equals the byte-wise assembly below; other inputs keep that path.
    if (len == 64 && (reinterpret_cast<uintptr_t>(p) & 15u) == 0) {
        const uint4 *q = reinterpret_cast<const uint4 *>(p);
#pragma unroll
        for (int k = 0; k < 4; k++) {
            uint4 w = q[k];
            block[4 * k] = w.x; block[4 * k + 1] = w.y; block[4 * k + 2] = w.z; block[4 * k + 3] = w.w;
        }
        return;
    }
    u8 tmp[64];
    for (u32 i = 0; i < 64; i++) tmp[i] = (i < len) ? p[i] : 0;
    for (int i = 0; i < 16; i++) {
        block[i] = (u32)tmp[4 * i] | ((u32)tmp[4 * i + 1] << 8) |
                   ((u32)tmp[4 * i + 2] << 16) | ((u32)tmp[4 * i + 3] << 24);
    }
}

// Chaining value (or root 32-byte output) of one chunk [buf, buf+len), len<=1024.
__device__ void b3_chunk_cv(const u8 *buf, u32 len, u64 chunk_index, const u32 key[8],
                            u32 base_flags, bool root, u32 out8[8]) {
    u32 cv[8];
    for (int i = 0; i < 8; i++) cv[i] = key[i];
    u32 blocks = (len == 0) ? 1 : (len + 63) / 64;
    for (u32 b = 0; b < blocks; b++) {
        u32 boff = b * 64;
        u32 blen = (len > boff) ? min(64u, len - boff) : 0u;
        u32 block[16];
        b3_load_block(buf + boff, blen, block);
        u32 flags = base_flags;
        if (b == 0) flags |= B3_CHUNK_START;
        u32 out16[16];
        if (b == blocks - 1) {
            flags |= B3_CHUNK_END;
            if (root) flags |= B3_ROOT;
            b3_compress(cv, block, chunk_index, blen, flags, out16);
            for (int i = 0; i < 8; i++) out8[i] = out16[i];
        } else {
            b3_compress(cv, block, chunk_index, blen, flags, out16);
            for (int i = 0; i < 8; i++) cv[i] = out16[i];
        }
    }
}

// Parent node CV (or root digest) of two child CVs.
__device__ void b3_parent_cv(const u32 left[8], const u32 right[8], const u32 key[8],
                             bool root, u32 out8[8]) {
    u32 block[16];
    for (int i = 0; i < 8; i++) block[i] = left[i];
    for (int i = 0; i < 8; i++) block[8 + i] = right[i];
    u32 flags = B3_PARENT;
    if (root) flags |= B3_ROOT;
    u32 out16[16];
    b3_compress(key, block, 0, 64, flags, out16);
    for (int i = 0; i < 8; i++) out8[i] = out16[i];
}

__device__ __forceinline__ u32 largest_pow2_leq(u32 n) {
    u32 p = 1;
    while ((p << 1) != 0 && (p << 1) <= n) p <<= 1;
    return p;
}

// Unkeyed BLAKE3 hash of `buf[0..len]` -> 32 bytes. Iterative subtree stack so
// no device recursion; handles the up-to-32 MiB scratchpad.
__device__ void b3_hash(const u8 *buf, u64 len, u8 out[32]) {
    u32 key[8];
    for (int i = 0; i < 8; i++) key[i] = BLAKE3_IV[i];

    u64 chunks = (len == 0) ? 1 : (len + 1023) / 1024;
    u32 digest_words[8];

    if (chunks == 1) {
        b3_chunk_cv(buf, (u32)len, 0, key, 0, true, digest_words);
    } else {
        u32 stack[54][8];
        int sp = 0;
        // all chunks except the last are non-root chaining values
        for (u64 ci = 0; ci < chunks - 1; ci++) {
            u32 cv[8];
            b3_chunk_cv(buf + ci * 1024, 1024, ci, key, 0, false, cv);
            u64 total = ci + 1;
            while ((total & 1) == 0) {
                u32 merged[8];
                b3_parent_cv(stack[--sp], cv, key, false, merged);
                for (int i = 0; i < 8; i++) cv[i] = merged[i];
                total >>= 1;
            }
            for (int i = 0; i < 8; i++) stack[sp][i] = cv[i];
            sp++;
        }
        // last chunk is the rightmost subtree; fold the stack into it, ROOT last
        u64 loff = (chunks - 1) * 1024;
        u32 llen = (u32)(len - loff);
        u32 right[8];
        b3_chunk_cv(buf + loff, llen, chunks - 1, key, 0, false, right);
        while (sp > 0) {
            bool root = (sp == 1);
            u32 merged[8];
            b3_parent_cv(stack[--sp], right, key, root, merged);
            for (int i = 0; i < 8; i++) right[i] = merged[i];
        }
        for (int i = 0; i < 8; i++) digest_words[i] = right[i];
    }

    for (int i = 0; i < 8; i++) {
        out[4 * i] = (u8)(digest_words[i]);
        out[4 * i + 1] = (u8)(digest_words[i] >> 8);
        out[4 * i + 2] = (u8)(digest_words[i] >> 16);
        out[4 * i + 3] = (u8)(digest_words[i] >> 24);
    }
}

// Keyed BLAKE3 XOF over a single-block message (msglen<=64) -> `outlen` bytes.
// Used for the domain-tagged pad and accumulator fills; the root node is one
// block whose CV input is the key, so the extended output just varies the
// output-block counter.
__device__ void b3_keyed_xof(const u8 key32[32], const u8 *msg, u32 msglen, u8 *out, u64 outlen) {
    u32 key[8];
    for (int i = 0; i < 8; i++) {
        key[i] = (u32)key32[4 * i] | ((u32)key32[4 * i + 1] << 8) |
                 ((u32)key32[4 * i + 2] << 16) | ((u32)key32[4 * i + 3] << 24);
    }
    u32 block[16];
    b3_load_block(msg, msglen, block);
    u32 flags = B3_KEYED_HASH | B3_CHUNK_START | B3_CHUNK_END | B3_ROOT;

    u64 produced = 0;
    u64 counter = 0;
    while (produced < outlen) {
        u32 out16[16];
        b3_compress(key, block, counter, msglen, flags, out16);
        for (int w = 0; w < 16 && produced < outlen; w++) {
            u32 word = out16[w];
            for (int b = 0; b < 4 && produced < outlen; b++) {
                out[produced++] = (u8)(word >> (8 * b));
            }
        }
        counter++;
    }
}

// ---------------------------------------------------------------------------
// AES round (software), matching src/veltrishash.rs aes_round_soft exactly:
// SubBytes, ShiftRows, MixColumns, AddRoundKey on a 16-byte column-major state.
// ---------------------------------------------------------------------------
__constant__ u8 AES_SBOX[256] = {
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
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16
};

__device__ __forceinline__ u8 aes_xtime(u8 x) {
    return (u8)((x << 1) ^ ((x & 0x80) ? 0x1b : 0x00));
}

// Copies AES_SBOX into this block's shared memory. Each lane looks up its own
// data-dependent indices; constant memory serializes a warp's distinct
// addresses, while shared memory serves them in parallel (bar bank conflicts).
// Every thread of the block must call this, before any thread returns.
__device__ __forceinline__ void load_shared_sbox(u8 *sbox) {
    for (u32 i = threadIdx.x; i < 256; i += blockDim.x) sbox[i] = AES_SBOX[i];
    __syncthreads();
}

// `sbox` is the block's shared copy of AES_SBOX (see load_shared_sbox).
__device__ void aes_round(const u8 in[16], const u8 rk[16], u8 out[16], const u8 *sbox) {
    u8 s[16];
    for (int i = 0; i < 16; i++) s[i] = sbox[in[i]];
    // ShiftRows: row r rotates left by r (column-major s[r + 4*c]).
    u8 old[16];
    for (int i = 0; i < 16; i++) old[i] = s[i];
    for (int r = 0; r < 4; r++)
        for (int c = 0; c < 4; c++)
            s[r + 4 * c] = old[r + 4 * ((c + r) % 4)];
    // MixColumns.
    for (int c = 0; c < 4; c++) {
        int i = 4 * c;
        u8 a0 = s[i], a1 = s[i + 1], a2 = s[i + 2], a3 = s[i + 3];
        u8 t = a0 ^ a1 ^ a2 ^ a3;
        s[i]     = a0 ^ t ^ aes_xtime(a0 ^ a1);
        s[i + 1] = a1 ^ t ^ aes_xtime(a1 ^ a2);
        s[i + 2] = a2 ^ t ^ aes_xtime(a2 ^ a3);
        s[i + 3] = a3 ^ t ^ aes_xtime(a3 ^ a0);
    }
    for (int i = 0; i < 16; i++) out[i] = s[i] ^ rk[i];
}

// ---------------------------------------------------------------------------
// Integer helpers (wrapping u64), matching Rust rotate_left/right semantics.
// ---------------------------------------------------------------------------
__device__ __forceinline__ u64 rotl64(u64 x, u32 n) { n &= 63; return n ? ((x << n) | (x >> (64 - n))) : x; }
__device__ __forceinline__ u64 rotr64(u64 x, u32 n) { n &= 63; return n ? ((x >> n) | (x << (64 - n))) : x; }

__device__ __forceinline__ void u64_to_le(u64 v, u8 *b) {
    for (int i = 0; i < 8; i++) b[i] = (u8)(v >> (8 * i));
}
__device__ __forceinline__ u64 le_to_u64(const u8 *b) {
    u64 v = 0;
    for (int i = 0; i < 8; i++) v |= ((u64)b[i]) << (8 * i);
    return v;
}

// The per-round mix from src/veltrishash.rs (one AES round + integer ALU),
// integer-only.
__device__ void vh_mix(u64 acc[8], const u64 v[8], u32 i, const u8 *sbox) {
    u8 state[16], rk[16], res[16];
    u64_to_le(acc[0], state); u64_to_le(acc[1], state + 8);
    u64_to_le(v[0], rk);      u64_to_le(v[1], rk + 8);
    aes_round(state, rk, res, sbox);
    acc[0] = le_to_u64(res);
    acc[1] = le_to_u64(res + 8);

    u32 r = (u32)(acc[0] & 63);
    acc[2] = rotl64(acc[2] + v[2], r);
    acc[3] ^= v[3] * (v[2] | 1ull);
    u64 lo = acc[4] * (v[4] | 1ull);
    u64 hi = __umul64hi(acc[4], (v[4] | 1ull));
    acc[4] = lo;
    acc[5] = rotl64(acc[5] + hi, (u32)(v[5] & 63));
    acc[6] = (acc[6] ^ v[6]) + (u64)i;
    acc[7] = rotr64(acc[7], (u32)(v[7] & 63)) + v[7];
    acc[2] ^= acc[0];
    acc[3] = acc[3] + acc[1];
}

// ---------------------------------------------------------------------------
// Full VeltrisHash for one (job, nonce). `pad` is this context's private
// scratchpad (job->scratchpad_bytes bytes) in global memory.
// ---------------------------------------------------------------------------
__device__ void veltris_fill_pad_device(
    const u8 seed[32], u64 scratchpad_bytes, u8 *pad) {

    const u8 pad_domain[18] = {
        'v','e','l','t','r','i','s','h','a','s','h',
        '-','v','1','-','p','a','d'
    };

    b3_keyed_xof(seed, pad_domain, 18, pad, scratchpad_bytes);
}
__device__ void veltris_finish_hash_device(
    const u8 seed[32], u64 scratchpad_bytes, u32 iterations,
    u8 *pad, u8 out[32], const u8 *sbox) {
    // 4. accumulator (keyed XOF, domain "veltrishash-v1-acc")
    const u8 acc_domain[18] = {'v','e','l','t','r','i','s','h','a','s','h','-','v','1','-','a','c','c'};
    u8 acc_bytes[64];
    b3_keyed_xof(seed, acc_domain, 18, acc_bytes, 64);
    u64 acc[8];
    for (int i = 0; i < 8; i++) acc[i] = le_to_u64(acc_bytes + 8 * i);

    // 5. dependency-chained RMW loop
    u64 num_blocks = scratchpad_bytes / ACCESS_BYTES;
    for (u32 i = 0; i < iterations; i++) {
        u64 off = (acc[0] % num_blocks) * ACCESS_BYTES;
        u8 *p = pad + off;
        u64 v[8];
        // Move the 64-byte block as four 16-byte vectors when it is 16-byte
        // aligned (always, on the economic paths: cudaMalloc bases, pads and
        // offsets are multiples of 64). CUDA devices are little-endian, so each
        // u64 is exactly le_to_u64/u64_to_le of the same 8 bytes. Any other
        // alignment keeps the byte-wise path, so no caller gains a requirement.
        if ((reinterpret_cast<uintptr_t>(p) & 15u) == 0) {
            ulonglong2 *q = reinterpret_cast<ulonglong2 *>(p);
            for (int k = 0; k < 4; k++) { ulonglong2 w = q[k]; v[2 * k] = w.x; v[2 * k + 1] = w.y; }
            vh_mix(acc, v, i, sbox);
            for (int k = 0; k < 4; k++)
                q[k] = make_ulonglong2(acc[2 * k] ^ v[2 * k], acc[2 * k + 1] ^ v[2 * k + 1]);
        } else {
            for (int k = 0; k < 8; k++) v[k] = le_to_u64(p + 8 * k);
            vh_mix(acc, v, i, sbox);
            for (int k = 0; k < 8; k++) u64_to_le(acc[k] ^ v[k], p + 8 * k);
        }
    }

    // 6. finalize: BLAKE3("veltrishash-v1-final" | acc_final | BLAKE3(pad))
    u8 acc_final[64];
    for (int i = 0; i < 8; i++) u64_to_le(acc[i], acc_final + 8 * i);
    u8 pad_digest[32];
    b3_hash(pad, scratchpad_bytes, pad_digest);

    const u8 final_domain[20] = {'v','e','l','t','r','i','s','h','a','s','h','-','v','1','-','f','i','n','a','l'};
    u8 final_buf[20 + 64 + 32];
    for (int i = 0; i < 20; i++) final_buf[i] = final_domain[i];
    for (int i = 0; i < 64; i++) final_buf[20 + i] = acc_final[i];
    for (int i = 0; i < 32; i++) final_buf[84 + i] = pad_digest[i];
    b3_hash(final_buf, 116, out);
}


__device__ void veltris_hash_from_seed_device(
    const u8 seed[32], u64 scratchpad_bytes, u32 iterations,
    u8 *pad, u8 out[32], const u8 *sbox) {

    veltris_fill_pad_device(seed, scratchpad_bytes, pad);

    veltris_finish_hash_device(
        seed, scratchpad_bytes, iterations, pad, out, sbox);
}

__device__ void veltris_hash_device(const VhJob *job, u64 nonce, u8 *pad, u8 out[32],
                                    const u8 *sbox) {
    // 1. per_block_key = BLAKE3(magic_LE | height_LE | prev | merkle)
    u8 key_buf[76];
    key_buf[0] = (u8)job->network_magic; key_buf[1] = (u8)(job->network_magic >> 8);
    key_buf[2] = (u8)(job->network_magic >> 16); key_buf[3] = (u8)(job->network_magic >> 24);
    u64_to_le(job->height, key_buf + 4);
    for (int i = 0; i < 32; i++) key_buf[12 + i] = job->prev_commit[i];
    for (int i = 0; i < 32; i++) key_buf[44 + i] = job->merkle_commit[i];
    u8 per_block_key[32];
    b3_hash(key_buf, 76, per_block_key);

    // 2. seed = BLAKE3(per_block_key | timestamp_LE | nonce_LE)
    u8 seed_buf[48];
    for (int i = 0; i < 32; i++) seed_buf[i] = per_block_key[i];
    u64_to_le(job->timestamp, seed_buf + 32);
    u64_to_le(nonce, seed_buf + 40);
    u8 seed[32];
    b3_hash(seed_buf, 48, seed);

    veltris_hash_from_seed_device(
        seed, job->scratchpad_bytes, job->iterations, pad, out, sbox);
}
// Count leading zero hex digits of a 32-byte digest (each byte = 2 hex digits).
__device__ u32 leading_zero_hex(const u8 d[32]) {
    u32 zeros = 0;
    for (int i = 0; i < 32; i++) {
        u8 hi = d[i] >> 4, lo = d[i] & 0xf;
        if (hi == 0) { zeros++; } else break;
        if (lo == 0) { zeros++; } else break;
    }
    return zeros;
}

// ---------------------------------------------------------------------------
// Kernels
// ---------------------------------------------------------------------------

// One-shot single hash (tests). Warp 0, lane 0 only.
__global__ void vh_hash_one_kernel(VhJob job, u64 nonce, u8 *pad, u8 *out_digest) {
    __shared__ u8 sbox[256];
    load_shared_sbox(sbox);
    if (threadIdx.x != 0 || blockIdx.x != 0) return;
    veltris_hash_device(&job, nonce, pad, out_digest, sbox);
}

// Economic consensus seed-based hashing kernel.
__global__ void vh_hash_seed_kernel(
    const u8 *seed, u64 scratchpad_bytes, u32 iterations,
    u8 *pad, u8 *out_digest) {
    __shared__ u8 sbox[256];
    load_shared_sbox(sbox);
    if (threadIdx.x != 0 || blockIdx.x != 0) return;
    veltris_hash_from_seed_device(
        seed, scratchpad_bytes, iterations, pad, out_digest, sbox);
}

__global__ void vh_parallel_pad_kernel(
    u32 network_magic,
    const u8 *header92,
    u64 nonce_start,
    u32 count,
    u64 scratchpad_bytes,
    u8 *pads) {

    // One CUDA block (32 threads) per nonce.
    u32 idx = blockIdx.x;
    u32 lane = threadIdx.x;

    if (idx >= count || lane >= 32) return;

    u8 preimage[96];

    for (int i = 0; i < 4; i++)
        preimage[i] = (u8)(network_magic >> (8 * i));

    for (int i = 0; i < 92; i++)
        preimage[4 + i] = header92[i];

    u64 nonce = nonce_start + (u64)idx;
    u64_to_le(nonce, preimage + 88);

    u8 seed[32];
    b3_hash(preimage, 96, seed);

    const u8 domain[18] = {
        'v','e','l','t','r','i','s','h','a','s','h',
        '-','v','1','-','p','a','d'
    };

    u32 key[8];
    for (int i = 0; i < 8; i++) {
        key[i] =
            (u32)seed[4 * i] |
            ((u32)seed[4 * i + 1] << 8) |
            ((u32)seed[4 * i + 2] << 16) |
            ((u32)seed[4 * i + 3] << 24);
    }

    u32 block[16];
    b3_load_block(domain, 18, block);

    const u32 flags =
        B3_KEYED_HASH | B3_CHUNK_START |
        B3_CHUNK_END | B3_ROOT;

    u8 *pad = pads + (u64)idx * scratchpad_bytes;
    u64 blocks = (scratchpad_bytes + 63) / 64;

    for (u64 counter = lane; counter < blocks; counter += 32) {
        u32 output[16];

        b3_compress(
            key, block, counter, 18, flags, output);

        u64 offset = counter * 64;

        for (int w = 0; w < 16; w++) {
            u32 word = output[w];

            for (int b = 0; b < 4; b++) {
                u64 position = offset + (u64)w * 4 + b;

                if (position < scratchpad_bytes)
                    pad[position] = (u8)(word >> (8 * b));
            }
        }
    }
}
__global__ void vh_parallel_finish_kernel(
    u32 network_magic,
    const u8 *header92,
    u64 nonce_start,
    u32 count,
    u64 scratchpad_bytes,
    u32 iterations,
    u8 *pads,
    u8 *out_digests) {

    __shared__ u8 sbox[256];
    load_shared_sbox(sbox);

    u32 idx = blockIdx.x * blockDim.x + threadIdx.x;

    if (idx >= count) return;

    u8 preimage[96];

    for (int i = 0; i < 4; i++)
        preimage[i] = (u8)(network_magic >> (8 * i));

    for (int i = 0; i < 92; i++)
        preimage[4 + i] = header92[i];

    u64 nonce = nonce_start + (u64)idx;
    u64_to_le(nonce, preimage + 88);

    u8 seed[32];
    b3_hash(preimage, 96, seed);

    u8 *pad = pads + (u64)idx * scratchpad_bytes;

    veltris_finish_hash_device(
        seed,
        scratchpad_bytes,
        iterations,
        pad,
        out_digests + (u64)idx * 32,
        sbox);
}
// Economic consensus batch hashing.
// Each active thread hashes one canonical block-header nonce.
__global__ void vh_economic_batch_kernel(
    u32 network_magic,
    const u8 *header92,
    u64 nonce_start,
    u32 count,
    u64 scratchpad_bytes,
    u32 iterations,
    u8 *pads,
    u8 *out_digests) {

    __shared__ u8 sbox[256];
    load_shared_sbox(sbox);

    u32 idx = blockIdx.x * blockDim.x + threadIdx.x;
    if (idx >= count) return;

    u8 preimage[96];

    // Network magic: little-endian.
    for (int i = 0; i < 4; i++) {
        preimage[i] = (u8)(network_magic >> (8 * i));
    }

    // Copy canonical header.
    for (int i = 0; i < 92; i++) {
        preimage[4 + i] = header92[i];
    }

    // Replace nonce at canonical header offset 84.
    u64 nonce = nonce_start + (u64)idx;
    u64_to_le(nonce, preimage + 4 + 84);

    // Economic consensus seed.
    u8 seed[32];
    b3_hash(preimage, 96, seed);

    // Each thread owns an independent scratchpad.
    u8 *pad = pads + (u64)idx * scratchpad_bytes;

    veltris_hash_from_seed_device(
        seed,
        scratchpad_bytes,
        iterations,
        pad,
        out_digests + (u64)idx * 32,
        sbox);
}
// Warp-per-hash search. Each warp owns one context/scratchpad; lane 0 drives the
// pipeline (prototype). Grid-stride over the nonce batch.
__global__ void vh_search_kernel(VhJob job, u64 nonce_start, u64 count, u32 contexts,
                                 u32 target_zeros, u8 *pads, u64 *found_nonce,
                                 u8 *found_digest, int *found_flag) {
    __shared__ u8 sbox[256];
    load_shared_sbox(sbox);
    u32 global_thread = blockIdx.x * blockDim.x + threadIdx.x;
    u32 warp = global_thread >> 5;
    u32 lane = threadIdx.x & 31u;
    if (warp >= contexts || lane != 0) return;

    u8 *pad = pads + (u64)warp * job.scratchpad_bytes;
    for (u64 k = warp; k < count; k += contexts) {
        if (*found_flag) return;
        u64 nonce = nonce_start + k;
        u8 digest[32];
        veltris_hash_device(&job, nonce, pad, digest, sbox);
        if (leading_zero_hex(digest) >= target_zeros) {
            if (atomicCAS(found_flag, 0, 1) == 0) {
                *found_nonce = nonce;
                for (int i = 0; i < 32; i++) found_digest[i] = digest[i];
            }
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Host C ABI
// ---------------------------------------------------------------------------
static int g_device = -1;

// Coordinates economic GPU contexts with CUDA device shutdown.
// All participating operations must acquire this mutex.
static std::mutex g_cuda_lifecycle_mutex;
static unsigned int g_active_economic_contexts = 0;

// Reusable allocations for one economic GPU mining context.
struct VhEconomicContext {
    int device;
    u32 max_count;
    u64 scratchpad_bytes;
    u8 *d_header;
    u8 *d_pads;
    u8 *d_out;
};

static int map_err(cudaError_t e) {
    switch (e) {
        case cudaSuccess: return VH_OK;
        case cudaErrorMemoryAllocation: return VH_ERR_OOM;
        case cudaErrorDevicesUnavailable:
        case cudaErrorDeviceUninitialized:
        case cudaErrorContextIsDestroyed:
        case cudaErrorIllegalAddress:
        case cudaErrorLaunchFailure:
        case cudaErrorLaunchTimeout: return VH_ERR_DEVICE_LOST;
        default: return VH_ERR_LAUNCH;
    }
}

extern "C" int vh_cuda_device_count(void) {
    int n = 0;
    cudaError_t e = cudaGetDeviceCount(&n);
    if (e != cudaSuccess) return VH_ERR_NO_DEVICE;
    return n;
}

extern "C" int vh_cuda_device_info(int index, VhDeviceInfo *out) {
    if (!out) return VH_ERR_ARGS;
    cudaDeviceProp prop;
    if (cudaGetDeviceProperties(&prop, index) != cudaSuccess) return VH_ERR_NO_DEVICE;
    memset(out, 0, sizeof(*out));
    strncpy(out->name, prop.name, sizeof(out->name) - 1);
    out->major = prop.major;
    out->minor = prop.minor;
    out->total_mem = prop.totalGlobalMem;
    out->temperature_c = -1; // NVML would provide this; nvidia-smi fills it host-side
    size_t freeb = 0, totalb = 0;
    if (cudaSetDevice(index) == cudaSuccess && cudaMemGetInfo(&freeb, &totalb) == cudaSuccess) {
        out->free_mem = freeb;
        out->total_mem = totalb;
    }
    return VH_OK;
}

extern "C" int vh_cuda_init(int index) {
    cudaError_t e = cudaSetDevice(index);
    if (e != cudaSuccess) return VH_ERR_NO_DEVICE;
    g_device = index;
    return VH_OK;
}

// Whether every GPU path can hash a scratchpad of this size: a whole number of
// 64-byte blocks (the CPU reference's own requirement), at most the 32 MiB tier.
// Sizes reach the legacy entry points from a node's mining template, so a zero
// or ragged size must be refused here rather than divide by zero on the device.
static bool valid_scratchpad(u64 bytes) {
    return bytes >= ACCESS_BYTES && bytes % ACCESS_BYTES == 0 &&
           bytes <= VH_MAX_SCRATCHPAD_BYTES;
}

extern "C" int vh_cuda_hash_one(const VhJob *job, u64 nonce, u8 out_digest[32]) {
    if (!job || !out_digest || !valid_scratchpad(job->scratchpad_bytes)) return VH_ERR_ARGS;
    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);
    u8 *pad = nullptr, *d_out = nullptr;
    if (cudaMalloc(&pad, job->scratchpad_bytes) != cudaSuccess) return VH_ERR_OOM;
    if (cudaMalloc(&d_out, 32) != cudaSuccess) { cudaFree(pad); return VH_ERR_OOM; }
    vh_hash_one_kernel<<<1, 32>>>(*job, nonce, pad, d_out);
    cudaError_t e = cudaGetLastError();
    if (e == cudaSuccess) e = cudaDeviceSynchronize();
    if (e == cudaSuccess) e = cudaMemcpy(out_digest, d_out, 32, cudaMemcpyDeviceToHost);
    cudaFree(pad);
    cudaFree(d_out);
    return map_err(e);
}

extern "C" int vh_cuda_hash_seed(
    const u8 seed[32], u64 scratchpad_bytes,
    u32 iterations, u8 out_digest[32]) {

    if (!seed || !out_digest || iterations == 0 ||
        scratchpad_bytes < ACCESS_BYTES ||
        scratchpad_bytes % ACCESS_BYTES != 0 ||
        scratchpad_bytes > VH_MAX_SCRATCHPAD_BYTES) {
        return VH_ERR_ARGS;
    }

    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);

    u8 *d_seed = nullptr;
    u8 *d_pad = nullptr;
    u8 *d_out = nullptr;

    cudaError_t e = cudaMalloc(&d_seed, 32);
    if (e != cudaSuccess) return map_err(e);

    e = cudaMalloc(&d_pad, (size_t)scratchpad_bytes);
    if (e != cudaSuccess) {
        cudaFree(d_seed);
        if (e != cudaSuccess) {
        fprintf(stderr, "Economic CUDA error: %s (%d)\n",
                cudaGetErrorString(e), (int)e);
    }
    return map_err(e);
    }

    e = cudaMalloc(&d_out, 32);
    if (e != cudaSuccess) {
        cudaFree(d_seed);
        cudaFree(d_pad);
        if (e != cudaSuccess) {
        fprintf(stderr, "Economic CUDA error: %s (%d)\n",
                cudaGetErrorString(e), (int)e);
    }
    return map_err(e);
    }

    e = cudaMemcpy(d_seed, seed, 32, cudaMemcpyHostToDevice);

    if (e == cudaSuccess) {
        vh_hash_seed_kernel<<<1, 32>>>(
            d_seed, scratchpad_bytes, iterations, d_pad, d_out);
        e = cudaGetLastError();
    }

    if (e == cudaSuccess) e = cudaDeviceSynchronize();

    if (e == cudaSuccess) {
        e = cudaMemcpy(out_digest, d_out, 32, cudaMemcpyDeviceToHost);
    }

    cudaFree(d_seed);
    cudaFree(d_pad);
    cudaFree(d_out);

    if (e != cudaSuccess) {
        fprintf(stderr, "Economic CUDA error: %s (%d)\n",
                cudaGetErrorString(e), (int)e);
    }
    return map_err(e);
}
extern "C" int vh_cuda_economic_context_create(
    u32 max_count,
    u64 scratchpad_bytes,
    VhEconomicContext **out_context) {

    if (!out_context) return VH_ERR_ARGS;
    *out_context = nullptr;

    if (max_count == 0 || max_count > VH_ECON_MAX_BATCH ||
        scratchpad_bytes < ACCESS_BYTES ||
        scratchpad_bytes % ACCESS_BYTES != 0 ||
        scratchpad_bytes > VH_MAX_SCRATCHPAD_BYTES ||
        (u64)max_count * scratchpad_bytes > 256ULL * 1024 * 1024) {
        return VH_ERR_ARGS;
    }

    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);

    int device = -1;
    cudaError_t e = cudaGetDevice(&device);
    if (e != cudaSuccess) return map_err(e);

    VhEconomicContext *ctx = new (std::nothrow) VhEconomicContext{};
    if (!ctx) return VH_ERR_OOM;

    ctx->device = device;
    ctx->max_count = max_count;
    ctx->scratchpad_bytes = scratchpad_bytes;

    e = cudaMalloc(&ctx->d_header, 92);
    if (e != cudaSuccess) goto failure;

    e = cudaMalloc(
        &ctx->d_pads,
        (size_t)((u64)max_count * scratchpad_bytes));
    if (e != cudaSuccess) goto failure;

    e = cudaMalloc(&ctx->d_out, (size_t)max_count * 32);
    if (e != cudaSuccess) goto failure;

    ++g_active_economic_contexts;
    *out_context = ctx;
    return VH_OK;

failure:
    if (ctx->d_out) cudaFree(ctx->d_out);
    if (ctx->d_pads) cudaFree(ctx->d_pads);
    if (ctx->d_header) cudaFree(ctx->d_header);
    delete ctx;
    return map_err(e);
}
extern "C" void vh_cuda_economic_context_destroy(
    VhEconomicContext *ctx) {

    if (!ctx) return;

    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);

    cudaError_t e = cudaSetDevice(ctx->device);

    if (e == cudaSuccess) {
        if (ctx->d_out) {
            e = cudaFree(ctx->d_out);
            if (e == cudaSuccess) ctx->d_out = nullptr;
        }

        if (e == cudaSuccess && ctx->d_pads) {
            e = cudaFree(ctx->d_pads);
            if (e == cudaSuccess) ctx->d_pads = nullptr;
        }

        if (e == cudaSuccess && ctx->d_header) {
            e = cudaFree(ctx->d_header);
            if (e == cudaSuccess) ctx->d_header = nullptr;
        }
    }

    if (e != cudaSuccess) {
        // A failed free means the CUDA context is already broken (a sticky
        // error such as an illegal address or watchdog timeout). The handle is
        // gone either way, and only a device reset can recover the device, so
        // stop counting it: otherwise vh_cuda_shutdown would refuse that reset
        // for the life of the process.
        fprintf(stderr,
                "CUDA economic context cleanup failed: %s (device needs reset)\n",
                cudaGetErrorString(e));
    }

    if (g_active_economic_contexts > 0) {
        --g_active_economic_contexts;
    }

    delete ctx;
}
extern "C" int vh_cuda_economic_context_hash(
    VhEconomicContext *ctx,
    u32 network_magic,
    const u8 header92[92],
    u64 nonce_start,
    u32 count,
    u32 iterations,
    u8 *out_digests) {

    if (!ctx || !header92 || !out_digests ||
        count == 0 || count > VH_ECON_MAX_BATCH ||
        iterations == 0 ||
        nonce_start > (~0ULL) - (u64)(count - 1)) {
        return VH_ERR_ARGS;
    }

    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);

    if (count > ctx->max_count) return VH_ERR_ARGS;

    cudaError_t e = cudaSetDevice(ctx->device);
    if (e != cudaSuccess) return map_err(e);

    e = cudaMemcpy(
        ctx->d_header,
        header92,
        92,
        cudaMemcpyHostToDevice);
    if (e != cudaSuccess) return map_err(e);

    vh_parallel_pad_kernel<<<count, 32>>>(
        network_magic, ctx->d_header, nonce_start, count,
        ctx->scratchpad_bytes, ctx->d_pads);

    e = cudaGetLastError();
    if (e != cudaSuccess) return map_err(e);

    vh_parallel_finish_kernel<<<1, VH_ECON_MAX_BATCH>>>(
        network_magic, ctx->d_header, nonce_start, count,
        ctx->scratchpad_bytes, iterations, ctx->d_pads, ctx->d_out);

    e = cudaGetLastError();
    if (e != cudaSuccess) return map_err(e);

    e = cudaDeviceSynchronize();
    if (e != cudaSuccess) return map_err(e);

    e = cudaMemcpy(
        out_digests,
        ctx->d_out,
        (size_t)count * 32,
        cudaMemcpyDeviceToHost);

    return map_err(e);
}
extern "C" int vh_cuda_hash_economic_batch(
    u32 network_magic,
    const u8 header92[92],
    u64 nonce_start,
    u32 count,
    u64 scratchpad_bytes,
    u32 iterations,
    u8 *out_digests) {

    if (!header92 || !out_digests || count == 0 || count > VH_ECON_MAX_BATCH ||
        iterations == 0 ||
        scratchpad_bytes < ACCESS_BYTES ||
        scratchpad_bytes % ACCESS_BYTES != 0 ||
        scratchpad_bytes > VH_MAX_SCRATCHPAD_BYTES ||
        nonce_start > (~0ULL) - (u64)(count - 1)) {
        return VH_ERR_ARGS;
    }

    const u64 total_pad = (u64)count * scratchpad_bytes;
    if (total_pad > 256ULL * 1024 * 1024) return VH_ERR_ARGS;

    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);

    u8 *d_header = nullptr;
    u8 *d_pads = nullptr;
    u8 *d_out = nullptr;
    cudaError_t e = cudaSuccess;

    e = cudaMalloc(&d_header, 92);
    if (e != cudaSuccess) goto cleanup;

    e = cudaMalloc(&d_pads, (size_t)total_pad);
    if (e != cudaSuccess) goto cleanup;

    e = cudaMalloc(&d_out, (size_t)count * 32);
    if (e != cudaSuccess) goto cleanup;

    e = cudaMemcpy(d_header, header92, 92, cudaMemcpyHostToDevice);
    if (e != cudaSuccess) goto cleanup;

    vh_parallel_pad_kernel<<<count, 32>>>(
        network_magic, d_header, nonce_start, count,
        scratchpad_bytes, d_pads);

    e = cudaGetLastError();
    if (e != cudaSuccess) goto cleanup;

    vh_parallel_finish_kernel<<<1, VH_ECON_MAX_BATCH>>>(
        network_magic, d_header, nonce_start, count,
        scratchpad_bytes, iterations, d_pads, d_out);

    e = cudaGetLastError();
    if (e != cudaSuccess) goto cleanup;

    e = cudaDeviceSynchronize();
    if (e != cudaSuccess) goto cleanup;

    e = cudaMemcpy(
        out_digests, d_out, (size_t)count * 32,
        cudaMemcpyDeviceToHost);

cleanup:
    if (d_header) cudaFree(d_header);
    if (d_pads) cudaFree(d_pads);
    if (d_out) cudaFree(d_out);

    if (e != cudaSuccess) {
        fprintf(stderr, "Economic batch CUDA error: %s (%d)\n",
                cudaGetErrorString(e), (int)e);
    }

    return map_err(e);
}
extern "C" int vh_cuda_search(const VhJob *job, u64 nonce_start, u64 count, u32 contexts,
                              u32 target_zeros, u64 *out_nonce, u8 out_digest[32],
                              u64 *out_hashes) {
    if (!job || !out_nonce || !out_digest || !out_hashes || contexts == 0 ||
        !valid_scratchpad(job->scratchpad_bytes)) {
        return VH_ERR_ARGS;
    }
    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);
    u8 *pads = nullptr, *d_digest = nullptr;
    u64 *d_nonce = nullptr;
    int *d_flag = nullptr;
    size_t pad_total = (size_t)contexts * (size_t)job->scratchpad_bytes;
    if (cudaMalloc(&pads, pad_total) != cudaSuccess) return VH_ERR_OOM;
    if (cudaMalloc(&d_nonce, sizeof(u64)) != cudaSuccess) { cudaFree(pads); return VH_ERR_OOM; }
    if (cudaMalloc(&d_digest, 32) != cudaSuccess) { cudaFree(pads); cudaFree(d_nonce); return VH_ERR_OOM; }
    if (cudaMalloc(&d_flag, sizeof(int)) != cudaSuccess) {
        cudaFree(pads); cudaFree(d_nonce); cudaFree(d_digest); return VH_ERR_OOM;
    }
    // Every CUDA call is checked: an unchecked flag reset or copy could report a
    // stale "found" flag, nonce or digest from device memory as a fresh result.
    cudaError_t e = cudaMemset(d_flag, 0, sizeof(int));

    int threads = 128;                       // 4 warps/block
    int warps_per_block = threads / 32;
    int blocks = (int)((contexts + warps_per_block - 1) / warps_per_block);
    if (e == cudaSuccess) {
        vh_search_kernel<<<blocks, threads>>>(*job, nonce_start, count, contexts, target_zeros,
                                              pads, d_nonce, d_digest, d_flag);
        e = cudaGetLastError();
    }
    if (e == cudaSuccess) e = cudaDeviceSynchronize();

    int flag = 0;
    if (e == cudaSuccess) e = cudaMemcpy(&flag, d_flag, sizeof(int), cudaMemcpyDeviceToHost);
    if (e == cudaSuccess && flag) e = cudaMemcpy(out_nonce, d_nonce, sizeof(u64), cudaMemcpyDeviceToHost);
    if (e == cudaSuccess && flag) e = cudaMemcpy(out_digest, d_digest, 32, cudaMemcpyDeviceToHost);

    int result;
    if (e == cudaSuccess) {
        *out_hashes = count;
        result = flag ? 1 : 0;
    } else {
        result = map_err(e);
    }
    cudaFree(pads);
    cudaFree(d_nonce);
    cudaFree(d_digest);
    cudaFree(d_flag);
    return result;
}

extern "C" void vh_cuda_shutdown(void) {
    std::lock_guard<std::mutex> lock(g_cuda_lifecycle_mutex);

    // Never reset a device while economic contexts own GPU memory.
    if (g_active_economic_contexts != 0) {
        fprintf(stderr,
                "CUDA shutdown deferred: %u economic contexts active\n",
                g_active_economic_contexts);
        return;
    }

    if (g_device >= 0) {
        cudaDeviceReset();
        g_device = -1;
    }
}

// CUDA runtime version (e.g. 13030 for 13.3), or 0 on error.
extern "C" int vh_cuda_runtime_version(void) {
    int v = 0;
    if (cudaRuntimeGetVersion(&v) != cudaSuccess) return 0;
    return v;
}
