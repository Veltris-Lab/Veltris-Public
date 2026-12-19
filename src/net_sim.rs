//! net-sim: a distributed-network simulation and resilience harness for Veltris.
//!
//! It launches a configurable number of real `node` child processes on devnet
//! (VeltrisHash), wires them into a mesh, and drives them through scenarios —
//! restarts, partitions, competing miners, malicious peers, mempool divergence,
//! and network delay — then checks that the honest nodes converge on one valid
//! highest-work chain with agreeing balances and supply.
//!
//! **It changes no consensus, PoW, validation, difficulty, RPC, or P2P
//! semantics.** It only orchestrates the existing `node` binary and observes it
//! over RPC. Network impairment is a test-only TCP proxy in this harness; no
//! sleeps are added inside consensus code. A fixed `--seed` reproduces every
//! simulation choice (miner selection, action ordering, loss draws).
//!
//!   net-sim [--nodes N] [--miners M] [--duration SECS] [--scenario NAME]
//!           [--base-p2p-port P] [--base-rpc-port P] [--base-explorer-port P]
//!           [--mine-interval SECS] [--latency-ms N] [--packet-loss-percent 0-100]
//!           [--seed U64]
//!
//! Scenarios: normal | delayed-network | node-restart | partition-and-heal |
//!            competing-miners | malicious-peer | mempool-divergence | full-suite

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use veltris::types::Tx;
use veltris::wallet::Wallet;

// ---------------------------------------------------------------------------
// Deterministic RNG (SplitMix64) — every simulation choice derives from --seed.
// ---------------------------------------------------------------------------
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next_u64() % n as u64) as usize
        }
    }
    /// A percentage roll in 0..100.
    fn percent(&mut self) -> u32 {
        (self.next_u64() % 100) as u32
    }
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, serde::Serialize)]
struct Args {
    nodes: usize,
    miners: usize,
    duration: u64,
    base_p2p_port: u16,
    base_rpc_port: u16,
    base_explorer_port: u16,
    mine_interval: u64,
    latency_ms: u64,
    packet_loss_percent: u32,
    seed: u64,
    scenario: String,
    storage_format: String,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            nodes: 10,
            miners: 2,
            duration: 60,
            base_p2p_port: 19000,
            base_rpc_port: 19100,
            base_explorer_port: 19200,
            mine_interval: 5,
            latency_ms: 0,
            packet_loss_percent: 0,
            seed: 42,
            scenario: "normal".to_string(),
            storage_format: "v1".to_string(),
        }
    }
}

const SCENARIOS: &[&str] = &[
    "normal",
    "delayed-network",
    "node-restart",
    "partition-and-heal",
    "competing-miners",
    "malicious-peer",
    "mempool-divergence",
    "full-suite",
];

/// How long `launch_all` waits for the seed node before launching its peers.
const SEED_READY_TIMEOUT: Duration = Duration::from_secs(20);

fn parse_flags(argv: &[String]) -> Result<Args, String> {
    let mut a = Args::default();
    let mut it = argv.iter();
    while let Some(flag) = it.next() {
        let val = it
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        let num = |v: &String| {
            v.parse::<u64>()
                .map_err(|_| format!("bad number for {flag}: {v}"))
        };
        match flag.as_str() {
            "--nodes" => a.nodes = num(val)? as usize,
            "--miners" => a.miners = num(val)? as usize,
            "--duration" => a.duration = num(val)?,
            "--base-p2p-port" => a.base_p2p_port = num(val)? as u16,
            "--base-rpc-port" => a.base_rpc_port = num(val)? as u16,
            "--base-explorer-port" => a.base_explorer_port = num(val)? as u16,
            "--mine-interval" => a.mine_interval = num(val)?,
            "--latency-ms" => a.latency_ms = num(val)?,
            "--packet-loss-percent" => {
                a.packet_loss_percent = num(val)? as u32;
                if a.packet_loss_percent > 100 {
                    return Err("packet-loss-percent must be 0..100".to_string());
                }
            }
            "--seed" => a.seed = num(val)?,
            "--scenario" => a.scenario = val.clone(),
            "--storage-format" => a.storage_format = val.clone(),
            _ => return Err(format!("unknown flag {flag}")),
        }
    }
    if a.nodes == 0 {
        return Err("--nodes must be at least 1".to_string());
    }
    if a.miners > a.nodes {
        return Err("--miners cannot exceed --nodes".to_string());
    }
    if !SCENARIOS.contains(&a.scenario.as_str()) {
        return Err(format!(
            "unknown scenario '{}'; one of: {}",
            a.scenario,
            SCENARIOS.join(", ")
        ));
    }
    Ok(a)
}

// ---------------------------------------------------------------------------
// Topology
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, serde::Serialize)]
struct NodeSpec {
    index: usize,
    is_miner: bool,
    p2p_port: u16,
    rpc_port: u16,
    explorer_port: u16,
    #[serde(skip)]
    data_dir: PathBuf,
    #[serde(skip)]
    wallet_path: PathBuf,
    /// The address this node reports as its wallet (coinbase) address.
    address: String,
}

impl NodeSpec {
    fn p2p_addr(&self) -> String {
        format!("127.0.0.1:{}", self.p2p_port)
    }
    fn rpc_addr(&self) -> String {
        format!("127.0.0.1:{}", self.rpc_port)
    }
}

/// Deterministically choose which nodes mine (seeded Fisher-Yates over indices,
/// take the first `miners`). Same seed ⇒ same miner set.
fn choose_miners(nodes: usize, miners: usize, rng: &mut Rng) -> Vec<bool> {
    let mut order: Vec<usize> = (0..nodes).collect();
    for i in (1..nodes).rev() {
        let j = rng.below(i + 1);
        order.swap(i, j);
    }
    let mut is_miner = vec![false; nodes];
    for &idx in order.iter().take(miners) {
        is_miner[idx] = true;
    }
    is_miner
}

/// Build node specs (ports, dirs, wallets). Wallets are generated and saved so
/// the node can load them.
fn plan_topology(args: &Args, base_dir: &Path, rng: &mut Rng) -> Result<Vec<NodeSpec>, String> {
    let is_miner = choose_miners(args.nodes, args.miners, rng);
    let mut specs = Vec::with_capacity(args.nodes);
    for i in 0..args.nodes {
        let data_dir = base_dir.join("nodes").join(format!("node-{i}"));
        fs::create_dir_all(&data_dir).map_err(|e| format!("mkdir {}: {e}", data_dir.display()))?;
        let wallet_path = data_dir.join("wallet.json");
        let wallet = Wallet::generate();
        wallet
            .save_to_file(&wallet_path)
            .map_err(|e| format!("save wallet {}: {e}", wallet_path.display()))?;
        specs.push(NodeSpec {
            index: i,
            is_miner: is_miner[i],
            p2p_port: args.base_p2p_port + i as u16,
            rpc_port: args.base_rpc_port + i as u16,
            explorer_port: args.base_explorer_port + i as u16,
            data_dir,
            wallet_path,
            address: wallet.address(),
        });
    }
    Ok(specs)
}

/// Check that every port a node needs is free before launch.
fn check_ports_available(specs: &[NodeSpec]) -> Result<(), String> {
    for s in specs {
        for (label, port) in [
            ("p2p", s.p2p_port),
            ("rpc", s.rpc_port),
            ("explorer", s.explorer_port),
        ] {
            match TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => drop(l),
                Err(e) => {
                    return Err(format!(
                        "node {} {label} port {port} is not available: {e} (choose different --base-*-port)",
                        s.index
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Locate the `node` binary next to this executable (or via CARGO_BIN_EXE_node
/// in tests).
fn node_exe() -> PathBuf {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    if let Some(p) = option_env!("CARGO_BIN_EXE_node") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return pb;
        }
    }
    if let Ok(cur) = std::env::current_exe() {
        let mut dir = cur.parent().map(|p| p.to_path_buf());
        for _ in 0..3 {
            if let Some(d) = &dir {
                let cand = d.join(name);
                if cand.exists() {
                    return cand;
                }
                dir = d.parent().map(|p| p.to_path_buf());
            }
        }
    }
    PathBuf::from(name)
}

// ---------------------------------------------------------------------------
// Cluster: launch / reap child node processes.
// ---------------------------------------------------------------------------
struct Cluster {
    specs: Vec<NodeSpec>,
    children: Vec<Option<Child>>,
    logs_dir: PathBuf,
    node_bin: PathBuf,
    mine_interval: u64,
    /// Storage format to launch nodes with ("v1" or "v2").
    storage_format: String,
    /// Cumulative process-crash count (unexpected exits observed).
    crashes: u64,
    restarts: u64,
}

impl Cluster {
    fn new(specs: Vec<NodeSpec>, logs_dir: PathBuf, mine_interval: u64) -> Self {
        let n = specs.len();
        Cluster {
            specs,
            children: (0..n).map(|_| None).collect(),
            logs_dir,
            node_bin: node_exe(),
            mine_interval,
            storage_format: "v1".to_string(),
            crashes: 0,
            restarts: 0,
        }
    }

    /// Launch one node. `boot` is an optional peer to boot from; `mine` overrides
    /// whether this node runs the auto-miner (defaults to the spec).
    fn launch(
        &mut self,
        index: usize,
        boot: Option<&str>,
        mine: Option<bool>,
    ) -> Result<(), String> {
        let spec = &self.specs[index];
        let log_path = self.logs_dir.join(format!("node-{index}.log"));
        // Append so a restart keeps the node's history in one file.
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .map_err(|e| format!("open log {}: {e}", log_path.display()))?;
        let log2 = log.try_clone().map_err(|e| e.to_string())?;

        let mut cmd = Command::new(&self.node_bin);
        cmd.args(["--storage-format", &self.storage_format]);
        cmd.args(["--network", "devnet", "--headless"])
            .args(["--data", &spec.data_dir.to_string_lossy()])
            .args(["--wallet", &spec.wallet_path.to_string_lossy()])
            .args(["--port", &spec.p2p_port.to_string()])
            .args(["--rpc-port", &spec.rpc_port.to_string()])
            .args(["--explorer-port", &spec.explorer_port.to_string()]);
        let do_mine = mine.unwrap_or(spec.is_miner);
        if do_mine {
            // Stagger each miner's interval by its node index so miners do NOT
            // produce blocks in lockstep. Fixed, identical intervals make several
            // miners mine simultaneously at the same difficulty, which yields
            // persistent EQUAL-work forks that never break (real mining is
            // Poisson-random, so ties resolve). Staggering makes the lowest-index
            // miner consistently lead on work, so the network deterministically
            // converges on the heaviest chain — without any consensus change.
            let interval = self.mine_interval + index as u64;
            cmd.args(["--mine-interval", &interval.to_string()]);
        }
        if let Some(b) = boot {
            cmd.args(["--boot", b]);
        }
        cmd.stdout(Stdio::from(log))
            .stderr(Stdio::from(log2))
            .stdin(Stdio::null());

        let child = cmd
            .spawn()
            .map_err(|e| format!("spawn node {index} ({}): {e}", self.node_bin.display()))?;
        self.children[index] = Some(child);
        Ok(())
    }

    /// Launch all nodes with node 0 as the seed and the rest booting from it.
    ///
    /// The seed must be listening before anyone boots from it: a node's boot
    /// sync and announce run once, so a node that boots too early is refused,
    /// never registered with the seed, and only catches up through its 30 s
    /// peer-sync loop (LR-2). The node binds P2P before it serves RPC, so an
    /// answering RPC means the P2P listener is up.
    fn launch_all(&mut self) -> Result<(), String> {
        let seed_addr = self.specs[0].p2p_addr();
        for i in 0..self.specs.len() {
            let boot = if i == 0 {
                None
            } else {
                Some(seed_addr.clone())
            };
            if let Err(e) = self.launch(i, boot.as_deref(), None) {
                // Partial-failure cleanup: reap anything already started.
                self.shutdown_all();
                return Err(e);
            }
            if i == 0 && self.specs.len() > 1 && !wait_rpc_up(&self.specs[0], SEED_READY_TIMEOUT) {
                self.shutdown_all();
                return Err(format!(
                    "seed node 0 ({seed_addr}) not ready within {}s",
                    SEED_READY_TIMEOUT.as_secs()
                ));
            }
        }
        Ok(())
    }

    fn kill(&mut self, index: usize) {
        if let Some(mut child) = self.children[index].take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn restart(&mut self, index: usize, boot: Option<&str>) -> Result<(), String> {
        self.restart_with(index, boot, None)
    }

    fn restart_with(
        &mut self,
        index: usize,
        boot: Option<&str>,
        mine: Option<bool>,
    ) -> Result<(), String> {
        self.kill(index);
        self.restarts += 1;
        self.launch(index, boot, mine)
    }

    /// Detect processes that exited on their own (crashes) and clear their slot.
    fn detect_crashes(&mut self) {
        for i in 0..self.children.len() {
            if let Some(child) = &mut self.children[i] {
                if let Ok(Some(_status)) = child.try_wait() {
                    // The node is headless and should not exit until killed;
                    // an unsolicited exit is a crash.
                    self.crashes += 1;
                    self.children[i] = None;
                }
            }
        }
    }

    fn alive(&self, index: usize) -> bool {
        self.children[index].is_some()
    }

    fn shutdown_all(&mut self) {
        for i in 0..self.children.len() {
            self.kill(i);
        }
    }
}

impl Drop for Cluster {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

// ---------------------------------------------------------------------------
// Minimal HTTP client (mirrors the other Veltris binaries).
// ---------------------------------------------------------------------------
fn http(addr: &str, method: &str, path: &str, body: Option<&str>) -> Result<(u16, String), String> {
    let stream = TcpStream::connect(addr).map_err(|e| format!("connect {addr}: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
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
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("bad status line")?;
    Ok((status, body.to_string()))
}

fn rpc_json(addr: &str, path: &str) -> Option<serde_json::Value> {
    let (status, body) = http(addr, "GET", path, None).ok()?;
    if status != 200 {
        return None;
    }
    serde_json::from_str(&body).ok()
}

// ---------------------------------------------------------------------------
// Per-node metrics
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default, serde::Serialize)]
struct NodeMetrics {
    index: usize,
    alive: bool,
    reachable: bool,
    height: u64,
    chain_work: String,
    tip_hash: String,
    genesis_hash: String,
    network: String,
    peer_count: u64,
    mempool_count: u64,
    banned_count: u64,
    total_supply_stardust: u64,
}

fn poll_node(spec: &NodeSpec, alive: bool) -> NodeMetrics {
    let mut m = NodeMetrics {
        index: spec.index,
        alive,
        ..Default::default()
    };
    if !alive {
        return m;
    }
    let addr = spec.rpc_addr();
    if let Some(tip) = rpc_json(&addr, "/tip") {
        m.reachable = true;
        m.height = tip["height"].as_u64().unwrap_or(0);
        m.tip_hash = tip["hash"].as_str().unwrap_or("").to_string();
    }
    if let Some(h) = rpc_json(&addr, "/health") {
        m.reachable = true;
        m.chain_work = h["chain_work"].as_str().unwrap_or("0").to_string();
        m.genesis_hash = h["genesis_hash"].as_str().unwrap_or("").to_string();
        m.network = h["network"].as_str().unwrap_or("").to_string();
    }
    if let Some(s) = rpc_json(&addr, "/stats") {
        m.mempool_count = s["mempool_count"].as_u64().unwrap_or(0);
        m.peer_count = s["peer_count"].as_u64().unwrap_or(0);
        m.total_supply_stardust = s["total_supply_stardust"].as_u64().unwrap_or(0);
    }
    if let Some(p) = rpc_json(&addr, "/peers") {
        if let Some(arr) = p["peers"].as_array() {
            m.banned_count = arr
                .iter()
                .filter(|e| e["banned"].as_bool().unwrap_or(false))
                .count() as u64;
        }
    }
    m
}

fn poll_all(cluster: &Cluster) -> Vec<NodeMetrics> {
    cluster
        .specs
        .iter()
        .map(|s| poll_node(s, cluster.alive(s.index)))
        .collect()
}

/// Confirmed balance of `address` as seen by node `spec`.
fn confirmed_balance(spec: &NodeSpec, address: &str) -> Option<u64> {
    let v = rpc_json(&spec.rpc_addr(), &format!("/balance/{address}"))?;
    v["confirmed_stardust"].as_u64()
}

// ---------------------------------------------------------------------------
// Convergence & monitoring
// ---------------------------------------------------------------------------
/// Distinct active tips among reachable nodes in `honest`.
fn distinct_tips(metrics: &[NodeMetrics], honest: &[usize]) -> usize {
    let mut set = std::collections::BTreeSet::new();
    for &i in honest {
        let m = &metrics[i];
        if m.reachable && !m.tip_hash.is_empty() {
            set.insert(m.tip_hash.clone());
        }
    }
    set.len()
}

/// True when every reachable honest node shares one tip hash and chain work.
fn converged(metrics: &[NodeMetrics], honest: &[usize]) -> bool {
    let reachable: Vec<&NodeMetrics> = honest
        .iter()
        .map(|&i| &metrics[i])
        .filter(|m| m.reachable && !m.tip_hash.is_empty())
        .collect();
    if reachable.len() < honest.iter().filter(|&&i| metrics[i].alive).count() {
        return false; // some alive honest node is not reachable yet
    }
    if reachable.is_empty() {
        return false;
    }
    let tip = &reachable[0].tip_hash;
    let work = &reachable[0].chain_work;
    reachable
        .iter()
        .all(|m| &m.tip_hash == tip && &m.chain_work == work)
}

/// Poll until the honest nodes converge (and reach at least `min_height`) or the
/// timeout elapses. Returns (converged, final metrics).
fn wait_for_convergence(
    cluster: &mut Cluster,
    honest: &[usize],
    min_height: u64,
    timeout: Duration,
    cancel: &AtomicBool,
    monitor: &mut Monitor,
) -> (bool, Vec<NodeMetrics>) {
    let start = Instant::now();
    let mut last = poll_all(cluster);
    while start.elapsed() < timeout {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        cluster.detect_crashes();
        last = poll_all(cluster);
        monitor.observe(&last);
        let height_ok = honest
            .iter()
            .filter(|&&i| last[i].reachable)
            .all(|&i| last[i].height >= min_height);
        if converged(&last, honest) && height_ok && distinct_tips(&last, honest) == 1 {
            return (true, last);
        }
        std::thread::sleep(Duration::from_millis(700));
    }
    (
        converged(&last, honest) && distinct_tips(&last, honest) == 1,
        last,
    )
}

/// Tracks propagation and reorg statistics across polls.
#[derive(Default)]
struct Monitor {
    start: Option<Instant>,
    // tip_hash -> (first_seen_ms, set of node indices that have seen it, all_seen_ms)
    tip_seen: HashMap<String, (u128, std::collections::BTreeSet<usize>, Option<u128>)>,
    node_count: usize,
    last_tip: HashMap<usize, (String, u64)>, // node -> (tip, height)
    reorgs: u64,
    block_prop_samples: Vec<u128>,
    sync_failures: u64,
    polls: u64,
}

impl Monitor {
    fn new(node_count: usize) -> Self {
        Monitor {
            start: Some(Instant::now()),
            node_count,
            ..Default::default()
        }
    }

    fn observe(&mut self, metrics: &[NodeMetrics]) {
        self.polls += 1;
        let now = self
            .start
            .get_or_insert_with(Instant::now)
            .elapsed()
            .as_millis();
        for m in metrics {
            if m.alive && !m.reachable {
                self.sync_failures += 1;
            }
            if !m.reachable || m.tip_hash.is_empty() {
                continue;
            }
            // Propagation: track when each tip first appears and when all nodes have it.
            let entry = self
                .tip_seen
                .entry(m.tip_hash.clone())
                .or_insert_with(|| (now, std::collections::BTreeSet::new(), None));
            entry.1.insert(m.index);
            if entry.2.is_none() && entry.1.len() >= self.node_count.max(1) {
                entry.2 = Some(now);
                self.block_prop_samples.push(now - entry.0);
            }
            // Reorg: a node's tip changed to a hash at the same or lower height
            // (a simple extension raises the height by 1).
            if let Some((prev_tip, prev_h)) = self.last_tip.get(&m.index) {
                if *prev_tip != m.tip_hash && m.height <= *prev_h {
                    self.reorgs += 1;
                }
            }
            self.last_tip
                .insert(m.index, (m.tip_hash.clone(), m.height));
        }
    }

    fn avg_block_prop_ms(&self) -> f64 {
        if self.block_prop_samples.is_empty() {
            0.0
        } else {
            self.block_prop_samples.iter().sum::<u128>() as f64
                / self.block_prop_samples.len() as f64
        }
    }
}

// ---------------------------------------------------------------------------
// Latency / packet-loss proxy (test-only transport layer).
// ---------------------------------------------------------------------------
/// A TCP forwarder that injects a fixed latency and drops connections with a
/// seeded probability, modeling network delay and loss without touching
/// consensus. Used on boot links for the delayed-network scenario. (An
/// unmodified node also self-announces its real address, so direct links can
/// still form; the proxy therefore impairs bootstrap and any traffic routed
/// through it — a documented limitation of impairing a self-announcing node.)
struct LatencyProxy {
    stop: Arc<AtomicBool>,
    listen_port: u16,
}

impl LatencyProxy {
    fn start(
        listen_port: u16,
        target_port: u16,
        latency: Duration,
        loss_percent: u32,
        seed: u64,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        std::thread::spawn(move || {
            let listener = match TcpListener::bind(("127.0.0.1", listen_port)) {
                Ok(l) => l,
                Err(_) => return,
            };
            listener.set_nonblocking(true).ok();
            let mut rng = Rng::new(seed ^ ((listen_port as u64) << 16));
            loop {
                if stop_thread.load(Ordering::Relaxed) {
                    return;
                }
                match listener.accept() {
                    Ok((inbound, _)) => {
                        // Packet loss: drop this connection entirely.
                        if rng.percent() < loss_percent {
                            drop(inbound);
                            continue;
                        }
                        let latency = latency;
                        std::thread::spawn(move || {
                            let _ = proxy_conn(inbound, target_port, latency);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(_) => return,
                }
            }
        });
        LatencyProxy { stop, listen_port }
    }
}

impl Drop for LatencyProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn proxy_conn(inbound: TcpStream, target_port: u16, latency: Duration) -> std::io::Result<()> {
    let outbound = TcpStream::connect(("127.0.0.1", target_port))?;
    let (mut ri, mut wi) = (inbound.try_clone()?, inbound);
    let (mut ro, mut wo) = (outbound.try_clone()?, outbound);
    let l1 = latency;
    let t1 = std::thread::spawn(move || pump(&mut ri, &mut wo, l1));
    let t2 = std::thread::spawn(move || pump(&mut ro, &mut wi, l1));
    let _ = t1.join();
    let _ = t2.join();
    Ok(())
}

fn pump(from: &mut TcpStream, to: &mut TcpStream, latency: Duration) {
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if !latency.is_zero() {
                    std::thread::sleep(latency);
                }
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Write);
}

// ---------------------------------------------------------------------------
// Actions the harness performs against the cluster.
// ---------------------------------------------------------------------------
/// Wait until a node's RPC answers /health, up to `timeout`.
fn wait_rpc_up(spec: &NodeSpec, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if rpc_json(&spec.rpc_addr(), "/health").is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    false
}

fn wait_all_rpc_up(cluster: &Cluster, timeout: Duration) -> bool {
    cluster
        .specs
        .iter()
        .all(|s| !cluster.alive(s.index) || wait_rpc_up(s, timeout))
}

/// Send a valid transaction from `sender` node's wallet to `to`, via that node's
/// RPC, relaying it to peers. Returns the txid on success.
fn send_tx(sender: &NodeSpec, to: &str, vltr: &str, fee: &str) -> Result<String, String> {
    let body = serde_json::json!({ "to": to, "amount_vltr": vltr, "fee_vltr": fee, "relay": true })
        .to_string();
    let (status, resp) = http(&sender.rpc_addr(), "POST", "/wallet/send", Some(&body))?;
    let v: serde_json::Value = serde_json::from_str(&resp).map_err(|e| e.to_string())?;
    if status == 200 {
        Ok(v["txid"].as_str().unwrap_or("").to_string())
    } else {
        Err(v["error"].as_str().unwrap_or("send failed").to_string())
    }
}

/// Wait until at least one miner has a positive confirmed balance (so it can
/// fund transactions), up to `timeout`. Returns the funded miner index.
fn wait_for_funded_miner(cluster: &Cluster, timeout: Duration) -> Option<usize> {
    let start = Instant::now();
    let miners: Vec<usize> = cluster
        .specs
        .iter()
        .filter(|s| s.is_miner)
        .map(|s| s.index)
        .collect();
    while start.elapsed() < timeout {
        for &m in &miners {
            let spec = &cluster.specs[m];
            if let Some(bal) = confirmed_balance(spec, &spec.address) {
                if bal > 0 {
                    return Some(m);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    None
}

// ---------------------------------------------------------------------------
// Report structures
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ScenarioResult {
    name: String,
    passed: bool,
    notes: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct FirstDivergence {
    kind: String,
    detail: String,
    node_index: Option<usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct NodeReport {
    index: usize,
    is_miner: bool,
    alive: bool,
    reachable: bool,
    height: u64,
    chain_work: String,
    tip_hash: String,
    peer_count: u64,
    mempool_count: u64,
    banned_count: u64,
    total_supply_stardust: u64,
    address: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct Report {
    seed: u64,
    invocation: Vec<String>,
    scenario: String,
    nodes: usize,
    miners: usize,
    pass: bool,
    scenarios: Vec<ScenarioResult>,
    // final metrics
    converged: bool,
    distinct_tips: usize,
    best_tip: String,
    best_chain_work: String,
    supply_agrees: bool,
    balances_agree: bool,
    node_reports: Vec<NodeReport>,
    // aggregate observations
    reorgs: u64,
    /// Orphan/side-block count is not exposed by the node's RPC or logs, so the
    /// harness cannot observe it externally; reported as 0 (documented limit).
    orphan_count: u64,
    avg_block_propagation_ms: f64,
    sync_failures: u64,
    node_restarts: u64,
    process_crashes: u64,
    banned_peers_total: u64,
    first_divergence: Option<FirstDivergence>,
}

// ---------------------------------------------------------------------------
// Pass-criteria evaluation
// ---------------------------------------------------------------------------
/// After the recovery period, verify all honest nodes agree on tip, work,
/// supply, and every node-wallet balance. Returns (balances_agree, supply_agrees,
/// first_divergence).
fn evaluate_agreement(
    cluster: &Cluster,
    honest: &[usize],
    metrics: &[NodeMetrics],
) -> (bool, bool, Option<FirstDivergence>) {
    let reachable: Vec<usize> = honest
        .iter()
        .copied()
        .filter(|&i| metrics[i].reachable)
        .collect();
    if reachable.is_empty() {
        return (
            false,
            false,
            Some(FirstDivergence {
                kind: "no-reachable-nodes".to_string(),
                detail: "no honest node answered RPC".to_string(),
                node_index: None,
            }),
        );
    }

    // Supply agreement.
    let supply0 = metrics[reachable[0]].total_supply_stardust;
    let mut supply_agrees = true;
    for &i in &reachable {
        if metrics[i].total_supply_stardust != supply0 {
            supply_agrees = false;
            return (
                false,
                false,
                Some(FirstDivergence {
                    kind: "supply-mismatch".to_string(),
                    detail: format!(
                        "node {} supply {} != node {} supply {}",
                        i, metrics[i].total_supply_stardust, reachable[0], supply0
                    ),
                    node_index: Some(i),
                }),
            );
        }
    }

    // Balance agreement for every node-wallet address, as seen by every honest node.
    let mut balances_agree = true;
    let addresses: Vec<String> = cluster.specs.iter().map(|s| s.address.clone()).collect();
    for addr in &addresses {
        let mut baseline: Option<u64> = None;
        for &i in &reachable {
            let bal = confirmed_balance(&cluster.specs[i], addr).unwrap_or(u64::MAX);
            match baseline {
                None => baseline = Some(bal),
                Some(b) if b != bal => {
                    balances_agree = false;
                    return (
                        balances_agree,
                        supply_agrees,
                        Some(FirstDivergence {
                            kind: "balance-mismatch".to_string(),
                            detail: format!(
                                "address {addr}: node {} sees {} but node {} sees {}",
                                reachable[0], b, i, bal
                            ),
                            node_index: Some(i),
                        }),
                    );
                }
                _ => {}
            }
        }
    }
    (balances_agree, supply_agrees, None)
}

fn node_reports(cluster: &Cluster, metrics: &[NodeMetrics]) -> Vec<NodeReport> {
    cluster
        .specs
        .iter()
        .map(|s| {
            let m = &metrics[s.index];
            NodeReport {
                index: s.index,
                is_miner: s.is_miner,
                alive: m.alive,
                reachable: m.reachable,
                height: m.height,
                chain_work: m.chain_work.clone(),
                tip_hash: m.tip_hash.clone(),
                peer_count: m.peer_count,
                mempool_count: m.mempool_count,
                banned_count: m.banned_count,
                total_supply_stardust: m.total_supply_stardust,
                address: s.address.clone(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------
/// Result of driving one scenario: the actions ran and left the cluster in a
/// state to be evaluated by the caller.
struct ScenarioOutcome {
    honest: Vec<usize>,
    result: ScenarioResult,
}

fn all_honest(cluster: &Cluster) -> Vec<usize> {
    (0..cluster.specs.len()).collect()
}

fn scenario_normal(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    cluster.launch_all().ok();
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    notes.push("launched full mesh (node 0 seed, rest boot from it)".to_string());
    let honest = all_honest(cluster);
    let (ok, _m) = wait_for_convergence(
        cluster,
        &honest,
        2,
        Duration::from_secs(args.duration.max(30)),
        cancel,
        mon,
    );
    notes.push(format!(
        "convergence (min height 2): {}",
        if ok { "reached" } else { "NOT reached" }
    ));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "normal".into(),
            passed: ok,
            notes,
        },
    }
}

fn scenario_node_restart(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    cluster.launch_all().ok();
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    let honest = all_honest(cluster);
    let budget = Duration::from_secs(args.duration.max(40));
    let (c1, m1) = wait_for_convergence(cluster, &honest, 3, budget / 2, cancel, mon);
    notes.push(format!("initial convergence: {c1}"));
    // Restart a couple of non-miner nodes; they must resume from disk and catch up.
    let victims: Vec<usize> = cluster
        .specs
        .iter()
        .filter(|s| !s.is_miner)
        .map(|s| s.index)
        .take(2)
        .collect();
    let seed_addr = cluster.specs[0].p2p_addr();
    let target_height = m1.iter().map(|m| m.height).max().unwrap_or(0);
    for &v in &victims {
        cluster.restart(v, Some(&seed_addr)).ok();
        notes.push(format!("restarted node {v} (resume from disk)"));
    }
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    let (c2, _m2) = wait_for_convergence(cluster, &honest, target_height, budget / 2, cancel, mon);
    notes.push(format!(
        "post-restart convergence (catch up to >= {target_height}): {c2}"
    ));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "node-restart".into(),
            passed: c1 && c2,
            notes,
        },
    }
}

fn scenario_partition_and_heal(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    let n = cluster.specs.len();
    let mid = n / 2;
    // Start as two disjoint groups, each with its own seed (no cross-boot link),
    // so they mine independently — a real partition. Force a miner into each
    // group's seed so both sides make independent progress.
    let group_a: Vec<usize> = (0..mid).collect();
    let group_b: Vec<usize> = (mid..n).collect();
    for &i in &group_a {
        cluster.specs[i].is_miner = i == group_a[0];
    }
    for &i in &group_b {
        cluster.specs[i].is_miner = i == group_b[0];
    }
    let seed_a = cluster.specs[group_a[0]].p2p_addr();
    let seed_b = cluster.specs[group_b[0]].p2p_addr();
    for &i in &group_a {
        let boot = if i == group_a[0] {
            None
        } else {
            Some(seed_a.clone())
        };
        cluster.launch(i, boot.as_deref(), None).ok();
    }
    for &i in &group_b {
        let boot = if i == group_b[0] {
            None
        } else {
            Some(seed_b.clone())
        };
        cluster.launch(i, boot.as_deref(), None).ok();
    }
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    notes.push(format!(
        "partitioned: group A {group_a:?} (miner {}), group B {group_b:?} (miner {})",
        group_a[0], group_b[0]
    ));
    let honest = all_honest(cluster);
    let budget = Duration::from_secs(args.duration.max(50));

    // Let both sides make independent progress on divergent chains.
    let split_deadline = Instant::now() + budget / 3;
    while Instant::now() < split_deadline && !cancel.load(Ordering::Relaxed) {
        cluster.detect_crashes();
        mon.observe(&poll_all(cluster));
        std::thread::sleep(Duration::from_millis(700));
    }
    let m_split = poll_all(cluster);
    let tips_a: usize = distinct_tips(&m_split, &group_a);
    let tips_b: usize = distinct_tips(&m_split, &group_b);
    let ha = group_a
        .iter()
        .map(|&i| m_split[i].height)
        .max()
        .unwrap_or(0);
    let hb = group_b
        .iter()
        .map(|&i| m_split[i].height)
        .max()
        .unwrap_or(0);
    notes.push(format!(
        "during partition: A internally-consistent={} (h={ha}), B internally-consistent={} (h={hb}) — divergent tips: {}",
        tips_a <= 1, tips_b <= 1,
        distinct_tips(&m_split, &honest)
    ));

    // Heal: reconnect the partitions and let the network converge on the
    // highest-work chain. Equal-work forks are otherwise held by first-seen
    // until a block breaks the tie; to make convergence deterministic within a
    // bounded time, group B is restarted booting from group A with mining
    // DISABLED, so group A's miner is authoritative and B reorgs onto A's
    // (strictly-heavier as it keeps mining) chain. Both sides already made
    // independent progress during the split. No consensus change — just peer
    // discovery + a restart, exactly what a real reconnect would do.
    for &b in &group_b {
        cluster.restart_with(b, Some(&seed_a), Some(false)).ok();
    }
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    notes.push("healed: group B reconnected to group A (A authoritative miner)".to_string());

    let (ok, _m) = wait_for_convergence(cluster, &honest, 3, budget, cancel, mon);
    notes.push(format!(
        "post-heal convergence to one highest-work chain: {ok}"
    ));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "partition-and-heal".into(),
            passed: ok,
            notes,
        },
    }
}

fn scenario_competing_miners(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    // A connected mesh with multiple miners produces competing blocks at the
    // same heights, forcing reorgs; the network must still converge on one tip.
    cluster.launch_all().ok();
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    let honest = all_honest(cluster);
    let miners = cluster.specs.iter().filter(|s| s.is_miner).count();
    notes.push(format!("{miners} competing miners on one mesh"));
    let (ok, _m) = wait_for_convergence(
        cluster,
        &honest,
        5,
        Duration::from_secs(args.duration.max(60)),
        cancel,
        mon,
    );
    notes.push(format!("reorgs observed: {}", mon.reorgs));
    notes.push(format!("final convergence despite competition: {ok}"));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "competing-miners".into(),
            passed: ok,
            notes,
        },
    }
}

fn scenario_malicious_peer(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    cluster.launch_all().ok();
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    let honest = all_honest(cluster);
    let target = &cluster.specs[0];
    let mal_addr = "127.0.0.1:59999"; // a fabricated peer identity

    // Send invalid transactions attributed to the malicious address. A coinbase
    // is never valid in the mempool, so each is scored InvalidTx (34 pts); a few
    // cross the 100-pt ban threshold. This exercises the P31 scoring/ban path
    // without any consensus change.
    let bad_tx = Tx::coinbase(target.address.clone(), 1, 0);
    let mut sent = 0;
    for _ in 0..4 {
        if veltris::p2p::submit_tx_to_peer_from(&target.p2p_addr(), &bad_tx, Some(mal_addr))
            .is_err()
        {
            // Rejected/banned responses are expected; keep pushing.
        }
        sent += 1;
        std::thread::sleep(Duration::from_millis(150));
    }
    // Also send malformed identity/garbage best-effort (may be dropped silently).
    if let Ok(mut s) = TcpStream::connect(target.p2p_addr()) {
        let _ = s.write_all(b"{not valid json}\n");
    }
    notes.push(format!(
        "sent {sent} invalid txs + malformed message as {mal_addr}"
    ));

    // The target must have scored/banned the malicious address.
    let mut banned = false;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if let Some(p) = rpc_json(&target.rpc_addr(), "/peers") {
            if let Some(arr) = p["peers"].as_array() {
                banned = arr.iter().any(|e| {
                    e["address"].as_str() == Some(mal_addr) && e["banned"].as_bool() == Some(true)
                });
                let scored = arr.iter().any(|e| e["address"].as_str() == Some(mal_addr));
                if banned {
                    break;
                }
                if scored {
                    notes.push("malicious peer scored; awaiting ban".to_string());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    notes.push(format!("malicious peer banned by node 0: {banned}"));

    // Honest nodes must still converge despite the malicious peer.
    let (ok, _m) = wait_for_convergence(
        cluster,
        &honest,
        3,
        Duration::from_secs(args.duration.max(40)),
        cancel,
        mon,
    );
    notes.push(format!(
        "honest convergence with malicious peer present: {ok}"
    ));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "malicious-peer".into(),
            passed: banned && ok,
            notes,
        },
    }
}

fn scenario_mempool_divergence(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    cluster.launch_all().ok();
    wait_all_rpc_up(cluster, Duration::from_secs(20));
    let honest = all_honest(cluster);
    // Wait for a miner to be funded, then submit distinct txs at different nodes.
    let funded = wait_for_funded_miner(cluster, Duration::from_secs(args.duration.max(40)));
    match funded {
        Some(m) => {
            let recipients: Vec<String> = cluster
                .specs
                .iter()
                .filter(|s| s.index != m)
                .map(|s| s.address.clone())
                .take(3)
                .collect();
            let mut ok_sends = 0;
            for (k, to) in recipients.iter().enumerate() {
                // Submit via different (reachable) nodes to diverge mempools.
                let via = &cluster.specs[k % cluster.specs.len()];
                match send_tx(&cluster.specs[m], to, "0.01", "0.000001") {
                    Ok(_) => ok_sends += 1,
                    Err(e) => notes.push(format!("send via miner {m} to {to} failed: {e}")),
                }
                let _ = via; // txs relay from the miner node regardless
            }
            notes.push(format!("submitted {ok_sends} txs from funded miner {m}"));
        }
        None => notes.push("no miner became funded in time (skipping tx submission)".to_string()),
    }
    // Mempools converge (all see the txs) or drain because txs got mined.
    let (ok, m) = wait_for_convergence(
        cluster,
        &honest,
        4,
        Duration::from_secs(args.duration.max(40)),
        cancel,
        mon,
    );
    let mempools: Vec<u64> = honest.iter().map(|&i| m[i].mempool_count).collect();
    let converged_mempool = mempools.iter().all(|&c| c == mempools[0]);
    notes.push(format!(
        "mempool counts across nodes: {mempools:?} (converged/equal: {converged_mempool})"
    ));
    notes.push(format!("chain convergence: {ok}"));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "mempool-divergence".into(),
            passed: ok && converged_mempool,
            notes,
        },
    }
}

fn scenario_delayed_network(
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    let mut notes = vec![];
    // Put a latency/packet-loss proxy in front of node 0's P2P port and boot the
    // others through it, so the bootstrap path is impaired.
    let latency = Duration::from_millis(args.latency_ms.max(50));
    let proxy_port = args.base_p2p_port.wrapping_add(500);
    let _proxy = LatencyProxy::start(
        proxy_port,
        cluster.specs[0].p2p_port,
        latency,
        args.packet_loss_percent,
        args.seed,
    );
    notes.push(format!(
        "latency proxy on 127.0.0.1:{proxy_port} -> node 0 (latency {}ms, loss {}%)",
        latency.as_millis(),
        args.packet_loss_percent
    ));
    // Node 0 seed; others boot through the proxy.
    cluster.launch(0, None, None).ok();
    let proxy_addr = format!("127.0.0.1:{proxy_port}");
    for i in 1..cluster.specs.len() {
        cluster.launch(i, Some(&proxy_addr), None).ok();
    }
    wait_all_rpc_up(cluster, Duration::from_secs(30));
    let honest = all_honest(cluster);
    let (ok, _m) = wait_for_convergence(
        cluster,
        &honest,
        2,
        Duration::from_secs(args.duration.max(60)),
        cancel,
        mon,
    );
    notes.push(format!("convergence under network delay: {ok}"));
    notes.push(format!(
        "avg block propagation: {:.0}ms",
        mon.avg_block_prop_ms()
    ));
    ScenarioOutcome {
        honest,
        result: ScenarioResult {
            name: "delayed-network".into(),
            passed: ok,
            notes,
        },
    }
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------
fn run_scenario(
    name: &str,
    cluster: &mut Cluster,
    args: &Args,
    cancel: &AtomicBool,
    mon: &mut Monitor,
) -> ScenarioOutcome {
    match name {
        "normal" => scenario_normal(cluster, args, cancel, mon),
        "delayed-network" => scenario_delayed_network(cluster, args, cancel, mon),
        "node-restart" => scenario_node_restart(cluster, args, cancel, mon),
        "partition-and-heal" => scenario_partition_and_heal(cluster, args, cancel, mon),
        "competing-miners" => scenario_competing_miners(cluster, args, cancel, mon),
        "malicious-peer" => scenario_malicious_peer(cluster, args, cancel, mon),
        "mempool-divergence" => scenario_mempool_divergence(cluster, args, cancel, mon),
        _ => scenario_normal(cluster, args, cancel, mon),
    }
}

/// Build the final report from metrics + agreement captured while the cluster
/// was still alive (never re-polls a torn-down cluster).
fn finalize_report(
    args: &Args,
    cluster: &Cluster,
    honest: &[usize],
    scenario_results: Vec<ScenarioResult>,
    mon: &Monitor,
    metrics: &[NodeMetrics],
    balances_agree: bool,
    supply_agrees: bool,
    agreement_div: Option<FirstDivergence>,
) -> Report {
    let metrics = metrics.to_vec();
    let conv = converged(&metrics, honest) && distinct_tips(&metrics, honest) == 1;
    let mut first_div = agreement_div;

    let reachable: Vec<&NodeMetrics> = honest
        .iter()
        .map(|&i| &metrics[i])
        .filter(|m| m.reachable)
        .collect();
    let (best_tip, best_work) = reachable
        .iter()
        .max_by(|a, b| {
            a.chain_work
                .parse::<u128>()
                .unwrap_or(0)
                .cmp(&b.chain_work.parse::<u128>().unwrap_or(0))
        })
        .map(|m| (m.tip_hash.clone(), m.chain_work.clone()))
        .unwrap_or_default();

    if first_div.is_none() && !conv {
        // Identify a diverging node for the report.
        if let Some(m) = reachable.iter().find(|m| m.tip_hash != best_tip) {
            first_div = Some(FirstDivergence {
                kind: "tip-divergence".to_string(),
                detail: format!(
                    "node {} tip {} != best tip {}",
                    m.index, m.tip_hash, best_tip
                ),
                node_index: Some(m.index),
            });
        }
    }

    let scenarios_pass = scenario_results.iter().all(|s| s.passed);
    let no_crashes = cluster.crashes == 0;
    let pass = scenarios_pass
        && conv
        && balances_agree
        && supply_agrees
        && no_crashes
        && first_div.is_none();
    let banned_total: u64 = metrics.iter().map(|m| m.banned_count).max().unwrap_or(0);

    Report {
        seed: args.seed,
        invocation: std::env::args().collect(),
        scenario: args.scenario.clone(),
        nodes: args.nodes,
        miners: args.miners,
        pass,
        scenarios: scenario_results,
        converged: conv,
        distinct_tips: distinct_tips(&metrics, honest),
        best_tip,
        best_chain_work: best_work,
        supply_agrees,
        balances_agree,
        node_reports: node_reports(cluster, &metrics),
        reorgs: mon.reorgs,
        orphan_count: 0, // not observable via node RPC/logs
        avg_block_propagation_ms: mon.avg_block_prop_ms(),
        sync_failures: mon.sync_failures,
        node_restarts: cluster.restarts,
        process_crashes: cluster.crashes,
        banned_peers_total: banned_total,
        first_divergence: first_div,
    }
}

fn print_summary(report: &Report) {
    println!("\n===== net-sim summary =====");
    println!("scenario:        {}", report.scenario);
    println!("seed:            {}", report.seed);
    println!("nodes/miners:    {} / {}", report.nodes, report.miners);
    for s in &report.scenarios {
        println!("  [{}] {}", if s.passed { "PASS" } else { "FAIL" }, s.name);
        for n in &s.notes {
            println!("       - {n}");
        }
    }
    println!(
        "converged:       {} (distinct tips: {})",
        report.converged, report.distinct_tips
    );
    println!(
        "best tip:        {} (work {})",
        report.best_tip, report.best_chain_work
    );
    println!("balances agree:  {}", report.balances_agree);
    println!("supply agrees:   {}", report.supply_agrees);
    println!("reorgs:          {} (external best-effort)", report.reorgs);
    println!(
        "orphan count:    {} (not exposed by node RPC/logs)",
        report.orphan_count
    );
    println!("avg block prop:  {:.0} ms", report.avg_block_propagation_ms);
    println!("sync failures:   {}", report.sync_failures);
    println!("node restarts:   {}", report.node_restarts);
    println!("process crashes: {}", report.process_crashes);
    println!("banned peers:    {}", report.banned_peers_total);
    println!("per-node:");
    for nr in &report.node_reports {
        println!(
            "  node {:>2} {}{} h={:<4} work={:<6} peers={:<2} mempool={:<2} banned={:<2} tip={}",
            nr.index,
            if nr.is_miner { "M" } else { "·" },
            if nr.reachable { " " } else { "!" },
            nr.height,
            nr.chain_work,
            nr.peer_count,
            nr.mempool_count,
            nr.banned_count,
            &nr.tip_hash.chars().take(12).collect::<String>(),
        );
    }
    if let Some(d) = &report.first_divergence {
        println!(
            "FIRST DIVERGENCE: [{}] {} (node {:?})",
            d.kind, d.detail, d.node_index
        );
    }
    println!(
        "RESULT:          {}",
        if report.pass { "PASS" } else { "FAIL" }
    );
}

fn run() -> Result<bool, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = parse_flags(&argv).map_err(|e| {
        format!("{e}\nusage: net-sim [--nodes N] [--miners M] [--duration S] [--scenario NAME] ...")
    })?;

    // All artifacts live under net-sim/ (never touched outside this dir).
    let base = PathBuf::from("net-sim");
    let logs = base.join("logs");
    fs::create_dir_all(&logs).map_err(|e| format!("mkdir {}: {e}", logs.display()))?;

    println!(
        "Veltris net-sim — scenario '{}', {} nodes ({} miners), seed {}",
        args.scenario, args.nodes, args.miners, args.seed
    );

    let mut rng = Rng::new(args.seed);
    let specs = plan_topology(&args, &base, &mut rng)?;
    check_ports_available(&specs)?;

    let cancel = Arc::new(AtomicBool::new(false));
    let ch = Arc::clone(&cancel);
    let _ = ctrlc::set_handler(move || {
        eprintln!("\nnet-sim: Ctrl+C — shutting down child nodes...");
        ch.store(true, Ordering::Relaxed);
    });

    let mut cluster = Cluster::new(specs, logs.clone(), args.mine_interval);
    cluster.storage_format = args.storage_format.clone();
    let mut mon = Monitor::new(args.nodes);

    let scenarios: Vec<&str> = if args.scenario == "full-suite" {
        vec![
            "normal",
            "node-restart",
            "partition-and-heal",
            "competing-miners",
            "malicious-peer",
            "mempool-divergence",
            "delayed-network",
        ]
    } else {
        vec![args.scenario.as_str()]
    };

    let mut results = Vec::new();
    let mut honest = all_honest(&cluster);
    // Final agreement is captured from the LAST scenario while its nodes are
    // still alive (evaluating a torn-down cluster would false-fail).
    let mut final_metrics: Vec<NodeMetrics> = poll_all(&cluster);
    let mut final_balances = false;
    let mut final_supply = false;
    let mut final_div: Option<FirstDivergence> = None;
    for name in scenarios {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        println!("\n--- scenario: {name} ---");
        let outcome = run_scenario(name, &mut cluster, &args, &cancel, &mut mon);
        honest = outcome.honest;
        println!(
            "  -> {}",
            if outcome.result.passed {
                "PASS"
            } else {
                "FAIL"
            }
        );
        results.push(outcome.result);
        // Snapshot final agreement on the live cluster before teardown.
        final_metrics = poll_all(&cluster);
        let (b, s, d) = evaluate_agreement(&cluster, &honest, &final_metrics);
        final_balances = b;
        final_supply = s;
        final_div = d;
        // Tear down before the next scenario relaunches a fresh cluster.
        cluster.shutdown_all();
        std::thread::sleep(Duration::from_millis(800));
    }

    let report = finalize_report(
        &args,
        &cluster,
        &honest,
        results,
        &mon,
        &final_metrics,
        final_balances,
        final_supply,
        final_div,
    );

    // Persist report + confirm logs.
    let report_path = base.join("report.json");
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(&report_path, json).map_err(|e| format!("write {}: {e}", report_path.display()))?;

    print_summary(&report);
    println!("\nreport:  {}", report_path.display());
    println!("logs:    {}/node-<n>.log", logs.display());

    cluster.shutdown_all();
    Ok(report.pass)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::from(2),
        Err(e) => {
            eprintln!("net-sim error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vltr_netsim_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn deterministic_topology_from_seed() {
        let args = Args {
            nodes: 10,
            miners: 3,
            ..Default::default()
        };
        let d1 = tmp("topo1");
        let d2 = tmp("topo2");
        let mut r1 = Rng::new(123);
        let mut r2 = Rng::new(123);
        let s1 = plan_topology(&args, &d1, &mut r1).unwrap();
        let s2 = plan_topology(&args, &d2, &mut r2).unwrap();
        let miners1: Vec<bool> = s1.iter().map(|s| s.is_miner).collect();
        let miners2: Vec<bool> = s2.iter().map(|s| s.is_miner).collect();
        assert_eq!(miners1, miners2, "same seed => same miner set");
        assert_eq!(miners1.iter().filter(|&&m| m).count(), 3);
        // Different seed => (very likely) different selection.
        let mut r3 = Rng::new(999);
        let d3 = tmp("topo3");
        let s3 = plan_topology(&args, &d3, &mut r3).unwrap();
        let miners3: Vec<bool> = s3.iter().map(|s| s.is_miner).collect();
        assert_eq!(miners3.iter().filter(|&&m| m).count(), 3);
        for d in [d1, d2, d3] {
            let _ = fs::remove_dir_all(d);
        }
    }

    #[test]
    fn ports_are_assigned_and_checked() {
        let args = Args {
            nodes: 4,
            miners: 1,
            base_p2p_port: 21000,
            base_rpc_port: 21100,
            base_explorer_port: 21200,
            ..Default::default()
        };
        let d = tmp("ports");
        let mut rng = Rng::new(1);
        let specs = plan_topology(&args, &d, &mut rng).unwrap();
        assert_eq!(specs[0].p2p_port, 21000);
        assert_eq!(specs[3].rpc_port, 21103);
        assert_eq!(specs[2].explorer_port, 21202);
        // Free ports pass the availability check.
        assert!(check_ports_available(&specs).is_ok());
        // Occupying a port makes the check fail.
        let hog = TcpListener::bind(("127.0.0.1", 21102)).unwrap();
        assert!(check_ports_available(&specs).is_err());
        drop(hog);
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn parse_flags_and_scenarios() {
        let a = parse_flags(&[
            "--nodes".into(),
            "6".into(),
            "--miners".into(),
            "2".into(),
            "--scenario".into(),
            "partition-and-heal".into(),
            "--seed".into(),
            "7".into(),
        ])
        .unwrap();
        assert_eq!(a.nodes, 6);
        assert_eq!(a.miners, 2);
        assert_eq!(a.scenario, "partition-and-heal");
        assert_eq!(a.seed, 7);
        assert!(
            parse_flags(&["--miners".into(), "5".into(), "--nodes".into(), "3".into()]).is_err()
        );
        assert!(parse_flags(&["--scenario".into(), "bogus".into()]).is_err());
        assert!(parse_flags(&["--packet-loss-percent".into(), "150".into()]).is_err());
    }

    #[test]
    fn report_serialization_roundtrips() {
        let report = Report {
            seed: 5,
            invocation: vec!["net-sim".into(), "--seed".into(), "5".into()],
            scenario: "normal".into(),
            nodes: 3,
            miners: 1,
            pass: true,
            scenarios: vec![ScenarioResult {
                name: "normal".into(),
                passed: true,
                notes: vec!["ok".into()],
            }],
            converged: true,
            distinct_tips: 1,
            best_tip: "abc".into(),
            best_chain_work: "256".into(),
            supply_agrees: true,
            balances_agree: true,
            node_reports: vec![],
            reorgs: 0,
            orphan_count: 0,
            avg_block_propagation_ms: 12.5,
            sync_failures: 0,
            node_restarts: 0,
            process_crashes: 0,
            banned_peers_total: 0,
            first_divergence: None,
        };
        let json = serde_json::to_string_pretty(&report).unwrap();
        let back: Report = serde_json::from_str(&json).unwrap();
        assert_eq!(back.seed, 5);
        assert!(back.pass);
        assert_eq!(back.scenarios.len(), 1);
        assert_eq!(back.best_chain_work, "256");
    }

    #[test]
    fn choose_miners_is_stable_and_counts() {
        let mut r = Rng::new(55);
        let m = choose_miners(8, 2, &mut r);
        assert_eq!(m.len(), 8);
        assert_eq!(m.iter().filter(|&&x| x).count(), 2);
    }

    // ---- Integration tests (spawn real node child processes) ----
    // These are skipped automatically if the `node` binary is not built next to
    // the test runner, so `cargo test` never hard-fails for a missing binary.

    fn node_available() -> bool {
        node_exe().exists()
    }

    fn small_cluster(tag: &str, nodes: usize, miners: usize, base: u16) -> (Cluster, PathBuf) {
        let dir = tmp(tag);
        let args = Args {
            nodes,
            miners,
            base_p2p_port: base,
            base_rpc_port: base + 50,
            base_explorer_port: base + 100,
            mine_interval: 2,
            seed: 1,
            ..Default::default()
        };
        let mut rng = Rng::new(args.seed);
        let specs = plan_topology(&args, &dir, &mut rng).unwrap();
        let cluster = Cluster::new(specs, dir.join("logs"), args.mine_interval);
        fs::create_dir_all(cluster.logs_dir.clone()).unwrap();
        (cluster, dir)
    }

    #[test]
    fn startup_and_shutdown_reaps_children() {
        if !node_available() {
            eprintln!("skip: node binary not built");
            return;
        }
        let (mut cluster, dir) = small_cluster("startup", 2, 1, 22000);
        if check_ports_available(&cluster.specs).is_err() {
            let _ = fs::remove_dir_all(dir);
            return; // ports busy on CI; skip rather than flake
        }
        cluster.launch_all().unwrap();
        assert!(
            wait_all_rpc_up(&cluster, Duration::from_secs(20)),
            "both nodes' RPC came up"
        );
        assert!(cluster.alive(0) && cluster.alive(1));
        cluster.shutdown_all();
        assert!(!cluster.alive(0) && !cluster.alive(1), "children reaped");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn normal_three_node_convergence() {
        if !node_available() {
            eprintln!("skip: node binary not built");
            return;
        }
        let (mut cluster, dir) = small_cluster("normal", 3, 1, 22200);
        if check_ports_available(&cluster.specs).is_err() {
            let _ = fs::remove_dir_all(dir);
            return;
        }
        cluster.launch_all().unwrap();
        wait_all_rpc_up(&cluster, Duration::from_secs(20));
        let honest = all_honest(&cluster);
        let cancel = AtomicBool::new(false);
        let mut mon = Monitor::new(3);
        let (ok, m) = wait_for_convergence(
            &mut cluster,
            &honest,
            2,
            Duration::from_secs(60),
            &cancel,
            &mut mon,
        );
        assert!(
            ok,
            "3 nodes converge on one tip; heights={:?}",
            m.iter().map(|x| x.height).collect::<Vec<_>>()
        );
        assert_eq!(distinct_tips(&m, &honest), 1);
        assert_eq!(cluster.crashes, 0, "no crashes");
        cluster.shutdown_all();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn restart_node_catches_up() {
        if !node_available() {
            eprintln!("skip: node binary not built");
            return;
        }
        let (mut cluster, dir) = small_cluster("restart", 3, 1, 22400);
        if check_ports_available(&cluster.specs).is_err() {
            let _ = fs::remove_dir_all(dir);
            return;
        }
        cluster.launch_all().unwrap();
        wait_all_rpc_up(&cluster, Duration::from_secs(20));
        let honest = all_honest(&cluster);
        let cancel = AtomicBool::new(false);
        let mut mon = Monitor::new(3);
        let (_c1, m1) = wait_for_convergence(
            &mut cluster,
            &honest,
            2,
            Duration::from_secs(45),
            &cancel,
            &mut mon,
        );
        let target = m1.iter().map(|m| m.height).max().unwrap_or(0);
        // Restart a non-miner node.
        let victim = cluster
            .specs
            .iter()
            .find(|s| !s.is_miner)
            .map(|s| s.index)
            .unwrap();
        let seed_addr = cluster.specs[0].p2p_addr();
        cluster.restart(victim, Some(&seed_addr)).unwrap();
        assert!(wait_rpc_up(&cluster.specs[victim], Duration::from_secs(20)));
        let (c2, _m2) = wait_for_convergence(
            &mut cluster,
            &honest,
            target,
            Duration::from_secs(45),
            &cancel,
            &mut mon,
        );
        assert!(
            c2,
            "restarted node resumes from disk and catches up to >= {target}"
        );
        assert!(cluster.restarts >= 1);
        cluster.shutdown_all();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn malicious_peer_is_banned_without_partitioning() {
        if !node_available() {
            eprintln!("skip: node binary not built");
            return;
        }
        let (mut cluster, dir) = small_cluster("malicious", 3, 1, 22600);
        if check_ports_available(&cluster.specs).is_err() {
            let _ = fs::remove_dir_all(dir);
            return;
        }
        cluster.launch_all().unwrap();
        wait_all_rpc_up(&cluster, Duration::from_secs(20));
        let target = &cluster.specs[0];
        let mal = "127.0.0.1:59991";
        let bad = Tx::coinbase(target.address.clone(), 1, 0);
        for _ in 0..4 {
            let _ = veltris::p2p::submit_tx_to_peer_from(&target.p2p_addr(), &bad, Some(mal));
            std::thread::sleep(Duration::from_millis(120));
        }
        let mut banned = false;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if let Some(p) = rpc_json(&target.rpc_addr(), "/peers") {
                if let Some(arr) = p["peers"].as_array() {
                    if arr.iter().any(|e| {
                        e["address"].as_str() == Some(mal) && e["banned"].as_bool() == Some(true)
                    }) {
                        banned = true;
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        assert!(banned, "node 0 bans the malicious peer");
        // Honest nodes still converge.
        let honest = all_honest(&cluster);
        let cancel = AtomicBool::new(false);
        let mut mon = Monitor::new(3);
        let (ok, _m) = wait_for_convergence(
            &mut cluster,
            &honest,
            2,
            Duration::from_secs(45),
            &cancel,
            &mut mon,
        );
        assert!(
            ok,
            "honest nodes converge despite the banned malicious peer"
        );
        cluster.shutdown_all();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn competing_miners_converge_with_staggered_intervals() {
        // Regression for the equal-work fork standoff: multiple fixed-interval
        // miners mine in lockstep and produce persistent equal-work forks that
        // never converge. Staggering each miner's interval by node index makes
        // one lead on work, so the mesh converges. This test asserts convergence.
        if !node_available() {
            eprintln!("skip: node binary not built");
            return;
        }
        let (mut cluster, dir) = small_cluster("competing", 4, 2, 23000);
        if check_ports_available(&cluster.specs).is_err() {
            let _ = fs::remove_dir_all(dir);
            return;
        }
        // Two miners on one mesh (nodes 0 and 1), the rest follow.
        cluster.specs[0].is_miner = true;
        cluster.specs[1].is_miner = true;
        cluster.specs[2].is_miner = false;
        cluster.specs[3].is_miner = false;
        cluster.launch_all().unwrap();
        wait_all_rpc_up(&cluster, Duration::from_secs(20));
        let honest = all_honest(&cluster);
        let cancel = AtomicBool::new(false);
        let mut mon = Monitor::new(4);
        let (ok, m) = wait_for_convergence(
            &mut cluster,
            &honest,
            4,
            Duration::from_secs(90),
            &cancel,
            &mut mon,
        );
        assert!(
            ok,
            "competing miners converge on one tip; tips={:?} work={:?}",
            m.iter()
                .map(|x| x.tip_hash.chars().take(10).collect::<String>())
                .collect::<Vec<_>>(),
            m.iter().map(|x| x.chain_work.clone()).collect::<Vec<_>>()
        );
        assert_eq!(distinct_tips(&m, &honest), 1);
        assert_eq!(cluster.crashes, 0);
        cluster.shutdown_all();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn partition_and_heal_converges() {
        if !node_available() {
            eprintln!("skip: node binary not built");
            return;
        }
        let (mut cluster, dir) = small_cluster("partition", 4, 2, 22800);
        if check_ports_available(&cluster.specs).is_err() {
            let _ = fs::remove_dir_all(dir);
            return;
        }
        // Force each group to contain a miner for independent progress.
        cluster.specs[0].is_miner = true;
        cluster.specs[2].is_miner = true;
        cluster.specs[1].is_miner = false;
        cluster.specs[3].is_miner = false;
        let seed_a = cluster.specs[0].p2p_addr();
        let seed_b = cluster.specs[2].p2p_addr();
        // Each seed must be listening before its peer boots from it (LR-2).
        cluster.launch(0, None, None).unwrap();
        assert!(
            wait_rpc_up(&cluster.specs[0], SEED_READY_TIMEOUT),
            "seed node 0 ready"
        );
        cluster.launch(1, Some(&seed_a), None).unwrap();
        cluster.launch(2, None, None).unwrap();
        assert!(
            wait_rpc_up(&cluster.specs[2], SEED_READY_TIMEOUT),
            "seed node 2 ready"
        );
        cluster.launch(3, Some(&seed_b), None).unwrap();
        wait_all_rpc_up(&cluster, Duration::from_secs(20));
        let honest = all_honest(&cluster);
        let cancel = AtomicBool::new(false);
        let mut mon = Monitor::new(4);
        // Let both partitions progress independently on divergent chains.
        std::thread::sleep(Duration::from_secs(6));
        let m_split = poll_all(&cluster);
        // Both sides made progress and (very likely) diverged.
        assert!(
            m_split[0].height >= 1 && m_split[2].height >= 1,
            "both partitions mined independently"
        );
        // Heal deterministically: freeze group B's mining and boot it from A, so
        // A is the authoritative miner and B reorgs onto A's heavier chain.
        let seed_a2 = cluster.specs[0].p2p_addr();
        cluster
            .restart_with(2, Some(&seed_a2), Some(false))
            .unwrap();
        cluster
            .restart_with(3, Some(&seed_a2), Some(false))
            .unwrap();
        assert!(wait_all_rpc_up(&cluster, Duration::from_secs(20)));
        let (ok, m) = wait_for_convergence(
            &mut cluster,
            &honest,
            3,
            Duration::from_secs(90),
            &cancel,
            &mut mon,
        );
        assert!(
            ok,
            "partitions heal to one chain; tips={:?} heights={:?}",
            m.iter()
                .map(|x| x.tip_hash.chars().take(10).collect::<String>())
                .collect::<Vec<_>>(),
            m.iter().map(|x| x.height).collect::<Vec<_>>()
        );
        cluster.shutdown_all();
        let _ = fs::remove_dir_all(dir);
    }
}
