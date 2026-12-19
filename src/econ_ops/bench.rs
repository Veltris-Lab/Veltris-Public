//! Repeatable benchmarks (Phase 122).
//!
//! Nine measurements, each built from its own fixture so one never warms
//! another: block-template generation, wallet rescan, explorer rebuild, block
//! propagation, synchronization, RPC request latency, and — added in Phase 123,
//! where they became meaningful — shutdown latency, node restart, and peer
//! recovery.
//!
//! # These are measurements, not targets
//!
//! Nothing here is optimized, and nothing here asserts a threshold. The numbers
//! are recorded so a later change can be compared against them; a benchmark that
//! failed a build would just get its threshold widened until it stopped meaning
//! anything.
//!
//! # What they are *not*
//!
//! They run on one machine, in one process, on a network whose difficulty is
//! trivial. Propagation is measured across loopback with no delay and no loss,
//! so it measures the *implementation*, not a network. Read them as relative
//! costs.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::block_template::{BlockTemplateBuilder, TemplateConfig, mine_template, resync_mempool};
use crate::econ_chain::EconomicChain;
use crate::econ_explorer::{Explorer, ExplorerConfig};
use crate::econ_mempool::{Mempool, MempoolConfig};
use crate::econ_node::testnet;
use crate::econ_rpc::server::RpcServer;
use crate::econ_rpc::{RpcNode, share};
use crate::econ_wallet::Wallet;
use crate::net_hardening::{Hardening, HardeningLimits, ServiceKind};

use super::cluster::{Cluster, ClusterConfig};
use super::{OpsError, unique_root};

/// One benchmark's samples.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Measurement {
    /// What was measured.
    pub name: &'static str,
    /// What one sample covers ("one template", "20 blocks", …).
    pub unit: &'static str,
    /// Every sample, in microseconds, in the order taken.
    pub samples_us: Vec<u64>,
    /// Anything the reader needs in order not to misread the number.
    pub note: String,
}

impl Measurement {
    /// How many samples were taken.
    pub fn count(&self) -> usize {
        self.samples_us.len()
    }
    /// The fastest sample.
    pub fn min_us(&self) -> u64 {
        self.samples_us.iter().copied().min().unwrap_or(0)
    }
    /// The slowest sample.
    pub fn max_us(&self) -> u64 {
        self.samples_us.iter().copied().max().unwrap_or(0)
    }
    /// The mean, in microseconds.
    pub fn mean_us(&self) -> u64 {
        if self.samples_us.is_empty() {
            return 0;
        }
        self.samples_us.iter().sum::<u64>() / self.samples_us.len() as u64
    }
    /// The median, in microseconds.
    pub fn median_us(&self) -> u64 {
        self.percentile_us(50)
    }
    /// The `p`th percentile, in microseconds, by nearest rank.
    pub fn percentile_us(&self, p: u64) -> u64 {
        if self.samples_us.is_empty() {
            return 0;
        }
        let mut sorted = self.samples_us.clone();
        sorted.sort_unstable();
        let rank = ((p.min(100) * sorted.len() as u64).div_ceil(100)).max(1) as usize;
        sorted[rank - 1]
    }

    /// One aligned line for a table.
    pub fn to_line(&self) -> String {
        format!(
            "{:<26} {:>4}x {:>10} {:>10} {:>10} {:>10}  {}",
            self.name,
            self.count(),
            fmt_us(self.min_us()),
            fmt_us(self.median_us()),
            fmt_us(self.percentile_us(95)),
            fmt_us(self.max_us()),
            self.unit,
        )
    }
}

fn fmt_us(us: u64) -> String {
    if us >= 1_000_000 {
        format!("{:.2}s", us as f64 / 1e6)
    } else if us >= 1_000 {
        format!("{:.2}ms", us as f64 / 1e3)
    } else {
        format!("{us}us")
    }
}

/// How the benchmarks should be run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BenchConfig {
    /// Samples per benchmark.
    pub iterations: usize,
    /// Chain height the fixtures are built to.
    pub blocks: u64,
    /// Where the fixtures go.
    pub root: PathBuf,
}

impl Default for BenchConfig {
    fn default() -> BenchConfig {
        BenchConfig {
            iterations: 20,
            blocks: 20,
            root: unique_root("bench"),
        }
    }
}

impl BenchConfig {
    /// A small run, sized for a test.
    pub fn quick() -> BenchConfig {
        BenchConfig {
            iterations: 3,
            blocks: 3,
            root: unique_root("bench_quick"),
        }
    }
}

/// Every measurement from one run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BenchReport {
    /// The measurements, in the order they ran.
    pub measurements: Vec<Measurement>,
    /// Chain height the fixtures used.
    pub blocks: u64,
    /// Samples per benchmark.
    pub iterations: usize,
}

impl BenchReport {
    /// A readable table.
    pub fn to_text(&self) -> String {
        let mut out = format!(
            "benchmarks — {} sample(s) each, fixtures at height {}\n\n{:<26} {:>5} {:>10} {:>10} {:>10} {:>10}  unit\n",
            self.iterations, self.blocks, "measurement", "n", "min", "median", "p95", "max"
        );
        for m in &self.measurements {
            out.push_str(&m.to_line());
            out.push('\n');
        }
        let notes: Vec<&Measurement> = self
            .measurements
            .iter()
            .filter(|m| !m.note.is_empty())
            .collect();
        if !notes.is_empty() {
            out.push_str("\nnotes\n");
            for m in notes {
                out.push_str(&format!("  {}: {}\n", m.name, m.note));
            }
        }
        out
    }

    /// The measurements as CSV.
    pub fn to_csv(&self) -> String {
        let mut out =
            String::from("measurement,unit,samples,min_us,median_us,p95_us,max_us,mean_us\n");
        for m in &self.measurements {
            out.push_str(&format!(
                "{},{},{},{},{},{},{},{}\n",
                m.name,
                m.unit,
                m.count(),
                m.min_us(),
                m.median_us(),
                m.percentile_us(95),
                m.max_us(),
                m.mean_us()
            ));
        }
        out
    }
}

/// Run every benchmark.
pub fn run_all(config: &BenchConfig) -> Result<BenchReport, OpsError> {
    let measurements = vec![
        bench_template_generation(config)?,
        bench_wallet_rescan(config)?,
        bench_explorer_rebuild(config)?,
        bench_block_propagation(config)?,
        bench_synchronization(config)?,
        bench_rpc_latency(config)?,
        bench_shutdown_latency(config)?,
        bench_node_restart(config)?,
        bench_peer_recovery(config)?,
    ];
    Ok(BenchReport {
        measurements,
        blocks: config.blocks,
        iterations: config.iterations,
    })
}

// ---------------------------------------------------------------------------
// 1. Block template generation
// ---------------------------------------------------------------------------

/// Time [`BlockTemplateBuilder::build`] against a populated mempool.
pub fn bench_template_generation(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut cluster = fixture(config, "template", 2)?;
    cluster.fund_from_faucet(0)?;
    // A few unmined payments, so selection has something to select.
    let mut queued = 0usize;
    for _ in 0..4 {
        if cluster.send_payment(0, 1, crate::STARDUST_PER_VLTR).is_ok() {
            queued += 1;
        }
    }

    let node = cluster.node(0).ok_or(OpsError::NotRunning(0))?;
    let chain = node.chain().clone();
    let mempool = node.mempool().clone();
    let payout = *node.payout_address();
    let builder = BlockTemplateBuilder::new(TemplateConfig {
        payout_pkh: payout.pkh(),
        payout_output_type: payout.output_type(),
        ..TemplateConfig::default()
    });

    let mut samples = Vec::with_capacity(config.iterations);
    {
        let chain = chain.lock().map_err(|_| OpsError::Poisoned)?;
        let mempool = mempool.lock().map_err(|_| OpsError::Poisoned)?;
        let now = testnet::GENESIS_TIMESTAMP + 600 * (chain.economic_tip().height + 1);
        for _ in 0..config.iterations {
            let started = Instant::now();
            let built = builder.build(&chain, &mempool, now);
            samples.push(started.elapsed().as_micros() as u64);
            if built.is_err() {
                break;
            }
        }
    }
    cluster.shutdown()?;
    Ok(Measurement {
        name: "block template",
        unit: "one template",
        samples_us: samples,
        note: format!("{queued} candidate transaction(s) in the mempool"),
    })
}

// ---------------------------------------------------------------------------
// 2. Wallet rescan
// ---------------------------------------------------------------------------

/// Time [`crate::econ_wallet::Wallet::rescan`] over the whole chain.
pub fn bench_wallet_rescan(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut cluster = fixture(config, "rescan", 1)?;
    let chain = cluster
        .node(0)
        .ok_or(OpsError::NotRunning(0))?
        .chain()
        .clone();
    let mut samples = Vec::with_capacity(config.iterations);
    {
        let guard = chain.lock().map_err(|_| OpsError::Poisoned)?;
        let node = cluster.node_mut(0).ok_or(OpsError::NotRunning(0))?;
        for _ in 0..config.iterations {
            let started = Instant::now();
            node.wallet_mut()
                .rescan(&guard)
                .map_err(|e| OpsError::Wallet(format!("{e:?}")))?;
            samples.push(started.elapsed().as_micros() as u64);
        }
    }
    cluster.shutdown()?;
    Ok(Measurement {
        name: "wallet rescan",
        unit: "full chain",
        samples_us: samples,
        note: format!("{} block(s), one owned key", config.blocks),
    })
}

// ---------------------------------------------------------------------------
// 3. Explorer rebuild
// ---------------------------------------------------------------------------

/// Time a full [`crate::econ_explorer::rebuild::rebuild_from_chain`].
pub fn bench_explorer_rebuild(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let cluster = fixture(config, "rebuild", 1)?;
    let chain = cluster
        .node(0)
        .ok_or(OpsError::NotRunning(0))?
        .chain()
        .clone();
    let cfg = ExplorerConfig {
        pow_limit: testnet::POW_LIMIT,
        network: testnet::ADDRESS_NETWORK,
    };
    let mut samples = Vec::with_capacity(config.iterations);
    {
        let guard = chain.lock().map_err(|_| OpsError::Poisoned)?;
        for _ in 0..config.iterations {
            let mut fresh = Explorer::new(cfg);
            let started = Instant::now();
            crate::econ_explorer::rebuild::rebuild_from_chain(
                &mut fresh,
                &guard,
                &testnet::allocations(),
            )
            .map_err(|e| OpsError::Explorer(format!("{e:?}")))?;
            samples.push(started.elapsed().as_micros() as u64);
        }
    }
    cluster.shutdown()?;
    Ok(Measurement {
        name: "explorer rebuild",
        unit: "full chain",
        samples_us: samples,
        note: format!("{} block(s), from an empty index", config.blocks),
    })
}

// ---------------------------------------------------------------------------
// 4. Block propagation
// ---------------------------------------------------------------------------

/// Time from "node 0 has mined a block" to "node 1 has it".
///
/// Propagation here is **pull-based**: the measurement is one mine plus the
/// synchronization rounds needed to carry it one hop over loopback. It does not
/// include a poll interval, because the harness polls immediately — a deployed
/// node waits for its own loop, which is a configuration choice, not a cost of
/// the code.
pub fn bench_block_propagation(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut cluster = fixture(config, "propagation", 2)?;
    cluster.converge(60)?;
    let mut samples = Vec::with_capacity(config.iterations);
    let mut rounds_used = 0u64;
    for _ in 0..config.iterations {
        cluster.mine_on(0, 1)?;
        let target = cluster.status(0)?.tip;
        let started = Instant::now();
        let mut delivered = false;
        for _ in 0..40 {
            cluster.sync_one(1)?;
            rounds_used += 1;
            if cluster.status(1)?.tip == target {
                delivered = true;
                break;
            }
        }
        if !delivered {
            cluster.shutdown()?;
            return Err(OpsError::Timeout("a block never reached the second node"));
        }
        samples.push(started.elapsed().as_micros() as u64);
    }
    cluster.shutdown()?;
    let per = if config.iterations == 0 {
        0
    } else {
        rounds_used / config.iterations as u64
    };
    Ok(Measurement {
        name: "block propagation",
        unit: "one hop, loopback",
        samples_us: samples,
        note: format!("pull-based, {per} sync round(s) per block, no network delay"),
    })
}

// ---------------------------------------------------------------------------
// 5. Synchronization
// ---------------------------------------------------------------------------

/// Time a node with nothing to catch up to a peer's whole chain.
pub fn bench_synchronization(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut samples = Vec::with_capacity(config.iterations);
    // A fresh cluster per sample: catching up is only catching up the first time.
    for i in 0..config.iterations {
        let mut cluster = fixture(config, &format!("sync{i}"), 2)?;
        // node 0 has `blocks`, node 1 has nothing.
        let target = cluster.status(0)?.height;
        let started = Instant::now();
        let mut caught_up = false;
        for _ in 0..80 {
            cluster.sync_one(1)?;
            if cluster.status(1)?.height >= target {
                caught_up = true;
                break;
            }
        }
        let took = started.elapsed();
        cluster.shutdown()?;
        if !caught_up {
            return Err(OpsError::Timeout("a node never caught up to its peer"));
        }
        samples.push(took.as_micros() as u64);
    }
    Ok(Measurement {
        name: "synchronization",
        unit: "cold catch-up",
        samples_us: samples,
        note: format!("{} block(s), headers then bodies, loopback", config.blocks),
    })
}

// ---------------------------------------------------------------------------
// 6. RPC request latency
// ---------------------------------------------------------------------------

/// Time a real HTTP JSON-RPC round trip against a bound, hardened server.
///
/// The rate limiter is widened for this benchmark, because measuring how fast a
/// server answers is a different question from whether it throttles — the
/// throttle has its own tests in `net_hardening`.
pub fn bench_rpc_latency(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let dir = config.root.join("rpc");
    std::fs::create_dir_all(&dir).map_err(|_| OpsError::Io("create the rpc fixture"))?;
    let chain = EconomicChain::open(
        testnet::chain_config().map_err(OpsError::Chain)?,
        &dir.join("chain"),
    )
    .map_err(|e| OpsError::Chain(format!("{e:?}")))?;
    let tip = chain.economic_tip();
    let mut mempool = Mempool::new(MempoolConfig::default(), testnet::CHAIN_ID);
    mempool.update_chain(chain.utxo_set().clone(), tip.height, &[], &[]);
    let mut wallet = Wallet::new(testnet::ADDRESS_NETWORK, testnet::CHAIN_ID);
    let payout = wallet.new_address("bench");
    let builder = BlockTemplateBuilder::new(TemplateConfig {
        payout_pkh: payout.pkh(),
        payout_output_type: payout.output_type(),
        ..TemplateConfig::default()
    });
    let node = share(RpcNode::new(chain, mempool, wallet, builder));

    // Mine the fixture's blocks through the same connect path a node uses, so
    // the served state is a real chain rather than a bare genesis.
    {
        let mut guard = node.lock().map_err(|_| OpsError::Poisoned)?;
        for _ in 0..config.blocks {
            let now = testnet::GENESIS_TIMESTAMP + 600 * (guard.chain.economic_tip().height + 1);
            let template = match guard.builder.build(&guard.chain, &guard.mempool, now) {
                Ok(t) => t,
                Err(e) => return Err(OpsError::Bench(format!("template: {e:?}"))),
            };
            let stop = AtomicBool::new(false);
            let mined = mine_template(&template, 0, 4_000_000, &stop)
                .map_err(|e| OpsError::Bench(format!("mine: {e:?}")))?;
            let confirmed = template.confirmed_txids();
            guard
                .chain
                .connect_block(&mined.serialized_header, mined.body.clone())
                .map_err(|e| OpsError::Bench(format!("connect: {e:?}")))?;
            // The mempool tracks the chain it was built against, so it has to
            // follow every connect — otherwise the next template is refused for
            // a height mismatch.
            let rpc = &mut *guard;
            resync_mempool(&rpc.chain, &mut rpc.mempool, &confirmed, &[]);
        }
    }

    let limits = HardeningLimits {
        request_burst: 1_000_000,
        requests_per_sec: 1_000_000,
        accept_burst: 100_000,
        accepts_per_sec: 100_000,
        max_connections: 1024,
        max_connections_per_ip: 1024,
        ..HardeningLimits::default()
    };
    let hardening = Hardening::shared(ServiceKind::JsonRpc, limits).map_err(OpsError::Hardening)?;
    let server = RpcServer::bind_hardened(node, "127.0.0.1:0", 2, hardening)
        .map_err(|_| OpsError::Io("bind the rpc benchmark server"))?;
    let addr = server.addr();

    // One warm-up request, so the first sample is not the worker pool starting.
    let _ = post(&addr, &request(1, "ping"));

    let methods = ["getblockcount", "getchaininfo", "getmempoolinfo"];
    let mut samples = Vec::with_capacity(config.iterations * methods.len());
    let mut failures = 0usize;
    for i in 0..config.iterations {
        for (m, method) in methods.iter().enumerate() {
            let body = request((i * methods.len() + m) as u64 + 2, method);
            let started = Instant::now();
            let answered = post(&addr, &body);
            let took = started.elapsed().as_micros() as u64;
            match answered {
                Some((200, _)) => samples.push(took),
                _ => failures += 1,
            }
        }
    }
    server.shutdown();

    Ok(Measurement {
        name: "rpc request latency",
        unit: "one http round trip",
        samples_us: samples,
        note: if failures == 0 {
            format!(
                "{} method(s) over loopback http, rate limit widened",
                methods.len()
            )
        } else {
            format!("{failures} request(s) did not answer 200 and were excluded")
        },
    })
}

fn request(id: u64, method: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":[]}}"#)
}

/// A minimal HTTP POST (this repository carries no HTTP client crate).
fn post(addr: &SocketAddr, body: &str) -> Option<(u16, String)> {
    let mut stream = TcpStream::connect_timeout(addr, Duration::from_secs(5)).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .ok()?;
    let request = format!(
        "POST / HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).ok()?;
    let (head, payload) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())?;
    Some((status, payload.to_string()))
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A cluster of `nodes` with `config.blocks` blocks mined on node 0.
fn fixture(config: &BenchConfig, tag: &str, nodes: usize) -> Result<Cluster, OpsError> {
    let mut cluster_config = ClusterConfig::rooted(nodes, config.root.join(tag));
    cluster_config.log_capacity = 256;
    let mut cluster = Cluster::launch(cluster_config)?;
    if config.blocks > 0 {
        if let Err(e) = cluster.mine_on(0, config.blocks) {
            let _ = cluster.shutdown();
            return Err(e);
        }
    }
    Ok(cluster)
}

// ---------------------------------------------------------------------------
// 7. Shutdown latency  (Phase 123, finding F-3)
// ---------------------------------------------------------------------------

/// Time a clean [`Node::shutdown`] on a node that has served a peer.
///
/// The number this replaces was not a number at all: shutdown used to *request*
/// a stop and return, leaving handlers to notice at their own pace. Measuring it
/// only means something now that the call waits for them — and the wait is what
/// makes the next line, `bench_node_restart`, possible without a retry loop.
pub fn bench_shutdown_latency(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut samples = Vec::with_capacity(config.iterations);
    let mut not_released = 0usize;
    for i in 0..config.iterations {
        // Two nodes so the one being stopped has genuinely served a peer.
        let mut cluster = fixture(config, &format!("shutdown{i}"), 2)?;
        cluster.sync_one(1)?;
        let (report, took) = cluster.stop_measured(0)?;
        if !report.chain_released {
            not_released += 1;
        }
        cluster.shutdown()?;
        samples.push(took.as_micros() as u64);
    }
    Ok(Measurement {
        name: "shutdown latency",
        unit: "stop, close, drain, save",
        samples_us: samples,
        note: if not_released == 0 {
            "every shutdown released the chain within its bound".to_string()
        } else {
            format!("{not_released} shutdown(s) hit the deadline with the chain still held")
        },
    })
}

// ---------------------------------------------------------------------------
// 8. Restart
// ---------------------------------------------------------------------------

/// Time a stop followed immediately by an open on the same directory and ports.
///
/// The interesting part is the *immediately*: this is the sequence that used to
/// need a retry loop, because a handler could still be holding the chain — and
/// with it the data directory's single-writer lock — after `shutdown` returned.
pub fn bench_node_restart(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut cluster = fixture(config, "restart", 2)?;
    cluster.sync_one(1)?;
    let mut samples = Vec::with_capacity(config.iterations);
    for _ in 0..config.iterations {
        let started = Instant::now();
        cluster.restart(0)?;
        samples.push(started.elapsed().as_micros() as u64);
    }
    let height = cluster.status(0)?.height;
    cluster.shutdown()?;
    Ok(Measurement {
        name: "node restart",
        unit: "stop then reopen",
        samples_us: samples,
        note: format!("same directory and ports, resumed at height {height}"),
    })
}

// ---------------------------------------------------------------------------
// 9. Peer recovery
// ---------------------------------------------------------------------------

/// Time how long a node takes to be useful again after its peers come back.
///
/// Disconnect a node, let the fleet move on, reconnect it, and measure until it
/// is back on the fleet's tip. This is the operator-visible cost of a network
/// partition healing.
pub fn bench_peer_recovery(config: &BenchConfig) -> Result<Measurement, OpsError> {
    let mut samples = Vec::with_capacity(config.iterations);
    let mut stalled = 0usize;
    for i in 0..config.iterations {
        let mut cluster = fixture(config, &format!("recovery{i}"), 2)?;
        cluster.converge(40)?;
        cluster.disconnect(1)?;
        // The fleet moves on while node 1 is cut off.
        cluster.mine_on(0, 1)?;
        let target = cluster.status(0)?.height;
        cluster.reconnect(1)?;

        let started = Instant::now();
        let mut recovered = false;
        for _ in 0..80 {
            cluster.sync_one(1)?;
            if cluster.status(1)?.height >= target {
                recovered = true;
                break;
            }
        }
        let took = started.elapsed();
        cluster.shutdown()?;
        if !recovered {
            stalled += 1;
            continue;
        }
        samples.push(took.as_micros() as u64);
    }
    Ok(Measurement {
        name: "peer recovery",
        unit: "reconnect to caught up",
        samples_us: samples,
        note: if stalled == 0 {
            "one block behind, over loopback".to_string()
        } else {
            format!("{stalled} run(s) never caught up and were excluded")
        },
    })
}
