//! Operational metrics for a validation run (Phase 122).
//!
//! Counters a validation run needs and a node does not: how many times a node
//! was restarted, how many times a peer was reconnected, how long a catch-up
//! took. They describe the *harness*, not the chain — chain facts come from
//! [`crate::econ_node::NodeStatus`], which is authoritative and unchanged.
//!
//! Everything here is integer arithmetic except the CPU percentage, which is a
//! rate and cannot be. Nothing here is consensus-visible.

use std::time::{Duration, Instant};

use super::resources::{ResourceMeter, ResourceSample};

/// Counters accumulated over a run.
pub struct OpsMetrics {
    started: Instant,
    meter: ResourceMeter,
    blocks_mined: u64,
    transactions_submitted: u64,
    transactions_confirmed: u64,
    transactions_relayed: u64,
    restarts: u64,
    crashes: u64,
    reconnects: u64,
    disconnects: u64,
    syncs: u64,
    sync_micros_total: u64,
    sync_micros_max: u64,
    stops: u64,
    stop_micros_total: u64,
    stop_micros_max: u64,
    verifications: u64,
    verification_failures: u64,
    peers: usize,
    nodes: usize,
    samples: Vec<ResourceSample>,
}

impl Default for OpsMetrics {
    fn default() -> OpsMetrics {
        OpsMetrics::new()
    }
}

impl OpsMetrics {
    /// A zeroed set whose clock starts now.
    pub fn new() -> OpsMetrics {
        OpsMetrics {
            started: Instant::now(),
            meter: ResourceMeter::new(),
            blocks_mined: 0,
            transactions_submitted: 0,
            transactions_confirmed: 0,
            transactions_relayed: 0,
            restarts: 0,
            crashes: 0,
            reconnects: 0,
            disconnects: 0,
            syncs: 0,
            sync_micros_total: 0,
            sync_micros_max: 0,
            stops: 0,
            stop_micros_total: 0,
            stop_micros_max: 0,
            verifications: 0,
            verification_failures: 0,
            peers: 0,
            nodes: 0,
            samples: Vec::new(),
        }
    }

    /// Seconds since the run started.
    pub fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }

    /// Record `n` blocks mined.
    pub fn mined(&mut self, n: u64) {
        self.blocks_mined += n;
    }
    /// Record a transaction submitted to a mempool.
    pub fn transaction_submitted(&mut self) {
        self.transactions_submitted += 1;
    }
    /// Record `n` transactions observed confirmed in a block.
    pub fn transactions_confirmed(&mut self, n: u64) {
        self.transactions_confirmed += n;
    }
    /// Record `n` transactions pulled over the relay transport.
    pub fn relayed(&mut self, n: u64) {
        self.transactions_relayed += n;
    }
    /// Record a clean stop-and-start of a node.
    pub fn restarted(&mut self) {
        self.restarts += 1;
    }
    /// Record a node abandoned without a clean shutdown.
    pub fn crashed(&mut self) {
        self.crashes += 1;
    }
    /// Record a peer list being restored.
    pub fn reconnected(&mut self) {
        self.reconnects += 1;
    }
    /// Record a peer list being cleared.
    pub fn disconnected(&mut self) {
        self.disconnects += 1;
    }
    /// Record one clean shutdown and how long it took (Phase 123).
    ///
    /// Kept beside the counters rather than in [`MetricsSnapshot`] because it is
    /// a latency, not a count: a CSV row per sample would carry the same three
    /// numbers unchanged for the whole run.
    pub fn stopped(&mut self, took: Duration) {
        let micros = took.as_micros() as u64;
        self.stops += 1;
        self.stop_micros_total = self.stop_micros_total.saturating_add(micros);
        self.stop_micros_max = self.stop_micros_max.max(micros);
    }

    /// What clean shutdowns have cost so far.
    pub fn shutdown_latency(&self) -> ShutdownLatency {
        ShutdownLatency {
            stops: self.stops,
            total_micros: self.stop_micros_total,
            max_micros: self.stop_micros_max,
        }
    }

    /// Record one synchronization round and what it cost.
    pub fn synced(&mut self, took: Duration) {
        let micros = took.as_micros() as u64;
        self.syncs += 1;
        self.sync_micros_total += micros;
        self.sync_micros_max = self.sync_micros_max.max(micros);
    }
    /// Record a verification pass and whether it held.
    pub fn verified(&mut self, ok: bool) {
        self.verifications += 1;
        if !ok {
            self.verification_failures += 1;
        }
    }
    /// Record the current fleet shape.
    pub fn topology(&mut self, nodes: usize, peers: usize) {
        self.nodes = nodes;
        self.peers = peers;
    }

    /// Take a resource sample and keep it.
    pub fn sample_resources(&mut self) -> ResourceSample {
        let s = self.meter.sample();
        self.samples.push(s);
        s
    }

    /// Every resource sample taken so far.
    pub fn samples(&self) -> &[ResourceSample] {
        &self.samples
    }

    /// Freeze the counters into a report-friendly value.
    pub fn snapshot(&self) -> MetricsSnapshot {
        let last = self.samples.last().copied();
        let peak_rss = self.samples.iter().filter_map(|s| s.rss_bytes).max();
        MetricsSnapshot {
            uptime_secs: self.uptime_secs(),
            nodes: self.nodes,
            peer_count: self.peers,
            blocks_mined: self.blocks_mined,
            transactions_submitted: self.transactions_submitted,
            transactions_confirmed: self.transactions_confirmed,
            transactions_relayed: self.transactions_relayed,
            restart_count: self.restarts,
            crash_count: self.crashes,
            reconnect_count: self.reconnects,
            disconnect_count: self.disconnects,
            sync_rounds: self.syncs,
            sync_micros_total: self.sync_micros_total,
            sync_micros_max: self.sync_micros_max,
            verifications: self.verifications,
            verification_failures: self.verification_failures,
            rss_bytes: last.and_then(|s| s.rss_bytes),
            peak_rss_bytes: peak_rss,
            cpu_micros: last.and_then(|s| s.cpu_micros),
            cpu_percent: last.and_then(|s| s.cpu_percent),
            resource_samples: self.samples.len(),
        }
    }
}

/// What clean shutdowns cost over a run (Phase 123, finding F-3).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ShutdownLatency {
    /// Clean shutdowns performed.
    pub stops: u64,
    /// Total time spent shutting down, in microseconds.
    pub total_micros: u64,
    /// The slowest single shutdown, in microseconds.
    pub max_micros: u64,
}

impl ShutdownLatency {
    /// The mean, in microseconds; zero when nothing was stopped.
    pub fn mean_micros(&self) -> u64 {
        if self.stops == 0 {
            0
        } else {
            self.total_micros / self.stops
        }
    }

    /// One line for a report. Says so plainly when there is nothing to report,
    /// rather than printing a zero that looks like a measurement.
    pub fn to_line(&self) -> String {
        if self.stops == 0 {
            return "shutdown latency        n/a (nothing was stopped)".to_string();
        }
        format!(
            "shutdown latency        {} stop(s), mean {:.1}ms, max {:.1}ms",
            self.stops,
            self.mean_micros() as f64 / 1000.0,
            self.max_micros as f64 / 1000.0,
        )
    }
}

/// A frozen view of a run's counters.
#[derive(Clone, PartialEq, Debug)]
pub struct MetricsSnapshot {
    /// Seconds the run has been going.
    pub uptime_secs: u64,
    /// Nodes in the fleet.
    pub nodes: usize,
    /// Peers each node is configured with.
    pub peer_count: usize,
    /// Blocks mined by the harness.
    pub blocks_mined: u64,
    /// Transactions the harness submitted.
    pub transactions_submitted: u64,
    /// Transactions the harness observed confirmed.
    pub transactions_confirmed: u64,
    /// Transactions pulled over the relay transport.
    pub transactions_relayed: u64,
    /// Clean restarts performed.
    pub restart_count: u64,
    /// Nodes abandoned without a clean shutdown.
    pub crash_count: u64,
    /// Peer lists restored.
    pub reconnect_count: u64,
    /// Peer lists cleared.
    pub disconnect_count: u64,
    /// Synchronization rounds run.
    pub sync_rounds: u64,
    /// Total time spent synchronizing, in microseconds.
    pub sync_micros_total: u64,
    /// The slowest single synchronization round, in microseconds.
    pub sync_micros_max: u64,
    /// Verification passes run.
    pub verifications: u64,
    /// Verification passes that failed. **Any value above zero fails a run.**
    pub verification_failures: u64,
    /// Most recent memory reading, in bytes. `None` when unmeasurable.
    pub rss_bytes: Option<u64>,
    /// Highest memory reading seen, in bytes.
    pub peak_rss_bytes: Option<u64>,
    /// Total process CPU time, in microseconds.
    pub cpu_micros: Option<u64>,
    /// CPU use over the last sampling interval, percent of one core.
    pub cpu_percent: Option<f64>,
    /// How many resource samples were taken.
    pub resource_samples: usize,
}

impl MetricsSnapshot {
    /// Mean synchronization round, in microseconds. Zero when nothing synced.
    pub fn sync_micros_mean(&self) -> u64 {
        if self.sync_rounds == 0 {
            0
        } else {
            self.sync_micros_total / self.sync_rounds
        }
    }

    /// The CSV header matching [`MetricsSnapshot::to_csv_row`].
    pub fn csv_header() -> &'static str {
        "uptime_secs,nodes,peers,blocks_mined,tx_submitted,tx_confirmed,tx_relayed,\
restarts,crashes,reconnects,disconnects,sync_rounds,sync_us_total,sync_us_max,\
verifications,verification_failures,rss_bytes,peak_rss_bytes,cpu_us,cpu_percent"
    }

    /// One CSV row. Unmeasurable values are empty fields, never zeroes.
    pub fn to_csv_row(&self) -> String {
        fn opt<T: core::fmt::Display>(v: Option<T>) -> String {
            v.map(|x| x.to_string()).unwrap_or_default()
        }
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.uptime_secs,
            self.nodes,
            self.peer_count,
            self.blocks_mined,
            self.transactions_submitted,
            self.transactions_confirmed,
            self.transactions_relayed,
            self.restart_count,
            self.crash_count,
            self.reconnect_count,
            self.disconnect_count,
            self.sync_rounds,
            self.sync_micros_total,
            self.sync_micros_max,
            self.verifications,
            self.verification_failures,
            opt(self.rss_bytes),
            opt(self.peak_rss_bytes),
            opt(self.cpu_micros),
            self.cpu_percent
                .map(|p| format!("{p:.1}"))
                .unwrap_or_default(),
        )
    }

    /// A human-readable block. Unmeasurable values print `n/a`.
    pub fn to_text(&self) -> String {
        fn mb(v: Option<u64>) -> String {
            match v {
                Some(b) => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
                None => "n/a".to_string(),
            }
        }
        let cpu = match self.cpu_percent {
            Some(p) => format!("{p:.1}% of one core"),
            None => "n/a".to_string(),
        };
        let cpu_total = match self.cpu_micros {
            Some(u) => format!("{:.2}s", u as f64 / 1e6),
            None => "n/a".to_string(),
        };
        format!(
            "uptime            {}s\n\
             nodes             {} ({} peers each)\n\
             blocks mined      {}\n\
             transactions      {} submitted / {} confirmed / {} relayed\n\
             restarts          {} clean, {} abandoned\n\
             peer churn        {} disconnects / {} reconnects\n\
             synchronization   {} rounds, mean {:.1} ms, slowest {:.1} ms\n\
             verification      {} passes, {} failures\n\
             memory            {} now, {} peak ({} samples)\n\
             cpu               {}, {} total\n",
            self.uptime_secs,
            self.nodes,
            self.peer_count,
            self.blocks_mined,
            self.transactions_submitted,
            self.transactions_confirmed,
            self.transactions_relayed,
            self.restart_count,
            self.crash_count,
            self.disconnect_count,
            self.reconnect_count,
            self.sync_rounds,
            self.sync_micros_mean() as f64 / 1000.0,
            self.sync_micros_max as f64 / 1000.0,
            self.verifications,
            self.verification_failures,
            mb(self.rss_bytes),
            mb(self.peak_rss_bytes),
            self.resource_samples,
            cpu,
            cpu_total,
        )
    }
}
