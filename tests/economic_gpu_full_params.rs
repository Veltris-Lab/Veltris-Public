#![cfg(cuda)]

use veltris::economic_gpu::hash_seed_gpu;
use veltris::veltrishash::{VeltrisHashParams, veltris_hash_from_seed};

#[test]
fn gpu_matches_cpu_at_minimum_conforming_parameters() {
    let seed: [u8; 32] = std::array::from_fn(|i| i as u8);

    let params = VeltrisHashParams::new(8 * 1024 * 1024, 524_288);

    let cpu = veltris_hash_from_seed(&seed, &params);

    let gpu = hash_seed_gpu(&seed, &params).expect("GPU hashing failed");

    assert_eq!(gpu, cpu, "GPU and CPU disagree at full mining parameters");

    println!("Full-size CPU/GPU consensus hash comparison passed.");
}
