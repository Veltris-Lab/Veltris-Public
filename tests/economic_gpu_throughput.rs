#![cfg(cuda)]

//! Economic GPU mining throughput benchmark: CPU vs GPU on identical work.
//!
//! Run (release only, serially, GPU otherwise idle):
//!
//! ```text
//! cargo test --release --test economic_gpu_throughput -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `VELTRIS_BENCH_CASES` limits the parameter sets (comma-separated from
//! `dev,8mib,16mib`; default all three).
//!
//! # What is identical
//!
//! Every method hashes the same canonical header, network magic and VeltrisHash
//! parameters, through the same consensus preimage
//! (`BLAKE3(magic ‖ header)` → `veltris_hash_from_seed`), over disjoint nonce
//! ranges. Before anything is timed, the GPU's first and last digest of a batch
//! are checked against the CPU, so the GPU rows are real CUDA work producing
//! consensus digests.
//!
//! # Timing boundaries
//!
//! | row | timed | not timed |
//! |---|---|---|
//! | CPU 1 thread | `header_pow_hash` per nonce (incl. its per-hash scratchpad allocation, as consensus does) | warm-up hash |
//! | CPU N threads | spawn → every thread done; each thread hashes its own nonces with its own scratchpad | warm-up hash |
//! | GPU batch | each `hash_batch` call: header upload, both kernels, synchronize, digest download | context creation, warm-up batch |
//! | GPU grind | the whole `grind_gpu` call: context creation, every batch, digest checks (target 0: no hits) | — |
//!
//! Each row is measured `REPS` times; the median rate is reported with the
//! range. "longest launch" is the slowest single GPU batch — the figure to hold
//! against the Windows display-driver watchdog (2 s by default).

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use veltris::block_template::{GrindOutcome, MiningTemplate};
use veltris::block_validation::header_pow_hash;
use veltris::economic_gpu::{GpuEconomicContext, grind_gpu};
use veltris::header::CanonicalHeader;
use veltris::u256::U256;
use veltris::veltrishash::VeltrisHashParams;

const MAGIC: u32 = 0x564C_5443;

/// Measurements per row; the median is reported.
const REPS: usize = 3;

/// Mirrors `grind_gpu`'s batch sizing: as many nonces as fit in 256 MiB of
/// scratchpads, at most 128.
fn gpu_batch_size(params: &VeltrisHashParams) -> u32 {
    ((256 * 1024 * 1024) / params.scratchpad_bytes).min(128) as u32
}

struct Case {
    key: &'static str,
    label: &'static str,
    params: VeltrisHashParams,
    /// GPU batches per measurement (each of `gpu_batch_size` nonces).
    gpu_batches: u64,
    /// Hashes per measurement on one CPU thread.
    cpu1_hashes: u64,
    /// Hashes per thread per measurement with every CPU thread busy.
    cpun_hashes_per_thread: u64,
}

fn cases() -> Vec<Case> {
    let all = vec![
        Case {
            key: "dev",
            label: "256 KiB / 4096 it (public-testnet values)",
            params: VeltrisHashParams::new(256 * 1024, 4096),
            gpu_batches: 20,
            cpu1_hashes: 512,
            cpun_hashes_per_thread: 128,
        },
        Case {
            key: "8mib",
            label: "8 MiB / 2^19 it",
            params: VeltrisHashParams::new(8 * 1024 * 1024, 1 << 19),
            gpu_batches: 4,
            cpu1_hashes: 16,
            cpun_hashes_per_thread: 4,
        },
        Case {
            key: "16mib",
            label: "16 MiB / 2^19 it",
            params: VeltrisHashParams::new(16 * 1024 * 1024, 1 << 19),
            gpu_batches: 4,
            cpu1_hashes: 16,
            cpun_hashes_per_thread: 4,
        },
    ];
    match std::env::var("VELTRIS_BENCH_CASES") {
        Ok(list) => {
            let wanted: Vec<String> = list.split(',').map(|s| s.trim().to_lowercase()).collect();
            all.into_iter()
                .filter(|c| wanted.iter().any(|w| w == c.key))
                .collect()
        }
        Err(_) => all,
    }
}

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

/// The CPU consensus digest for `nonce`, exactly as `MiningTemplate::pow_hash`.
fn cpu_hash(params: &VeltrisHashParams, nonce: u64) -> [u8; 32] {
    let mut h = header();
    h.nonce = nonce;
    header_pow_hash(MAGIC, &h.serialize(), params)
}

/// One benchmark row: hashes per measurement and the rate of each measurement.
struct Row {
    label: String,
    hashes: u64,
    rates: Vec<f64>,
    note: String,
}

impl Row {
    fn median(&self) -> f64 {
        let mut r = self.rates.clone();
        r.sort_by(|a, b| a.partial_cmp(b).unwrap());
        r[r.len() / 2]
    }

    fn print(&self) {
        let min = self.rates.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = self.rates.iter().cloned().fold(0.0, f64::max);
        println!(
            "  {:<30} {:>9} {:>12.2} {:>11.2} {:>11.2}  {}",
            self.label,
            self.hashes,
            self.median(),
            min,
            max,
            self.note
        );
    }
}

fn rate(hashes: u64, elapsed: Duration) -> f64 {
    hashes as f64 / elapsed.as_secs_f64()
}

fn cpu_single(case: &Case, nonce_base: u64) -> Row {
    std::hint::black_box(cpu_hash(&case.params, nonce_base)); // warm-up
    let rates = (0..REPS as u64)
        .map(|rep| {
            let first = nonce_base + 1 + rep * case.cpu1_hashes;
            let start = Instant::now();
            for nonce in first..first + case.cpu1_hashes {
                std::hint::black_box(cpu_hash(&case.params, nonce));
            }
            rate(case.cpu1_hashes, start.elapsed())
        })
        .collect();
    Row {
        label: "CPU 1 thread".into(),
        hashes: case.cpu1_hashes,
        rates,
        note: String::new(),
    }
}

fn cpu_all_threads(case: &Case, nonce_base: u64, threads: u64) -> Row {
    std::hint::black_box(cpu_hash(&case.params, nonce_base)); // warm-up
    let per = case.cpun_hashes_per_thread;
    let rates = (0..REPS as u64)
        .map(|rep| {
            let rep_base = nonce_base + 1 + rep * threads * per;
            let start = Instant::now();
            std::thread::scope(|scope| {
                for t in 0..threads {
                    let params = case.params;
                    scope.spawn(move || {
                        let first = rep_base + t * per;
                        for nonce in first..first + per {
                            std::hint::black_box(cpu_hash(&params, nonce));
                        }
                    });
                }
            });
            rate(threads * per, start.elapsed())
        })
        .collect();
    Row {
        label: format!("CPU {threads} threads"),
        hashes: threads * per,
        rates,
        note: String::new(),
    }
}

fn gpu_batches(case: &Case, nonce_base: u64) -> Row {
    let batch = gpu_batch_size(&case.params);
    let mut ctx = GpuEconomicContext::new(batch, &case.params).expect("GPU context");
    let ser = header().serialize();

    // Warm-up, and proof that this is CUDA producing consensus digests.
    let warm = ctx
        .hash_batch(MAGIC, &ser, nonce_base, batch)
        .expect("GPU warm-up batch");
    let last = nonce_base + u64::from(batch) - 1;
    assert_eq!(
        warm[0],
        cpu_hash(&case.params, nonce_base),
        "GPU first digest"
    );
    assert_eq!(
        warm[batch as usize - 1],
        cpu_hash(&case.params, last),
        "GPU last digest"
    );

    let hashes = case.gpu_batches * u64::from(batch);
    let mut longest = Duration::ZERO;
    let rates = (0..REPS as u64)
        .map(|rep| {
            let rep_base = nonce_base + u64::from(batch) * (1 + rep * case.gpu_batches);
            let start = Instant::now();
            for b in 0..case.gpu_batches {
                let launch = Instant::now();
                let digests = ctx
                    .hash_batch(MAGIC, &ser, rep_base + b * u64::from(batch), batch)
                    .expect("GPU batch");
                std::hint::black_box(digests);
                longest = longest.max(launch.elapsed());
            }
            rate(hashes, start.elapsed())
        })
        .collect();
    Row {
        label: "GPU batch (context reused)".into(),
        hashes,
        rates,
        note: format!("batch {batch}, longest launch {} ms", longest.as_millis()),
    }
}

fn gpu_grind(case: &Case, nonce_base: u64) -> Row {
    let template = MiningTemplate {
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_800_000_000,
        nbits: 0x2000ffff,
        target: U256::ZERO,
        network_magic: MAGIC,
        pow_params: case.params,
    };
    let stop = AtomicBool::new(false);
    let hashes = case.gpu_batches * u64::from(gpu_batch_size(&case.params));
    let rates = (0..REPS as u64)
        .map(|rep| {
            let start = Instant::now();
            let outcome =
                grind_gpu(&template, nonce_base + rep * hashes, hashes, &stop).expect("GPU grind");
            let elapsed = start.elapsed();
            assert_eq!(outcome, GrindOutcome::Exhausted { hashes });
            rate(hashes, elapsed)
        })
        .collect();
    Row {
        label: "GPU grind_gpu (incl. context)".into(),
        hashes,
        rates,
        note: "end-to-end mining call".into(),
    }
}

fn nvidia_smi() -> Option<String> {
    let out = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,clocks.sm,clocks.max.sm,temperature.gpu,memory.used",
            "--format=csv,noheader",
        ])
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[test]
#[ignore = "performance benchmark; run with --ignored --nocapture --test-threads=1 in release"]
fn economic_gpu_throughput() {
    assert!(
        !cfg!(debug_assertions),
        "run this benchmark with --release: a debug CPU hasher is not a fair baseline"
    );
    let threads = std::thread::available_parallelism()
        .map(|n| n.get() as u64)
        .unwrap_or(1);

    println!();
    println!("== economic GPU throughput benchmark (median of {REPS}) ==");
    if let Some(gpu) = nvidia_smi() {
        println!("GPU (name, SM clock, max SM clock, temp, VRAM used): {gpu}");
    }
    println!("CPU threads: {threads}");

    for (i, case) in cases().iter().enumerate() {
        // Disjoint nonce ranges for every row and case.
        let base = (i as u64 + 1) << 40;
        println!();
        println!(
            "-- {} (GPU batch {}) --",
            case.label,
            gpu_batch_size(&case.params)
        );
        println!(
            "  {:<30} {:>9} {:>12} {:>11} {:>11}",
            "method", "hashes", "median H/s", "min H/s", "max H/s"
        );
        let cpu1 = cpu_single(case, base);
        cpu1.print();
        let cpun = cpu_all_threads(case, base + (1 << 32), threads);
        cpun.print();
        let gpu = gpu_batches(case, base + (2 << 32));
        gpu.print();
        let grind = gpu_grind(case, base + (3 << 32));
        grind.print();
        println!(
            "  GPU batch vs CPU 1 thread: {:.2}x   vs CPU {threads} threads: {:.2}x",
            gpu.median() / cpu1.median(),
            gpu.median() / cpun.median()
        );
    }
    if let Some(gpu) = nvidia_smi() {
        println!();
        println!("GPU after run: {gpu}");
    }
}
