#![cfg(cuda)]

//! GPU/CPU equivalence cases the other economic GPU suites do not reach.
//!
//! Every digest the GPU returns is compared with the CPU consensus hash
//! (`header_pow_hash` / `veltris_hash_from_seed`); nothing here is a frozen
//! value, so these tests stay valid for any kernel change that keeps the hash.

use veltris::block_validation::header_pow_hash;
use veltris::economic_gpu::{GpuEconomicContext, hash_nonce_batch_gpu, hash_seed_gpu};
use veltris::header::CanonicalHeader;
use veltris::veltrishash::{VeltrisHashParams, veltris_hash_from_seed};

const MAGIC: u32 = 0x564C_5443;

fn header() -> CanonicalHeader {
    CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    }
}

/// The CPU consensus digest of `header` with `nonce`.
fn cpu_hash(header: &CanonicalHeader, nonce: u64, params: &VeltrisHashParams) -> [u8; 32] {
    let mut h = *header;
    h.nonce = nonce;
    header_pow_hash(MAGIC, &h.serialize(), params)
}

/// Pads that are not a whole number of 1 KiB BLAKE3 chunks: a lone partial
/// chunk, an exact chunk, and 2, 3, 5, 7 and 33 chunks with a partial last one.
/// The odd chunk counts exercise the final fold of the subtree stack into the
/// rightmost chunk, which a power-of-two pad never reaches.
#[test]
fn partial_blake3_chunks_match_cpu() {
    let sizes = [64usize, 960, 1024, 1088, 2112, 4160, 6208, 32 * 1024 + 64];
    let seed: [u8; 32] = std::array::from_fn(|i| (i * 7 + 3) as u8);
    let h = header();
    for bytes in sizes {
        for iterations in [1u32, 64] {
            let params = VeltrisHashParams::new(bytes, iterations);

            // The single-thread seed kernel (keyed XOF fill).
            let gpu = hash_seed_gpu(&seed, &params).expect("GPU seed hash");
            assert_eq!(
                gpu,
                veltris_hash_from_seed(&seed, &params),
                "seed path, {bytes} B pad, {iterations} iterations"
            );

            // The batch path (parallel pad fill, then the finish kernel).
            let start = 7u64;
            let gpu = hash_nonce_batch_gpu(MAGIC, &h.serialize(), start, 3, &params)
                .expect("GPU batch hash");
            for (i, digest) in gpu.iter().enumerate() {
                let nonce = start + i as u64;
                assert_eq!(
                    *digest,
                    cpu_hash(&h, nonce, &params),
                    "batch path, {bytes} B pad, {iterations} iterations, nonce {nonce}"
                );
            }
        }
    }
}

/// One context reused for batches of different sizes, nonces and headers. A
/// full batch writes every output slot first; each later, smaller batch must
/// return exactly its own digests and nothing left over from an earlier one.
#[test]
fn reused_context_with_smaller_later_batches_matches_cpu() {
    let params = VeltrisHashParams::new(256 * 1024, 4096);
    let mut ctx = GpuEconomicContext::new(128, &params).expect("GPU context");

    let plan: [(u64, u32); 6] = [
        (1_000, 128),
        (5_000, 5),
        (9_000, 1),
        (12_000, 127),
        (u64::MAX - 2, 3),
        (20_000, 128),
    ];
    for (k, (start, count)) in plan.into_iter().enumerate() {
        // A different header each time, so a stale header upload would show.
        let mut h = header();
        h.timestamp += k as u64;
        let got = ctx
            .hash_batch(MAGIC, &h.serialize(), start, count)
            .expect("GPU context batch");
        assert_eq!(got.len(), count as usize, "batch {k}: digest count");
        for (i, digest) in got.iter().enumerate() {
            let nonce = start + i as u64;
            assert_eq!(
                *digest,
                cpu_hash(&h, nonce, &params),
                "batch {k} ({count} nonces from {start}): nonce {nonce}"
            );
        }
    }

    // Out-of-range requests are refused, not truncated, and leave the context
    // usable.
    let ser = header().serialize();
    assert!(ctx.hash_batch(MAGIC, &ser, 0, 0).is_err(), "count 0");
    assert!(
        ctx.hash_batch(MAGIC, &ser, 0, 129).is_err(),
        "count above capacity"
    );
    assert!(
        ctx.hash_batch(MAGIC, &ser, u64::MAX, 2).is_err(),
        "nonce overflow"
    );
    let after = ctx
        .hash_batch(MAGIC, &ser, 42, 2)
        .expect("context still usable");
    assert_eq!(after[0], cpu_hash(&header(), 42, &params));
    assert_eq!(after[1], cpu_hash(&header(), 43, &params));
}

/// The largest pad the GPU path accepts: addressing beyond 16 MiB and a
/// 32 768-chunk BLAKE3 tree. Iterations are reduced so each launch stays far
/// below the Windows display watchdog; the size is what is under test here.
#[test]
fn thirty_two_mib_scratchpad_matches_cpu() {
    let params = VeltrisHashParams::new(32 * 1024 * 1024, 4096);
    let h = header();

    let seed: [u8; 32] = std::array::from_fn(|i| i as u8);
    assert_eq!(
        hash_seed_gpu(&seed, &params).expect("GPU seed hash"),
        veltris_hash_from_seed(&seed, &params),
        "seed path, 32 MiB"
    );

    // Through a context, as mining uses it: 8 x 32 MiB is the 256 MiB limit.
    let mut ctx = GpuEconomicContext::new(8, &params).expect("GPU context");
    let start = 77u64;
    let got = ctx
        .hash_batch(MAGIC, &h.serialize(), start, 2)
        .expect("GPU context batch");
    for (i, digest) in got.iter().enumerate() {
        let nonce = start + i as u64;
        assert_eq!(
            *digest,
            cpu_hash(&h, nonce, &params),
            "32 MiB, nonce {nonce}"
        );
    }
}
