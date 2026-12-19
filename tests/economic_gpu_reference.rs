#![cfg(cuda)]

use veltris::economic_gpu::hash_seed_gpu;
use veltris::veltrishash::{VeltrisHashParams, veltris_hash_from_seed};

#[test]
fn economic_cuda_matches_cpu() {
    let seed: [u8; 32] = std::array::from_fn(|i| i as u8);
    let params = VeltrisHashParams::new(256 * 1024, 4096);

    let cpu = veltris_hash_from_seed(&seed, &params);
    let gpu = hash_seed_gpu(&seed, &params).expect("Economic CUDA hashing must succeed");

    assert_eq!(gpu, cpu, "Economic CUDA and CPU hashes differ");

    println!("Economic CUDA hash matches Rust CPU consensus!");
}
