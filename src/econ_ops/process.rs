//! A cluster of **real operating-system processes** (Phase 122).
//!
//! [`super::cluster::Cluster`] runs nodes as threads, which is fast and
//! deterministic but shares one address space and one crash domain. This module
//! is the other half: separate `veltris-ops node` processes, each with its own
//! data directory, its own listeners, and its own lifetime — so "the process
//! died" can be a real `kill` rather than a model of one.
//!
//! # Talking to a child without racing it
//!
//! A child holds its data directory's writer lock, so the parent cannot open it
//! to see how it is doing. Instead each child writes three small files of its
//! own, in its directory:
//!
//! | file | written by | meaning |
//! |---|---|---|
//! | `ops-ready` | child, once | listeners are bound; the addresses are in it |
//! | `ops-status` | child, periodically | `height`, `tip`, `peers`, `mined` |
//! | `ops-stop` | **parent** | please shut down cleanly |
//!
//! `ops-stop` is the clean-shutdown channel because it works the same on every
//! platform. Delivering a console interrupt to a specific child process is a
//! Windows-specific exercise in process groups, and the node's Ctrl-C path is
//! already covered by `veltris-node` itself.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::econ_node::config::NodeConfig;
use crate::econ_node::{Node, WalletEncryption, testnet};

use super::OpsError;

/// The file a child writes when its listeners are up.
pub const READY_FILE: &str = "ops-ready";
/// The file a child refreshes with its state.
pub const STATUS_FILE: &str = "ops-status";
/// The file a parent writes to ask for a clean shutdown.
pub const STOP_FILE: &str = "ops-stop";
/// Where a child's own output is collected.
pub const LOG_FILE: &str = "ops.log";

/// A child's output goes to a file in its own directory, not to the void.
///
/// Discarding it would make a worker that dies on startup indistinguishable from
/// one that is merely slow — which is exactly the confusion this cost during
/// development.
fn log_sink(dir: &Path) -> Stdio {
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(LOG_FILE))
    {
        Ok(f) => Stdio::from(f),
        Err(_) => Stdio::null(),
    }
}

// ---------------------------------------------------------------------------
// The child
// ---------------------------------------------------------------------------

/// What a worker process should do.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkerOptions {
    /// Its data directory.
    pub dir: PathBuf,
    /// Header + body port. Zero lets the OS choose.
    pub p2p_port: u16,
    /// Transaction-relay port. Zero lets the OS choose.
    pub relay_port: u16,
    /// Peers for the header + body protocol.
    pub peers: Vec<String>,
    /// Peers for transaction relay.
    pub seeds: Vec<String>,
    /// Mine while running.
    pub mine: bool,
    /// Stop after this long. Zero runs until asked to stop.
    pub run_secs: u64,
    /// Stop after mining this many blocks. Zero means no limit.
    pub blocks: u64,
    /// Run the listeners hardened.
    pub hardening: bool,
}

impl WorkerOptions {
    /// A worker rooted at `dir` with everything else defaulted.
    pub fn new(dir: impl Into<PathBuf>) -> WorkerOptions {
        WorkerOptions {
            dir: dir.into(),
            p2p_port: 0,
            relay_port: 0,
            peers: Vec::new(),
            seeds: Vec::new(),
            mine: false,
            run_secs: 0,
            blocks: 0,
            hardening: true,
        }
    }
}

/// What a worker did before it stopped.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkerSummary {
    /// Final height.
    pub height: u64,
    /// Final tip, hex.
    pub tip: String,
    /// Blocks this worker mined.
    pub mined: u64,
    /// Loop iterations.
    pub iterations: u64,
    /// Whether it stopped because the stop file appeared.
    pub asked_to_stop: bool,
}

/// Run a node in this process until asked to stop, then shut it down cleanly.
///
/// This is the body of `veltris-ops node`. Everything it does is
/// [`crate::econ_node::Node`]'s existing API; the only additions are the three
/// files that let a parent watch it without touching its data directory.
pub fn run_worker(options: &WorkerOptions) -> Result<WorkerSummary, OpsError> {
    let dir = &options.dir;
    std::fs::create_dir_all(dir).map_err(|_| OpsError::Io("create the worker directory"))?;
    let ready = dir.join(READY_FILE);
    let status_path = dir.join(STATUS_FILE);
    let stop_path = dir.join(STOP_FILE);
    let _ = std::fs::remove_file(&ready);
    let _ = std::fs::remove_file(&stop_path);

    // A disposable harness node: plaintext, chosen explicitly (M-13 OPEN-2).
    Node::init(dir, Some(WalletEncryption::None)).map_err(OpsError::node)?;
    let mut config = NodeConfig::load(&NodeConfig::path_in(dir)).map_err(OpsError::config)?;
    config.services.p2p_port = options.p2p_port;
    config.services.relay_port = options.relay_port;
    config.services.bind_address = "127.0.0.1".to_string();
    // Two transports, two lists — the node routes each to its own protocol
    // (Phase 123, finding F-2). The worker's `--seed` addresses are its relay
    // peers; nothing has to be swapped in and out any more.
    config.peers = options.peers.clone();
    config.relay_peers = options.seeds.clone();
    config.seeds.clear();
    // The same profile the in-process cluster uses: operator defaults, with the
    // per-address cap widened because a local fleet shares one loopback address.
    config.hardening = super::cluster::loopback_profile();
    config.hardening.enabled = options.hardening;
    config.mining.enabled = options.mine;
    config
        .save(&NodeConfig::path_in(dir))
        .map_err(OpsError::config)?;

    let mut node = Node::open(config).map_err(OpsError::node)?;
    let bound = node.start().map_err(OpsError::node)?;
    {
        let mut f =
            std::fs::File::create(&ready).map_err(|_| OpsError::Io("write the ready file"))?;
        for addr in &bound {
            let _ = writeln!(f, "{addr}");
        }
        let _ = f.flush();
    }

    let deadline = if options.run_secs == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_secs(options.run_secs))
    };
    let mut mined = 0u64;
    let mut iterations = 0u64;
    let mut asked_to_stop = false;
    let mut next_status = Instant::now();

    loop {
        if stop_path.exists() {
            asked_to_stop = true;
            break;
        }
        if let Some(d) = deadline {
            if Instant::now() >= d {
                break;
            }
        }
        iterations += 1;

        if !options.peers.is_empty() {
            let _ = node.sync_once();
        }
        if !options.seeds.is_empty() {
            let _ = node.relay_once();
        }
        if options.mine && (options.blocks == 0 || mined < options.blocks) {
            let at = {
                let h = node.status().map_err(OpsError::node)?.height;
                testnet::GENESIS_TIMESTAMP + 600 * (h + 1)
            };
            if let Ok(Some(_)) = node.mine_block(at) {
                mined += 1;
            }
        } else {
            std::thread::sleep(Duration::from_millis(50));
        }
        if options.blocks > 0 && mined >= options.blocks && options.run_secs == 0 {
            break;
        }
        if Instant::now() >= next_status {
            next_status = Instant::now() + Duration::from_millis(200);
            write_status(&status_path, &node, mined, iterations);
        }
    }

    write_status(&status_path, &node, mined, iterations);
    let summary = {
        let s = node.status().map_err(OpsError::node)?;
        WorkerSummary {
            height: s.height,
            tip: s.tip,
            mined,
            iterations,
            asked_to_stop,
        }
    };
    node.shutdown().map_err(OpsError::node)?;
    Ok(summary)
}

fn write_status(path: &Path, node: &Node, mined: u64, iterations: u64) {
    let Ok(s) = node.status() else { return };
    let text = format!(
        "height={}\ntip={}\npeers={}\nmined={}\niterations={}\nconnections={}\nindex={}\n",
        s.height,
        s.tip,
        s.peers,
        mined,
        iterations,
        s.connections,
        s.indexed_height.map(|h| h as i64).unwrap_or(-1),
    );
    // A torn read is possible and harmless: the parent re-reads.
    let _ = std::fs::write(path, text);
}

// ---------------------------------------------------------------------------
// The parent
// ---------------------------------------------------------------------------

/// What a parent can read about a child.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ProcessStatus {
    /// Height, as last written.
    pub height: u64,
    /// Tip, as last written.
    pub tip: String,
    /// Configured peers.
    pub peers: usize,
    /// Blocks the child mined.
    pub mined: u64,
    /// Live inbound connections.
    pub connections: u64,
}

/// One child.
pub struct ProcessNode {
    /// Its data directory.
    pub dir: PathBuf,
    /// Its header + body port.
    pub p2p_port: u16,
    /// Its transaction-relay port.
    pub relay_port: u16,
    child: Option<Child>,
}

impl ProcessNode {
    /// Whether the child is still running.
    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// The child's process id, while it exists.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }
}

/// How the children are wired to each other.
///
/// # The measurement this type was built for
///
/// Until Phase 123, [`Node::sync_once`](crate::econ_node::Node::sync_once) held
/// the chain lock for the whole synchronization round — including the time it
/// spent waiting on a peer's answer — while a node's listener needed that same
/// lock to answer anyone. Two nodes syncing from each other each held the lock
/// the other needed, and neither could answer until its socket read timed out
/// (30 s by default). In a **mesh** every node did that every iteration.
///
/// | topology | before (Phase 122) | after (Phase 123) |
/// |---|---|---|
/// | star | converged in 10.2 s | converged |
/// | mesh, 3 children | 2 iterations / 400 s, followers at height 0 | converged |
/// | mesh, 5 children | never converged | converged |
///
/// [`sync`](crate::econ_node::sync) now does every network operation with the
/// lock released, so a mesh progresses and this type is once again an ordinary
/// choice of topology. It is kept — with **[`FleetTopology::Mesh`] as the
/// default** — because a mesh is the shape that found the defect, and a harness
/// that only ever runs the easy shape finds nothing.
///
/// The in-process [`super::cluster::Cluster`] never hit this: its harness drives
/// one node's `sync_once` at a time, so the calls never overlap. It took real,
/// concurrently-running processes to expose it — which is why both cluster kinds
/// exist. See `docs/testnet/Operational-Correctness.md`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FleetTopology {
    /// Followers point at node 0; node 0 points at nobody.
    Star,
    /// Everyone points at everyone. The shape that exposed F-1.
    Mesh,
}

/// How a process fleet should be launched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FleetOptions {
    /// How many children.
    pub nodes: usize,
    /// How they are wired. **[`FleetTopology::Mesh`] by default** — see the type.
    pub topology: FleetTopology,
    /// How many of them mine, counting from node 0.
    pub mining_nodes: usize,
    /// How many blocks each miner mines before going quiet. **Zero means it
    /// never stops**, which makes convergence a moving target — a fleet that is
    /// still mining has no settled tip to agree on. Bound it unless the point of
    /// the run is sustained mining.
    pub blocks: u64,
    /// How long a child runs before stopping itself. Zero runs until asked.
    pub run_secs: u64,
    /// How long to wait for every child to report ready.
    pub ready_within: Duration,
    /// Run the children's listeners hardened.
    pub hardening: bool,
}

impl FleetOptions {
    /// `n` children, node 0 mining `blocks` blocks and then going quiet.
    pub fn new(nodes: usize, blocks: u64, run_secs: u64) -> FleetOptions {
        FleetOptions {
            nodes,
            topology: FleetTopology::Mesh,
            mining_nodes: 1,
            blocks,
            run_secs,
            ready_within: Duration::from_secs(120),
            hardening: true,
        }
    }
}

/// A fleet of child processes.
pub struct ProcessCluster {
    /// The root every data directory sits under.
    pub root: PathBuf,
    /// The children.
    pub nodes: Vec<ProcessNode>,
    exe: PathBuf,
    topology: FleetTopology,
}

impl ProcessCluster {
    /// Find the `veltris-ops` binary next to the running executable.
    ///
    /// Returns `None` when it is not there — a caller must then say the check
    /// could not run, rather than pretend it passed.
    pub fn locate_binary() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let name = if cfg!(windows) {
            "veltris-ops.exe"
        } else {
            "veltris-ops"
        };
        let mut dir = exe.parent()?.to_path_buf();
        for _ in 0..3 {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            // `cargo test` puts test binaries in `target/<profile>/deps`.
            match dir.parent() {
                Some(p) => dir = p.to_path_buf(),
                None => break,
            }
        }
        None
    }

    /// Spawn a fleet under `root`, fully meshed, and wait for every child to
    /// report its listeners bound.
    pub fn launch(
        exe: &Path,
        root: &Path,
        options: &FleetOptions,
    ) -> Result<ProcessCluster, OpsError> {
        let n = options.nodes;
        let run_secs = options.run_secs;
        if n == 0 {
            return Err(OpsError::Invalid("a cluster needs at least one node"));
        }
        std::fs::create_dir_all(root).map_err(|_| OpsError::Io("create the cluster root"))?;

        let mut dirs = Vec::new();
        // Every port for every node at once, so no two are the same.
        let ports = super::cluster::reserve_ports(2 * n)?;
        let mut p2p = Vec::new();
        let mut relay = Vec::new();
        for i in 0..n {
            let dir = root.join(format!("node-{i}"));
            // The directory has to exist before the child is spawned, because
            // its log file lives in it.
            std::fs::create_dir_all(&dir).map_err(|_| OpsError::Io("create a node directory"))?;
            dirs.push(dir);
            p2p.push(ports[2 * i]);
            relay.push(ports[2 * i + 1]);
        }

        let mut cluster = ProcessCluster {
            root: root.to_path_buf(),
            nodes: Vec::new(),
            exe: exe.to_path_buf(),
            topology: options.topology,
        };
        for i in 0..n {
            let links = wiring(options.topology, n, i);
            let peers: Vec<String> = links
                .iter()
                .map(|j| format!("127.0.0.1:{}", p2p[*j]))
                .collect();
            let seeds: Vec<String> = links
                .iter()
                .map(|j| format!("127.0.0.1:{}", relay[*j]))
                .collect();
            let mut command = Command::new(&cluster.exe);
            command
                .arg("node")
                .arg("--dir")
                .arg(&dirs[i])
                .arg("--p2p-port")
                .arg(p2p[i].to_string())
                .arg("--relay-port")
                .arg(relay[i].to_string())
                .arg("--run-secs")
                .arg(run_secs.to_string());
            for p in &peers {
                command.arg("--peer").arg(p);
            }
            for s in &seeds {
                command.arg("--seed").arg(s);
            }
            if i < options.mining_nodes {
                command.arg("--mine");
                if options.blocks > 0 {
                    command.arg("--blocks").arg(options.blocks.to_string());
                }
            }
            if !options.hardening {
                command.arg("--no-hardening");
            }
            let child = command
                .stdout(log_sink(&dirs[i]))
                .stderr(log_sink(&dirs[i]))
                .spawn()
                .map_err(|_| OpsError::Io("spawn a worker process"))?;
            cluster.nodes.push(ProcessNode {
                dir: dirs[i].clone(),
                p2p_port: p2p[i],
                relay_port: relay[i],
                child: Some(child),
            });
        }

        if !cluster.wait_ready(options.ready_within) {
            let _ = cluster.stop_all(Duration::from_secs(5));
            return Err(OpsError::Timeout("a worker process never reported ready"));
        }
        Ok(cluster)
    }

    /// Wait until every child has written its ready file.
    pub fn wait_ready(&mut self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            let ready = self.nodes.iter().all(|n| n.dir.join(READY_FILE).is_file());
            if ready {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Read child `i`'s last written status.
    pub fn status(&self, i: usize) -> Option<ProcessStatus> {
        let text = std::fs::read_to_string(self.nodes.get(i)?.dir.join(STATUS_FILE)).ok()?;
        let mut out = ProcessStatus::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key {
                "height" => out.height = value.parse().unwrap_or(0),
                "tip" => out.tip = value.to_string(),
                "peers" => out.peers = value.parse().unwrap_or(0),
                "mined" => out.mined = value.parse().unwrap_or(0),
                "connections" => out.connections = value.parse().unwrap_or(0),
                _ => {}
            }
        }
        Some(out)
    }

    /// Wait until every child reports the same non-empty tip.
    pub fn wait_converged(&mut self, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            let statuses: Vec<Option<ProcessStatus>> =
                (0..self.nodes.len()).map(|i| self.status(i)).collect();
            let agreed = statuses
                .iter()
                .all(|s| s.as_ref().is_some_and(|s| !s.tip.is_empty()))
                && statuses
                    .windows(2)
                    .all(|w| w[0].as_ref().map(|s| &s.tip) == w[1].as_ref().map(|s| &s.tip));
            if agreed {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Wait until every child reports at least `height`.
    pub fn wait_height(&mut self, height: u64, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        loop {
            if (0..self.nodes.len())
                .all(|i| self.status(i).map(|s| s.height >= height).unwrap_or(false))
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Kill child `i` outright — the real unexpected termination.
    pub fn kill(&mut self, i: usize) -> Result<(), OpsError> {
        let node = self.nodes.get_mut(i).ok_or(OpsError::NoSuchNode(i))?;
        if let Some(child) = node.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        node.child = None;
        Ok(())
    }

    /// Ask child `i` to stop cleanly and wait for it.
    pub fn stop(&mut self, i: usize, within: Duration) -> Result<Option<i32>, OpsError> {
        let node = self.nodes.get_mut(i).ok_or(OpsError::NoSuchNode(i))?;
        let _ = std::fs::write(node.dir.join(STOP_FILE), b"stop");
        let Some(child) = node.child.as_mut() else {
            return Ok(None);
        };
        let deadline = Instant::now() + within;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    node.child = None;
                    return Ok(status.code());
                }
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    node.child = None;
                    return Err(OpsError::Timeout("a worker did not stop when asked"));
                }
                Err(_) => {
                    node.child = None;
                    return Err(OpsError::Io("wait for a worker"));
                }
            }
        }
    }

    /// Ask every child to stop cleanly. Returns each exit code.
    pub fn stop_all(&mut self, within: Duration) -> Result<Vec<Option<i32>>, OpsError> {
        // Write every stop file first, so the children stop in parallel rather
        // than one timeout after another.
        for node in &self.nodes {
            let _ = std::fs::write(node.dir.join(STOP_FILE), b"stop");
        }
        let mut codes = Vec::new();
        let mut first: Option<OpsError> = None;
        for i in 0..self.nodes.len() {
            match self.stop(i, within) {
                Ok(code) => codes.push(code),
                Err(e) => {
                    codes.push(None);
                    if first.is_none() {
                        first = Some(e);
                    }
                }
            }
        }
        match first {
            Some(e) => Err(e),
            None => Ok(codes),
        }
    }

    /// Restart child `i` with the same directory and the same ports.
    ///
    /// `blocks` bounds what it mines after coming back, for the same reason
    /// [`FleetOptions::blocks`] does.
    pub fn restart(
        &mut self,
        i: usize,
        mine: bool,
        blocks: u64,
        run_secs: u64,
        ready_within: Duration,
    ) -> Result<(), OpsError> {
        let (dir, p2p, relay) = {
            let node = self.nodes.get(i).ok_or(OpsError::NoSuchNode(i))?;
            (node.dir.clone(), node.p2p_port, node.relay_port)
        };
        let links = wiring(self.topology, self.nodes.len(), i);
        let peers: Vec<String> = links
            .iter()
            .map(|j| format!("127.0.0.1:{}", self.nodes[*j].p2p_port))
            .collect();
        let seeds: Vec<String> = links
            .iter()
            .map(|j| format!("127.0.0.1:{}", self.nodes[*j].relay_port))
            .collect();
        let _ = std::fs::remove_file(dir.join(READY_FILE));
        let _ = std::fs::remove_file(dir.join(STOP_FILE));

        let mut command = Command::new(&self.exe);
        command
            .arg("node")
            .arg("--dir")
            .arg(&dir)
            .arg("--p2p-port")
            .arg(p2p.to_string())
            .arg("--relay-port")
            .arg(relay.to_string())
            .arg("--run-secs")
            .arg(run_secs.to_string());
        for p in &peers {
            command.arg("--peer").arg(p);
        }
        for s in &seeds {
            command.arg("--seed").arg(s);
        }
        if mine {
            command.arg("--mine");
            if blocks > 0 {
                command.arg("--blocks").arg(blocks.to_string());
            }
        }
        let child = command
            .stdout(log_sink(&dir))
            .stderr(log_sink(&dir))
            .spawn()
            .map_err(|_| OpsError::Io("respawn a worker process"))?;
        self.nodes[i].child = Some(child);

        let deadline = Instant::now() + ready_within;
        while !dir.join(READY_FILE).is_file() {
            if Instant::now() >= deadline {
                return Err(OpsError::Timeout("a restarted worker never reported ready"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

impl Drop for ProcessCluster {
    /// Never leave a child behind, whatever went wrong.
    fn drop(&mut self) {
        for node in &mut self.nodes {
            if let Some(child) = node.child.as_mut() {
                let _ = std::fs::write(node.dir.join(STOP_FILE), b"stop");
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        _ => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                    }
                }
            }
        }
    }
}

/// Which other nodes node `i` is wired to.
fn wiring(topology: FleetTopology, n: usize, i: usize) -> Vec<usize> {
    match topology {
        // The seed points at nobody, so it never waits on a peer while holding
        // the lock its own listener needs.
        FleetTopology::Star => {
            if i == 0 {
                Vec::new()
            } else {
                vec![0]
            }
        }
        FleetTopology::Mesh => (0..n).filter(|j| *j != i).collect(),
    }
}
