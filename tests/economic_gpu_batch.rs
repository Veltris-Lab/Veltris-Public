#![cfg(cuda)]

use veltris::block_validation::header_pow_hash;
use veltris::economic_gpu::hash_nonce_batch_gpu;
use veltris::header::CanonicalHeader;
use veltris::veltrishash::VeltrisHashParams;

#[test]
fn economic_gpu_batch_matches_cpu() {
    let magic = 0x564C_5443u32;
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    };

    let start_nonce = 1000u64;
    let count = 128u32;

    let gpu_hashes = hash_nonce_batch_gpu(magic, &header.serialize(), start_nonce, count, &params)
        .expect("GPU batch hashing failed");

    assert_eq!(gpu_hashes.len(), count as usize);

    for i in 0..count {
        let nonce = start_nonce + u64::from(i);
        let mut candidate = header;
        candidate.nonce = nonce;

        let cpu_hash = header_pow_hash(magic, &candidate.serialize(), &params);

        assert_eq!(
            gpu_hashes[i as usize], cpu_hash,
            "GPU/CPU mismatch at nonce {nonce}"
        );
    }

    println!("All 128 economic GPU hashes match CPU consensus.");
}

#[test]
#[ignore = "performance benchmark; run with --ignored"]
fn economic_gpu_batch_benchmark() {
    use std::time::Instant;

    let magic = 0x564C_5443u32;
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    };

    let batches = 20u64;
    let count = 128u32;

    // Warm up the GPU before measuring.
    hash_nonce_batch_gpu(magic, &header.serialize(), 0, count, &params).expect("GPU warmup failed");

    let start = Instant::now();

    for batch in 0..batches {
        hash_nonce_batch_gpu(
            magic,
            &header.serialize(),
            batch * u64::from(count),
            count,
            &params,
        )
        .expect("GPU benchmark batch failed");
    }

    let elapsed = start.elapsed();
    let total_hashes = batches * u64::from(count);
    let hash_rate = total_hashes as f64 / elapsed.as_secs_f64();

    println!("GPU hashes completed: {total_hashes}");
    println!("GPU elapsed time: {elapsed:?}");
    println!("GPU hash rate: {hash_rate:.2} H/s");
}

#[test]
#[ignore = "performance benchmark; run with --ignored"]
fn economic_cpu_baseline_benchmark() {
    use std::time::Instant;

    let magic = 0x564C_5443u32;
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let mut header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    };

    let total_hashes = 128u64;

    // Warm up CPU hashing.
    let _ = header_pow_hash(magic, &header.serialize(), &params);

    let start = Instant::now();

    for nonce in 0..total_hashes {
        header.nonce = nonce;
        let _ = std::hint::black_box(header_pow_hash(magic, &header.serialize(), &params));
    }

    let elapsed = start.elapsed();
    let hash_rate = total_hashes as f64 / elapsed.as_secs_f64();

    println!("CPU hashes completed: {total_hashes}");
    println!("CPU elapsed time: {elapsed:?}");
    println!("CPU hash rate: {hash_rate:.2} H/s");
}

#[test]
fn economic_gpu_reusable_context_matches_cpu() {
    use veltris::economic_gpu::GpuEconomicContext;

    let magic = 0x564C_5443u32;
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    };

    let mut context =
        GpuEconomicContext::new(128, &params).expect("Reusable GPU context creation failed");

    for batch in 0..3u64 {
        let start_nonce = 1000 + batch * 128;

        let gpu_hashes = context
            .hash_batch(magic, &header.serialize(), start_nonce, 128)
            .expect("Reusable GPU hashing failed");

        assert_eq!(gpu_hashes.len(), 128);

        for (index, gpu_hash) in gpu_hashes.iter().enumerate() {
            let nonce = start_nonce + index as u64;

            let mut candidate = header;
            candidate.nonce = nonce;

            let cpu_hash = header_pow_hash(magic, &candidate.serialize(), &params);

            assert_eq!(
                *gpu_hash, cpu_hash,
                "Reusable GPU/CPU mismatch at nonce {nonce}"
            );
        }
    }

    println!("All 384 reusable GPU hashes match CPU consensus.");
}

#[test]
#[ignore = "performance benchmark; run with --ignored"]
fn economic_gpu_reusable_context_benchmark() {
    use std::time::Instant;
    use veltris::economic_gpu::GpuEconomicContext;

    let magic = 0x564C_5443u32;
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    };

    let batches = 20u64;
    let count = 128u32;

    let mut context = GpuEconomicContext::new(count, &params).expect("GPU context creation failed");

    context
        .hash_batch(magic, &header.serialize(), 0, count)
        .expect("GPU warmup failed");

    let start = Instant::now();

    for batch in 0..batches {
        let nonce = batch * u64::from(count);

        let hashes = context
            .hash_batch(magic, &header.serialize(), nonce, count)
            .expect("Reusable GPU benchmark failed");

        std::hint::black_box(hashes);
    }

    let elapsed = start.elapsed();
    let total_hashes = batches * u64::from(count);
    let hash_rate = total_hashes as f64 / elapsed.as_secs_f64();

    println!("Reusable GPU hashes completed: {total_hashes}");
    println!("Reusable GPU elapsed time: {elapsed:?}");
    println!("Reusable GPU hash rate: {hash_rate:.2} H/s");
}
