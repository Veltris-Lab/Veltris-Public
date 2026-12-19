#![cfg(cuda)]

use std::sync::atomic::AtomicBool;
use std::time::Instant;

use veltris::block_template::{GrindOutcome, MiningTemplate, grind};
use veltris::economic_gpu::grind_gpu;
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

#[test]
#[ignore = "performance benchmark; run with --ignored"]
fn benchmark_full_parameter_mining() {
    const HASHES: u64 = 64;
    let stop = AtomicBool::new(false);

    for mib in [8usize, 16usize] {
        let mining = MiningTemplate {
            height: 1,
            prev_hash: [0x11; 32],
            merkle_root: [0x22; 32],
            timestamp: 1_800_000_000,
            nbits: 0x2000ffff,
            target: U256::ZERO,
            network_magic: 0x564C_5443,
            pow_params: VeltrisHashParams::new(mib * 1024 * 1024, 524_288),
        };

        let cpu_start = Instant::now();
        let cpu = grind(&mining, 1000, HASHES, &stop);
        let cpu_seconds = cpu_start.elapsed().as_secs_f64();

        let gpu_start = Instant::now();
        let gpu = grind_gpu(&mining, 1000, HASHES, &stop).expect("GPU mining failed");
        let gpu_seconds = gpu_start.elapsed().as_secs_f64();

        assert!(matches!(cpu, GrindOutcome::Exhausted { hashes: HASHES }));
        assert!(matches!(gpu, GrindOutcome::Exhausted { hashes: HASHES }));

        println!(
            "{mib} MiB: CPU {:.2} H/s | GPU {:.2} H/s | GPU/CPU {:.2}x",
            HASHES as f64 / cpu_seconds,
            HASHES as f64 / gpu_seconds,
            cpu_seconds / gpu_seconds
        );
    }
}
