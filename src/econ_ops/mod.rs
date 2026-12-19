//! Operational validation tooling for the private economic testnet (Phase 122).
//!
//! **Infrastructure only.** Nothing in this module is consensus, protocol,
//! wallet, or validation logic — it starts nodes that already exist, calls
//! methods that already exist, and reports what it saw. If a number here
//! disagrees with the chain, the chain is right and this module has a bug.
//!
//! ```text
//!                    ┌──────────────┐
//!                    │   cluster    │  N nodes, own directories, own ports
//!                    └──────┬───────┘
//!           ┌───────────────┼───────────────┬───────────────┐
//!           ▼               ▼               ▼               ▼
//!      ┌────────┐     ┌──────────┐    ┌──────────┐    ┌──────────┐
//!      │ checks │     │   soak   │    │  bench   │    │  faults  │
//!      └────────┘     └────┬─────┘    └──────────┘    └──────────┘
//!                          │
//!              ┌───────────┴───────────┐
//!              ▼                       ▼
//!        ┌──────────┐            ┌──────────┐
//!        │ metrics  │            │   logs   │
//!        └────┬─────┘            └──────────┘
//!             ▼
//!       ┌───────────┐
//!       │ resources │  memory + CPU, or an honest "unavailable"
//!       └───────────┘
//!
//!        process ── the same fleet as real child processes
//! ```
//!
//! # Honesty rules
//!
//! These are the rules the whole module is built to keep, because a validation
//! harness that flatters itself is worse than none:
//!
//! 1. **A measurement that could not be taken is `None`, not zero.** Memory and
//!    CPU print `n a` on a platform where they cannot be read.
//! 2. **A check that could not run is a failure, not a skip.**
//! 3. **What was actually executed** is recorded in
//!    `docs/testnet/Operational-Validation.md`, separately from what the
//!    framework merely *supports*. A framework that can run for 24 hours has not
//!    run for 24 hours.
//! 4. **Nothing asserts a performance threshold.** Benchmarks record; they do not
//!    judge.
//!
//! # Naming
//!
//! `econ_ops`, following `econ_node`, `econ_pool`, `econ_rpc`, and the rest: the
//! legacy stack has its own `soak`, `bench`, and `net_sim` tooling for the
//! incompatible legacy chain, and this phase does not touch any of it.

pub mod bench;
pub mod checks;
pub mod cluster;
pub mod faults;
pub mod logs;
pub mod metrics;
pub mod multihost;
pub mod process;
pub mod resources;
pub mod scaling;
pub mod soak;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

pub use bench::{BenchConfig, BenchReport, Measurement};
pub use checks::{Check, ClusterValidation, validate_cluster};
pub use cluster::{Cluster, ClusterConfig};
pub use faults::{Fault, FaultOutcome};
pub use logs::{Level, LogCollector, LogLine};
pub use metrics::{MetricsSnapshot, OpsMetrics, ShutdownLatency};
pub use multihost::{
    AddrClass, Control, ControlCommands, Deadlines, EstablishedCheck, Fleet, Host, HostReading,
    HostState, Inventory, JoinConfigReadback, JoinEvidence, JoinSample, JoinSpec, ObservedJoiner,
    Outcome, ReceiverEvidence, RelayEvidence, Role, Run, Scenario, ScenarioRecord,
};
pub use process::{FleetOptions, FleetTopology, ProcessCluster, WorkerOptions, WorkerSummary};
pub use resources::{ResourceMeter, ResourceSample};
pub use scaling::run_all as run_scaling;
pub use soak::{SoakConfig, SoakReport, StopSignal, run_soak};

/// Why an operation in this module could not complete.
///
/// A *failed check* is not one of these: a check that does not hold is a result
/// the caller reports. These are the cases where the harness itself could not
/// carry on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum OpsError {
    /// A configuration cannot describe a run.
    Invalid(&'static str),
    /// A filesystem operation failed. Never carries a path.
    Io(&'static str),
    /// The node layer refused. Carries the node's own error, rendered.
    Node(String),
    /// A node configuration was refused.
    Config(String),
    /// The chain could not be opened or driven.
    Chain(String),
    /// The wallet refused.
    Wallet(String),
    /// The explorer index refused.
    Explorer(String),
    /// A hardening context refused its limits.
    Hardening(&'static str),
    /// A benchmark fixture could not be built.
    Bench(String),
    /// There is no node with that index.
    NoSuchNode(usize),
    /// That node is not running.
    NotRunning(usize),
    /// A mining round found no nonce within its budget.
    MiningStalled(usize),
    /// Something did not happen in time.
    Timeout(&'static str),
    /// A verification pass did not hold. Carries what failed.
    VerificationFailed(String),
    /// The multi-host harness could not read, start, or stop something.
    ///
    /// Carries a rendered message, unlike [`OpsError::Io`], because these all
    /// name a host or a path and the name is the useful half: "could not start
    /// seed-2" is actionable and "could not start a node" is not.
    Fleet(String),
    /// A lock was poisoned by a panic elsewhere.
    Poisoned,
}

impl OpsError {
    /// Wrap a node error.
    pub fn node(e: crate::econ_node::NodeError) -> OpsError {
        OpsError::Node(format!("{e:?}"))
    }
    /// Wrap a configuration error.
    pub fn config(e: crate::econ_node::ConfigError) -> OpsError {
        OpsError::Config(format!("{e:?}"))
    }
}

impl core::fmt::Display for OpsError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            OpsError::Invalid(m) => write!(f, "invalid configuration: {m}"),
            OpsError::Io(m) => write!(f, "could not {m}"),
            OpsError::Node(m) => write!(f, "node: {m}"),
            OpsError::Config(m) => write!(f, "configuration: {m}"),
            OpsError::Chain(m) => write!(f, "chain: {m}"),
            OpsError::Wallet(m) => write!(f, "wallet: {m}"),
            OpsError::Explorer(m) => write!(f, "index: {m}"),
            OpsError::Hardening(m) => write!(f, "hardening: {m}"),
            OpsError::Bench(m) => write!(f, "benchmark: {m}"),
            OpsError::NoSuchNode(i) => write!(f, "there is no node {i}"),
            OpsError::NotRunning(i) => write!(f, "node {i} is not running"),
            OpsError::MiningStalled(i) => write!(f, "node {i} found no nonce in its budget"),
            OpsError::Timeout(m) => write!(f, "timed out: {m}"),
            OpsError::VerificationFailed(m) => write!(f, "verification failed: {m}"),
            OpsError::Fleet(m) => write!(f, "fleet: {m}"),
            OpsError::Poisoned => write!(f, "a lock was poisoned"),
        }
    }
}

impl std::error::Error for OpsError {}

/// A temporary directory no other run can collide with.
///
/// The nanosecond component matters: Windows recycles process ids, and these
/// directories outlive the run that made them.
pub fn unique_root(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "vltr_ops_{tag}_{}_{}_{}",
        std::process::id(),
        nanos,
        N.fetch_add(1, Ordering::Relaxed)
    ))
}

#[cfg(test)]
mod tests;
