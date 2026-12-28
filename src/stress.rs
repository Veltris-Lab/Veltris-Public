//! stress: a devnet load-testing tool.
//!
//! Drives a running Veltris devnet node under transaction load: it generates a
//! pool of throwaway wallets, funds them from the node's (miner) wallet over
//! `POST /wallet/send`, waits for the funding to confirm, then fires many
//! signed transfers between the wallets over `POST /tx` across several threads.
//! Finally it reports throughput and the resulting chain/mempool state.
//!
//!   stress [--rpc <host:port>] [--wallet-count <n>] [--tx-count <n>]
//!          [--amount <vltr>] [--fee <vltr>] [--concurrency <n>]
//!
//! Defaults: rpc 127.0.0.1:8645, 10 wallets, 100 txs, amount 0.01, fee
//! 0.000001, concurrency 4. Wallets are stored in ./stress and reused across
//! runs. The tool only reads/writes over RPC; it never touches chain files.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use veltris::types::{Tx, format_vltr, parse_vltr};
use veltris::wallet::Wallet;
use veltris::{COIN_NAME, TICKER};

const DEFAULT_RPC: &str = "127.0.0.1:8645";
const DEFAULT_WALLET_COUNT: usize = 10;
const DEFAULT_TX_COUNT: usize = 100;
const DEFAULT_AMOUNT_VLTR: &str = "0.01";
const DEFAULT_FEE_VLTR: &str = "0.000001";
const DEFAULT_CONCURRENCY: usize = 4;

/// Poll interval and total budget while waiting for funding to confirm.
const FUND_POLL_INTERVAL: Duration = Duration::from_secs(2);
const FUND_TIMEOUT: Duration = Duration::from_secs(90);

/// Resolved stress settings.
#[derive(Debug, Clone)]
struct StressArgs {
    rpc: String,
    wallet_count: usize,
    tx_count: usize,
    amount_vltr: String,
    fee_vltr: String,
    concurrency: usize,
}

fn parse_flags(args: &[String]) -> Result<StressArgs, String> {
    let mut parsed = StressArgs {
        rpc: DEFAULT_RPC.to_string(),
        wallet_count: DEFAULT_WALLET_COUNT,
        tx_count: DEFAULT_TX_COUNT,
        amount_vltr: DEFAULT_AMOUNT_VLTR.to_string(),
        fee_vltr: DEFAULT_FEE_VLTR.to_string(),
        concurrency: DEFAULT_CONCURRENCY,
    };
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--rpc" => parsed.rpc = value.clone(),
            "--wallet-count" => {
                parsed.wallet_count = value
                    .parse()
                    .map_err(|_| format!("bad wallet count: {value}"))?;
                if parsed.wallet_count == 0 {
                    return Err("wallet-count must be at least 1".to_string());
                }
            }
            "--tx-count" => {
                parsed.tx_count = value
                    .parse()
                    .map_err(|_| format!("bad tx count: {value}"))?;
            }
            "--amount" => {
                parse_vltr(value).ok_or_else(|| format!("bad amount (VLTR): {value}"))?;
                parsed.amount_vltr = value.clone();
            }
            "--fee" => {
                parse_vltr(value).ok_or_else(|| format!("bad fee (VLTR): {value}"))?;
                parsed.fee_vltr = value.clone();
            }
            "--concurrency" => {
                parsed.concurrency = value
                    .parse()
                    .map_err(|_| format!("bad concurrency: {value}"))?;
                if parsed.concurrency == 0 {
                    return Err("concurrency must be at least 1".to_string());
                }
            }
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    Ok(parsed)
}

// ---- wallet generation ----

/// Load (or create and persist) `count` wallets in `dir`, named
/// `wallet1.json`..`walletN.json`. Existing wallets are reused so repeated
/// runs keep the same funded addresses.
fn generate_wallets(dir: &Path, count: usize) -> Result<Vec<Wallet>, String> {
    std::fs::create_dir_all(dir)
        .map_err(|err| format!("failed to create {}: {err}", dir.display()))?;
    let mut wallets = Vec::with_capacity(count);
    for i in 0..count {
        let path = dir.join(format!("wallet{}.json", i + 1));
        let wallet = if path.exists() {
            Wallet::load_from_file(&path)
                .map_err(|err| format!("failed to load {}: {err}", path.display()))?
        } else {
            let wallet = Wallet::generate();
            wallet
                .save_to_file(&path)
                .map_err(|err| format!("failed to write {}: {err}", path.display()))?;
            wallet
        };
        wallets.push(wallet);
    }
    Ok(wallets)
}

// ---- work distribution / funding math (pure, testable) ----

/// The maximum number of transactions any one wallet is asked to send.
fn txs_per_wallet(tx_count: usize, wallet_count: usize) -> usize {
    tx_count.div_ceil(wallet_count.max(1))
}

/// Stardust to fund each wallet with: enough for the transactions it will send
/// (amount + fee each), plus a small buffer so it never runs dry mid-run.
fn funding_per_wallet_stardust(
    amount_sd: u64,
    fee_sd: u64,
    tx_count: usize,
    wallet_count: usize,
) -> u64 {
    let per_tx = amount_sd.saturating_add(fee_sd);
    let sends = txs_per_wallet(tx_count, wallet_count) as u64 + 2;
    per_tx.saturating_mul(sends).max(per_tx)
}

/// How many of `total` items thread `index` of `threads` handles (an even
/// split, with the remainder spread over the first threads).
fn shard(total: usize, index: usize, threads: usize) -> usize {
    if threads == 0 {
        return 0;
    }
    total / threads + usize::from(index < total % threads)
}

// ---- RPC client (mirrors the faucet/miner/pool client) ----

/// The outcome of submitting one transaction.
enum TxResult {
    Accepted,
    Rejected(String),
    RpcError(String),
}

fn rpc_get(rpc: &str, path: &str) -> Result<Value, String> {
    let (status, body) = http_call(rpc, "GET", path, None)?;
    if status != 200 {
        return Err(format!("GET {path} returned status {status}"));
    }
    serde_json::from_str(&body).map_err(|err| format!("bad JSON from {path}: {err}"))
}

/// Send `amount_vltr` from the node's wallet to `to` via `POST /wallet/send`.
/// Returns the funding transaction id.
fn fund_wallet(rpc: &str, to: &str, amount_vltr: &str, fee_vltr: &str) -> Result<String, String> {
    let body = json!({
        "to": to,
        "amount_vltr": amount_vltr,
        "fee_vltr": fee_vltr,
        "relay": false,
    })
    .to_string();
    let (status, response) = http_call(rpc, "POST", "/wallet/send", Some(&body))?;
    let value: Value =
        serde_json::from_str(&response).map_err(|err| format!("bad send response: {err}"))?;
    if status == 200 && value["accepted"] == true {
        value["txid"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| "send response missing txid".to_string())
    } else {
        Err(value["error"].as_str().unwrap_or("send failed").to_string())
    }
}

/// Submit a signed transaction via `POST /tx`.
fn submit_tx(rpc: &str, tx: &Tx) -> TxResult {
    let body = match serde_json::to_string(tx) {
        Ok(body) => body,
        Err(err) => return TxResult::RpcError(err.to_string()),
    };
    match http_call(rpc, "POST", "/tx", Some(&body)) {
        Ok((200, response)) => {
            let value: Value = serde_json::from_str(&response).unwrap_or(Value::Null);
            if value["accepted"] == true {
                TxResult::Accepted
            } else {
                TxResult::Rejected(value["error"].as_str().unwrap_or("rejected").to_string())
            }
        }
        Ok((_, response)) => {
            let value: Value = serde_json::from_str(&response).unwrap_or(Value::Null);
            TxResult::Rejected(value["error"].as_str().unwrap_or("rejected").to_string())
        }
        Err(err) => TxResult::RpcError(err),
    }
}

/// An address's balance/nonce view from `GET /balance`.
#[derive(Debug, Clone, Copy)]
struct BalanceInfo {
    /// Confirmed on-chain balance (Stardust).
    confirmed: u64,
    /// Stardust still spendable now (confirmed minus already-pending spends).
    spendable: u64,
    /// Pending-inclusive next nonce (the nonce the next tx must use).
    next_nonce: u64,
}

fn get_balance(rpc: &str, address: &str) -> Result<BalanceInfo, String> {
    let value = rpc_get(rpc, &format!("/balance/{address}"))?;
    let confirmed = value["confirmed_stardust"].as_u64().unwrap_or(0);
    Ok(BalanceInfo {
        confirmed,
        // Fall back to confirmed if the node predates these fields.
        spendable: value["spendable_stardust"].as_u64().unwrap_or(confirmed),
        next_nonce: value["next_nonce"]
            .as_u64()
            .unwrap_or_else(|| value["nonce"].as_u64().unwrap_or(0)),
    })
}

/// A snapshot from `GET /stats`.
struct Stats {
    height: u64,
    mempool_count: u64,
    /// The node's (miner) wallet address - what funding is sent from.
    node_address: String,
}

fn get_stats(rpc: &str) -> Result<Stats, String> {
    let value = rpc_get(rpc, "/stats")?;
    Ok(Stats {
        height: value["height"].as_u64().unwrap_or(0),
        mempool_count: value["mempool_count"].as_u64().unwrap_or(0),
        node_address: value["node_address"].as_str().unwrap_or("").to_string(),
    })
}

// ---- funding preflight (pure math + testable orchestration) ----

/// The cost of funding the wallet pool, all in Stardust.
struct FundingPlan {
    per_wallet_sd: u64,
    fee_sd: u64,
    wallet_count: usize,
    /// Total amount sent to the wallets (`per_wallet * count`).
    total_amount_sd: u64,
    /// Total fees the miner wallet pays (`fee * count`, one funding tx each).
    total_fee_sd: u64,
    /// Amount + fees: what the miner wallet must hold to fund everyone.
    total_required_sd: u64,
}

fn funding_plan(per_wallet_sd: u64, fee_sd: u64, wallet_count: usize) -> FundingPlan {
    let n = wallet_count as u64;
    let total_amount_sd = per_wallet_sd.saturating_mul(n);
    let total_fee_sd = fee_sd.saturating_mul(n);
    FundingPlan {
        per_wallet_sd,
        fee_sd,
        wallet_count,
        total_amount_sd,
        total_fee_sd,
        total_required_sd: total_amount_sd.saturating_add(total_fee_sd),
    }
}

/// Whether the miner wallet's confirmed balance can cover the whole plan.
fn funding_possible(plan: &FundingPlan, miner_confirmed_sd: u64) -> bool {
    miner_confirmed_sd >= plan.total_required_sd
}

/// A wallet's state at scheduling time - the authoritative, pending-inclusive
/// figures from the node, so scheduling is correct even if prior transactions
/// are still pending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WalletState {
    /// Stardust still spendable now (confirmed minus already-pending spends).
    spendable: u64,
    /// Pending-inclusive next nonce (the nonce its next tx must use).
    nonce: u64,
}

/// A deterministic send plan for one wallet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SenderPlan {
    wallet_index: usize,
    /// How many transactions this wallet will send.
    tx_count: usize,
    /// The nonce its first transaction uses.
    start_nonce: u64,
}

/// Build a deterministic schedule: spread `tx_count` sends evenly across
/// wallets, but never schedule a wallet to send more than its spendable
/// balance can afford (each send costs `per_tx_cost` = amount + fee). Because
/// the total planned outgoing for every wallet is bounded by its spendable
/// balance, and its start nonce is the node's pending-inclusive next nonce, no
/// sender can be underfunded or out-of-sequence at submit time - even if a
/// block confirms some of its sends mid-run - so acceptance is deterministic.
fn plan_sends(tx_count: usize, per_tx_cost: u64, states: &[WalletState]) -> Vec<SenderPlan> {
    let wallet_count = states.len();
    states
        .iter()
        .enumerate()
        .map(|(i, state)| {
            let even_share = shard(tx_count, i, wallet_count);
            let affordable = if per_tx_cost == 0 {
                even_share
            } else {
                (state.spendable / per_tx_cost) as usize
            };
            SenderPlan {
                wallet_index: i,
                tx_count: even_share.min(affordable),
                start_nonce: state.nonce,
            }
        })
        .collect()
}

/// Fund every wallet concurrently (across `concurrency` threads). The node
/// serializes `/wallet/send` and sequences its own nonce under lock, so
/// concurrent funding is safe. Returns how many funding txs were accepted.
fn fund_all(
    rpc: &str,
    wallets: &[Wallet],
    amount_vltr: &str,
    fee_vltr: &str,
    concurrency: usize,
) -> usize {
    let threads = concurrency.min(wallets.len()).max(1);
    let accepted = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for t in 0..threads {
            let accepted = &accepted;
            scope.spawn(move || {
                let mut i = t;
                while i < wallets.len() {
                    match fund_wallet(rpc, &wallets[i].address(), amount_vltr, fee_vltr) {
                        Ok(_) => {
                            accepted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        Err(err) => println!("  funding {} failed: {err}", wallets[i].address()),
                    }
                    i += threads;
                }
            });
        }
    });
    accepted.load(std::sync::atomic::Ordering::Relaxed)
}

/// Preflight, fund, and *verify* the wallet pool. Returns each wallet's
/// confirmed nonce on success, or a clear abort message if funding is not
/// possible or does not confirm - so the caller never runs the transaction
/// load against unfunded wallets.
fn ensure_funded(
    rpc: &str,
    wallets: &[Wallet],
    plan: &FundingPlan,
    fund_timeout: Duration,
    concurrency: usize,
) -> Result<Vec<WalletState>, String> {
    let stats = get_stats(rpc)?;
    if stats.node_address.is_empty() {
        return Err("node did not report its wallet address (/stats)".to_string());
    }
    let miner_confirmed = get_balance(rpc, &stats.node_address)?.confirmed;
    let per_wallet_vltr = format_vltr(plan.per_wallet_sd);
    let fee_vltr = format_vltr(plan.fee_sd);
    let possible = funding_possible(plan, miner_confirmed);

    println!("preflight:");
    println!("  miner wallet:     {}", stats.node_address);
    println!(
        "  miner balance:    {} {TICKER}",
        format_vltr(miner_confirmed)
    );
    println!(
        "  fund {} wallet(s): {} {TICKER} ({per_wallet_vltr} each)",
        plan.wallet_count,
        format_vltr(plan.total_amount_sd)
    );
    println!(
        "  funding fees:     {} {TICKER}",
        format_vltr(plan.total_fee_sd)
    );
    println!(
        "  total required:   {} {TICKER}",
        format_vltr(plan.total_required_sd)
    );
    println!(
        "  funding possible: {}",
        if possible { "yes" } else { "NO" }
    );

    if !possible {
        return Err(format!(
            "miner wallet balance {} {TICKER} is below the {} {TICKER} needed to fund {} wallet(s). \
             Let the miner produce more blocks, or lower --wallet-count / --tx-count.",
            format_vltr(miner_confirmed),
            format_vltr(plan.total_required_sd),
            plan.wallet_count,
        ));
    }

    println!(
        "funding {} wallet(s) with {per_wallet_vltr} {TICKER} each...",
        wallets.len()
    );
    let submitted = fund_all(rpc, wallets, &per_wallet_vltr, &fee_vltr, concurrency);
    println!("submitted {submitted} funding tx(s); waiting for confirmation...");

    // Verify: every wallet must reach the required confirmed balance.
    let funded = wait_for_funding(rpc, wallets, plan.per_wallet_sd, fund_timeout);
    if funded < wallets.len() {
        return Err(format!(
            "only {}/{} wallets reached the required confirmed balance ({per_wallet_vltr} {TICKER} each) \
             within {}s - is the node mining? Let the miner produce more blocks, or lower \
             --wallet-count / --tx-count.",
            funded,
            wallets.len(),
            fund_timeout.as_secs(),
        ));
    }
    println!("{funded}/{} wallets funded", wallets.len());

    // Snapshot each wallet's spendable balance + pending-inclusive next nonce
    // for deterministic scheduling (handles reused wallets and any residual
    // pending txs).
    Ok(wallets
        .iter()
        .map(|w| {
            get_balance(rpc, &w.address())
                .map(|b| WalletState {
                    spendable: b.spendable,
                    nonce: b.next_nonce,
                })
                .unwrap_or(WalletState {
                    spendable: 0,
                    nonce: 0,
                })
        })
        .collect())
}

// ---- load generation ----

/// Per-thread tallies, summed into the final [`Report`].
#[derive(Default, Clone)]
struct Partial {
    submitted: u64,
    accepted: u64,
    rejected: u64,
    rpc_errors: u64,
    /// One example rejection / RPC-error message, for the report.
    sample_rejection: Option<String>,
    sample_rpc_error: Option<String>,
}

/// The full stress result.
struct Report {
    submitted: u64,
    accepted: u64,
    rejected: u64,
    rpc_errors: u64,
    sample_rejection: Option<String>,
    sample_rpc_error: Option<String>,
    elapsed: Duration,
    final_mempool: Option<u64>,
    final_height: Option<u64>,
}

impl Report {
    fn tx_per_sec(&self) -> f64 {
        let secs = self.elapsed.as_secs_f64();
        if secs > 0.0 {
            self.submitted as f64 / secs
        } else {
            self.submitted as f64
        }
    }
}

/// Fire the scheduled transfers. Each wallet has a fixed [`SenderPlan`] whose
/// `tx_count` is bounded by its confirmed balance, and each wallet is owned by
/// exactly one thread (so its nonce sequence is never raced). Threads run
/// concurrently. Returns the tallies plus a final chain/mempool snapshot.
fn run_load(
    rpc: &str,
    wallets: Vec<Wallet>,
    plans: Vec<SenderPlan>,
    amount_sd: u64,
    fee_sd: u64,
    concurrency: usize,
) -> Report {
    let wallet_count = wallets.len();
    let threads = concurrency.min(wallet_count).max(1);
    let per_tx_cost = amount_sd.saturating_add(fee_sd);
    let addresses: Vec<String> = wallets.iter().map(Wallet::address).collect();

    // Partition (wallet, plan) across threads by wallet index: one thread owns
    // a wallet and sends all of its planned transactions in nonce order.
    let mut buckets: Vec<Vec<(Wallet, SenderPlan)>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, (wallet, plan)) in wallets.into_iter().zip(plans).enumerate() {
        buckets[i % threads].push((wallet, plan));
    }

    let start = Instant::now();
    let partials: Vec<Partial> = std::thread::scope(|scope| {
        let handles: Vec<_> = buckets
            .into_iter()
            .map(|bucket| {
                let addresses = &addresses;
                scope.spawn(move || {
                    let mut partial = Partial::default();
                    for (wallet, plan) in &bucket {
                        // Recipient: the next wallet round the ring.
                        let recipient = addresses[(plan.wallet_index + 1) % wallet_count].clone();
                        // Verify the sender's authoritative state right before
                        // sending: the pending-inclusive next nonce (never
                        // out-of-sequence) and current spendable balance (never
                        // overspent), regardless of any drift since scheduling.
                        let (mut nonce, count) = match get_balance(rpc, &wallet.address()) {
                            Ok(b) => {
                                let affordable = if per_tx_cost == 0 {
                                    plan.tx_count
                                } else {
                                    (b.spendable / per_tx_cost) as usize
                                };
                                (b.next_nonce, plan.tx_count.min(affordable))
                            }
                            Err(reason) => {
                                partial.submitted += plan.tx_count as u64;
                                partial.rpc_errors += plan.tx_count as u64;
                                partial.sample_rpc_error.get_or_insert(reason);
                                continue;
                            }
                        };
                        for _ in 0..count {
                            let mut tx = Tx::new_unsigned(
                                wallet.address(),
                                recipient.clone(),
                                amount_sd,
                                fee_sd,
                                nonce,
                            );
                            tx.sign(wallet);
                            partial.submitted += 1;
                            match submit_tx(rpc, &tx) {
                                // Advance the nonce only on acceptance so the
                                // sender's sequence stays gap-free.
                                TxResult::Accepted => {
                                    partial.accepted += 1;
                                    nonce += 1;
                                }
                                TxResult::Rejected(reason) => {
                                    partial.rejected += 1;
                                    partial.sample_rejection.get_or_insert(reason);
                                }
                                TxResult::RpcError(reason) => {
                                    partial.rpc_errors += 1;
                                    partial.sample_rpc_error.get_or_insert(reason);
                                }
                            }
                        }
                    }
                    partial
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let elapsed = start.elapsed();

    let mut report = Report {
        submitted: 0,
        accepted: 0,
        rejected: 0,
        rpc_errors: 0,
        sample_rejection: None,
        sample_rpc_error: None,
        elapsed,
        final_mempool: None,
        final_height: None,
    };
    for p in partials {
        report.submitted += p.submitted;
        report.accepted += p.accepted;
        report.rejected += p.rejected;
        report.rpc_errors += p.rpc_errors;
        if report.sample_rejection.is_none() {
            report.sample_rejection = p.sample_rejection;
        }
        if report.sample_rpc_error.is_none() {
            report.sample_rpc_error = p.sample_rpc_error;
        }
    }
    if let Ok(stats) = get_stats(rpc) {
        report.final_mempool = Some(stats.mempool_count);
        report.final_height = Some(stats.height);
    }
    report
}

/// Poll until every wallet's confirmed balance reaches `target_sd`, or the
/// timeout elapses. Returns how many wallets are funded.
fn wait_for_funding(rpc: &str, wallets: &[Wallet], target_sd: u64, timeout: Duration) -> usize {
    let deadline = Instant::now() + timeout;
    loop {
        let funded = wallets
            .iter()
            .filter(|w| matches!(get_balance(rpc, &w.address()), Ok(b) if b.confirmed >= target_sd))
            .count();
        if funded == wallets.len() || Instant::now() >= deadline {
            return funded;
        }
        std::thread::sleep(FUND_POLL_INTERVAL);
    }
}

/// Wait until the node's mempool drains (or the timeout elapses), so any
/// transactions still pending from a previous run confirm before this run
/// schedules. That makes every wallet's confirmed balance and nonce
/// authoritative - the basis for deterministic, fully-accepted scheduling.
/// Returns the final mempool count.
fn wait_for_mempool_drain(rpc: &str, timeout: Duration) -> u64 {
    let deadline = Instant::now() + timeout;
    loop {
        let count = get_stats(rpc).map(|s| s.mempool_count).unwrap_or(0);
        if count == 0 || Instant::now() >= deadline {
            return count;
        }
        std::thread::sleep(FUND_POLL_INTERVAL);
    }
}

fn print_report(report: &Report) {
    let opt = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_else(|| "?".to_string());
    println!();
    println!("=== {COIN_NAME} ({TICKER}) devnet stress report ===");
    println!("  duration:        {:.2} s", report.elapsed.as_secs_f64());
    println!("  submitted txs:   {}", report.submitted);
    println!("  accepted txs:    {}", report.accepted);
    println!("  rejected txs:    {}", report.rejected);
    if let Some(reason) = &report.sample_rejection {
        println!("    e.g. rejected: {reason}");
    }
    println!("  RPC errors:      {}", report.rpc_errors);
    if let Some(reason) = &report.sample_rpc_error {
        println!("    e.g. error:    {reason}");
    }
    println!("  throughput:      {:.2} tx/sec", report.tx_per_sec());
    println!("  final mempool:   {}", opt(report.final_mempool));
    println!("  final height:    {}", opt(report.final_height));
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_flags(&args).map_err(|err| {
        format!(
            "{err}\nusage: stress [--rpc <host:port>] [--wallet-count <n>] [--tx-count <n>] \
             [--amount <vltr>] [--fee <vltr>] [--concurrency <n>]"
        )
    })?;

    let amount_sd = parse_vltr(&args.amount_vltr).expect("amount validated at parse time");
    let fee_sd = parse_vltr(&args.fee_vltr).expect("fee validated at parse time");
    let per_wallet_sd =
        funding_per_wallet_stardust(amount_sd, fee_sd, args.tx_count, args.wallet_count);
    let plan = funding_plan(per_wallet_sd, fee_sd, args.wallet_count);

    println!("{COIN_NAME} ({TICKER}) devnet stress tester");
    println!("rpc:         http://{}", args.rpc);
    println!("wallets:     {}", args.wallet_count);
    println!("txs:         {}", args.tx_count);
    println!(
        "amount/fee:  {} / {} {TICKER}",
        args.amount_vltr, args.fee_vltr
    );
    println!("concurrency: {}", args.concurrency);

    // Confirm the node is reachable before doing anything.
    let stats = get_stats(&args.rpc)
        .map_err(|err| format!("cannot reach node RPC at {}: {err}", args.rpc))?;
    println!(
        "node height: {} (mempool {})",
        stats.height, stats.mempool_count
    );

    let dir = PathBuf::from("stress");
    let wallets = generate_wallets(&dir, args.wallet_count)?;
    println!("wallets ready in {}/", dir.display());

    // Let any transactions still pending from a previous run confirm, so the
    // wallets' confirmed state is authoritative before we schedule.
    let pending = wait_for_mempool_drain(&args.rpc, FUND_TIMEOUT);
    if pending > 0 {
        println!("note: {pending} tx(s) still pending after settle timeout; proceeding anyway");
    }

    // Preflight + fund + VERIFY. Aborts (nonzero exit) unless every wallet is
    // actually funded, so the load never runs against unfunded wallets.
    let states = ensure_funded(&args.rpc, &wallets, &plan, FUND_TIMEOUT, args.concurrency)?;

    // Deterministic schedule: every wallet's planned sends are capped by its
    // confirmed balance, so no sender can be underfunded at submit time.
    let per_tx_cost = amount_sd.saturating_add(fee_sd);
    let plans = plan_sends(args.tx_count, per_tx_cost, &states);
    let scheduled: usize = plans.iter().map(|p| p.tx_count).sum();
    if scheduled < args.tx_count {
        println!(
            "note: scheduling {scheduled}/{} txs - some wallets' confirmed balance \
             caps their sends (raise --amount headroom or --wallet-count)",
            args.tx_count
        );
    }

    println!("firing {scheduled} transactions...");
    let report = run_load(
        &args.rpc,
        wallets,
        plans,
        amount_sd,
        fee_sd,
        args.concurrency,
    );
    print_report(&report);
    Ok(())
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

/// Minimal HTTP/1.1 call over a plain socket (mirrors the faucet/miner/pool
/// client). `Connection: close` makes the response EOF-terminated.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use veltris::STARDUST_PER_VLTR;
    use veltris::chain::Chain;
    use veltris::mempool::Mempool;
    use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
    use veltris::p2p::PeerBook;
    use veltris::rpc::start_rpc_server;
    use veltris::wallet::Wallet;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_stress_{tag}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A live node RPC with the node's (miner) wallet. Returns (rpc addr,
    /// chain, mempool, node wallet, data dir).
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

    /// Mine `n` blocks to the node wallet so it has coins to fund from.
    fn mine_blocks(chain: &Mutex<Chain>, pool: &Mutex<Mempool>, wallet: &Wallet, n: usize) {
        for _ in 0..n {
            mine_next_block(
                &mut chain.lock().unwrap(),
                &mut pool.lock().unwrap(),
                &wallet.address(),
                DEFAULT_MAX_BLOCK_TXS,
            )
            .unwrap();
        }
    }

    /// Start a background auto-miner (like a running devnet node) that mines
    /// every ~25ms, confirming funding and load transactions as they arrive.
    /// Returns a stop flag and the join handle.
    fn spawn_auto_miner(
        chain: Arc<Mutex<Chain>>,
        pool: Arc<Mutex<Mempool>>,
        wallet: Arc<Wallet>,
    ) -> (Arc<AtomicBool>, JoinHandle<()>) {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = mine_next_block(
                        &mut chain.lock().unwrap(),
                        &mut pool.lock().unwrap(),
                        &wallet.address(),
                        DEFAULT_MAX_BLOCK_TXS,
                    );
                    std::thread::sleep(Duration::from_millis(25));
                }
            })
        };
        (stop, handle)
    }

    /// The full stress flow (fund + schedule + load), mirroring `run()`, for
    /// integration tests. Fixed amount 0.01 / fee 0.000001 VLTR.
    fn run_full_stress(
        rpc: &str,
        wdir: &std::path::Path,
        wallet_count: usize,
        tx_count: usize,
        concurrency: usize,
    ) -> Report {
        let (amount_sd, fee_sd) = (1_000_000u64, 100u64);
        let wallets = generate_wallets(wdir, wallet_count).unwrap();
        let per_wallet = funding_per_wallet_stardust(amount_sd, fee_sd, tx_count, wallet_count);
        let plan = funding_plan(per_wallet, fee_sd, wallet_count);
        // Settle prior-run txs so confirmed state is authoritative (mirrors
        // run()). THE COUNT IS NOT DISCARDED. A wallet's next nonce is settled
        // only once nothing of its own is still pending, so proceeding with a
        // non-empty mempool is the one condition under which an out-of-sequence
        // nonce is expected rather than evidence about acceptance. `run()`
        // prints this figure and says it is proceeding anyway; a test that threw
        // it away could not tell a client-side race from a product defect, and
        // would report the race as a failure to accept.
        let still_pending = wait_for_mempool_drain(rpc, Duration::from_secs(30));
        assert_eq!(
            still_pending, 0,
            "{still_pending} tx(s) were still pending after the 30s settle wait, so the next \
             nonce this run schedules from is not settled; any rejection reported below would \
             be that race and not evidence about acceptance"
        );
        let states =
            ensure_funded(rpc, &wallets, &plan, Duration::from_secs(30), concurrency).unwrap();
        let plans = plan_sends(tx_count, amount_sd + fee_sd, &states);
        run_load(rpc, wallets, plans, amount_sd, fee_sd, concurrency)
    }

    #[test]
    fn parse_flags_defaults_and_overrides() {
        let a = parse_flags(&[]).unwrap();
        assert_eq!(a.rpc, DEFAULT_RPC);
        assert_eq!(a.wallet_count, DEFAULT_WALLET_COUNT);
        assert_eq!(a.tx_count, DEFAULT_TX_COUNT);
        assert_eq!(a.amount_vltr, DEFAULT_AMOUNT_VLTR);
        assert_eq!(a.fee_vltr, DEFAULT_FEE_VLTR);
        assert_eq!(a.concurrency, DEFAULT_CONCURRENCY);

        let a = parse_flags(&[
            "--rpc".into(),
            "127.0.0.1:9999".into(),
            "--wallet-count".into(),
            "5".into(),
            "--tx-count".into(),
            "50".into(),
            "--amount".into(),
            "0.5".into(),
            "--fee".into(),
            "0.001".into(),
            "--concurrency".into(),
            "8".into(),
        ])
        .unwrap();
        assert_eq!(a.rpc, "127.0.0.1:9999");
        assert_eq!(a.wallet_count, 5);
        assert_eq!(a.tx_count, 50);
        assert_eq!(a.amount_vltr, "0.5");
        assert_eq!(a.fee_vltr, "0.001");
        assert_eq!(a.concurrency, 8);

        assert!(parse_flags(&["--wallet-count".into(), "0".into()]).is_err());
        assert!(parse_flags(&["--concurrency".into(), "0".into()]).is_err());
        assert!(parse_flags(&["--amount".into(), "nope".into()]).is_err());
        assert!(parse_flags(&["--bogus".into(), "x".into()]).is_err());
        assert!(parse_flags(&["--rpc".into()]).is_err());
    }

    #[test]
    fn sharding_covers_all_txs_evenly() {
        for (total, threads) in [(100, 4), (10, 3), (7, 8), (0, 4), (5, 1)] {
            let sum: usize = (0..threads).map(|t| shard(total, t, threads)).sum();
            assert_eq!(sum, total, "shards of {total} over {threads} threads");
            // No shard is more than one larger than any other.
            let sizes: Vec<usize> = (0..threads).map(|t| shard(total, t, threads)).collect();
            let (min, max) = (*sizes.iter().min().unwrap(), *sizes.iter().max().unwrap());
            assert!(max - min <= 1, "even split");
        }
    }

    #[test]
    fn funding_covers_a_wallets_transactions() {
        // 100 txs over 10 wallets = 10 sends each; funding must cover them.
        let amount = 1_000_000; // 0.01 VLTR
        let fee = 100; // 0.000001 VLTR
        let per = funding_per_wallet_stardust(amount, fee, 100, 10);
        assert!(per >= (amount + fee) * 10, "covers the 10 sends");
        assert_eq!(txs_per_wallet(100, 10), 10);
        assert_eq!(txs_per_wallet(101, 10), 11, "rounds up");
    }

    #[test]
    fn generate_wallets_creates_then_reuses() {
        let dir = temp_dir("wallets");
        let first = generate_wallets(&dir, 3).unwrap();
        assert_eq!(first.len(), 3);
        assert!(dir.join("wallet1.json").exists());
        // Reload: same addresses (wallets reused, not regenerated).
        let second = generate_wallets(&dir, 3).unwrap();
        for (a, b) in first.iter().zip(&second) {
            assert_eq!(a.address(), b.address());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn funds_and_reads_balance_over_rpc() {
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 2); // node holds 200 VLTR

        let wdir = temp_dir("w");
        let wallets = generate_wallets(&wdir, 1).unwrap();
        let addr = wallets[0].address();

        // Fund 1 VLTR, then mine to confirm.
        let txid = fund_wallet(&rpc, &addr, "1", "0.000001").unwrap();
        assert!(!txid.is_empty());
        mine_blocks(&chain, &pool, &node_wallet, 1);

        let b = get_balance(&rpc, &addr).unwrap();
        assert_eq!(b.confirmed, STARDUST_PER_VLTR, "wallet received 1 VLTR");
        assert_eq!(
            b.spendable, STARDUST_PER_VLTR,
            "nothing pending, all spendable"
        );
        assert_eq!(b.next_nonce, 0, "a receiver's nonce does not advance");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    #[test]
    fn funding_plan_and_feasibility_math() {
        let plan = funding_plan(1_000_000, 100, 3);
        assert_eq!(plan.total_amount_sd, 3_000_000);
        assert_eq!(plan.total_fee_sd, 300);
        assert_eq!(plan.total_required_sd, 3_000_300);
        assert!(funding_possible(&plan, 3_000_300), "exactly enough");
        assert!(funding_possible(&plan, 10_000_000));
        assert!(!funding_possible(&plan, 3_000_299), "one Stardust short");
        assert!(!funding_possible(&plan, 0), "empty miner cannot fund");
    }

    #[test]
    fn ensure_funded_aborts_when_miner_has_no_funds() {
        // Fresh node: the miner wallet has mined nothing, so it holds 0.
        let (rpc, _chain, _pool, _node_wallet, dir) = live_rpc();
        let wdir = temp_dir("w");
        let wallets = generate_wallets(&wdir, 3).unwrap();
        let plan = funding_plan(STARDUST_PER_VLTR, 100, 3);

        let err = ensure_funded(&rpc, &wallets, &plan, Duration::from_secs(1), 2).unwrap_err();
        assert!(err.contains("miner wallet balance"), "got: {err}");
        assert!(
            err.contains("lower --wallet-count"),
            "guidance shown: {err}"
        );
        // Nothing was funded, so the load (which the caller now skips) would
        // never send from these empty wallets.
        for w in &wallets {
            assert_eq!(get_balance(&rpc, &w.address()).unwrap().confirmed, 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    #[test]
    fn ensure_funded_aborts_when_funding_does_not_confirm() {
        // Miner has funds (preflight passes) but nothing mines the funding
        // txs, so they never confirm -> abort before any load runs.
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 3);
        let wdir = temp_dir("w");
        let wallets = generate_wallets(&wdir, 2).unwrap();
        let plan = funding_plan(STARDUST_PER_VLTR, 100, 2);

        let err = ensure_funded(&rpc, &wallets, &plan, Duration::from_secs(1), 2).unwrap_err();
        assert!(
            err.contains("reached the required confirmed balance"),
            "got: {err}"
        );
        // The wallets are still unconfirmed, so the guard correctly refused.
        for w in &wallets {
            assert_eq!(get_balance(&rpc, &w.address()).unwrap().confirmed, 0);
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    #[test]
    fn ensure_funded_succeeds_when_wallets_are_confirmed() {
        // Successful funding proceeds: the wallets hold their confirmed target,
        // so the guard verifies and returns their state (ready to schedule).
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 3);
        let wdir = temp_dir("w");
        let wallets = generate_wallets(&wdir, 2).unwrap();
        let plan = funding_plan(STARDUST_PER_VLTR, 100, 2);
        // Pre-fund to the plan target and confirm, so the guard's verification
        // passes (its own re-funding just adds harmless pending txs).
        for w in &wallets {
            fund_wallet(&rpc, &w.address(), "1", "0.000001").unwrap();
        }
        mine_blocks(&chain, &pool, &node_wallet, 1);

        let states = ensure_funded(&rpc, &wallets, &plan, Duration::from_secs(5), 2).unwrap();
        assert_eq!(states.len(), 2);
        for s in &states {
            assert_eq!(s.nonce, 0, "funded wallets have sent nothing yet");
            assert!(s.spendable >= STARDUST_PER_VLTR, "spendable >= target");
        }

        // Schedule and run: 1 tx per wallet, all accepted.
        let plans = plan_sends(2, 1_000_100, &states);
        let report = run_load(&rpc, wallets, plans, 1_000_000, 100, 2);
        assert_eq!(report.accepted, 2);
        assert_eq!(report.rejected, 0);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    #[test]
    fn load_run_submits_transactions_and_reports() {
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 3); // fund the node

        let wdir = temp_dir("w");
        let wallets = generate_wallets(&wdir, 2).unwrap();
        // Fund both wallets and confirm.
        for w in &wallets {
            fund_wallet(&rpc, &w.address(), "1", "0.000001").unwrap();
        }
        mine_blocks(&chain, &pool, &node_wallet, 1);
        let funded = wait_for_funding(&rpc, &wallets, STARDUST_PER_VLTR, Duration::from_secs(5));
        assert_eq!(funded, 2, "both wallets funded");

        let states: Vec<WalletState> = wallets
            .iter()
            .map(|w| {
                let b = get_balance(&rpc, &w.address()).unwrap();
                WalletState {
                    spendable: b.spendable,
                    nonce: b.next_nonce,
                }
            })
            .collect();

        // 4 transfers (2 per wallet) across 2 threads, well within balance.
        let plans = plan_sends(4, 1_000_100, &states);
        assert_eq!(plans.iter().map(|p| p.tx_count).sum::<usize>(), 4);
        let report = run_load(&rpc, wallets, plans, 1_000_000, 100, 2);
        assert_eq!(report.submitted, 4);
        assert_eq!(report.accepted, 4, "all well-funded, in-order txs accepted");
        assert_eq!(report.rejected, 0);
        assert_eq!(report.rpc_errors, 0);
        assert!(report.tx_per_sec() > 0.0);
        // The four transfers are now pending in the mempool.
        assert_eq!(report.final_mempool, Some(4));
        assert_eq!(report.final_height, Some(4)); // 3 + 1 mined blocks
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    // ---- Phase 44.1: deterministic scheduler regression tests ----

    #[test]
    fn plan_sends_never_over_schedules_and_covers_all_txs() {
        // The exact config that used to reject: 10 wallets, 100 txs, each
        // funded for its even share plus a buffer. Every wallet's planned sends
        // must fit its confirmed balance, and the total must be all 100 txs.
        let per_tx = 1_000_100u64; // amount 0.01 + fee 0.000001
        let per_wallet = funding_per_wallet_stardust(1_000_000, 100, 100, 10);
        let states: Vec<WalletState> = (0..10)
            .map(|_| WalletState {
                spendable: per_wallet,
                nonce: 0,
            })
            .collect();
        let plans = plan_sends(100, per_tx, &states);

        assert_eq!(
            plans.iter().map(|p| p.tx_count).sum::<usize>(),
            100,
            "all txs scheduled"
        );
        for (i, plan) in plans.iter().enumerate() {
            assert_eq!(plan.wallet_index, i);
            let planned_cost = plan.tx_count as u64 * per_tx;
            assert!(
                planned_cost <= states[i].spendable,
                "wallet {i} scheduled {planned_cost} > spendable {}",
                states[i].spendable
            );
            // Even distribution: 10 each.
            assert_eq!(plan.tx_count, 10);
        }
    }

    #[test]
    fn plan_sends_caps_an_underfunded_wallet() {
        let per_tx = 1_000_100u64;
        // Wallet 0 can afford 3 sends; wallet 1 is richly funded.
        let states = vec![
            WalletState {
                spendable: 3 * per_tx,
                nonce: 5,
            },
            WalletState {
                spendable: 100 * per_tx,
                nonce: 0,
            },
        ];
        let plans = plan_sends(20, per_tx, &states);
        // Even share is 10 each, but wallet 0 is capped at 3 (never overspends).
        assert_eq!(plans[0].tx_count, 3, "capped by spendable balance");
        assert_eq!(
            plans[0].start_nonce, 5,
            "uses the pending-inclusive next nonce"
        );
        assert_eq!(plans[1].tx_count, 10);
    }

    #[test]
    fn fund_all_funds_every_wallet_concurrently() {
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 2);
        let wdir = temp_dir("w");
        let wallets = generate_wallets(&wdir, 6).unwrap();

        // Fund 6 wallets across 3 threads; the node serializes and sequences
        // its own nonce, so every concurrent funding tx is accepted.
        let submitted = fund_all(&rpc, &wallets, "1", "0.000001", 3);
        assert_eq!(submitted, 6, "all concurrent funding txs accepted");
        mine_blocks(&chain, &pool, &node_wallet, 1);
        for w in &wallets {
            assert_eq!(
                get_balance(&rpc, &w.address()).unwrap().confirmed,
                STARDUST_PER_VLTR
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    // =====================================================================
    // SX0xx — WHY AN UNACKNOWLEDGED ACCEPTANCE POISONS THE REST OF A WALLET'S
    // SEQUENCE. Deterministic controls for the hosted Windows failure of
    // `repeated_runs_on_reused_wallets_are_fully_accepted` at `220b8b6`.
    //
    // The hosted failure was 85/100 with 13 rejected and 2 RPC errors — and
    // 85 + 13 + 2 = 100 exactly. The rejection sample was the client one nonce
    // BEHIND ("wrong nonce: expected 14, got 13") and the RPC sample was a
    // RESPONSE timeout (os error 10060), not a refused connection.
    //
    // The mechanism is in this file, at the `match submit_tx` above:
    //
    //   * `Accepted`  — `nonce += 1`.
    //   * `Rejected`  — counted, nonce NOT advanced.
    //   * `RpcError`  — counted, nonce NOT advanced.
    //
    // `RpcError` is an UNKNOWN outcome, not a known failure, and treating it as
    // "not accepted" is the whole defect. When the node accepted the
    // transaction and only the reply was lost, the node has consumed the nonce
    // and the client has not. Every later transaction from that wallet then
    // carries a consumed nonce, is correctly refused, and — because `Rejected`
    // does not advance either — the wallet NEVER RECOVERS. One lost reply
    // latches the remainder of that wallet's work.
    //
    // That is why two RPC errors produced thirteen rejections: two wallets
    // latched partway through their ten transactions, and 2 + 13 = 15 is
    // exactly the work those two wallets had left.
    //
    // THESE CONTROLS INJECT NOTHING AND RETRY NOTHING. They establish the two
    // halves of the mechanism from the node's own behaviour, with no timing
    // dependence, so the hosted failure can be read without waiting for it to
    // recur. SX003 shows the resynchronization primitive the client already has
    // and does not use after an unknown outcome.
    //
    // No shipping economic code is involved: `nonce` is prototype-only
    // (`mempool.rs:262`), and `block_body.rs`, the economic transaction format,
    // has no nonce field at all.
    // =====================================================================

    /// SX001 — a consumed nonce is refused, and the refusal names the nonce the
    /// node expects. **This is the link between the two samples in the hosted
    /// failure**: the rejection text can only be produced by a nonce the node
    /// has already consumed, so its presence proves the earlier submission was
    /// accepted however the reply ended up.
    #[test]
    fn sx001_a_consumed_nonce_is_refused_with_the_nonce_the_node_expects() {
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 2);
        let wdir = temp_dir("sx001");
        let wallets = generate_wallets(&wdir, 2).unwrap();
        assert_eq!(fund_all(&rpc, &wallets, "1", "0.000001", 1), 2);
        mine_blocks(&chain, &pool, &node_wallet, 1);

        let sender = &wallets[0];
        let recipient = wallets[1].address();
        let start = get_balance(&rpc, &sender.address()).unwrap().next_nonce;

        let mut tx = Tx::new_unsigned(sender.address(), recipient.clone(), 1_000, 100, start);
        tx.sign(sender);
        assert!(
            matches!(submit_tx(&rpc, &tx), TxResult::Accepted),
            "PRECONDITION: the first send at the node's own next_nonce is accepted"
        );

        // (a) THE IDENTICAL TRANSACTION AGAIN — a retry. The node is idempotent
        //     about this and says so in its own words.
        let mut retry = Tx::new_unsigned(sender.address(), recipient.clone(), 1_000, 100, start);
        retry.sign(sender);
        let retry_reason = match submit_tx(&rpc, &retry) {
            TxResult::Rejected(reason) => reason,
            TxResult::Accepted => panic!(
                "a byte-identical resubmission must not be accepted twice; if it \
                 is, duplicate suppression has gone"
            ),
            TxResult::RpcError(e) => panic!(
                "the retry could not be submitted at all ({e}); on a local \
                 loopback node with no concurrency that is an instrument fault, \
                 not a result"
            ),
        };
        assert_eq!(
            retry_reason, "transaction is already pending",
            "a RETRY of the same transaction is refused as a DUPLICATE"
        );

        // (b) THE NEXT TRANSACTION AT THE STALE NONCE — not a retry. This is
        //     what a client does when it did not advance, and it is a different
        //     refusal.
        let mut next_at_stale = Tx::new_unsigned(sender.address(), recipient, 2_000, 100, start);
        next_at_stale.sign(sender);
        let stale_reason = match submit_tx(&rpc, &next_at_stale) {
            TxResult::Rejected(reason) => reason,
            TxResult::Accepted => panic!(
                "a consumed nonce must be REFUSED. If this is accepted the node \
                 has stopped sequencing nonces and the hosted diagnosis is void"
            ),
            TxResult::RpcError(e) => panic!("instrument fault, not a result ({e})"),
        };
        assert_eq!(
            stale_reason,
            format!("wrong nonce: expected {}, got {}", start + 1, start),
            "a DIFFERENT transaction at a consumed nonce is refused NAMING the \
             nonce the node expects"
        );

        // (c) THE DISTINCTION THAT READS THE HOSTED FAILURE. The two refusals
        //     are different texts, so the sample tells you which happened.
        assert_ne!(
            retry_reason, stale_reason,
            "a retry and a stale-nonce send must be DISTINGUISHABLE from their \
             refusal text alone"
        );
        // The hosted Windows failure's sample was the stale-nonce text, not the
        // duplicate text. **So the client was not retrying an unknown-outcome
        // request — it was sending its NEXT planned transaction while holding a
        // nonce the node had already consumed.** That rules duplicate-retry
        // behaviour out as the cause, from the evidence rather than by
        // inspection, and it is why the wrong-nonce sample must not be read as
        // an independent nonce defect: it can only arise after an ACCEPTANCE.

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    /// SX002 — THE LATCH. A client that advances only on acceptance cannot
    /// recover: every subsequent send at the stale nonce is refused, for as
    /// long as it keeps sending.
    #[test]
    fn sx002_a_stale_nonce_fails_every_later_send_not_just_the_next_one() {
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 2);
        let wdir = temp_dir("sx002");
        let wallets = generate_wallets(&wdir, 2).unwrap();
        assert_eq!(fund_all(&rpc, &wallets, "1", "0.000001", 1), 2);
        mine_blocks(&chain, &pool, &node_wallet, 1);

        let sender = &wallets[0];
        let recipient = wallets[1].address();
        let start = get_balance(&rpc, &sender.address()).unwrap().next_nonce;

        let mut first = Tx::new_unsigned(sender.address(), recipient.clone(), 1_000, 100, start);
        first.sign(sender);
        assert!(matches!(submit_tx(&rpc, &first), TxResult::Accepted));

        // Three more sends at the nonce the client would still be holding. Each
        // is a DIFFERENT transaction — a later item of the wallet's plan — not a
        // retry of the first. Nothing here resends an unknown-outcome request.
        for attempt in 0..3 {
            let mut later = Tx::new_unsigned(
                sender.address(),
                recipient.clone(),
                1_000 + attempt, // a distinct transaction each time
                100,
                start,
            );
            later.sign(sender);
            assert!(
                matches!(submit_tx(&rpc, &later), TxResult::Rejected(_)),
                "send {attempt} at the stale nonce must be refused. THE LATCH: \
                 the defect is not that one transaction is lost, it is that the \
                 wallet never recovers — which is why 2 unacknowledged \
                 acceptances produced 13 rejections rather than 2"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    /// SX003 — the recovery the client already has and does not use.
    /// `next_nonce` is pending-inclusive (`chain.account_nonce(address) +
    /// pending_sent(address)`), so re-reading it after an unknown outcome
    /// returns a nonce that accounts for the accepted-but-unacknowledged
    /// transaction. The client reads it ONCE per wallet, before its send loop,
    /// and never again.
    #[test]
    fn sx003_rereading_next_nonce_accounts_for_a_pending_unacknowledged_send() {
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 2);
        let wdir = temp_dir("sx003");
        let wallets = generate_wallets(&wdir, 2).unwrap();
        assert_eq!(fund_all(&rpc, &wallets, "1", "0.000001", 1), 2);
        mine_blocks(&chain, &pool, &node_wallet, 1);

        let sender = &wallets[0];
        let recipient = wallets[1].address();
        let before = get_balance(&rpc, &sender.address()).unwrap().next_nonce;

        let mut tx = Tx::new_unsigned(sender.address(), recipient.clone(), 1_000, 100, before);
        tx.sign(sender);
        assert!(matches!(submit_tx(&rpc, &tx), TxResult::Accepted));

        // The transaction is accepted and still UNCONFIRMED — no block mined.
        // This is the state a client is in when the reply is lost.
        let after = get_balance(&rpc, &sender.address()).unwrap().next_nonce;
        assert_eq!(
            after,
            before + 1,
            "next_nonce is PENDING-INCLUSIVE, so it already accounts for an \
             accepted transaction that no block has confirmed. A client that \
             re-read it after an unreadable outcome would resynchronize without \
             resending anything and without needing to know whether the \
             transaction was accepted — which is the property that makes a \
             correction possible WITHOUT blindly retrying an unknown request"
        );

        // And a send at the re-read nonce is accepted, so the recovered value is
        // usable and not merely different.
        let mut next = Tx::new_unsigned(sender.address(), recipient, 1_000, 100, after);
        next.sign(sender);
        assert!(
            matches!(submit_tx(&rpc, &next), TxResult::Accepted),
            "CONTROL: the re-read nonce is the one the node wants, so recovery is \
             a read, not a guess"
        );

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }

    #[test]
    fn repeated_runs_on_reused_wallets_are_fully_accepted() {
        // End-to-end regression for the 2/100 rejections: with a live
        // auto-miner confirming blocks mid-run, the exact failing config
        // (10 wallets, 100 txs, concurrency 4) must reach 100/100 - twice, on
        // the SAME reused wallet directory (concurrent funding + sending).
        let (rpc, chain, pool, node_wallet, dir) = live_rpc();
        mine_blocks(&chain, &pool, &node_wallet, 4); // seed the miner wallet
        let (stop, miner) = spawn_auto_miner(
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&node_wallet),
        );

        let wdir = temp_dir("reuse");
        for run in 0..2 {
            let report = run_full_stress(&rpc, &wdir, 10, 100, 4);
            assert_eq!(report.submitted, 100, "run {run}: submitted");
            assert_eq!(
                report.accepted,
                100,
                "run {run}: 100/100 accepted ({} rejected, {} RPC error(s); rejection sample: \
                 {:?}; RPC sample: {:?}). An RPC error that the node had in fact accepted \
                 leaves the client on the same nonce, so it resends it and the node answers \
                 with the nonce it expected -- read the two counts together before reading the \
                 sample as a nonce defect",
                report.rejected,
                report.rpc_errors,
                report.sample_rejection,
                report.sample_rpc_error
            );
            assert_eq!(report.rejected, 0, "run {run}: zero rejected");
            assert_eq!(report.rpc_errors, 0, "run {run}: zero RPC errors");

            // Drain barrier: let the auto-miner confirm this run's txs before the
            // next run reuses the same wallets, so the next run reads a settled
            // nonce. Without this, the next run can start while prior txs are
            // still pending and hit a purely client-side nonce race (the node's
            // rejection of an out-of-sequence nonce is correct behaviour).
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            while pool.lock().unwrap().pending_count() > 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            // AND THE BARRIER SAYS SO WHEN IT GAVE UP. It used to fall through
            // on its deadline exactly as if it had drained, which let the next
            // run schedule from an unsettled nonce -- the one condition this
            // barrier exists to prevent -- and then reported the resulting
            // client-side race as a failure to accept transactions.
            let left = pool.lock().unwrap().pending_count();
            assert_eq!(
                left, 0,
                "run {run}: the drain barrier gave up with {left} tx(s) still pending after \
                 30s, so the next run would have scheduled from an unsettled nonce; this is \
                 the barrier's own prerequisite failing, not a result about acceptance"
            );
        }

        stop.store(true, Ordering::Relaxed);
        miner.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&wdir);
    }
}
