//! miner: a standalone external CPU miner.
//!
//! Connects to a running Veltris node's RPC, repeatedly requests a block
//! template (`GET /mining/template`), grinds the proof-of-work nonce across
//! several threads until the block hash meets the target, and submits the
//! mined block (`POST /mining/submit`). A stale or rejected submission simply
//! fetches a fresh template.
//!
//!   miner [--rpc <host:port>] [--threads <n>] [--poll-interval <secs>]
//!
//! Defaults: RPC 127.0.0.1:8645, threads = CPU cores, poll interval 5s.
//!
//! The miner never touches a wallet or private key: the coinbase in each
//! template already pays the node's configured mining address, so the miner
//! only searches for a valid nonce.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use veltris::network::PowAlgorithm;
use veltris::types::{Block, Tx, now_unix_seconds};
use veltris::{COIN_NAME, TICKER};

/// Default node RPC address.
const DEFAULT_RPC: &str = "127.0.0.1:8645";

/// Default seconds to wait before retrying after a rejected submission or a
/// failed request.
const DEFAULT_POLL_INTERVAL: u64 = 5;

/// Resolved miner settings.
#[derive(Debug)]
struct MinerArgs {
    rpc: String,
    threads: usize,
    poll_interval: u64,
}

/// Number of CPU cores, or 1 if it cannot be determined.
fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

fn parse_flags(args: &[String]) -> Result<MinerArgs, String> {
    let mut rpc = DEFAULT_RPC.to_string();
    let mut threads = default_threads();
    let mut poll_interval = DEFAULT_POLL_INTERVAL;
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--rpc" => rpc = value.clone(),
            "--threads" => {
                threads = value.parse().map_err(|_| format!("bad threads: {value}"))?;
                if threads == 0 {
                    return Err("threads must be at least 1".to_string());
                }
            }
            "--poll-interval" => {
                poll_interval = value
                    .parse()
                    .map_err(|_| format!("bad poll interval: {value}"))?;
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(MinerArgs {
        rpc,
        threads,
        poll_interval,
    })
}

/// A block template as returned by `GET /mining/template`. Only the fields
/// the miner needs are read; the rest are informational.
#[derive(Debug, Clone, serde::Deserialize)]
struct MiningTemplate {
    height: u64,
    previous_hash: String,
    difficulty: u32,
    target_prefix: String,
    /// The node's proof-of-work algorithm (SHA-256 or VeltrisHash with its
    /// parameters). Absent on legacy templates, which default to SHA-256.
    #[serde(default)]
    pow_algorithm: PowAlgorithm,
    txs: Vec<Tx>,
    // Informational fields the node also sends; read in tests, not needed to
    // mine (the coinbase is already inside `txs`).
    #[allow(dead_code)]
    coinbase_reward: u64,
    #[allow(dead_code)]
    fees: u64,
    #[allow(dead_code)]
    merkle_root: String,
    #[allow(dead_code)]
    miner_address: String,
}

/// The (start nonce, step) a thread searches: thread `i` of `threads` tries
/// i, i+threads, i+2*threads, ..., so the threads partition the nonce space
/// with no overlap and no gaps.
fn nonce_stride(thread_index: usize, threads: usize) -> (u64, u64) {
    (thread_index as u64, threads as u64)
}

/// A mined block plus the work it took (for the hash-rate estimate).
struct Mined {
    block: Block,
    attempts: u64,
    elapsed: Duration,
}

/// Grind the template's proof-of-work across `threads` threads until a nonce
/// yields a block hash meeting the difficulty, or `cancel` is set. The hash is
/// computed with the template's algorithm (SHA-256 or VeltrisHash) via
/// [`Block::pow_hash`], so the miner works on any network the node runs.
fn mine(template: &MiningTemplate, threads: usize, cancel: &AtomicBool) -> Option<Mined> {
    let height = template.height;
    let prev_hash = template.previous_hash.clone();
    let difficulty = template.difficulty;
    let target = template.target_prefix.clone();
    let algo = template.pow_algorithm;
    let timestamp = now_unix_seconds();

    let found = AtomicBool::new(false);
    let winning_nonce = AtomicU64::new(0);
    let attempts = AtomicU64::new(0);
    let start = Instant::now();

    std::thread::scope(|scope| {
        for t in 0..threads {
            let (found, winning_nonce, attempts) = (&found, &winning_nonce, &attempts);
            let (start_nonce, step) = nonce_stride(t, threads);
            // Each thread owns a block it only changes the nonce of.
            let mut block = Block {
                height,
                prev_hash: prev_hash.clone(),
                timestamp,
                nonce: start_nonce,
                difficulty,
                txs: template.txs.clone(),
                hash: String::new(),
            };
            let target = target.clone();
            scope.spawn(move || {
                let mut local: u64 = 0;
                loop {
                    if found.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let hash = block.pow_hash(algo);
                    local += 1;
                    if hash.starts_with(&target) {
                        winning_nonce.store(block.nonce, Ordering::Relaxed);
                        found.store(true, Ordering::Relaxed);
                        break;
                    }
                    block.nonce = block.nonce.wrapping_add(step);
                }
                attempts.fetch_add(local, Ordering::Relaxed);
            });
        }
    });

    if !found.load(Ordering::Relaxed) {
        return None; // cancelled before a solution was found
    }
    let mut block = Block {
        height,
        prev_hash,
        timestamp,
        nonce: winning_nonce.load(Ordering::Relaxed),
        difficulty,
        txs: template.txs.clone(),
        hash: String::new(),
    };
    // Authoritative hash from the library, so the submitted block is exactly
    // what the node will recompute and validate.
    block.hash = block.pow_hash(algo);
    Some(Mined {
        block,
        attempts: attempts.load(Ordering::Relaxed),
        elapsed: start.elapsed(),
    })
}

/// Outcome of submitting a mined block.
struct SubmitResult {
    accepted: bool,
    hash: Option<String>,
    reason: Option<String>,
}

fn fetch_template(rpc: &str) -> Result<MiningTemplate, String> {
    let (status, body) = http_call(rpc, "GET", "/mining/template", None)?;
    if status != 200 {
        return Err(format!("template request failed with status {status}"));
    }
    serde_json::from_str(&body).map_err(|err| format!("invalid template JSON: {err}"))
}

fn submit_block(rpc: &str, block: &Block) -> Result<SubmitResult, String> {
    let body = serde_json::to_string(block).map_err(|err| err.to_string())?;
    let (status, response) = http_call(rpc, "POST", "/mining/submit", Some(&body))?;
    let json: serde_json::Value =
        serde_json::from_str(&response).map_err(|err| format!("bad submit response: {err}"))?;
    if status == 200 && json["accepted"] == true {
        Ok(SubmitResult {
            accepted: true,
            hash: json["block_hash"].as_str().map(str::to_string),
            reason: None,
        })
    } else {
        Ok(SubmitResult {
            accepted: false,
            hash: None,
            reason: Some(json["error"].as_str().unwrap_or("rejected").to_string()),
        })
    }
}

/// What one fetch -> mine -> submit round produced.
enum MineOutcome {
    Accepted(String),
    Rejected(String),
}

/// The result of one mining round, with enough context to print progress.
struct MiningRound {
    height: u64,
    difficulty: u32,
    attempts: u64,
    elapsed: Duration,
    outcome: MineOutcome,
}

impl MiningRound {
    /// Estimated hashes per second for this round.
    fn hashrate(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs > 0.0 {
            self.attempts as f64 / secs
        } else {
            self.attempts as f64
        }
    }
}

/// One full round: fetch a template, mine it, submit the block.
fn mine_once(rpc: &str, threads: usize) -> Result<MiningRound, String> {
    let template = fetch_template(rpc)?;
    let cancel = AtomicBool::new(false);
    let mined = mine(&template, threads, &cancel).ok_or("mining produced no block")?;
    let submit = submit_block(rpc, &mined.block)?;
    let outcome = if submit.accepted {
        MineOutcome::Accepted(submit.hash.unwrap_or_else(|| mined.block.hash.clone()))
    } else {
        MineOutcome::Rejected(submit.reason.unwrap_or_else(|| "unknown".to_string()))
    };
    Ok(MiningRound {
        height: template.height,
        difficulty: template.difficulty,
        attempts: mined.attempts,
        elapsed: mined.elapsed,
        outcome,
    })
}

/// Minimal HTTP/1.1 call over a plain socket (mirrors the faucet client).
/// `Connection: close` makes the response EOF-terminated.
fn http_call(
    host: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let stream = TcpStream::connect(host)
        .map_err(|err| format!("cannot reach {host}: {err} (is the node RPC running?)"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|err| err.to_string())?;
    stream
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(|err| err.to_string())?;
    let mut stream = stream;

    let body = body.unwrap_or("");
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("request to {host} failed: {err}"))?;

    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|err| format!("response from {host} failed: {err}"))?;
    parse_http_response(&raw)
}

/// Split a raw HTTP response into (status code, body).
fn parse_http_response(raw: &str) -> Result<(u16, String), String> {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response".to_string())?;
    let status_line = head.lines().next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("bad status line: {status_line}"))?
        .parse()
        .map_err(|_| format!("bad status line: {status_line}"))?;
    Ok((status, body.to_string()))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_flags(&args).map_err(|err| {
        format!("{err}\nusage: miner [--rpc <host:port>] [--threads <n>] [--poll-interval <secs>]")
    })?;

    println!("{COIN_NAME} ({TICKER}) external CPU miner");
    println!("rpc:        http://{}", args.rpc);
    println!("threads:    {}", args.threads);
    println!("poll:       every {}s on stall/reject", args.poll_interval);
    println!("mining... (Ctrl+C to stop)");

    // Graceful Ctrl+C: the miner holds no persistent state, so a clean exit is
    // sufficient (no chain/index to flush).
    let _ = ctrlc::set_handler(|| {
        println!("\nminer: shutting down");
        std::process::exit(0);
    });

    loop {
        match mine_once(&args.rpc, args.threads) {
            Ok(round) => {
                println!(
                    "height {} | difficulty {} | ~{:.0} H/s",
                    round.height,
                    round.difficulty,
                    round.hashrate()
                );
                match round.outcome {
                    MineOutcome::Accepted(hash) => println!("  accepted block {hash}"),
                    MineOutcome::Rejected(reason) => {
                        println!("  rejected: {reason} (fetching a new template)");
                        std::thread::sleep(Duration::from_secs(args.poll_interval));
                    }
                }
            }
            Err(err) => {
                println!("miner: {err}; retrying in {}s", args.poll_interval);
                std::thread::sleep(Duration::from_secs(args.poll_interval));
            }
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use veltris::chain::Chain;
    use veltris::mempool::Mempool;
    use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
    use veltris::network::Network;
    use veltris::p2p::PeerBook;
    use veltris::rpc::start_rpc_server;
    use veltris::types::hash_meets_difficulty;
    use veltris::wallet::Wallet;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_miner_bin_{tag}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A live node RPC with a fresh chain. Returns (rpc addr, chain, mempool,
    /// wallet, data dir).
    fn live_rpc() -> (
        String,
        Arc<Mutex<Chain>>,
        Arc<Mutex<Mempool>>,
        Arc<Wallet>,
        PathBuf,
    ) {
        let dir = temp_dir("rpc");
        let wallet = Arc::new(Wallet::generate());
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        let rpc = start_rpc_server(
            0,
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&book),
            Arc::clone(&wallet),
        )
        .unwrap()
        .to_string();
        (rpc, chain, pool, wallet, dir)
    }

    #[test]
    fn parse_flags_defaults_and_overrides() {
        let args = parse_flags(&[]).unwrap();
        assert_eq!(args.rpc, "127.0.0.1:8645");
        assert_eq!(args.threads, default_threads());
        assert_eq!(args.poll_interval, 5);

        let args = parse_flags(&[
            "--rpc".into(),
            "127.0.0.1:9999".into(),
            "--threads".into(),
            "3".into(),
            "--poll-interval".into(),
            "10".into(),
        ])
        .unwrap();
        assert_eq!(args.rpc, "127.0.0.1:9999");
        assert_eq!(args.threads, 3);
        assert_eq!(args.poll_interval, 10);

        assert!(parse_flags(&["--threads".into(), "0".into()]).is_err());
        assert!(parse_flags(&["--threads".into(), "x".into()]).is_err());
        assert!(parse_flags(&["--bogus".into(), "y".into()]).is_err());
        assert!(parse_flags(&["--rpc".into()]).is_err());
    }

    #[test]
    fn template_parses_from_rpc_json() {
        // The exact shape GET /mining/template returns.
        let wallet = Wallet::generate();
        let coinbase = Tx::coinbase(wallet.address(), 1, 0);
        let json = serde_json::json!({
            "height": 1,
            "previous_hash": "abc123",
            "difficulty": 3,
            "target_prefix": "000",
            "coinbase_reward": 10_000_000_000u64,
            "fees": 0,
            "txs": [coinbase],
            "merkle_root": coinbase.id(),
            "miner_address": wallet.address(),
        })
        .to_string();

        let template: MiningTemplate = serde_json::from_str(&json).unwrap();
        assert_eq!(template.height, 1);
        assert_eq!(template.previous_hash, "abc123");
        assert_eq!(template.difficulty, 3);
        assert_eq!(template.target_prefix, "000");
        assert_eq!(template.coinbase_reward, 10_000_000_000);
        assert_eq!(template.fees, 0);
        assert_eq!(template.txs.len(), 1);
        assert_eq!(template.merkle_root, coinbase.id());
        assert_eq!(template.miner_address, wallet.address());
    }

    #[test]
    fn nonce_partition_covers_space_without_overlap() {
        let threads = 4;
        let mut seen = std::collections::HashSet::new();
        for i in 0..threads {
            let (start, step) = nonce_stride(i, threads);
            let mut nonce = start;
            for _ in 0..10 {
                assert!(seen.insert(nonce), "threads must not overlap");
                nonce += step;
            }
        }
        // The four strides tile exactly 0..40.
        assert_eq!(seen.len(), 40);
        for n in 0..40u64 {
            assert!(seen.contains(&n), "nonce {n} must be covered");
        }
    }

    #[test]
    fn manual_hash_matches_library() {
        // The miner's inline preimage must match Block::compute_hash so mined
        // blocks validate on the node.
        let wallet = Wallet::generate();
        let template = MiningTemplate {
            height: 1,
            previous_hash: veltris::types::Block::genesis().hash,
            difficulty: 1,
            target_prefix: "0".to_string(),
            pow_algorithm: PowAlgorithm::Sha256,
            coinbase_reward: 0,
            fees: 0,
            txs: vec![Tx::coinbase(wallet.address(), 1, 0)],
            merkle_root: String::new(),
            miner_address: wallet.address(),
        };
        let cancel = AtomicBool::new(false);
        let mined = mine(&template, 2, &cancel).unwrap();
        // The library recomputes the same hash and it meets difficulty.
        assert_eq!(mined.block.hash, mined.block.compute_hash());
        assert!(hash_meets_difficulty(
            &mined.block.hash,
            template.difficulty
        ));
    }

    #[test]
    fn external_miner_mines_devnet_veltrishash_block() {
        // A live devnet node advertises VeltrisHash; the external miner must
        // grind and submit a valid VeltrisHash block.
        let (rpc, chain, _pool, _wallet, dir) = live_rpc(); // devnet, height 0
        let template = fetch_template(&rpc).unwrap();
        assert_eq!(template.height, 1);
        // The miner uses the exact devnet consensus parameters from the template.
        assert_eq!(template.pow_algorithm, Network::Devnet.pow_algorithm());
        assert!(matches!(
            template.pow_algorithm,
            PowAlgorithm::Veltrishash { .. }
        ));

        let cancel = AtomicBool::new(false);
        let mined = mine(&template, 1, &cancel).unwrap();
        // The mined hash is the VeltrisHash digest, genuinely not SHA-256.
        assert_eq!(
            mined.block.hash,
            mined.block.pow_hash(template.pow_algorithm)
        );
        assert!(hash_meets_difficulty(
            &mined.block.hash,
            template.difficulty
        ));
        assert_ne!(mined.block.hash, mined.block.compute_hash());

        // The node accepts the VeltrisHash block.
        let submit = submit_block(&rpc, &mined.block).unwrap();
        assert!(submit.accepted, "node must accept the VeltrisHash block");
        assert_eq!(chain.lock().unwrap().height(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mine_once_accepts_against_live_rpc() {
        let (rpc, chain, _pool, _wallet, dir) = live_rpc(); // height 0

        let round = mine_once(&rpc, 1).unwrap();
        assert_eq!(round.height, 1);
        assert!(matches!(round.outcome, MineOutcome::Accepted(_)));
        assert_eq!(chain.lock().unwrap().height(), 1, "node accepted the block");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_template_is_rejected_then_retried() {
        let (rpc, chain, pool, wallet, dir) = live_rpc(); // height 0

        // Fetch a template for height 1.
        let template = fetch_template(&rpc).unwrap();
        assert_eq!(template.height, 1);

        // The node advances on its own before we submit.
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &wallet.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        assert_eq!(chain.lock().unwrap().height(), 1);

        // Mining and submitting the now-stale template is rejected.
        let cancel = AtomicBool::new(false);
        let mined = mine(&template, 1, &cancel).unwrap();
        let submit = submit_block(&rpc, &mined.block).unwrap();
        assert!(!submit.accepted, "stale block must be rejected");
        assert!(
            submit
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("did not extend"),
            "reason was: {:?}",
            submit.reason
        );

        // Retrying fetches a fresh template (height 2) and succeeds.
        let round = mine_once(&rpc, 1).unwrap();
        assert_eq!(round.height, 2);
        assert!(matches!(round.outcome, MineOutcome::Accepted(_)));
        assert_eq!(chain.lock().unwrap().height(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
