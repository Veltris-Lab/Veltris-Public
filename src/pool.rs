//! pool: a minimal mining-pool coordinator.
//!
//! Sits between many external miners and one Veltris node. The pool fetches
//! block templates from the node's RPC and hands them to miners at a *lower*
//! share difficulty, so miners find frequent "shares" (proof they are working)
//! without each one finding a full block. When a share happens to also meet
//! the network difficulty, it is a real block and the pool submits it to the
//! node.
//!
//!   pool [--rpc <node host:port>] [--port <pool port>]
//!        [--share-difficulty <n>] [--config <pool.toml>]
//!
//! Endpoints (served on the pool port):
//!   GET  /pool/template       a node template + the pool's share target
//!   POST /pool/submit_share   {"miner_id","block"} - a mined share
//!   GET  /pool/stats          per-miner share counts + pool totals
//!
//! Payout accounting is share counting only: the pool records how much work
//! each miner contributed. No payout transactions are made.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

use veltris::network::PowAlgorithm;
use veltris::types::{Block, Tx, hash_meets_difficulty};
use veltris::{COIN_NAME, TICKER};

/// Default node RPC address.
const DEFAULT_NODE_RPC: &str = "127.0.0.1:8645";

/// Default pool listen port.
const DEFAULT_PORT: u16 = 8646;

/// Default share difficulty (leading zero hex digits), easier than the
/// network's genesis difficulty of 3.
const DEFAULT_SHARE_DIFFICULTY: u32 = 2;

// ---- config / flags ----

/// Values accepted in a pool.toml config file; CLI flags override these.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    node_rpc: Option<String>,
    port: Option<u16>,
    pool_share_difficulty: Option<u32>,
}

#[derive(Debug, Default)]
struct CliArgs {
    rpc: Option<String>,
    port: Option<u16>,
    share_difficulty: Option<u32>,
    config: Option<PathBuf>,
}

/// Resolved pool settings: CLI over config over defaults.
#[derive(Debug)]
struct PoolArgs {
    node_rpc: String,
    port: u16,
    share_difficulty: u32,
    config_path: Option<PathBuf>,
}

fn parse_flags(args: &[String]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--rpc" => parsed.rpc = Some(value.clone()),
            "--port" => {
                parsed.port = Some(value.parse().map_err(|_| format!("bad port: {value}"))?)
            }
            "--share-difficulty" => {
                parsed.share_difficulty = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad share difficulty: {value}"))?,
                )
            }
            "--config" => parsed.config = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(parsed)
}

fn load_config(path: &Path) -> Result<Config, String> {
    let contents = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read config {}: {err}", path.display()))?;
    toml::from_str(&contents).map_err(|err| format!("invalid config {}: {err}", path.display()))
}

fn resolve(cli: CliArgs) -> Result<PoolArgs, String> {
    let config = match &cli.config {
        Some(path) => load_config(path)?,
        None => Config::default(),
    };
    let share_difficulty = cli
        .share_difficulty
        .or(config.pool_share_difficulty)
        .unwrap_or(DEFAULT_SHARE_DIFFICULTY);
    if share_difficulty == 0 {
        return Err("pool_share_difficulty must be at least 1".to_string());
    }
    Ok(PoolArgs {
        node_rpc: cli
            .rpc
            .or(config.node_rpc)
            .unwrap_or_else(|| DEFAULT_NODE_RPC.to_string()),
        port: cli.port.or(config.port).unwrap_or(DEFAULT_PORT),
        share_difficulty,
        config_path: cli.config,
    })
}

// ---- pool state ----

/// A block template as returned by the node's `GET /mining/template`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct NodeTemplate {
    height: u64,
    previous_hash: String,
    difficulty: u32,
    target_prefix: String,
    /// The node's proof-of-work algorithm; shares are validated against it.
    /// Absent on legacy templates, which default to SHA-256.
    #[serde(default)]
    pow_algorithm: PowAlgorithm,
    coinbase_reward: u64,
    fees: u64,
    txs: Vec<Tx>,
    merkle_root: String,
    miner_address: String,
}

/// Per-miner share accounting (basic payout bookkeeping - no real payouts).
#[derive(Debug, Default, Clone)]
struct MinerStats {
    accepted: u64,
    rejected: u64,
}

/// Shared pool state.
struct Pool {
    node_rpc: String,
    share_difficulty: u32,
    /// The most recently fetched node template (what shares are validated
    /// against).
    template: Option<NodeTemplate>,
    miners: HashMap<String, MinerStats>,
    /// Hashes of already-counted shares, to reject duplicates.
    seen_shares: HashSet<String>,
    blocks_found: u64,
    total_accepted: u64,
    total_rejected: u64,
}

impl Pool {
    fn new(node_rpc: String, share_difficulty: u32) -> Self {
        Pool {
            node_rpc,
            share_difficulty,
            template: None,
            miners: HashMap::new(),
            seen_shares: HashSet::new(),
            blocks_found: 0,
            total_accepted: 0,
            total_rejected: 0,
        }
    }

    fn miner_entry(&mut self, id: &str) -> &mut MinerStats {
        self.miners.entry(id.to_string()).or_default()
    }
}

/// A share submission from a miner.
#[derive(Debug, Deserialize)]
struct ShareRequest {
    miner_id: String,
    block: Block,
}

/// Validate a submitted share block against the pool's current template and
/// share difficulty. `Ok(true)` means the share also meets the network
/// difficulty (a full block); `Ok(false)` means a valid share only.
fn validate_share(
    block: &Block,
    template: &NodeTemplate,
    share_difficulty: u32,
) -> Result<bool, String> {
    if block.height != template.height {
        return Err("wrong height (stale template)".to_string());
    }
    if block.prev_hash != template.previous_hash {
        return Err("wrong previous_hash (stale template)".to_string());
    }
    if block.difficulty != template.difficulty {
        return Err("block difficulty must equal the network difficulty".to_string());
    }
    if block.hash != block.pow_hash(template.pow_algorithm) {
        return Err("block hash does not match its contents".to_string());
    }
    if block.merkle_root() != template.merkle_root {
        return Err("transactions do not match the template (coinbase tampered?)".to_string());
    }
    if !hash_meets_difficulty(&block.hash, share_difficulty) {
        return Err("hash does not meet the share difficulty".to_string());
    }
    Ok(hash_meets_difficulty(&block.hash, template.difficulty))
}

// ---- HTTP routing (pure; testable without sockets) ----

fn ok(value: serde_json::Value) -> (u16, String) {
    (200, value.to_string())
}

fn error(status: u16, message: &str) -> (u16, String) {
    (status, json!({ "error": message }).to_string())
}

/// Dispatch one pool HTTP request. Network I/O to the node happens with no
/// pool lock held.
fn route(method: &str, url: &str, body: &str, pool: &Mutex<Pool>) -> (u16, String) {
    let path = url.split('?').next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match (method, segments.as_slice()) {
        ("GET", ["pool", "template"]) => handle_template(pool),
        ("POST", ["pool", "submit_share"]) => handle_submit_share(pool, body),
        ("GET", ["pool", "stats"]) => handle_stats(pool),
        ("GET", _) | ("POST", _) => error(404, "unknown endpoint"),
        _ => error(405, "method not allowed"),
    }
}

fn handle_template(pool: &Mutex<Pool>) -> (u16, String) {
    let node_rpc = pool.lock().unwrap().node_rpc.clone();
    let template = match fetch_node_template(&node_rpc) {
        Ok(template) => template,
        Err(err) => return error(502, &format!("cannot fetch node template: {err}")),
    };
    let share_difficulty = {
        let mut pool = pool.lock().unwrap();
        pool.template = Some(template.clone());
        pool.share_difficulty
    };
    let mut value = serde_json::to_value(&template).expect("template serializes");
    value["share_difficulty"] = json!(share_difficulty);
    value["share_target_prefix"] = json!("0".repeat(share_difficulty as usize));
    ok(value)
}

fn handle_submit_share(pool: &Mutex<Pool>, body: &str) -> (u16, String) {
    let request: ShareRequest = match serde_json::from_str(body) {
        Ok(request) => request,
        Err(err) => return error(400, &format!("invalid share JSON: {err}")),
    };
    let (template, share_difficulty, node_rpc) = {
        let pool = pool.lock().unwrap();
        match &pool.template {
            Some(template) => (
                template.clone(),
                pool.share_difficulty,
                pool.node_rpc.clone(),
            ),
            None => return error(409, "no template cached; call /pool/template first"),
        }
    };

    let is_block = match validate_share(&request.block, &template, share_difficulty) {
        Ok(is_block) => is_block,
        Err(reason) => {
            let mut pool = pool.lock().unwrap();
            pool.miner_entry(&request.miner_id).rejected += 1;
            pool.total_rejected += 1;
            return ok(json!({ "accepted": false, "reason": reason }));
        }
    };

    // Count the share (rejecting exact duplicates).
    {
        let mut pool = pool.lock().unwrap();
        if !pool.seen_shares.insert(request.block.hash.clone()) {
            pool.miner_entry(&request.miner_id).rejected += 1;
            pool.total_rejected += 1;
            return ok(json!({ "accepted": false, "reason": "duplicate share" }));
        }
        pool.miner_entry(&request.miner_id).accepted += 1;
        pool.total_accepted += 1;
    }

    // A share meeting network difficulty is a real block: forward it.
    let mut node_accepted = false;
    if is_block {
        match submit_block_to_node(&node_rpc, &request.block) {
            Ok(accepted) => {
                node_accepted = accepted;
                if accepted {
                    pool.lock().unwrap().blocks_found += 1;
                }
            }
            Err(_) => node_accepted = false,
        }
    }

    ok(json!({
        "accepted": true,
        "is_block": is_block,
        "block_submitted": is_block,
        "node_accepted": node_accepted,
    }))
}

fn handle_stats(pool: &Mutex<Pool>) -> (u16, String) {
    let pool = pool.lock().unwrap();
    let (network_difficulty, height) = match &pool.template {
        Some(template) => (json!(template.difficulty), json!(template.height)),
        None => (json!(null), json!(null)),
    };
    let mut miners: Vec<serde_json::Value> = pool
        .miners
        .iter()
        .map(|(id, stats)| {
            json!({ "miner_id": id, "accepted": stats.accepted, "rejected": stats.rejected })
        })
        .collect();
    miners.sort_by(|a, b| a["miner_id"].as_str().cmp(&b["miner_id"].as_str()));
    ok(json!({
        "node_rpc": pool.node_rpc,
        "share_difficulty": pool.share_difficulty,
        "network_difficulty": network_difficulty,
        "height": height,
        "blocks_found": pool.blocks_found,
        "total_accepted": pool.total_accepted,
        "total_rejected": pool.total_rejected,
        "miners": miners,
    }))
}

// ---- node RPC client ----

fn fetch_node_template(rpc: &str) -> Result<NodeTemplate, String> {
    let (status, body) = http_call(rpc, "GET", "/mining/template", None)?;
    if status != 200 {
        return Err(format!("template request failed with status {status}"));
    }
    serde_json::from_str(&body).map_err(|err| format!("invalid template JSON: {err}"))
}

/// Submit a full block to the node. Returns whether the node accepted it.
fn submit_block_to_node(rpc: &str, block: &Block) -> Result<bool, String> {
    let body = serde_json::to_string(block).map_err(|err| err.to_string())?;
    let (status, response) = http_call(rpc, "POST", "/mining/submit", Some(&body))?;
    let json: serde_json::Value =
        serde_json::from_str(&response).map_err(|err| format!("bad submit response: {err}"))?;
    Ok(status == 200 && json["accepted"] == true)
}

/// Minimal HTTP/1.1 call over a plain socket (mirrors the faucet/miner client).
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

// ---- server ----

/// Serve the pool HTTP API on `127.0.0.1:port` until the process is stopped.
fn serve(port: u16, pool: Arc<Mutex<Pool>>) -> Result<(), String> {
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|err| format!("failed to listen on port {port}: {err}"))?;
    let addr = server
        .server_addr()
        .to_ip()
        .expect("tcp listener always has an ip address");
    println!("pool:       http://{addr}");
    println!("listening for miners (Ctrl+C to stop)");

    // Graceful Ctrl+C: share counting is in-memory only, so a clean exit is
    // sufficient (nothing to flush to disk).
    let _ = ctrlc::set_handler(|| {
        println!("\npool: shutting down");
        std::process::exit(0);
    });

    for mut request in server.incoming_requests() {
        let body = veltris::rpc::read_body_capped(request.as_reader());
        let method = request.method().as_str().to_string();
        let url = request.url().to_string();
        let (status, payload) = route(&method, &url, &body, &pool);
        let response = tiny_http::Response::from_string(payload)
            .with_status_code(status)
            .with_header(
                tiny_http::Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..])
                    .expect("static header is valid"),
            );
        let _ = request.respond(response);
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_flags(&args).and_then(resolve).map_err(|err| {
        format!(
            "{err}\nusage: pool [--rpc <node host:port>] [--port <pool port>] \
             [--share-difficulty <n>] [--config <pool.toml>]"
        )
    })?;

    println!("{COIN_NAME} ({TICKER}) mining pool");
    if let Some(config_path) = &args.config_path {
        println!("config:     {}", config_path.display());
    }
    println!("node rpc:   http://{}", args.node_rpc);
    println!(
        "share diff: {} (network blocks are harder)",
        args.share_difficulty
    );

    let pool = Arc::new(Mutex::new(Pool::new(args.node_rpc, args.share_difficulty)));
    serve(args.port, pool)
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

    use veltris::chain::Chain;
    use veltris::mempool::Mempool;
    use veltris::network::Network;
    use veltris::p2p::PeerBook;
    use veltris::rpc::start_rpc_server;
    use veltris::types::now_unix_seconds;

    /// Devnet network difficulty (2) and a pool share difficulty (1) below it,
    /// so shares are meaningfully easier than full blocks.
    const NET_TARGET: &str = "00"; // devnet genesis difficulty 2
    const SHARE_DIFFICULTY: u32 = 1;
    const SHARE_TARGET: &str = "0";
    use veltris::wallet::Wallet;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_pool_{tag}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A live node RPC with a fresh chain. Returns (rpc addr, chain, dir).
    fn live_node() -> (String, Arc<Mutex<Chain>>, PathBuf) {
        let dir = temp_dir("node");
        let wallet = Arc::new(Wallet::generate());
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let mempool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        let rpc = start_rpc_server(
            0,
            Arc::clone(&chain),
            Arc::clone(&mempool),
            Arc::clone(&book),
            Arc::clone(&wallet),
        )
        .unwrap()
        .to_string();
        (rpc, chain, dir)
    }

    fn get_template(pool: &Mutex<Pool>) -> serde_json::Value {
        let (status, body) = route("GET", "/pool/template", "", pool);
        assert_eq!(status, 200, "template body: {body}");
        serde_json::from_str(&body).unwrap()
    }

    fn get_stats(pool: &Mutex<Pool>) -> serde_json::Value {
        let (status, body) = route("GET", "/pool/stats", "", pool);
        assert_eq!(status, 200);
        serde_json::from_str(&body).unwrap()
    }

    /// The proof-of-work algorithm advertised by a pool/node template.
    fn template_algo(template: &serde_json::Value) -> PowAlgorithm {
        serde_json::from_value(template["pow_algorithm"].clone())
            .expect("template carries a pow_algorithm")
    }

    /// The base (unmined) block a miner builds from a pool template.
    fn share_base(template: &serde_json::Value) -> Block {
        Block {
            height: template["height"].as_u64().unwrap(),
            prev_hash: template["previous_hash"].as_str().unwrap().to_string(),
            timestamp: now_unix_seconds(),
            nonce: 0,
            difficulty: template["difficulty"].as_u64().unwrap() as u32,
            txs: serde_json::from_value(template["txs"].clone()).unwrap(),
            hash: String::new(),
        }
    }

    /// Grind from `start` until the hash (under `algo`) starts with `want`
    /// (and not `avoid`).
    fn grind(
        mut block: Block,
        start: u64,
        want: &str,
        avoid: Option<&str>,
        algo: PowAlgorithm,
    ) -> Block {
        block.nonce = start;
        loop {
            block.hash = block.pow_hash(algo);
            if block.hash.starts_with(want) && avoid.map_or(true, |a| !block.hash.starts_with(a)) {
                return block;
            }
            block.nonce += 1;
        }
    }

    fn submit_share(pool: &Mutex<Pool>, miner_id: &str, block: &Block) -> serde_json::Value {
        let body = json!({ "miner_id": miner_id, "block": block }).to_string();
        let (status, resp) = route("POST", "/pool/submit_share", &body, pool);
        assert_eq!(status, 200, "share body: {resp}");
        serde_json::from_str(&resp).unwrap()
    }

    fn miner_row<'a>(stats: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
        stats["miners"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["miner_id"] == id)
            .expect("miner present in stats")
    }

    #[test]
    fn share_difficulty_config_resolves() {
        // Default.
        let args = resolve(parse_flags(&[]).unwrap()).unwrap();
        assert_eq!(args.share_difficulty, DEFAULT_SHARE_DIFFICULTY);
        assert_eq!(args.node_rpc, DEFAULT_NODE_RPC);
        assert_eq!(args.port, DEFAULT_PORT);

        // From config.
        let path = temp_dir("cfg").with_extension("toml");
        std::fs::create_dir_all(path.parent().unwrap()).ok();
        std::fs::write(&path, "pool_share_difficulty = 4\nport = 9000\n").unwrap();
        let args =
            resolve(parse_flags(&["--config".into(), path.to_str().unwrap().into()]).unwrap())
                .unwrap();
        assert_eq!(args.share_difficulty, 4);
        assert_eq!(args.port, 9000);

        // CLI overrides config.
        let args = resolve(
            parse_flags(&[
                "--config".into(),
                path.to_str().unwrap().into(),
                "--share-difficulty".into(),
                "1".into(),
            ])
            .unwrap(),
        )
        .unwrap();
        assert_eq!(args.share_difficulty, 1);

        // Zero rejected.
        assert!(resolve(parse_flags(&["--share-difficulty".into(), "0".into()]).unwrap()).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn pool_fetches_node_template() {
        let (rpc, _chain, dir) = live_node(); // height 0
        let pool = Mutex::new(Pool::new(rpc, SHARE_DIFFICULTY));

        let template = get_template(&pool);
        assert_eq!(template["height"], 1);
        // Devnet mines at its reduced starting difficulty (2).
        assert_eq!(
            template["difficulty"],
            Network::Devnet.genesis_difficulty(),
            "network difficulty"
        );
        assert_eq!(template["target_prefix"], NET_TARGET);
        // Devnet advertises VeltrisHash; the pool relays it so miners can hash.
        assert_eq!(template["pow_algorithm"]["name"], "veltrishash");
        assert_eq!(
            template["share_difficulty"], SHARE_DIFFICULTY,
            "pool share difficulty"
        );
        assert_eq!(template["share_target_prefix"], SHARE_TARGET);
        assert!(
            !template["txs"].as_array().unwrap().is_empty(),
            "coinbase present"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pool_uses_exact_devnet_params() {
        // The pool relays the node's template verbatim, so the pow_algorithm it
        // hands miners is byte-for-byte the devnet consensus parameters.
        let (rpc, _chain, dir) = live_node();
        let pool = Mutex::new(Pool::new(rpc, SHARE_DIFFICULTY));
        let template = get_template(&pool);
        assert_eq!(template_algo(&template), Network::Devnet.pow_algorithm());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn miner_share_accepted() {
        let (rpc, _chain, dir) = live_node();
        let pool = Mutex::new(Pool::new(rpc, SHARE_DIFFICULTY));
        let template = get_template(&pool);
        let algo = template_algo(&template);

        // A share that meets the share target but not the full block target.
        let share = grind(
            share_base(&template),
            0,
            SHARE_TARGET,
            Some(NET_TARGET),
            algo,
        );
        let resp = submit_share(&pool, "miner-1", &share);
        assert_eq!(resp["accepted"], true);
        assert_eq!(resp["is_block"], false);
        assert_eq!(resp["block_submitted"], false);

        let stats = get_stats(&pool);
        assert_eq!(miner_row(&stats, "miner-1")["accepted"], 1);
        assert_eq!(stats["total_accepted"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_share_rejected() {
        let (rpc, _chain, dir) = live_node();
        let pool = Mutex::new(Pool::new(rpc, SHARE_DIFFICULTY));
        let template = get_template(&pool);
        let algo = template_algo(&template);

        // A hash that does not meet the share difficulty (no leading share target).
        let mut weak = share_base(&template);
        loop {
            weak.hash = weak.pow_hash(algo);
            if !weak.hash.starts_with(SHARE_TARGET) {
                break;
            }
            weak.nonce += 1;
        }
        let resp = submit_share(&pool, "miner-1", &weak);
        assert_eq!(resp["accepted"], false);
        assert!(
            resp["reason"]
                .as_str()
                .unwrap()
                .contains("share difficulty"),
            "reason: {resp}"
        );

        // A share whose coinbase was tampered with (Merkle mismatch): the
        // recipient is changed, then a fresh hash is ground for it.
        let mut tampered = share_base(&template);
        tampered.txs[0].to = Wallet::generate().address(); // steal the reward
        let tampered = grind(tampered, 0, SHARE_TARGET, None, algo);
        let resp = submit_share(&pool, "miner-1", &tampered);
        assert_eq!(resp["accepted"], false);
        assert!(
            resp["reason"].as_str().unwrap().contains("transactions"),
            "reason: {resp}"
        );

        let stats = get_stats(&pool);
        assert_eq!(miner_row(&stats, "miner-1")["rejected"], 2);
        assert_eq!(stats["total_rejected"], 2);
        assert_eq!(stats["total_accepted"], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_valid_share_submitted_to_node() {
        let (rpc, chain, dir) = live_node(); // height 0
        let pool = Mutex::new(Pool::new(rpc, SHARE_DIFFICULTY));
        let template = get_template(&pool);
        let algo = template_algo(&template);

        // A share meeting the full network difficulty: a real block.
        let block = grind(share_base(&template), 0, NET_TARGET, None, algo);
        let resp = submit_share(&pool, "miner-1", &block);
        assert_eq!(resp["accepted"], true);
        assert_eq!(resp["is_block"], true);
        assert_eq!(resp["block_submitted"], true);
        assert_eq!(resp["node_accepted"], true);

        // The node adopted the block.
        assert_eq!(chain.lock().unwrap().height(), 1);
        assert_eq!(chain.lock().unwrap().tip().hash, block.hash);

        let stats = get_stats(&pool);
        assert_eq!(stats["blocks_found"], 1);
        assert_eq!(miner_row(&stats, "miner-1")["accepted"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_show_miner_shares() {
        let (rpc, _chain, dir) = live_node();
        let pool = Mutex::new(Pool::new(rpc, SHARE_DIFFICULTY));
        let template = get_template(&pool);
        let algo = template_algo(&template);
        let base = share_base(&template);

        // miner-1: two distinct shares (different starting nonces).
        submit_share(
            &pool,
            "miner-1",
            &grind(base.clone(), 0, SHARE_TARGET, Some(NET_TARGET), algo),
        );
        submit_share(
            &pool,
            "miner-1",
            &grind(base.clone(), 500_000, SHARE_TARGET, Some(NET_TARGET), algo),
        );
        // miner-2: one good share, one weak (rejected) share.
        submit_share(
            &pool,
            "miner-2",
            &grind(
                base.clone(),
                1_000_000,
                SHARE_TARGET,
                Some(NET_TARGET),
                algo,
            ),
        );
        let mut weak = base.clone();
        weak.nonce = 3;
        loop {
            weak.hash = weak.pow_hash(algo);
            if !weak.hash.starts_with(SHARE_TARGET) {
                break;
            }
            weak.nonce += 1;
        }
        submit_share(&pool, "miner-2", &weak);

        let stats = get_stats(&pool);
        assert_eq!(stats["total_accepted"], 3);
        assert_eq!(stats["total_rejected"], 1);
        assert_eq!(miner_row(&stats, "miner-1")["accepted"], 2);
        assert_eq!(miner_row(&stats, "miner-2")["accepted"], 1);
        assert_eq!(miner_row(&stats, "miner-2")["rejected"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
