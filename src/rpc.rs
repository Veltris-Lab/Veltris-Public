//! rpc: local HTTP JSON API for the node.
//!
//! Local-dev only: binds 127.0.0.1, no auth. Endpoints:
//!
//!   GET  /health              node liveness + coin identity
//!   GET  /tip                 tip height, hash, difficulty, timestamp
//!   GET  /balance/<address>   confirmed / pending / projected (Stardust)
//!   GET  /address/<a>/history confirmed history + first seen / last activity
//!   GET  /block/<height>      full block JSON
//!   GET  /tx/<txid>           confirmed (with height) or pending tx
//!   GET  /supply              issued vs max supply (Stardust)
//!   GET  /mempool             all pending transactions
//!   GET  /mempool/count       number of pending transactions
//!   GET  /peers               known peers with misbehavior score + ban status
//!   GET  /tx_proof/<txid>     Merkle proof that a tx is confirmed (SPV)
//!   GET  /mining/template     an unmined block candidate for external miners
//!   POST /mining/submit       submit a mined block JSON (validated + broadcast)
//!   POST /tx                  submit a signed transaction JSON to the mempool
//!                             (announced to peers by inventory gossip)
//!   POST /wallet/send         create, sign, and submit a tx with the node's
//!                             wallet, then propagate it to peers (relay=true
//!                             pushes directly, otherwise it is announced by
//!                             inventory gossip); local-dev only (binds
//!                             127.0.0.1 and spends the node's funds)
//!
//! Every response is JSON; errors are `{"error": "..."}` with 400/404/405.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use serde_json::json;

/// Process start time, used for the `/health` uptime field. Initialized when the
/// first RPC server starts.
fn server_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Readiness flag for `GET /ready`. The node flips this true once startup —
/// chain loaded, listeners up, initial sync completed or safely timed out — is
/// done, so orchestrators can wait for a node before using it.
static READY: AtomicBool = AtomicBool::new(false);

/// Mark the node ready to serve (called by the node after startup completes).
pub fn mark_ready() {
    READY.store(true, Ordering::Relaxed);
}

/// Whether the node has reported itself ready.
pub fn is_ready() -> bool {
    READY.load(Ordering::Relaxed)
}

/// Seconds since the first server (RPC or explorer) started. Shared by the
/// `/health` endpoint and the explorer status bar so both report one uptime.
pub fn uptime_secs() -> u64 {
    server_start().elapsed().as_secs()
}

/// The git short commit this binary was built from (embedded at build time),
/// or "unknown". A human-facing build identifier, never a consensus input.
pub fn build_commit() -> &'static str {
    env!("VELTRIS_GIT_COMMIT")
}

/// A privacy-safe view of the node's connection accounting for `/health`:
/// aggregate counts and configured caps only, never any peer address. Returns
/// JSON `null` when no P2P listener is running in this process.
fn conn_health() -> serde_json::Value {
    match crate::p2p::conn_tracker_snapshot() {
        Some(cs) => json!({
            "inbound_current": cs.inbound_current,
            "inbound_peak": cs.inbound_peak,
            "inbound_rejected": cs.inbound_rejected,
            "outbound_current": cs.outbound_current,
            "distinct_inbound_ips": cs.distinct_inbound_ips,
            "max_inbound_per_ip_current": cs.max_inbound_per_ip_current,
            "max_inbound": cs.max_inbound,
            "max_inbound_per_ip": cs.max_inbound_per_ip,
        }),
        None => serde_json::Value::Null,
    }
}

pub use crate::http_util::{MAX_HTTP_BODY_BYTES, read_body_capped};

use crate::chain::Chain;
use crate::mempool::Mempool;
use crate::metrics;
use crate::miner::{DEFAULT_MAX_BLOCK_TXS, build_block_template};
use crate::p2p::{InvItem, PeerBook, broadcast_inv, submit_tx_to_peer};
use crate::types::{Block, Tx, format_vltr, parse_vltr};
use crate::wallet::{Wallet, is_valid_address};
use crate::{COIN_NAME, MAX_SUPPLY_STARDUST, TICKER};

/// Request body for `POST /wallet/send`. Amounts are decimal VLTR strings.
#[derive(serde::Deserialize)]
struct WalletSendRequest {
    to: String,
    amount_vltr: String,
    fee_vltr: String,
    #[serde(default)]
    relay: bool,
}

/// Create, sign, and admit a payment from the node's wallet, then propagate
/// it to peers. Shared by `POST /wallet/send` (JSON) and the explorer's wallet
/// form. When `relay` is set the tx is pushed directly to every known,
/// non-banned peer; otherwise it is announced by inventory gossip. The two
/// paths are mutually exclusive, so a peer is never sent the same tx twice.
/// Returns `(txid, relayed_to, announced_to)`. All network I/O happens with
/// the chain and mempool locks released.
pub fn wallet_send(
    to: &str,
    amount_vltr: &str,
    fee_vltr: &str,
    relay: bool,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    peers: &Mutex<PeerBook>,
    wallet: &Wallet,
) -> Result<(String, Vec<String>, Vec<String>), String> {
    let amount = parse_vltr(amount_vltr)
        .ok_or_else(|| format!("invalid amount: {amount_vltr} (VLTR, up to 8 decimals)"))?;
    let fee = parse_vltr(fee_vltr)
        .ok_or_else(|| format!("invalid fee: {fee_vltr} (VLTR, up to 8 decimals)"))?;
    if !is_valid_address(to) {
        return Err(format!("invalid address: {to}"));
    }

    let tx = {
        let chain = chain.lock().unwrap();
        let mut pool = mempool.lock().unwrap();
        let nonce = pool.next_nonce(&chain, &wallet.address());
        let mut tx = Tx::new_unsigned(wallet.address(), to.to_string(), amount, fee, nonce);
        tx.sign(wallet);
        pool.add_tx(tx.clone(), &chain)
            .map_err(|err| err.to_string())?;
        tx
    };

    let mut relayed_to = Vec::new();
    let mut announced_to = Vec::new();
    if relay {
        // Direct relay to known, non-banned peers.
        let peer_list: Vec<String> = {
            let book = peers.lock().unwrap();
            book.list()
                .iter()
                .filter(|p| !book.is_banned(p))
                .cloned()
                .collect()
        };
        for peer in peer_list {
            if submit_tx_to_peer(&peer, &tx).is_ok() {
                relayed_to.push(peer);
            }
        }
    } else {
        // Announce via inventory gossip (skips banned peers internally).
        announced_to = broadcast_inv(
            peers,
            None,
            None,
            vec![InvItem::Tx(tx.id())],
            chain,
            mempool,
        );
    }
    Ok((tx.id(), relayed_to, announced_to))
}

/// Start the HTTP RPC server on `127.0.0.1:port` (0 lets the OS pick).
/// Requests are served on a background thread for the life of the process.
/// Returns the bound address. The wallet is used only by `/wallet/send`.
pub fn start_rpc_server(
    port: u16,
    chain: Arc<Mutex<Chain>>,
    mempool: Arc<Mutex<Mempool>>,
    peers: Arc<Mutex<PeerBook>>,
    wallet: Arc<Wallet>,
) -> io::Result<SocketAddr> {
    server_start(); // initialize the uptime clock at first server start
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|err| io::Error::new(io::ErrorKind::AddrInUse, err.to_string()))?;
    let addr = server
        .server_addr()
        .to_ip()
        .expect("tcp listener always has an ip address");

    // A small worker pool serves requests concurrently. Each worker calls
    // `respond`, which closes the connection (clients send `Connection: close`),
    // so a slow handler (e.g. one waiting on the chain lock during mining) no
    // longer blocks other connections from being serviced and CLOSED — which
    // otherwise let sockets pile up in CLOSE_WAIT under heavy miner/RPC polling
    // (Phase 58.5). Shared state is already behind `Arc<Mutex>`, so routing and
    // responses are byte-for-byte identical; only concurrency changes.
    let server = std::sync::Arc::new(server);
    const RPC_WORKERS: usize = 4;
    for _ in 0..RPC_WORKERS {
        let server = std::sync::Arc::clone(&server);
        let chain = Arc::clone(&chain);
        let mempool = Arc::clone(&mempool);
        let peers = Arc::clone(&peers);
        let wallet = Arc::clone(&wallet);
        thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let body = read_body_capped(request.as_reader());

                let method = request.method().as_str().to_string();
                let url = request.url().to_string();
                let started = Instant::now();
                let (status, payload) =
                    route(&method, &url, &body, &chain, &mempool, &peers, &wallet);
                metrics::observe_rpc(status, started.elapsed().as_micros() as u64);

                // /metrics is Prometheus text; everything else is JSON.
                let ctype: &[u8] = if url.split('?').next() == Some("/metrics") {
                    b"text/plain; version=0.0.4"
                } else {
                    b"application/json"
                };
                let response = tiny_http::Response::from_string(payload)
                    .with_status_code(status)
                    .with_header(
                        tiny_http::Header::from_bytes(&b"Content-Type"[..], ctype)
                            .expect("static header is valid"),
                    );
                let _ = request.respond(response);
            }
        });
    }
    Ok(addr)
}

fn ok(value: serde_json::Value) -> (u16, String) {
    (200, value.to_string())
}

/// Extract a `?key=value` query parameter from a raw request URL (no external
/// URL crate; handles only the simple `key=value&...` form the API uses).
fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Estimate network hashrate (hashes/sec) from the work added over the most
/// recent blocks spanning about `window_secs` of production. Uses each block's
/// `block_work` (2^difficulty expected hashes) divided by the elapsed time
/// between the first and last block in the window. Observability only — never a
/// consensus input. Returns 0 when there is too little history.
fn estimated_hashrate(chain: &Chain, window_secs: u64) -> f64 {
    let blocks = chain.blocks();
    if blocks.len() < 2 {
        return 0.0;
    }
    let tip_time = blocks.last().unwrap().timestamp;
    let cutoff = tip_time.saturating_sub(window_secs);
    // Take blocks from the window (at least the last two).
    let start = blocks
        .iter()
        .position(|b| b.timestamp >= cutoff)
        .unwrap_or(blocks.len().saturating_sub(2))
        .min(blocks.len().saturating_sub(2));
    let window = &blocks[start..];
    let span = window
        .last()
        .unwrap()
        .timestamp
        .saturating_sub(window.first().unwrap().timestamp);
    if span == 0 {
        return 0.0;
    }
    let work: u128 = window
        .iter()
        .skip(1)
        .map(|b| crate::types::block_work(b.difficulty))
        .sum();
    work as f64 / span as f64
}

fn error(status: u16, message: &str) -> (u16, String) {
    (status, json!({ "error": message }).to_string())
}

/// Dispatch one request. Pure with respect to HTTP: takes method/path/body,
/// returns (status code, JSON body) - so handlers are testable without
/// sockets. Lock order is always chain, then mempool, then peers.
pub fn route(
    method: &str,
    url: &str,
    body: &str,
    chain: &Mutex<Chain>,
    mempool: &Mutex<Mempool>,
    peers: &Mutex<PeerBook>,
    wallet: &Wallet,
) -> (u16, String) {
    let path = url.split('?').next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    match (method, segments.as_slice()) {
        ("GET", ["health"]) => {
            // Lock order chain -> mempool -> peers, matching the rest of the RPC.
            let chain = chain.lock().unwrap();
            let identity = chain.identity();
            let mempool_count = mempool.lock().unwrap().pending_count();
            let (peer_count, banned_count) = {
                let peers = peers.lock().unwrap();
                let banned = peers
                    .statuses()
                    .iter()
                    .filter(|s| s.banned_until.is_some())
                    .count();
                (peers.len(), banned)
            };
            ok(json!({
                "status": "ok",
                "name": COIN_NAME,
                "ticker": TICKER,
                "build_version": env!("CARGO_PKG_VERSION"),
                "git_commit": build_commit(),
                "storage_format_version": chain.storage_format().version(),
                "uptime_secs": server_start().elapsed().as_secs(),
                "ready": is_ready(),
                "network": chain.network().name(),
                "chain_id": identity.chain_id,
                "network_magic": identity.network_magic,
                "genesis_hash": identity.genesis_hash,
                "protocol_version": identity.protocol_version,
                "pow_algorithm": chain.network().pow_algorithm().name(),
                // Full algorithm object (VeltrisHash scratchpad + iterations)
                // plus the network's difficulty schedule, so tooling can read
                // the exact devnet parameters.
                "pow_params": chain.network().pow_algorithm(),
                "genesis_difficulty": chain.network().genesis_difficulty(),
                "target_block_time_secs": chain.network().target_block_time_secs(),
                "difficulty_window": chain.network().difficulty_window(),
                "height": chain.height(),
                "header_count": chain.blocks().len(),
                "chain_work": chain.total_work().to_string(),
                "mempool_count": mempool_count,
                "peer_count": peer_count,
                "banned_peer_count": banned_count,
                // Aggregate connection accounting (no per-peer addresses).
                "connections": conn_health(),
            }))
        }

        // Kubernetes-style readiness: 200 only once the node reports startup is
        // complete (chain loaded, listeners up, initial sync done/timed-out).
        // The RPC server answering at all proves RPC is active.
        ("GET", ["ready"]) => {
            if is_ready() {
                ok(json!({ "ready": true, "uptime_secs": server_start().elapsed().as_secs() }))
            } else {
                error(503, "not ready: node startup has not completed")
            }
        }

        ("GET", ["tip"]) => {
            let chain = chain.lock().unwrap();
            let tip = chain.tip();
            ok(json!({
                "height": tip.height,
                "hash": tip.hash,
                "difficulty": tip.difficulty,
                "timestamp": tip.timestamp,
                "tx_count": tip.txs.len(),
            }))
        }

        ("GET", ["balance", address]) => {
            let chain = chain.lock().unwrap();
            let pool = mempool.lock().unwrap();
            let confirmed = chain.balance(address);
            // Pending deltas are bounded by total supply, so i64 always fits.
            let pending = i64::try_from(pool.pending_balance(address)).unwrap_or_default();
            ok(json!({
                "address": address,
                "confirmed_stardust": confirmed,
                "pending_stardust": pending,
                "projected_stardust": confirmed as i64 + pending,
                // Confirmed account nonce: the number of transactions this
                // address has already sent on chain.
                "nonce": chain.account_nonce(address),
                // Pending-inclusive next nonce and the Stardust still spendable
                // right now (confirmed minus already-pending spends) - what a
                // load generator needs to schedule fully-acceptable txs.
                "next_nonce": pool.next_nonce(&chain, address),
                "spendable_stardust": pool.spendable(&chain, address),
            }))
        }

        ("GET", ["address", address, "history"]) => {
            let chain = chain.lock().unwrap();
            // O(1) index lookups - no chain scan.
            let history: Vec<serde_json::Value> = chain
                .address_history(address)
                .into_iter()
                .map(|(height, txid)| json!({ "height": height, "txid": txid }))
                .collect();
            ok(json!({
                "address": address,
                "confirmed_stardust": chain.balance(address),
                "first_seen_height": chain.first_seen(address),
                "last_activity_height": chain.last_activity(address),
                "tx_count": history.len(),
                "history": history,
            }))
        }

        ("GET", ["block", height]) => {
            let Ok(height) = height.parse::<u64>() else {
                return error(400, "height must be a non-negative integer");
            };
            let chain = chain.lock().unwrap();
            match chain.blocks().get(height as usize) {
                Some(block) => ok(serde_json::to_value(block).expect("blocks serialize")),
                None => error(404, "block not found"),
            }
        }

        ("GET", ["tx", txid]) => {
            let chain = chain.lock().unwrap();
            for block in chain.blocks() {
                for tx in &block.txs {
                    if tx.id() == *txid {
                        return ok(json!({
                            "status": "confirmed",
                            "block_height": block.height,
                            "tx": tx,
                        }));
                    }
                }
            }
            let pool = mempool.lock().unwrap();
            match pool.get(txid) {
                Some(tx) => ok(json!({ "status": "pending", "tx": tx })),
                None => error(404, "transaction not found"),
            }
        }

        ("GET", ["supply"]) => {
            let chain = chain.lock().unwrap();
            ok(json!({
                "height": chain.height(),
                "total_supply_stardust": chain.total_supply(),
                "max_supply_stardust": MAX_SUPPLY_STARDUST,
            }))
        }

        // A single-call snapshot for tooling (e.g. the stress tester): chain
        // height, mempool depth, supply, and peer count. Lock order: chain,
        // then mempool, then peers.
        ("GET", ["stats"]) => {
            let chain = chain.lock().unwrap();
            let mempool_count = mempool.lock().unwrap().pending_count();
            let peer_count = peers.lock().unwrap().len();
            ok(json!({
                "height": chain.height(),
                "header_count": chain.blocks().len(),
                "difficulty": chain.tip().difficulty,
                "total_supply_stardust": chain.total_supply(),
                "mempool_count": mempool_count,
                "peer_count": peer_count,
                "pow_algorithm": chain.network().pow_algorithm().name(),
                // The node's own (miner) wallet address - what /wallet/send
                // funds from. Tooling uses it to preflight funding balance.
                "node_address": wallet.address(),
            }))
        }

        ("GET", ["mempool"]) => {
            let pool = mempool.lock().unwrap();
            let policy = pool.policy();
            let txs = pool.pending_txs();
            ok(json!({
                "count": txs.len(),
                "policy": {
                    "max_pending": policy.max_pending,
                    "max_per_address": policy.max_per_address,
                    "min_relay_fee_stardust": policy.min_relay_fee,
                    "min_relay_fee_vltr": format_vltr(policy.min_relay_fee),
                },
                "transactions": txs,
            }))
        }

        ("GET", ["mempool", "count"]) => {
            let pool = mempool.lock().unwrap();
            ok(json!({ "count": pool.pending_count() }))
        }

        ("GET", ["peers"]) => {
            let peers = peers.lock().unwrap();
            let list: Vec<serde_json::Value> = peers
                .statuses()
                .into_iter()
                .map(|s| {
                    json!({
                        "address": s.address,
                        "score": s.score,
                        "banned": s.banned_until.is_some(),
                        "banned_until": s.banned_until,
                    })
                })
                .collect();
            ok(json!({
                "count": list.len(),
                "peers": list,
            }))
        }

        ("GET", ["tx_proof", txid]) => {
            let chain = chain.lock().unwrap();
            match chain.tx_proof(txid) {
                Some(proof) => ok(serde_json::to_value(proof).expect("proof serializes")),
                None => error(404, "no proof: transaction not confirmed in any block"),
            }
        }

        ("GET", ["mining", "template"]) => {
            // Lock order: chain before mempool.
            let chain = chain.lock().unwrap();
            let pool = mempool.lock().unwrap();
            let template =
                build_block_template(&chain, &pool, &wallet.address(), DEFAULT_MAX_BLOCK_TXS);
            let target_prefix = "0".repeat(template.difficulty as usize);
            // The full algorithm object (including VeltrisHash parameters) so
            // an external miner or pool can reproduce the proof-of-work hash.
            let pow_algorithm = chain.network().pow_algorithm();
            ok(json!({
                "height": template.height,
                "previous_hash": template.previous_hash,
                "difficulty": template.difficulty,
                "target_prefix": target_prefix,
                "pow_algorithm": pow_algorithm,
                "coinbase_reward": template.coinbase_reward,
                "fees": template.fees,
                "txs": template.txs,
                "merkle_root": template.merkle_root,
                "miner_address": template.miner_address,
            }))
        }

        ("POST", ["mining", "submit"]) => {
            let block: Block = match serde_json::from_str(body) {
                Ok(block) => block,
                Err(err) => {
                    metrics::inc(&metrics::BLOCKS_REJECTED);
                    return error(400, &format!("invalid block JSON: {err}"));
                }
            };
            let block_hash = block.hash.clone();
            // Submit under the locks (this also rejects invalid PoW, wrong
            // difficulty, bad coinbase, and invalid txs), then release them
            // before any network I/O. A block that does not extend the active
            // chain (stale prev_hash / orphan) is reported as not accepted.
            let outcome = {
                let mut chain = chain.lock().unwrap();
                let mut pool = mempool.lock().unwrap();
                match chain.submit_block(block) {
                    Ok(o) if o.connected.is_empty() => Err(
                        "block did not extend the active chain (stale prev_hash or orphan)"
                            .to_string(),
                    ),
                    Ok(o) => {
                        let connected = o.connected.len();
                        for c in &o.connected {
                            pool.remove_confirmed(c);
                        }
                        for dtx in o.disconnected_txs {
                            let _ = pool.add_tx(dtx, &chain);
                        }
                        Ok(connected)
                    }
                    Err(err) => Err(err.to_string()),
                }
            };
            match outcome {
                Ok(connected) => {
                    metrics::inc(&metrics::BLOCKS_ACCEPTED);
                    let announced_to = broadcast_inv(
                        peers,
                        None,
                        None,
                        vec![InvItem::Block(block_hash.clone())],
                        chain,
                        mempool,
                    );
                    ok(json!({
                        "accepted": true,
                        "block_hash": block_hash,
                        "connected": connected,
                        "announced_to": announced_to,
                    }))
                }
                Err(reason) => {
                    metrics::inc(&metrics::BLOCKS_REJECTED);
                    error(400, &reason)
                }
            }
        }

        ("POST", ["tx"]) => {
            let tx: Tx = match serde_json::from_str(body) {
                Ok(tx) => tx,
                Err(err) => {
                    metrics::inc(&metrics::TX_REJECTED);
                    return error(400, &format!("invalid transaction JSON: {err}"));
                }
            };
            let txid = tx.id();
            // Admit under the locks, then release them before any network I/O.
            let result = {
                let chain = chain.lock().unwrap();
                let mut pool = mempool.lock().unwrap();
                pool.add_tx(tx, &chain)
            };
            match result {
                Ok(()) => {
                    metrics::inc(&metrics::TX_ACCEPTED);
                    let announced_to = broadcast_inv(
                        peers,
                        None,
                        None,
                        vec![InvItem::Tx(txid.clone())],
                        chain,
                        mempool,
                    );
                    ok(json!({
                        "accepted": true,
                        "txid": txid,
                        "announced_to": announced_to,
                    }))
                }
                Err(err) => {
                    metrics::inc(&metrics::TX_REJECTED);
                    error(400, &err.to_string())
                }
            }
        }

        ("POST", ["wallet", "send"]) => {
            let request: WalletSendRequest = match serde_json::from_str(body) {
                Ok(request) => request,
                Err(err) => return error(400, &format!("invalid request JSON: {err}")),
            };
            match wallet_send(
                &request.to,
                &request.amount_vltr,
                &request.fee_vltr,
                request.relay,
                chain,
                mempool,
                peers,
                wallet,
            ) {
                Ok((txid, relayed_to, announced_to)) => {
                    metrics::inc(&metrics::TX_ACCEPTED);
                    ok(json!({
                        "accepted": true,
                        "txid": txid,
                        "relayed_to": relayed_to,
                        "announced_to": announced_to,
                    }))
                }
                Err(message) => {
                    metrics::inc(&metrics::TX_REJECTED);
                    error(400, &message)
                }
            }
        }

        // Seed bootstrap diagnostics: seeds attempted/reachable, peers learned,
        // last successful contact. Populated during startup seed contact.
        ("GET", ["bootstrap"]) => ok(crate::bootstrap::snapshot().to_json()),

        // Network overview for the explorer dashboard: height, peers, mempool,
        // current difficulty, estimated hashrate, and supply in one call.
        ("GET", ["network"]) => {
            let chain = chain.lock().unwrap();
            let mempool_count = mempool.lock().unwrap().pending_count();
            let peer_count = peers.lock().unwrap().len();
            let tip = chain.tip();
            let (issued, hashrate) = (chain.total_supply(), estimated_hashrate(&chain, 60));
            ok(json!({
                "network": chain.network().name(),
                "height": chain.height(),
                "tip_hash": tip.hash,
                "difficulty": tip.difficulty,
                "next_difficulty": chain.next_difficulty(),
                "estimated_hashrate_hps": hashrate,
                "chain_work": chain.total_work().to_string(),
                "issued_stardust": issued,
                "max_supply_stardust": MAX_SUPPLY_STARDUST,
                "mempool_count": mempool_count,
                "peer_count": peer_count,
                "uptime_secs": uptime_secs(),
                "ready": is_ready(),
            }))
        }

        // Recent blocks, newest first (default 20, capped at 100).
        ("GET", ["blocks", "recent"]) => {
            let limit = query_param(url, "limit")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(20)
                .clamp(1, 100);
            let chain = chain.lock().unwrap();
            let blocks = chain.blocks();
            let recent: Vec<serde_json::Value> = blocks
                .iter()
                .rev()
                .take(limit)
                .map(|b| {
                    json!({
                        "height": b.height,
                        "hash": b.hash,
                        "timestamp": b.timestamp,
                        "difficulty": b.difficulty,
                        "tx_count": b.txs.len(),
                    })
                })
                .collect();
            ok(json!({ "count": recent.len(), "blocks": recent }))
        }

        // Difficulty history: (height, difficulty) over the last `window` blocks
        // (default 100, capped at 2000).
        ("GET", ["history", "difficulty"]) => {
            let window = query_param(url, "window")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(100)
                .clamp(1, 2000);
            let chain = chain.lock().unwrap();
            let blocks = chain.blocks();
            let start = blocks.len().saturating_sub(window);
            let series: Vec<serde_json::Value> = blocks[start..].iter()
                .map(|b| json!({ "height": b.height, "difficulty": b.difficulty, "timestamp": b.timestamp }))
                .collect();
            ok(json!({ "count": series.len(), "series": series }))
        }

        // Supply history: cumulative issued Stardust at each of the last `window`
        // blocks (default 100, capped at 2000).
        ("GET", ["history", "supply"]) => {
            let window = query_param(url, "window")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(100)
                .clamp(1, 2000);
            let chain = chain.lock().unwrap();
            let blocks = chain.blocks();
            let start = blocks.len().saturating_sub(window);
            let mut cumulative: u64 = blocks[..start]
                .iter()
                .map(|b| crate::types::block_reward_stardust(b.height))
                .sum();
            let series: Vec<serde_json::Value> = blocks[start..]
                .iter()
                .map(|b| {
                    cumulative =
                        cumulative.saturating_add(crate::types::block_reward_stardust(b.height));
                    json!({ "height": b.height, "issued_stardust": cumulative })
                })
                .collect();
            ok(json!({ "count": series.len(), "series": series }))
        }

        // Mempool statistics: count, total fees, and total serialized bytes.
        ("GET", ["mempool", "stats"]) => {
            let pool = mempool.lock().unwrap();
            let txs = pool.pending_txs();
            let total_fees: u64 = txs.iter().map(|t| t.fee).sum();
            let total_bytes: usize = txs
                .iter()
                .map(|t| serde_json::to_vec(t).map(|v| v.len()).unwrap_or(0))
                .sum();
            ok(json!({
                "count": txs.len(),
                "total_fees_stardust": total_fees,
                "total_bytes": total_bytes,
            }))
        }

        // Estimated network hashrate (hashes/sec) over the last `window` seconds
        // of block production (default 300, capped at 3600).
        ("GET", ["hashrate"]) => {
            let window = query_param(url, "window")
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(300)
                .clamp(10, 3600);
            let chain = chain.lock().unwrap();
            ok(json!({ "estimated_hashrate_hps": estimated_hashrate(&chain, window) }))
        }

        // Prometheus metrics (text exposition format; the server sets the
        // text/plain content type for this path). No wallet or identifying data.
        ("GET", ["metrics"]) => {
            let (height, work, auth_bytes, blocks_dat, peer_count, banned, mempool_count) = {
                let chain = chain.lock().unwrap();
                let (auth, bdat) = chain.storage_bytes();
                let mc = mempool.lock().unwrap().pending_count() as u64;
                let (pc, bc) = {
                    let p = peers.lock().unwrap();
                    let banned = p
                        .statuses()
                        .iter()
                        .filter(|s| s.banned_until.is_some())
                        .count();
                    (p.len() as u64, banned as u64)
                };
                (chain.height(), chain.total_work(), auth, bdat, pc, bc, mc)
            };
            let reqs = metrics::get(&metrics::RPC_REQUESTS);
            let avg_lat_us = if reqs > 0 {
                metrics::get(&metrics::RPC_LATENCY_US_TOTAL) as f64 / reqs as f64
            } else {
                0.0
            };
            // cumulative_work can exceed u64/f64 integer range at scale; expose it
            // as a labelled info gauge string via a dedicated metric value of 1
            // plus the decimal in a comment is avoided — instead cap to f64.
            let mut m = vec![
                metrics::Metric {
                    name: "veltris_up",
                    help: "1 if the node is serving",
                    kind: "gauge",
                    value: 1.0,
                },
                metrics::Metric {
                    name: "veltris_ready",
                    help: "1 once startup completed",
                    kind: "gauge",
                    value: is_ready() as u8 as f64,
                },
                metrics::Metric {
                    name: "veltris_uptime_seconds",
                    help: "seconds since server start",
                    kind: "gauge",
                    value: uptime_secs() as f64,
                },
                metrics::Metric {
                    name: "veltris_chain_height",
                    help: "active chain height",
                    kind: "gauge",
                    value: height as f64,
                },
                metrics::Metric {
                    name: "veltris_chain_work",
                    help: "cumulative proof-of-work (may lose precision past 2^53)",
                    kind: "gauge",
                    value: work as f64,
                },
                metrics::Metric {
                    name: "veltris_peers_connected",
                    help: "known peers",
                    kind: "gauge",
                    value: peer_count as f64,
                },
                metrics::Metric {
                    name: "veltris_peers_banned",
                    help: "banned peers",
                    kind: "gauge",
                    value: banned as f64,
                },
                metrics::Metric {
                    name: "veltris_mempool_transactions",
                    help: "pending transactions",
                    kind: "gauge",
                    value: mempool_count as f64,
                },
                metrics::Metric {
                    name: "veltris_storage_bytes",
                    help: "authoritative store size (chain.json v1 / blocks.dat v2)",
                    kind: "gauge",
                    value: auth_bytes as f64,
                },
                metrics::Metric {
                    name: "veltris_blocks_dat_bytes",
                    help: "blocks.dat size (0 under storage v1)",
                    kind: "gauge",
                    value: blocks_dat as f64,
                },
                metrics::Metric {
                    name: "veltris_rpc_requests_total",
                    help: "RPC requests served",
                    kind: "counter",
                    value: reqs as f64,
                },
                metrics::Metric {
                    name: "veltris_rpc_errors_total",
                    help: "RPC responses with status >= 400",
                    kind: "counter",
                    value: metrics::get(&metrics::RPC_ERRORS) as f64,
                },
                metrics::Metric {
                    name: "veltris_rpc_latency_microseconds_avg",
                    help: "mean RPC handler latency",
                    kind: "gauge",
                    value: avg_lat_us,
                },
                metrics::Metric {
                    name: "veltris_transactions_accepted_total",
                    help: "transactions admitted via RPC",
                    kind: "counter",
                    value: metrics::get(&metrics::TX_ACCEPTED) as f64,
                },
                metrics::Metric {
                    name: "veltris_transactions_rejected_total",
                    help: "transactions rejected via RPC",
                    kind: "counter",
                    value: metrics::get(&metrics::TX_REJECTED) as f64,
                },
                metrics::Metric {
                    name: "veltris_blocks_accepted_total",
                    help: "externally submitted blocks accepted",
                    kind: "counter",
                    value: metrics::get(&metrics::BLOCKS_ACCEPTED) as f64,
                },
                metrics::Metric {
                    name: "veltris_blocks_rejected_total",
                    help: "externally submitted blocks rejected",
                    kind: "counter",
                    value: metrics::get(&metrics::BLOCKS_REJECTED) as f64,
                },
                metrics::Metric {
                    name: "veltris_network_bytes_in_total",
                    help: "bytes read from peers",
                    kind: "counter",
                    value: metrics::get(&metrics::NET_BYTES_IN) as f64,
                },
                metrics::Metric {
                    name: "veltris_network_bytes_out_total",
                    help: "bytes written to peers",
                    kind: "counter",
                    value: metrics::get(&metrics::NET_BYTES_OUT) as f64,
                },
                metrics::Metric {
                    name: "veltris_blocks_oversized_rejected_total",
                    help: "blocks refused by the operational size limit (not a consensus rejection)",
                    kind: "counter",
                    value: metrics::get(&metrics::BLOCKS_OVERSIZED_REJECTED) as f64,
                },
                metrics::Metric {
                    name: "veltris_batches_trimmed_for_size_total",
                    help: "sync responses shortened to fit the peer message limit",
                    kind: "counter",
                    value: metrics::get(&metrics::BATCHES_TRIMMED_FOR_SIZE) as f64,
                },
            ];
            // Inbound/outbound connection accounting (aggregates only; never any
            // per-peer address). Present only when a P2P listener is running.
            if let Some(cs) = crate::p2p::conn_tracker_snapshot() {
                m.push(metrics::Metric {
                    name: "veltris_p2p_inbound_connections",
                    help: "current inbound P2P connections",
                    kind: "gauge",
                    value: cs.inbound_current as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_inbound_connections_peak",
                    help: "peak simultaneous inbound P2P connections",
                    kind: "gauge",
                    value: cs.inbound_peak as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_inbound_rejected_total",
                    help: "inbound P2P connections rejected for hitting a cap",
                    kind: "counter",
                    value: cs.inbound_rejected as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_outbound_connections",
                    help: "current in-flight outbound P2P dials",
                    kind: "gauge",
                    value: cs.outbound_current as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_inbound_distinct_ips",
                    help: "distinct remote IPs holding an inbound connection",
                    kind: "gauge",
                    value: cs.distinct_inbound_ips as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_inbound_max_per_ip",
                    help: "largest inbound connection count held by one IP",
                    kind: "gauge",
                    value: cs.max_inbound_per_ip_current as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_max_inbound",
                    help: "configured total inbound connection cap",
                    kind: "gauge",
                    value: cs.max_inbound as f64,
                });
                m.push(metrics::Metric {
                    name: "veltris_p2p_max_inbound_per_ip",
                    help: "configured per-IP inbound connection cap",
                    kind: "gauge",
                    value: cs.max_inbound_per_ip as f64,
                });
            }
            let rss = metrics::process_rss_bytes();
            if rss > 0 {
                m.push(metrics::Metric {
                    name: "veltris_process_resident_bytes",
                    help: "process RSS",
                    kind: "gauge",
                    value: rss as f64,
                });
            }
            return (200, metrics::render(&m));
        }

        ("GET", _) | ("POST", _) => error(404, "unknown endpoint"),
        _ => error(405, "method not allowed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::STARDUST_PER_VLTR;
    use crate::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
    use crate::network::Network;
    use crate::types::block_reward_stardust;
    use crate::wallet::Wallet;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Regression (Phase 52, P52-01): the shared HTTP body reader must cap its
    /// buffer so a hostile Content-Length cannot exhaust memory.
    #[test]
    fn read_body_capped_enforces_limit() {
        use std::io::Cursor;
        // A small body reads back verbatim.
        let mut small = Cursor::new(b"{\"to\":\"x\"}".to_vec());
        assert_eq!(read_body_capped(&mut small), "{\"to\":\"x\"}");
        // A body over the cap is discarded (empty), so the route rejects it.
        let big = vec![b'a'; MAX_HTTP_BODY_BYTES + 1000];
        let mut cur = Cursor::new(big);
        assert_eq!(read_body_capped(&mut cur), "");
        // A body exactly at the cap is still accepted.
        let exact = vec![b'b'; MAX_HTTP_BODY_BYTES];
        let mut cur = Cursor::new(exact);
        assert_eq!(read_body_capped(&mut cur).len(), MAX_HTTP_BODY_BYTES);
    }

    #[test]
    fn metrics_endpoint_renders_prometheus() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (status, body) = route("GET", "/metrics", "", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert!(
            body.contains("# TYPE veltris_chain_height gauge"),
            "missing height type: {body}"
        );
        assert!(
            body.contains("\nveltris_chain_height 1\n"),
            "height should be 1: {body}"
        );
        assert!(body.contains("veltris_rpc_requests_total"));
        assert!(body.contains("veltris_mempool_transactions"));
        assert!(body.contains("veltris_storage_bytes"));
        // Never leak wallet identity in metrics.
        assert!(
            !body.contains(&miner.address()),
            "metrics must not contain the wallet address"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_data_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_rpc_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Node state with one mined block: miner holds 100 VLTR.
    fn node_state(miner: &Wallet) -> (Mutex<Chain>, Mutex<Mempool>, Mutex<PeerBook>, PathBuf) {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut pool = Mempool::new();
        mine_next_block(
            &mut chain,
            &mut pool,
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let book = PeerBook::load(&dir).unwrap();
        (Mutex::new(chain), Mutex::new(pool), Mutex::new(book), dir)
    }

    fn get(
        path: &str,
        chain: &Mutex<Chain>,
        pool: &Mutex<Mempool>,
        book: &Mutex<PeerBook>,
        wallet: &Wallet,
    ) -> (u16, serde_json::Value) {
        let (status, body) = route("GET", path, "", chain, pool, book, wallet);
        (status, serde_json::from_str(&body).unwrap())
    }

    /// A live peer node sharing `source`'s chain, with its P2P server running.
    /// Returns (peer mempool, peer listen address, peer data dir). The server
    /// keeps the peer's chain/book alive, so only the mempool is returned.
    fn live_peer(source: &Mutex<Chain>) -> (Arc<Mutex<Mempool>>, String, PathBuf) {
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        chain
            .apply_blocks(source.lock().unwrap().blocks_from(1, 100))
            .unwrap();
        let chain = Arc::new(Mutex::new(chain));
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        let addr =
            crate::p2p::start_server(0, Arc::clone(&chain), Arc::clone(&pool), Arc::clone(&book))
                .unwrap()
                .to_string();
        (pool, addr, dir)
    }

    #[test]
    fn post_tx_announces_inventory_to_peer() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (peer_pool, peer_addr, peer_dir) = live_peer(&chain);
        book.lock().unwrap().add(&peer_addr).unwrap();

        // An externally-signed tx submitted over RPC.
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        let txid = tx.id();
        let (status, body) = route(
            "POST",
            "/tx",
            &serde_json::to_string(&tx).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status, 200);
        assert_eq!(resp["accepted"], true);

        // Announced to the peer, which now holds it (delivered via inventory).
        let announced: Vec<&str> = resp["announced_to"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(announced, vec![peer_addr.as_str()]);
        assert!(peer_pool.lock().unwrap().contains(&txid));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn wallet_send_announces_inventory_when_not_relaying() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (peer_pool, peer_addr, peer_dir) = live_peer(&chain);
        book.lock().unwrap().add(&peer_addr).unwrap();

        let recipient = Wallet::generate().address();
        let (status, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "5", "fee_vltr": "0.1", "relay": false}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert_eq!(resp["relayed_to"].as_array().unwrap().len(), 0);
        let announced: Vec<&str> = resp["announced_to"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(announced, vec![peer_addr.as_str()]);
        // The accepted tx reached the peer's mempool via inventory.
        assert!(
            peer_pool
                .lock()
                .unwrap()
                .contains(resp["txid"].as_str().unwrap())
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn relay_true_does_not_also_announce() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (peer_pool, peer_addr, peer_dir) = live_peer(&chain);
        book.lock().unwrap().add(&peer_addr).unwrap();

        let recipient = Wallet::generate().address();
        let (status, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "5", "fee_vltr": "0.1", "relay": true}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        // Relayed directly, and NOT also announced by inventory.
        let relayed: Vec<&str> = resp["relayed_to"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(relayed, vec![peer_addr.as_str()]);
        assert_eq!(
            resp["announced_to"].as_array().unwrap().len(),
            0,
            "no duplicate announcement"
        );
        // The peer received exactly one copy.
        assert!(
            peer_pool
                .lock()
                .unwrap()
                .contains(resp["txid"].as_str().unwrap())
        );
        assert_eq!(peer_pool.lock().unwrap().pending_count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn banned_peer_is_not_announced_to() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (peer_pool, peer_addr, peer_dir) = live_peer(&chain);
        book.lock().unwrap().add(&peer_addr).unwrap();
        book.lock().unwrap().ban(&peer_addr);

        let recipient = Wallet::generate().address();
        let (status, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "5", "fee_vltr": "0.1", "relay": false}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert_eq!(
            resp["announced_to"].as_array().unwrap().len(),
            0,
            "a banned peer is skipped"
        );
        assert_eq!(peer_pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn health_and_supply() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        let (status, health) = get("/health", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(health["status"], "ok");
        assert_eq!(health["ticker"], "VLTR");
        // Network identity is reported (node_state builds a devnet chain).
        assert_eq!(health["network"], "devnet");
        assert_eq!(health["chain_id"], "veltris-devnet");
        assert_eq!(health["protocol_version"], 2);
        // Devnet's proof of work is VeltrisHash (Phase 42 consensus switch),
        // and /health exposes its exact parameters and difficulty schedule.
        assert_eq!(health["pow_algorithm"], "veltrishash");
        assert_eq!(
            serde_json::from_value::<crate::network::PowAlgorithm>(health["pow_params"].clone())
                .unwrap(),
            Network::Devnet.pow_algorithm()
        );
        assert_eq!(
            health["genesis_difficulty"],
            Network::Devnet.genesis_difficulty()
        );
        assert_eq!(
            health["target_block_time_secs"],
            Network::Devnet.target_block_time_secs()
        );
        assert_eq!(
            health["difficulty_window"],
            Network::Devnet.difficulty_window()
        );
        assert_eq!(health["genesis_hash"], chain.lock().unwrap().genesis_hash());
        assert!(health["network_magic"].is_number());
        // Header-first sync stats: one block mined on top of genesis.
        assert_eq!(health["header_count"], 2);
        assert_eq!(
            health["chain_work"],
            chain.lock().unwrap().total_work().to_string()
        );

        // Phase 49 observability fields.
        assert_eq!(health["build_version"], env!("CARGO_PKG_VERSION"));
        assert!(health["uptime_secs"].is_number());
        assert_eq!(health["height"], 1);
        assert_eq!(health["mempool_count"], 0);
        assert_eq!(health["peer_count"], 0);
        assert_eq!(health["banned_peer_count"], 0);

        let (status, supply) = get("/supply", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(supply["height"], 1);
        assert_eq!(supply["total_supply_stardust"], block_reward_stardust(1));
        assert_eq!(supply["max_supply_stardust"], MAX_SUPPLY_STARDUST);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn readiness_endpoint_reflects_startup_state() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        // Before the node marks itself ready, /ready is 503.
        // (READY is a process global; assert the not-ready path first so a
        // concurrent test that flips it can't mask the 503 transition.)
        if !crate::rpc::is_ready() {
            let (status, body) = get("/ready", &chain, &pool, &book, &miner);
            assert_eq!(status, 503, "not ready before mark_ready: {body}");
        }
        crate::rpc::mark_ready();
        let (status, ready) = get("/ready", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(ready["ready"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stats_endpoint_snapshots_chain_and_mempool() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // height 1
        let (status, stats) = get("/stats", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(stats["height"], 1);
        assert_eq!(stats["header_count"], 2);
        assert_eq!(stats["mempool_count"], 0);
        assert_eq!(stats["total_supply_stardust"], block_reward_stardust(1));
        assert_eq!(stats["pow_algorithm"], "veltrishash");
        assert_eq!(stats["difficulty"], Network::Devnet.genesis_difficulty());
        assert_eq!(
            stats["node_address"],
            miner.address(),
            "node wallet address exposed"
        );

        // A pending tx shows up in the mempool count.
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();
        let (_, stats) = get("/stats", &chain, &pool, &book, &miner);
        assert_eq!(stats["mempool_count"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tip_and_block_endpoints() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        let (status, tip) = get("/tip", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(tip["height"], 1);
        // Devnet mines at its reduced starting difficulty.
        assert_eq!(tip["difficulty"], Network::Devnet.genesis_difficulty());
        assert_eq!(tip["hash"], chain.lock().unwrap().tip().hash);

        let (status, genesis) = get("/block/0", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(genesis["prev_hash"], "GENESIS");
        assert_eq!(genesis["txs"].as_array().unwrap().len(), 0);

        let (status, missing) = get("/block/99", &chain, &pool, &book, &miner);
        assert_eq!(status, 404);
        assert!(missing["error"].as_str().unwrap().contains("not found"));

        let (status, bad) = get("/block/abc", &chain, &pool, &book, &miner);
        assert_eq!(status, 400);
        assert!(bad["error"].as_str().unwrap().contains("integer"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn balance_reflects_chain_and_mempool() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        // Queue a pending 10 VLTR + 1 VLTR fee spend.
        let mut tx = Tx::new_unsigned(
            miner.address(),
            recipient.clone(),
            10 * STARDUST_PER_VLTR,
            STARDUST_PER_VLTR,
            0,
        );
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx, &chain.lock().unwrap())
            .unwrap();

        let (status, bal) = get(
            &format!("/balance/{}", miner.address()),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        let confirmed = 100 * STARDUST_PER_VLTR;
        assert_eq!(bal["confirmed_stardust"], confirmed);
        assert_eq!(bal["pending_stardust"], -11 * (STARDUST_PER_VLTR as i64));
        assert_eq!(
            bal["projected_stardust"],
            confirmed as i64 - 11 * STARDUST_PER_VLTR as i64
        );

        // The recipient sees the incoming pending amount.
        let (_, bal) = get(
            &format!("/balance/{recipient}"),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(bal["confirmed_stardust"], 0);
        assert_eq!(bal["pending_stardust"], 10 * STARDUST_PER_VLTR as i64);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn post_tx_then_track_it_to_confirmation() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        let tx_json = serde_json::to_string(&tx).unwrap();

        // Submit over RPC.
        let (status, body) = route("POST", "/tx", &tx_json, &chain, &pool, &book, &miner);
        let accepted: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status, 200);
        assert_eq!(accepted["accepted"], true);
        assert_eq!(accepted["txid"], tx.id());

        // Visible as pending.
        let (status, found) = get(&format!("/tx/{}", tx.id()), &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(found["status"], "pending");

        // Mine it, then it reports confirmed with its block height.
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let (status, found) = get(&format!("/tx/{}", tx.id()), &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(found["status"], "confirmed");
        assert_eq!(found["block_height"], 2);

        let (status, _) = get(
            "/tx/0000000000000000000000000000000000000000000000000000000000000000",
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 404);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn post_tx_rejects_bad_submissions_with_clear_errors() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        // Garbage JSON.
        let (status, body) = route("POST", "/tx", "not json", &chain, &pool, &book, &miner);
        assert_eq!(status, 400);
        assert!(body.contains("invalid transaction JSON"));

        // Valid JSON, broken signature.
        let mut tx = Tx::new_unsigned(miner.address(), recipient, STARDUST_PER_VLTR, 0, 0);
        tx.sign(&miner);
        tx.amount += 1;
        let (status, body) = route(
            "POST",
            "/tx",
            &serde_json::to_string(&tx).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(body.contains("signature"));
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// POST /wallet/send with a JSON value body; returns (status, response).
    fn wallet_send(
        body: serde_json::Value,
        chain: &Mutex<Chain>,
        pool: &Mutex<Mempool>,
        book: &Mutex<PeerBook>,
        wallet: &Wallet,
    ) -> (u16, serde_json::Value) {
        let (status, body) = route(
            "POST",
            "/wallet/send",
            &body.to_string(),
            chain,
            pool,
            book,
            wallet,
        );
        (status, serde_json::from_str(&body).unwrap())
    }

    #[test]
    fn wallet_send_creates_signed_tx() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        let (status, resp) = wallet_send(
            serde_json::json!({
                "to": recipient,
                "amount_vltr": "1.25",
                "fee_vltr": "0.01",
                "relay": false,
            }),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert_eq!(resp["accepted"], true);
        assert_eq!(resp["relayed_to"].as_array().unwrap().len(), 0);

        // The pool holds a fully signed, verifiable tx with the right fields.
        let txid = resp["txid"].as_str().unwrap();
        let pool = pool.lock().unwrap();
        let tx = pool.get(txid).expect("tx in mempool");
        assert_eq!(tx.verify(), Ok(()));
        assert_eq!(tx.from, miner.address());
        assert_eq!(tx.to, recipient);
        assert_eq!(tx.amount, 125_000_000);
        assert_eq!(tx.fee, 1_000_000);
        assert_eq!(tx.nonce, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallet_send_rejects_invalid_address_and_amounts() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        let (status, resp) = wallet_send(
            serde_json::json!({"to": "not-an-address", "amount_vltr": "1", "fee_vltr": "0"}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(resp["error"].as_str().unwrap().contains("address"));

        let recipient = Wallet::generate().address();
        let (status, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "1.123456789", "fee_vltr": "0"}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(resp["error"].as_str().unwrap().contains("amount"));

        let (status, _) = route("POST", "/wallet/send", "junk", &chain, &pool, &book, &miner);
        assert_eq!(status, 400);
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallet_send_rejects_insufficient_balance() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // holds 100 VLTR

        let recipient = Wallet::generate().address();
        let (status, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "200", "fee_vltr": "0"}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(
            resp["error"]
                .as_str()
                .unwrap()
                .contains("insufficient balance")
        );
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wallet_send_relay_attempts_known_peers() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        // A live peer sharing our chain (so it can validate the tx), plus a
        // dead peer that must be skipped without failing the request.
        let peer_dir = temp_data_dir();
        let mut peer_chain = Chain::load(&peer_dir).unwrap();
        peer_chain
            .apply_blocks(chain.lock().unwrap().blocks_from(1, 100))
            .unwrap();
        let peer_chain = std::sync::Arc::new(Mutex::new(peer_chain));
        let peer_pool = std::sync::Arc::new(Mutex::new(Mempool::new()));
        let peer_addr = crate::p2p::start_server(
            0,
            std::sync::Arc::clone(&peer_chain),
            std::sync::Arc::clone(&peer_pool),
            std::sync::Arc::new(Mutex::new(PeerBook::load(&peer_dir).unwrap())),
        )
        .unwrap()
        .to_string();
        book.lock().unwrap().add(&peer_addr).unwrap();
        book.lock().unwrap().add("127.0.0.1:1").unwrap(); // dead

        let (status, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "5", "fee_vltr": "0.1", "relay": true}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert_eq!(resp["accepted"], true);
        let relayed: Vec<&str> = resp["relayed_to"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(relayed, vec![peer_addr.as_str()], "live peer only");

        // The peer's mempool actually holds the tx.
        let txid = resp["txid"].as_str().unwrap();
        assert!(peer_pool.lock().unwrap().contains(txid));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn wallet_send_tx_can_be_mined() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        let (_, resp) = wallet_send(
            serde_json::json!({"to": recipient, "amount_vltr": "5", "fee_vltr": "0.1"}),
            &chain,
            &pool,
            &book,
            &miner,
        );
        let txid = resp["txid"].as_str().unwrap().to_string();
        assert!(pool.lock().unwrap().contains(&txid), "in mempool");

        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        let (status, found) = get(&format!("/tx/{txid}"), &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(found["status"], "confirmed");
        assert_eq!(found["block_height"], 2);
        assert_eq!(
            chain.lock().unwrap().balance(&recipient),
            5 * STARDUST_PER_VLTR
        );
        assert_eq!(pool.lock().unwrap().pending_count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn address_history_endpoint_reads_index() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // block 1: miner coinbase
        let recipient = Wallet::generate().address();

        // Confirm a payment miner -> recipient in block 2.
        let mut tx = Tx::new_unsigned(
            miner.address(),
            recipient.clone(),
            5 * STARDUST_PER_VLTR,
            10,
            0,
        );
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx.clone(), &chain.lock().unwrap())
            .unwrap();
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        // Miner: coinbase(1), sent tx(2), coinbase(2) -> first seen 1, last 2.
        // Path is /address/<a>/history, not /address/<a>; the bare form 404s.
        let (status, _) = get(
            &format!("/address/{}", miner.address()),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 404);
        let (status, h) = get(
            &format!("/address/{}/history", miner.address()),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert_eq!(h["first_seen_height"], 1);
        assert_eq!(h["last_activity_height"], 2);
        assert_eq!(h["tx_count"], 3);
        assert_eq!(
            h["confirmed_stardust"],
            chain.lock().unwrap().balance(&miner.address())
        );
        assert!(
            h["history"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["txid"] == tx.id())
        );

        // Recipient: one incoming tx at height 2.
        let (_, h) = get(
            &format!("/address/{recipient}/history"),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(h["first_seen_height"], 2);
        assert_eq!(h["last_activity_height"], 2);
        assert_eq!(h["tx_count"], 1);

        // Never-seen address: empty history, null bounds.
        let (_, h) = get("/address/deadbeef/history", &chain, &pool, &book, &miner);
        assert_eq!(h["tx_count"], 0);
        assert!(h["first_seen_height"].is_null());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tx_proof_endpoint_returns_verifiable_proof() {
        use crate::types::{MerkleProof, verify_merkle_proof};
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let recipient = Wallet::generate().address();

        // Confirm a payment.
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx.clone(), &chain.lock().unwrap())
            .unwrap();
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();

        let (status, body) = get(
            &format!("/tx_proof/{}", tx.id()),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        let proof: MerkleProof = serde_json::from_value(body).unwrap();
        assert_eq!(proof.txid, tx.id());
        assert_eq!(proof.block_height, 2);
        assert!(verify_merkle_proof(&proof));

        // Unknown tx: 404.
        let (status, body) = get(
            &format!("/tx_proof/{}", "cd".repeat(32)),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 404);
        assert!(body["error"].as_str().unwrap().contains("not confirmed"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mempool_endpoints_list_pending() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        let (status, c) = get("/mempool/count", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(c["count"], 0);

        // Queue a pending payment.
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx.clone(), &chain.lock().unwrap())
            .unwrap();

        let (status, m) = get("/mempool", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(m["count"], 1);
        assert_eq!(m["transactions"][0]["from"], miner.address());
        assert_eq!(m["transactions"].as_array().unwrap().len(), 1);
        // Policy info is reported (node_state uses a permissive pool).
        assert_eq!(m["policy"]["min_relay_fee_stardust"], 0);
        assert!(m["policy"]["max_pending"].is_number());
        assert!(m["policy"]["max_per_address"].is_number());

        let (_, c) = get("/mempool/count", &chain, &pool, &book, &miner);
        assert_eq!(c["count"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mempool_endpoint_reports_configured_policy() {
        use crate::mempool::MempoolPolicy;
        let miner = Wallet::generate();
        let dir = temp_data_dir();
        let mut chain = Chain::load(&dir).unwrap();
        let mut mp = Mempool::with_policy(MempoolPolicy {
            max_pending: 500,
            max_per_address: 25,
            min_relay_fee: 100,
        });
        mine_next_block(&mut chain, &mut mp, &miner.address(), DEFAULT_MAX_BLOCK_TXS).unwrap();
        let (chain, pool, book) = (
            Mutex::new(chain),
            Mutex::new(mp),
            Mutex::new(PeerBook::load(&dir).unwrap()),
        );

        let (status, m) = get("/mempool", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(m["policy"]["max_pending"], 500);
        assert_eq!(m["policy"]["max_per_address"], 25);
        assert_eq!(m["policy"]["min_relay_fee_stardust"], 100);
        assert_eq!(m["policy"]["min_relay_fee_vltr"], "0.000001");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The proof-of-work algorithm advertised by a `/mining/template` response.
    fn template_algo(template: &serde_json::Value) -> crate::network::PowAlgorithm {
        serde_json::from_value(template["pow_algorithm"].clone())
            .expect("template carries a pow_algorithm")
    }

    /// Build a proof-of-work block from a `/mining/template` response, exactly
    /// as an external miner would: keep the template's transactions, grind the
    /// nonce at the required difficulty under the template's algorithm.
    fn mine_from_template(template: &serde_json::Value) -> Block {
        let height = template["height"].as_u64().unwrap();
        let prev = template["previous_hash"].as_str().unwrap().to_string();
        let difficulty = template["difficulty"].as_u64().unwrap() as u32;
        let txs: Vec<Tx> = serde_json::from_value(template["txs"].clone()).unwrap();
        Block::mine_with_pow(height, prev, txs, difficulty, template_algo(template))
    }

    #[test]
    fn mining_template_returns_valid_candidate() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // height 1
        let (status, t) = get("/mining/template", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(t["height"], 2);
        assert_eq!(
            t["previous_hash"].as_str().unwrap(),
            chain.lock().unwrap().tip().hash.as_str()
        );
        // Devnet mines at its reduced starting difficulty.
        let devnet_difficulty = Network::Devnet.genesis_difficulty();
        assert_eq!(t["difficulty"], devnet_difficulty);
        assert_eq!(t["target_prefix"], "0".repeat(devnet_difficulty as usize));
        // The template advertises devnet's exact VeltrisHash parameters so
        // miners and pools reproduce the proof-of-work hash.
        assert_eq!(
            serde_json::from_value::<crate::network::PowAlgorithm>(t["pow_algorithm"].clone())
                .unwrap(),
            Network::Devnet.pow_algorithm()
        );
        assert_eq!(t["pow_algorithm"]["name"], "veltrishash");
        assert!(t["pow_algorithm"]["network_magic"].is_number());
        assert!(t["pow_algorithm"]["scratchpad_bytes"].is_number());
        assert!(t["pow_algorithm"]["iterations"].is_number());
        assert_eq!(t["coinbase_reward"], block_reward_stardust(2));
        assert_eq!(t["fees"], 0);
        assert_eq!(
            t["miner_address"].as_str().unwrap(),
            miner.address().as_str()
        );
        let txs = t["txs"].as_array().unwrap();
        assert_eq!(txs.len(), 1, "coinbase only when mempool is empty");
        assert_eq!(txs[0]["from"], "COINBASE");
        assert_eq!(txs[0]["to"].as_str().unwrap(), miner.address().as_str());
        // A single-tx Merkle root is the coinbase id.
        let coinbase: Tx = serde_json::from_value(txs[0].clone()).unwrap();
        assert_eq!(t["merkle_root"].as_str().unwrap(), coinbase.id().as_str());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn external_mined_block_accepted() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // height 1
        let (_, t) = get("/mining/template", &chain, &pool, &book, &miner);
        let block = mine_from_template(&t);

        let (status, body) = route(
            "POST",
            "/mining/submit",
            &serde_json::to_string(&block).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status, 200);
        assert_eq!(resp["accepted"], true);
        assert_eq!(resp["block_hash"].as_str().unwrap(), block.hash.as_str());
        assert_eq!(resp["connected"], 1);
        assert_eq!(chain.lock().unwrap().height(), 2);
        assert_eq!(chain.lock().unwrap().tip().hash, block.hash);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mining_submit_rejects_invalid_pow() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);
        let (_, t) = get("/mining/template", &chain, &pool, &book, &miner);
        let algo = template_algo(&t);
        let mut block = mine_from_template(&t);
        // Walk the nonce until the (correctly recomputed) hash fails PoW.
        loop {
            block.nonce += 1;
            block.hash = block.pow_hash(algo);
            if !crate::types::hash_meets_difficulty(&block.hash, block.difficulty) {
                break;
            }
        }
        let (status, body) = route(
            "POST",
            "/mining/submit",
            &serde_json::to_string(&block).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(body.contains("difficulty"), "got: {body}");
        assert_eq!(
            chain.lock().unwrap().height(),
            1,
            "rejected block not added"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mining_submit_rejects_stale_template() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // height 1
        // A template for height 2 on the current tip.
        let (_, t) = get("/mining/template", &chain, &pool, &book, &miner);
        let block = mine_from_template(&t);

        // The chain advances underneath before the miner submits.
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        assert_eq!(chain.lock().unwrap().height(), 2);

        // The now-stale block builds on the old tip: not accepted.
        let (status, body) = route(
            "POST",
            "/mining/submit",
            &serde_json::to_string(&block).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 400);
        assert!(
            body.contains("did not extend") || body.contains("stale"),
            "got: {body}"
        );
        assert_eq!(chain.lock().unwrap().height(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mining_submit_broadcasts_inventory() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // height 1

        // A peer sharing the chain, with its server running.
        let peer_dir = temp_data_dir();
        let mut pc = Chain::load(&peer_dir).unwrap();
        pc.apply_blocks(chain.lock().unwrap().blocks_from(1, 100))
            .unwrap();
        let peer_chain = Arc::new(Mutex::new(pc));
        let peer_pool = Arc::new(Mutex::new(Mempool::new()));
        let peer_book = Arc::new(Mutex::new(PeerBook::load(&peer_dir).unwrap()));
        let peer_addr = crate::p2p::start_server(
            0,
            Arc::clone(&peer_chain),
            Arc::clone(&peer_pool),
            Arc::clone(&peer_book),
        )
        .unwrap()
        .to_string();
        book.lock().unwrap().add(&peer_addr).unwrap();

        let (_, t) = get("/mining/template", &chain, &pool, &book, &miner);
        let block = mine_from_template(&t);
        let (status, body) = route(
            "POST",
            "/mining/submit",
            &serde_json::to_string(&block).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        let resp: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(status, 200);
        let announced: Vec<&str> = resp["announced_to"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(announced, vec![peer_addr.as_str()]);
        // The peer received the block over inventory gossip.
        assert_eq!(peer_chain.lock().unwrap().tip().hash, block.hash);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&peer_dir);
    }

    #[test]
    fn mining_template_includes_mempool_txs() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner); // miner holds 100
        let recipient = Wallet::generate().address();
        let mut tx = Tx::new_unsigned(miner.address(), recipient, 5 * STARDUST_PER_VLTR, 10, 0);
        tx.sign(&miner);
        pool.lock()
            .unwrap()
            .add_tx(tx.clone(), &chain.lock().unwrap())
            .unwrap();

        let (status, t) = get("/mining/template", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        let txs = t["txs"].as_array().unwrap();
        assert_eq!(txs.len(), 2, "coinbase + the pending tx");
        assert_eq!(t["fees"], 10);
        assert_eq!(txs[0]["amount"], block_reward_stardust(2) + 10);
        let included: Tx = serde_json::from_value(txs[1].clone()).unwrap();
        assert_eq!(included.id(), tx.id());

        // The template mines into an acceptable block that confirms the tx.
        let block = mine_from_template(&t);
        let (status, _) = route(
            "POST",
            "/mining/submit",
            &serde_json::to_string(&block).unwrap(),
            &chain,
            &pool,
            &book,
            &miner,
        );
        assert_eq!(status, 200);
        assert_eq!(chain.lock().unwrap().height(), 2);
        assert_eq!(
            pool.lock().unwrap().pending_count(),
            0,
            "confirmed tx removed"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peers_endpoint_lists_known_peers() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        let (status, empty) = get("/peers", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(empty["count"], 0);

        book.lock().unwrap().add("127.0.0.1:9333").unwrap();
        book.lock().unwrap().add("127.0.0.1:9444").unwrap();
        // Ban the second peer so its status carries a score + banned_until.
        book.lock().unwrap().ban("127.0.0.1:9444");

        let (status, peers) = get("/peers", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        assert_eq!(peers["count"], 2);
        let list = peers["peers"].as_array().unwrap();

        let ok_peer = list
            .iter()
            .find(|p| p["address"] == "127.0.0.1:9333")
            .unwrap();
        assert_eq!(ok_peer["score"], 0);
        assert_eq!(ok_peer["banned"], false);
        assert!(ok_peer["banned_until"].is_null());

        let banned = list
            .iter()
            .find(|p| p["address"] == "127.0.0.1:9444")
            .unwrap();
        assert_eq!(banned["banned"], true);
        assert!(banned["score"].as_u64().unwrap() >= 100);
        assert!(banned["banned_until"].is_number());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_paths_and_methods() {
        let miner = Wallet::generate();
        let (chain, pool, book, dir) = node_state(&miner);

        let (status, _) = route("GET", "/nope", "", &chain, &pool, &book, &miner);
        assert_eq!(status, 404);
        let (status, _) = route("POST", "/health", "", &chain, &pool, &book, &miner);
        assert_eq!(status, 404);
        let (status, _) = route("DELETE", "/tip", "", &chain, &pool, &book, &miner);
        assert_eq!(status, 405);
        // Query strings are ignored.
        let (status, _) = route("GET", "/health?verbose=1", "", &chain, &pool, &book, &miner);
        assert_eq!(status, 200);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
