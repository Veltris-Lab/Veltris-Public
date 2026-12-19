//! `veltris-genesis-search`: the standalone, offline genesis nonce-search
//! command (`docs/launch/Genesis-Search-Procedure-v1.md`).
//!
//! It performs **only** the deterministic proof-of-work search that finds the
//! **smallest valid nonce** for a genesis header. It has no network, wallet,
//! mining-pool, chain-database, or RPC dependency: it reads its inputs, hashes
//! candidate headers, and writes a machine-readable JSON search record (and,
//! optionally, a per-chunk progress log, a human-readable transcript, and a
//! resume checkpoint).
//!
//!   veltris-genesis-search --network <name> --timestamp <u64> --output <path>
//!                          [--start-nonce <u64>] [--end-nonce <u64>]
//!                          [--workers <n>] [--chunk-size <u64>]
//!                          [--progress <path>] [--transcript <path>]
//!                          [--resume <checkpoint.json>] [--source-commit <hex>]
//!
//! Determinism: the accepted nonce is a pure function of `(network, timestamp)`
//! and the frozen header fields; `--workers` and `--chunk-size` change only
//! performance and audit granularity, never the result. Nonce exhaustion is an
//! explicit failure — the timestamp is never mutated or rolled.
//!
//! This binary does not choose a timestamp or a nonce on its own: the operator
//! supplies the publicly-announced timestamp, and the tool reports the smallest
//! valid nonce for it. Running it against real mainnet parameters is the launch
//! ceremony (`Genesis-Ceremony-v1.md`), performed only in public at launch.

use std::collections::BTreeMap;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use veltris::compact_target::decode_compact_target;
use veltris::genesis::{GENESIS_NBITS, POW_LIMIT};
use veltris::genesis_search::{
    ChunkOutcome, DEFAULT_CHUNK_SIZE, HeaderSearchInput, SearchParams, build_record,
    build_transcript, search_interruptible,
};
use veltris::network::Network;
use veltris::veltrishash::VeltrisHashParams;
use veltris::{COIN_NAME, TICKER};

struct CliArgs {
    network: Network,
    timestamp: u64,
    start_nonce: u64,
    end_nonce: u64,
    workers: u32,
    chunk_size: u64,
    output: String,
    progress: Option<String>,
    transcript: Option<String>,
    resume: Option<String>,
    source_commit: Option<String>,
}

fn parse_flags(args: &[String]) -> Result<Option<CliArgs>, String> {
    let mut network: Option<Network> = None;
    let mut timestamp: Option<u64> = None;
    let mut start_nonce: u64 = 0;
    let mut end_nonce: u64 = u64::MAX;
    let mut workers: u32 = 1;
    let mut chunk_size: u64 = DEFAULT_CHUNK_SIZE;
    let mut output: Option<String> = None;
    let mut progress: Option<String> = None;
    let mut transcript: Option<String> = None;
    let mut resume: Option<String> = None;
    let mut source_commit: Option<String> = None;

    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let mut take = |name: &str| -> Result<String, String> {
            iter.next()
                .cloned()
                .ok_or_else(|| format!("missing value for {name}"))
        };
        match flag.as_str() {
            "--help" | "-h" => return Ok(None),
            "--network" => network = Some(Network::parse(&take("--network")?)?),
            "--timestamp" => {
                let v = take("--timestamp")?;
                timestamp = Some(v.parse().map_err(|_| format!("bad --timestamp: {v}"))?);
            }
            "--start-nonce" => {
                let v = take("--start-nonce")?;
                start_nonce = v.parse().map_err(|_| format!("bad --start-nonce: {v}"))?;
            }
            "--end-nonce" => {
                let v = take("--end-nonce")?;
                end_nonce = v.parse().map_err(|_| format!("bad --end-nonce: {v}"))?;
            }
            "--workers" => {
                let v = take("--workers")?;
                workers = v.parse().map_err(|_| format!("bad --workers: {v}"))?;
                if workers == 0 {
                    return Err("--workers must be at least 1".to_string());
                }
            }
            "--chunk-size" => {
                let v = take("--chunk-size")?;
                chunk_size = v.parse().map_err(|_| format!("bad --chunk-size: {v}"))?;
                if chunk_size == 0 {
                    return Err("--chunk-size must be at least 1".to_string());
                }
            }
            "--output" => output = Some(take("--output")?),
            "--progress" => progress = Some(take("--progress")?),
            "--transcript" => transcript = Some(take("--transcript")?),
            "--resume" => resume = Some(take("--resume")?),
            "--source-commit" => source_commit = Some(take("--source-commit")?),
            other => return Err(format!("unknown flag {other}")),
        }
    }

    let network = network.ok_or_else(|| "missing required --network".to_string())?;
    let timestamp = timestamp.ok_or_else(|| "missing required --timestamp".to_string())?;
    let output = output.ok_or_else(|| "missing required --output".to_string())?;

    Ok(Some(CliArgs {
        network,
        timestamp,
        start_nonce,
        end_nonce,
        workers,
        chunk_size,
        output,
        progress,
        transcript,
        resume,
        source_commit,
    }))
}

fn print_help() {
    println!("{COIN_NAME} ({TICKER}) — genesis nonce search (offline, deterministic)");
    println!("usage:");
    println!("  veltris-genesis-search --network <name> --timestamp <u64> --output <path>");
    println!("      [--start-nonce <u64>] [--end-nonce <u64>] [--workers <n>]");
    println!("      [--chunk-size <u64>] [--progress <path>] [--transcript <path>]");
    println!("      [--resume <checkpoint.json>] [--source-commit <hex>]");
    println!();
    println!("Finds the SMALLEST valid nonce for the genesis header at the given");
    println!("timestamp. The result is independent of --workers and --chunk-size.");
    println!("No network, wallet, chain, RPC, or pool access. Nonce exhaustion is an");
    println!("explicit failure; the timestamp is never mutated.");
}

/// Frozen genesis PoW input for a network: magic from the network, target from
/// the frozen `GENESIS_NBITS`, and the mainnet VeltrisHash parameters.
fn header_input(network: Network, timestamp: u64) -> Result<HeaderSearchInput, String> {
    let target = decode_compact_target(GENESIS_NBITS, POW_LIMIT)
        .map_err(|e| format!("cannot decode GENESIS_NBITS: {e:?}"))?;
    Ok(HeaderSearchInput {
        network_magic: network.network_magic(),
        timestamp,
        nbits: GENESIS_NBITS,
        target,
        pow_params: VeltrisHashParams::recommended(),
    })
}

// ---- checkpoint (de)serialization: the completed-chunk set ----

fn checkpoint_json(completed: &BTreeMap<u64, ChunkOutcome>) -> serde_json::Value {
    let chunks: Vec<serde_json::Value> = completed
        .values()
        .map(|c| {
            serde_json::json!({
                "index": c.index,
                "lo": c.range.0,
                "hi": c.range.1,
                "lowest_valid": c.lowest_valid,
                "scanned": c.scanned,
            })
        })
        .collect();
    serde_json::json!({
        "schema": "veltris-genesis-search-checkpoint",
        "schema_version": 1,
        "chunks": chunks,
    })
}

fn load_checkpoint(path: &str) -> Result<BTreeMap<u64, ChunkOutcome>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("parse {path}: {e}"))?;
    let chunks = value
        .get("chunks")
        .and_then(|c| c.as_array())
        .ok_or_else(|| format!("{path}: missing chunks array"))?;
    let mut map = BTreeMap::new();
    for c in chunks {
        let index = c.get("index").and_then(|v| v.as_u64());
        let lo = c.get("lo").and_then(|v| v.as_u64());
        let hi = c.get("hi").and_then(|v| v.as_u64());
        let scanned = c.get("scanned").and_then(|v| v.as_u64());
        let lowest_valid = match c.get("lowest_valid") {
            Some(serde_json::Value::Null) | None => None,
            Some(v) => Some(
                v.as_u64()
                    .ok_or_else(|| format!("{path}: bad lowest_valid"))?,
            ),
        };
        match (index, lo, hi, scanned) {
            (Some(index), Some(lo), Some(hi), Some(scanned)) => {
                map.insert(
                    index,
                    ChunkOutcome {
                        index,
                        range: (lo, hi),
                        lowest_valid,
                        scanned,
                    },
                );
            }
            _ => return Err(format!("{path}: malformed chunk entry")),
        }
    }
    Ok(map)
}

/// Per-chunk progress log (JSONL): one machine-readable line per completed chunk,
/// sorted by index, so coverage is independently auditable. `limit`, when set,
/// restricts output to chunk indices `< limit` — used to trim to the finalized
/// prefix so the log is deterministic (parallel workers may scan a race-dependent
/// set of straggler chunks beyond the finalizing one, which are not part of the
/// proof) and consistent with the reported watermark.
fn progress_jsonl(completed: &BTreeMap<u64, ChunkOutcome>, limit: Option<u64>) -> String {
    let mut out = String::new();
    for c in completed.values() {
        if let Some(lim) = limit {
            if c.index >= lim {
                continue;
            }
        }
        let line = serde_json::json!({
            "chunk_index": c.index,
            "range_start": c.range.0,
            "range_end_exclusive": c.range.1,
            "lowest_valid": c.lowest_valid,
            "scanned": c.scanned,
        });
        out.push_str(&line.to_string());
        out.push('\n');
    }
    out
}

fn write_file(path: &str, contents: &str) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|e| format!("write {path}: {e}"))
}

fn run(args: CliArgs) -> Result<ExitCode, String> {
    let input = header_input(args.network, args.timestamp)?;
    let params = SearchParams::new(args.start_nonce, args.end_nonce, args.chunk_size)
        .map_err(|e| e.to_string())?;

    // Resume from a prior checkpoint if requested and present.
    let prior = match &args.resume {
        Some(path) if std::path::Path::new(path).exists() => {
            let loaded = load_checkpoint(path)?;
            eprintln!("resuming from {path}: {} completed chunk(s)", loaded.len());
            loaded
        }
        _ => BTreeMap::new(),
    };

    // Ctrl-C sets the stop flag; workers finish their in-flight chunk and stop.
    let stop = Arc::new(AtomicBool::new(false));
    let stop_handler = Arc::clone(&stop);
    if let Err(e) = ctrlc::set_handler(move || stop_handler.store(true, Ordering::SeqCst)) {
        eprintln!("warning: could not install Ctrl-C handler: {e}");
    }

    eprintln!(
        "searching {} genesis nonce: timestamp {}, magic {:#010x}, workers {}, chunk_size {}",
        args.network.name(),
        args.timestamp,
        input.network_magic,
        args.workers,
        args.chunk_size
    );

    let started = Instant::now();
    let oracle = |n: u64| input.is_valid(n);
    let (completed, result) = search_interruptible(&params, &oracle, args.workers, prior, &stop);
    let elapsed = started.elapsed().as_secs_f64();

    // Emit the per-chunk progress log if requested. When a nonce was found, trim
    // to the finalized prefix so the log is deterministic and matches the
    // reported watermark; when interrupted/exhausted, log every completed chunk
    // (the checkpoint coverage).
    if let Some(path) = &args.progress {
        let limit = result.found.map(|_| result.completed_chunk_count);
        write_file(path, &progress_jsonl(&completed, limit))?;
    }

    match result.found {
        Some(nonce) => {
            let record = build_record(
                args.network.name(),
                &input,
                &params,
                &result,
                elapsed,
                args.source_commit.as_deref(),
            )
            .map_err(|e| e.to_string())?;
            let pretty = serde_json::to_string_pretty(&record)
                .map_err(|e| format!("serialize record: {e}"))?;
            write_file(&args.output, &pretty)?;
            if let Some(path) = &args.transcript {
                write_file(
                    path,
                    &build_transcript(args.network.name(), &input, &params, &result),
                )?;
            }
            println!("smallest valid nonce: {nonce}");
            println!(
                "no_smaller_nonce_confirmed: {}",
                result.no_smaller_confirmed
            );
            println!("record written to {}", args.output);
            Ok(ExitCode::SUCCESS)
        }
        None => {
            // Interrupted or exhausted: save a checkpoint so the search can resume.
            let checkpoint_path = args
                .resume
                .clone()
                .unwrap_or_else(|| format!("{}.checkpoint.json", args.output));
            let checkpoint = serde_json::to_string_pretty(&checkpoint_json(&completed))
                .map_err(|e| format!("serialize checkpoint: {e}"))?;
            write_file(&checkpoint_path, &checkpoint)?;
            if stop.load(Ordering::SeqCst) {
                eprintln!(
                    "interrupted after {} completed chunk(s); checkpoint saved to {checkpoint_path}",
                    completed.len()
                );
                eprintln!("resume with: --resume {checkpoint_path}");
                Ok(ExitCode::from(2))
            } else {
                eprintln!(
                    "nonce exhaustion: no valid nonce in [{}, {}) — search FAILED (do not roll the timestamp)",
                    args.start_nonce, args.end_nonce
                );
                Ok(ExitCode::FAILURE)
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_flags(&args) {
        Ok(None) => {
            print_help();
            ExitCode::SUCCESS
        }
        Ok(Some(cli)) => match run(cli) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("error: {err}");
            print_help();
            ExitCode::FAILURE
        }
    }
}
