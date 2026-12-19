//! Failure injection (Phase 122).
//!
//! Six reusable faults, each a small scripted scenario that damages something on
//! purpose and then asks whether the system came back. They are reusable in the
//! literal sense: the same functions run from a test, from the `veltris-ops`
//! binary, and from a soak.
//!
//! # What "recovered" means
//!
//! Not "did not crash". Every fault ends by re-checking the same invariants the
//! soak uses — the chain replays from genesis, and the explorer index matches
//! the chain it claims to describe — plus whatever the specific fault put at
//! risk. A fault that leaves a node running but wrong is a failure.
//!
//! # What is *not* injected here
//!
//! Killing a real operating-system process, which needs a real process: that
//! lives in [`super::process`] and in the multi-process integration test. What
//! this module models is the *consequence* — a node that stops without writing
//! anything down — which is the part the recovery path has to handle.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::econ_node::config::{HardeningSettings, NodeConfig};
use crate::econ_node::{Node, testnet};

use super::cluster::{Cluster, ClusterConfig};
use super::{OpsError, unique_root};

/// A fault that can be injected.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fault {
    /// A node stops without a clean shutdown: nothing unsaved is saved.
    UnexpectedTermination,
    /// A peer disappears while a follower is only part-way through catching up.
    InterruptedSynchronization,
    /// A peer goes away for good while the rest of the fleet carries on.
    PeerDisconnect,
    /// A peer is dropped and restored, repeatedly.
    RepeatedReconnect,
    /// A configuration file that cannot describe a runnable node.
    ConfigurationError,
    /// A derived index that has been damaged on disk.
    CorruptedIndex,
}

impl Fault {
    /// A stable snake_case name, as the command line spells it.
    pub fn name(self) -> &'static str {
        match self {
            Fault::UnexpectedTermination => "unexpected-termination",
            Fault::InterruptedSynchronization => "interrupted-synchronization",
            Fault::PeerDisconnect => "peer-disconnect",
            Fault::RepeatedReconnect => "repeated-reconnect",
            Fault::ConfigurationError => "configuration-error",
            Fault::CorruptedIndex => "corrupted-index",
        }
    }

    /// Parse a name as spelled on the command line.
    pub fn parse(text: &str) -> Option<Fault> {
        Fault::all().into_iter().find(|f| f.name() == text)
    }

    /// Every fault, in the order [`run_all`] runs them.
    pub fn all() -> Vec<Fault> {
        vec![
            Fault::UnexpectedTermination,
            Fault::InterruptedSynchronization,
            Fault::PeerDisconnect,
            Fault::RepeatedReconnect,
            Fault::ConfigurationError,
            Fault::CorruptedIndex,
        ]
    }
}

/// What one injection found.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FaultOutcome {
    /// Which fault.
    pub fault: Fault,
    /// Whether the system came back correct.
    pub recovered: bool,
    /// The evidence, in one sentence.
    pub detail: String,
    /// How long the scenario took, in milliseconds.
    pub took_ms: u64,
}

impl FaultOutcome {
    /// One aligned line for a table.
    pub fn to_line(&self) -> String {
        format!(
            "  [{}] {:<28} {:>7}ms  {}",
            if self.recovered { "PASS" } else { "FAIL" },
            self.fault.name(),
            self.took_ms,
            self.detail
        )
    }
}

/// Run every fault under a fresh root directory.
pub fn run_all(root: Option<PathBuf>) -> Vec<FaultOutcome> {
    let root = root.unwrap_or_else(|| unique_root("faults"));
    Fault::all()
        .into_iter()
        .map(|f| inject(f, &root.join(f.name())))
        .collect()
}

/// Render a set of outcomes.
pub fn render(outcomes: &[FaultOutcome]) -> String {
    let mut out = String::from("failure injection\n\n");
    for o in outcomes {
        out.push_str(&o.to_line());
        out.push('\n');
    }
    let failed = outcomes.iter().filter(|o| !o.recovered).count();
    out.push_str(&format!(
        "\n{} of {} recovered\n",
        outcomes.len() - failed,
        outcomes.len()
    ));
    out
}

/// Inject one fault under `root`.
///
/// A scenario that cannot even be set up returns `recovered: false` with the
/// setup error as its detail — never a silent skip.
pub fn inject(fault: Fault, root: &Path) -> FaultOutcome {
    let started = Instant::now();
    let result = match fault {
        Fault::UnexpectedTermination => unexpected_termination(root),
        Fault::InterruptedSynchronization => interrupted_synchronization(root),
        Fault::PeerDisconnect => peer_disconnect(root),
        Fault::RepeatedReconnect => repeated_reconnect(root),
        Fault::ConfigurationError => configuration_error(root),
        Fault::CorruptedIndex => corrupted_index(root),
    };
    let took_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(detail) => FaultOutcome {
            fault,
            recovered: true,
            detail,
            took_ms,
        },
        Err(e) => FaultOutcome {
            fault,
            recovered: false,
            detail: format!("{e}"),
            took_ms,
        },
    }
}

// ---------------------------------------------------------------------------
// 1. Unexpected termination
// ---------------------------------------------------------------------------

/// Mine, then drop the node without shutting it down — no index save, no wallet
/// save, no orderly listener stop — and reopen the directory.
///
/// What must survive is the chain, because the chain is written as it is built.
/// The index is a cache: it may be stale or absent, and reopening must notice
/// and repair it rather than serve it.
fn unexpected_termination(root: &Path) -> Result<String, OpsError> {
    let mut cluster = Cluster::launch(ClusterConfig::rooted(1, root))?;
    cluster.mine_on(0, 3)?;
    let before = cluster.status(0)?;
    let commitment = cluster
        .node(0)
        .and_then(|n| n.explorer())
        .map(|e| e.commitment())
        .ok_or(OpsError::Invalid("the fixture has no index"))?;

    cluster.abandon(0)?;
    cluster.reopen(0)?;

    let after = cluster.status(0)?;
    if after.height != before.height || after.tip != before.tip {
        let detail = format!(
            "reopened at height {} tip {} (was {} / {})",
            after.height, after.tip, before.height, before.tip
        );
        let _ = cluster.shutdown();
        return Err(OpsError::VerificationFailed(detail));
    }
    let rebuilt = cluster
        .node(0)
        .and_then(|n| n.explorer())
        .map(|e| e.commitment());
    if rebuilt != Some(commitment) {
        let _ = cluster.shutdown();
        return Err(OpsError::VerificationFailed(
            "the index did not come back identical".into(),
        ));
    }
    cluster.verify()?;
    cluster.shutdown()?;
    Ok(format!(
        "chain and index came back identical at height {}",
        after.height
    ))
}

// ---------------------------------------------------------------------------
// 2. Interrupted synchronization
// ---------------------------------------------------------------------------

/// Let a follower get part of the way, then take its peer away.
///
/// The follower must be *consistent at the partial height* — a half-applied
/// branch would be a durability bug — and must finish the job when the peer
/// comes back.
fn interrupted_synchronization(root: &Path) -> Result<String, OpsError> {
    let mut cluster = Cluster::launch(ClusterConfig::rooted(2, root))?;
    cluster.mine_on(0, 3)?;
    if !cluster.converge(40)? {
        let _ = cluster.shutdown();
        return Err(OpsError::Timeout(
            "the follower never reached the first tip",
        ));
    }
    let partial = cluster.status(1)?.height;

    // More blocks the follower has not seen, and then the peer disappears.
    cluster.mine_on(0, 3)?;
    let full = cluster.status(0)?.height;
    cluster.stop(0)?;

    // Catching up with nobody to catch up from: no progress, no damage.
    for _ in 0..5 {
        cluster.sync_one(1)?;
    }
    let stuck = cluster.status(1)?.height;
    if stuck != partial {
        let detail = format!("the follower moved to {stuck} with no peer (was {partial})");
        let _ = cluster.shutdown();
        return Err(OpsError::VerificationFailed(detail));
    }
    cluster.verify()?;

    // The peer returns and the gap closes.
    cluster.reopen(0)?;
    let converged = cluster.converge(60)?;
    let finished = cluster.status(1)?.height;
    cluster.verify()?;
    cluster.shutdown()?;
    if !converged || finished != full {
        return Err(OpsError::VerificationFailed(format!(
            "the follower finished at {finished}, expected {full}"
        )));
    }
    Ok(format!(
        "held consistently at {partial} while the peer was gone, then finished at {full}"
    ))
}

// ---------------------------------------------------------------------------
// 3. Peer disconnect
// ---------------------------------------------------------------------------

/// Take one node away for good and require the survivor to keep working.
///
/// A dead peer is an ordinary condition, not an error: the survivor must still
/// mine, still serve status, and still be internally consistent.
fn peer_disconnect(root: &Path) -> Result<String, OpsError> {
    let mut cluster = Cluster::launch(ClusterConfig::rooted(2, root))?;
    cluster.mine_on(0, 2)?;
    cluster.converge(40)?;

    // Node 0 dies without warning and never comes back.
    cluster.abandon(0)?;

    // The survivor keeps its peer configured — it simply cannot be reached.
    let before = cluster.status(1)?.height;
    for _ in 0..3 {
        cluster.sync_one(1)?;
        cluster.relay_all()?;
    }
    cluster.mine_on(1, 2)?;
    let after = cluster.status(1)?;
    if after.height != before + 2 {
        let detail = format!(
            "the survivor reached {} , expected {}",
            after.height,
            before + 2
        );
        let _ = cluster.shutdown();
        return Err(OpsError::VerificationFailed(detail));
    }
    cluster.verify()?;
    cluster.shutdown()?;
    Ok(format!(
        "the survivor kept mining to height {} against a dead peer",
        after.height
    ))
}

// ---------------------------------------------------------------------------
// 4. Repeated reconnect
// ---------------------------------------------------------------------------

/// Drop and restore a peer list five times, mining in between, and require the
/// follower to close the gap every time.
///
/// The second thing this checks is that churn does not accumulate: reconnecting
/// repeatedly must not get the follower banned by the peer it keeps talking to.
fn repeated_reconnect(root: &Path) -> Result<String, OpsError> {
    let cycles = 5usize;
    let mut cluster = Cluster::launch(ClusterConfig::rooted(2, root))?;
    for cycle in 0..cycles {
        cluster.disconnect(1)?;
        cluster.mine_on(0, 1)?;
        cluster.reconnect(1)?;
        if !cluster.converge(40)? {
            let detail = format!("cycle {cycle} did not reconverge: {:?}", cluster.heights());
            let _ = cluster.shutdown();
            return Err(OpsError::VerificationFailed(detail));
        }
    }
    // The counters say *why* a peer was scored, which is the only useful thing
    // to report when churn earns a ban.
    let mut accepted = 0u64;
    let mut bans = 0u64;
    let mut timeouts = 0u64;
    let mut malformed = 0u64;
    let mut oversized = 0u64;
    let mut rate_limited = 0u64;
    if let Some(node) = cluster.node(0) {
        for h in node.hardening() {
            let c = h.counters().snapshot();
            accepted += c.accepted_connections;
            bans += c.bans_issued;
            timeouts += c.peer_timeouts;
            malformed += c.malformed_packets;
            oversized += c.oversized_packets;
            rate_limited += c.requests_rate_limited;
        }
    }
    cluster.verify()?;
    let height = cluster.status(1)?.height;
    cluster.shutdown()?;
    let scoring = format!(
        "{accepted} connection(s) accepted, {timeouts} timeout(s), {malformed} malformed, {oversized} oversized, {rate_limited} rate-limited"
    );
    if bans > 0 {
        return Err(OpsError::VerificationFailed(format!(
            "reconnect churn earned {bans} temporary ban(s): {scoring}"
        )));
    }
    Ok(format!(
        "{cycles} disconnect/reconnect cycles, caught up to {height} each time, no bans ({scoring})"
    ))
}

// ---------------------------------------------------------------------------
// 5. Configuration errors
// ---------------------------------------------------------------------------

/// Every way a configuration can be wrong must be refused **by name**, before
/// anything is opened or bound.
fn configuration_error(root: &Path) -> Result<String, OpsError> {
    std::fs::create_dir_all(root).map_err(|_| OpsError::Io("create the fixture root"))?;
    let base = NodeConfig::for_dir(root.join("node"));

    let mut cases: Vec<(&str, NodeConfig)> = Vec::new();
    let mut foreign = base.clone();
    foreign.network = "veltris-mainnet".into();
    cases.push(("a foreign network", foreign));

    let mut ports = base.clone();
    ports.services.p2p_port = 30000;
    ports.services.relay_port = 30000;
    cases.push(("colliding ports", ports));

    let mut caps = base.clone();
    caps.hardening.max_connections = 0;
    cases.push(("a zero connection cap", caps));

    let mut hashes = base.clone();
    hashes.mining.max_hashes_per_round = 0;
    cases.push(("a zero mining budget", hashes));

    let mut bind = base.clone();
    bind.services.bind_address = String::new();
    cases.push(("an empty bind address", bind));

    let mut refused = 0usize;
    for (label, cfg) in &cases {
        if cfg.validate().is_ok() {
            return Err(OpsError::VerificationFailed(format!(
                "{label} was accepted by validate"
            )));
        }
        if Node::open(cfg.clone()).is_ok() {
            return Err(OpsError::VerificationFailed(format!(
                "{label} still opened a node"
            )));
        }
        refused += 1;
    }

    // A file that is not TOML at all.
    let junk = root.join("junk.toml");
    let mut f = std::fs::File::create(&junk).map_err(|_| OpsError::Io("write the junk config"))?;
    f.write_all(b"this is not = [valid toml\x00\x01")
        .map_err(|_| OpsError::Io("write the junk config"))?;
    drop(f);
    if NodeConfig::load(&junk).is_ok() {
        return Err(OpsError::VerificationFailed(
            "a malformed file parsed as a configuration".into(),
        ));
    }
    refused += 1;

    // A missing file is an error, not an empty default.
    if NodeConfig::load(&root.join("absent.toml")).is_ok() {
        return Err(OpsError::VerificationFailed(
            "a missing file loaded as a configuration".into(),
        ));
    }
    refused += 1;

    // And the good one still works, so the checks are not simply refusing
    // everything.
    let mut good = base;
    good.services.p2p_port = 0;
    good.services.relay_port = 0;
    good.hardening = HardeningSettings::testing();
    good.validate().map_err(|e| {
        OpsError::VerificationFailed(format!("a valid configuration was refused: {e}"))
    })?;

    Ok(format!(
        "{refused} bad configuration(s) refused before anything opened, a valid one accepted"
    ))
}

// ---------------------------------------------------------------------------
// 6. Corrupted derived index
// ---------------------------------------------------------------------------

/// Damage the explorer index on disk and require the node to notice.
///
/// Three shapes, because they fail differently: garbage where a header belongs,
/// a truncated tail, and an empty file. In every case reopening must produce an
/// index identical to the one that was lost — it is derived data, and the chain
/// is the authority.
fn corrupted_index(root: &Path) -> Result<String, OpsError> {
    let mut cluster = Cluster::launch(ClusterConfig::rooted(1, root))?;
    cluster.mine_on(0, 4)?;
    let expected = cluster
        .node(0)
        .and_then(|n| n.explorer())
        .map(|e| e.commitment())
        .ok_or(OpsError::Invalid("the fixture has no index"))?;
    let height = cluster.status(0)?.height;
    let dir = cluster.dir(0).ok_or(OpsError::NoSuchNode(0))?.to_path_buf();
    let index = dir.join("explorer.vexi");

    let mut repaired = 0usize;
    for shape in ["garbage", "truncated", "empty"] {
        cluster.stop(0)?;
        if !index.exists() {
            let _ = cluster.shutdown();
            return Err(OpsError::VerificationFailed(
                "the index was not persisted on shutdown".into(),
            ));
        }
        match shape {
            "garbage" => {
                let mut bytes =
                    std::fs::read(&index).map_err(|_| OpsError::Io("read the index"))?;
                for (i, b) in bytes.iter_mut().enumerate().take(64) {
                    *b = (i as u8).wrapping_mul(31).wrapping_add(7);
                }
                std::fs::write(&index, bytes).map_err(|_| OpsError::Io("damage the index"))?;
            }
            "truncated" => {
                let bytes = std::fs::read(&index).map_err(|_| OpsError::Io("read the index"))?;
                let keep = bytes.len() / 3;
                std::fs::write(&index, &bytes[..keep])
                    .map_err(|_| OpsError::Io("truncate the index"))?;
            }
            _ => {
                std::fs::write(&index, b"").map_err(|_| OpsError::Io("empty the index"))?;
            }
        }

        cluster.reopen(0)?;
        let got = cluster
            .node(0)
            .and_then(|n| n.explorer())
            .map(|e| e.commitment());
        if got != Some(expected) {
            let _ = cluster.shutdown();
            return Err(OpsError::VerificationFailed(format!(
                "a {shape} index did not rebuild to the same commitment"
            )));
        }
        cluster.verify()?;
        repaired += 1;
    }

    // Deleting it outright is the fourth shape, and the easiest one to get wrong.
    cluster.stop(0)?;
    std::fs::remove_file(&index).map_err(|_| OpsError::Io("remove the index"))?;
    cluster.reopen(0)?;
    let got = cluster
        .node(0)
        .and_then(|n| n.explorer())
        .map(|e| e.commitment());
    cluster.verify()?;
    cluster.shutdown()?;
    if got != Some(expected) {
        return Err(OpsError::VerificationFailed(
            "a missing index did not rebuild to the same commitment".into(),
        ));
    }
    repaired += 1;

    Ok(format!(
        "{repaired} damaged index shapes rebuilt identically at height {height}"
    ))
}

/// The network these scenarios run on, for a report header.
pub fn network() -> &'static str {
    testnet::NETWORK_ID
}
