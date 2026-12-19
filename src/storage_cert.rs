//! Storage certification fixture generator (`storage-cert`).
//!
//! Builds a legacy storage-v1 devnet chain of `--blocks` coinbase-only blocks.
//! Every block carries real proof of work and passes normal next-block
//! validation; nothing is constructed unchecked. The chain is persisted once at
//! the end, then reopened through `Chain::load_on_network`, which re-validates
//! every block from disk, and the reopened chain must match what was built.
//!
//! ```text
//! storage-cert --data <dir> [--blocks <n>]
//! ```
//!
//! The directory is never deleted or cleaned. The tool refuses to run if
//! `<dir>/chain.json` already exists.

use std::path::PathBuf;
use std::time::Instant;

use veltris::chain::Chain;
use veltris::network::Network;
use veltris::wallet::Wallet;

const USAGE: &str = "usage: storage-cert --data <dir> [--blocks <n>]";
const DEFAULT_BLOCKS: u64 = 100_000;
const PROGRESS_EVERY: u64 = 1_000;

struct Args {
    data: PathBuf,
    blocks: u64,
}

fn parse_args() -> Result<Args, String> {
    let mut data: Option<PathBuf> = None;
    let mut blocks = DEFAULT_BLOCKS;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--data needs a directory\n{USAGE}"))?;
                data = Some(PathBuf::from(value));
            }
            "--blocks" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("--blocks needs a number\n{USAGE}"))?;
                blocks = value.parse().map_err(|_| {
                    format!("--blocks must be a positive integer, got `{value}`\n{USAGE}")
                })?;
            }
            other => return Err(format!("unknown argument `{other}`\n{USAGE}")),
        }
    }
    let data = data.ok_or_else(|| format!("--data is required\n{USAGE}"))?;
    if blocks == 0 {
        return Err(format!("--blocks must be at least 1\n{USAGE}"));
    }
    Ok(Args { data, blocks })
}

fn run() -> Result<(), String> {
    let Args {
        data,
        blocks: requested,
    } = parse_args()?;
    let network = Network::Devnet;

    // Never overwrite an existing chain, and never clean the directory.
    let chain_file = data.join("chain.json");
    if chain_file.exists() {
        return Err(format!(
            "refusing to run: {} already exists; point --data at a new or empty directory",
            chain_file.display()
        ));
    }
    std::fs::create_dir_all(&data).map_err(|e| format!("cannot create {}: {e}", data.display()))?;

    let start = Instant::now();
    let mut chain = Chain::load_on_network(&data, network)
        .map_err(|e| format!("cannot create a devnet chain in {}: {e}", data.display()))?;
    let miner_address = Wallet::generate().address();
    let genesis_timestamp = network.genesis_timestamp();
    let spacing = network.target_block_time_secs();

    println!(
        "storage-cert: mining {requested} devnet block(s) into {}",
        data.display()
    );
    while chain.height() < requested {
        let height = chain.height() + 1;
        let timestamp = height
            .checked_mul(spacing)
            .and_then(|offset| genesis_timestamp.checked_add(offset))
            .ok_or_else(|| format!("block timestamp overflows u64 at height {height}"))?;
        chain
            .mine_and_append_in_memory_for_certification(miner_address.clone(), timestamp)
            .map_err(|e| format!("block {height} failed: {e}"))?;
        if height % PROGRESS_EVERY == 0 {
            println!(
                "  mined {height}/{requested} ({:.1}s)",
                start.elapsed().as_secs_f64()
            );
        }
    }
    println!(
        "  mining complete: {requested}/{requested} ({:.1}s)",
        start.elapsed().as_secs_f64()
    );

    // Persist once, then prove the store reopens and re-validates from disk.
    chain
        .persist_certification_fixture()
        .map_err(|e| format!("cannot persist the fixture: {e}"))?;
    let expected_height = chain.height();
    let expected_blocks = chain.blocks().len();
    let expected_tip = chain.tip().hash.clone();
    drop(chain);

    let reopened = Chain::load_on_network(&data, network)
        .map_err(|e| format!("reopening {} failed full revalidation: {e}", data.display()))?;
    let height = reopened.height();
    let block_count = reopened.blocks().len();
    let tip = reopened.tip().hash.clone();
    if height != expected_height {
        return Err(format!(
            "reopened height {height} does not match the built height {expected_height}"
        ));
    }
    if block_count != expected_blocks {
        return Err(format!(
            "reopened block count {block_count} does not match the built count {expected_blocks}"
        ));
    }
    if tip != expected_tip {
        return Err(format!(
            "reopened tip {tip} does not match the built tip {expected_tip}"
        ));
    }

    let elapsed = start.elapsed().as_secs_f64();
    println!("STORAGE CERT FIXTURE: PASS");
    println!("data directory = {}", data.display());
    println!("network = devnet");
    println!("storage format = v1");
    println!("height = {height}");
    println!("block count (including genesis) = {block_count}");
    println!("tip hash = {tip}");
    println!("elapsed seconds = {elapsed:.1}");
    if let Ok(meta) = std::fs::metadata(&chain_file) {
        println!("chain.json bytes = {}", meta.len());
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("storage-cert: {e}");
        std::process::exit(1);
    }
}
