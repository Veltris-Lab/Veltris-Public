//! faucet: hand out test VLTR from a funding node's wallet.
//!
//! Two modes:
//!
//!   * one-shot (default): fund the two devnet wallets once and wait for
//!     confirmation. Used by the local devnet and net-sim.
//!
//!       faucet [--amount <vltr>] [--fee <vltr>] [--miner-rpc <host:port>]
//!              [--wallet2 <path>] [--wallet3 <path>]
//!
//!   * serve: run a hardened HTTP faucet for a public testnet. Each request
//!     funds one address, subject to a per-address cooldown, a per-IP
//!     cooldown, a configurable maximum payout, and a daily budget. Rejections
//!     carry a clear reason. No CAPTCHA yet.
//!
//!       faucet serve [--listen <host:port>] [--miner-rpc <host:port>]
//!                    [--amount <vltr>] [--fee <vltr>] [--max-payout <vltr>]
//!                    [--address-cooldown <secs>] [--ip-cooldown <secs>]
//!                    [--daily-budget <vltr>]
//!
//! Defaults: 100 VLTR each, 0.01 VLTR fee, miner RPC 127.0.0.1:8645,
//! wallets devnet/wallet2.json and devnet/wallet3.json. Serve mode listens on
//! 127.0.0.1:8790, 1 h per-address / 15 min per-IP cooldowns, 1000 VLTR daily
//! budget. The faucet only spends the funding node's wallet — it never touches
//! private keys directly and never mines or changes consensus.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use veltris::econ_rpc::transport;
use veltris::types::{format_vltr, parse_vltr};
use veltris::wallet::{WalletJson, is_valid_address};
use veltris::{COIN_NAME, TICKER};

/// How long to wait for both payments to confirm (devnet mines every 10s).
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(90);

/// How often to poll balances while waiting.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct FaucetArgs {
    amount: String,
    fee: String,
    miner_rpc: String,
    wallet2: PathBuf,
    wallet3: PathBuf,
}

fn parse_flags(args: &[String]) -> Result<FaucetArgs, String> {
    let mut parsed = FaucetArgs {
        amount: "100".to_string(),
        fee: "0.01".to_string(),
        miner_rpc: "127.0.0.1:8645".to_string(),
        wallet2: PathBuf::from("devnet/wallet2.json"),
        wallet3: PathBuf::from("devnet/wallet3.json"),
    };
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let value = iter
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--amount" => parsed.amount = value.clone(),
            "--fee" => parsed.fee = value.clone(),
            "--miner-rpc" => parsed.miner_rpc = value.clone(),
            "--wallet2" => parsed.wallet2 = PathBuf::from(value),
            "--wallet3" => parsed.wallet3 = PathBuf::from(value),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    if parse_vltr(&parsed.amount).is_none() {
        return Err(format!("invalid amount: {}", parsed.amount));
    }
    if parse_vltr(&parsed.fee).is_none() {
        return Err(format!("invalid fee: {}", parsed.fee));
    }
    Ok(parsed)
}

/// The address stored in a wallet JSON file (the private key is not used).
fn wallet_address(path: &Path) -> Result<String, String> {
    let contents = std::fs::read_to_string(path)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))?;
    let json: WalletJson = serde_json::from_str(&contents)
        .map_err(|err| format!("invalid wallet file {}: {err}", path.display()))?;
    Ok(json.address)
}

/// Minimal HTTP/1.1 call over a plain socket. `Connection: close` makes the
/// response EOF-terminated, so no chunked/Content-Length handling is needed.
fn http_call(
    host: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let stream = TcpStream::connect(host)
        .map_err(|err| format!("cannot reach {host}: {err} (is the devnet running?)"))?;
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

/// POST /wallet/send on the miner node. Returns (txid, relayed_to).
fn send_funds(
    host: &str,
    to: &str,
    amount_vltr: &str,
    fee_vltr: &str,
) -> Result<(String, Vec<String>), String> {
    let body = serde_json::json!({
        "to": to,
        "amount_vltr": amount_vltr,
        "fee_vltr": fee_vltr,
        "relay": true,
    })
    .to_string();
    let (status, response) = http_call(host, "POST", "/wallet/send", Some(&body))?;
    let json: serde_json::Value =
        serde_json::from_str(&response).map_err(|err| format!("bad RPC response: {err}"))?;
    if status != 200 {
        return Err(json["error"]
            .as_str()
            .unwrap_or("unknown RPC error")
            .to_string());
    }
    let txid = json["txid"].as_str().unwrap_or_default().to_string();
    let relayed = json["relayed_to"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok((txid, relayed))
}

/// GET /balance/<address>, returning the confirmed Stardust.
fn confirmed_balance(host: &str, address: &str) -> Result<u64, String> {
    let (status, response) = http_call(host, "GET", &format!("/balance/{address}"), None)?;
    if status != 200 {
        return Err(format!("balance query failed with status {status}"));
    }
    let json: serde_json::Value =
        serde_json::from_str(&response).map_err(|err| format!("bad RPC response: {err}"))?;
    json["confirmed_stardust"]
        .as_u64()
        .ok_or_else(|| "bad balance response".to_string())
}

/// Poll until `address` holds at least `target` confirmed Stardust.
fn wait_for_confirmation(
    host: &str,
    address: &str,
    target: u64,
    timeout: Duration,
) -> Result<u64, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let confirmed = confirmed_balance(host, address)?;
        if confirmed >= target {
            return Ok(confirmed);
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for confirmation of {address} \
                 (has {} Stardust, wanted {target}); is the miner mining?",
                confirmed
            ));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

// ---- serve mode: hardened public faucet ----

/// Rate-limiting and payout policy for the serving faucet. All amounts are in
/// Stardust; all durations in seconds.
#[derive(Debug, Clone)]
struct FaucetPolicy {
    /// Default payout when a request does not name an amount.
    amount: u64,
    /// Hard cap on a single payout, even if a request asks for more.
    max_payout: u64,
    /// Minimum gap between payouts to the same address.
    address_cooldown_secs: u64,
    /// Minimum gap between payouts to the same client IP.
    ip_cooldown_secs: u64,
    /// Total that may be paid out per UTC day.
    daily_budget: u64,
}

/// Why a faucet request was refused. Carries an HTTP status and a clear,
/// user-facing message.
#[derive(Debug)]
struct Rejection {
    status: u16,
    message: String,
}

/// Tracks cooldowns and the day's spend. One instance guards one faucet; the
/// serve loop is single-threaded, so no locking is needed.
struct FaucetLimiter {
    policy: FaucetPolicy,
    last_by_address: HashMap<String, u64>,
    last_by_ip: HashMap<String, u64>,
    /// UTC day index (unix secs / 86400) the `spent_today` counter belongs to.
    day: u64,
    spent_today: u64,
    /// Observability counters (never contain wallet identity).
    served_total: u64,
    rejected_total: u64,
}

/// Pluggable anti-abuse (CAPTCHA) verifier. Disabled by default — [`NoCaptcha`]
/// always passes — so the faucet works without any external provider. A real
/// provider (hCaptcha/reCAPTCHA/Turnstile) implements this and verifies the
/// token server-side; the abstraction keeps that out of the request path here.
trait CaptchaProvider: Send + Sync {
    /// Verify a challenge token from `ip`. Returns true to allow the request.
    fn verify(&self, token: Option<&str>, ip: &str) -> bool;
    /// Whether verification is enforced (false = disabled/no-op).
    fn enabled(&self) -> bool {
        false
    }
}

/// Default provider: CAPTCHA disabled, every request passes.
struct NoCaptcha;
impl CaptchaProvider for NoCaptcha {
    fn verify(&self, _token: Option<&str>, _ip: &str) -> bool {
        true
    }
}

impl FaucetLimiter {
    fn new(policy: FaucetPolicy) -> Self {
        FaucetLimiter {
            policy,
            last_by_address: HashMap::new(),
            last_by_ip: HashMap::new(),
            day: 0,
            spent_today: 0,
            served_total: 0,
            rejected_total: 0,
        }
    }

    /// Count a rejected request (for the admin status endpoint + abuse metrics).
    fn note_rejection(&mut self) {
        self.rejected_total += 1;
    }

    /// Admin status snapshot: budget, counters, and tracked-key sizes. Contains
    /// no addresses, IPs, or key material — only aggregate numbers.
    fn status_json(&mut self, now_unix: u64) -> serde_json::Value {
        self.roll_day(now_unix);
        serde_json::json!({
            "served_total": self.served_total,
            "rejected_total": self.rejected_total,
            "spent_today_stardust": self.spent_today,
            "daily_budget_stardust": self.policy.daily_budget,
            "budget_remaining_stardust": self.policy.daily_budget.saturating_sub(self.spent_today),
            "unique_addresses_tracked": self.last_by_address.len(),
            "unique_ips_tracked": self.last_by_ip.len(),
            "address_cooldown_secs": self.policy.address_cooldown_secs,
            "ip_cooldown_secs": self.policy.ip_cooldown_secs,
            "max_payout_stardust": self.policy.max_payout,
            "captcha_enabled": false,
        })
    }

    /// Roll the daily budget over when the UTC day changes.
    fn roll_day(&mut self, now_unix: u64) {
        let today = now_unix / 86_400;
        if today != self.day {
            self.day = today;
            self.spent_today = 0;
        }
    }

    /// Seconds until `last + cooldown`, or 0 if the cooldown has elapsed.
    fn remaining(last: u64, cooldown: u64, now: u64) -> u64 {
        (last + cooldown).saturating_sub(now)
    }

    /// Seconds remaining on this IP's cooldown, or 0.
    ///
    /// **Read-only, and deliberately a duplicate of the branch inside
    /// [`check`](Self::check) rather than a refactor of it.** It exists so the
    /// transport can refuse an IP already in cooldown *before* reading its body;
    /// because it only reads `last_by_ip` and the policy, it can refuse nothing
    /// that `check` would allow, so the payout economics are untouched. Leaving
    /// `check` intact means a caller that reaches it is still judged by exactly
    /// the same rules in exactly the same order as before.
    fn ip_cooldown_remaining(&self, ip: &str, now_unix: u64) -> u64 {
        match self.last_by_ip.get(ip) {
            Some(&last) => Self::remaining(last, self.policy.ip_cooldown_secs, now_unix),
            None => 0,
        }
    }

    /// Validate a request without recording it. On success returns the payout
    /// (Stardust) to send. `requested` is an optional caller-specified amount.
    fn check(
        &mut self,
        address: &str,
        ip: &str,
        requested: Option<u64>,
        now_unix: u64,
    ) -> Result<u64, Rejection> {
        self.roll_day(now_unix);

        if !is_valid_address(address) {
            return Err(Rejection {
                status: 400,
                message: format!("invalid address: {address} (expected 64 hex characters)"),
            });
        }

        let payout = requested.unwrap_or(self.policy.amount);
        if payout == 0 {
            return Err(Rejection {
                status: 400,
                message: "requested amount must be greater than zero".into(),
            });
        }
        if payout > self.policy.max_payout {
            return Err(Rejection {
                status: 400,
                message: format!(
                    "requested {} {TICKER} exceeds the maximum payout of {} {TICKER} per request",
                    format_vltr(payout),
                    format_vltr(self.policy.max_payout),
                ),
            });
        }

        if let Some(&last) = self.last_by_address.get(address) {
            let wait = Self::remaining(last, self.policy.address_cooldown_secs, now_unix);
            if wait > 0 {
                return Err(Rejection {
                    status: 429,
                    message: format!(
                        "address {address} was funded recently; try again in {}",
                        human_secs(wait)
                    ),
                });
            }
        }
        if let Some(&last) = self.last_by_ip.get(ip) {
            let wait = Self::remaining(last, self.policy.ip_cooldown_secs, now_unix);
            if wait > 0 {
                return Err(Rejection {
                    status: 429,
                    message: format!(
                        "this IP requested recently; try again in {}",
                        human_secs(wait)
                    ),
                });
            }
        }

        if self.spent_today + payout > self.policy.daily_budget {
            return Err(Rejection {
                status: 429,
                message: format!(
                    "the faucet's daily budget of {} {TICKER} is exhausted ({} {TICKER} remaining); it resets at 00:00 UTC",
                    format_vltr(self.policy.daily_budget),
                    format_vltr(self.policy.daily_budget.saturating_sub(self.spent_today)),
                ),
            });
        }

        Ok(payout)
    }

    /// Record a successful payout: start both cooldowns and charge the budget.
    fn record(&mut self, address: &str, ip: &str, payout: u64, now_unix: u64) {
        self.roll_day(now_unix);
        self.last_by_address.insert(address.to_string(), now_unix);
        self.last_by_ip.insert(ip.to_string(), now_unix);
        self.spent_today += payout;
        self.served_total += 1;
    }
}

/// Format a whole number of seconds as a compact human duration.
fn human_secs(secs: u64) -> String {
    if secs >= 3_600 {
        format!("{}h {:02}m", secs / 3_600, (secs / 60) % 60)
    } else if secs >= 60 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

#[derive(Debug)]
struct ServeArgs {
    listen: String,
    miner_rpc: String,
    fee: String,
    policy: FaucetPolicy,
}

fn parse_serve_flags(args: &[String]) -> Result<ServeArgs, String> {
    // Defaults sized for a public testnet faucet.
    let mut listen = "127.0.0.1:8790".to_string();
    let mut miner_rpc = "127.0.0.1:8745".to_string();
    let mut amount = "100".to_string();
    let mut fee = "0.01".to_string();
    let mut max_payout: Option<String> = None;
    let mut address_cooldown_secs = 3_600u64;
    let mut ip_cooldown_secs = 900u64;
    let mut daily_budget = "1000".to_string();

    let parse_secs = |v: &str, name: &str| -> Result<u64, String> {
        v.parse::<u64>()
            .map_err(|_| format!("invalid {name}: {v} (whole seconds)"))
    };
    let parse_amount = |v: &str, name: &str| -> Result<u64, String> {
        parse_vltr(v).ok_or_else(|| format!("invalid {name}: {v} (VLTR, up to 8 decimals)"))
    };

    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let value = it
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--listen" => listen = value.clone(),
            "--miner-rpc" => miner_rpc = value.clone(),
            "--amount" => amount = value.clone(),
            "--fee" => fee = value.clone(),
            "--max-payout" => max_payout = Some(value.clone()),
            "--address-cooldown" => address_cooldown_secs = parse_secs(value, "address-cooldown")?,
            "--ip-cooldown" => ip_cooldown_secs = parse_secs(value, "ip-cooldown")?,
            "--daily-budget" => daily_budget = value.clone(),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }

    let amount = parse_amount(&amount, "amount")?;
    let _ = parse_amount(&fee, "fee")?;
    let max_payout = match max_payout {
        Some(v) => parse_amount(&v, "max-payout")?,
        None => amount, // default: the fixed payout is the cap
    };
    if amount > max_payout {
        return Err(format!(
            "amount ({}) cannot exceed max-payout ({})",
            format_vltr(amount),
            format_vltr(max_payout)
        ));
    }
    let daily_budget = parse_amount(&daily_budget, "daily-budget")?;
    if daily_budget < amount {
        return Err(format!(
            "daily-budget ({}) is smaller than a single payout ({})",
            format_vltr(daily_budget),
            format_vltr(amount)
        ));
    }

    Ok(ServeArgs {
        listen,
        miner_rpc,
        fee,
        policy: FaucetPolicy {
            amount,
            max_payout,
            address_cooldown_secs,
            ip_cooldown_secs,
            daily_budget,
        },
    })
}

/// Current unix time in whole seconds.
fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Pull an `address` from a request body: JSON `{"address":"..."}` or a
/// form/query `address=...`. Returns None if absent.
fn extract_address(body: &str) -> Option<String> {
    let body = body.trim();
    if body.starts_with('{') {
        let json: serde_json::Value = serde_json::from_str(body).ok()?;
        return json
            .get("address")
            .and_then(|v| v.as_str())
            .map(str::to_string);
    }
    for pair in body.split('&') {
        if let Some(rest) = pair.strip_prefix("address=") {
            return Some(rest.trim().to_string());
        }
    }
    None
}

fn run_serve(args: &[String]) -> Result<(), String> {
    let args = parse_serve_flags(args).map_err(|err| {
        format!(
            "{err}\nusage: faucet serve [--listen <host:port>] [--miner-rpc <host:port>] \
             [--amount <vltr>] [--fee <vltr>] [--max-payout <vltr>] \
             [--address-cooldown <secs>] [--ip-cooldown <secs>] [--daily-budget <vltr>]"
        )
    })?;

    let listener = std::net::TcpListener::bind(&args.listen)
        .map_err(|err| format!("cannot bind {}: {err}", args.listen))?;
    let bound = listener
        .local_addr()
        .map_err(|err| format!("cannot read the bound address: {err}"))?;

    println!("{COIN_NAME} ({TICKER}) testnet faucet");
    println!("listening:  http://{bound}");
    println!("funding rpc: http://{}", args.miner_rpc);
    println!(
        "payout:     {} {TICKER} (max {} {TICKER}/request, fee {} {TICKER})",
        format_vltr(args.policy.amount),
        format_vltr(args.policy.max_payout),
        args.fee
    );
    println!(
        "cooldowns:  {}/address, {}/ip; daily budget {} {TICKER}",
        human_secs(args.policy.address_cooldown_secs),
        human_secs(args.policy.ip_cooldown_secs),
        format_vltr(args.policy.daily_budget)
    );
    if !bound.ip().is_loopback() {
        println!(
            "WARNING: bound to {}, which is reachable from the network. This faucet has \
             no authentication; anyone who can reach it can request payouts, subject only \
             to the cooldowns and the daily budget above.",
            bound.ip()
        );
    }
    println!("(Ctrl+C to stop)");

    // Graceful shutdown: leave the request loop and exit cleanly on Ctrl+C.
    ctrlc_exit();

    // ONE serving thread, unchanged and deliberately so.
    //
    // The payout invariant is `check` -> `send_funds` -> `record`, and it is
    // atomic today only because a single thread runs it. A second worker would
    // mean either holding one lock across `send_funds` -- up to 10 s, bounded by
    // that call's own socket timeouts -- which serializes everything and gains
    // nothing, or splitting the lock, which lets two requests both pass `check`
    // before either `record`s and PAYS THE SAME ADDRESS TWICE. Faucet economics
    // are not to change, and a second worker changes them.
    //
    // So occupancy stays at one, and what fixes the denial is the read deadline:
    // it turns "one connection holds this service for ever" into "one connection
    // holds it for at most the deadline". A single unauthenticated connection
    // declaring a body and sending none took the whole faucet off the air until
    // it disconnected; that is measured in
    // docs/release/Legacy-Faucet-Protocol-And-Repro-2026-12-15.md.
    let mut limiter = FaucetLimiter::new(args.policy.clone());
    let stop = Arc::new(AtomicBool::new(false));
    let live = Arc::new(AtomicUsize::new(0));
    let bounds = faucet_bounds();
    transport::accept_loop(
        &listener,
        &stop,
        bounds.max_live,
        &live,
        |stream, peer, permit| {
            serve_one(stream, peer, &mut limiter, &args, bounds);
            drop(permit);
        },
    )
    .map_err(|err| format!("faucet accept loop failed: {err}"))?;
    Ok(())
}

/// Route + handle one faucet HTTP request, returning (status, JSON body).
/// Pure with respect to sockets, so it is unit-testable.
fn handle_faucet_request(
    method: &str,
    path: &str,
    query: &str,
    body: &str,
    ip: &str,
    limiter: &mut FaucetLimiter,
    miner_rpc: &str,
    fee: &str,
) -> (u16, String) {
    let json = |status: u16, v: serde_json::Value| (status, v.to_string());

    match (method, path) {
        ("GET", "/health") => json(
            200,
            serde_json::json!({
                "status": "ok",
                "name": COIN_NAME,
                "ticker": TICKER,
                "budget_remaining_vltr": format_vltr(
                    limiter.policy.daily_budget.saturating_sub(limiter.spent_today)
                ),
            }),
        ),
        ("GET", "/") => (200, faucet_info_html(limiter)),
        // Admin status endpoint: aggregate counters + budget (no wallet data).
        ("GET", "/status") => json(200, limiter.status_json(now_unix())),
        ("POST", "/request") | ("GET", "/request") => {
            let source = if body.trim().is_empty() { query } else { body };
            let Some(address) = extract_address(source) else {
                limiter.note_rejection();
                return json(
                    400,
                    serde_json::json!({
                        "ok": false,
                        "error": "no address provided (send JSON {\"address\":\"...\"} or address=<hex>)",
                    }),
                );
            };
            let now = now_unix();
            match limiter.check(&address, ip, None, now) {
                Err(rej) => {
                    limiter.note_rejection();
                    // Abuse-event log: reason + status + client IP only — never the
                    // wallet key material, and only the address prefix.
                    veltris::logging::warn(&format!(
                        "faucet reject {} ip={} addr={}…: {}",
                        rej.status,
                        ip,
                        address.chars().take(8).collect::<String>(),
                        rej.message
                    ));
                    json(
                        rej.status,
                        serde_json::json!({ "ok": false, "error": rej.message }),
                    )
                }
                Ok(payout) => {
                    match send_funds(miner_rpc, &address, &format_vltr(payout), fee) {
                        Ok((txid, _relayed)) => {
                            limiter.record(&address, ip, payout, now);
                            json(
                                200,
                                serde_json::json!({
                                    "ok": true,
                                    "txid": txid,
                                    "address": address,
                                    "amount_vltr": format_vltr(payout),
                                }),
                            )
                        }
                        // A funding failure is not the requester's fault: do not
                        // start their cooldown, and surface the node's error.
                        Err(err) => json(
                            502,
                            serde_json::json!({
                                "ok": false,
                                "error": format!("funding node rejected the payment: {err}"),
                            }),
                        ),
                    }
                }
            }
        }
        _ => json(
            404,
            serde_json::json!({ "ok": false, "error": "not found" }),
        ),
    }
}

/// Transport bounds for the public faucet.
///
/// `max_live: 1` is not a throttle, it is the concurrency this service already
/// had and must keep. See [`run_serve`] for why a second worker would change the
/// payout economics.
///
/// `require_content_length` is **false** because `GET /request` is a supported
/// shape: when the body is empty the address is taken from the query string
/// (`handle_faucet_request`), so a legitimate payout request arrives with no body
/// at all. `HEAD` is in the method set deliberately — it keeps falling through to
/// the existing 404 instead of becoming a transport-level 405.
fn faucet_bounds() -> transport::Bounds {
    transport::Bounds {
        max_body: veltris::rpc::MAX_HTTP_BODY_BYTES,
        read_deadline: Duration::from_secs(10),
        write_deadline: Duration::from_secs(10),
        total_deadline: Duration::from_secs(30),
        max_live: 1,
        methods: &["GET", "HEAD", "POST"],
        require_content_length: false,
    }
}

/// The reason phrase for a code this faucet returns. Never taken from the
/// request: a phrase sourced from a client reflects attacker bytes into the
/// response line.
fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        _ => "OK",
    }
}

/// Serve one connection: admit, read bounded, route, answer, close.
///
/// The ordering is the correction. Under `tiny_http` the body was read during
/// request construction, before `recv()` returned and therefore before any of
/// this code ran, so nothing could refuse a client without first paying for its
/// body. Here the head is read first (bounded by the head cap and the deadline),
/// the per-IP cooldown is consulted from it, and only then is the body read.
fn serve_one(
    mut stream: TcpStream,
    peer: std::net::SocketAddr,
    limiter: &mut FaucetLimiter,
    args: &ServeArgs,
    bounds: transport::Bounds,
) {
    let ip = peer.ip().to_string();
    let started = Instant::now();

    // Filled in by the gate when it refuses, so the refusal carries the same
    // JSON body a post-read rejection would have.
    let mut gate_body: Option<String> = None;

    let gated = transport::read_request_gated(&mut stream, bounds, |_method, _target, _headers| {
        // The per-IP cooldown, consulted BEFORE the body is read. This is a
        // read-only pre-check that can only refuse what `check` would also
        // refuse, so the economics are unchanged — what changes is that a client
        // already in cooldown no longer gets a body read paid for on its behalf.
        let wait = limiter.ip_cooldown_remaining(&ip, now_unix());
        if wait > 0 {
            limiter.note_rejection();
            let message = format!(
                "this IP requested recently; try again in {}",
                human_secs(wait)
            );
            veltris::logging::warn(&format!(
                "faucet reject 429 ip={ip} addr=pre-body: {message}"
            ));
            gate_body = Some(serde_json::json!({ "ok": false, "error": message }).to_string());
            return Err(429);
        }
        Ok(())
    });

    let request = match gated {
        Ok(r) => r,
        Err(transport::GatedRefusal::Gate(status)) => {
            let body = gate_body.unwrap_or_default();
            let _ = transport::respond_framed(
                &mut stream,
                status,
                reason(status),
                Some("application/json"),
                body.as_bytes(),
                true,
                bounds,
            );
            transport::close(&stream);
            return;
        }
        Err(transport::GatedRefusal::Transport(refusal)) => {
            transport::respond_refusal(&mut stream, refusal, bounds);
            transport::close(&stream);
            return;
        }
    };

    if started.elapsed() >= bounds.total_deadline {
        transport::respond_refusal(&mut stream, transport::TransportRefusal::Timeout, bounds);
        transport::close(&stream);
        return;
    }

    let url = request.target.clone();
    let path = url.split('?').next().unwrap_or("");
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    let body = String::from_utf8(request.body.clone()).unwrap_or_default();
    let head_only = request.method == "HEAD";

    let (status, json) = handle_faucet_request(
        &request.method,
        path,
        query,
        &body,
        &ip,
        limiter,
        &args.miner_rpc,
        &args.fee,
    );
    let _ = transport::respond_framed(
        &mut stream,
        status,
        reason(status),
        Some("application/json"),
        json.as_bytes(),
        !head_only,
        bounds,
    );
    transport::close(&stream);
}

/// Minimal HTML landing page for the faucet.
fn faucet_info_html(limiter: &FaucetLimiter) -> String {
    format!(
        "{{\"faucet\":\"{COIN_NAME} {TICKER} testnet\",\"request\":\"POST /request {{\\\"address\\\":\\\"<hex>\\\"}}\",\"payout_vltr\":\"{}\",\"budget_remaining_vltr\":\"{}\"}}",
        format_vltr(limiter.policy.amount),
        format_vltr(
            limiter
                .policy
                .daily_budget
                .saturating_sub(limiter.spent_today)
        ),
    )
}

/// Install a Ctrl+C handler that prints a line and exits cleanly.
fn ctrlc_exit() {
    let _ = ctrlc::set_handler(|| {
        println!("\nfaucet: shutting down");
        std::process::exit(0);
    });
}

fn run() -> Result<(), String> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    if all.first().map(String::as_str) == Some("serve") {
        return run_serve(&all[1..]);
    }
    let args: Vec<String> = all;
    let args = parse_flags(&args).map_err(|err| {
        format!(
            "{err}\nusage: faucet [--amount <vltr>] [--fee <vltr>] \
             [--miner-rpc <host:port>] [--wallet2 <path>] [--wallet3 <path>]"
        )
    })?;
    let amount_stardust = parse_vltr(&args.amount).expect("validated in parse_flags");

    println!("{COIN_NAME} ({TICKER}) devnet faucet");
    println!("miner rpc:  http://{}", args.miner_rpc);
    println!(
        "amount:     {} {TICKER} each (+ {} {TICKER} fee)",
        args.amount, args.fee
    );
    println!();

    let targets = [
        ("wallet2", wallet_address(&args.wallet2)?),
        ("wallet3", wallet_address(&args.wallet3)?),
    ];

    // Baselines first, so confirmation waits for the *increase*.
    let mut goals = Vec::new();
    for (name, address) in &targets {
        let baseline = confirmed_balance(&args.miner_rpc, address)?;
        let (txid, relayed) = send_funds(&args.miner_rpc, address, &args.amount, &args.fee)
            .map_err(|err| format!("send to {name} ({address}) failed: {err}"))?;
        println!("{name} {address}");
        println!("  txid: {txid}");
        if relayed.is_empty() {
            println!("  relayed to: (no peers reachable)");
        } else {
            println!("  relayed to: {}", relayed.join(", "));
        }
        goals.push((name, address.clone(), baseline + amount_stardust));
    }

    println!();
    println!("waiting for confirmation (the miner's next blocks)...");
    for (name, address, target) in goals {
        let confirmed = wait_for_confirmation(&args.miner_rpc, &address, target, CONFIRM_TIMEOUT)?;
        println!(
            "  {name} confirmed: {} {TICKER} ({} Stardust)",
            format_vltr(confirmed),
            confirmed
        );
    }
    println!("faucet complete");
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use veltris::STARDUST_PER_VLTR;
    use veltris::chain::Chain;
    use veltris::mempool::Mempool;
    use veltris::miner::{DEFAULT_MAX_BLOCK_TXS, mine_next_block};
    use veltris::p2p::PeerBook;
    use veltris::rpc::start_rpc_server;
    use veltris::wallet::Wallet;

    fn temp_dir(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_faucet_{tag}_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn parse_flags_defaults_and_overrides() {
        let args = parse_flags(&[]).unwrap();
        assert_eq!(args.amount, "100");
        assert_eq!(args.fee, "0.01");
        assert_eq!(args.miner_rpc, "127.0.0.1:8645");
        assert_eq!(args.wallet2, PathBuf::from("devnet/wallet2.json"));
        assert_eq!(args.wallet3, PathBuf::from("devnet/wallet3.json"));

        let args = parse_flags(&[
            "--amount".into(),
            "2.5".into(),
            "--fee".into(),
            "0.1".into(),
            "--miner-rpc".into(),
            "127.0.0.1:9999".into(),
            "--wallet2".into(),
            "a.json".into(),
            "--wallet3".into(),
            "b.json".into(),
        ])
        .unwrap();
        assert_eq!(args.amount, "2.5");
        assert_eq!(args.fee, "0.1");
        assert_eq!(args.miner_rpc, "127.0.0.1:9999");
        assert_eq!(args.wallet2, PathBuf::from("a.json"));
        assert_eq!(args.wallet3, PathBuf::from("b.json"));

        assert!(parse_flags(&["--amount".into(), "abc".into()]).is_err());
        assert!(parse_flags(&["--fee".into(), "-1".into()]).is_err());
        assert!(parse_flags(&["--bogus".into(), "x".into()]).is_err());
        assert!(parse_flags(&["--amount".into()]).is_err());
    }

    #[test]
    fn parse_http_response_extracts_status_and_body() {
        let raw = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}";
        assert_eq!(
            parse_http_response(raw).unwrap(),
            (200, "{\"ok\":true}".to_string())
        );
        let raw = "HTTP/1.1 400 Bad Request\r\n\r\n{\"error\":\"nope\"}";
        assert_eq!(parse_http_response(raw).unwrap().0, 400);
        assert!(parse_http_response("garbage").is_err());
        assert!(parse_http_response("HTTP/1.1\r\n\r\nx").is_err());
    }

    #[test]
    fn wallet_address_reads_wallet_json() {
        let dir = temp_dir("wallet");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("w.json");
        let wallet = Wallet::generate();
        wallet.save_to_file(&path).unwrap();
        assert_eq!(wallet_address(&path).unwrap(), wallet.address());

        assert!(wallet_address(&dir.join("missing.json")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Full faucet round trip against a real in-process RPC server: send to
    /// two targets, mine, wait for confirmation.
    #[test]
    fn faucet_flow_against_live_rpc() {
        let dir = temp_dir("rpc");
        let miner = Arc::new(Wallet::generate());
        let chain = Arc::new(Mutex::new(Chain::load(&dir).unwrap()));
        let pool = Arc::new(Mutex::new(Mempool::new()));
        let book = Arc::new(Mutex::new(PeerBook::load(&dir).unwrap()));
        // Fund the miner with one block (100 VLTR).
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let rpc = start_rpc_server(
            0,
            Arc::clone(&chain),
            Arc::clone(&pool),
            Arc::clone(&book),
            Arc::clone(&miner),
        )
        .unwrap()
        .to_string();

        let (w2, w3) = (Wallet::generate(), Wallet::generate());
        let (txid2, _) = send_funds(&rpc, &w2.address(), "5", "0.01").unwrap();
        let (txid3, _) = send_funds(&rpc, &w3.address(), "7", "0.01").unwrap();
        assert_ne!(txid2, txid3);
        assert!(pool.lock().unwrap().contains(&txid2));
        assert!(pool.lock().unwrap().contains(&txid3));

        // Nothing confirmed yet.
        assert_eq!(confirmed_balance(&rpc, &w2.address()).unwrap(), 0);

        // Mine the pending txs, then confirmation checks pass.
        mine_next_block(
            &mut chain.lock().unwrap(),
            &mut pool.lock().unwrap(),
            &miner.address(),
            DEFAULT_MAX_BLOCK_TXS,
        )
        .unwrap();
        let got2 = wait_for_confirmation(
            &rpc,
            &w2.address(),
            5 * STARDUST_PER_VLTR,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(got2, 5 * STARDUST_PER_VLTR);
        let got3 = wait_for_confirmation(
            &rpc,
            &w3.address(),
            7 * STARDUST_PER_VLTR,
            Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(got3, 7 * STARDUST_PER_VLTR);

        // An unpayable request surfaces the RPC's error.
        let err = send_funds(&rpc, &w2.address(), "100000", "0").unwrap_err();
        assert!(err.contains("insufficient balance"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- serve-mode faucet hardening ----

    fn test_policy() -> FaucetPolicy {
        FaucetPolicy {
            amount: 100 * STARDUST_PER_VLTR,
            max_payout: 100 * STARDUST_PER_VLTR,
            address_cooldown_secs: 3_600,
            ip_cooldown_secs: 900,
            daily_budget: 1_000 * STARDUST_PER_VLTR,
        }
    }

    #[test]
    fn limiter_enforces_per_address_and_per_ip_cooldowns() {
        let a = Wallet::generate().address();
        let b = Wallet::generate().address();
        let mut lim = FaucetLimiter::new(test_policy());
        let t0 = 10_000_000u64;

        // First request to A from IP x succeeds; record it.
        let payout = lim.check(&a, "x", None, t0).unwrap();
        assert_eq!(payout, 100 * STARDUST_PER_VLTR);
        lim.record(&a, "x", payout, t0);

        // Same address again, still on cooldown.
        let rej = lim.check(&a, "x", None, t0 + 10).unwrap_err();
        assert_eq!(rej.status, 429);
        assert!(rej.message.contains("funded recently"));

        // Different address but same IP: blocked by the IP cooldown (shorter).
        let rej = lim.check(&b, "x", None, t0 + 10).unwrap_err();
        assert_eq!(rej.status, 429);
        assert!(rej.message.contains("IP requested recently"));

        // A fresh address from a fresh IP once the IP cooldown lapses is fine.
        assert!(lim.check(&b, "y", None, t0 + 901).is_ok());

        // Once the address cooldown fully elapses, A can be funded again.
        assert!(lim.check(&a, "x", None, t0 + 3_600).is_ok());
    }

    #[test]
    fn limiter_enforces_daily_budget_and_rolls_over() {
        let mut policy = test_policy();
        policy.daily_budget = 250 * STARDUST_PER_VLTR; // room for two payouts
        let mut lim = FaucetLimiter::new(policy);
        let day0 = 86_400 * 100; // start of a UTC day

        let a = Wallet::generate().address();
        let b = Wallet::generate().address();
        let c = Wallet::generate().address();
        for (addr, ip) in [(&a, "1"), (&b, "2")] {
            let p = lim.check(addr, ip, None, day0).unwrap();
            lim.record(addr, ip, p, day0);
        }
        // Third payout would exceed 250 VLTR for the day.
        let rej = lim.check(&c, "3", None, day0).unwrap_err();
        assert_eq!(rej.status, 429);
        assert!(rej.message.contains("daily budget"));

        // The next UTC day resets the budget.
        assert!(lim.check(&c, "3", None, day0 + 86_400).is_ok());
    }

    #[test]
    fn status_counters_track_and_leak_no_identity() {
        let mut lim = FaucetLimiter::new(test_policy());
        let a = Wallet::generate().address();
        let t0 = 20_000_000u64;
        let p = lim.check(&a, "9.9.9.9", None, t0).unwrap();
        lim.record(&a, "9.9.9.9", p, t0);
        // Repeat request is rejected + counted as abuse.
        assert!(lim.check(&a, "9.9.9.9", None, t0 + 5).is_err());
        lim.note_rejection();
        let s = lim.status_json(t0 + 5);
        assert_eq!(s["served_total"], 1);
        assert_eq!(s["rejected_total"], 1);
        assert_eq!(s["captcha_enabled"], false);
        assert!(
            s["budget_remaining_stardust"].as_u64().unwrap()
                < s["daily_budget_stardust"].as_u64().unwrap()
        );
        // The admin status must not leak any address or IP.
        let text = s.to_string();
        assert!(
            !text.contains(&a) && !text.contains("9.9.9.9"),
            "status leaked identity: {text}"
        );
    }

    #[test]
    fn nocaptcha_is_disabled_and_passes() {
        let c = NoCaptcha;
        assert!(c.verify(None, "1.2.3.4"));
        assert!(c.verify(Some("token"), "1.2.3.4"));
        assert!(!c.enabled());
    }

    #[test]
    fn limiter_rejects_bad_address_and_over_max_payout() {
        let mut lim = FaucetLimiter::new(test_policy());
        let bad = lim.check("not-an-address", "x", None, 1).unwrap_err();
        assert_eq!(bad.status, 400);
        assert!(bad.message.contains("invalid address"));

        let a = Wallet::generate().address();
        let over = lim
            .check(&a, "x", Some(500 * STARDUST_PER_VLTR), 1)
            .unwrap_err();
        assert_eq!(over.status, 400);
        assert!(over.message.contains("maximum payout"));
    }

    #[test]
    fn serve_flags_parse_defaults_and_overrides() {
        let a = parse_serve_flags(&[]).unwrap();
        assert_eq!(a.listen, "127.0.0.1:8790");
        assert_eq!(a.miner_rpc, "127.0.0.1:8745");
        assert_eq!(a.policy.amount, 100 * STARDUST_PER_VLTR);
        assert_eq!(a.policy.max_payout, 100 * STARDUST_PER_VLTR);
        assert_eq!(a.policy.address_cooldown_secs, 3_600);
        assert_eq!(a.policy.ip_cooldown_secs, 900);
        assert_eq!(a.policy.daily_budget, 1_000 * STARDUST_PER_VLTR);

        let a = parse_serve_flags(&[
            "--amount".into(),
            "5".into(),
            "--max-payout".into(),
            "10".into(),
            "--daily-budget".into(),
            "50".into(),
            "--address-cooldown".into(),
            "60".into(),
            "--ip-cooldown".into(),
            "30".into(),
        ])
        .unwrap();
        assert_eq!(a.policy.amount, 5 * STARDUST_PER_VLTR);
        assert_eq!(a.policy.max_payout, 10 * STARDUST_PER_VLTR);
        assert_eq!(a.policy.daily_budget, 50 * STARDUST_PER_VLTR);
        assert_eq!(a.policy.address_cooldown_secs, 60);
        assert_eq!(a.policy.ip_cooldown_secs, 30);

        // amount must not exceed max-payout; budget must cover one payout.
        assert!(
            parse_serve_flags(&[
                "--amount".into(),
                "20".into(),
                "--max-payout".into(),
                "10".into()
            ])
            .is_err()
        );
        assert!(
            parse_serve_flags(&[
                "--amount".into(),
                "100".into(),
                "--daily-budget".into(),
                "50".into()
            ])
            .is_err()
        );
        assert!(parse_serve_flags(&["--bogus".into(), "x".into()]).is_err());
    }

    #[test]
    fn extract_address_reads_json_and_form() {
        assert_eq!(
            extract_address("{\"address\":\"deadbeef\"}").as_deref(),
            Some("deadbeef")
        );
        assert_eq!(
            extract_address("address=deadbeef").as_deref(),
            Some("deadbeef")
        );
        assert_eq!(
            extract_address("foo=bar&address=abc").as_deref(),
            Some("abc")
        );
        assert_eq!(extract_address("foo=bar"), None);
        assert_eq!(extract_address(""), None);
    }

    #[test]
    fn handle_request_health_and_rejections_need_no_node() {
        let mut lim = FaucetLimiter::new(test_policy());
        // Health never touches the node.
        let (status, body) = handle_faucet_request(
            "GET",
            "/health",
            "",
            "",
            "1.2.3.4",
            &mut lim,
            "127.0.0.1:1",
            "0.01",
        );
        assert_eq!(status, 200);
        assert!(body.contains("\"status\":\"ok\""));

        // No address -> 400 without contacting the node.
        let (status, body) = handle_faucet_request(
            "POST",
            "/request",
            "",
            "",
            "1.2.3.4",
            &mut lim,
            "127.0.0.1:1",
            "0.01",
        );
        assert_eq!(status, 400);
        assert!(body.contains("no address"));

        // Invalid address is rejected before any funding call.
        let (status, body) = handle_faucet_request(
            "POST",
            "/request",
            "",
            "address=nope",
            "1.2.3.4",
            &mut lim,
            "127.0.0.1:1",
            "0.01",
        );
        assert_eq!(status, 400);
        assert!(body.contains("invalid address"));

        // Unknown route.
        let (status, _) = handle_faucet_request(
            "GET",
            "/nope",
            "",
            "",
            "1.2.3.4",
            &mut lim,
            "127.0.0.1:1",
            "0.01",
        );
        assert_eq!(status, 404);
    }

    #[test]
    fn human_secs_formats_durations() {
        assert_eq!(human_secs(45), "45s");
        assert_eq!(human_secs(90), "1m 30s");
        assert_eq!(human_secs(3_720), "1h 02m");
    }

    // ===== socket-level adversarial tests for the faucet transport =====
    //
    // Before these, nothing in this binary exercised the HTTP path over a
    // socket: `handle_faucet_request` is pure and was tested directly, and the
    // loop around it was untested. The first test pins the successful shapes so
    // a transport change cannot quietly alter what a client sees, and the rest
    // are the attacks reproduced in docs/release/Legacy-Faucet-Protocol-And-Repro.

    /// A faucet serving on a loopback port, with a stop flag and a joinable
    /// thread. Policy cooldowns are zero unless a test sets them, so the
    /// transport is what is under test rather than the limiter.
    struct TestFaucet {
        addr: std::net::SocketAddr,
        stop: Arc<AtomicBool>,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl TestFaucet {
        fn start(policy: FaucetPolicy, bounds: transport::Bounds) -> TestFaucet {
            TestFaucet::start_with(FaucetLimiter::new(policy), bounds)
        }

        /// Start with a limiter whose state a test has already seeded, which is
        /// the only way to exercise the pre-body cooldown gate: a payout cannot
        /// start a cooldown here, because the funding node is deliberately not
        /// listening and a funding failure correctly records nothing.
        fn start_with(limiter: FaucetLimiter, bounds: transport::Bounds) -> TestFaucet {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            let addr = listener.local_addr().expect("addr");
            let stop = Arc::new(AtomicBool::new(false));
            let live = Arc::new(AtomicUsize::new(0));
            let s2 = Arc::clone(&stop);
            let mut limiter = limiter;
            let worker = std::thread::spawn(move || {
                let args = ServeArgs {
                    listen: addr.to_string(),
                    // Port 1 is never listening, so any funding call fails fast
                    // and no test can accidentally move funds.
                    miner_rpc: "127.0.0.1:1".to_string(),
                    fee: "0.01".to_string(),
                    policy: limiter.policy.clone(),
                };
                let _ = transport::accept_loop(
                    &listener,
                    &s2,
                    bounds.max_live,
                    &live,
                    |stream, peer, permit| {
                        serve_one(stream, peer, &mut limiter, &args, bounds);
                        drop(permit);
                    },
                );
            });
            TestFaucet {
                addr,
                stop,
                worker: Some(worker),
            }
        }

        fn stop(mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(w) = self.worker.take() {
                let _ = w.join();
            }
        }
    }

    fn raw(addr: std::net::SocketAddr, bytes: &[u8], wait: Duration) -> String {
        let Ok(mut c) = TcpStream::connect(addr) else {
            return String::new();
        };
        c.set_read_timeout(Some(wait)).ok();
        let _ = c.write_all(bytes);
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
        out
    }

    fn get(addr: std::net::SocketAddr, path: &str) -> String {
        raw(
            addr,
            format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes(),
            Duration::from_secs(10),
        )
    }

    fn zero_cooldown_policy() -> FaucetPolicy {
        let mut p = test_policy();
        p.address_cooldown_secs = 0;
        p.ip_cooldown_secs = 0;
        p
    }

    #[test]
    fn the_documented_shapes_still_answer_over_a_socket() {
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let health = get(f.addr, "/health");
        assert!(health.starts_with("HTTP/1.1 200 OK"), "health: {health:?}");
        assert!(
            health.contains("\"status\":\"ok\""),
            "health body: {health:?}"
        );

        let root = get(f.addr, "/");
        assert!(root.starts_with("HTTP/1.1 200 OK"), "root: {root:?}");

        let status = get(f.addr, "/status");
        assert!(status.starts_with("HTTP/1.1 200 OK"), "status: {status:?}");
        assert!(
            status.contains("\"served_total\""),
            "status body: {status:?}"
        );

        // An unknown PATH keeps its 404, which an existing unit test also pins.
        assert!(get(f.addr, "/nope").starts_with("HTTP/1.1 404"));
        f.stop();
    }

    #[test]
    fn a_request_with_no_body_still_reaches_the_handler() {
        // GET /request with the address in the QUERY STRING is a supported shape
        // and carries no body at all. A transport that required Content-Length
        // would have broken it, which is why the profile does not.
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let r = get(f.addr, "/request?address=nope");
        // 400 "invalid address" proves the handler ran and saw the query.
        assert!(r.starts_with("HTTP/1.1 400"), "{r:?}");
        assert!(r.contains("invalid address"), "{r:?}");
        f.stop();
    }

    #[test]
    fn a_posted_body_still_reaches_the_handler() {
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let body = "{\"address\":\"nope\"}";
        let r = raw(
            f.addr,
            format!(
                "POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
            Duration::from_secs(10),
        );
        assert!(r.starts_with("HTTP/1.1 400"), "{r:?}");
        assert!(r.contains("invalid address"), "{r:?}");
        f.stop();
    }

    #[test]
    fn head_keeps_its_existing_404_and_sends_no_body() {
        // HEAD is in the accepted method set ON PURPOSE: routing matches on
        // (method, path), so HEAD /health has always fallen through to 404.
        // Excluding it from the transport would have turned that into a 405.
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let r = raw(
            f.addr,
            b"HEAD /health HTTP/1.1\r\nHost: x\r\n\r\n",
            Duration::from_secs(10),
        );
        assert!(r.starts_with("HTTP/1.1 404"), "{r:?}");
        assert!(
            !r.contains("\"ok\":false"),
            "HEAD must not send a body: {r:?}"
        );
        assert!(r.contains("Content-Length:"), "{r:?}");
        f.stop();
    }

    #[test]
    fn the_denial_that_was_reproduced_no_longer_denies() {
        // THE MEASURED DEFECT. One connection declaring 1 GiB and sending nothing
        // took the whole single-threaded faucet off the air until it
        // disconnected: "<NO RESPONSE AT ALL> in 4.0s *** DENIED ***".
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let started = Instant::now();
        let r = raw(
            f.addr,
            b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 1073741824\r\n\r\n",
            Duration::from_secs(10),
        );
        assert!(
            r.starts_with("HTTP/1.1 413"),
            "a 1 GiB declaration must be refused: {r:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "took {:?}, which suggests an allocation or a drain",
            started.elapsed()
        );
        // And the service is still answering, which is the whole point.
        let after = get(f.addr, "/health");
        assert!(
            after.starts_with("HTTP/1.1 200 OK"),
            "the faucet was denied after an oversized declaration: {after:?}"
        );
        f.stop();
    }

    #[test]
    fn a_slow_body_cannot_hold_the_only_thread_indefinitely() {
        let f = TestFaucet::start(
            zero_cooldown_policy(),
            transport::Bounds {
                read_deadline: Duration::from_millis(400),
                ..faucet_bounds()
            },
        );
        let started = Instant::now();
        let mut c = TcpStream::connect(f.addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let _ = c.write_all(b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 500\r\n\r\n");
        let _ = c.write_all(b"{\"address\":\"");
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the thread was held for {:?}",
            started.elapsed()
        );
        drop(c);
        let after = get(f.addr, "/health");
        assert!(
            after.starts_with("HTTP/1.1 200 OK"),
            "the faucet stopped serving after a slow body: {after:?}"
        );
        f.stop();
    }

    #[test]
    fn slow_headers_are_cut_off_and_the_service_survives() {
        // Measured at the client's writes rather than by waiting for a 408: the
        // server writes 408 and then closes while the client's unread pad bytes
        // are still queued, and a close with unread input sends RST, discarding
        // it. Draining first to make the 408 arrive is the defect being removed.
        let f = TestFaucet::start(
            zero_cooldown_policy(),
            transport::Bounds {
                read_deadline: Duration::from_millis(300),
                ..faucet_bounds()
            },
        );
        let mut c = TcpStream::connect(f.addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(5))).ok();
        let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
        let mut accepted = 0;
        for _ in 0..60 {
            if c.write_all(b"X-Pad: pad\r\n").is_err() {
                break;
            }
            accepted += 1;
            std::thread::sleep(Duration::from_millis(30));
        }
        assert!(
            accepted < 60,
            "all 60 pad lines were accepted — the read deadline never fired"
        );
        drop(c);
        let after = get(f.addr, "/health");
        assert!(
            after.starts_with("HTTP/1.1 200 OK"),
            "the faucet stopped serving after a slowloris: {after:?}"
        );
        f.stop();
    }

    #[test]
    fn a_rate_limited_client_is_refused_before_its_body_is_read() {
        // THE EARLY-REJECTION REQUIREMENT, MEASURED. The client is already in
        // per-IP cooldown and declares a body it never sends. If the refusal came
        // after the read it would cost the full ten-second read deadline --
        // exactly what the economic faucet's first wiring did, measured there at
        // "a refused caller cost 10.0171593s". Here it must cost almost nothing.
        //
        // The limiter is seeded directly because a payout cannot start a cooldown
        // in this fixture: the funding node is deliberately not listening, and a
        // funding failure correctly records nothing.
        let mut policy = test_policy();
        policy.address_cooldown_secs = 0;
        policy.ip_cooldown_secs = 3_600;
        let mut limiter = FaucetLimiter::new(policy);
        limiter.record("a".repeat(64).as_str(), "127.0.0.1", 1, now_unix());
        assert!(
            limiter.ip_cooldown_remaining("127.0.0.1", now_unix()) > 0,
            "the fixture failed to put the IP into cooldown, so this test would prove nothing"
        );

        let f = TestFaucet::start_with(
            limiter,
            transport::Bounds {
                read_deadline: Duration::from_secs(10),
                ..faucet_bounds()
            },
        );
        let started = Instant::now();
        let r = raw(
            f.addr,
            b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 400\r\n\r\n",
            Duration::from_secs(12),
        );
        assert!(
            r.starts_with("HTTP/1.1 429"),
            "a client in cooldown must be refused: {r:?}"
        );
        assert!(
            r.contains("this IP requested recently"),
            "the refusal must carry the same message a post-read rejection would: {r:?}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the refusal cost {:?}, so it happened AFTER the body read, not before",
            started.elapsed()
        );
        f.stop();
    }

    #[test]
    fn excess_concurrent_connections_are_closed_rather_than_queued() {
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let mut held = Vec::new();
        for _ in 0..24 {
            if let Ok(mut c) = TcpStream::connect(f.addr) {
                let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
                held.push(c);
            }
        }
        // A good client still gets an answer rather than waiting behind them.
        let started = Instant::now();
        let r = get(f.addr, "/health");
        assert!(
            started.elapsed() < Duration::from_secs(12),
            "a good client waited {:?} behind 24 stalled connections",
            started.elapsed()
        );
        let _ = r;
        drop(held);
        f.stop();
    }

    #[test]
    fn malformed_heads_are_refused_without_reaching_the_handler() {
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        for (what, bytes, want) in [
            (
                "two content lengths",
                &b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nContent-Length: 9\r\n\r\nhello"[..],
                400u16,
            ),
            (
                "a transfer encoding",
                &b"POST /request HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n"[..],
                501,
            ),
            (
                "a non-decimal length",
                &b"POST /request HTTP/1.1\r\nHost: x\r\nContent-Length: 0x10\r\n\r\n"[..],
                400,
            ),
            (
                "space before the colon",
                &b"GET /health HTTP/1.1\r\nHost : x\r\n\r\n"[..],
                400,
            ),
            (
                "an unsupported verb",
                &b"PUT /request HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\n\r\n"[..],
                405,
            ),
        ] {
            let r = raw(f.addr, bytes, Duration::from_secs(10));
            assert!(
                r.starts_with(&format!("HTTP/1.1 {want}")),
                "{what}: expected {want}, got {r:?}"
            );
        }
        f.stop();
    }

    #[test]
    fn control_the_faucet_profile_matches_what_the_handler_answers() {
        let b = faucet_bounds();
        assert_eq!(b.methods, &["GET", "HEAD", "POST"]);
        assert_eq!(b.max_body, veltris::rpc::MAX_HTTP_BODY_BYTES);
        assert!(
            !b.require_content_length,
            "GET /request legitimately carries no body"
        );
        assert_eq!(b.max_live, 1, "the payout invariant needs one worker");
    }

    #[test]
    fn an_oversized_head_is_refused_without_buffering_without_limit() {
        // Added because mutation control M -- the head cap neutralized -- left all
        // 24 tests passing. The suite had no oversized-head case at all, so it was
        // not proving that protection; the cap is shared with the other two
        // services, but a shared protection still has to be load-bearing HERE.
        let f = TestFaucet::start(zero_cooldown_policy(), faucet_bounds());
        let mut c = TcpStream::connect(f.addr).expect("connect");
        c.set_read_timeout(Some(Duration::from_secs(10))).ok();
        let _ = c.write_all(b"GET /health HTTP/1.1\r\n");
        let pad = vec![b'a'; 2048];
        for _ in 0..((transport::MAX_HEAD_BYTES / 2048) + 4) {
            let mut line = b"X-Pad: ".to_vec();
            line.extend_from_slice(&pad);
            line.extend_from_slice(b"\r\n");
            if c.write_all(&line).is_err() {
                break;
            }
        }
        let mut out = String::new();
        let _ = c.read_to_string(&mut out);
        assert!(out.starts_with("HTTP/1.1 431"), "got {out:?}");
        drop(c);
        let after = get(f.addr, "/health");
        assert!(
            after.starts_with("HTTP/1.1 200 OK"),
            "the faucet stopped serving after an oversized head: {after:?}"
        );
        f.stop();
    }
}
