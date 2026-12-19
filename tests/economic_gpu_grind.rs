#![cfg(cuda)]

use std::sync::atomic::AtomicBool;
use veltris::block_template::{GrindOutcome, MiningTemplate, grind};
use veltris::economic_gpu::grind_gpu;
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

fn template(target: U256) -> MiningTemplate {
    MiningTemplate {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        target,
        network_magic: 0x564C_5443,
        pow_params: VeltrisHashParams::new(256 * 1024, 4096),
    }
}

#[test]
fn gpu_search_matches_cpu() {
    let stop = AtomicBool::new(false);

    // Case 1: Both miners should find the first nonce.
    let easy = template(U256::MAX);
    let cpu = grind(&easy, 12345, 3, &stop);
    let gpu = grind_gpu(&easy, 12345, 3, &stop).unwrap();

    assert_eq!(format!("{cpu:?}"), format!("{gpu:?}"));
    assert!(matches!(gpu, GrindOutcome::Found { .. }));

    // Case 2: Neither miner should find a valid nonce.
    let hard = template(U256::ZERO);
    let cpu = grind(&hard, 12345, 3, &stop);
    let gpu = grind_gpu(&hard, 12345, 3, &stop).unwrap();

    assert_eq!(format!("{cpu:?}"), format!("{gpu:?}"));
    assert!(matches!(gpu, GrindOutcome::Exhausted { .. }));

    // Case 3: Cancellation must prevent GPU searching.
    stop.store(true, std::sync::atomic::Ordering::Relaxed);

    let gpu = grind_gpu(&easy, 12345, 3, &stop).unwrap();

    assert!(matches!(gpu, GrindOutcome::Interrupted { hashes: 0 }));

    println!("GPU and CPU nonce searches agree!");
}

#[test]
fn gpu_nonce_wrap_and_partial_batches_match_cpu() {
    let stop = AtomicBool::new(false);
    let hard = template(U256::ZERO);
    let easy = template(U256::MAX);

    for (start, budget) in [
        (0u64, 1u64),
        (1000, 7),
        (1000, 31),
        (1000, 33),
        (u64::MAX - 2, 7),
        (u64::MAX, 3),
    ] {
        let cpu = grind(&hard, start, budget, &stop);
        let gpu = grind_gpu(&hard, start, budget, &stop).expect("GPU mining failed");

        assert_eq!(
            format!("{cpu:?}"),
            format!("{gpu:?}"),
            "Mismatch for start={start}, budget={budget}"
        );
    }

    for start in [0u64, u64::MAX - 1, u64::MAX] {
        let cpu = grind(&easy, start, 3, &stop);
        let gpu = grind_gpu(&easy, start, 3, &stop).expect("GPU mining failed");

        assert_eq!(
            format!("{cpu:?}"),
            format!("{gpu:?}"),
            "Easy-target mismatch for start={start}"
        );
    }

    println!("GPU nonce-wrap and partial-batch tests passed.");
}

#[test]
#[ignore = "performance benchmark; run with --ignored"]
fn integrated_mining_throughput_benchmark() {
    use std::time::Instant;

    const HASHES: u64 = 4096;
    let stop = AtomicBool::new(false);
    let mining = template(U256::ZERO);

    let cpu_start = Instant::now();
    let cpu = grind(&mining, 1000, HASHES, &stop);
    let cpu_elapsed = cpu_start.elapsed();

    let gpu_start = Instant::now();
    let gpu = grind_gpu(&mining, 1000, HASHES, &stop).expect("Integrated GPU mining failed");
    let gpu_elapsed = gpu_start.elapsed();

    assert!(matches!(cpu, GrindOutcome::Exhausted { hashes: HASHES }));
    assert!(matches!(gpu, GrindOutcome::Exhausted { hashes: HASHES }));

    let cpu_rate = HASHES as f64 / cpu_elapsed.as_secs_f64();
    let gpu_rate = HASHES as f64 / gpu_elapsed.as_secs_f64();

    println!("CPU integrated mining: {cpu_rate:.2} H/s");
    println!("GPU integrated mining: {gpu_rate:.2} H/s");
    println!("GPU / CPU throughput: {:.2}x", gpu_rate / cpu_rate);
}
