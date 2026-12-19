//! The soak-test framework (Phase 122).
//!
//! A soak is a cluster driven for a configured length of time under a configured
//! mix of work, with periodic verification, periodic restarts, resource
//! sampling, and a bounded log — then stopped cleanly and reported on.
//!
//! # What makes a soak fail
//!
//! Exactly three things, and they are all recorded rather than inferred:
//!
//! 1. a **verification** failed — a chain did not replay, or an index did not
//!    match the chain it describes;
//! 2. the fleet did **not reconverge** by the end;
//! 3. a step returned a hard error the harness could not continue past.
//!
//! Slowness is not a failure. Neither is a mining round that found no nonce.
//! Those are reported as observations, because a soak that fails on a timing
//! wobble teaches nothing.
//!
//! # Duration
//!
//! [`SoakConfig::duration`] is honoured, not approximated: the loop checks the
//! deadline every iteration and stops cleanly at it. Long-duration validation
//! (hours) is therefore the same code as the seconds-long one used in tests —
//! the only difference is the number. What has actually been *run* is recorded
//! in `docs/testnet/Operational-Validation.md`, separately from what the
//! framework *supports*.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::cluster::{Cluster, ClusterConfig};
use super::logs::{Level, LogLine};
use super::metrics::MetricsSnapshot;
use super::resources::ResourceSample;
use super::{OpsError, unique_root};

/// How a soak should be run.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SoakConfig {
    /// How many nodes.
    pub nodes: usize,
    /// How long to run.
    pub duration: Duration,
    /// Where the data directories go.
    pub root: PathBuf,
    /// Mine blocks.
    pub mining: bool,
    /// Generate transactions from the faucet.
    pub transactions: bool,
    /// How often to verify every node.
    pub verify_every: Duration,
    /// How often to restart a node, rotating through the fleet. `None` never
    /// restarts.
    pub restart_every: Option<Duration>,
    /// How often to sample memory and CPU.
    pub sample_every: Duration,
    /// A ceiling on blocks mined, whatever the duration says. Zero means no
    /// ceiling.
    pub max_blocks: u64,
    /// How many log lines to keep in memory.
    pub log_capacity: usize,
    /// Keep lines this loud or louder.
    pub log_level: Level,
    /// Also append the log to this file.
    pub log_file: Option<PathBuf>,
    /// Append one metrics row per sample to this CSV file.
    pub csv_file: Option<PathBuf>,
    /// Run the listeners hardened.
    pub hardening: bool,
}

impl Default for SoakConfig {
    fn default() -> SoakConfig {
        SoakConfig {
            nodes: 3,
            duration: Duration::from_secs(60),
            root: unique_root("soak"),
            mining: true,
            transactions: true,
            verify_every: Duration::from_secs(10),
            restart_every: Some(Duration::from_secs(30)),
            sample_every: Duration::from_secs(5),
            max_blocks: 0,
            log_capacity: 5_000,
            log_level: Level::Info,
            log_file: None,
            csv_file: None,
            hardening: true,
        }
    }
}

impl SoakConfig {
    /// A short soak, sized for a test: everything on, everything frequent.
    pub fn quick(nodes: usize, seconds: u64) -> SoakConfig {
        SoakConfig {
            nodes,
            duration: Duration::from_secs(seconds),
            verify_every: Duration::from_secs(1),
            restart_every: Some(Duration::from_secs(3)),
            sample_every: Duration::from_millis(500),
            ..SoakConfig::default()
        }
    }

    /// Reject a configuration that cannot describe a run.
    pub fn validate(&self) -> Result<(), OpsError> {
        if self.nodes == 0 {
            return Err(OpsError::Invalid("a soak needs at least one node"));
        }
        if self.duration.is_zero() {
            return Err(OpsError::Invalid("a soak needs a non-zero duration"));
        }
        if self.verify_every.is_zero() || self.sample_every.is_zero() {
            return Err(OpsError::Invalid(
                "verify_every and sample_every must be non-zero",
            ));
        }
        if self.restart_every == Some(Duration::ZERO) {
            return Err(OpsError::Invalid("restart_every must be non-zero"));
        }
        if self.transactions && self.nodes < 2 {
            return Err(OpsError::Invalid(
                "transaction generation needs at least two nodes",
            ));
        }
        Ok(())
    }

    /// A one-line summary for a report header.
    pub fn summary(&self) -> String {
        format!(
            "{} node(s), {}s, mining {}, transactions {}, verify every {}s, restart every {}, sample every {}ms",
            self.nodes,
            self.duration.as_secs(),
            if self.mining { "on" } else { "off" },
            if self.transactions { "on" } else { "off" },
            self.verify_every.as_secs().max(1),
            match self.restart_every {
                Some(d) => format!("{}s", d.as_secs()),
                None => "never".to_string(),
            },
            self.sample_every.as_millis(),
        )
    }
}

/// What a soak found.
#[derive(Clone, PartialEq, Debug)]
pub struct SoakReport {
    /// The configuration, as a sentence.
    pub config: String,
    /// How many nodes ran.
    pub nodes: usize,
    /// How long it actually ran.
    pub ran_secs: u64,
    /// How many loop iterations it completed.
    pub iterations: u64,
    /// The final height every node reported, in node order.
    pub final_heights: Vec<u64>,
    /// The final tip, when the fleet agreed on one.
    pub final_tip: Option<String>,
    /// Whether the fleet agreed at the end.
    pub converged: bool,
    /// Whether it stopped because the caller asked it to.
    pub stopped_early: bool,
    /// The counters.
    pub metrics: MetricsSnapshot,
    /// Every resource sample taken.
    pub samples: Vec<ResourceSample>,
    /// The log lines still held.
    pub logs: Vec<LogLine>,
    /// Everything that went wrong. Empty means the soak passed.
    pub failures: Vec<String>,
    /// Things worth knowing that are not failures.
    pub observations: Vec<String>,
}

impl SoakReport {
    /// Whether the soak passed: no failures, and a converged fleet at the end.
    pub fn passed(&self) -> bool {
        self.failures.is_empty() && self.converged
    }

    /// A readable report.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("soak report\n===========\n\n");
        out.push_str(&format!("configuration     {}\n", self.config));
        out.push_str(&format!("ran               {}s\n", self.ran_secs));
        out.push_str(&format!("iterations        {}\n", self.iterations));
        out.push_str(&format!("final heights     {:?}\n", self.final_heights));
        out.push_str(&format!(
            "final tip         {}\n",
            self.final_tip.as_deref().unwrap_or("(no agreement)")
        ));
        out.push_str(&format!(
            "converged         {}\n",
            if self.converged { "yes" } else { "no" }
        ));
        if self.stopped_early {
            out.push_str("stopped           early, on request\n");
        }
        out.push('\n');
        out.push_str(&self.metrics.to_text());
        if !self.observations.is_empty() {
            out.push_str("\nobservations\n");
            for o in &self.observations {
                out.push_str(&format!("  - {o}\n"));
            }
        }
        if self.failures.is_empty() {
            out.push_str("\nfailures          none\n");
        } else {
            out.push_str("\nfailures\n");
            for f in &self.failures {
                out.push_str(&format!("  - {f}\n"));
            }
        }
        out.push_str(if self.passed() {
            "\nRESULT: PASS\n"
        } else {
            "\nRESULT: FAIL\n"
        });
        out
    }

    /// The samples as CSV, one row per sample.
    pub fn samples_csv(&self) -> String {
        let mut out = String::from("at_secs,rss_bytes,cpu_micros,cpu_percent\n");
        for s in &self.samples {
            out.push_str(&format!(
                "{},{},{},{}\n",
                s.at_secs,
                s.rss_bytes.map(|v| v.to_string()).unwrap_or_default(),
                s.cpu_micros.map(|v| v.to_string()).unwrap_or_default(),
                s.cpu_percent.map(|v| format!("{v:.1}")).unwrap_or_default(),
            ));
        }
        out
    }
}

/// A handle a caller can use to stop a soak before its deadline.
#[derive(Clone, Default)]
pub struct StopSignal(Arc<AtomicBool>);

impl StopSignal {
    /// A signal that has not been raised.
    pub fn new() -> StopSignal {
        StopSignal::default()
    }
    /// Ask the soak to stop at the end of its current iteration.
    pub fn stop(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
    /// Whether a stop has been asked for.
    pub fn stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
    /// The flag itself, for wiring into a signal handler.
    pub fn flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.0)
    }
}

/// Run a soak to completion.
pub fn run_soak(config: SoakConfig) -> Result<SoakReport, OpsError> {
    run_soak_until(config, &StopSignal::new())
}

/// Run a soak, stopping early if `stop` is raised.
pub fn run_soak_until(config: SoakConfig, stop: &StopSignal) -> Result<SoakReport, OpsError> {
    config.validate()?;
    let started = Instant::now();
    let deadline = started + config.duration;

    let mut cluster_config = ClusterConfig::rooted(config.nodes, config.root.clone());
    cluster_config.hardening = config.hardening;
    cluster_config.log_capacity = config.log_capacity;
    cluster_config.log_level = config.log_level;
    let mut cluster = Cluster::launch(cluster_config)?;
    if let Some(path) = config.log_file.as_ref() {
        match super::logs::LogCollector::new(config.log_capacity)
            .with_level(config.log_level)
            .with_file(path)
        {
            Ok(collector) => *cluster.logs_mut() = collector,
            Err(_) => cluster
                .logs_mut()
                .warn(None, "could not open the log file, keeping memory only"),
        }
    }
    cluster
        .logs_mut()
        .info(None, format!("soak starting: {}", config.summary()));
    cluster.logs_mut().info(
        None,
        format!("resource sampling: {}", super::resources::sampling_source()),
    );

    let mut failures: Vec<String> = Vec::new();
    let mut observations: Vec<String> = Vec::new();
    let mut csv_rows: Vec<String> = Vec::new();

    // Funding is a precondition for transaction generation, not a step in the
    // loop: it happens once, from the published faucet key.
    if config.transactions {
        match cluster.fund_from_faucet(0) {
            Ok(balance) if balance > 0 => {}
            Ok(_) => {
                observations
                    .push("the faucet wallet held nothing spendable; no transactions".into());
            }
            Err(e) => observations.push(format!("faucet import failed ({e}); no transactions")),
        }
    }

    let mut iterations = 0u64;
    let mut next_verify = Instant::now() + config.verify_every;
    let mut next_sample = Instant::now() + config.sample_every;
    let mut next_restart = config.restart_every.map(|d| Instant::now() + d);
    let mut restart_target = 0usize;
    let mut mine_target = 0usize;
    let mut pay_target = 1usize;
    let mut mining_stalls = 0u64;
    let mut funding_misses = 0u64;
    let mut stopped_early = false;
    // When the block ceiling stopped mining, if it did. A soak that runs on past
    // this point is the one that can tell memory tracking the chain apart from
    // memory leaking, because the chain stops growing and the process does not.
    let mut capped_at: Option<u64> = None;

    while Instant::now() < deadline {
        if stop.stopped() {
            stopped_early = true;
            cluster.logs_mut().info(None, "stop requested");
            break;
        }
        iterations += 1;

        // -- mine -------------------------------------------------------
        if config.mining {
            let mined_so_far = cluster.snapshot().blocks_mined;
            let over_cap = config.max_blocks > 0 && mined_so_far >= config.max_blocks;
            if over_cap {
                // Say so once, when it happens. A soak that quietly stops mining
                // looks identical to one that never started.
                if capped_at.is_none() {
                    capped_at = Some(cluster.metrics().uptime_secs());
                    cluster.logs_mut().info(
                        None,
                        format!("block ceiling {} reached, mining stops", config.max_blocks),
                    );
                }
            } else {
                mine_target = (mine_target + 1) % cluster.len();
                if cluster.is_running(mine_target) {
                    match cluster.mine_on(mine_target, 1) {
                        Ok(_) => {}
                        Err(OpsError::MiningStalled(_)) => mining_stalls += 1,
                        Err(e) => failures.push(format!("mining on node{mine_target}: {e}")),
                    }
                }
            }
        }

        // -- transact ----------------------------------------------------
        if config.transactions && cluster.is_running(0) {
            pay_target = 1 + (pay_target % cluster.len().saturating_sub(1).max(1));
            if pay_target < cluster.len() && cluster.is_running(pay_target) {
                match cluster.send_payment(0, pay_target, crate::STARDUST_PER_VLTR) {
                    Ok(_) => {}
                    // Running out of confirmed change is ordinary: the faucet's
                    // outputs are finite and change needs a confirmation.
                    Err(OpsError::Wallet(_)) => funding_misses += 1,
                    Err(e) => failures.push(format!("submitting a payment: {e}")),
                }
            }
        }

        // -- propagate ---------------------------------------------------
        if cluster.len() > 1 {
            if let Err(e) = cluster.sync_all() {
                failures.push(format!("synchronizing: {e}"));
            }
            if let Err(e) = cluster.relay_all() {
                failures.push(format!("relaying: {e}"));
            }
        }

        // -- verify ------------------------------------------------------
        if Instant::now() >= next_verify {
            next_verify = Instant::now() + config.verify_every;
            if let Err(e) = cluster.verify() {
                failures.push(format!("verification: {e}"));
            }
        }

        // -- restart -----------------------------------------------------
        if let (Some(due), Some(period)) = (next_restart, config.restart_every) {
            if Instant::now() >= due {
                next_restart = Some(Instant::now() + period);
                restart_target = (restart_target + 1) % cluster.len();
                if let Err(e) = cluster.restart(restart_target) {
                    failures.push(format!("restarting node{restart_target}: {e}"));
                }
            }
        }

        // -- sample ------------------------------------------------------
        if Instant::now() >= next_sample {
            next_sample = Instant::now() + config.sample_every;
            cluster.sample();
            if config.csv_file.is_some() {
                csv_rows.push(cluster.snapshot().to_csv_row());
            }
        }
    }

    // A final round so a block mined in the last iteration has somewhere to go.
    if cluster.len() > 1 {
        let converged = cluster.converge(60).unwrap_or(false);
        if !converged {
            failures.push(format!(
                "the fleet did not reconverge at the end: {:?}",
                cluster.heights()
            ));
        }
    }
    if let Err(e) = cluster.verify() {
        failures.push(format!("final verification: {e}"));
    }
    cluster.sample();
    if config.csv_file.is_some() {
        csv_rows.push(cluster.snapshot().to_csv_row());
    }

    if let Some(at) = capped_at {
        observations.push(format!(
            "mining stopped at the {}-block ceiling after {at}s; the chain was static for the remaining {}s, so memory over that stretch is a leak test rather than a growth curve",
            config.max_blocks,
            started.elapsed().as_secs().saturating_sub(at)
        ));
    }
    if mining_stalls > 0 {
        observations.push(format!(
            "{mining_stalls} mining round(s) found no nonce within the budget"
        ));
    }
    if funding_misses > 0 {
        observations.push(format!(
            "{funding_misses} payment(s) skipped for want of confirmed change"
        ));
    }
    if !super::resources::sampling_supported() {
        observations
            .push("memory and CPU are not measurable on this platform; reported as n a".into());
    }
    // What the restarts cost, in the shape Phase 123 made measurable.
    observations.push(cluster.metrics().shutdown_latency().to_line());

    let converged = cluster.converged();
    let final_heights = cluster.heights();
    let tips = cluster.tips();
    let final_tip = if converged {
        tips.first().cloned()
    } else {
        None
    };
    let metrics = cluster.snapshot();
    let samples = cluster.metrics().samples().to_vec();
    let logs = cluster.log_lines();
    let dropped = cluster.logs().dropped();
    if dropped > 0 {
        observations.push(format!("{dropped} log line(s) aged out of the bound"));
    }

    if let Some(path) = config.csv_file.as_ref() {
        let mut text = String::from(MetricsSnapshot::csv_header());
        text.push('\n');
        for row in &csv_rows {
            text.push_str(row);
            text.push('\n');
        }
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(dir);
            }
        }
        if std::fs::write(path, text).is_err() {
            observations.push("the metrics CSV could not be written".into());
        }
    }

    if let Err(e) = cluster.shutdown() {
        failures.push(format!("clean shutdown: {e}"));
    }

    Ok(SoakReport {
        config: config.summary(),
        nodes: config.nodes,
        ran_secs: started.elapsed().as_secs(),
        iterations,
        final_heights,
        final_tip,
        converged,
        stopped_early,
        metrics,
        samples,
        logs,
        failures,
        observations,
    })
}
