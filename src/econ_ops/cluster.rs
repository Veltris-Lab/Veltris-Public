//! A local cluster of integrated nodes (Phase 122).
//!
//! Every node gets its **own data directory** and its own pinned ports, so the
//! only thing they share is the network they are on. The cluster is the harness
//! the soak runner, the benchmarks, and the fault injector all drive; it adds no
//! blockchain behaviour of its own — it starts [`Node`]s, calls their existing
//! methods, and reads their existing status.
//!
//! # In-process, deliberately
//!
//! These nodes run as threads in one process. That buys determinism (no sleeping
//! until a child happens to be ready) and it costs realism (one address space,
//! one allocator, one crash domain). Real separate processes are
//! [`super::process::ProcessCluster`], and the two are meant to be used
//! together: this one for the tight checks, that one for the ones that need a
//! real process boundary.
//!
//! # Ports
//!
//! Ports are **reserved up front** rather than left to the OS at bind time,
//! because a restarted node must come back on the address its peers already
//! have. Reservation binds a listener on port 0, reads the port, and closes it —
//! a small race against the rest of the machine, so binding retries briefly
//! before giving up.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::econ_node::config::{HardeningSettings, NodeConfig};
use crate::econ_node::{Node, NodeStatus, ShutdownReport, WalletEncryption, testnet};
use crate::econ_wallet::SpendRequest;

use super::logs::{Level, LogCollector, LogLine};
use super::metrics::{MetricsSnapshot, OpsMetrics};
use super::{OpsError, unique_root};

/// How a cluster should be built.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClusterConfig {
    /// How many nodes.
    pub nodes: usize,
    /// Where their data directories go. Each node gets `root/node-<i>`.
    pub root: PathBuf,
    /// Wire every node to every other. A cluster with `false` starts isolated
    /// and is connected explicitly.
    pub mesh: bool,
    /// Run the listeners with hardening enabled.
    pub hardening: bool,
    /// The bounds those listeners enforce. Defaults to [`loopback_profile`].
    pub hardening_settings: HardeningSettings,
    /// How many lines of log to keep.
    pub log_capacity: usize,
    /// Keep lines this loud or louder.
    pub log_level: Level,
}

impl ClusterConfig {
    /// `n` meshed, hardened nodes under a fresh directory.
    pub fn new(n: usize) -> ClusterConfig {
        ClusterConfig {
            nodes: n,
            root: unique_root("cluster"),
            mesh: true,
            hardening: true,
            hardening_settings: loopback_profile(),
            log_capacity: 2_000,
            log_level: Level::Info,
        }
    }

    /// The same, rooted at a caller-chosen directory.
    pub fn rooted(n: usize, root: impl Into<PathBuf>) -> ClusterConfig {
        ClusterConfig {
            root: root.into(),
            ..ClusterConfig::new(n)
        }
    }
}

/// One node's slot in the cluster: its directory, its pinned configuration, and
/// the running node when it is up.
struct Slot {
    dir: PathBuf,
    config: NodeConfig,
    node: Option<Node>,
    /// This node's own header + body address.
    p2p: String,
    /// This node's own transaction-relay address.
    relay: String,
    /// The other nodes' header + body addresses.
    p2p_peers: Vec<String>,
    /// The other nodes' transaction-relay addresses.
    relay_peers: Vec<String>,
    /// Whether this node is currently wired to the fleet.
    connected: bool,
}

/// A running local cluster.
pub struct Cluster {
    config: ClusterConfig,
    slots: Vec<Slot>,
    metrics: OpsMetrics,
    logs: LogCollector,
}

impl Cluster {
    // -- construction ------------------------------------------------------

    /// Initialize every data directory, open every node, and start every
    /// listener. On any failure the nodes started so far are shut down cleanly
    /// before the error is returned.
    pub fn launch(config: ClusterConfig) -> Result<Cluster, OpsError> {
        if config.nodes == 0 {
            return Err(OpsError::Invalid("a cluster needs at least one node"));
        }
        std::fs::create_dir_all(&config.root).map_err(|_| OpsError::Io("create cluster root"))?;

        let mut logs = LogCollector::new(config.log_capacity).with_level(config.log_level);
        let mut slots: Vec<Slot> = Vec::new();
        for i in 0..config.nodes {
            let dir = config.root.join(format!("node-{i}"));
            match Cluster::prepare(&dir, &config) {
                Ok(slot) => {
                    logs.info(
                        Some(i),
                        format!(
                            "initialized on ports {} and {}",
                            slot.p2p_port(),
                            slot.relay_port()
                        ),
                    );
                    slots.push(slot);
                }
                Err(e) => {
                    for s in slots {
                        if let Some(n) = s.node {
                            let _ = n.shutdown();
                        }
                    }
                    return Err(e);
                }
            }
        }

        let mut cluster = Cluster {
            config,
            slots,
            metrics: OpsMetrics::new(),
            logs,
        };
        if cluster.config.mesh {
            cluster.mesh();
        }
        let peers = cluster.slots[0].p2p_peers.len();
        cluster.metrics.topology(cluster.slots.len(), peers);
        cluster.logs.info(
            None,
            format!(
                "cluster of {} node(s) up on {}",
                cluster.slots.len(),
                testnet::NETWORK_ID
            ),
        );
        Ok(cluster)
    }

    fn prepare(dir: &Path, config: &ClusterConfig) -> Result<Slot, OpsError> {
        // A disposable harness node: plaintext, chosen explicitly (M-13 OPEN-2).
        Node::init(dir, Some(WalletEncryption::None)).map_err(OpsError::node)?;
        let mut cfg = NodeConfig::load(&NodeConfig::path_in(dir)).map_err(OpsError::config)?;
        let ports = reserve_ports(2)?;
        let (p2p_port, relay_port) = (ports[0], ports[1]);
        cfg.services.p2p_port = p2p_port;
        cfg.services.relay_port = relay_port;
        cfg.services.bind_address = "127.0.0.1".to_string();
        cfg.hardening = config.hardening_settings;
        cfg.hardening.enabled = config.hardening;
        cfg.save(&NodeConfig::path_in(dir))
            .map_err(OpsError::config)?;

        let node = open_and_start(&cfg)?;
        Ok(Slot {
            dir: dir.to_path_buf(),
            config: cfg,
            p2p: format!("127.0.0.1:{p2p_port}"),
            relay: format!("127.0.0.1:{relay_port}"),
            p2p_peers: Vec::new(),
            relay_peers: Vec::new(),
            connected: false,
            node: Some(node),
        })
    }

    /// Point every node at every other node, on both transports.
    ///
    /// # Two address sets, two configuration lists (Phase 123)
    ///
    /// Every node in a local fleet has its own OS-assigned pair of ports, so a
    /// peer entry has to carry its port explicitly. Until Phase 123 a node had
    /// **one** peer list for both protocols, and an explicit port meant the relay
    /// transport dialled a block-body listener: bad frame magic, malformed-packet
    /// offences against a well-behaved peer, and eventually a ban (finding F-2;
    /// this harness measured 6 malformed frames in 21 connections, one ban).
    ///
    /// The harness used to work around that by re-pointing the single list before
    /// every call. It no longer has to: [`NodeConfig::relay_peers`] is a separate
    /// list, and each transport reads its own. This method sets both, once.
    pub fn mesh(&mut self) {
        let p2p: Vec<String> = self.slots.iter().map(|s| s.p2p.clone()).collect();
        let relay: Vec<String> = self.slots.iter().map(|s| s.relay.clone()).collect();
        for (i, slot) in self.slots.iter_mut().enumerate() {
            slot.p2p_peers = others(&p2p, i);
            slot.relay_peers = others(&relay, i);
            slot.connected = true;
        }
        for i in 0..self.slots.len() {
            self.wire(i);
        }
    }

    /// Write node `i`'s two peer lists into its configuration — or clear them
    /// both, when the node is disconnected.
    fn wire(&mut self, i: usize) {
        let Some(slot) = self.slots.get_mut(i) else {
            return;
        };
        let (blocks, relay) = if slot.connected {
            (slot.p2p_peers.clone(), slot.relay_peers.clone())
        } else {
            (Vec::new(), Vec::new())
        };
        slot.config.peers = blocks.clone();
        slot.config.relay_peers = relay.clone();
        slot.config.seeds.clear();
        if let Some(node) = slot.node.as_mut() {
            node.config_mut().peers = blocks;
            node.config_mut().relay_peers = relay;
            node.config_mut().seeds.clear();
        }
    }

    // -- inspection --------------------------------------------------------

    /// How many nodes.
    pub fn len(&self) -> usize {
        self.slots.len()
    }
    /// Whether the cluster is empty.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
    /// The configuration in force.
    pub fn config(&self) -> &ClusterConfig {
        &self.config
    }
    /// Node `i`, when it is running.
    pub fn node(&self, i: usize) -> Option<&Node> {
        self.slots.get(i).and_then(|s| s.node.as_ref())
    }
    /// Node `i`, mutably, when it is running.
    pub fn node_mut(&mut self, i: usize) -> Option<&mut Node> {
        self.slots.get_mut(i).and_then(|s| s.node.as_mut())
    }
    /// Node `i`'s data directory.
    pub fn dir(&self, i: usize) -> Option<&Path> {
        self.slots.get(i).map(|s| s.dir.as_path())
    }
    /// Whether node `i` is running.
    pub fn is_running(&self, i: usize) -> bool {
        self.slots.get(i).is_some_and(|s| s.node.is_some())
    }
    /// The run's counters.
    pub fn metrics(&self) -> &OpsMetrics {
        &self.metrics
    }
    /// The run's counters, mutably (the soak runner records into them).
    pub fn metrics_mut(&mut self) -> &mut OpsMetrics {
        &mut self.metrics
    }
    /// The collected log.
    pub fn logs(&self) -> &LogCollector {
        &self.logs
    }
    /// The collected log, mutably.
    pub fn logs_mut(&mut self) -> &mut LogCollector {
        &mut self.logs
    }
    /// The lines still held.
    pub fn log_lines(&self) -> Vec<LogLine> {
        self.logs.lines()
    }
    /// A frozen view of the counters.
    pub fn snapshot(&self) -> MetricsSnapshot {
        self.metrics.snapshot()
    }

    /// Node `i`'s status.
    pub fn status(&self, i: usize) -> Result<NodeStatus, OpsError> {
        self.node(i)
            .ok_or(OpsError::NotRunning(i))?
            .status()
            .map_err(OpsError::node)
    }

    /// Every running node's height, in node order.
    pub fn heights(&self) -> Vec<u64> {
        self.slots
            .iter()
            .map(|s| {
                s.node
                    .as_ref()
                    .and_then(|n| n.status().ok())
                    .map(|st| st.height)
                    .unwrap_or(0)
            })
            .collect()
    }

    /// Every running node's tip, in node order.
    pub fn tips(&self) -> Vec<String> {
        self.slots
            .iter()
            .map(|s| {
                s.node
                    .as_ref()
                    .and_then(|n| n.status().ok())
                    .map(|st| st.tip)
                    .unwrap_or_default()
            })
            .collect()
    }

    /// Whether every running node agrees on tip, height, and issuance.
    pub fn converged(&self) -> bool {
        let mut seen: Option<(u64, String, u64)> = None;
        for slot in &self.slots {
            let Some(node) = slot.node.as_ref() else {
                continue;
            };
            let Ok(st) = node.status() else {
                return false;
            };
            let key = (st.height, st.tip, st.issuance);
            match &seen {
                None => seen = Some(key),
                Some(first) if *first != key => return false,
                _ => {}
            }
        }
        true
    }

    // -- work --------------------------------------------------------------

    /// Mine `blocks` blocks on node `i`. Returns the new height.
    ///
    /// Timestamps advance by the target spacing per block so ASERT sees a
    /// plausible schedule rather than a burst at one instant.
    pub fn mine_on(&mut self, i: usize, blocks: u64) -> Result<u64, OpsError> {
        let mut height = 0u64;
        for _ in 0..blocks {
            let node = self.slots.get_mut(i).and_then(|s| s.node.as_mut());
            let node = node.ok_or(OpsError::NotRunning(i))?;
            let at = mining_time(node)?;
            match node.mine_block(at).map_err(OpsError::node)? {
                Some(block) => {
                    height = block.header.height;
                    let txs = block.body.transactions.len().saturating_sub(1) as u64;
                    self.metrics.mined(1);
                    self.metrics.transactions_confirmed(txs);
                    self.logs.debug(
                        Some(i),
                        format!("mined block {height} with {txs} payment(s)"),
                    );
                }
                None => {
                    self.logs
                        .warn(Some(i), "no nonce found within the round budget");
                    return Err(OpsError::MiningStalled(i));
                }
            }
        }
        Ok(height)
    }

    /// Run one synchronization round on node `i` and record what it cost.
    pub fn sync_one(&mut self, i: usize) -> Result<Duration, OpsError> {
        self.wire(i);
        let node = self.slots.get_mut(i).and_then(|s| s.node.as_mut());
        let node = node.ok_or(OpsError::NotRunning(i))?;
        let started = Instant::now();
        let report = node.sync_once().map_err(OpsError::node)?;
        let took = started.elapsed();
        self.metrics.synced(took);
        if report.reorged {
            self.logs.info(
                Some(i),
                format!(
                    "reorganized while syncing, now at height {}",
                    report.advanced_to
                ),
            );
        }
        Ok(took)
    }

    /// Run one synchronization round on every running node.
    pub fn sync_all(&mut self) -> Result<Duration, OpsError> {
        let mut total = Duration::ZERO;
        for i in 0..self.slots.len() {
            if self.is_running(i) {
                total += self.sync_one(i)?;
            }
        }
        Ok(total)
    }

    /// Synchronize repeatedly until every running node agrees, or `rounds` are
    /// spent. Returns whether they converged.
    pub fn converge(&mut self, rounds: usize) -> Result<bool, OpsError> {
        for _ in 0..rounds {
            if self.converged() {
                return Ok(true);
            }
            self.sync_all()?;
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(self.converged())
    }

    /// Pull relayable transactions on every running node. Returns how many were
    /// gained across the fleet.
    pub fn relay_all(&mut self) -> Result<usize, OpsError> {
        let mut gained = 0usize;
        for i in 0..self.slots.len() {
            self.wire(i);
            let Some(node) = self.slots.get_mut(i).and_then(|s| s.node.as_mut()) else {
                continue;
            };
            let n = node.relay_once().map_err(OpsError::node)?;
            if n > 0 {
                self.logs
                    .debug(Some(i), format!("pulled {n} transaction(s) over relay"));
            }
            gained += n;
        }
        self.metrics.relayed(gained as u64);
        Ok(gained)
    }

    // -- transactions ------------------------------------------------------

    /// Import the **published** testnet faucet key into node `i`'s wallet, so
    /// the cluster has spendable coins at height 1.
    ///
    /// The key is derived from a seed printed in the documentation. It is not a
    /// secret and never leaves this network.
    pub fn fund_from_faucet(&mut self, i: usize) -> Result<u64, OpsError> {
        let node = self.slots.get_mut(i).and_then(|s| s.node.as_mut());
        let node = node.ok_or(OpsError::NotRunning(i))?;
        node.wallet_mut()
            .import_private_key(testnet::faucet_secret(), "faucet")
            .map_err(|e| OpsError::Wallet(format!("{e:?}")))?;
        let chain = node.chain().clone();
        {
            let guard = chain.lock().map_err(|_| OpsError::Poisoned)?;
            node.wallet_mut().sync_from_chain_state(&guard);
        }
        let balance = node.wallet().balance().available;
        self.logs.info(
            Some(i),
            format!("faucet imported, {balance} stardust spendable"),
        );
        Ok(balance)
    }

    /// Pay `amount` Stardust from node `from`'s wallet to node `to`'s payout
    /// address, and submit it to `from`'s mempool.
    ///
    /// Every step is the wallet's own: plan, authorize, and
    /// [`crate::econ_wallet::Wallet::submit`], which is the only door into a
    /// mempool.
    pub fn send_payment(
        &mut self,
        from: usize,
        to: usize,
        amount: u64,
    ) -> Result<[u8; 32], OpsError> {
        let recipient = *self
            .node(to)
            .ok_or(OpsError::NotRunning(to))?
            .payout_address();
        let node = self.slots.get_mut(from).and_then(|s| s.node.as_mut());
        let node = node.ok_or(OpsError::NotRunning(from))?;
        let (_, tx) = node
            .wallet_mut()
            .create_transaction(&SpendRequest::pay(&recipient, amount))
            .map_err(|e| OpsError::Wallet(format!("{e:?}")))?;
        let txid = tx.txid();
        {
            let mempool = node.mempool().clone();
            let mut guard = mempool.lock().map_err(|_| OpsError::Poisoned)?;
            node.wallet_mut()
                .submit(&mut guard, &tx)
                .map_err(|e| OpsError::Wallet(format!("{e:?}")))?;
        }
        self.metrics.transaction_submitted();
        self.logs.debug(
            Some(from),
            format!("submitted {amount} stardust to node{to}"),
        );
        Ok(txid)
    }

    // -- lifecycle ---------------------------------------------------------

    /// Stop node `i` cleanly and start it again from its data directory.
    pub fn restart(&mut self, i: usize) -> Result<(), OpsError> {
        self.stop(i)?;
        self.reopen(i)?;
        self.metrics.restarted();
        self.logs.info(Some(i), "restarted cleanly");
        Ok(())
    }

    /// Stop node `i` cleanly: listeners down, index and wallet persisted, data
    /// directory released.
    pub fn stop(&mut self, i: usize) -> Result<(), OpsError> {
        match self.stop_measured(i)? {
            (report, _) if !report.chain_released => {
                self.logs.warn(
                    Some(i),
                    "shutdown deadline reached with the chain still held",
                );
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// [`Cluster::stop`], returning what the shutdown did and how long it took.
    ///
    /// Stopping a node that was never running is not a failure, and it is not a
    /// measurement either — it reports a zero-length, nothing-happened shutdown.
    pub fn stop_measured(&mut self, i: usize) -> Result<(ShutdownReport, Duration), OpsError> {
        let slot = self.slots.get_mut(i).ok_or(OpsError::NoSuchNode(i))?;
        let Some(node) = slot.node.take() else {
            return Ok((
                ShutdownReport {
                    listeners_stopped: 0,
                    sockets_closed: 0,
                    chain_released: true,
                    index_saved: false,
                    wallet_saved: false,
                    wallet_written: false,
                    elapsed_ms: 0,
                },
                Duration::ZERO,
            ));
        };
        let started = Instant::now();
        let (report, result) = node.shutdown_reported();
        let took = started.elapsed();
        result.map_err(OpsError::node)?;
        self.metrics.stopped(took);
        Ok((report, took))
    }

    /// Drop node `i` **without** shutting it down — the harness's stand-in for a
    /// process that died: no index save, no wallet save, no orderly listener
    /// stop. What survives is only what was already durable.
    pub fn abandon(&mut self, i: usize) -> Result<(), OpsError> {
        let slot = self.slots.get_mut(i).ok_or(OpsError::NoSuchNode(i))?;
        drop(slot.node.take());
        self.metrics.crashed();
        self.logs
            .warn(Some(i), "abandoned without a clean shutdown");
        Ok(())
    }

    /// Open and start node `i` again on its pinned ports.
    pub fn reopen(&mut self, i: usize) -> Result<(), OpsError> {
        let slot = self.slots.get_mut(i).ok_or(OpsError::NoSuchNode(i))?;
        if slot.node.is_some() {
            return Ok(());
        }
        slot.node = Some(open_and_start(&slot.config)?);
        Ok(())
    }

    /// Cut node `i` off: it stays up, and stops talking to anyone.
    pub fn disconnect(&mut self, i: usize) -> Result<(), OpsError> {
        self.slots
            .get_mut(i)
            .ok_or(OpsError::NoSuchNode(i))?
            .connected = false;
        self.wire(i);
        self.metrics.disconnected();
        self.logs.info(Some(i), "peers cleared");
        Ok(())
    }

    /// Wire node `i` back into the fleet.
    pub fn reconnect(&mut self, i: usize) -> Result<(), OpsError> {
        self.slots
            .get_mut(i)
            .ok_or(OpsError::NoSuchNode(i))?
            .connected = true;
        self.wire(i);
        self.metrics.reconnected();
        self.logs.info(Some(i), "peers restored");
        Ok(())
    }

    // -- verification ------------------------------------------------------

    /// Verify every running node against itself: a full chain replay, and the
    /// explorer index checked against the chain it claims to describe.
    ///
    /// This is the invariant a soak leans on. It calls the existing verifiers —
    /// [`crate::econ_chain::EconomicChain::verify_replay`] and
    /// [`crate::econ_explorer::rebuild::verify_against_chain`] — and adds no
    /// rule of its own.
    pub fn verify(&mut self) -> Result<(), OpsError> {
        let mut failures: Vec<String> = Vec::new();
        for (i, slot) in self.slots.iter().enumerate() {
            let Some(node) = slot.node.as_ref() else {
                continue;
            };
            let chain = node.chain().clone();
            let guard = chain.lock().map_err(|_| OpsError::Poisoned)?;
            if let Err(e) = guard.verify_replay() {
                failures.push(format!("node{i} replay: {e:?}"));
            }
            if let Some(explorer) = node.explorer() {
                if let Err(e) =
                    crate::econ_explorer::rebuild::verify_against_chain(explorer, &guard)
                {
                    failures.push(format!("node{i} index: {e:?}"));
                }
            }
        }
        let ok = failures.is_empty();
        self.metrics.verified(ok);
        if ok {
            Ok(())
        } else {
            for f in &failures {
                self.logs.error(None, f);
            }
            Err(OpsError::VerificationFailed(failures.join("; ")))
        }
    }

    /// Take a resource sample and log it.
    pub fn sample(&mut self) {
        let s = self.metrics.sample_resources();
        let mem = s
            .rss_mb()
            .map(|m| format!("{m:.1} MB"))
            .unwrap_or_else(|| "n a".to_string());
        let cpu = s
            .cpu_percent
            .map(|c| format!("{c:.1} percent"))
            .unwrap_or_else(|| "n a".to_string());
        self.logs
            .debug(None, format!("resources memory {mem} cpu {cpu}"));
    }

    /// Stop every node cleanly. Returns the first failure, having tried them all.
    pub fn shutdown(mut self) -> Result<(), OpsError> {
        let mut first: Option<OpsError> = None;
        for slot in self.slots.iter_mut() {
            if let Some(node) = slot.node.take() {
                if let Err(e) = node.shutdown() {
                    let e = OpsError::node(e);
                    if first.is_none() {
                        first = Some(e);
                    }
                }
            }
        }
        self.logs.flush();
        match first {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// Every entry but `i`.
fn others(all: &[String], i: usize) -> Vec<String> {
    all.iter()
        .enumerate()
        .filter(|(j, _)| *j != i)
        .map(|(_, a)| a.clone())
        .collect()
}

impl Slot {
    fn p2p_port(&self) -> u16 {
        self.config.services.p2p_port
    }
    fn relay_port(&self) -> u16 {
        self.config.services.relay_port
    }
}

/// The timestamp a node's next block carries: the genesis anchor plus one target
/// spacing per block, so a whole cluster mines on the same plausible schedule
/// whatever the wall clock is doing.
fn mining_time(node: &Node) -> Result<u64, OpsError> {
    let height = node.status().map_err(OpsError::node)?.height;
    Ok(testnet::GENESIS_TIMESTAMP + 600 * (height + 1))
}

/// The hardening bounds a local cluster runs with: **the operator defaults**,
/// with one deliberate exception.
///
/// The exception is the per-address limits: `max_connections_per_ip`, and the
/// per-source accept rate. Every node in a local cluster shares `127.0.0.1`, so
/// those would be counting *co-location* rather than abuse — a five-node mesh
/// looks like one very busy address. Raising them is the only way they can mean
/// on loopback what they mean in a deployment, and it is the reason a local
/// cluster cannot validate them itself. That belongs to `net_hardening`'s own
/// tests, which reach them on purpose. (The per-source rate is lifted to the
/// global accept throttle, which still applies.)
///
/// Everything else — the global cap, the accept throttle, the request rate
/// limit, the timeouts, the ban threshold — is exactly what an operator gets
/// from a generated `node.toml`. A validation run against limits nobody deploys
/// would validate nothing.
pub fn loopback_profile() -> HardeningSettings {
    let d = HardeningSettings::default();
    HardeningSettings {
        max_connections_per_ip: 64,
        per_source_accept_burst: d.accept_burst,
        per_source_accepts_per_sec: d.accepts_per_sec,
        ..d
    }
}

/// Reserve `count` distinct loopback ports: bind them all, read them all, then
/// let them go together.
///
/// Every listener stays bound until the last port is read, so the kernel cannot
/// hand the same port out twice. Reserving one port, releasing it and reserving
/// the next could return the same number again, and a node given it for two
/// listeners is refused by its own configuration check.
pub(super) fn reserve_ports(count: usize) -> Result<Vec<u16>, OpsError> {
    let mut held = Vec::with_capacity(count);
    for _ in 0..count {
        held.push(
            TcpListener::bind("127.0.0.1:0")
                .map_err(|_| OpsError::Io("reserve a loopback port"))?,
        );
    }
    held.iter()
        .map(|l| {
            l.local_addr()
                .map(|a| a.port())
                .map_err(|_| OpsError::Io("read a reserved port"))
        })
        .collect()
}

/// Open a node and start its listeners, retrying briefly.
///
/// Both steps can legitimately fail for a moment after the previous instance
/// went away — the data directory's writer lock has to be released, and a port
/// released moments ago can still be refused. A failed attempt is **shut down**
/// rather than dropped, so a half-bound listener never outlives its try.
fn open_and_start(config: &NodeConfig) -> Result<Node, OpsError> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let attempt = Node::open(config.clone()).and_then(|mut node| match node.start() {
            Ok(_) => Ok(node),
            Err(e) => {
                let _ = node.shutdown();
                Err(e)
            }
        });
        match attempt {
            Ok(node) => return Ok(node),
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(OpsError::node(e)),
        }
    }
}
