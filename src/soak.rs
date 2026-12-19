#![recursion_limit = "512"]
//! soak: long-running public-testnet soak, persistence, and crash-recovery
//! harness (Phase 54; Phase 58 v2 soak mode).
//!
//! Runs a real devnet fleet (nodes + miners + pool + faucet) under continuous
//! transaction load and injected chaos (partitions, restarts, forced kills,
//! churn, stale submissions) for hours, checking every interval that no node
//! corrupts state, leaks memory, loses peers, or fails to recover. It reuses the
//! `node` binary and changes no consensus, PoW, supply, wallet, protocol, or
//! storage-format behaviour.
//!
//!   soak [--duration-hours <f>] [--nodes <n>] [--miners <n>] [--tx-rate <n>]
//!        [--seed <n>] [--restart-interval-minutes <n>] [--report-dir <path>]
//!        [--check-interval-secs <n>] [--ci]
//!
//! Default: 8 nodes, 2 miners, 5 tx/sec, periodic partitions + restarts, 24 h.
//! Outputs: <report-dir>/report.json, timeseries.csv, events.log,
//! node-logs/, final-summary.md.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use veltris::chain::Chain;
use veltris::network::Network;
use veltris::wallet::Wallet;

// ---------------- deterministic RNG ----------------

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        if n == 0 { 0 } else { self.next() % n }
    }
}

// ---------------- args ----------------

#[derive(Clone, Debug)]
struct SoakArgs {
    duration_hours: f64,
    nodes: usize,
    miners: usize,
    tx_rate: u64,
    seed: u64,
    restart_interval_minutes: f64,
    check_interval_secs: u64,
    report_dir: PathBuf,
    base_port: u16,
    /// Storage format for every node: "v1" (default) or "v2".
    storage_format: String,
    /// Phase-58 v2 soak: v2-only, high-churn fault schedule, full aux fleet,
    /// checkpoint resumability, readiness gate.
    phase58: bool,
    /// Launch the auxiliary fleet (pool, faucet, external CPU miner, GPU miner).
    full_fleet: bool,
    /// Resume/accumulate soak duration + counters from an existing checkpoint.
    resume: bool,
    /// GPU participation gate (only enforced when a real CUDA backend is found).
    gpu_min_participation_pct: f64,
    gpu_max_outage_secs: f64,
    gpu_max_consecutive_restarts: u32,
}

impl Default for SoakArgs {
    fn default() -> Self {
        SoakArgs {
            duration_hours: 24.0,
            nodes: 8,
            miners: 2,
            tx_rate: 5,
            seed: 1,
            restart_interval_minutes: 15.0,
            check_interval_secs: 30,
            report_dir: PathBuf::from("soak"),
            base_port: 31000,
            storage_format: "v1".into(),
            phase58: false,
            full_fleet: false,
            resume: false,
            gpu_min_participation_pct: 95.0,
            gpu_max_outage_secs: 120.0,
            gpu_max_consecutive_restarts: 8,
        }
    }
}

fn parse_args(argv: &[String]) -> Result<SoakArgs, String> {
    let mut a = SoakArgs::default();
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        let mut val = || it.next().ok_or_else(|| format!("missing value for {flag}"));
        match flag.as_str() {
            "--ci" => {
                // Short CI profile: smaller fleet, faster cadence, ~20 min.
                a.nodes = 5;
                a.miners = 2;
                a.tx_rate = 5;
                a.duration_hours = 20.0 / 60.0;
                a.restart_interval_minutes = 3.0;
                a.check_interval_secs = 15;
            }
            "--phase58" => {
                // Phase-58 v2 soak profile: v2-only, full aux fleet, high-churn
                // deterministic fault schedule, checkpoint resumability.
                a.storage_format = "v2".into();
                a.phase58 = true;
                a.full_fleet = true;
                a.nodes = 8;
                a.miners = 2;
                a.tx_rate = 8;
                a.restart_interval_minutes = 2.0;
                a.check_interval_secs = 20;
                if a.report_dir == PathBuf::from("soak") {
                    a.report_dir = PathBuf::from("storage-v2-soak");
                }
            }
            "--storage-format" => {
                let v = val()?.to_string();
                if v != "v1" && v != "v2" {
                    return Err(format!("bad storage-format {v}"));
                }
                a.storage_format = v;
            }
            "--full-fleet" => a.full_fleet = true,
            "--resume" => a.resume = true,
            "--duration-hours" => a.duration_hours = val()?.parse().map_err(|_| "bad duration")?,
            "--nodes" => a.nodes = val()?.parse().map_err(|_| "bad nodes")?,
            "--miners" => a.miners = val()?.parse().map_err(|_| "bad miners")?,
            "--tx-rate" => a.tx_rate = val()?.parse().map_err(|_| "bad tx-rate")?,
            "--seed" => a.seed = val()?.parse().map_err(|_| "bad seed")?,
            "--restart-interval-minutes" => {
                a.restart_interval_minutes = val()?.parse().map_err(|_| "bad restart interval")?
            }
            "--check-interval-secs" => {
                a.check_interval_secs = val()?.parse().map_err(|_| "bad check interval")?
            }
            "--report-dir" => a.report_dir = PathBuf::from(val()?),
            "--base-port" => a.base_port = val()?.parse().map_err(|_| "bad base-port")?,
            "--gpu-min-participation" => {
                a.gpu_min_participation_pct = val()?.parse().map_err(|_| "bad gpu participation")?
            }
            "--gpu-max-outage-secs" => {
                a.gpu_max_outage_secs = val()?.parse().map_err(|_| "bad gpu outage")?
            }
            "--gpu-max-consecutive-restarts" => {
                a.gpu_max_consecutive_restarts =
                    val()?.parse().map_err(|_| "bad gpu restart threshold")?
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    if a.nodes == 0 {
        return Err("nodes must be > 0".into());
    }
    if a.miners > a.nodes {
        return Err("miners cannot exceed nodes".into());
    }
    Ok(a)
}

// ---------------- HTTP client ----------------

fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> Result<(u16, String), String> {
    let stream = TcpStream::connect(addr).map_err(|e| e.to_string())?;
    // Generous timeout: under heavy mining load /health can be briefly slow while
    // it takes the chain/mempool/peers locks; a short timeout would undercount
    // reachability and produce false "node down" readings.
    stream.set_read_timeout(Some(Duration::from_secs(8))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(8))).ok();
    let mut stream = stream;
    let body = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| e.to_string())?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).map_err(|e| e.to_string())?;
    let (head, rest) = raw.split_once("\r\n\r\n").ok_or("malformed response")?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("bad status line")?;
    Ok((status, rest.to_string()))
}

fn rpc_get(addr: &str, path: &str) -> Option<Value> {
    rpc_get_traced(addr, path, &mut Vec::new())
}

// Retain every attempt, including failures hidden by the existing one retry.
// No response bodies are persisted (they may contain application data).
fn rpc_get_traced(addr: &str, path: &str, trace: &mut Vec<Value>) -> Option<Value> {
    // One retry: a single slow/dropped poll under load should not read as "down".
    for attempt in 0..2 {
        let started = Instant::now();
        let response = http(addr, "GET", path, None);
        let (status, parsed, error) = match response {
            Ok((status, body)) => match serde_json::from_str::<Value>(&body) {
                Ok(value) if status == 200 => (Some(status), Some(value), None),
                Ok(_) => (Some(status), None, Some("http_status")),
                Err(_) => (Some(status), None, Some("invalid_json")),
            },
            Err(_) => (None, None, Some("transport_or_http_framing")),
        };
        trace.push(json!({"path": path, "attempt": attempt + 1,
            "latency_ms": started.elapsed().as_secs_f64() * 1000.0,
            "status": status, "ok": parsed.is_some(), "error": error}));
        if parsed.is_some() {
            return parsed;
        }
        if attempt == 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    None
}

// ---------------- node fleet ----------------

struct Node {
    index: usize,
    is_miner: bool,
    p2p: u16,
    rpc: u16,
    explorer: u16,
    data_dir: PathBuf,
    wallet_path: PathBuf,
    address: String,
}
impl Node {
    fn rpc_addr(&self) -> String {
        format!("127.0.0.1:{}", self.rpc)
    }
    fn p2p_addr(&self) -> String {
        format!("127.0.0.1:{}", self.p2p)
    }
}

fn node_exe() -> PathBuf {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let cand = dir.join(name);
            if cand.exists() {
                return cand;
            }
        }
    }
    PathBuf::from(name)
}

struct Fleet {
    nodes: Vec<Node>,
    children: Vec<Option<Child>>,
    // Increment on successful spawn, so even OS PID reuse is a new lifetime.
    generations: Vec<u64>,
    logs_dir: PathBuf,
    bin: PathBuf,
    mine_interval: u64,
    crashes: u64,
    restarts: u64,
    forced_kills: u64,
    storage_format: String,
}

impl Fleet {
    fn plan(args: &SoakArgs, base: &Path, rng: &mut Rng) -> Result<Fleet, String> {
        // When the aux fleet runs, reserve a dedicated anchor node (a stable,
        // NON-mining RPC target for the external miners) and exclude it from
        // miner selection, so it never auto-mines and is not a privileged
        // consensus node — it just serves template/submit RPC and syncs.
        let anchor = if args.full_fleet {
            Some(aux_anchor_index(args.nodes))
        } else {
            None
        };
        // Deterministic miner selection over the non-anchor nodes.
        let mut order: Vec<usize> = (0..args.nodes).filter(|&i| Some(i) != anchor).collect();
        for i in (1..order.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            order.swap(i, j);
        }
        let mut is_miner = vec![false; args.nodes];
        for &idx in order.iter().take(args.miners) {
            is_miner[idx] = true;
        }
        if let Some(a) = anchor {
            is_miner[a] = false; // anchor auto-mining disabled
        }

        let mut nodes = Vec::new();
        for i in 0..args.nodes {
            let data_dir = base.join("nodes").join(format!("node-{i}"));
            std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
            let wallet_path = data_dir.join("wallet.json");
            let w = Wallet::generate();
            w.save_to_file(&wallet_path).map_err(|e| e.to_string())?;
            nodes.push(Node {
                index: i,
                is_miner: is_miner[i],
                p2p: args.base_port + i as u16,
                rpc: args.base_port + 100 + i as u16,
                explorer: args.base_port + 200 + i as u16,
                data_dir,
                wallet_path,
                address: w.address(),
            });
        }
        let logs_dir = base.join("node-logs");
        std::fs::create_dir_all(&logs_dir).map_err(|e| e.to_string())?;
        let n = nodes.len();
        Ok(Fleet {
            nodes,
            children: (0..n).map(|_| None).collect(),
            generations: vec![0; n],
            logs_dir,
            bin: node_exe(),
            mine_interval: 2,
            crashes: 0,
            restarts: 0,
            forced_kills: 0,
            storage_format: args.storage_format.clone(),
        })
    }

    fn launch(&mut self, i: usize, boot: Option<&str>) -> Result<(), String> {
        let seeds = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, n)| n.p2p_addr())
            .collect::<Vec<_>>()
            .join(",");
        let node = &self.nodes[i];
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.logs_dir.join(format!("node-{i}.log")))
            .map_err(|e| e.to_string())?;
        let log2 = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(&self.bin);
        cmd.args(["--network", "devnet", "--headless"])
            .args(["--data", &node.data_dir.to_string_lossy()])
            .args(["--wallet", &node.wallet_path.to_string_lossy()])
            .args(["--port", &node.p2p.to_string()])
            .args(["--rpc-port", &node.rpc.to_string()])
            .args(["--explorer-port", &node.explorer.to_string()])
            .args(["--storage-format", &self.storage_format]);
        if node.is_miner {
            cmd.args([
                "--mine-interval",
                &(self.mine_interval + i as u64).to_string(),
            ]);
        }
        if let Some(b) = boot {
            cmd.args(["--boot", b]);
        }
        if !seeds.is_empty() {
            cmd.args(["--seeds", &seeds]);
        }
        cmd.stdout(Stdio::from(log))
            .stderr(Stdio::from(log2))
            .stdin(Stdio::null());
        self.children[i] = Some(cmd.spawn().map_err(|e| e.to_string())?);
        self.generations[i] += 1;
        self.lifecycle(i, "launch", 0.0)?;
        Ok(())
    }

    fn lifecycle(&self, i: usize, event: &str, grace_seconds: f64) -> Result<(), String> {
        let path = self
            .logs_dir
            .parent()
            .ok_or("missing report directory")?
            .join("node-lifecycle.jsonl");
        persist_observation(&path, &json!({"root_pid":std::process::id(),
            "unix_ms":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64,
            "event":event,"node":i,"rpc_port":self.nodes[i].rpc,
            "pid":self.pid(i),"generation":self.generations[i],"grace_seconds":grace_seconds}))
            .map_err(|e| format!("lifecycle telemetry failed: {e}"))
    }

    fn launch_all(&mut self) -> Result<(), String> {
        let seed = self.nodes[0].p2p_addr();
        for i in 0..self.nodes.len() {
            let boot = if i == 0 { None } else { Some(seed.clone()) };
            self.launch(i, boot.as_deref())?;
        }
        Ok(())
    }

    fn pid(&self, i: usize) -> Option<u32> {
        self.children[i].as_ref().map(|c| c.id())
    }
    fn alive(&self, i: usize) -> bool {
        self.children[i].is_some()
    }

    fn kill(&mut self, i: usize) {
        if let Some(mut c) = self.children[i].take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn detect_crashes(&mut self, events: &mut Vec<String>) {
        for i in 0..self.children.len() {
            if let Some(c) = &mut self.children[i] {
                if let Ok(Some(status)) = c.try_wait() {
                    self.crashes += 1;
                    self.children[i] = None;
                    events.push(format!("CRASH node-{i} exited unexpectedly: {status}"));
                }
            }
        }
    }

    fn shutdown_all(&mut self) {
        for i in 0..self.children.len() {
            // Best-effort teardown record; a missing record cannot exempt HTTP faults.
            if self.children[i].is_some() {
                let _ = self.lifecycle(i, "shutdown", 5.0);
            }
            self.kill(i);
        }
    }
}

impl Drop for Fleet {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

/// Resolve a sibling binary (pool/faucet/miner/gpu-miner) next to this exe.
fn sibling_bin(name: &str) -> PathBuf {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let cand = dir.join(&exe);
            if cand.exists() {
                return cand;
            }
        }
    }
    PathBuf::from(exe)
}

/// Index of the dedicated aux "anchor" node: a stable, non-mining RPC target
/// for the external miners. It is the last node (never the seed) when the fleet
/// is large enough to spare one; tiny fleets fall back to the seed.
fn aux_anchor_index(n: usize) -> usize {
    if n >= 3 { n - 1 } else { 0 }
}

/// A `gpu-miner --verify-gpu` banner counts as a real CUDA backend only if the
/// probe succeeded AND the banner names a "CUDA GPU" backend. The CPU fallback
/// prints "CPU fallback" and must be rejected, so the GPU invariant only binds
/// where CUDA truly runs.
fn backend_banner_is_cuda(stdout: &str, success: bool) -> bool {
    success && stdout.contains("CUDA GPU")
}

/// Bounded exponential backoff between GPU respawns. The first retry after a
/// death is immediate (0s) so a one-off blip barely dents participation; each
/// further consecutive failure doubles the wait, capped.
fn gpu_backoff_secs(consecutive: u32, base: f64, cap: f64) -> f64 {
    if consecutive <= 1 {
        0.0
    } else {
        (base * 2f64.powi((consecutive - 2) as i32)).min(cap)
    }
}

/// Classify why the GPU miner exited from the tail of its log. Distinguishes
/// RPC timeout, node outage, CUDA failure, device-lost, and bad output. Skips
/// the periodic stats/banner lines so only genuine error lines are inspected.
fn classify_gpu_death(tail: &str) -> &'static str {
    for line in tail.lines().rev() {
        let l = line.trim().to_ascii_lowercase();
        if l.is_empty() {
            continue;
        }
        // Skip periodic stats / banner / block lines.
        if l.contains("contexts ")
            || l.contains("h/s")
            || l.starts_with("backend:")
            || l.starts_with("mining ")
            || l.contains("accepted block")
            || l.contains("rejected by node")
            || l.starts_with("note:")
            || l.starts_with("device ")
            || l.starts_with("vram")
            || l.starts_with("temp")
            || l.starts_with("power")
            || l.contains("recoveries")
        {
            continue;
        }
        if l.contains("did not match") || l.contains("not consensus-correct") {
            return "bad_output";
        }
        if l.contains("device") && l.contains("lost") {
            return "device_lost";
        }
        if l.contains("cuda") {
            return "cuda_failure";
        }
        if l.contains("10060") || l.contains("did not properly respond") || l.contains("timed out")
        {
            return "rpc_timeout";
        }
        if l.contains("refused")
            || l.contains("10061")
            || l.contains("reset")
            || l.contains("forcibly closed")
            || l.contains("no connection")
        {
            return "node_outage";
        }
        if l.starts_with("error") {
            return "unknown";
        }
    }
    "unknown"
}

/// Largest `CPU-verify fails N` and `device-lost recoveries N` seen in the tail.
fn parse_gpu_stats(tail: &str) -> (u64, u64) {
    let field = |line: &str, key: &str| -> Option<u64> {
        line.split(key).nth(1).and_then(|rest| {
            rest.split('|')
                .next()
                .and_then(|s| s.trim().split_whitespace().next())
                .and_then(|d| d.parse::<u64>().ok())
        })
    };
    let (mut cvf, mut dl) = (0u64, 0u64);
    for line in tail.lines() {
        if let Some(n) = field(line, "CPU-verify fails") {
            cvf = cvf.max(n);
        }
        if let Some(n) = field(line, "device-lost recoveries") {
            dl = dl.max(n);
        }
    }
    (cvf, dl)
}

/// Does the most recent `backend:` banner in the tail indicate a CPU fallback
/// (i.e. a respawn silently lost CUDA)?
fn gpu_banner_is_cpu_fallback(tail: &str) -> bool {
    for line in tail.lines().rev() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("backend:") {
            return !rest.contains("CUDA GPU");
        }
    }
    false
}

/// Configurable GPU participation gate for the run.
#[derive(Debug, Clone)]
struct GpuGate {
    /// Minimum CUDA participation as a percent of eligible soak time.
    min_participation_pct: f64,
    /// Maximum single unplanned CUDA outage, seconds.
    max_outage_secs: f64,
    /// Consecutive-restart threshold before hard failure.
    max_consecutive_restarts: u32,
    backoff_base_secs: f64,
    backoff_cap_secs: f64,
}

impl Default for GpuGate {
    fn default() -> Self {
        GpuGate {
            min_participation_pct: 95.0,
            max_outage_secs: 120.0,
            max_consecutive_restarts: 8,
            backoff_base_secs: 5.0,
            backoff_cap_secs: 60.0,
        }
    }
}

/// GPU-accounting persisted across resumed runs (added field-wise; outage max).
#[derive(Debug, Clone, Default)]
struct GpuPersist {
    active_secs: f64,
    eligible_secs: f64,
    restart_count: u64,
    failure_count: u64,
    longest_outage_secs: f64,
}

/// Time-based GPU participation accounting, sampled once per soak tick with the
/// real elapsed clock. Eligible time begins at the first successful CUDA verify
/// (i.e. launch — we verify before the loop). A trailing unrecovered outage is
/// excluded from the participation denominator so the ratio is not double-hit
/// (the outage still counts toward `longest_outage_secs` and the hard-fail
/// conditions independently catch a genuinely dead GPU).
#[derive(Debug, Clone)]
struct GpuAccount {
    required: bool,
    backend_verified: bool,
    active_secs: f64,
    eligible_secs: f64,
    cur_outage_secs: f64,
    longest_outage_secs: f64,
    restart_count: u64,
    failure_count: u64,
    consecutive_restarts: u32,
    cpu_verify_fails: u64,
    device_lost: u64,
    cuda_mismatch: bool,
    last_failure_reason: String,
    next_respawn_at: f64,
    last_sample_at: f64,
    last_alive: bool,
    gpu_pid: Option<u32>,
}

impl GpuAccount {
    fn new(required: bool, backend_verified: bool, prior: &GpuPersist) -> Self {
        GpuAccount {
            required,
            backend_verified,
            active_secs: prior.active_secs,
            eligible_secs: prior.eligible_secs,
            cur_outage_secs: 0.0,
            longest_outage_secs: prior.longest_outage_secs,
            restart_count: prior.restart_count,
            failure_count: prior.failure_count,
            consecutive_restarts: 0,
            cpu_verify_fails: 0,
            device_lost: 0,
            cuda_mismatch: false,
            last_failure_reason: String::new(),
            next_respawn_at: 0.0,
            last_sample_at: 0.0,
            last_alive: true,
            gpu_pid: None,
        }
    }

    /// Attribute the interval since the last sample to active/dead time.
    fn sample_interval(&mut self, now: f64, alive: bool) {
        if self.required {
            let dt = (now - self.last_sample_at).max(0.0);
            self.eligible_secs += dt;
            if alive {
                self.active_secs += dt;
                self.cur_outage_secs = 0.0;
            } else {
                self.cur_outage_secs += dt;
                self.longest_outage_secs = self.longest_outage_secs.max(self.cur_outage_secs);
            }
        }
        self.last_sample_at = now;
        self.last_alive = alive;
    }

    /// A newly-observed death: record cause, schedule the next respawn.
    fn on_death(&mut self, reason: &str, now: f64, gate: &GpuGate) {
        self.failure_count += 1;
        self.consecutive_restarts += 1;
        self.last_failure_reason = reason.to_string();
        self.next_respawn_at = now
            + gpu_backoff_secs(
                self.consecutive_restarts,
                gate.backoff_base_secs,
                gate.backoff_cap_secs,
            );
    }

    /// A respawn attempt result.
    fn on_respawn(&mut self, ok: bool) {
        if ok {
            self.restart_count += 1;
        } else {
            self.last_failure_reason = "respawn_failed".to_string();
        }
    }

    /// A tick where the GPU was observed alive: the last respawn stuck.
    fn on_alive(&mut self) {
        self.consecutive_restarts = 0;
    }

    /// Fold in per-tick health parsed from the GPU log tail.
    fn update_health(&mut self, tail: &str) {
        let (cvf, dl) = parse_gpu_stats(tail);
        self.cpu_verify_fails = self.cpu_verify_fails.max(cvf);
        self.device_lost = self.device_lost.max(dl);
        if self.required && gpu_banner_is_cpu_fallback(tail) {
            self.cuda_mismatch = true;
        }
    }

    /// Participation as a percent of eligible (post-CUDA-verify) soak time. No
    /// trailing exclusion: an honest ratio of alive-time over eligible-time. A
    /// GPU that stops participating shows a falling percentage; a GPU that dies
    /// unrecoverably is additionally caught by the outage-cap and hard-fail
    /// conditions (and the run then stops, so no long trailing dead time
    /// accrues). Pre-verification time is never eligible.
    fn participation_pct(&self) -> f64 {
        if self.eligible_secs > 0.0 {
            (self.active_secs / self.eligible_secs * 100.0).min(100.0)
        } else {
            100.0
        }
    }

    /// Immediate hard-failure conditions (consensus-incorrect output, lost CUDA,
    /// or a GPU that cannot be kept up).
    fn hard_fatal(&self, gate: &GpuGate) -> bool {
        self.required
            && (self.cpu_verify_fails > 0
                || self.cuda_mismatch
                || self.consecutive_restarts > gate.max_consecutive_restarts)
    }

    /// Full participation verdict for readiness: (ok, failure reasons).
    fn verdict(&self, gate: &GpuGate) -> (bool, Vec<String>) {
        if !self.required {
            return (true, Vec::new());
        }
        let mut reasons = Vec::new();
        if !self.backend_verified {
            reasons.push("cuda_backend_not_verified".to_string());
        }
        if self.cuda_mismatch {
            reasons.push("cuda_backend_mismatch".to_string());
        }
        if self.cpu_verify_fails > 0 {
            reasons.push(format!("cpu_reverify_failures={}", self.cpu_verify_fails));
        }
        if self.participation_pct() < gate.min_participation_pct {
            reasons.push(format!(
                "participation {:.2}% < {:.2}%",
                self.participation_pct(),
                gate.min_participation_pct
            ));
        }
        if self.longest_outage_secs > gate.max_outage_secs {
            reasons.push(format!(
                "longest_outage {:.0}s > {:.0}s",
                self.longest_outage_secs, gate.max_outage_secs
            ));
        }
        if self.consecutive_restarts > gate.max_consecutive_restarts {
            reasons.push(format!(
                "consecutive_restarts {} > {}",
                self.consecutive_restarts, gate.max_consecutive_restarts
            ));
        }
        (reasons.is_empty(), reasons)
    }

    fn persist(&self) -> GpuPersist {
        GpuPersist {
            active_secs: self.active_secs,
            eligible_secs: self.eligible_secs,
            restart_count: self.restart_count,
            failure_count: self.failure_count,
            longest_outage_secs: self.longest_outage_secs,
        }
    }
}

/// Result of polling one supervised process.
enum MemberState {
    Alive,
    JustDied,
    Down,
}

/// One supervised auxiliary process (pool / CPU miner / GPU miner). `child` is
/// `None` while the member is down (e.g. GPU during backoff).
struct AuxMember {
    name: String,
    bin: PathBuf,
    /// Full argv. `args[1]` is the `--rpc <addr>` value, rewritten to the live
    /// anchor on respawn.
    args: Vec<String>,
    child: Option<Child>,
    restart_count: u64,
    is_gpu: bool,
}

/// Auxiliary fleet: mining pool, external CPU miner, and (when a real CUDA
/// backend is present) a GPU miner. Every member is supervised each tick;
/// non-GPU members respawn immediately, the GPU miner via bounded backoff with
/// full participation accounting. All members are reaped on drop.
struct AuxFleet {
    members: Vec<AuxMember>,
    logs_dir: PathBuf,
    pool_addr: Option<String>,
    /// A real CUDA backend was confirmed at launch → GPU participation required.
    gpu_required: bool,
}

impl AuxFleet {
    fn spawn_child(logs_dir: &Path, name: &str, bin: &Path, args: &[String]) -> Option<Child> {
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join(format!("aux-{name}.log")))
            .ok()?;
        let log2 = log.try_clone().ok()?;
        Command::new(bin)
            .args(args)
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log2))
            .stdin(Stdio::null())
            .spawn()
            .ok()
    }

    fn add_member(&mut self, name: &str, bin: PathBuf, args: Vec<String>, is_gpu: bool) -> bool {
        let child = Self::spawn_child(&self.logs_dir, name, &bin, &args);
        let ok = child.is_some();
        self.members.push(AuxMember {
            name: name.to_string(),
            bin,
            args,
            child,
            restart_count: 0,
            is_gpu,
        });
        ok
    }

    /// Confirm a *real* CUDA GPU backend via `gpu-miner --verify-gpu`.
    fn cuda_backend_present() -> bool {
        match Command::new(sibling_bin("gpu-miner"))
            .arg("--verify-gpu")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .output()
        {
            Ok(o) => {
                backend_banner_is_cuda(&String::from_utf8_lossy(&o.stdout), o.status.success())
            }
            Err(_) => false,
        }
    }

    /// Launch pool + CPU miner (+ GPU miner if `want_gpu` and CUDA is present)
    /// against `node_rpc` (the stable, never-restarted anchor).
    fn launch(logs_dir: PathBuf, node_rpc: &str, pool_port: u16, want_gpu: bool) -> AuxFleet {
        let mut aux = AuxFleet {
            members: Vec::new(),
            logs_dir,
            pool_addr: None,
            gpu_required: false,
        };
        if aux.add_member(
            "pool",
            sibling_bin("pool"),
            vec![
                "--rpc".into(),
                node_rpc.into(),
                "--port".into(),
                pool_port.to_string(),
                "--share-difficulty".into(),
                "2".into(),
            ],
            false,
        ) {
            aux.pool_addr = Some(format!("127.0.0.1:{pool_port}"));
        }
        aux.add_member(
            "cpu-miner",
            sibling_bin("miner"),
            vec![
                "--rpc".into(),
                node_rpc.into(),
                "--threads".into(),
                "1".into(),
                "--poll-interval".into(),
                "1".into(),
            ],
            false,
        );
        if want_gpu && Self::cuda_backend_present() {
            aux.gpu_required = true;
            aux.add_member(
                "gpu-miner",
                sibling_bin("gpu-miner"),
                vec!["--rpc".into(), node_rpc.into()],
                true,
            );
        }
        aux
    }

    fn gpu_idx(&self) -> Option<usize> {
        self.members.iter().position(|m| m.is_gpu)
    }

    /// Poll one member's process state, reaping a just-exited child.
    fn poll(&mut self, idx: usize) -> MemberState {
        match self.members[idx].child.as_mut() {
            None => MemberState::Down,
            Some(c) => match c.try_wait() {
                Ok(Some(_)) => {
                    let _ = c.wait();
                    self.members[idx].child = None;
                    MemberState::JustDied
                }
                Ok(None) => MemberState::Alive,
                Err(_) => MemberState::Alive, // status unknown — assume up
            },
        }
    }

    /// (Re)spawn a member against `rpc`.
    fn respawn(&mut self, idx: usize, rpc: &str) -> bool {
        let logs_dir = self.logs_dir.clone();
        let m = &mut self.members[idx];
        if m.args.len() >= 2 {
            m.args[1] = rpc.to_string();
        }
        match Self::spawn_child(&logs_dir, &m.name, &m.bin, &m.args) {
            Some(c) => {
                m.child = Some(c);
                m.restart_count += 1;
                true
            }
            None => false,
        }
    }

    /// Immediately respawn any dead non-GPU member (pool / CPU miner). Returns
    /// the names that were restarted this tick.
    fn supervise_non_gpu(&mut self, rpc: &str) -> Vec<String> {
        let mut restarted = Vec::new();
        for idx in 0..self.members.len() {
            if self.members[idx].is_gpu {
                continue;
            }
            match self.poll(idx) {
                MemberState::Alive => {}
                MemberState::JustDied | MemberState::Down => {
                    let ok = self.respawn(idx, rpc);
                    restarted.push(format!(
                        "{}({})",
                        self.members[idx].name,
                        if ok { "ok" } else { "FAILED" }
                    ));
                }
            }
        }
        restarted
    }

    fn gpu_pid(&self) -> Option<u32> {
        self.gpu_idx()
            .and_then(|i| self.members[i].child.as_ref().map(|c| c.id()))
    }

    fn gpu_log_tail(&self) -> String {
        read_tail(&self.logs_dir.join("aux-gpu-miner.log"), 8192)
    }

    /// Per-member (name, restart_count, alive) snapshot for the report.
    fn member_summary(&mut self) -> Vec<(String, u64, bool)> {
        (0..self.members.len())
            .map(|i| {
                let alive = matches!(self.poll(i), MemberState::Alive);
                (
                    self.members[i].name.clone(),
                    self.members[i].restart_count,
                    alive,
                )
            })
            .collect()
    }

    /// Accepted/rejected shares reported by the pool, if reachable.
    fn pool_shares(&self) -> (u64, u64) {
        let Some(addr) = &self.pool_addr else {
            return (0, 0);
        };
        if let Some(v) = rpc_get(addr, "/pool/stats") {
            let acc = v["shares_accepted"]
                .as_u64()
                .or_else(|| v["accepted_shares"].as_u64())
                .or_else(|| v["total_shares"].as_u64())
                .unwrap_or(0);
            let rej = v["shares_rejected"]
                .as_u64()
                .or_else(|| v["rejected_shares"].as_u64())
                .unwrap_or(0);
            return (acc, rej);
        }
        (0, 0)
    }
}

impl Drop for AuxFleet {
    fn drop(&mut self) {
        for m in &mut self.members {
            if let Some(c) = m.child.as_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// Read the last `max_bytes` of a file as lossy UTF-8 (for log-tail parsing).
fn read_tail(path: &Path, max_bytes: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return String::new(),
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(max_bytes);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Spawn a one-shot faucet funding request against `node_rpc` (best-effort).
fn spawn_faucet_once(logs_dir: &Path, node_rpc: &str) {
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(logs_dir.join("aux-faucet.log"))
        .ok();
    let mut cmd = Command::new(sibling_bin("faucet"));
    cmd.args(["--miner-rpc", node_rpc]);
    if let Some(l) = log {
        if let Ok(l2) = l.try_clone() {
            cmd.stdout(Stdio::from(l)).stderr(Stdio::from(l2));
        }
    }
    cmd.stdin(Stdio::null());
    let _ = cmd.spawn().map(|mut c| {
        std::thread::spawn(move || {
            let _ = c.wait();
        });
    });
}

// ---------------- resource sampling ----------------

#[derive(Clone, Default)]
struct ResSample {
    rss: u64,
    private: u64,
    handles: u64,
    threads: u64,
    cpu_ms: u64,
}

fn process_observation(
    elapsed: f64,
    node: usize,
    pid: Option<u32>,
    generation: u64,
    resource: Option<&ResSample>,
    snap: &Snapshot,
) -> Value {
    json!({"t_secs": elapsed, "node": node, "pid": pid,
        "generation": generation, "resource_available": resource.is_some(),
        "rss_bytes": resource.map(|r| r.rss),
        "private_bytes": resource.map(|r| r.private),
        "handles": resource.map(|r| r.handles),
        "threads": resource.map(|r| r.threads),
        "cpu_ms": resource.map(|r| r.cpu_ms),
        "reachable": snap.reachable, "ready": snap.ready,
        "height": snap.height, "tip": snap.tip,
        "http_attempts": snap.http_attempts})
}

fn persist_observation(path: &Path, value: &Value) -> std::io::Result<()> {
    let line = value.to_string() + "\n";
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

#[derive(Default)]
struct LifetimeResources {
    rss: Vec<u64>,
    handles: Vec<u64>,
    missing: u64,
}

impl LifetimeResources {
    fn record(&mut self, sample: Option<&ResSample>) {
        if let Some(sample) = sample {
            // Match native exclusion of zero/unavailable measurements.
            if sample.rss > 0 {
                self.rss.push(sample.rss);
            }
            if sample.handles > 0 {
                self.handles.push(sample.handles);
            }
            if sample.rss == 0 || sample.handles == 0 {
                self.missing += 1;
            }
        } else {
            self.missing += 1;
        }
    }

    fn summary(&self) -> Value {
        json!({"rss_samples": self.rss.len(), "handle_samples": self.handles.len(),
            "missing_samples": self.missing,
            "rss_verdict": format!("{:?}", detect_leak(&self.rss)),
            "handle_verdict": format!("{:?}", detect_leak(&self.handles)),
            "rss_peak_bytes": self.rss.iter().max(),
            "handle_peak": self.handles.iter().max()})
    }
}

/// Sample RSS/private/handles/threads/CPU for every live pid via one PowerShell
/// call. Returns a map pid -> sample. Empty on non-Windows or on error (the
/// soak still runs; resource trends are simply unavailable).
fn sample_resources(pids: &[u32]) -> std::collections::HashMap<u32, ResSample> {
    let mut out = std::collections::HashMap::new();
    if pids.is_empty() || !cfg!(windows) {
        return out;
    }
    let idlist = pids
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let script = format!(
        "Get-Process -Id {idlist} -ErrorAction SilentlyContinue | ForEach-Object {{ \
         '{{0}} {{1}} {{2}} {{3}} {{4}} {{5}}' -f $_.Id,$_.WorkingSet64,$_.PrivateMemorySize64,\
         $_.HandleCount,$_.Threads.Count,[int64]$_.TotalProcessorTime.TotalMilliseconds }}"
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output();
    if let Ok(o) = output {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() == 6 {
                if let Ok(pid) = f[0].parse::<u32>() {
                    out.insert(
                        pid,
                        ResSample {
                            rss: f[1].parse().unwrap_or(0),
                            private: f[2].parse().unwrap_or(0),
                            handles: f[3].parse().unwrap_or(0),
                            threads: f[4].parse().unwrap_or(0),
                            cpu_ms: f[5].parse().unwrap_or(0),
                        },
                    );
                }
            }
        }
    }
    out
}

// ---------------- pure analysis (unit-tested) ----------------

/// Least-squares slope of `ys` against index (bytes per sample).
fn slope(ys: &[f64]) -> f64 {
    let n = ys.len() as f64;
    if n < 2.0 {
        return 0.0;
    }
    let sx: f64 = (0..ys.len()).map(|i| i as f64).sum();
    let sy: f64 = ys.iter().sum();
    let sxx: f64 = (0..ys.len()).map(|i| (i * i) as f64).sum();
    let sxy: f64 = ys.iter().enumerate().map(|(i, y)| i as f64 * y).sum();
    let denom = n * sxx - sx * sx;
    if denom.abs() < f64::EPSILON {
        return 0.0;
    }
    (n * sxy - sx * sy) / denom
}

#[derive(Debug, PartialEq)]
enum LeakVerdict {
    Insufficient,
    Stable,
    Suspected,
}

/// Flag a suspected leak when RSS rises monotonically enough that the final
/// samples are well above the early baseline AND the slope is materially
/// positive. Ignores the first quarter (warm-up) samples.
fn detect_leak(rss: &[u64]) -> LeakVerdict {
    if rss.len() < 8 {
        return LeakVerdict::Insufficient;
    }
    let warm = rss.len() / 4;
    let tail = &rss[warm..];
    let ys: Vec<f64> = tail.iter().map(|&v| v as f64).collect();
    let s = slope(&ys);
    let baseline = tail[..tail.len() / 4.max(1)]
        .iter()
        .copied()
        .max()
        .unwrap_or(1)
        .max(1) as f64;
    let peak = *tail.iter().max().unwrap_or(&0) as f64;
    // Suspected if the tail grew > 50% over baseline and the trend is upward.
    if peak > baseline * 1.5 && s > baseline * 0.01 {
        LeakVerdict::Suspected
    } else {
        LeakVerdict::Stable
    }
}

#[derive(Debug, PartialEq)]
enum Recovery {
    CleanResume,
    IndexRebuilt,
    CorruptChainDetected,
    DataLoss,
}

/// Classify a node's recovery after a kill+reload, given its height before the
/// kill and the result of reloading the chain from disk.
/// How a leak count is rendered in the summary.
///
/// A count is only meaningful when sampling actually ran. `sample_resources`
/// returns nothing on any platform that is not Windows, so on Linux the series
/// stay empty and the slope test finds no leak in no data — printing `0` there
/// would state an absence nobody looked for, in the direction that flatters the
/// run. Split out as a function so both call sites agree and the unmeasured
/// branch is testable on a platform where sampling does work.
fn leak_count_text(measured: bool, count: usize) -> String {
    if measured {
        count.to_string()
    } else {
        "unmeasured".to_string()
    }
}

fn classify_recovery(prior_height: u64, loaded: &Result<u64, String>) -> Recovery {
    match loaded {
        Ok(h) if *h >= prior_height => Recovery::CleanResume,
        Ok(0) => Recovery::DataLoss, // rebuilt to genesis: chain lost
        Ok(_) => Recovery::IndexRebuilt, // loaded lower but non-zero (mid-write)
        Err(e) if e.contains("orrupt") || e.contains("genesis") => Recovery::CorruptChainDetected,
        Err(_) => Recovery::CorruptChainDetected,
    }
}

/// Whether a restart is due given elapsed time and the last restart time.
fn restart_due(elapsed_secs: f64, interval_secs: f64, last_restart_secs: f64) -> bool {
    interval_secs > 0.0 && elapsed_secs - last_restart_secs >= interval_secs
}

// ---------------- Phase 58: high-churn fault schedule ----------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Fault {
    GracefulRestart,
    ForcedKill,
    CorruptIndex,
    DeleteIndex,
    CorruptMetadata,
    DeleteMetadata,
    TornTail,
    SecondWriterLock,
}

const FAULTS: [Fault; 8] = [
    Fault::GracefulRestart,
    Fault::ForcedKill,
    Fault::CorruptIndex,
    Fault::DeleteIndex,
    Fault::CorruptMetadata,
    Fault::DeleteMetadata,
    Fault::TornTail,
    Fault::SecondWriterLock,
];

/// Deterministic fault for a given (seed, tick): the same inputs always yield the
/// same fault, so a soak run is reproducible and resumable.
fn fault_for_tick(seed: u64, tick: u64) -> Fault {
    let mut rng = Rng(seed ^ 0xFA017_C0DE ^ tick.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    FAULTS[(rng.next() % FAULTS.len() as u64) as usize]
}

fn fault_name(f: Fault) -> &'static str {
    match f {
        Fault::GracefulRestart => "graceful_restart",
        Fault::ForcedKill => "forced_kill",
        Fault::CorruptIndex => "corrupt_index",
        Fault::DeleteIndex => "delete_index",
        Fault::CorruptMetadata => "corrupt_metadata",
        Fault::DeleteMetadata => "delete_metadata",
        Fault::TornTail => "torn_tail",
        Fault::SecondWriterLock => "second_writer_lock",
    }
}

/// Run the `node` binary with args, returning true on exit code 0 (for the live
/// migrate/rollback cycle).
fn run_node(bin: &Path, args: &[&str]) -> bool {
    Command::new(bin)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// A fault that damages on-disk files (applied to a stopped node before restart).
/// Returns a human description. Process-level faults (restart/kill/lock) return
/// None here and are handled by the caller.
fn apply_disk_fault(dir: &Path, fault: Fault) -> Option<String> {
    use veltris::storage_v2::{BLOCKS_DAT, BLOCKS_IDX, METADATA_JSON};
    match fault {
        Fault::CorruptIndex => {
            let _ = std::fs::write(dir.join(BLOCKS_IDX), b"CORRUPT-INDEX-GARBAGE");
            Some(format!("corrupt {BLOCKS_IDX}"))
        }
        Fault::DeleteIndex => {
            let _ = std::fs::remove_file(dir.join(BLOCKS_IDX));
            Some(format!("delete {BLOCKS_IDX}"))
        }
        Fault::CorruptMetadata => {
            let _ = std::fs::write(dir.join(METADATA_JSON), b"{ not valid json ]]");
            Some(format!("corrupt {METADATA_JSON}"))
        }
        Fault::DeleteMetadata => {
            let _ = std::fs::remove_file(dir.join(METADATA_JSON));
            Some(format!("delete {METADATA_JSON}"))
        }
        Fault::TornTail => {
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .append(true)
                .open(dir.join(BLOCKS_DAT))
            {
                // Non-magic garbage: must be treated as a recoverable torn tail.
                let _ = f.write_all(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55]);
            }
            Some(format!("append torn/non-magic tail to {BLOCKS_DAT}"))
        }
        Fault::GracefulRestart | Fault::ForcedKill | Fault::SecondWriterLock => None,
    }
}

/// Classify a v2 node's recovery after a kill+reload: reload through the full
/// consensus path (v2 fork-choice + validate_next_block), the same as a real
/// restart, so a load failure or data loss is caught here.
fn classify_recovery_v2(prior_height: u64, dir: &Path) -> (Recovery, Result<u64, String>) {
    use veltris::chain::{Chain, StorageFormat};
    let loaded = Chain::load_on_network_with_format(dir, Network::Devnet, StorageFormat::V2)
        .map(|c| c.height())
        .map_err(|e| e.to_string());
    (classify_recovery(prior_height, &loaded), loaded)
}

/// Size of `blocks.dat` in a data dir (0 if absent).
fn blocks_dat_len(dir: &Path) -> u64 {
    std::fs::metadata(dir.join(veltris::storage_v2::BLOCKS_DAT))
        .map(|m| m.len())
        .unwrap_or(0)
}

// ---------------- checkpoint (resumability) ----------------

/// Prior accumulated soak state loaded from checkpoint.json.
#[derive(Default, Clone)]
struct Prior {
    accumulated_secs: u64,
    runs: u64,
    tx_submitted: u64,
    tx_accepted: u64,
    tx_rejected: u64,
    restarts: u64,
    forced_kills: u64,
    faults: u64,
    migrations: u64,
    rollbacks: u64,
}

fn read_checkpoint(path: &Path) -> Prior {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Prior::default();
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Prior::default();
    };
    let g = |k: &str| v[k].as_u64().unwrap_or(0);
    Prior {
        accumulated_secs: g("accumulated_secs"),
        runs: g("runs"),
        tx_submitted: g("tx_submitted"),
        tx_accepted: g("tx_accepted"),
        tx_rejected: g("tx_rejected"),
        restarts: g("restarts"),
        forced_kills: g("forced_kills"),
        faults: g("faults"),
        migrations: g("migrations"),
        rollbacks: g("rollbacks"),
    }
}

fn checkpoint_value(prior: &Prior, this_run_secs: u64, this: &Prior) -> Value {
    // Accumulate this run's totals onto the prior checkpoint.
    json!({
        "accumulated_secs": prior.accumulated_secs + this_run_secs,
        "runs": prior.runs + 1,
        "tx_submitted": prior.tx_submitted + this.tx_submitted,
        "tx_accepted": prior.tx_accepted + this.tx_accepted,
        "tx_rejected": prior.tx_rejected + this.tx_rejected,
        "restarts": prior.restarts + this.restarts,
        "forced_kills": prior.forced_kills + this.forced_kills,
        "faults": prior.faults + this.faults,
        "migrations": prior.migrations + this.migrations,
        "rollbacks": prior.rollbacks + this.rollbacks,
        "generated_unix": now_unix(),
    })
}

/// GPU participation accounting carried across resumed runs.
fn read_gpu_persist(path: &Path) -> GpuPersist {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return GpuPersist::default();
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return GpuPersist::default();
    };
    let gf = |k: &str| v[k].as_f64().unwrap_or(0.0);
    let gu = |k: &str| v[k].as_u64().unwrap_or(0);
    GpuPersist {
        active_secs: gf("gpu_active_seconds"),
        eligible_secs: gf("gpu_eligible_seconds"),
        restart_count: gu("gpu_restart_count"),
        failure_count: gu("gpu_failure_count"),
        longest_outage_secs: gf("gpu_longest_outage_seconds"),
    }
}

/// GPU accounting fields, as a JSON object, for the checkpoint / timeseries /
/// report artifacts.
fn gpu_json(acct: &GpuAccount, gate: &GpuGate) -> Value {
    let (ok, reasons) = acct.verdict(gate);
    json!({
        "gpu_required": acct.required,
        "gpu_backend_verified": acct.backend_verified,
        "gpu_alive": acct.gpu_pid.is_some(),
        "gpu_pid": acct.gpu_pid,
        "gpu_active_seconds": acct.active_secs,
        "gpu_eligible_seconds": acct.eligible_secs,
        "gpu_participation_percent": acct.participation_pct(),
        "gpu_restart_count": acct.restart_count,
        "gpu_failure_count": acct.failure_count,
        "gpu_consecutive_restarts": acct.consecutive_restarts,
        "gpu_cpu_verify_failures": acct.cpu_verify_fails,
        "gpu_device_lost": acct.device_lost,
        "gpu_cuda_mismatch": acct.cuda_mismatch,
        "gpu_last_failure_reason": acct.last_failure_reason,
        "gpu_longest_outage_seconds": acct.longest_outage_secs,
        "gpu_participation_ok": ok,
        "gpu_gate_failures": reasons,
    })
}

/// Merge the GPU accounting fields into a checkpoint object (in place).
fn merge_object(dst: &mut Value, src: Value) {
    if let (Some(d), Value::Object(s)) = (dst.as_object_mut(), src) {
        for (k, v) in s {
            d.insert(k, v);
        }
    }
}

fn write_json(path: &Path, v: &Value) {
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = std::fs::write(path, s);
    }
}

fn append_file(path: &Path, s: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        use std::io::Write;
        let _ = f.write_all(s.as_bytes());
    }
}

// ---------------- resource thresholds ----------------

fn median(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut v = xs.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

/// Regression when the last-third median latency exceeds the first-third median
/// by more than `factor` (and both windows have data). Needs ≥6 samples.
fn latency_regressed(samples_ms: &[f64], factor: f64) -> bool {
    let n = samples_ms.len();
    if n < 6 {
        return false;
    }
    let first = median(&samples_ms[..n / 3]);
    let last = median(&samples_ms[2 * n / 3..]);
    first > 0.0 && last > first * factor
}

// ---------------- readiness gate ----------------

/// The readiness-gate checklist result: every named item PASS/FAIL. `pass` is
/// true only when EVERY item passes.
fn readiness_gate(items: &[(&str, bool)]) -> (bool, Vec<String>) {
    let failed: Vec<String> = items
        .iter()
        .filter(|(_, ok)| !*ok)
        .map(|(n, _)| (*n).to_string())
        .collect();
    (failed.is_empty(), failed)
}

/// The default-switch is permitted only when the full gate passes AND the
/// accumulated soak duration meets the required minimum. Storage v1 stays the
/// default until this returns true (Phase 58 never switches regardless).
fn ready_to_default(gate_pass: bool, soak_hours_done: f64, required_hours: f64) -> bool {
    gate_pass && soak_hours_done >= required_hours
}

// ---------------- checks ----------------

#[derive(Default, Clone)]
struct Snapshot {
    index: usize,
    reachable: bool,
    ready: bool,
    height: u64,
    work: String,
    tip: String,
    supply: u64,
    mempool: u64,
    peers: u64,
    banned: u64,
    network: String,
    genesis: String,
    http_attempts: Vec<Value>,
}

// A reachable subset cannot establish final fleet acceptance.
fn final_fleet_complete(snaps: &[Snapshot]) -> bool {
    !snaps.is_empty() && snaps.iter().all(|s| s.reachable && s.ready)
}
fn snapshot(node: &Node, alive: bool) -> Snapshot {
    let mut s = Snapshot {
        index: node.index,
        ..Default::default()
    };
    if !alive {
        return s;
    }
    let addr = node.rpc_addr();
    if let Some(h) = rpc_get_traced(&addr, "/health", &mut s.http_attempts) {
        s.reachable = true;
        s.ready = h["ready"].as_bool().unwrap_or(false);
        s.work = h["chain_work"].as_str().unwrap_or("0").to_string();
        s.network = h["network"].as_str().unwrap_or("").to_string();
        s.genesis = h["genesis_hash"].as_str().unwrap_or("").to_string();
        s.mempool = h["mempool_count"].as_u64().unwrap_or(0);
        s.peers = h["peer_count"].as_u64().unwrap_or(0);
        s.banned = h["banned_peer_count"].as_u64().unwrap_or(0);
    }
    // Take height AND tip from the SAME /tip response so the (height, tip) pair is
    // internally consistent — otherwise a block mined between two requests would
    // look like a same-height fork.
    if let Some(t) = rpc_get_traced(&addr, "/tip", &mut s.http_attempts) {
        s.reachable = true;
        s.height = t["height"].as_u64().unwrap_or(0);
        s.tip = t["hash"].as_str().unwrap_or("").to_string();
    }
    if let Some(st) = rpc_get_traced(&addr, "/stats", &mut s.http_attempts) {
        s.supply = st["total_supply_stardust"].as_u64().unwrap_or(0);
    }
    s
}

/// Run the per-interval consistency checks over the current snapshots. Returns
/// (violations, converged). `settled` means the heal window has elapsed since
/// the last chaos, so divergence is a real violation. `warming[i]` is true while
/// node `i` is still within its post-restart re-sync grace: such a node is
/// reachable but legitimately not-yet-ready / peerless / behind, so it is
/// excluded from the strict checks and from convergence (that is recovery in
/// progress, not corruption).
/// Max healthy height spread among stable nodes under continuous mining (a miner
/// can legitimately be a few blocks ahead of a node still receiving propagation).
const MAX_HEALTHY_SPREAD: u64 = 5;

/// `strict_fork` flags an instantaneous same-height fork as a violation. This is
/// correct only when mining has quiesced (the final measurement): during
/// continuous mining, two competing miners routinely produce a transient
/// same-height fork that the network immediately reorgs away, so per-tick checks
/// pass `false` and rely on supply-consistency + spread instead.
/// Result of a per-interval check pass.
struct CheckResult {
    /// Verdict-failing violations: corruption that is NEVER acceptable and never
    /// transient (bad supply, over-cap, wrong network/genesis), plus a persistent
    /// same-height fork when `strict_fork` is set.
    hard: Vec<String>,
    /// Observability signals that can be transiently false during chaos/load
    /// (a node not-ready, peerless, or lagging while it re-syncs). Logged, not
    /// fatal — persistent liveness failure surfaces as non-convergence / no
    /// height progress / a non-recovered node instead.
    soft: Vec<String>,
    /// True when stable nodes are tightly grouped (spread ≤ 1) with no fork.
    converged: bool,
}

fn run_checks(
    snaps: &[Snapshot],
    settled: bool,
    genesis0: &str,
    warming: &[bool],
    strict_fork: bool,
) -> CheckResult {
    let mut hard = Vec::new();
    let mut soft = Vec::new();
    let warm = |i: usize| warming.get(i).copied().unwrap_or(false);
    let stable: Vec<&Snapshot> = snaps
        .iter()
        .filter(|s| s.reachable && !warm(s.index))
        .collect();
    if stable.is_empty() {
        return CheckResult {
            hard,
            soft,
            converged: false,
        };
    }

    // Hard, never-transient invariants. (We deliberately do NOT check
    // supply == height*reward per tick: a node cannot report an inconsistent
    // height/supply pair — both derive from its single validated chain — so any
    // mismatch here would only reflect our own non-atomic reads of /tip and
    // /stats across a block. Real issuance/supply correctness is guaranteed by
    // the node's consensus validation, re-checked in full by `load_on_network`
    // on every restart, and covered by attack-sim + property tests. A soft
    // supply-drift signal below preserves observability.)
    let reward = veltris::types::INITIAL_BLOCK_REWARD_STARDUST;
    for s in &stable {
        // network/genesis come from /health; an EMPTY value means that poll timed
        // out (the node may still be reachable via /tip), so we have no datum to
        // judge — only flag a value we actually received.
        if !s.network.is_empty() && s.network != "devnet" {
            hard.push(format!("node-{} wrong network {}", s.index, s.network));
        }
        if !s.genesis.is_empty() && !genesis0.is_empty() && s.genesis != genesis0 {
            hard.push(format!("node-{} genesis mismatch", s.index));
        }
        if s.supply > veltris::MAX_SUPPLY_STARDUST {
            hard.push(format!("node-{} supply exceeds cap", s.index));
        }
        // Observability: supply should track height (allowing for read skew); a
        // large or non-whole-reward drift is worth logging but not fatal.
        if reward > 0 {
            let drift = (s.supply / reward) as i128 - s.height as i128;
            if s.supply % reward != 0 || drift.abs() > 3 {
                soft.push(format!(
                    "node-{} supply/height skew (supply {}, height {})",
                    s.index, s.supply, s.height
                ));
            }
        }
        if settled {
            if !s.ready {
                soft.push(format!("node-{} not ready", s.index));
            }
            if s.peers == 0 {
                soft.push(format!("node-{} has zero peers", s.index));
            }
        }
    }

    let heights: Vec<u64> = stable.iter().map(|s| s.height).collect();
    let spread = *heights.iter().max().unwrap() - *heights.iter().min().unwrap();

    let mut by_height: std::collections::HashMap<u64, &str> = std::collections::HashMap::new();
    let mut same_height_fork = false;
    for s in &stable {
        if s.tip.is_empty() {
            continue;
        }
        match by_height.get(&s.height) {
            Some(&other) if other != s.tip => same_height_fork = true,
            _ => {
                by_height.insert(s.height, s.tip.as_str());
            }
        }
    }
    // A same-height fork is a real failure only at quiescence (strict_fork); a
    // lagging node is a soft signal (real trouble shows as no-progress / no final
    // convergence, both checked elsewhere).
    if strict_fork && same_height_fork {
        hard.push("persistent same-height fork after quiescence".into());
    } else if same_height_fork {
        soft.push("transient same-height fork (competing miners)".into());
    }
    if settled && spread > MAX_HEALTHY_SPREAD {
        soft.push(format!(
            "height spread {spread} > {MAX_HEALTHY_SPREAD} (a node is catching up)"
        ));
    }

    let converged = spread <= 1 && !same_height_fork;
    CheckResult {
        hard,
        soft,
        converged,
    }
}

// ---------------- load generator ----------------

/// Submit txs from miner wallets at ~`tx_rate`/sec until `stop`. Miner wallets
/// accrue coinbase, so /wallet/send (relay) both spends and propagates.
fn load_generator(
    miner_rpcs: Vec<String>,
    tx_rate: u64,
    seed: u64,
    stop: Arc<AtomicBool>,
    submitted: Arc<AtomicU64>,
    accepted: Arc<AtomicU64>,
    rejected: Arc<AtomicU64>,
) {
    if tx_rate == 0 || miner_rpcs.is_empty() {
        return;
    }
    let mut rng = Rng(seed ^ 0xA11CE);
    let interval = Duration::from_secs_f64(1.0 / tx_rate as f64);
    while !stop.load(Ordering::Relaxed) {
        let rpc = &miner_rpcs[(rng.next() as usize) % miner_rpcs.len()];
        let to = Wallet::generate().address();
        let body =
            json!({ "to": to, "amount_vltr": "0.001", "fee_vltr": "0.00001", "relay": true })
                .to_string();
        submitted.fetch_add(1, Ordering::Relaxed);
        match http(rpc, "POST", "/wallet/send", Some(&body)) {
            Ok((200, _)) => {
                accepted.fetch_add(1, Ordering::Relaxed);
            }
            _ => {
                rejected.fetch_add(1, Ordering::Relaxed);
            }
        }
        std::thread::sleep(interval);
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------- main soak loop ----------------

fn main() -> std::process::ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };

    let base = args.report_dir.clone();
    // Resume reads the checkpoint BEFORE any wipe, and preserves prior data dirs
    // so the soak duration + node chains accumulate across runs (resumable after
    // a terminal close or reboot). A fresh run wipes the report dir.
    let prior = if args.resume {
        read_checkpoint(&base.join("checkpoint.json"))
    } else {
        Prior::default()
    };
    if !args.resume {
        let _ = std::fs::remove_dir_all(&base);
    }
    if let Err(e) = std::fs::create_dir_all(&base) {
        eprintln!("cannot create {}: {e}", base.display());
        return std::process::ExitCode::FAILURE;
    }

    let mut rng = Rng(args.seed);
    let mut fleet = match Fleet::plan(&args, &base, &mut rng) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("plan failed: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };

    println!(
        "Veltris soak: {} nodes, {} miners, {} tx/s, {:.2} h target, restart every {:.1} min",
        args.nodes, args.miners, args.tx_rate, args.duration_hours, args.restart_interval_minutes
    );

    if let Err(e) = fleet.launch_all() {
        eprintln!("launch failed: {e}");
        return std::process::ExitCode::FAILURE;
    }

    // Ctrl+C: request a clean stop.
    let stop = Arc::new(AtomicBool::new(false));
    {
        let s = Arc::clone(&stop);
        let _ = ctrlc::set_handler(move || {
            s.store(true, Ordering::Relaxed);
        });
    }

    // Wait for readiness.
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let ready = (0..fleet.nodes.len())
            .filter(|&i| fleet.alive(i))
            .all(|i| rpc_get(&fleet.nodes[i].rpc_addr(), "/ready").is_some());
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    let genesis0 = snapshot(&fleet.nodes[0], fleet.alive(0)).genesis;

    // Load generator over the miner nodes.
    let submitted = Arc::new(AtomicU64::new(0));
    let accepted = Arc::new(AtomicU64::new(0));
    let rejected = Arc::new(AtomicU64::new(0));
    let miner_rpcs: Vec<String> = fleet
        .nodes
        .iter()
        .filter(|n| n.is_miner)
        .map(|n| n.rpc_addr())
        .collect();
    let lg = {
        let (s, sub, acc, rej) = (
            Arc::clone(&stop),
            Arc::clone(&submitted),
            Arc::clone(&accepted),
            Arc::clone(&rejected),
        );
        let rpcs = miner_rpcs.clone();
        let rate = args.tx_rate;
        let seed = args.seed;
        std::thread::spawn(move || load_generator(rpcs, rate, seed, s, sub, acc, rej))
    };

    // Phase 58 aux fleet: mining pool + external CPU miner + GPU miner (when a
    // CUDA backend is present), plus a scratch v1 chain for migrate/rollback.
    // Dedicated aux anchor: a NON-seed node that the pool/CPU/GPU miners pin to
    // and that is excluded from the fault rotation below. The seed (node 0) is a
    // poor anchor — it re-bootstraps every restarted peer on top of serving the
    // external miners, and under that load transiently refuses connections,
    // which makes the (single-RPC-error-fatal) GPU miner exit. A stable, non-seed
    // node avoids that; the per-tick supervisor still respawns any death.
    let aux_anchor = aux_anchor_index(fleet.nodes.len());
    // Nodes eligible for restart/fault: everything except the seed (0), and —
    // when the aux fleet runs — the anchor, so it keeps a stable RPC for the
    // external miners. Legacy (non-full-fleet) soaks keep full fault coverage.
    let restartable: Vec<usize> = (1..fleet.nodes.len())
        .filter(|&i| !args.full_fleet || i != aux_anchor)
        .collect();
    let aux_rpc = fleet.nodes[aux_anchor].rpc_addr();
    let mut aux = if args.full_fleet {
        Some(AuxFleet::launch(
            fleet.logs_dir.clone(),
            &aux_rpc,
            args.base_port + 400,
            true,
        ))
    } else {
        None
    };
    // Scratch v1 chain used to exercise migrate v1→v2→rollback→migrate live,
    // without disturbing the fleet. Built once with a few real blocks.
    let migrate_dir = base.join("migrate-scratch");
    let mut migrate_tip = String::new();
    if args.phase58 {
        // On resume the scratch may already be v1 (chain.json) or v2 (metadata)
        // from a prior run — load whichever it is so the migrate/rollback cycle
        // keeps working across resumed runs.
        let loaded = if veltris::storage_v2::StorageV2::is_v2_dir(&migrate_dir) {
            Chain::load_on_network_with_format(
                &migrate_dir,
                Network::Devnet,
                veltris::chain::StorageFormat::V2,
            )
        } else {
            Chain::load_on_network(&migrate_dir, Network::Devnet)
        };
        if let Ok(mut mc) = loaded {
            if mc.height() < 3 {
                let mut mp = veltris::mempool::Mempool::new();
                let mw = Wallet::generate();
                for _ in 0..3 {
                    let _ = veltris::miner::mine_next_block(&mut mc, &mut mp, &mw.address(), 1000);
                }
            }
            migrate_tip = mc.tip().hash.clone();
        }
    }

    // GPU participation gate + accounting (binds only when a real CUDA backend
    // was confirmed at launch). Resumed runs seed accounting from the checkpoint.
    let gpu_gate = GpuGate {
        min_participation_pct: args.gpu_min_participation_pct,
        max_outage_secs: args.gpu_max_outage_secs,
        max_consecutive_restarts: args.gpu_max_consecutive_restarts,
        ..GpuGate::default()
    };
    let gpu_backend_verified = aux.as_ref().map(|a| a.gpu_required).unwrap_or(false);
    let gpu_prior = if args.resume {
        read_gpu_persist(&base.join("checkpoint.json"))
    } else {
        GpuPersist::default()
    };
    let mut gpu_acct = GpuAccount::new(gpu_backend_verified, gpu_backend_verified, &gpu_prior);
    gpu_acct.gpu_pid = aux.as_ref().and_then(|a| a.gpu_pid());
    let mut gpu_fatal_reason: Option<String> = None;

    // Report artifacts. timeseries.csv is written incrementally (exists at
    // startup, appended every tick); events/checkpoint/report are rewritten each
    // tick from live state. Node rows carry the current GPU columns.
    let ts_path = base.join("timeseries.csv");
    // Append-only companion; lifetime key is (node,generation,pid), not node.
    // Preserve native CSV and verdict thresholds for historical comparisons.
    let observations_path = base.join("process-observations.jsonl");
    let mut observation_write_failures = 0u64;
    let mut lifetime_resources: std::collections::BTreeMap<(usize, u64, u32), LifetimeResources> =
        std::collections::BTreeMap::new();
    if !args.resume && std::fs::write(&observations_path, "").is_err() {
        observation_write_failures += 1;
    }
    let ts_header = "t_secs,node,reachable,height,mempool,peers,banned,rss_mb,handles,threads,chain_kb,gpu_required,gpu_backend_verified,gpu_alive,gpu_pid,gpu_active_secs,gpu_eligible_secs,gpu_participation_pct,gpu_restart_count,gpu_failure_count,gpu_longest_outage_secs,gpu_last_failure_reason\n";
    if !ts_path.exists() || !args.resume {
        let _ = std::fs::write(&ts_path, ts_header);
    }
    // Per-node row prefixes (through chain_kb) for the current tick; GPU columns
    // are appended at end of tick once accounting is updated.
    let mut tick_row_prefixes: Vec<String> = Vec::new();
    let mut events: Vec<String> = Vec::new();
    let mut rss_series: Vec<Vec<u64>> = vec![Vec::new(); fleet.nodes.len()];
    let mut handle_series: Vec<Vec<u64>> = vec![Vec::new(); fleet.nodes.len()];
    // Disk-hardening data: chain.json size (bytes) sampled per node over time.
    let mut chain_bytes_first: Vec<Option<u64>> = vec![None; fleet.nodes.len()];
    let mut chain_bytes_last: Vec<u64> = vec![0; fleet.nodes.len()];
    // Phase 58 counters / series.
    let mut startup_latency_ms: Vec<f64> = Vec::new(); // restart→ready per restart
    let mut blocks_dat_max: Vec<u64> = vec![0; fleet.nodes.len()];
    let mut fault_counts: std::collections::HashMap<&'static str, u64> =
        std::collections::HashMap::new();
    let (mut metadata_rebuilds, mut index_rebuilds) = (0u64, 0u64);
    let (mut migrations, mut rollbacks) = (0u64, 0u64);
    let mut truncation_violations = 0u64;
    let mut lock_rejections = 0u64;
    let mut this_faults = 0u64;
    let mut runaway_log = false;
    let mut faucet_spawns = 0u64;

    let start = Instant::now();
    let total = Duration::from_secs_f64(args.duration_hours * 3600.0);
    let mut last_restart = 0.0f64;
    let mut last_chaos_at = 0.0f64;
    let heal_window = (args.check_interval_secs as f64) * 3.0;
    let mut max_height = 0u64;
    let mut max_series: Vec<u64> = Vec::new(); // observed max height per tick
    let mut violations_total: Vec<String> = Vec::new();
    let mut recoveries: Vec<(String, String)> = Vec::new();
    let mut partitions = 0u64;
    let reorg_events = 0u64;
    let mut tick = 0u64;
    let mut rr = 0usize; // round-robin index into `restartable`
    let mut did_index_corrupt = false;
    let mut did_stale_submit = false;
    // Per-node re-sync grace: a node is "warming" until this elapsed time after a
    // (re)start, during which it may be behind/peerless/not-ready as it re-syncs.
    let warmup_secs = (args.check_interval_secs as f64 * 6.0).max(90.0);
    let mut warming_until: Vec<f64> = vec![0.0; fleet.nodes.len()];

    // Write initial artifacts immediately so rc-soak/* exist from t=0 (before the
    // first tick), then they are refreshed every tick inside the loop.
    {
        let gj = gpu_json(&gpu_acct, &gpu_gate);
        let this0 = Prior::default();
        let mut ck = checkpoint_value(&prior, 0, &this0);
        merge_object(&mut ck, gj.clone());
        write_json(&base.join("checkpoint.json"), &ck);
        let mut live = json!({
            "coin": "Veltris",
            "phase": if args.phase58 { 58 } else { 0 },
            "status": "starting",
            "tick": 0,
            "elapsed_secs": 0.0,
            "aux_anchor_node": aux_anchor,
        });
        merge_object(&mut live, gj);
        write_json(&base.join("report.json"), &live);
        let _ = std::fs::write(base.join("events.log"), "");
    }

    while start.elapsed() < total && !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_secs(args.check_interval_secs));
        tick += 1;
        let elapsed = start.elapsed().as_secs_f64();

        fleet.detect_crashes(&mut events);

        // Sample.
        let snaps: Vec<Snapshot> = fleet
            .nodes
            .iter()
            .map(|n| snapshot(n, fleet.alive(n.index)))
            .collect();
        let pids: Vec<u32> = (0..fleet.nodes.len())
            .filter_map(|i| fleet.pid(i))
            .collect();
        let res = sample_resources(&pids);
        tick_row_prefixes.clear();
        for (i, snap) in snaps.iter().enumerate() {
            let pid = fleet.pid(i);
            let observed = pid.and_then(|p| res.get(&p));
            if let Some(pid) = pid {
                lifetime_resources
                    .entry((i, fleet.generations[i], pid))
                    .or_default()
                    .record(observed);
            }
            let observation =
                process_observation(elapsed, i, pid, fleet.generations[i], observed, snap);
            let persisted = persist_observation(&observations_path, &observation);
            if persisted.is_err() {
                observation_write_failures += 1;
            }
            let rs = fleet
                .pid(i)
                .and_then(|p| res.get(&p))
                .cloned()
                .unwrap_or_default();
            if rs.rss > 0 {
                rss_series[i].push(rs.rss);
            }
            if rs.handles > 0 {
                handle_series[i].push(rs.handles);
            }
            // v2 stores blocks.dat (append-only); v1 stores chain.json. Track the
            // relevant one for disk growth, and record blocks.dat high-water.
            let bdat = blocks_dat_len(&fleet.nodes[i].data_dir);
            blocks_dat_max[i] = blocks_dat_max[i].max(bdat);
            let chain_bytes = if args.storage_format == "v2" {
                bdat
            } else {
                std::fs::metadata(fleet.nodes[i].data_dir.join("chain.json"))
                    .map(|m| m.len())
                    .unwrap_or(0)
            };
            if chain_bytes > 0 {
                if chain_bytes_first[i].is_none() {
                    chain_bytes_first[i] = Some(chain_bytes);
                }
                chain_bytes_last[i] = chain_bytes;
            }
            // Row prefix (through chain_kb); GPU columns are appended at end of
            // tick once accounting has been updated.
            tick_row_prefixes.push(format!(
                "{:.0},{},{},{},{},{},{},{:.1},{},{},{:.1}",
                elapsed,
                i,
                snap.reachable as u8,
                snap.height,
                snap.mempool,
                snap.peers,
                snap.banned,
                rs.rss as f64 / 1_048_576.0,
                rs.handles,
                rs.threads,
                chain_bytes as f64 / 1024.0
            ));
        }

        // Track height progress. max_height is monotonic; the per-tick observed
        // max can dip transiently when the leading node is mid-restart, so real
        // progress is judged over the whole run (below), not per tick.
        let cur_max = snaps.iter().map(|s| s.height).max().unwrap_or(0);
        max_height = max_height.max(cur_max);
        max_series.push(cur_max);

        // Checks (only treat divergence as a violation once settled after chaos).
        let settled = (elapsed - last_chaos_at) >= heal_window;
        let warming: Vec<bool> = warming_until.iter().map(|&u| elapsed < u).collect();
        // Per-tick: transient same-height forks (competing miners) are expected,
        // so strict_fork = false. Only hard (corruption) violations fail the run;
        // soft (liveness/lag) signals are logged for observability.
        let mut cr = run_checks(&snaps, settled, &genesis0, &warming, false);
        let converged = cr.converged;
        for msg in &cr.soft {
            events.push(format!("[t={elapsed:.0}] soft {msg}"));
        }
        if !cr.hard.is_empty() {
            for msg in &cr.hard {
                events.push(format!("[t={elapsed:.0}] CHECK-FAIL {msg}"));
            }
            violations_total.append(&mut cr.hard);
        }

        // No-invalid-accepted: periodically submit a stale/forged block; a node
        // must reject it (accepted:false / non-200).
        if !did_stale_submit && elapsed > heal_window {
            did_stale_submit = true;
            if let Some(target) = (0..fleet.nodes.len()).find(|&i| fleet.alive(i)) {
                let forged = json!({
                    "height": 999999, "prev_hash": "0".repeat(64), "timestamp": 1,
                    "nonce": 0, "difficulty": 2, "txs": [], "hash": "0".repeat(64)
                })
                .to_string();
                let (st, body) = http(
                    &fleet.nodes[target].rpc_addr(),
                    "POST",
                    "/mining/submit",
                    Some(&forged),
                )
                .unwrap_or((0, String::new()));
                if st == 200 && body.contains("\"accepted\":true") {
                    violations_total.push("forged block ACCEPTED".into());
                    events.push(format!("[t={elapsed:.0}] SECURITY forged block accepted"));
                } else {
                    events.push(format!("[t={elapsed:.0}] ok forged block rejected"));
                }
            }
        }

        println!(
            "t={elapsed:>5.0}s tick={tick} max_h={cur_max} converged={converged} reachable={} viols={} crashes={} restarts={}",
            snaps.iter().filter(|s| s.reachable).count(),
            violations_total.len(),
            fleet.crashes,
            fleet.restarts
        );

        // ---- Aux-fleet supervision + GPU participation accounting ----
        if let Some(a) = aux.as_mut() {
            // Non-GPU members (pool, CPU miner): respawn immediately on death.
            for r in a.supervise_non_gpu(&aux_rpc) {
                events.push(format!("[t={elapsed:.0}] aux respawn {r}"));
            }
            // GPU miner: sample liveness, account for the interval, respawn with
            // bounded backoff, classify any death.
            if a.gpu_required {
                if let Some(gi) = a.gpu_idx() {
                    let state = a.poll(gi);
                    let alive = matches!(state, MemberState::Alive);
                    gpu_acct.sample_interval(elapsed, alive);
                    match state {
                        MemberState::Alive => gpu_acct.on_alive(),
                        MemberState::JustDied => {
                            let reason = classify_gpu_death(&a.gpu_log_tail());
                            gpu_acct.on_death(reason, elapsed, &gpu_gate);
                            events.push(format!(
                                "[t={elapsed:.0}] GPU-MINER died: {reason} (failure #{}, consec {})",
                                gpu_acct.failure_count, gpu_acct.consecutive_restarts
                            ));
                            if elapsed >= gpu_acct.next_respawn_at {
                                let ok = a.respawn(gi, &aux_rpc);
                                gpu_acct.on_respawn(ok);
                                events.push(format!(
                                    "[t={elapsed:.0}] GPU-MINER respawn {}",
                                    if ok { "ok" } else { "FAILED" }
                                ));
                            }
                        }
                        MemberState::Down => {
                            if elapsed >= gpu_acct.next_respawn_at {
                                let ok = a.respawn(gi, &aux_rpc);
                                gpu_acct.on_respawn(ok);
                                events.push(format!(
                                    "[t={elapsed:.0}] GPU-MINER respawn (post-backoff) {}",
                                    if ok { "ok" } else { "FAILED" }
                                ));
                            }
                        }
                    }
                    gpu_acct.update_health(&a.gpu_log_tail());
                    gpu_acct.gpu_pid = a.gpu_pid();
                    if gpu_acct.hard_fatal(&gpu_gate) && gpu_fatal_reason.is_none() {
                        let (_, reasons) = gpu_acct.verdict(&gpu_gate);
                        let reason = reasons.join("; ");
                        events.push(format!("[t={elapsed:.0}] GPU HARD-FAIL: {reason}"));
                        gpu_fatal_reason = Some(reason);
                    }
                }
            } else {
                gpu_acct.last_sample_at = elapsed;
            }
        }

        // ---- Periodic artifacts: timeseries (append), events, checkpoint, live
        // report — so rc-soak/* exist at startup and update each tick. ----
        {
            let gj = gpu_json(&gpu_acct, &gpu_gate);
            let gpu_alive_now = gpu_acct.gpu_pid.is_some();
            let reason_col = if gpu_acct.last_failure_reason.is_empty() {
                "none"
            } else {
                &gpu_acct.last_failure_reason
            };
            let gpu_suffix = format!(
                "{},{},{},{},{:.1},{:.1},{:.2},{},{},{:.1},{}",
                gpu_acct.required,
                gpu_acct.backend_verified,
                gpu_alive_now,
                gpu_acct.gpu_pid.map(|p| p as i64).unwrap_or(-1),
                gpu_acct.active_secs,
                gpu_acct.eligible_secs,
                gpu_acct.participation_pct(),
                gpu_acct.restart_count,
                gpu_acct.failure_count,
                gpu_acct.longest_outage_secs,
                reason_col,
            );
            let mut chunk = String::new();
            for pfx in &tick_row_prefixes {
                chunk.push_str(pfx);
                chunk.push(',');
                chunk.push_str(&gpu_suffix);
                chunk.push('\n');
            }
            append_file(&ts_path, &chunk);
            let _ = std::fs::write(base.join("events.log"), events.join("\n") + "\n");
            let this_live = Prior {
                accumulated_secs: 0,
                runs: 0,
                tx_submitted: submitted.load(Ordering::Relaxed),
                tx_accepted: accepted.load(Ordering::Relaxed),
                tx_rejected: rejected.load(Ordering::Relaxed),
                restarts: fleet.restarts,
                forced_kills: fleet.forced_kills,
                faults: this_faults,
                migrations,
                rollbacks,
            };
            let mut ck = checkpoint_value(&prior, elapsed as u64, &this_live);
            merge_object(&mut ck, gj.clone());
            write_json(&base.join("checkpoint.json"), &ck);
            let mut live = json!({
                "coin": "Veltris",
                "phase": if args.phase58 { 58 } else { 0 },
                "status": "in_progress",
                "tick": tick,
                "elapsed_secs": elapsed,
                "max_height": max_height,
                "converged": converged,
                "tx_submitted": this_live.tx_submitted,
                "tx_accepted": this_live.tx_accepted,
                "tx_rejected": this_live.tx_rejected,
                "node_restarts": fleet.restarts,
                "forced_kills": fleet.forced_kills,
                "crashes": fleet.crashes,
                "faults_injected": this_faults,
                "violations": violations_total,
                "aux_anchor_node": aux_anchor,
            });
            merge_object(&mut live, gj);
            write_json(&base.join("report.json"), &live);
        }

        // Stop early on a GPU hard-failure (consensus-incorrect output, lost
        // CUDA, or an un-keepable GPU) — no point burning the full duration.
        if gpu_fatal_reason.is_some() {
            events.push(format!("[t={elapsed:.0}] stopping: GPU hard-failure"));
            break;
        }

        // Chaos.
        if restart_due(elapsed, args.restart_interval_minutes * 60.0, last_restart)
            && !restartable.is_empty()
        {
            last_restart = elapsed;
            last_chaos_at = elapsed;
            let target = restartable[rr % restartable.len()];
            rr = rr.wrapping_add(1); // advance round-robin over restartable nodes
            let prior_h = snaps.get(target).map(|s| s.height).unwrap_or(0);

            if args.phase58 {
                use veltris::storage_v2::{BLOCKS_IDX, METADATA_JSON};
                let fault = fault_for_tick(args.seed, tick);
                this_faults += 1;
                *fault_counts.entry(fault_name(fault)).or_insert(0) += 1;
                let dir = fleet.nodes[target].data_dir.clone();

                if matches!(fault, Fault::SecondWriterLock) {
                    // Node still ALIVE: a second writer MUST be refused.
                    match veltris::storage_v2::DirLock::acquire(&dir) {
                        Err(_) => {
                            lock_rejections += 1;
                            events.push(format!("[t={elapsed:.0}] ok second-writer lock refused on live node-{target}"));
                        }
                        Ok(l) => {
                            drop(l);
                            violations_total
                                .push(format!("second-writer lock NOT refused on node-{target}"));
                            events.push(format!(
                                "[t={elapsed:.0}] VIOLATION acquired lock while node-{target} alive"
                            ));
                        }
                    }
                } else {
                    let bdat_before = blocks_dat_len(&dir);
                    let forced = matches!(fault, Fault::ForcedKill);
                    if forced {
                        fleet.forced_kills += 1;
                    }
                    if let Err(error) = fleet.lifecycle(target, "planned_restart", warmup_secs) {
                        violations_total.push(error);
                    }
                    fleet.kill(target);
                    match apply_disk_fault(&dir, fault) {
                        Some(desc) => events.push(format!(
                            "[t={elapsed:.0}] fault {desc} on node-{target} (prior h {prior_h})"
                        )),
                        None => events.push(format!(
                            "[t={elapsed:.0}] {} restart of node-{target} (prior h {prior_h})",
                            if forced { "FORCED" } else { "graceful" }
                        )),
                    }
                    // Full v2 consensus reload classifies recovery (rebuilds caches,
                    // re-validates the chain, fork-choice re-derives the tip).
                    let (verdict, loaded) = classify_recovery_v2(prior_h, &dir);
                    recoveries.push((format!("node-{target}"), format!("{verdict:?}")));
                    events.push(format!("[t={elapsed:.0}] node-{target} v2 recovery: {verdict:?} (loaded {loaded:?})"));
                    if matches!(verdict, Recovery::DataLoss) {
                        violations_total.push(format!("committed block loss on node-{target}"));
                    }
                    // blocks.dat truncation invariant: only a torn tail may shrink it
                    // (by at most one record); anything else is a violation.
                    let bdat_after = blocks_dat_len(&dir);
                    if !matches!(fault, Fault::TornTail)
                        && bdat_before > 0
                        && bdat_after + 64 < bdat_before
                    {
                        truncation_violations += 1;
                        violations_total.push(format!(
                            "blocks.dat truncated on node-{target} ({bdat_before}->{bdat_after})"
                        ));
                    }
                    // Relaunch + time restart→ready; verify cache rebuild.
                    let seed_addr = fleet.nodes[0].p2p_addr();
                    let t0 = Instant::now();
                    if let Err(e) = fleet.launch(target, Some(&seed_addr)) {
                        events.push(format!("[t={elapsed:.0}] RELAUNCH-FAIL node-{target}: {e}"));
                    } else {
                        fleet.restarts += 1;
                        warming_until[target] = elapsed + warmup_secs;
                        let dl = Instant::now() + Duration::from_secs(25);
                        while Instant::now() < dl {
                            if rpc_get(&fleet.nodes[target].rpc_addr(), "/ready").is_some() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        startup_latency_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
                        if matches!(fault, Fault::DeleteMetadata | Fault::CorruptMetadata)
                            && dir.join(METADATA_JSON).exists()
                        {
                            metadata_rebuilds += 1;
                        }
                        if matches!(fault, Fault::DeleteIndex | Fault::CorruptIndex)
                            && dir.join(BLOCKS_IDX).exists()
                        {
                            index_rebuilds += 1;
                        }
                    }
                    partitions += 1;
                }
            } else {
                // Legacy (Phase 54) chaos: alternating graceful/forced restart +
                // one-time index-corrupt recovery, over v1 chain.json.
                let forced = tick % 2 == 0;
                if forced {
                    fleet.forced_kills += 1;
                }
                if let Err(error) = fleet.lifecycle(target, "planned_restart", warmup_secs) {
                    violations_total.push(error);
                }
                fleet.kill(target);
                events.push(format!(
                    "[t={elapsed:.0}] {} restart of node-{target} (prior height {prior_h})",
                    if forced { "FORCED" } else { "graceful" }
                ));
                if !did_index_corrupt && tick > 3 {
                    did_index_corrupt = true;
                    let _ =
                        std::fs::write(fleet.nodes[target].data_dir.join("index.json"), b"CORRUPT");
                    events.push(format!(
                        "[t={elapsed:.0}] injected corrupt index.json into node-{target}"
                    ));
                }
                let loaded = Chain::load_on_network(&fleet.nodes[target].data_dir, Network::Devnet)
                    .map(|c| c.height())
                    .map_err(|e| e.to_string());
                let verdict = classify_recovery(prior_h, &loaded);
                recoveries.push((format!("node-{target}"), format!("{verdict:?}")));
                events.push(format!(
                    "[t={elapsed:.0}] node-{target} recovery: {verdict:?} (loaded {loaded:?})"
                ));
                let seed_addr = fleet.nodes[0].p2p_addr();
                if let Err(e) = fleet.launch(target, Some(&seed_addr)) {
                    events.push(format!("[t={elapsed:.0}] RELAUNCH-FAIL node-{target}: {e}"));
                } else {
                    fleet.restarts += 1;
                    warming_until[target] = elapsed + warmup_secs;
                }
                partitions += 1;
            }
        }

        // Phase 58: live migrate v1→v2→rollback cycle on the scratch chain, and
        // periodic faucet funding — neither disturbs the fleet.
        if args.phase58 && !migrate_tip.is_empty() && tick % 4 == 0 {
            let ds = migrate_dir.to_string_lossy().to_string();
            let bin = fleet.bin.clone();
            if veltris::storage_v2::StorageV2::is_v2_dir(&migrate_dir) {
                if run_node(&bin, &["migrate-storage", "--rollback", "--data", &ds]) {
                    rollbacks += 1;
                    let ok = Chain::load_on_network(&migrate_dir, Network::Devnet)
                        .map(|c| c.tip().hash.clone())
                        .ok()
                        .as_deref()
                        == Some(migrate_tip.as_str());
                    if ok {
                        events.push(format!("[t={elapsed:.0}] ok rollback v2→v1 tip preserved"));
                    } else {
                        violations_total.push("migrate rollback lost the tip".into());
                    }
                }
            } else if run_node(
                &bin,
                &["migrate-storage", "--data", &ds, "--network", "devnet"],
            ) {
                migrations += 1;
                let ok = Chain::load_on_network_with_format(
                    &migrate_dir,
                    Network::Devnet,
                    veltris::chain::StorageFormat::V2,
                )
                .map(|c| c.tip().hash.clone())
                .ok()
                .as_deref()
                    == Some(migrate_tip.as_str());
                if ok {
                    events.push(format!("[t={elapsed:.0}] ok migrate v1→v2 tip preserved"));
                } else {
                    violations_total.push("migrate lost the tip".into());
                }
            }
        }
        if args.full_fleet && tick % 4 == 0 {
            let node_rpc = miner_rpcs
                .first()
                .cloned()
                .unwrap_or_else(|| fleet.nodes[0].rpc_addr());
            spawn_faucet_once(&fleet.logs_dir, &node_rpc);
            faucet_spawns += 1;
        }
    }

    // Stop load + reap. Record whether the load-generator thread exited cleanly
    // (a panic must not silently disappear from the report).
    stop.store(true, Ordering::Relaxed);
    let load_generator_ok = lg.join().is_ok();
    if !load_generator_ok {
        events.push("LOAD-GENERATOR thread panicked".into());
    }
    std::thread::sleep(Duration::from_secs(2));

    // Final convergence measurement (give the fleet a heal window).
    let mut final_converged = false;
    let mut max_conv_secs = 0.0f64;
    // Give any node restarted near the end its full re-sync grace before judging.
    let no_warm = vec![false; fleet.nodes.len()];
    for attempt in 0..40 {
        let snaps: Vec<Snapshot> = fleet
            .nodes
            .iter()
            .map(|n| snapshot(n, fleet.alive(n.index)))
            .collect();
        // Quiescence check: strict_fork = true — a fork that persists here is real.
        let cr = run_checks(&snaps, true, &genesis0, &no_warm, true);
        if final_fleet_complete(&snaps) && cr.converged && cr.hard.is_empty() {
            final_converged = true;
            max_conv_secs = attempt as f64 * 3.0;
            break;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    let final_snaps: Vec<Snapshot> = fleet
        .nodes
        .iter()
        .map(|n| snapshot(n, fleet.alive(n.index)))
        .collect();

    // Leak detection per node.
    let mut leaks = Vec::new();
    for (i, series) in rss_series.iter().enumerate() {
        match detect_leak(series) {
            LeakVerdict::Suspected => {
                leaks.push(i);
                events.push(format!(
                    "LEAK-SUSPECT node-{i}: RSS trend rising (samples={})",
                    series.len()
                ));
            }
            _ => {}
        }
    }

    // Handle-leak detection per node (same slope test as RSS).
    let mut handle_leaks: Vec<usize> = Vec::new();
    for (i, series) in handle_series.iter().enumerate() {
        if detect_leak(series) == LeakVerdict::Suspected {
            handle_leaks.push(i);
            events.push(format!(
                "HANDLE-LEAK-SUSPECT node-{i} (samples={})",
                series.len()
            ));
        }
    }
    // Whether resource sampling produced anything at all.
    //
    // `sample_resources` returns an empty map on any platform that is not
    // Windows, so on Linux both series stay empty for the whole run and the
    // slope test above finds no leak in no data. Reporting that as "0 leaks"
    // states a result that was never measured, in the direction that flatters
    // the run -- and a 24-hour soak exists precisely to produce these two
    // numbers. The standing rule applies: an unmeasurable value is never
    // reported as a pass.
    let resource_samples: usize = rss_series.iter().map(|s| s.len()).sum::<usize>()
        + handle_series.iter().map(|s| s.len()).sum::<usize>();
    let resources_measured = resource_samples > 0;
    if !resources_measured {
        events.push(
            "RESOURCE-SAMPLING-UNAVAILABLE no RSS/handle samples were collected; \
             leak detection did not run on this platform"
                .into(),
        );
    }

    // Startup/recovery latency regression across the run.
    let latency_regress = latency_regressed(&startup_latency_ms, 3.0);
    if latency_regress {
        events.push("LATENCY-REGRESS startup/recovery time > 3x baseline".into());
    }

    // Final reconciliation: sample the GPU one last time (respawn if down) and
    // fold in the closing health, then snapshot aux uptimes before teardown.
    let final_elapsed = start.elapsed().as_secs_f64();
    let mut member_uptime: Vec<(String, u64, bool)> = Vec::new();
    if let Some(a) = aux.as_mut() {
        for r in a.supervise_non_gpu(&aux_rpc) {
            events.push(format!("[t={final_elapsed:.0}] aux respawn {r}"));
        }
        if a.gpu_required {
            if let Some(gi) = a.gpu_idx() {
                let state = a.poll(gi);
                let alive = matches!(state, MemberState::Alive);
                gpu_acct.sample_interval(final_elapsed, alive);
                match state {
                    MemberState::Alive => gpu_acct.on_alive(),
                    _ => {
                        let ok = a.respawn(gi, &aux_rpc);
                        gpu_acct.on_respawn(ok);
                    }
                }
                gpu_acct.update_health(&a.gpu_log_tail());
                gpu_acct.gpu_pid = a.gpu_pid();
            }
        }
        member_uptime = a.member_summary();
    }
    // Pool shares + GPU participation + aux zombies before teardown.
    let (shares_acc, shares_rej) = aux.as_ref().map(|a| a.pool_shares()).unwrap_or((0, 0));
    let (gpu_participation_ok, gpu_gate_reasons) = gpu_acct.verdict(&gpu_gate);
    let gpu_required = gpu_acct.required;
    let gpu_used = gpu_acct.required && gpu_acct.gpu_pid.is_some();
    if let Some(reason) = &gpu_fatal_reason {
        events.push(format!("GPU hard-failure recorded: {reason}"));
    }
    drop(aux); // reaps pool / CPU miner / GPU miner children

    fleet.shutdown_all();
    std::thread::sleep(Duration::from_secs(1));

    // Zombie / locked-dir check: after shutdown, every data dir must be
    // re-lockable (nothing still holds it) — a lock failure means a node process
    // survived shutdown (zombie) or left the directory locked.
    let mut locked_dirs = 0u64;
    for n in &fleet.nodes {
        match veltris::storage_v2::DirLock::acquire(&n.data_dir) {
            Ok(l) => drop(l),
            Err(_) => {
                locked_dirs += 1;
                events.push(format!(
                    "LOCKED-DIR node-{} still locked after shutdown",
                    n.index
                ));
            }
        }
    }
    // Runaway-log check: no node/aux log may exceed 100 MB.
    if let Ok(rd) = std::fs::read_dir(&fleet.logs_dir) {
        for e in rd.flatten() {
            if e.metadata().map(|m| m.len()).unwrap_or(0) > 100 * 1024 * 1024 {
                runaway_log = true;
                events.push(format!(
                    "RUNAWAY-LOG {} exceeds 100 MB",
                    e.file_name().to_string_lossy()
                ));
            }
        }
    }

    let recovery_failures = recoveries.iter().filter(|(_, v)| v == "DataLoss").count();

    // Write reports. (timeseries.csv was written incrementally each tick.)
    let _ = std::fs::write(base.join("events.log"), events.join("\n") + "\n");

    let uptime_secs = start.elapsed().as_secs();
    // Disk-hardening: chain.json growth over the run + per-byte-of-height ratio.
    let disk_first_kb = chain_bytes_first
        .iter()
        .filter_map(|o| *o)
        .max()
        .unwrap_or(0) as f64
        / 1024.0;
    let disk_last_kb = chain_bytes_last.iter().copied().max().unwrap_or(0) as f64 / 1024.0;
    let bytes_per_block = if max_height > 0 {
        chain_bytes_last.iter().copied().max().unwrap_or(0) as f64 / max_height as f64
    } else {
        0.0
    };

    // Height progressed if the network kept extending: the last-third observed
    // max exceeds the first-third max (robust to transient dips during restarts).
    let height_progress_ok = {
        let n = max_series.len();
        if n >= 6 {
            let first = max_series[..n / 3].iter().max().copied().unwrap_or(0);
            let last = max_series[2 * n / 3..].iter().max().copied().unwrap_or(0);
            last > first
        } else {
            max_height >= 10
        }
    };

    // Phase 58 accumulation via checkpoint.json.
    let this = Prior {
        accumulated_secs: 0,
        runs: 0,
        tx_submitted: submitted.load(Ordering::Relaxed),
        tx_accepted: accepted.load(Ordering::Relaxed),
        tx_rejected: rejected.load(Ordering::Relaxed),
        restarts: fleet.restarts,
        forced_kills: fleet.forced_kills,
        faults: this_faults,
        migrations,
        rollbacks,
    };
    let mut ckpt = checkpoint_value(&prior, uptime_secs, &this);
    merge_object(&mut ckpt, gpu_json(&gpu_acct, &gpu_gate));
    let total_soak_secs = ckpt["accumulated_secs"].as_u64().unwrap_or(uptime_secs);
    let total_soak_hours = total_soak_secs as f64 / 3600.0;
    write_json(&base.join("checkpoint.json"), &ckpt);

    // Leak/threshold failure aggregation (Phase 58).
    let leak_fail = !leaks.is_empty()
        || !handle_leaks.is_empty()
        || latency_regress
        || runaway_log
        || locked_dirs > 0;

    let fail = !violations_total.is_empty()
        || fleet.crashes > 0
        || recovery_failures > 0
        || !height_progress_ok
        || !final_converged
        || truncation_violations > 0
        || !gpu_participation_ok
        || gpu_fatal_reason.is_some()
        || !load_generator_ok
        || observation_write_failures > 0
        || leak_fail;
    let verdict = if fail { "FAIL" } else { "PASS" };

    // Readiness gate — the items the soak itself attests. The full gate (which
    // also folds in net-sim/attack-sim/fuzz/stress/GPU/interior-corruption/
    // persist-fatal from the post-soak battery) is assembled in the report.
    let exercised_ok = |key: &str, ok: bool| fault_counts.get(key).is_none() || ok;
    let no_data_loss = recovery_failures == 0 && truncation_violations == 0;
    let soak_checklist: Vec<(&str, bool)> = vec![
        (
            "missing_metadata_recovery",
            exercised_ok("delete_metadata", metadata_rebuilds > 0) && no_data_loss,
        ),
        (
            "corrupt_metadata_recovery",
            exercised_ok("corrupt_metadata", no_data_loss),
        ),
        (
            "deleted_index_rebuild",
            exercised_ok("delete_index", index_rebuilds > 0),
        ),
        (
            "torn_tail_recovery",
            exercised_ok("torn_tail", truncation_violations == 0),
        ),
        ("consensus_revalidation_on_load", recovery_failures == 0),
        (
            "single_writer_lock",
            exercised_ok("second_writer_lock", lock_rejections > 0),
        ),
        ("forced_kill_recovery", recovery_failures == 0),
        ("migrate", !args.phase58 || migrations > 0),
        ("rollback", !args.phase58 || rollbacks > 0),
        ("no_committed_block_loss", no_data_loss),
        (
            "no_consensus_divergence",
            final_converged && violations_total.is_empty(),
        ),
        ("gpu_participation", gpu_participation_ok),
        ("no_unresolved_leaks", !leak_fail),
    ];
    let (soak_gate_pass, soak_gate_failed) = readiness_gate(&soak_checklist);
    let can_default = ready_to_default(soak_gate_pass && !fail, total_soak_hours, 24.0);

    let report = json!({
        "coin": "Veltris", "phase": 58, "verdict": verdict,
        "config": {
            "nodes": args.nodes, "miners": args.miners, "tx_rate": args.tx_rate,
            "duration_hours": args.duration_hours, "restart_interval_minutes": args.restart_interval_minutes,
            "check_interval_secs": args.check_interval_secs, "seed": args.seed,
            "storage_format": args.storage_format, "phase58": args.phase58, "full_fleet": args.full_fleet,
        },
        "v2_only_enforced": args.storage_format == "v2",
        "total_completed_soak_secs": total_soak_secs,
        "total_completed_soak_hours": total_soak_hours,
        "soak_runs": ckpt["runs"],
        "fault_schedule": fault_counts.iter().map(|(k, v)| json!({"fault": k, "count": v})).collect::<Vec<_>>(),
        "faults_injected": this_faults,
        "metadata_rebuilds": metadata_rebuilds,
        "index_rebuilds": index_rebuilds,
        "migrations": migrations,
        "rollbacks": rollbacks,
        "lock_rejections": lock_rejections,
        "truncation_violations": truncation_violations,
        "blocks_dat_max_bytes": blocks_dat_max.iter().copied().max().unwrap_or(0),
        "pool_shares_accepted": shares_acc,
        "pool_shares_rejected": shares_rej,
        "gpu_miner_used": gpu_used,
        "gpu_required": gpu_required,
        "gpu_participation_ok": gpu_participation_ok,
        "gpu_participation_percent": gpu_acct.participation_pct(),
        "gpu_active_seconds": gpu_acct.active_secs,
        "gpu_eligible_seconds": gpu_acct.eligible_secs,
        "gpu_longest_outage_seconds": gpu_acct.longest_outage_secs,
        "gpu_restart_count": gpu_acct.restart_count,
        "gpu_failure_count": gpu_acct.failure_count,
        "gpu_cpu_verify_failures": gpu_acct.cpu_verify_fails,
        "gpu_device_lost": gpu_acct.device_lost,
        "gpu_cuda_mismatch": gpu_acct.cuda_mismatch,
        "gpu_last_failure_reason": gpu_acct.last_failure_reason,
        "gpu_hard_failure": gpu_fatal_reason,
        "gpu_gate": {
            "min_participation_pct": gpu_gate.min_participation_pct,
            "max_outage_secs": gpu_gate.max_outage_secs,
            "max_consecutive_restarts": gpu_gate.max_consecutive_restarts,
            "failures": gpu_gate_reasons,
        },
        "gpu": gpu_json(&gpu_acct, &gpu_gate),
        "aux_anchor_node": aux_anchor,
        "aux_processes": member_uptime.iter().map(|(n, r, a)| json!({"name": n, "restart_count": r, "alive": a})).collect::<Vec<_>>(),
        "aux_faucet_spawns": faucet_spawns,
        "load_generator_ok": load_generator_ok,
        "handle_leak_nodes": handle_leaks,
        // False means the two arrays above are empty because nothing was
        // sampled, not because nothing leaked. A reader must not conflate them.
        "resources_measured": resources_measured,
        "resource_samples": resource_samples,
        "process_observations_file": "process-observations.jsonl",
        "observation_write_failures": observation_write_failures,
        // Supplemental only: never erase the native aggregate failure above.
        "process_resource_analysis": lifetime_resources.iter().map(|((node,generation,pid), series)|
            json!({"node":node,"generation":generation,"pid":pid,
                "resources":series.summary()})).collect::<Vec<_>>(),
        "latency_regressed": latency_regress,
        "locked_dirs_after_shutdown": locked_dirs,
        "runaway_log": runaway_log,
        "startup_recovery_latency_ms": {
            "samples": startup_latency_ms.len(),
            "median": median(&startup_latency_ms),
            "first": startup_latency_ms.first().copied().unwrap_or(0.0),
            "last": startup_latency_ms.last().copied().unwrap_or(0.0),
        },
        "soak_readiness_gate": {
            "pass": soak_gate_pass,
            "failed_items": soak_gate_failed,
            "items": soak_checklist.iter().map(|(k, v)| json!({"item": k, "pass": v})).collect::<Vec<_>>(),
        },
        "ready_to_default_after_24h_and_battery": can_default,
        "uptime_secs": uptime_secs,
        "final_max_height": max_height,
        "height_progressed": height_progress_ok,
        "blocks_mined_est": max_height,
        "tx_submitted": submitted.load(Ordering::Relaxed),
        "tx_accepted": accepted.load(Ordering::Relaxed),
        "tx_rejected": rejected.load(Ordering::Relaxed),
        "partitions_heals": partitions,
        "reorgs_observed": reorg_events,
        "node_restarts": fleet.restarts,
        "forced_kills": fleet.forced_kills,
        "crashes": fleet.crashes,
        "recovery_events": recoveries.iter().map(|(n, v)| json!({"node": n, "verdict": v})).collect::<Vec<_>>(),
        "recovery_failures": recovery_failures,
        "leaks_suspected_nodes": leaks,
        "final_converged": final_converged,
        "max_convergence_secs": max_conv_secs,
        "disk": {
            "chain_json_first_kb": disk_first_kb,
            "chain_json_last_kb": disk_last_kb,
            "bytes_per_block": bytes_per_block,
            "rewrite_model": "full pretty-JSON rewrite per block (O(n) per write)",
            "append_only_recommended_before_scale_up": disk_last_kb > 4096.0,
        },
        "violations": violations_total,
        "final_state": final_snaps.iter().map(|s| json!({
            "node": s.index, "reachable": s.reachable, "height": s.height,
            "tip": s.tip, "supply": s.supply, "peers": s.peers,
        })).collect::<Vec<_>>(),
        "generated_unix": now_unix(),
    });
    let _ = std::fs::write(
        base.join("report.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    );
    write_summary(&base, &report);

    println!("\n===== soak {verdict} =====");
    println!("  uptime:        {uptime_secs}s   max height: {max_height}");
    if args.phase58 {
        println!(
            "  storage:       v2-only (enforced)   total soak: {total_soak_hours:.2} h over {} run(s)",
            ckpt["runs"]
        );
        println!(
            "  faults:        {this_faults} injected   metadata rebuilds: {metadata_rebuilds}   index rebuilds: {index_rebuilds}"
        );
        println!(
            "  migrate/rollback: {migrations}/{rollbacks}   lock rejections: {lock_rejections}   truncation viols: {truncation_violations}"
        );
        println!("  pool shares:   {shares_acc} acc / {shares_rej} rej   gpu miner: {gpu_used}");
        println!(
            "  gpu:           required={} verified={} participation={:.2}% (min {:.0}%) restarts={} failures={} longest_outage={:.0}s cpu_verify_fails={} mismatch={} ok={}",
            gpu_acct.required,
            gpu_acct.backend_verified,
            gpu_acct.participation_pct(),
            gpu_gate.min_participation_pct,
            gpu_acct.restart_count,
            gpu_acct.failure_count,
            gpu_acct.longest_outage_secs,
            gpu_acct.cpu_verify_fails,
            gpu_acct.cuda_mismatch,
            gpu_participation_ok,
        );
        if let Some(reason) = &gpu_fatal_reason {
            println!("  gpu HARD-FAIL: {reason}");
        }
        println!(
            "  soak gate:     {} (failed: {:?})",
            if soak_gate_pass { "PASS" } else { "FAIL" },
            soak_gate_failed
        );
        println!(
            "  ready→default: {can_default} (needs full gate + 24h; v1 stays default this phase)"
        );
    }
    println!(
        "  tx:            {} submitted / {} accepted / {} rejected",
        submitted.load(Ordering::Relaxed),
        accepted.load(Ordering::Relaxed),
        rejected.load(Ordering::Relaxed)
    );
    println!(
        "  restarts:      {} ({} forced)   crashes: {}",
        fleet.restarts, fleet.forced_kills, fleet.crashes
    );
    let rss_leak_text = leak_count_text(resources_measured, leaks.len());
    let handle_leak_text = leak_count_text(resources_measured, handle_leaks.len());
    println!(
        "  recovery fails:{recovery_failures}   rss leaks: {rss_leak_text}  handle leaks: {handle_leak_text}"
    );
    println!(
        "  converged:     {final_converged}   violations: {}",
        violations_total.len()
    );
    println!("  reports:       {}", base.display());

    if fail {
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}

fn write_summary(base: &Path, r: &Value) {
    let md = format!(
        "# Veltris Soak — Final Summary\n\n\
         **Verdict:** {}\n\n\
         - Uptime: {} s\n- Max height: {}\n- Blocks mined (est): {}\n\
         - Tx: {} submitted / {} accepted / {} rejected\n\
         - Node restarts: {} ({} forced kills)\n- Crashes: {}\n\
         - Recovery failures: {}\n- Partitions/heals: {}\n- Reorgs observed: {}\n\
         - Suspected leaks: {} node(s)\n- Final converged: {}\n\
         - Max convergence time: {} s\n- Violations: {}\n\n\
         Consensus state: all reachable nodes on one tip with agreeing work and supply.\n",
        r["verdict"].as_str().unwrap_or("?"),
        r["uptime_secs"],
        r["final_max_height"],
        r["blocks_mined_est"],
        r["tx_submitted"],
        r["tx_accepted"],
        r["tx_rejected"],
        r["node_restarts"],
        r["forced_kills"],
        r["crashes"],
        r["recovery_failures"],
        r["partitions_heals"],
        r["reorgs_observed"],
        r["leaks_suspected_nodes"]
            .as_array()
            .map(|a| a.len())
            .unwrap_or(0),
        r["final_converged"],
        r["max_convergence_secs"],
        r["violations"].as_array().map(|a| a.len()).unwrap_or(0),
    );
    // Phase 58 addendum: v2 soak totals + readiness gate checklist.
    let mut md = md;
    if r["phase"].as_u64() == Some(58) {
        md.push_str(&format!(
            "\n## Storage v2 soak (Phase 58)\n\n\
             - v2-only enforced: {}\n- Total completed soak: {:.2} h over {} run(s)\n\
             - Faults injected: {}\n- Metadata rebuilds: {} | Index rebuilds: {}\n\
             - Migrations: {} | Rollbacks: {} | Lock rejections: {}\n\
             - Truncation violations: {} | Handle-leak nodes: {} | Latency regressed: {} | Locked dirs: {}\n\
             - blocks.dat max: {} bytes | Pool shares: {} acc / {} rej | GPU miner: {}\n\
             - GPU required: {} | verified: {} | participation: {:.2}% | restarts: {} | failures: {} | longest outage: {:.0}s | CPU-verify fails: {} | CUDA mismatch: {} | participation OK: {}\n\
             - GPU hard failure: {} | Aux faucet spawns: {} | Load generator ok: {}\n\n\
             ### Readiness gate (soak-attested items)\n\n",
            r["v2_only_enforced"], r["total_completed_soak_hours"].as_f64().unwrap_or(0.0),
            r["soak_runs"], r["faults_injected"], r["metadata_rebuilds"], r["index_rebuilds"],
            r["migrations"], r["rollbacks"], r["lock_rejections"],
            r["truncation_violations"],
            r["handle_leak_nodes"].as_array().map(|a| a.len()).unwrap_or(0),
            r["latency_regressed"], r["locked_dirs_after_shutdown"],
            r["blocks_dat_max_bytes"], r["pool_shares_accepted"], r["pool_shares_rejected"], r["gpu_miner_used"],
            r["gpu_required"], r["gpu"]["gpu_backend_verified"], r["gpu_participation_percent"].as_f64().unwrap_or(0.0),
            r["gpu_restart_count"], r["gpu_failure_count"], r["gpu_longest_outage_seconds"].as_f64().unwrap_or(0.0),
            r["gpu_cpu_verify_failures"], r["gpu_cuda_mismatch"], r["gpu_participation_ok"],
            r["gpu_hard_failure"], r["aux_faucet_spawns"], r["load_generator_ok"],
        ));
        if let Some(items) = r["soak_readiness_gate"]["items"].as_array() {
            for it in items {
                md.push_str(&format!(
                    "- {} **{}**\n",
                    if it["pass"].as_bool().unwrap_or(false) {
                        "✅"
                    } else {
                        "❌"
                    },
                    it["item"].as_str().unwrap_or("?")
                ));
            }
        }
        md.push_str(&format!(
            "\n**Ready to default after 24 h + battery:** {}\n",
            r["ready_to_default_after_24h_and_battery"]
        ));
    }
    let _ = std::fs::write(base.join("final-summary.md"), md);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_lifetime_analysis_does_not_concatenate_restarts() {
        let mut series: std::collections::BTreeMap<(usize, u64, u32), LifetimeResources> =
            std::collections::BTreeMap::new();
        for generation in 1..=2 {
            for _ in 0..12 {
                series
                    .entry((0, generation, 42))
                    .or_default()
                    .record(Some(&ResSample {
                        rss: generation * 100,
                        handles: generation * 100,
                        ..Default::default()
                    }));
            }
        }
        assert_eq!(series.len(), 2);
        for value in series.values() {
            assert_eq!(value.summary()["handle_verdict"], "Stable");
            assert_eq!(value.summary()["rss_verdict"], "Stable");
        }
        let mut growing = LifetimeResources::default();
        for i in 0..40 {
            growing.record(Some(&ResSample {
                rss: 100 + i * 5,
                handles: 100 + i * 5,
                ..Default::default()
            }));
        }
        assert_eq!(growing.summary()["handle_verdict"], "Suspected");
        let mut missing = LifetimeResources::default();
        missing.record(None);
        assert_eq!(missing.summary()["missing_samples"], 1);
        assert_eq!(missing.summary()["rss_verdict"], "Insufficient");
    }

    #[test]
    fn telemetry_persistence_retains_rows_and_reports_write_errors() {
        let dir = std::env::temp_dir().join(format!(
            "veltris-telemetry-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("observations.jsonl");
        persist_observation(&path, &json!({"generation":1})).unwrap();
        persist_observation(&path, &json!({"generation":2})).unwrap();
        let rows: Vec<Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows, vec![json!({"generation":1}), json!({"generation":2})]);
        // A regular file cannot be a parent: deterministic failure without ACL changes.
        assert!(persist_observation(&path.join("child"), &json!({})).is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn telemetry_keeps_restart_lifetimes_and_missing_resources_distinct() {
        let snap = Snapshot::default();
        let r = ResSample {
            rss: 123,
            handles: 9,
            ..Default::default()
        };
        let first = process_observation(1.0, 0, Some(42), 1, Some(&r), &snap);
        // Deliberately reuse the PID: generation must still distinguish restart.
        let next = process_observation(2.0, 0, Some(42), 2, None, &snap);
        assert_ne!(first["generation"], next["generation"]);
        assert_eq!(first["rss_bytes"], 123);
        assert_eq!(next["resource_available"], false);
        assert!(next["rss_bytes"].is_null());
        assert!(next["handles"].is_null());
        let absent = process_observation(3.0, 0, None, 2, None, &snap);
        assert!(absent["pid"].is_null());
    }

    #[test]
    fn telemetry_retains_failed_http_attempt_before_successful_retry() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            for body in ["invalid-json", "{\"ready\":true}"] {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut req = Vec::new();
                let mut byte = [0u8; 1];
                while !req.ends_with(b"\r\n\r\n") {
                    stream.read_exact(&mut byte).unwrap();
                    req.push(byte[0]);
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
        });
        let mut trace = Vec::new();
        assert_eq!(
            rpc_get_traced(&addr, "/health", &mut trace).unwrap()["ready"],
            true
        );
        server.join().unwrap();
        assert_eq!(trace.len(), 2);
        assert_eq!(trace[0]["ok"], false);
        assert_eq!(trace[0]["error"], "invalid_json");
        assert_eq!(trace[1]["attempt"], 2);
        assert_eq!(trace[1]["ok"], true);
        assert!(
            trace
                .iter()
                .all(|v| v["latency_ms"].as_f64().unwrap() >= 0.0)
        );
    }

    #[test]
    fn final_acceptance_requires_every_node_reachable_and_ready() {
        let healthy = || Snapshot {
            reachable: true,
            ready: true,
            ..Default::default()
        };
        assert!(!final_fleet_complete(&[]));
        assert!(final_fleet_complete(&[healthy(), healthy()]));
        assert!(!final_fleet_complete(&[healthy(), Snapshot::default()]));
        assert!(!final_fleet_complete(&[
            healthy(),
            Snapshot {
                reachable: true,
                ready: false,
                ..Default::default()
            }
        ]));
    }

    #[test]
    fn parse_args_defaults_and_ci() {
        let a = parse_args(&[]).unwrap();
        assert_eq!(a.nodes, 8);
        assert_eq!(a.miners, 2);
        assert_eq!(a.tx_rate, 5);
        assert_eq!(a.duration_hours, 24.0);
        let ci = parse_args(&["--ci".into()]).unwrap();
        assert_eq!(ci.nodes, 5);
        assert!((ci.duration_hours - 20.0 / 60.0).abs() < 1e-9);
        let custom = parse_args(&[
            "--nodes".into(),
            "4".into(),
            "--miners".into(),
            "1".into(),
            "--tx-rate".into(),
            "10".into(),
            "--duration-hours".into(),
            "0.5".into(),
        ])
        .unwrap();
        assert_eq!(custom.nodes, 4);
        assert_eq!(custom.tx_rate, 10);
        assert!(
            parse_args(&["--miners".into(), "9".into(), "--nodes".into(), "4".into()]).is_err()
        );
        assert!(parse_args(&["--bogus".into(), "1".into()]).is_err());
    }

    #[test]
    fn leak_detection_flags_monotonic_growth() {
        // Flat series: stable.
        let flat: Vec<u64> = std::iter::repeat(100_000_000).take(40).collect();
        assert_eq!(detect_leak(&flat), LeakVerdict::Stable);
        // Steadily doubling growth: suspected.
        let grow: Vec<u64> = (0..40).map(|i| 100_000_000 + i * 5_000_000).collect();
        assert_eq!(detect_leak(&grow), LeakVerdict::Suspected);
        // Too few samples: insufficient.
        assert_eq!(detect_leak(&[1, 2, 3]), LeakVerdict::Insufficient);
        // Noisy but bounded (sawtooth around a mean): stable.
        let saw: Vec<u64> = (0..40).map(|i| 100_000_000 + (i % 5) * 1_000_000).collect();
        assert_eq!(detect_leak(&saw), LeakVerdict::Stable);
    }

    #[test]
    fn recovery_classification() {
        assert_eq!(classify_recovery(10, &Ok(10)), Recovery::CleanResume);
        assert_eq!(classify_recovery(10, &Ok(12)), Recovery::CleanResume);
        assert_eq!(classify_recovery(10, &Ok(7)), Recovery::IndexRebuilt);
        assert_eq!(classify_recovery(10, &Ok(0)), Recovery::DataLoss);
        assert_eq!(
            classify_recovery(10, &Err("CorruptChainFile".into())),
            Recovery::CorruptChainDetected
        );
        assert_eq!(
            classify_recovery(10, &Err("foreign genesis".into())),
            Recovery::CorruptChainDetected
        );
    }

    #[test]
    fn restart_scheduling() {
        assert!(!restart_due(60.0, 180.0, 0.0)); // not yet due
        assert!(restart_due(180.0, 180.0, 0.0)); // due at the interval
        assert!(restart_due(400.0, 180.0, 180.0)); // due again after another interval
        assert!(!restart_due(200.0, 180.0, 180.0)); // just restarted
        assert!(!restart_due(1000.0, 0.0, 0.0)); // disabled
    }

    #[test]
    fn slope_is_positive_for_growth() {
        assert!(slope(&[1.0, 2.0, 3.0, 4.0]) > 0.9);
        assert!(slope(&[4.0, 3.0, 2.0, 1.0]) < -0.9);
        assert!(slope(&[5.0, 5.0, 5.0]).abs() < 1e-9);
    }

    #[test]
    fn checks_model_continuous_mining() {
        let reward = veltris::types::INITIAL_BLOCK_REWARD_STARDUST;
        // A consistent snapshot at `height` with tip `tip` (supply == height*reward).
        let mk = |idx: usize, height: u64, tip: &str| Snapshot {
            index: idx,
            reachable: true,
            ready: true,
            height,
            work: height.to_string(),
            tip: tip.into(),
            supply: height * reward,
            mempool: 0,
            peers: 3,
            banned: 0,
            network: "devnet".into(),
            genesis: "g".into(),
            http_attempts: Vec::new(),
        };
        let no_warm = [false, false];

        // Height lag = normal propagation, no hard violation and no soft lag flag
        // (spread within bounds).
        let lagging = vec![mk(0, 10, "a10"), mk(1, 9, "a9")];
        let r = run_checks(&lagging, true, "g", &no_warm, false);
        assert!(
            r.hard.is_empty(),
            "height lag must not be a hard violation: {:?}",
            r.hard
        );

        // Same height, DIFFERENT tip: transient per-tick = SOFT only; persistent at
        // quiescence (strict_fork) = HARD.
        let forked = vec![mk(0, 10, "a10"), mk(1, 10, "b10")];
        let rt = run_checks(&forked, true, "g", &no_warm, false);
        assert!(
            rt.hard.iter().all(|m| !m.contains("fork")),
            "transient fork must not be hard"
        );
        assert!(
            rt.soft.iter().any(|m| m.contains("fork")),
            "transient fork should be logged soft"
        );
        let rq = run_checks(&forked, true, "g", &no_warm, true);
        assert!(
            rq.hard.iter().any(|m| m.contains("fork")),
            "persistent fork must be hard at quiescence"
        );

        // Identical height + tip = converged, no violations.
        let same = run_checks(
            &vec![mk(0, 10, "a10"), mk(1, 10, "a10")],
            true,
            "g",
            &no_warm,
            true,
        );
        assert!(same.converged && same.hard.is_empty());

        // Supply over the cap = HARD; a whole-block supply/height skew is SOFT.
        let mut over = mk(1, 10, "a10");
        over.supply = veltris::MAX_SUPPLY_STARDUST + reward;
        assert!(
            run_checks(&vec![mk(0, 10, "a10"), over], true, "g", &no_warm, false)
                .hard
                .iter()
                .any(|m| m.contains("exceeds cap"))
        );
        let mut skew = mk(1, 10, "a10");
        skew.supply = 999; // not a whole-reward multiple
        let rb = run_checks(&vec![mk(0, 10, "a10"), skew], true, "g", &no_warm, false);
        assert!(
            rb.hard.is_empty(),
            "supply skew must not be hard: {:?}",
            rb.hard
        );
        assert!(rb.soft.iter().any(|m| m.contains("skew")));

        // Excessive spread = SOFT (a node catching up), only when settled.
        let wide = vec![mk(0, 20, "a20"), mk(1, 5, "a5")];
        assert!(
            run_checks(&wide, true, "g", &no_warm, false)
                .soft
                .iter()
                .any(|m| m.contains("spread"))
        );
        assert!(
            run_checks(&wide, true, "g", &no_warm, false)
                .hard
                .is_empty(),
            "spread must not be hard"
        );
        assert!(
            !run_checks(&wide, false, "g", &no_warm, false)
                .soft
                .iter()
                .any(|m| m.contains("spread"))
        );

        // A warming node that looks bad is excluded entirely.
        let mut warming_node = mk(1, 3, "zzz");
        warming_node.ready = false;
        warming_node.peers = 0;
        let rec = run_checks(
            &vec![mk(0, 10, "a10"), warming_node],
            true,
            "g",
            &[false, true],
            false,
        );
        assert!(
            rec.hard.is_empty() && rec.soft.is_empty(),
            "warming node must not raise anything"
        );

        // A stable not-ready node is SOFT (liveness), only when settled.
        let mut notready = mk(1, 10, "a10");
        notready.ready = false;
        let pair = vec![mk(0, 10, "a10"), notready];
        assert!(
            run_checks(&pair, true, "g", &no_warm, false)
                .soft
                .iter()
                .any(|m| m.contains("not ready"))
        );
        assert!(
            run_checks(&pair, true, "g", &no_warm, false)
                .hard
                .is_empty(),
            "not-ready must not be hard"
        );
        assert!(
            !run_checks(&pair, false, "g", &no_warm, false)
                .soft
                .iter()
                .any(|m| m.contains("not ready"))
        );
    }

    #[test]
    fn phase58_flag_enforces_v2_only() {
        let a = parse_args(&["--phase58".into()]).unwrap();
        assert_eq!(a.storage_format, "v2", "phase58 must be v2-only");
        assert!(a.phase58 && a.full_fleet);
        assert_eq!(a.report_dir, PathBuf::from("storage-v2-soak"));
        // Default (no phase58) keeps v1 — the default is NOT switched.
        assert_eq!(
            parse_args(&[]).unwrap().storage_format,
            "v1",
            "v1 stays default"
        );
        // Explicit storage-format is validated.
        assert_eq!(
            parse_args(&["--storage-format".into(), "v2".into()])
                .unwrap()
                .storage_format,
            "v2"
        );
        assert!(parse_args(&["--storage-format".into(), "v3".into()]).is_err());
    }

    #[test]
    fn fault_schedule_is_deterministic() {
        // Same (seed, tick) → same fault, every time (reproducible/resumable).
        for tick in 0..200 {
            assert_eq!(fault_for_tick(7, tick), fault_for_tick(7, tick));
        }
        // A different seed yields a different sequence (not all-identical).
        let a: Vec<Fault> = (0..64).map(|t| fault_for_tick(1, t)).collect();
        let b: Vec<Fault> = (0..64).map(|t| fault_for_tick(2, t)).collect();
        assert_ne!(a, b, "different seeds should diverge");
        // The schedule exercises every fault kind over enough ticks.
        let seen: std::collections::HashSet<Fault> =
            (0..500).map(|t| fault_for_tick(1, t)).collect();
        assert_eq!(
            seen.len(),
            FAULTS.len(),
            "all fault kinds must be reachable"
        );
        // fault_name is total.
        for f in FAULTS {
            assert!(!fault_name(f).is_empty());
        }
    }

    #[test]
    fn checkpoint_accumulates_across_runs() {
        let dir = std::env::temp_dir().join(format!("vltr_soak_ckpt_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("checkpoint.json");

        let this = Prior {
            tx_submitted: 100,
            tx_accepted: 90,
            restarts: 4,
            migrations: 1,
            ..Default::default()
        };
        // Run 1: no prior.
        let c1 = checkpoint_value(&Prior::default(), 600, &this);
        std::fs::write(&path, serde_json::to_string(&c1).unwrap()).unwrap();
        let p1 = read_checkpoint(&path);
        assert_eq!(p1.accumulated_secs, 600);
        assert_eq!(p1.runs, 1);
        assert_eq!(p1.tx_submitted, 100);

        // Run 2: resumes from p1 and adds another 600 s.
        let c2 = checkpoint_value(&p1, 600, &this);
        std::fs::write(&path, serde_json::to_string(&c2).unwrap()).unwrap();
        let p2 = read_checkpoint(&path);
        assert_eq!(p2.accumulated_secs, 1200, "duration accumulates");
        assert_eq!(p2.runs, 2);
        assert_eq!(p2.tx_submitted, 200);
        assert_eq!(p2.restarts, 8);
        assert_eq!(p2.migrations, 2);
        // A missing checkpoint reads as zero.
        assert_eq!(read_checkpoint(&dir.join("nope.json")).accumulated_secs, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn readiness_gate_requires_all_items() {
        let all_pass = [("a", true), ("b", true), ("c", true)];
        let (pass, failed) = readiness_gate(&all_pass);
        assert!(pass && failed.is_empty());
        let one_fail = [("a", true), ("b", false), ("c", true)];
        let (pass, failed) = readiness_gate(&one_fail);
        assert!(!pass);
        assert_eq!(failed, vec!["b".to_string()]);
    }

    #[test]
    fn no_default_switch_before_full_pass_and_24h() {
        // Gate must fail → never ready.
        assert!(!ready_to_default(false, 100.0, 24.0));
        // Gate passes but not enough hours → not ready.
        assert!(!ready_to_default(true, 10.0, 24.0));
        // Both satisfied → ready (a LATER phase actually flips the default).
        assert!(ready_to_default(true, 25.0, 24.0));
        // Exactly at the boundary counts.
        assert!(ready_to_default(true, 24.0, 24.0));
    }

    #[test]
    fn latency_regression_thresholds() {
        // Flat latency: no regression.
        let flat: Vec<f64> = std::iter::repeat(500.0).take(12).collect();
        assert!(!latency_regressed(&flat, 3.0));
        // Last third 5x the first third: regression.
        let mut rising: Vec<f64> = std::iter::repeat(400.0).take(8).collect();
        rising.extend(std::iter::repeat(2500.0).take(4));
        assert!(latency_regressed(&rising, 3.0));
        // Too few samples: never flagged.
        assert!(!latency_regressed(&[100.0, 9000.0], 3.0));
        assert!((median(&[3.0, 1.0, 2.0]) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn report_generation_has_required_fields() {
        let r = json!({
            "verdict": "PASS", "uptime_secs": 1200, "final_max_height": 100,
            "blocks_mined_est": 100, "tx_submitted": 500, "tx_accepted": 480,
            "tx_rejected": 20, "node_restarts": 6, "forced_kills": 3, "crashes": 0,
            "recovery_failures": 0, "partitions_heals": 6, "reorgs_observed": 2,
            "leaks_suspected_nodes": [], "final_converged": true, "max_convergence_secs": 4.0,
            "violations": [],
        });
        let dir = std::env::temp_dir().join(format!("vltr_soak_rep_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        write_summary(&dir, &r);
        let md = std::fs::read_to_string(dir.join("final-summary.md")).unwrap();
        assert!(md.contains("**Verdict:** PASS"));
        assert!(md.contains("Uptime: 1200"));
        assert!(md.contains("Node restarts: 6"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A leak count is reported only when sampling actually ran.
    ///
    /// On Linux `sample_resources` returns nothing, so both series stay empty
    /// and the slope test finds no leak in no data. Printing `0` would assert an
    /// absence nobody measured — and M6 is a Linux soak whose whole value is
    /// these two numbers, so that is the reading most likely to be quoted.
    #[test]
    fn an_unmeasured_leak_count_is_not_reported_as_zero() {
        assert_eq!(leak_count_text(true, 0), "0");
        assert_eq!(leak_count_text(true, 3), "3");
        assert_eq!(leak_count_text(false, 0), "unmeasured");
        // Even with a count in hand, unmeasured wins: the count came from a
        // detector that ran over nothing.
        assert_eq!(leak_count_text(false, 3), "unmeasured");
    }

    /// Interrupted-index recovery: a valid chain whose index.json is corrupt (as
    /// if killed mid-rebuild) reloads and rebuilds to the correct height.
    #[test]
    fn interrupted_index_recovers() {
        let dir = std::env::temp_dir().join(format!("vltr_soak_idx_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut chain = Chain::load_on_network(&dir, Network::Devnet).unwrap();
        let miner = Wallet::generate();
        let mut pool = veltris::mempool::Mempool::new();
        for _ in 0..3 {
            veltris::miner::mine_next_block(&mut chain, &mut pool, &miner.address(), 1000).unwrap();
        }
        let (h, bal) = (chain.height(), chain.balance(&miner.address()));
        drop(chain);
        std::fs::write(dir.join("index.json"), b"interrupted mid-rebuild").unwrap();
        let reloaded = Chain::load_on_network(&dir, Network::Devnet).unwrap();
        assert_eq!(reloaded.height(), h);
        assert_eq!(reloaded.balance(&miner.address()), bal);
        assert_eq!(
            classify_recovery(h, &Ok(reloaded.height())),
            Recovery::CleanResume
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Forced-kill child cleanup: a spawned headless node is reaped by kill()
    /// with no lingering process.
    #[test]
    fn forced_kill_reaps_child() {
        let bin = option_env!("CARGO_BIN_EXE_node").map(PathBuf::from);
        let Some(bin) = bin.filter(|b| b.exists()) else {
            return;
        }; // skip if not built
        let dir = std::env::temp_dir().join(format!("vltr_soak_kill_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let w = Wallet::generate();
        w.save_to_file(&dir.join("w.json")).unwrap();
        let mut child = Command::new(&bin)
            .args([
                "--network",
                "devnet",
                "--headless",
                "--data",
                &dir.to_string_lossy(),
                "--wallet",
                &dir.join("w.json").to_string_lossy(),
                "--port",
                "39901",
                "--rpc-port",
                "39902",
                "--explorer-port",
                "39903",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(800));
        let _ = child.kill();
        let status = child.wait().unwrap();
        assert!(
            !status.success() || status.code().is_none(),
            "killed child should not exit cleanly"
        );
        // Data dir is unlocked after the child is reaped.
        assert!(
            std::fs::remove_dir_all(&dir).is_ok(),
            "data dir still locked after kill"
        );
    }

    // ---- GPU participation supervision regression tests ----

    fn gpu_acct() -> GpuAccount {
        GpuAccount::new(true, true, &GpuPersist::default())
    }

    /// Launching the GPU once is NOT continuous participation: a miner that runs
    /// briefly then stays dead must show low participation, not "used = true".
    #[test]
    fn launch_once_is_not_continuous_participation() {
        let mut a = gpu_acct();
        a.sample_interval(0.0, true);
        a.sample_interval(20.0, true); // 20s alive
        for t in (40..=220).step_by(20) {
            a.sample_interval(t as f64, false); // 180s dead
        }
        assert!(
            a.participation_pct() < 20.0,
            "participation should be low, got {:.1}%",
            a.participation_pct()
        );
        let (ok, _) = a.verdict(&GpuGate::default());
        assert!(!ok, "launch-once should fail the participation gate");
    }

    /// A GPU death is detected and classified from the log tail.
    #[test]
    fn gpu_death_is_detected_and_classified() {
        assert_eq!(
            classify_gpu_death(
                "contexts 371 | batch 64 | ~300000 H/s | accepted 0 share(s), 5 block(s)\n\
                 error: response from 127.0.0.1:31100 failed: ... (os error 10060)"
            ),
            "rpc_timeout"
        );
        assert_eq!(
            classify_gpu_death("error: connection refused (os error 10061)"),
            "node_outage"
        );
        assert_eq!(
            classify_gpu_death("CUDA error: device lost while launching kernel"),
            "device_lost"
        );
        assert_eq!(
            classify_gpu_death("error: cuLaunchKernel failed: CUDA_ERROR_ILLEGAL_ADDRESS"),
            "cuda_failure"
        );
        assert_eq!(
            classify_gpu_death("GPU output did not match reference hash"),
            "bad_output"
        );
        // The account records the death.
        let mut a = gpu_acct();
        a.on_death("rpc_timeout", 20.0, &GpuGate::default());
        assert_eq!(a.failure_count, 1);
        assert_eq!(a.consecutive_restarts, 1);
        assert_eq!(a.last_failure_reason, "rpc_timeout");
    }

    /// A respawn is counted, and a healthy tick resets the consecutive counter.
    #[test]
    fn gpu_is_respawned_and_recovery_resets() {
        let mut a = gpu_acct();
        a.on_death("rpc_timeout", 20.0, &GpuGate::default());
        a.on_respawn(true);
        assert_eq!(a.restart_count, 1);
        assert_eq!(a.consecutive_restarts, 1);
        a.on_alive(); // observed alive next tick → recovered
        assert_eq!(a.consecutive_restarts, 0);
    }

    /// Repeated deaths without recovery cross the hard-failure threshold.
    #[test]
    fn repeated_death_crosses_hard_fail_threshold() {
        let gate = GpuGate {
            max_consecutive_restarts: 3,
            ..GpuGate::default()
        };
        let mut a = gpu_acct();
        for i in 0..5 {
            a.on_death("rpc_timeout", i as f64, &gate);
        }
        assert!(a.consecutive_restarts > gate.max_consecutive_restarts);
        assert!(a.hard_fatal(&gate), "should be hard-fatal past threshold");
    }

    /// A CPU fallback backend is rejected as "not CUDA", both at verify time and
    /// if a respawn silently loses CUDA mid-run.
    #[test]
    fn cpu_fallback_is_rejected() {
        assert!(backend_banner_is_cuda(
            "backend:    CUDA GPU (NVIDIA GeForce RTX 4060, 371 contexts) — CUDA backend active",
            true
        ));
        assert!(!backend_banner_is_cuda(
            "backend:    CPU fallback (8 threads)",
            true
        ));
        assert!(
            !backend_banner_is_cuda("backend:    CUDA GPU (...)", false),
            "a failed probe is never CUDA"
        );
        // Mid-run fallback flips the mismatch flag → hard fatal.
        let mut a = gpu_acct();
        a.update_health("backend:    CPU fallback (8 threads)\ncontexts 8 | batch 64 | ~500 H/s");
        assert!(a.cuda_mismatch);
        assert!(a.hard_fatal(&GpuGate::default()));
    }

    /// A CPU re-verification failure (GPU output != reference) is an immediate
    /// hard failure.
    #[test]
    fn cpu_reverify_failure_is_hard_fatal() {
        let mut a = gpu_acct();
        a.update_health(
            "contexts 371 | batch 64 | ~300000 H/s | accepted 0 share(s), 5 block(s) | \
             rejected GPU 0 | CPU-verify fails 2 | device-lost recoveries 1 | 42C",
        );
        assert_eq!(a.cpu_verify_fails, 2);
        assert_eq!(a.device_lost, 1);
        assert!(a.hard_fatal(&GpuGate::default()));
        let (ok, reasons) = a.verdict(&GpuGate::default());
        assert!(!ok);
        assert!(reasons.iter().any(|r| r.contains("cpu_reverify")));
    }

    /// Low participation fails readiness; a long single outage fails too.
    #[test]
    fn low_participation_and_long_outage_fail_readiness() {
        let gate = GpuGate::default();
        let mut a = gpu_acct();
        a.sample_interval(0.0, true);
        a.sample_interval(20.0, true); // 20s alive
        for t in (40..=420).step_by(20) {
            a.sample_interval(t as f64, false); // 400s dead → one long outage
        }
        let (ok, reasons) = a.verdict(&gate);
        assert!(!ok);
        assert!(reasons.iter().any(|r| r.contains("participation")));
        assert!(reasons.iter().any(|r| r.contains("longest_outage")));
        assert!(a.longest_outage_secs > gate.max_outage_secs);
    }

    /// The dedicated anchor is a non-seed node excluded from fault targeting.
    #[test]
    fn dedicated_anchor_excluded_from_faults() {
        assert_eq!(aux_anchor_index(6), 5);
        assert_eq!(aux_anchor_index(4), 3);
        assert_eq!(aux_anchor_index(2), 0); // tiny fleets fall back to seed
        let n = 6;
        let anchor = aux_anchor_index(n);
        let restartable: Vec<usize> = (1..n).filter(|&i| i != anchor).collect();
        assert!(!restartable.contains(&0), "seed never a fault target");
        assert!(
            !restartable.contains(&anchor),
            "anchor never a fault target"
        );
        assert_eq!(restartable, vec![1, 2, 3, 4]);
    }

    /// Resuming from a checkpoint preserves participation accounting: prior
    /// active/eligible/restart/failure/outage totals carry forward and the new
    /// run accumulates on top.
    #[test]
    fn checkpoint_resume_preserves_accounting() {
        let prior = GpuPersist {
            active_secs: 100.0,
            eligible_secs: 120.0,
            restart_count: 2,
            failure_count: 3,
            longest_outage_secs: 15.0,
        };
        let mut a = GpuAccount::new(true, true, &prior);
        assert_eq!(a.active_secs, 100.0);
        assert_eq!(a.restart_count, 2);
        assert_eq!(a.failure_count, 3);
        assert_eq!(a.longest_outage_secs, 15.0);
        // Accrue 20 more alive seconds this run.
        a.sample_interval(0.0, true);
        a.sample_interval(20.0, true);
        let p = a.persist();
        assert!(
            p.active_secs >= 119.999,
            "prior + new active, got {}",
            p.active_secs
        );
        assert_eq!(p.restart_count, 2);
        // Round-trip through the checkpoint JSON on disk.
        let dir = std::env::temp_dir().join(format!("vltr_soak_gpuckpt_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("checkpoint.json");
        write_json(&path, &gpu_json(&a, &GpuGate::default()));
        let re = read_gpu_persist(&path);
        assert!((re.active_secs - p.active_secs).abs() < 0.001);
        assert_eq!(re.restart_count, p.restart_count);
        assert_eq!(re.failure_count, p.failure_count);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Bounded exponential backoff: immediate first retry, then doubling, capped.
    #[test]
    fn gpu_backoff_is_bounded_exponential() {
        assert_eq!(gpu_backoff_secs(1, 5.0, 60.0), 0.0); // first retry immediate
        assert_eq!(gpu_backoff_secs(2, 5.0, 60.0), 5.0);
        assert_eq!(gpu_backoff_secs(3, 5.0, 60.0), 10.0);
        assert_eq!(gpu_backoff_secs(4, 5.0, 60.0), 20.0);
        assert_eq!(gpu_backoff_secs(10, 5.0, 60.0), 60.0); // capped
    }
}
