#![cfg(cuda)]

use veltris::block_validation::header_pow_hash;
use veltris::economic_gpu::hash_nonce_batch_gpu;
use veltris::header::CanonicalHeader;
use veltris::veltrishash::VeltrisHashParams;

#[test]
fn full_parameter_parallel_gpu_batch_matches_cpu() {
    let magic = 0x564C_5443u32;
    let params = VeltrisHashParams::new(8 * 1024 * 1024, 524_288);

    let header = CanonicalHeader {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        nonce: 0,
    };

    let start_nonce = 1000u64;
    let count = 4u32;

    let gpu_hashes = hash_nonce_batch_gpu(magic, &header.serialize(), start_nonce, count, &params)
        .expect("Full-size GPU batch hashing failed");

    assert_eq!(gpu_hashes.len(), count as usize);

    for i in 0..count {
        let nonce = start_nonce + u64::from(i);
        let mut candidate = header;
        candidate.nonce = nonce;

        let cpu_hash = header_pow_hash(magic, &candidate.serialize(), &params);

        assert_eq!(
            gpu_hashes[i as usize], cpu_hash,
            "Full-size GPU/CPU mismatch at nonce {nonce}"
        );
    }

    println!("All 4 full-parameter GPU hashes match CPU consensus.");
}
