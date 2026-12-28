//! node: interactive local Veltris node.
//!
//! Usage:
//!   node [--config <veltris.toml>] [--data <folder>] [--wallet <wallet.json>]
//!        [--port <port>] [--boot <host:port>] [--rpc-port <port>]
//!        [--explorer-port <port>] [--headless] [--mine-interval <secs>]
//!
//! --config loads settings from a TOML file (see veltris.example.toml);
//! CLI flags override config values, which override built-in defaults.
//! The config never holds private keys - `wallet_path` points at a wallet
//! file, and unknown config keys are rejected.
//!
//! Defaults: --data data, --wallet wallet.json (create one with wallet_gen).
//! --port starts a P2P listener serving blocks to other local nodes;
//! --boot syncs from that peer at startup and is the default for `sync`;
//! --rpc-port starts the local HTTP JSON API (see src/rpc.rs);
//! --explorer-port starts the local HTML block explorer (see src/explorer.rs);
//! --headless skips the interactive CLI and keeps the servers running until
//! Ctrl+C (stdin EOF does not stop a headless node);
//! --mine-interval starts a background miner that wakes every N seconds and
//! mines a block when there is a reward to claim or pending transactions to
//! confirm (works in both interactive and headless mode).
//! --max-inbound / --max-inbound-per-ip cap simultaneous inbound P2P
//! connections in total and per remote IP (defaults 128 / 8); connections over
//! a cap are closed immediately, not banned.
//!
//! Commands:
//!   help                          show the command list
//!   bal                           confirmed / pending / projected balance
//!   mine                          mine the next block to this wallet
//!   tx <to> <amount_vltr> <fee_vltr>   send VLTR (decimals allowed)
//!   sync [host:port]              pull missing blocks from a peer
//!   exit                          quit

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use veltris::chain::Chain;
use veltris::mempool::{
    DEFAULT_MAX_MEMPOOL_PER_ADDRESS, DEFAULT_MAX_MEMPOOL_TXS, DEFAULT_MIN_RELAY_FEE, Mempool,
    MempoolPolicy,
};
use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, auto_mine_tick, mine_next_block};
use veltris::network::Network;
use veltris::p2p::{DEFAULT_BAN_DURATION_SECS, DEFAULT_BAN_THRESHOLD, InvItem, PeerBook};
use veltris::types::{
    Block, Tx, block_reward_stardust, format_vltr, format_vltr_signed, parse_vltr,
};
use veltris::wallet::Wallet;
use veltris::{COIN_NAME, TICKER, explorer, p2p, rpc};

/// How often the background loop retries known peers.
const PEER_SYNC_INTERVAL_SECS: u64 = 30;

/// Values accepted in a veltris.toml config file. Everything is optional;
/// CLI flags override these. Unknown keys reject the file, so a private key
/// can never silently live here - `wallet_path` points at a wallet file.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    data_dir: Option<PathBuf>,
    wallet_path: Option<PathBuf>,
    p2p_port: Option<u16>,
    rpc_port: Option<u16>,
    explorer_port: Option<u16>,
    mine_interval: Option<u64>,
    headless: Option<bool>,
    peers: Option<Vec<String>>,
    /// Seed peers to bootstrap from on startup (in addition to `peers`).
    seeds: Option<Vec<String>>,
    network: Option<Network>,
    max_mempool_txs: Option<usize>,
    max_mempool_per_address: Option<usize>,
    /// Minimum relay fee as a decimal VLTR string (e.g. "0.000001").
    min_relay_fee: Option<String>,
    ban_threshold: Option<u32>,
    ban_duration_seconds: Option<u64>,
    /// Maximum simultaneous inbound P2P connections (total).
    max_inbound_connections: Option<usize>,
    /// Maximum simultaneous inbound P2P connections from a single remote IP.
    max_inbound_connections_per_ip: Option<usize>,
    log_level: Option<String>,
    log_file: Option<PathBuf>,
    /// On-disk storage format: "v2" (default, append-only) or "v1" (legacy compatibility/migration).
    storage_format: Option<String>,
}

/// Raw CLI flags: `None` means "not given", so config values can fill in.
#[derive(Debug, Default)]
struct CliArgs {
    config: Option<PathBuf>,
    data: Option<PathBuf>,
    wallet: Option<PathBuf>,
    port: Option<u16>,
    boot: Option<String>,
    rpc_port: Option<u16>,
    explorer_port: Option<u16>,
    mine_interval: Option<u64>,
    headless: bool,
    network: Option<Network>,
    max_mempool_txs: Option<usize>,
    max_mempool_per_address: Option<usize>,
    /// Minimum relay fee already parsed into Stardust.
    min_relay_fee: Option<u64>,
    seeds: Vec<String>,
    max_inbound_connections: Option<usize>,
    max_inbound_connections_per_ip: Option<usize>,
    log_level: Option<String>,
    log_file: Option<PathBuf>,
    storage_format: Option<veltris::chain::StorageFormat>,
}

/// Final resolved settings: CLI over config over built-in defaults.
#[derive(Debug)]
struct Args {
    data: PathBuf,
    wallet: PathBuf,
    port: Option<u16>,
    boot: Option<String>,
    rpc_port: Option<u16>,
    explorer_port: Option<u16>,
    headless: bool,
    mine_interval: Option<u64>,
    network: Network,
    mempool_policy: MempoolPolicy,
    ban_threshold: u32,
    ban_duration_secs: u64,
    conn_limits: veltris::p2p::ConnLimits,
    config_path: Option<PathBuf>,
    config_peers: Vec<String>,
    seeds: Vec<String>,
    log_level: veltris::logging::LogLevel,
    log_file: Option<PathBuf>,
    storage_format: veltris::chain::StorageFormat,
}

fn parse_cli(args: &[String]) -> Result<CliArgs, String> {
    let mut parsed = CliArgs::default();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        // Flags without a value.
        if flag == "--headless" {
            parsed.headless = true;
            continue;
        }
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--config" => parsed.config = Some(PathBuf::from(value)),
            "--data" => parsed.data = Some(PathBuf::from(value)),
            "--wallet" => parsed.wallet = Some(PathBuf::from(value)),
            "--port" => {
                parsed.port = Some(value.parse().map_err(|_| format!("bad port: {value}"))?)
            }
            "--rpc-port" => {
                parsed.rpc_port = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad rpc port: {value}"))?,
                )
            }
            "--explorer-port" => {
                parsed.explorer_port = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad explorer port: {value}"))?,
                )
            }
            "--boot" => parsed.boot = Some(value.clone()),
            "--mine-interval" => {
                parsed.mine_interval = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad mine interval: {value}"))?,
                )
            }
            "--network" => parsed.network = Some(Network::parse(value)?),
            "--max-mempool-txs" => {
                parsed.max_mempool_txs = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad max mempool txs: {value}"))?,
                )
            }
            "--max-mempool-per-address" => {
                parsed.max_mempool_per_address = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad max mempool per address: {value}"))?,
                )
            }
            "--min-relay-fee" => {
                parsed.min_relay_fee = Some(parse_vltr(value).ok_or_else(|| {
                    format!("bad min relay fee: {value} (VLTR, up to 8 decimals)")
                })?)
            }
            "--seeds" => {
                // Comma-separated list of seed peers; may also be repeated.
                for s in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    parsed.seeds.push(s.to_string());
                }
            }
            "--log-level" => parsed.log_level = Some(value.clone()),
            "--max-inbound" => {
                parsed.max_inbound_connections = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad max inbound connections: {value}"))?,
                )
            }
            "--max-inbound-per-ip" => {
                parsed.max_inbound_connections_per_ip = Some(
                    value
                        .parse()
                        .map_err(|_| format!("bad max inbound connections per IP: {value}"))?,
                )
            }
            "--log-file" => parsed.log_file = Some(PathBuf::from(value)),
            "--storage-format" => {
                parsed.storage_format = Some(veltris::chain::StorageFormat::parse(value)?);
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(parsed)
}

fn load_config(path: &std::path::Path) -> Result<Config, String> {
    let contents = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read config {}: {err}", path.display()))?;
    toml::from_str(&contents).map_err(|err| format!("invalid config {}: {err}", path.display()))
}

/// Merge CLI flags over config values over defaults, then validate.
fn resolve(cli: CliArgs) -> Result<Args, String> {
    let config = match &cli.config {
        Some(path) => load_config(path)?,
        None => Config::default(),
    };
    // Minimum relay fee: CLI (already Stardust) over config (VLTR string) over
    // the built-in default.
    let min_relay_fee = match cli.min_relay_fee {
        Some(stardust) => stardust,
        None => match &config.min_relay_fee {
            Some(vltr) => {
                parse_vltr(vltr).ok_or_else(|| format!("bad min_relay_fee in config: {vltr}"))?
            }
            None => DEFAULT_MIN_RELAY_FEE,
        },
    };
    let mempool_policy = MempoolPolicy {
        max_pending: cli
            .max_mempool_txs
            .or(config.max_mempool_txs)
            .unwrap_or(DEFAULT_MAX_MEMPOOL_TXS),
        max_per_address: cli
            .max_mempool_per_address
            .or(config.max_mempool_per_address)
            .unwrap_or(DEFAULT_MAX_MEMPOOL_PER_ADDRESS),
        min_relay_fee,
    };
    if mempool_policy.max_pending == 0 {
        return Err("max mempool txs must be at least 1".to_string());
    }
    if mempool_policy.max_per_address == 0 {
        return Err("max mempool per address must be at least 1".to_string());
    }
    // Inbound connection limits: CLI over config over built-in defaults, then
    // validated (nonzero, per-IP cap not above the total) with a clear error.
    let default_limits = veltris::p2p::ConnLimits::default();
    let conn_limits = veltris::p2p::ConnLimits {
        max_inbound: cli
            .max_inbound_connections
            .or(config.max_inbound_connections)
            .unwrap_or(default_limits.max_inbound),
        max_inbound_per_ip: cli
            .max_inbound_connections_per_ip
            .or(config.max_inbound_connections_per_ip)
            .unwrap_or(default_limits.max_inbound_per_ip),
    };
    conn_limits.validate()?;
    let args = Args {
        data: cli
            .data
            .or(config.data_dir)
            .unwrap_or_else(|| PathBuf::from("data")),
        wallet: cli
            .wallet
            .or(config.wallet_path)
            .unwrap_or_else(|| PathBuf::from("wallet.json")),
        port: cli.port.or(config.p2p_port),
        rpc_port: cli.rpc_port.or(config.rpc_port),
        explorer_port: cli.explorer_port.or(config.explorer_port),
        mine_interval: cli.mine_interval.or(config.mine_interval),
        headless: cli.headless || config.headless.unwrap_or(false),
        network: cli.network.or(config.network).unwrap_or(Network::Devnet),
        mempool_policy,
        ban_threshold: config.ban_threshold.unwrap_or(DEFAULT_BAN_THRESHOLD),
        ban_duration_secs: config
            .ban_duration_seconds
            .unwrap_or(DEFAULT_BAN_DURATION_SECS),
        conn_limits,
        boot: cli.boot,
        config_path: cli.config,
        config_peers: config.peers.unwrap_or_default(),
        // Seeds: CLI seeds first, then config seeds; deduped later against
        // peers.json when they are added.
        seeds: {
            let mut s = cli.seeds;
            s.extend(config.seeds.unwrap_or_default());
            s
        },
        log_level: {
            let raw = cli.log_level.or(config.log_level);
            match raw {
                Some(v) => veltris::logging::LogLevel::parse(&v)?,
                None => veltris::logging::LogLevel::Info,
            }
        },
        log_file: cli.log_file.or(config.log_file),
        // Storage format: CLI over config over the v2 default.
        storage_format: {
            match cli.storage_format {
                Some(f) => f,
                None => match &config.storage_format {
                    Some(s) => veltris::chain::StorageFormat::parse(s)?,
                    None => veltris::chain::StorageFormat::V2,
                },
            }
        },
    };
    if args.mine_interval == Some(0) {
        return Err("mine interval must be at least 1 second".to_string());
    }
    // Catch typos in configured seeds/peers up front with a clear message,
    // instead of silently skipping them at connect time. Uses the same syntax
    // check the peer book applies, so a valid address is never rejected here.
    validate_peer_addresses(&args.seeds, &args.config_peers)?;
    Ok(args)
}

/// Validate that every configured seed and peer is a well-formed `host:port`
/// address, reporting all malformed entries together with a friendly, actionable
/// error. An address that passes here is exactly one the node can attempt to use.
fn validate_peer_addresses(seeds: &[String], peers: &[String]) -> Result<(), String> {
    let mut bad: Vec<String> = Vec::new();
    for (label, list) in [("seed", seeds), ("peer", peers)] {
        for addr in list {
            if !veltris::p2p::valid_peer_addr(addr.trim()) {
                bad.push(format!("  {label}: '{addr}'"));
            }
        }
    }
    if bad.is_empty() {
        return Ok(());
    }
    Err(format!(
        "malformed address(es) in configuration:\n{}\n\
         each must be host:port with a nonzero port \
         (e.g. seed1.example:9633, 127.0.0.1:9633, or [2001:db8::1]:9633) — \
         fix or remove the entries above",
        bad.join("\n")
    ))
}

/// Refuse to start if the configured local ports collide with each other or are
/// already in use. Clear, human-readable errors for operators.
fn check_local_ports(args: &Args) -> Result<(), String> {
    let ports: Vec<(&str, u16)> = [
        ("p2p", args.port),
        ("rpc", args.rpc_port),
        ("explorer", args.explorer_port),
    ]
    .into_iter()
    .filter_map(|(label, p)| p.map(|p| (label, p)))
    .collect();
    // Duplicate local ports (e.g. --rpc-port == --explorer-port).
    for i in 0..ports.len() {
        for j in (i + 1)..ports.len() {
            if ports[i].1 == ports[j].1 {
                return Err(format!(
                    "port conflict: {} and {} are both set to {} — each service needs its own port",
                    ports[i].0, ports[j].0, ports[i].1
                ));
            }
        }
    }
    // Already-bound ports.
    for (label, port) in &ports {
        match std::net::TcpListener::bind(("127.0.0.1", *port)) {
            Ok(l) => drop(l),
            Err(err) => {
                return Err(format!(
                    "{label} port {port} is already in use ({err}) — stop the other process or choose a different port"
                ));
            }
        }
    }
    Ok(())
}

fn print_help() {
    println!("commands:");
    println!("  help                               this list");
    println!("  bal                                confirmed / pending / projected balance");
    println!("  mine                               mine the next block to this wallet");
    println!("  tx <to> <amount_vltr> <fee_vltr>   send VLTR (decimals allowed, e.g. 1.5)");
    println!("  relay_tx <peer> <to> <amount_vltr> <fee_vltr>");
    println!("                                     send VLTR and relay the tx to a peer");
    println!("  sync [host:port]                   pull missing blocks from a peer");
    println!("  peers                              list known peers");
    println!("  peer_scores                        list peers with score + ban status");
    println!("  ban_peer <host:port>               temporarily ban a peer");
    println!("  unban_peer <host:port>             lift a peer's ban");
    println!("  add_peer <host:port>               add a peer to peers.json");
    println!("  remove_peer <host:port>            remove a peer from peers.json");
    println!("  reindex                            rebuild the chain index from disk");
    println!("  exit                               quit");
}

fn cmd_bal(chain: &Mutex<Chain>, pool: &Mutex<Mempool>, address: &str) {
    let chain = chain.lock().unwrap();
    let pool = pool.lock().unwrap();
    let confirmed = chain.balance(address);
    let pending = pool.pending_balance(address);
    let projected = i128::from(confirmed) + pending;
    println!(
        "confirmed: {} {TICKER} ({} Stardust)",
        format_vltr(confirmed),
        confirmed
    );
    println!(
        "pending:   {} {TICKER} ({} Stardust)",
        format_vltr_signed(pending),
        pending
    );
    println!(
        "projected: {} {TICKER} ({} Stardust)",
        format_vltr_signed(projected),
        projected
    );
}

/// Mine the next block to `address`. Returns the mined block so the caller
/// can announce it to peers.
fn cmd_mine(chain: &Mutex<Chain>, pool: &Mutex<Mempool>, address: &str) -> Option<Block> {
    let mut chain = chain.lock().unwrap();
    let mut pool = pool.lock().unwrap();
    println!("mining block {}...", chain.height() + 1);
    match mine_next_block(&mut chain, &mut pool, address, DEFAULT_MAX_BLOCK_TXS) {
        Ok(block) => {
            let fees = block.total_fees().unwrap_or(0);
            println!("accepted block {}", block.height);
            println!("  hash:       {}", block.hash);
            println!("  difficulty: {}", block.difficulty);
            println!("  txs:        {} (plus coinbase)", block.txs.len() - 1);
            println!(
                "  reward:     {} {TICKER} (+ {} {TICKER} fees)",
                format_vltr(block_reward_stardust(block.height)),
                format_vltr(fees)
            );
            Some(block)
        }
        Err(err) => {
            println!("mining failed: {err}");
            None
        }
    }
}

/// Build, sign, and admit a transaction to the local mempool. Returns the
/// admitted transaction (locks are released before this returns, so callers
/// can do network I/O with it).
fn submit_local_tx(
    chain: &Mutex<Chain>,
    pool: &Mutex<Mempool>,
    wallet: &Wallet,
    to: &str,
    amount: u64,
    fee: u64,
) -> Result<Tx, String> {
    let chain = chain.lock().unwrap();
    let mut pool = pool.lock().unwrap();
    let nonce = pool.next_nonce(&chain, &wallet.address());
    let mut tx = Tx::new_unsigned(wallet.address(), to.to_string(), amount, fee, nonce);
    tx.sign(wallet);
    pool.add_tx(tx.clone(), &chain).map_err(|e| e.to_string())?;
    Ok(tx)
}

/// Parse the `<to> <amount> <fee>` triple shared by `tx` and `relay_tx`.
fn parse_transfer_args<'a>(
    to: &'a str,
    amount: &str,
    fee: &str,
) -> Result<(&'a str, u64, u64), String> {
    let amount = parse_vltr(amount)
        .ok_or_else(|| format!("bad amount: {amount} (use VLTR, up to 8 decimals)"))?;
    let fee =
        parse_vltr(fee).ok_or_else(|| format!("bad fee: {fee} (use VLTR, up to 8 decimals)"))?;
    Ok((to, amount, fee))
}

fn cmd_tx(
    chain: &Mutex<Chain>,
    pool: &Mutex<Mempool>,
    wallet: &Wallet,
    args: &[&str],
) -> Option<Tx> {
    let [to, amount, fee] = args else {
        println!("usage: tx <to_address> <amount_vltr> <fee_vltr>");
        return None;
    };
    let (to, amount, fee) = match parse_transfer_args(to, amount, fee) {
        Ok(parsed) => parsed,
        Err(err) => {
            println!("{err}");
            return None;
        }
    };
    match submit_local_tx(chain, pool, wallet, to, amount, fee) {
        Ok(tx) => {
            println!("tx accepted into mempool (nonce {})", tx.nonce);
            println!("  id: {}", tx.id());
            println!(
                "  {} {TICKER} + {} {TICKER} fee -> {to}",
                format_vltr(amount),
                format_vltr(fee)
            );
            Some(tx)
        }
        Err(err) => {
            println!("tx rejected: {err}");
            None
        }
    }
}

fn cmd_relay_tx(
    chain: &Mutex<Chain>,
    pool: &Mutex<Mempool>,
    wallet: &Wallet,
    args: &[&str],
) -> Option<Tx> {
    let [peer, to, amount, fee] = args else {
        println!("usage: relay_tx <peer_addr> <to_address> <amount_vltr> <fee_vltr>");
        return None;
    };
    let (to, amount, fee) = match parse_transfer_args(to, amount, fee) {
        Ok(parsed) => parsed,
        Err(err) => {
            println!("{err}");
            return None;
        }
    };
    // Local mempool first; if our own node rejects it, never bother the peer.
    let tx = match submit_local_tx(chain, pool, wallet, to, amount, fee) {
        Ok(tx) => tx,
        Err(err) => {
            println!("tx rejected locally: {err}");
            return None;
        }
    };
    println!("tx accepted locally (nonce {})", tx.nonce);
    println!("  id: {}", tx.id());
    match p2p::submit_tx_to_peer(peer, &tx) {
        Ok(txid) => println!("peer {peer} accepted tx {txid}"),
        Err(err) => println!("peer relay failed: {err} (tx stays in the local mempool)"),
    }
    Some(tx)
}

/// Background miner: wake every `interval_secs`, mine one block when there
/// is a reward to claim or pending txs to confirm, otherwise skip the tick.
fn start_auto_miner(
    interval_secs: u64,
    chain: Arc<Mutex<Chain>>,
    pool: Arc<Mutex<Mempool>>,
    book: Arc<Mutex<PeerBook>>,
    self_addr: Option<String>,
    miner_address: String,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(interval_secs));
            match auto_mine_tick(&chain, &pool, &miner_address, DEFAULT_MAX_BLOCK_TXS) {
                None => {} // reward exhausted and mempool empty: skip
                Some(Ok(block)) => {
                    let fees = block.total_fees().unwrap_or(0);
                    println!(
                        "[auto-miner] accepted block {} ({} tx + coinbase, \
                         reward {} {TICKER}, fees {} {TICKER})",
                        block.height,
                        block.txs.len() - 1,
                        format_vltr(block_reward_stardust(block.height)),
                        format_vltr(fees),
                    );
                    io::stdout().flush().ok();
                    // Gossip the new block to peers immediately.
                    p2p::broadcast_inv(
                        &book,
                        None,
                        self_addr.as_deref(),
                        vec![InvItem::Block(block.hash.clone())],
                        &chain,
                        &pool,
                    );
                }
                Some(Err(err)) => {
                    println!("[auto-miner] mining failed: {err}");
                    io::stdout().flush().ok();
                }
            }
        }
    });
}

fn cmd_reindex(chain: &Mutex<Chain>) {
    let mut chain = chain.lock().unwrap();
    match chain.rebuild_index() {
        Ok(()) => println!(
            "index rebuilt: {} transactions indexed up to height {}",
            chain.indexed_tx_count(),
            chain.height()
        ),
        Err(err) => println!("reindex failed: {err}"),
    }
}

fn cmd_peers(book: &Mutex<PeerBook>) {
    let book = book.lock().unwrap();
    if book.is_empty() {
        println!("no known peers (add one with: add_peer <host:port>)");
        return;
    }
    println!("{} known peer(s):", book.len());
    for peer in book.list() {
        println!("  {peer}");
    }
}

fn cmd_peer_scores(book: &Mutex<PeerBook>) {
    let statuses = book.lock().unwrap().statuses();
    if statuses.is_empty() {
        println!("no known peers");
        return;
    }
    println!("{} peer(s):", statuses.len());
    for status in statuses {
        match status.banned_until {
            Some(until) => println!(
                "  {} score {} BANNED until {}",
                status.address, status.score, until
            ),
            None => println!("  {} score {}", status.address, status.score),
        }
    }
}

fn cmd_ban_peer(addr: &str, book: &Mutex<PeerBook>) {
    book.lock().unwrap().ban(addr);
    println!("banned {addr}");
}

fn cmd_unban_peer(addr: &str, book: &Mutex<PeerBook>) {
    book.lock().unwrap().unban(addr);
    println!("unbanned {addr}");
}

fn cmd_add_peer(addr: &str, book: &Mutex<PeerBook>) {
    match book.lock().unwrap().add(addr) {
        Ok(true) => println!("added peer {addr} (saved to peers.json)"),
        Ok(false) => println!("peer {addr} is already known"),
        Err(err) => println!("{err}"),
    }
}

fn cmd_remove_peer(addr: &str, book: &Mutex<PeerBook>) {
    match book.lock().unwrap().remove(addr) {
        Ok(true) => println!("removed peer {addr}"),
        Ok(false) => println!("peer {addr} is not in the peer list"),
        Err(err) => println!("{err}"),
    }
}

/// Background peer sync: every [`PEER_SYNC_INTERVAL_SECS`], try each known
/// peer. Unreachable peers are skipped quietly; adopted blocks are logged.
fn start_peer_sync_loop(
    book: Arc<Mutex<PeerBook>>,
    chain: Arc<Mutex<Chain>>,
    pool: Arc<Mutex<Mempool>>,
) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(PEER_SYNC_INTERVAL_SECS));
            for (peer, result) in p2p::sync_and_score(&book, &chain, &pool) {
                if let Ok(connected) = result {
                    if connected > 0 {
                        println!(
                            "[peer-sync] adopted {connected} block(s) from {peer}; \
                             tip height {}",
                            chain.lock().unwrap().height()
                        );
                        io::stdout().flush().ok();
                    }
                }
            }
        }
    });
}

fn cmd_sync(addr: Option<&str>, chain: &Mutex<Chain>, pool: &Mutex<Mempool>) {
    let Some(addr) = addr else {
        println!("no peer address; use: sync <host:port> (or start with --boot)");
        return;
    };
    println!("syncing from {addr}...");
    match p2p::sync_with_peer(addr, chain, pool) {
        Ok(applied) => println!(
            "synced {applied} block(s); tip height {}",
            chain.lock().unwrap().height()
        ),
        Err(err) => println!("sync failed: {err}"),
    }
}

/// One-time migration from storage v1 (`chain.json`) to v2 (append-only).
/// `node migrate-storage --data <dir> [--network <net>] [--dry-run] [--rollback]`.
/// Validate-before-commit: builds v2 in a temp dir, re-verifies every derived
/// value against the validated v1 chain, then activates atomically. Wallets are
/// never touched.
fn migrate_storage(argv: &[String]) -> Result<(), String> {
    use veltris::chain::{Chain, StorageFormat};
    use veltris::storage_v2::StorageV2;

    let mut data: Option<PathBuf> = None;
    let mut network = Network::Devnet;
    let (mut dry_run, mut rollback) = (false, false);
    let mut it = argv.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--data" => data = Some(PathBuf::from(it.next().ok_or("missing --data value")?)),
            "--network" => network = Network::parse(it.next().ok_or("missing --network value")?)?,
            "--dry-run" => dry_run = true,
            "--rollback" => rollback = true,
            "--yes" => {}
            other => return Err(format!("unknown migrate-storage flag {other}")),
        }
    }
    let data = data.ok_or("migrate-storage requires --data <dir>")?;
    let chain_json = data.join("chain.json");
    let bak = data.join("chain.json.bak");

    if rollback {
        if !bak.exists() {
            return Err("no chain.json.bak to roll back to".into());
        }
        // Crash-safe teardown ordering:
        //   1. restore chain.json so a valid v1 store exists throughout;
        //   2. remove metadata.json FIRST — the v2 commit marker — so the store
        //      stops being seen as a live v2 store before any data it points at
        //      is deleted;
        //   3. only then remove blocks.dat/idx/chainstate and the lock.
        // A crash at any step leaves either a valid v1 store (chain.json present)
        // or a recoverable v2 store (blocks.dat + rebuildable metadata), never a
        // marker pointing at deleted data.
        std::fs::rename(&bak, &chain_json).map_err(|e| format!("restore chain.json: {e}"))?;
        let _ = std::fs::remove_file(data.join("metadata.json")); // 2. invalidate marker
        for f in ["blocks.dat", "blocks.idx", "chainstate.dat", ".lock"] {
            let _ = std::fs::remove_file(data.join(f)); // 3. remove backing data
        }
        println!("rolled back to storage v1 (restored chain.json from backup; removed v2 files)");
        return Ok(());
    }

    if StorageV2::is_v2_dir(&data) {
        return Err(
            "this directory already has a committed v2 store (metadata.json present)".into(),
        );
    }
    if !chain_json.exists() {
        return Err(format!(
            "no chain.json found in {} to migrate",
            data.display()
        ));
    }

    println!(
        "migrate-storage: fully validating the v1 chain at {} ...",
        data.display()
    );
    let v1 =
        Chain::load_on_network(&data, network).map_err(|e| format!("v1 validation failed: {e}"))?;
    println!(
        "  v1: height {}, {} blocks, supply {} Stardust",
        v1.height(),
        v1.blocks().len(),
        v1.total_supply()
    );

    let tmp = data.join(".storage-v2.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    {
        let mut store = StorageV2::create(&tmp, network).map_err(|e| e.to_string())?;
        for b in v1.blocks().iter().skip(1) {
            store.append_block(b).map_err(|e| e.to_string())?;
        }
        let tip = v1.tip();
        store
            .commit_tip(tip.height, &tip.hash, v1.total_work())
            .map_err(|e| e.to_string())?;
    }
    println!(
        "  built v2 store in {} ({} records)",
        tmp.display(),
        v1.blocks().len()
    );

    // Re-verify the fresh store against the validated v1 chain.
    let v2 = Chain::load_on_network_with_format(&tmp, network, StorageFormat::V2)
        .map_err(|e| format!("v2 verify open failed: {e}"))?;
    verify_migration(&v1, &v2)?;
    println!(
        "  verified: tip, height, block count, supply, balances, nonces, tx locations, address history all match"
    );
    // Release the verify store's single-writer lock on tmp before we move files.
    drop(v2);

    if dry_run {
        let _ = std::fs::remove_dir_all(&tmp);
        println!(
            "DRY-RUN: migration would succeed; no changes written to {}.",
            data.display()
        );
        return Ok(());
    }

    // Atomic activation. Move block data + index first, then metadata.json LAST
    // (the commit marker), then back up chain.json.
    move_into(&tmp.join("blocks.dat"), &data.join("blocks.dat"))?;
    move_into(&tmp.join("blocks.idx"), &data.join("blocks.idx"))?;
    move_into(&tmp.join("metadata.json"), &data.join("metadata.json"))?; // commit point
    std::fs::rename(&chain_json, &bak).map_err(|e| format!("back up chain.json: {e}"))?;
    let _ = std::fs::rename(data.join("index.json"), data.join("index.json.bak"));
    let _ = std::fs::remove_dir_all(&tmp);
    println!(
        "MIGRATION COMPLETE: storage v2 is active; the old chain is preserved as chain.json.bak."
    );
    println!(
        "Storage v2 is now the default; use `--storage-format v1` only for legacy compatibility or rollback."
    );
    Ok(())
}

fn move_into(from: &std::path::Path, to: &std::path::Path) -> Result<(), String> {
    // Same-device rename (temp is a subdir of the data dir); fall back to copy.
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to).map_err(|e| format!("move {}: {e}", from.display()))?;
    let _ = std::fs::remove_file(from);
    Ok(())
}

/// Assert the v2 chain reproduces every derived value of the validated v1 chain.
fn verify_migration(v1: &veltris::chain::Chain, v2: &veltris::chain::Chain) -> Result<(), String> {
    if v1.tip().hash != v2.tip().hash {
        return Err("tip hash mismatch".into());
    }
    if v1.height() != v2.height() {
        return Err("height mismatch".into());
    }
    if v1.blocks().len() != v2.blocks().len() {
        return Err("block count mismatch".into());
    }
    if v1.total_supply() != v2.total_supply() {
        return Err("total supply mismatch".into());
    }
    let mut addrs = std::collections::BTreeSet::new();
    let mut txids = Vec::new();
    for b in v1.blocks() {
        for tx in &b.txs {
            addrs.insert(tx.from.clone());
            addrs.insert(tx.to.clone());
            txids.push(tx.id());
        }
    }
    for a in &addrs {
        if v1.balance(a) != v2.balance(a) {
            return Err(format!("balance mismatch for {a}"));
        }
        if v1.account_nonce(a) != v2.account_nonce(a) {
            return Err(format!("nonce mismatch for {a}"));
        }
        if v1.address_history(a) != v2.address_history(a) {
            return Err(format!("address history mismatch for {a}"));
        }
    }
    for t in &txids {
        if v1.tx_location(t) != v2.tx_location(t) {
            return Err(format!("tx location mismatch for {t}"));
        }
    }
    Ok(())
}

/// Minimal HTTP GET to a local endpoint (for the operator `status` command).
fn http_get(addr: &str, path: &str) -> Result<String, String> {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(addr).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .ok();
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).map_err(|e| e.to_string())?;
    raw.split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .ok_or_else(|| "malformed response".into())
}

/// `node status [--rpc <host:port>]`: a one-shot operator summary that queries a
/// running node's local RPC (health, network overview, bootstrap diagnostics)
/// and prints a readable status. Read-only; touches no files.
fn cmd_status(argv: &[String]) -> Result<(), String> {
    let mut rpc = "127.0.0.1:9800".to_string();
    let mut it = argv.iter();
    while let Some(f) = it.next() {
        match f.as_str() {
            "--rpc" => rpc = it.next().ok_or("missing --rpc value")?.clone(),
            other => return Err(format!("unknown status flag {other}")),
        }
    }
    let health: serde_json::Value = serde_json::from_str(
        &http_get(&rpc, "/health").map_err(|e| format!("cannot reach node at {rpc}: {e}"))?,
    )
    .map_err(|e| format!("bad /health response: {e}"))?;
    let net: serde_json::Value = http_get(&rpc, "/network")
        .ok()
        .and_then(|b| serde_json::from_str(&b).ok())
        .unwrap_or(serde_json::json!({}));
    let boot: serde_json::Value = http_get(&rpc, "/bootstrap")
        .ok()
        .and_then(|b| serde_json::from_str(&b).ok())
        .unwrap_or(serde_json::json!({}));
    let g = |v: &serde_json::Value, k: &str| v[k].to_string();
    println!("Veltris node status @ {rpc}");
    println!(
        "  network:    {} (chain_id {})",
        g(&health, "network"),
        g(&health, "chain_id")
    );
    println!(
        "  build:      {} ({})",
        g(&health, "build_version"),
        g(&health, "git_commit")
    );
    println!(
        "  storage:    format v{}",
        g(&health, "storage_format_version")
    );
    println!(
        "  ready:      {}   uptime: {}s",
        g(&health, "ready"),
        g(&health, "uptime_secs")
    );
    println!(
        "  height:     {}   work: {}",
        g(&health, "height"),
        g(&health, "chain_work")
    );
    println!(
        "  difficulty: {}   est. hashrate: {} H/s",
        g(&net, "difficulty"),
        g(&net, "estimated_hashrate_hps")
    );
    println!(
        "  mempool:    {} tx   peers: {} ({} banned)",
        g(&health, "mempool_count"),
        g(&health, "peer_count"),
        g(&health, "banned_peer_count")
    );
    println!(
        "  seeds:      {} attempted, {} reachable, {} peers learned",
        g(&boot, "seeds_attempted"),
        g(&boot, "seeds_reachable"),
        g(&boot, "peers_learned")
    );
    println!("  metrics:    http://{rpc}/metrics");
    Ok(())
}

fn run() -> Result<(), String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.first().map(String::as_str) == Some("migrate-storage") {
        return migrate_storage(&raw[1..]);
    }
    if raw.first().map(String::as_str) == Some("status") {
        return cmd_status(&raw[1..]);
    }
    let args = parse_cli(&raw).and_then(resolve).map_err(|err| {
        format!(
            "{err}\nusage: node [--config <veltris.toml>] \
             [--network <devnet|beta|testnet|mainnet>] [--data <folder>] \
             [--wallet <wallet.json>] [--port <port>] [--boot <host:port>] \
             [--rpc-port <port>] [--explorer-port <port>] [--headless] \
             [--mine-interval <secs>] [--max-mempool-txs <n>] \
             [--max-mempool-per-address <n>] [--min-relay-fee <vltr>] \
             [--seeds <host:port,host:port>] [--log-level <error|warn|info|debug>] \
             [--log-file <path>] [--storage-format <v1|v2>]\n\
             or: node migrate-storage --data <dir> [--network <net>] [--dry-run] [--rollback]"
        )
    })?;

    // Configure structured logging before anything else emits output.
    veltris::logging::init(
        args.log_level,
        args.log_file.clone(),
        veltris::logging::DEFAULT_MAX_LOG_BYTES,
    )?;

    // Mainnet has no public launch in this build; refuse to start it. Devnet and
    // testnet are the only launchable networks (see Phase 49 constraints).
    if matches!(args.network, Network::Mainnet) {
        return Err(
            "mainnet is not launchable in this build (no public mainnet yet); use --network devnet or testnet"
                .to_string(),
        );
    }

    // Refuse conflicting or already-occupied local ports before binding anything,
    // with a clear, human-readable message.
    check_local_ports(&args)?;

    let wallet = Wallet::load_from_file(&args.wallet).map_err(|err| {
        format!(
            "failed to load wallet {}: {err}\n(create one with: wallet_gen --out {})",
            args.wallet.display(),
            args.wallet.display()
        )
    })?;
    let wallet = Arc::new(wallet);
    let mut chain =
        Chain::load_on_network_with_format(&args.data, args.network, args.storage_format).map_err(
            |err| {
                format!(
                    "failed to load {} chain from {}: {err}\n\
                 (a data directory is locked to one network's genesis and storage format)",
                    args.network.name(),
                    args.data.display()
                )
            },
        )?;
    // Phase 57 persistence policy: once serving, a durable-persistence failure
    // halts the node rather than continuing on non-durable in-memory state.
    chain.set_persist_fatal(true);
    let genesis_hash = chain.genesis_hash();
    let chain = Arc::new(Mutex::new(chain));
    let pool = Arc::new(Mutex::new(Mempool::with_policy(args.mempool_policy)));
    let mut peer_book =
        PeerBook::load(&args.data).map_err(|err| format!("failed to load peers.json: {err}"))?;
    peer_book.set_ban_policy(args.ban_threshold, args.ban_duration_secs);
    let peer_book = Arc::new(Mutex::new(peer_book));

    println!("{COIN_NAME} ({TICKER}) node");
    if let Some(config_path) = &args.config_path {
        println!("config:     {}", config_path.display());
    }
    println!(
        "network:    {} ({})",
        args.network.name(),
        args.network.chain_id()
    );
    println!(
        "storage:    {} (format version {})",
        args.storage_format.label(),
        args.storage_format.version()
    );
    match args.network.pow_algorithm() {
        veltris::network::PowAlgorithm::Veltrishash {
            scratchpad_bytes,
            iterations,
            ..
        } => println!(
            "pow:        veltrishash ({} KiB scratchpad, {} iters)",
            scratchpad_bytes / 1024,
            iterations
        ),
        veltris::network::PowAlgorithm::Sha256 => println!("pow:        sha256"),
    }
    println!(
        "consensus:  genesis difficulty {}, target {}s/block, retarget every {} blocks",
        args.network.genesis_difficulty(),
        args.network.target_block_time_secs(),
        args.network.difficulty_window(),
    );
    println!("genesis:    {genesis_hash}");
    println!("data dir:   {}", args.data.display());
    if matches!(
        args.network.pow_algorithm(),
        veltris::network::PowAlgorithm::Veltrishash { .. }
    ) {
        println!(
            "WARNING: {} uses the VeltrisHash proof of work (consensus break). Any chain\n\
             \x20        data mined under the old SHA-256 rules is INCOMPATIBLE - wipe the data\n\
             \x20        directory ({}) if it predates this switch.",
            args.network.name(),
            args.data.display(),
        );
    }
    println!("address:    {}", wallet.address());
    println!(
        "mempool:    max {} txs, {} per address, min fee {} {TICKER}",
        args.mempool_policy.max_pending,
        args.mempool_policy.max_per_address,
        format_vltr(args.mempool_policy.min_relay_fee),
    );
    println!(
        "bans:       threshold {} pts, duration {}s",
        args.ban_threshold, args.ban_duration_secs,
    );

    // Peers from the config join the persistent peer list.
    for peer in &args.config_peers {
        if let Err(err) = peer_book.lock().unwrap().add(peer) {
            println!("warning: config peer: {err}");
        }
    }

    let mut p2p_listen_addr = None;
    if let Some(port) = args.port {
        let listen_addr = p2p::start_server_with_limits(
            port,
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&peer_book),
            args.conn_limits,
        )
        .map_err(|err| format!("failed to listen on port {port}: {err}"))?;
        println!("p2p:        {listen_addr}");
        println!(
            "conn caps:  {} inbound total, {} per IP",
            args.conn_limits.max_inbound, args.conn_limits.max_inbound_per_ip,
        );
        p2p_listen_addr = Some(listen_addr);
    }
    if let Some(rpc_port) = args.rpc_port {
        let rpc_addr = rpc::start_rpc_server(
            rpc_port,
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&peer_book),
            Arc::clone(&wallet),
        )
        .map_err(|err| format!("failed to start RPC on port {rpc_port}: {err}"))?;
        println!("rpc:        http://{rpc_addr}");
    }
    if let Some(explorer_port) = args.explorer_port {
        let explorer_addr = explorer::start_explorer_server(
            explorer_port,
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&peer_book),
            Arc::clone(&wallet),
        )
        .map_err(|err| format!("failed to start explorer on port {explorer_port}: {err}"))?;
        println!("explorer:   http://{explorer_addr}");
    }
    if let Some(boot) = &args.boot {
        // The boot peer joins the persistent peer list.
        match peer_book.lock().unwrap().add(boot) {
            Ok(true) => println!("boot peer:  {boot} (saved to peers.json)"),
            Ok(false) => println!("boot peer:  {boot} (already known)"),
            Err(err) => println!("warning: {err}"),
        }
        cmd_sync(Some(boot), &chain, &pool);
        // Make the link bidirectional: tell the boot peer where we listen.
        if let Some(listen_addr) = p2p_listen_addr {
            match p2p::announce_to_peer(boot, &listen_addr.to_string()) {
                Ok(true) => println!("announced:  {listen_addr} registered with {boot}"),
                Ok(false) => println!("announced:  {boot} already knows {listen_addr}"),
                Err(err) => println!("warning: announce to {boot} failed: {err}"),
            }
        }
    }
    // Bootstrap from seed peers: add each (deduplicated against peers.json),
    // attempt an initial sync, and report reachability. Seed failures never
    // block startup.
    veltris::bootstrap::record_configured(args.seeds.len());
    if !args.seeds.is_empty() {
        // Deduplicate the configured seeds against blanks, each other, and the
        // peers already in peers.json before contacting any of them.
        let known: Vec<String> = peer_book.lock().unwrap().list().to_vec();
        let seeds = veltris::bootstrap::dedup_seeds(&args.seeds, &known);
        let mut attempted = 0usize;
        let mut reachable = 0usize;
        for (i, seed) in seeds.iter().enumerate() {
            attempted += 1;
            if let Err(err) = peer_book.lock().unwrap().add(seed) {
                veltris::logging::warn(&format!("seed {seed} rejected: {err}"));
                veltris::bootstrap::record_attempt(false, 0, Some(err.to_string()));
                continue;
            }
            let before = peer_book.lock().unwrap().len();
            let _ = i; // (index reserved for jitter salt in the background loop)
            // ONE fast attempt at startup so a dead seed cannot delay the node —
            // "seed failures never block startup". The persistent peer-sync loop
            // reconnects afterward with exponential backoff + jitter
            // (veltris::bootstrap::{backoff_delay_ms, jittered_ms}).
            let synced = p2p::sync_with_peer(seed, &chain, &pool).map_err(|e| e.to_string());
            match synced {
                Ok(applied) => {
                    reachable += 1;
                    let learned = peer_book.lock().unwrap().len().saturating_sub(before);
                    veltris::bootstrap::record_attempt(true, learned, None);
                    veltris::logging::info(&format!(
                        "seed {seed}: reachable, synced {applied} block(s)"
                    ));
                    if let Some(listen_addr) = p2p_listen_addr {
                        let _ = p2p::announce_to_peer(seed, &listen_addr.to_string());
                    }
                }
                Err(err) => {
                    veltris::bootstrap::record_attempt(false, 0, Some(err.clone()));
                    veltris::logging::warn(&format!("seed {seed}: unreachable ({err})"));
                }
            }
        }
        let snap = veltris::bootstrap::snapshot();
        veltris::logging::info(&format!(
            "seeds: {attempted} attempted, {reachable} reachable, {} peer(s) learned",
            snap.peers_learned
        ));
    }

    println!("peers:      {} known", peer_book.lock().unwrap().len());
    start_peer_sync_loop(
        Arc::clone(&peer_book),
        Arc::clone(&chain),
        Arc::clone(&pool),
    );
    // Our own listen address (if any), self-reported when gossiping so peers
    // can enforce bans and score us.
    let self_addr_str = p2p_listen_addr.map(|addr| addr.to_string());
    if let Some(interval) = args.mine_interval {
        // Auto mining requires a loaded wallet for the coinbase; the node
        // exits above if the wallet failed to load, so one is guaranteed.
        start_auto_miner(
            interval,
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&peer_book),
            self_addr_str.clone(),
            wallet.address(),
        );
        println!("auto-mine:  every {interval}s -> {}", wallet.address());
    }

    {
        let chain = chain.lock().unwrap();
        println!("tip height: {}", chain.height());
        println!(
            "balance:    {} {TICKER} ({} Stardust)",
            format_vltr(chain.balance(&wallet.address())),
            chain.balance(&wallet.address())
        );
    }

    // Startup (chain loaded, listeners up, initial sync attempted) is complete —
    // GET /ready now returns 200.
    rpc::mark_ready();
    veltris::logging::info("node ready");

    if args.headless {
        if args.port.is_none() && args.rpc_port.is_none() && args.explorer_port.is_none() {
            println!(
                "warning: --headless with no --port/--rpc-port/--explorer-port; node will idle"
            );
        }
        println!("mode:       headless (press Ctrl+C to stop)");
        io::stdout().flush().ok();

        // Park until Ctrl+C; the server threads keep working. Stdin EOF is
        // irrelevant here - a headless node never reads stdin.
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        ctrlc::set_handler(move || {
            let _ = stop_tx.send(());
        })
        .map_err(|err| format!("failed to install Ctrl+C handler: {err}"))?;
        let _ = stop_rx.recv();
        println!("shutting down");
        return Ok(());
    }

    println!("type 'help' for commands");

    let stdin = io::stdin();
    loop {
        print!("vltr> ");
        io::stdout().flush().ok();
        let mut line = String::new();
        if stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?
            == 0
        {
            break; // EOF: exit cleanly
        }
        // Strip any UTF-8 BOM injected by Windows shells when piping input.
        let parts: Vec<&str> = line
            .trim_start_matches('\u{feff}')
            .split_whitespace()
            .collect();
        match parts.as_slice() {
            [] => {}
            ["help"] => print_help(),
            ["bal"] => cmd_bal(&chain, &pool, &wallet.address()),
            ["mine"] => {
                if let Some(block) = cmd_mine(&chain, &pool, &wallet.address()) {
                    p2p::broadcast_inv(
                        &peer_book,
                        None,
                        self_addr_str.as_deref(),
                        vec![InvItem::Block(block.hash.clone())],
                        &chain,
                        &pool,
                    );
                }
            }
            ["tx", rest @ ..] => {
                if let Some(tx) = cmd_tx(&chain, &pool, &wallet, rest) {
                    p2p::broadcast_inv(
                        &peer_book,
                        None,
                        self_addr_str.as_deref(),
                        vec![InvItem::Tx(tx.id())],
                        &chain,
                        &pool,
                    );
                }
            }
            ["relay_tx", rest @ ..] => {
                if let Some(tx) = cmd_relay_tx(&chain, &pool, &wallet, rest) {
                    p2p::broadcast_inv(
                        &peer_book,
                        None,
                        self_addr_str.as_deref(),
                        vec![InvItem::Tx(tx.id())],
                        &chain,
                        &pool,
                    );
                }
            }
            ["sync"] => cmd_sync(args.boot.as_deref(), &chain, &pool),
            ["sync", addr] => cmd_sync(Some(addr), &chain, &pool),
            ["peers"] => cmd_peers(&peer_book),
            ["peer_scores"] => cmd_peer_scores(&peer_book),
            ["ban_peer", addr] => cmd_ban_peer(addr, &peer_book),
            ["unban_peer", addr] => cmd_unban_peer(addr, &peer_book),
            ["add_peer", addr] => cmd_add_peer(addr, &peer_book),
            ["remove_peer", addr] => cmd_remove_peer(addr, &peer_book),
            ["reindex"] => cmd_reindex(&chain),
            ["exit"] => break,
            [cmd, ..] => println!("unknown command: {cmd} (type 'help')"),
        }
    }
    println!("bye");
    Ok(())
}

/// What this binary is, printed before it does anything.
///
/// ADDED 2026-12-28, on owner authorization, for finding S-39. The finding was
/// not that this program is insecure for what it is — it is a local-development
/// prototype and says so in `src/explorer.rs`'s header. The finding was that
/// **nothing it printed said so**, while `veltris-node` sat beside it in
/// `target/release` with nothing to tell the two apart. A builder who followed
/// "build from source" got both and no way to know which one was the real
/// client.
///
/// Written to stderr so it cannot be mistaken for program output, and printed
/// unconditionally — before argument parsing, so that even a run that fails on
/// its own arguments has already said what it is.
///
/// This is a notice. It changes no behaviour, no security restriction and
/// nothing in the economic stack.
fn print_retired_prototype_notice() {
    eprintln!("------------------------------------------------------------");
    eprintln!("RETIRED PROTOTYPE. This is NOT the supported Veltris node.");
    eprintln!();
    eprintln!("  * This executable belongs to the retired Veltris prototype.");
    eprintln!("  * The supported economic node is `veltris-node`. This program");
    eprintln!("    is not it, shares no chain state with it, and is not used by");
    eprintln!("    the Veltris public testnet.");
    eprintln!("  * It uses a separate LEGACY wallet format (a JSON file), which");
    eprintln!("    is not the supported encrypted wallet and is not protected by");
    eprintln!("    the wallet security boundary.");
    eprintln!("  * If its legacy explorer is explicitly enabled with");
    eprintln!("    --explorer-port, that explorer serves an UNAUTHENTICATED");
    eprintln!("    local wallet-spending form which signs with this program's");
    eprintln!("    legacy wallet. There is no authentication on it of any kind.");
    eprintln!("  * Do NOT use this as a wallet service and do NOT expose it");
    eprintln!("    outside this machine. It is for local development only.");
    eprintln!("------------------------------------------------------------");
}

fn main() -> ExitCode {
    print_retired_prototype_notice();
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

    #[test]
    fn parse_and_format_roundtrip() {
        for s in ["1", "0.5", "123.00000001"] {
            assert_eq!(format_vltr(parse_vltr(s).unwrap()), s);
        }
    }

    use std::sync::atomic::{AtomicU64, Ordering};

    /// Parse CLI strings and resolve against any --config they name.
    fn resolve_args(cli: &[&str]) -> Result<Args, String> {
        let cli: Vec<String> = cli.iter().map(|s| s.to_string()).collect();
        parse_cli(&cli).and_then(resolve)
    }

    /// Write `contents` to a unique temp file and return its path.
    fn temp_config(contents: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "vltr_node_cfg_{}_{}.toml",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn defaults_and_flags_without_config() {
        let args = resolve_args(&[]).unwrap();
        assert_eq!(args.data, PathBuf::from("data"));
        assert_eq!(args.wallet, PathBuf::from("wallet.json"));
        assert_eq!(args.port, None);
        assert_eq!(args.boot, None);
        assert_eq!(args.rpc_port, None);
        assert_eq!(args.explorer_port, None);
        assert!(!args.headless);
        assert_eq!(args.mine_interval, None);
        assert_eq!(args.network, Network::Devnet, "default network is devnet");
        assert_eq!(
            args.mempool_policy,
            MempoolPolicy::default(),
            "anti-spam policy falls back to the spec defaults"
        );
        assert!(args.config_path.is_none());
        assert!(args.config_peers.is_empty());

        let args = resolve_args(&[
            "--data",
            "mydata",
            "--wallet",
            "w1.json",
            "--port",
            "9333",
            "--boot",
            "127.0.0.1:9444",
            "--rpc-port",
            "8645",
            "--explorer-port",
            "8650",
            "--mine-interval",
            "30",
            "--headless",
        ])
        .unwrap();
        assert_eq!(args.data, PathBuf::from("mydata"));
        assert_eq!(args.wallet, PathBuf::from("w1.json"));
        assert_eq!(args.port, Some(9333));
        assert_eq!(args.boot.as_deref(), Some("127.0.0.1:9444"));
        assert_eq!(args.rpc_port, Some(8645));
        assert_eq!(args.explorer_port, Some(8650));
        assert_eq!(args.mine_interval, Some(30));
        assert!(args.headless);

        assert!(resolve_args(&["--data"]).is_err());
        assert!(resolve_args(&["--port", "notaport"]).is_err());
        assert!(resolve_args(&["--mine-interval", "0"]).is_err());
        assert!(resolve_args(&["--bogus", "x"]).is_err());
    }

    #[test]
    fn load_config_values_used() {
        let path = temp_config(
            r#"
data_dir = "cfg-data"
wallet_path = "cfg-wallet.json"
p2p_port = 9333
rpc_port = 8645
explorer_port = 8650
mine_interval = 150
headless = true
network = "testnet"
peers = ["127.0.0.1:9444", "127.0.0.1:9555"]
"#,
        );
        let args = resolve_args(&["--config", path.to_str().unwrap()]).unwrap();
        assert_eq!(args.config_path.as_deref(), Some(path.as_path()));
        assert_eq!(args.data, PathBuf::from("cfg-data"));
        assert_eq!(args.wallet, PathBuf::from("cfg-wallet.json"));
        assert_eq!(args.port, Some(9333));
        assert_eq!(args.rpc_port, Some(8645));
        assert_eq!(args.explorer_port, Some(8650));
        assert_eq!(args.mine_interval, Some(150));
        assert!(args.headless);
        assert_eq!(args.network, Network::Testnet, "network loaded from config");
        assert_eq!(args.config_peers, vec!["127.0.0.1:9444", "127.0.0.1:9555"]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mempool_policy_from_config_and_cli_override() {
        // Loaded from config: min_relay_fee is a decimal VLTR string.
        let path = temp_config(
            r#"
max_mempool_txs = 500
max_mempool_per_address = 25
min_relay_fee = "0.5"
"#,
        );
        let args = resolve_args(&["--config", path.to_str().unwrap()]).unwrap();
        assert_eq!(args.mempool_policy.max_pending, 500);
        assert_eq!(args.mempool_policy.max_per_address, 25);
        assert_eq!(args.mempool_policy.min_relay_fee, 50_000_000); // 0.5 VLTR

        // CLI flags override the config (min relay fee given in VLTR).
        let args = resolve_args(&[
            "--config",
            path.to_str().unwrap(),
            "--max-mempool-txs",
            "7",
            "--max-mempool-per-address",
            "3",
            "--min-relay-fee",
            "0.000001",
        ])
        .unwrap();
        assert_eq!(args.mempool_policy.max_pending, 7);
        assert_eq!(args.mempool_policy.max_per_address, 3);
        assert_eq!(args.mempool_policy.min_relay_fee, 100); // 0.000001 VLTR
        let _ = std::fs::remove_file(&path);

        // A zero cap is rejected.
        assert!(resolve_args(&["--max-mempool-txs", "0"]).is_err());
        assert!(resolve_args(&["--max-mempool-per-address", "0"]).is_err());
        // A malformed min relay fee is rejected.
        assert!(resolve_args(&["--min-relay-fee", "abc"]).is_err());
    }

    #[test]
    fn ban_policy_from_config_and_defaults() {
        // Defaults when nothing is configured.
        let args = resolve_args(&[]).unwrap();
        assert_eq!(args.ban_threshold, DEFAULT_BAN_THRESHOLD);
        assert_eq!(args.ban_duration_secs, DEFAULT_BAN_DURATION_SECS);

        // Loaded from config.
        let path = temp_config(
            r#"
ban_threshold = 250
ban_duration_seconds = 600
"#,
        );
        let args = resolve_args(&["--config", path.to_str().unwrap()]).unwrap();
        assert_eq!(args.ban_threshold, 250);
        assert_eq!(args.ban_duration_secs, 600);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn conn_limits_from_config_cli_and_validation() {
        // Defaults when nothing is configured.
        let args = resolve_args(&[]).unwrap();
        assert_eq!(
            args.conn_limits.max_inbound,
            veltris::p2p::DEFAULT_MAX_INBOUND
        );
        assert_eq!(
            args.conn_limits.max_inbound_per_ip,
            veltris::p2p::DEFAULT_MAX_INBOUND_PER_IP
        );

        // Loaded from config.
        let path = temp_config(
            r#"
max_inbound_connections = 64
max_inbound_connections_per_ip = 4
"#,
        );
        let args = resolve_args(&["--config", path.to_str().unwrap()]).unwrap();
        assert_eq!(args.conn_limits.max_inbound, 64);
        assert_eq!(args.conn_limits.max_inbound_per_ip, 4);

        // CLI overrides config.
        let args = resolve_args(&[
            "--config",
            path.to_str().unwrap(),
            "--max-inbound",
            "200",
            "--max-inbound-per-ip",
            "10",
        ])
        .unwrap();
        assert_eq!(args.conn_limits.max_inbound, 200);
        assert_eq!(args.conn_limits.max_inbound_per_ip, 10);
        let _ = std::fs::remove_file(&path);

        // Validation: zero caps and per-IP-over-total are rejected at startup.
        assert!(resolve_args(&["--max-inbound", "0"]).is_err());
        assert!(resolve_args(&["--max-inbound-per-ip", "0"]).is_err());
        assert!(
            resolve_args(&["--max-inbound", "4", "--max-inbound-per-ip", "8"]).is_err(),
            "per-IP cap above the total inbound cap is rejected"
        );
        // Non-numeric values are rejected.
        assert!(resolve_args(&["--max-inbound", "lots"]).is_err());
    }

    #[test]
    fn malformed_seed_and_peer_addresses_are_rejected_up_front() {
        // Well-formed seeds resolve fine (host:port, IPv4:port, IPv6:port).
        assert!(
            resolve_args(&[
                "--seeds",
                "seed1.example:9633,127.0.0.1:9633,[2001:db8::1]:9633"
            ])
            .is_ok()
        );
        // A malformed seed is caught before startup with a clear error naming it.
        let err = resolve_args(&["--seeds", "seed1.example:9633,not-an-address"])
            .expect_err("malformed seed must be rejected");
        assert!(
            err.contains("not-an-address"),
            "error names the bad seed: {err}"
        );
        assert!(err.contains("host:port"), "error explains the fix: {err}");
        // A port of zero is malformed.
        assert!(resolve_args(&["--seeds", "host:0"]).is_err());
        // Malformed config peers are caught the same way.
        let path = temp_config("peers = [\"good:9633\", \"bad-peer\"]\n");
        let err = resolve_args(&["--config", path.to_str().unwrap()])
            .expect_err("malformed config peer must be rejected");
        assert!(err.contains("bad-peer"), "error names the bad peer: {err}");
        let _ = std::fs::remove_file(&path);
        // The validator itself: valid in, empty out; invalid in, listed out.
        assert!(validate_peer_addresses(&["a.b:1".into()], &[]).is_ok());
        assert!(validate_peer_addresses(&["nope".into()], &[]).is_err());
    }

    #[test]
    fn network_from_cli_and_config_and_override() {
        // From CLI.
        let args = resolve_args(&["--network", "mainnet"]).unwrap();
        assert_eq!(args.network, Network::Mainnet);
        // Invalid network name rejected.
        assert!(resolve_args(&["--network", "fakenet"]).is_err());

        // CLI overrides the config's network.
        let path = temp_config("network = \"testnet\"");
        let args =
            resolve_args(&["--config", path.to_str().unwrap(), "--network", "mainnet"]).unwrap();
        assert_eq!(args.network, Network::Mainnet);
        // Config alone (no CLI) is honored.
        let args = resolve_args(&["--config", path.to_str().unwrap()]).unwrap();
        assert_eq!(args.network, Network::Testnet);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cli_overrides_config() {
        let path = temp_config(
            r#"
data_dir = "cfg-data"
rpc_port = 1111
mine_interval = 150
"#,
        );
        let args = resolve_args(&[
            "--config",
            path.to_str().unwrap(),
            "--rpc-port",
            "2222",
            "--mine-interval",
            "5",
        ])
        .unwrap();
        // Flags win where given; config fills the rest.
        assert_eq!(args.rpc_port, Some(2222));
        assert_eq!(args.mine_interval, Some(5));
        assert_eq!(args.data, PathBuf::from("cfg-data"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_config_rejected() {
        // TOML syntax error.
        let bad = temp_config("this is not = [ toml");
        assert!(resolve_args(&["--config", bad.to_str().unwrap()]).is_err());
        let _ = std::fs::remove_file(&bad);

        // Unknown keys rejected - which also keeps private keys out.
        let sneaky = temp_config("private_key = \"abcd\"");
        let err = resolve_args(&["--config", sneaky.to_str().unwrap()]).unwrap_err();
        assert!(err.contains("invalid config"));
        let _ = std::fs::remove_file(&sneaky);

        // Wrong type.
        let wrong = temp_config("rpc_port = \"not-a-number\"");
        assert!(resolve_args(&["--config", wrong.to_str().unwrap()]).is_err());
        let _ = std::fs::remove_file(&wrong);

        // Zero mine interval.
        let zero = temp_config("mine_interval = 0");
        assert!(resolve_args(&["--config", zero.to_str().unwrap()]).is_err());
        let _ = std::fs::remove_file(&zero);

        // Missing file.
        assert!(resolve_args(&["--config", "definitely-missing.toml"]).is_err());
    }

    #[test]
    fn config_peers_added_to_peer_book() {
        let path = temp_config(r#"peers = ["127.0.0.1:9444", "127.0.0.1:9555"]"#);
        let args = resolve_args(&["--config", path.to_str().unwrap()]).unwrap();

        // The same loop run() performs at startup.
        let data_dir =
            std::env::temp_dir().join(format!("vltr_node_cfg_peers_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data_dir);
        let mut book = PeerBook::load(&data_dir).unwrap();
        for peer in &args.config_peers {
            book.add(peer).unwrap();
        }
        assert_eq!(book.list(), &["127.0.0.1:9444", "127.0.0.1:9555"]);
        // Persisted like any other peer.
        assert_eq!(PeerBook::load(&data_dir).unwrap().len(), 2);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn headless_flag_takes_no_value() {
        let args = resolve_args(&["--headless", "--rpc-port", "8645"]).unwrap();
        assert!(args.headless);
        assert_eq!(args.rpc_port, Some(8645));

        let args = resolve_args(&["--port", "9333", "--headless"]).unwrap();
        assert!(args.headless);
        assert_eq!(args.port, Some(9333));
    }

    #[test]
    fn seeds_and_log_flags_resolve() {
        let args = resolve_args(&[
            "--seeds",
            "1.2.3.4:9433,5.6.7.8:9433",
            "--log-level",
            "debug",
            "--log-file",
            "node.log",
        ])
        .unwrap();
        assert_eq!(
            args.seeds,
            vec!["1.2.3.4:9433".to_string(), "5.6.7.8:9433".to_string()]
        );
        assert_eq!(args.log_level, veltris::logging::LogLevel::Debug);
        assert_eq!(args.log_file, Some(PathBuf::from("node.log")));
        // Default log level is info; no seeds by default.
        let d = resolve_args(&[]).unwrap();
        assert_eq!(d.log_level, veltris::logging::LogLevel::Info);
        assert!(d.seeds.is_empty());
        // A bad level is a clear error.
        assert!(resolve_args(&["--log-level", "loud"]).is_err());
    }

    #[test]
    fn testnet_config_parses_with_seeds_and_policies() {
        // Mirrors testnet.example.toml.
        let cfg = temp_config(
            r#"
            network = "testnet"
            data_dir = "testnet-data"
            wallet_path = "testnet-wallet.json"
            p2p_port = 9433
            rpc_port = 8745
            explorer_port = 8750
            seeds = ["seed1.veltris.example:9433", "seed2.veltris.example:9433"]
            peers = []
            max_mempool_txs = 10000
            max_mempool_per_address = 100
            min_relay_fee = "0.000001"
            ban_threshold = 100
            ban_duration_seconds = 3600
            log_level = "info"
            "#,
        );
        let args = resolve_args(&["--config", cfg.to_str().unwrap()]).unwrap();
        assert_eq!(args.network, Network::Testnet);
        assert_eq!(args.rpc_port, Some(8745));
        assert_eq!(args.explorer_port, Some(8750));
        assert_eq!(args.port, Some(9433));
        assert_eq!(args.seeds.len(), 2);
        assert_eq!(args.mempool_policy.max_pending, 10000);
        assert_eq!(args.ban_threshold, 100);
        assert_eq!(args.log_level, veltris::logging::LogLevel::Info);
        let _ = std::fs::remove_file(&cfg);
    }

    #[test]
    fn config_rejects_unknown_keys_and_private_key() {
        // deny_unknown_fields keeps secrets out of the config file.
        let cfg = temp_config("private_key = \"deadbeef\"\n");
        assert!(resolve_args(&["--config", cfg.to_str().unwrap()]).is_err());
        let _ = std::fs::remove_file(&cfg);
    }

    #[test]
    fn duplicate_local_ports_are_rejected() {
        let mut args = resolve_args(&["--rpc-port", "8899", "--explorer-port", "8899"]).unwrap();
        // rpc == explorer -> conflict.
        let err = check_local_ports(&args).unwrap_err();
        assert!(err.contains("port conflict"), "got: {err}");
        // Distinct free ports pass.
        args.explorer_port = Some(8900);
        assert!(check_local_ports(&args).is_ok());
    }

    #[test]
    fn occupied_port_is_rejected() {
        // Bind a port, then a node configured for it must refuse to start.
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let args = resolve_args(&["--rpc-port", &port.to_string()]).unwrap();
        let err = check_local_ports(&args).unwrap_err();
        assert!(err.contains("already in use"), "got: {err}");
        drop(listener);
    }

    #[test]
    fn storage_format_flag_parses() {
        let a = resolve_args(&["--storage-format", "v2"]).unwrap();
        assert_eq!(a.storage_format, veltris::chain::StorageFormat::V2);
        let a = resolve_args(&[]).unwrap();
        assert_eq!(
            a.storage_format,
            veltris::chain::StorageFormat::V2,
            "v2 is the default"
        );
        assert!(resolve_args(&["--storage-format", "v9"]).is_err());
    }

    /// Full migration: build a v1 chain, dry-run, migrate, verify v2, roll back.
    #[test]
    fn migrate_storage_dry_run_success_and_rollback() {
        use veltris::chain::{Chain, StorageFormat};
        use veltris::mempool::Mempool;
        use veltris::miner::mine_next_block;
        use veltris::storage_v2::StorageV2;
        use veltris::wallet::Wallet;

        let dir = std::env::temp_dir().join(format!("vltr_mig_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Build a v1 devnet chain with several blocks + a transaction.
        let miner = Wallet::generate();
        let (tip_hash, supply, bal) = {
            let mut chain = Chain::load_on_network(&dir, Network::Devnet).unwrap();
            let mut pool = Mempool::new();
            for _ in 0..4 {
                mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
            }
            let to = Wallet::generate().address();
            let mut tx = veltris::types::Tx::new_unsigned(miner.address(), to, 5, 1, 0);
            tx.sign(&miner);
            pool.add_tx(tx, &chain).unwrap();
            mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
            (
                chain.tip().hash.clone(),
                chain.total_supply(),
                chain.balance(&miner.address()),
            )
        };

        let ds = dir.to_string_lossy().to_string();

        // Dry-run leaves the directory as v1.
        migrate_storage(&[
            "--data".into(),
            ds.clone(),
            "--network".into(),
            "devnet".into(),
            "--dry-run".into(),
        ])
        .unwrap();
        assert!(dir.join("chain.json").exists());
        assert!(!StorageV2::is_v2_dir(&dir));

        // Real migration activates v2 and preserves the backup.
        migrate_storage(&[
            "--data".into(),
            ds.clone(),
            "--network".into(),
            "devnet".into(),
        ])
        .unwrap();
        assert!(StorageV2::is_v2_dir(&dir));
        assert!(dir.join("chain.json.bak").exists());
        assert!(!dir.join("chain.json").exists());

        // The v2 chain reproduces the v1 state exactly.
        let v2 =
            Chain::load_on_network_with_format(&dir, Network::Devnet, StorageFormat::V2).unwrap();
        assert_eq!(v2.tip().hash, tip_hash);
        assert_eq!(v2.total_supply(), supply);
        assert_eq!(v2.balance(&miner.address()), bal);
        drop(v2);

        // Rollback restores v1.
        migrate_storage(&["--rollback".into(), "--data".into(), ds.clone()]).unwrap();
        assert!(dir.join("chain.json").exists());
        assert!(!StorageV2::is_v2_dir(&dir));
        let v1 = Chain::load_on_network(&dir, Network::Devnet).unwrap();
        assert_eq!(v1.tip().hash, tip_hash);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
