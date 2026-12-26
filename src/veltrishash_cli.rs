//! veltrishash: standalone tool for the VeltrisHash v1 reference
//! implementation. It benchmarks the function, prints and verifies the
//! mandatory test vectors, and does not itself touch mining, consensus, the
//! chain, RPC, or P2P.
//!
//! THE TOOL IS NON-CONSENSUS; THE FUNCTION IS NOT. This header used to label
//! the implementation "(NON-CONSENSUS)", which is a claim about the algorithm
//! rather than about this binary, and it is false: `header_pow_hash` runs
//! VeltrisHash over `blake3(magic || header)` and that is what `veltris-node`
//! grinds. What is true is that nothing *here* participates — it measures and
//! verifies, and starts no node. See `print_which_network_runs_what`.
//!
//!   veltrishash --benchmark  [--scratchpad-size <MiB>] [--threads <n>]
//!   veltrishash --test-vectors     (print per-stage vectors + frozen block)
//!   veltrishash --verify           (recompute vectors, compare to frozen)
//!
//! With no `--scratchpad-size`, the benchmark sweeps 8/16/32 MiB. Each tier
//! (reduced CI and full mainnet) is measured. `--threads <n>` runs `n`
//! independent scratchpads concurrently and reports total + per-thread rate.

use std::process::ExitCode;

use serde_json::json;

use veltris::veltrishash::{
    CI_ITERATIONS, CanonicalVector, DEFAULT_ITERATIONS, VeltrisHashInput, VeltrisHashParams,
    benchmark, benchmark_threaded, canonical_vectors, expected_digest, hash_with_stages,
    veltris_hash,
};
use veltris::{COIN_NAME, TICKER};

/// Scratchpad sizes (MiB) swept when no explicit `--scratchpad-size` is given.
const SWEEP_SIZES_MIB: [usize; 3] = [8, 16, 32];

/// Thread counts used for the RAM-requirement projection.
const RAM_PROJECTION_THREADS: [u32; 5] = [1, 2, 4, 8, 16];

struct CliArgs {
    mode: Mode,
    scratchpad_override_mib: Option<usize>,
    threads: u32,
}

enum Mode {
    Benchmark,
    TestVectors,
    Verify,
    Help,
}

fn parse_flags(args: &[String]) -> Result<CliArgs, String> {
    let mut mode = Mode::Help;
    let mut scratchpad_override_mib = None;
    let mut threads: u32 = 1;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        match flag.as_str() {
            "--benchmark" => mode = Mode::Benchmark,
            "--test-vectors" => mode = Mode::TestVectors,
            "--verify" => mode = Mode::Verify,
            "--help" | "-h" => mode = Mode::Help,
            "--scratchpad-size" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --scratchpad-size".to_string())?;
                let mib: usize = value
                    .parse()
                    .map_err(|_| format!("bad scratchpad size (MiB): {value}"))?;
                if mib == 0 {
                    return Err("scratchpad size must be at least 1 MiB".to_string());
                }
                scratchpad_override_mib = Some(mib);
            }
            "--threads" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "missing value for --threads".to_string())?;
                threads = value
                    .parse()
                    .map_err(|_| format!("bad thread count: {value}"))?;
                if threads == 0 {
                    return Err("threads must be at least 1".to_string());
                }
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(CliArgs {
        mode,
        scratchpad_override_mib,
        threads,
    })
}

/// A fixed, human-readable input for the benchmark.
fn bench_input() -> VeltrisHashInput {
    VeltrisHashInput {
        network_magic: 0x564C_544D, // mainnet
        height: 1,
        prev_hash: [0x11; 32],
        merkle_root: [0x22; 32],
        timestamp: 1_735_689_600,
        nonce: 0,
    }
}

fn print_help() {
    println!("{COIN_NAME} ({TICKER}) — VeltrisHash v1 reference tool (non-consensus)");
    println!("usage:");
    println!("  veltrishash --benchmark [--scratchpad-size <MiB>] [--threads <n>]");
    println!("  veltrishash --test-vectors");
    println!("  veltrishash --verify");
    println!();
    println!("  --scratchpad-size <MiB>  benchmark one size (default: sweep 8/16/32 MiB)");
    println!("  --threads <n>            run n independent scratchpads concurrently (default 1)");
    println!();
    print_which_network_runs_what();
    println!("Build with --release for realistic benchmark numbers.");
}

/// Number of measured hashes per (size, tier). Full-tier hashes are ~100x
/// slower than the CI tier, so we take fewer samples of them.
fn samples_for(iterations: u32) -> u32 {
    if iterations >= DEFAULT_ITERATIONS {
        4
    } else {
        24
    }
}

fn run_benchmark(scratchpad_override_mib: Option<usize>, threads: u32) {
    let sizes: Vec<usize> = match scratchpad_override_mib {
        Some(mib) => vec![mib],
        None => SWEEP_SIZES_MIB.to_vec(),
    };

    println!("VeltrisHash v1 detailed benchmark");
    println!(
        "  threads: {}   build: {}",
        threads,
        if cfg!(debug_assertions) {
            "debug (use --release for realistic numbers)"
        } else {
            "release"
        }
    );

    for &mib in &sizes {
        benchmark_size(mib, threads);
    }

    println!();
    println!("Note: each mining thread needs its OWN scratchpad; RAM scales linearly.");
    print_which_network_runs_what();
}

/// WHICH OF THE NUMBERS ABOVE DESCRIBES THE READER'S NODE.
///
/// This used to print "VeltrisHash is NOT wired into consensus; live mining
/// still uses SHA-256." That was true of the retired prototype binaries (`node`,
/// `miner`), which is what the tool was written beside. It is false of
/// `veltris-node`: `header_pow_hash` hashes `blake3(magic || header)` into a
/// seed and runs VeltrisHash over it, and `MiningTemplate::pow_hash` is what the
/// grind calls. So the line told anyone benchmarking the proof of work that
/// their measurement did not describe live mining, when for the shipping node it
/// is the only thing that does.
///
/// It also matters WHICH tier: the two networks are two orders of magnitude
/// apart in cost, and a reader who takes the reduced tier for their own is out
/// by that much.
fn print_which_network_runs_what() {
    println!("VeltrisHash IS the proof of work of `veltris-node` (`header_pow_hash`).");
    println!("The retired prototype binaries (`node`, `miner`) mined SHA-256; this tool");
    println!("used to say that of everything, and it is not true of the shipping node.");
    println!();
    println!("Which tier is yours:");
    println!("  veltris-public-testnet-1 and mainnet   16 MiB / 524,288 iterations");
    println!("  veltris-private-testnet-1 (dev)        256 KiB / 4,096 iterations");
    println!("The reduced CI tier above (1,024) is neither: it exists to keep tests fast.");
}

/// Benchmark a single scratchpad size across both iteration tiers.
fn benchmark_size(scratchpad_mib: usize, threads: u32) {
    let bytes = scratchpad_mib * 1024 * 1024;
    println!();
    println!("=== scratchpad {scratchpad_mib} MiB ===");
    println!("  memory / mining thread:  {scratchpad_mib} MiB");

    for (label, iterations) in [
        ("reduced CI tier", CI_ITERATIONS),
        ("full mainnet tier", DEFAULT_ITERATIONS),
    ] {
        let params = VeltrisHashParams::new(bytes, iterations);
        let samples = samples_for(iterations);
        println!("  -- {label} ({iterations} iters) --");

        // Single-thread measurement: alloc time, ms/hash, hashes/sec.
        let single = benchmark(&bench_input(), &params, samples);
        println!("     scratchpad alloc:      {:.4} ms", ms(single.alloc_avg));
        println!("     ms / hash:             {:.3} ms", ms(single.hash_avg));
        println!("     hashes / sec (1 core): {:.2}", single.hashes_per_sec);

        // Multi-thread measurement: independent scratchpads, aggregate rate.
        if threads > 1 {
            let per_thread_samples = samples.max(1);
            let mt = benchmark_threaded(&bench_input(), &params, per_thread_samples, threads);
            println!(
                "     [{} threads] total hashes/sec:  {:.2}",
                threads, mt.total_hashes_per_sec
            );
            println!(
                "     [{} threads] per-thread hashes/sec: {:.2}   total RAM: {} MiB",
                threads,
                mt.per_thread_hashes_per_sec,
                mt.total_memory / (1024 * 1024)
            );
        }
    }

    // Estimated RAM for common thread counts (scratchpad only).
    print!("  estimated RAM (scratchpad only):");
    for n in RAM_PROJECTION_THREADS {
        print!("  {n}t={} MiB", scratchpad_mib * n as usize);
    }
    println!();
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Print every canonical vector's inputs and per-stage outputs (spec §8.2),
/// plus a paste-ready `frozen_vectors` block.
fn run_test_vectors() {
    let vectors = canonical_vectors();
    for vector in &vectors {
        let stages = hash_with_stages(&vector.input, &vector.params);
        let obj = json!({
            "name": vector.name,
            "inputs": {
                "network_magic": format!("{:#010x}", vector.input.network_magic),
                "height": vector.input.height,
                "prev_hash": hex::encode(vector.input.prev_hash),
                "merkle_root": hex::encode(vector.input.merkle_root),
                "timestamp": vector.input.timestamp,
                "nonce": vector.input.nonce,
                "scratchpad_bytes": vector.params.scratchpad_bytes,
                "iterations": vector.params.iterations,
            },
            "expected": {
                "per_block_key": hex::encode(stages.per_block_key),
                "seed": hex::encode(stages.seed),
                "pad_init_head": hex::encode(stages.pad_init_head),
                "pad_init_tail": hex::encode(stages.pad_init_tail),
                "acc_checkpoint": hex::encode(stages.acc_checkpoint),
                "acc_final": hex::encode(stages.acc_final),
                "pad_digest": hex::encode(stages.pad_digest),
                "digest": hex::encode(stages.digest),
            }
        });
        println!("{obj}");
    }

    // Paste-ready frozen block.
    println!("\n// --- paste into veltrishash::frozen_vectors() ---");
    for vector in &vectors {
        let digest = hex::encode(veltris_hash(&vector.input, &vector.params));
        println!("        (\"{}\", \"{}\"),", vector.name, digest);
    }
    println!("// --- end ---");
}

/// Recompute every canonical vector and compare to the frozen digests.
fn run_verify() -> ExitCode {
    let vectors: Vec<CanonicalVector> = canonical_vectors();
    let mut failures = 0;
    for vector in &vectors {
        let got = hex::encode(veltris_hash(&vector.input, &vector.params));
        match expected_digest(vector.name) {
            Some(want) if want == got => println!("  PASS  {}", vector.name),
            Some(want) => {
                failures += 1;
                println!("  FAIL  {}  expected {want}  got {got}", vector.name);
            }
            None => {
                failures += 1;
                println!("  MISSING frozen digest for {}", vector.name);
            }
        }
    }
    if failures == 0 {
        println!("all {} vectors match", vectors.len());
        ExitCode::SUCCESS
    } else {
        eprintln!("{failures} vector(s) failed");
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_flags(&args) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}");
            print_help();
            return ExitCode::FAILURE;
        }
    };
    match args.mode {
        Mode::Benchmark => {
            run_benchmark(args.scratchpad_override_mib, args.threads);
            ExitCode::SUCCESS
        }
        Mode::TestVectors => {
            run_test_vectors();
            ExitCode::SUCCESS
        }
        Mode::Verify => run_verify(),
        Mode::Help => {
            print_help();
            ExitCode::SUCCESS
        }
    }
}
