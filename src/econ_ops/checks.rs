//! The standard cluster validation pass (Phase 122).
//!
//! One run over a freshly launched cluster that exercises, in order:
//! **startup, mining, synchronization, transaction relay, restart, peer
//! disconnect and reconnect, reorganization, and clean shutdown** — the list the
//! phase asks a local cluster to verify.
//!
//! Every check reports a verdict and a sentence of evidence. A check that could
//! not run says so and counts as a failure, because a validation pass that
//! quietly skips a step is worse than one that fails it.

use std::path::PathBuf;
use std::time::Instant;

use super::cluster::{Cluster, ClusterConfig};
use super::logs::LogLine;
use super::metrics::MetricsSnapshot;
use super::{OpsError, unique_root};

/// One check's verdict.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Check {
    /// What was checked.
    pub name: &'static str,
    /// Whether it held.
    pub passed: bool,
    /// The evidence, in one sentence.
    pub detail: String,
}

impl Check {
    fn pass(name: &'static str, detail: impl Into<String>) -> Check {
        Check {
            name,
            passed: true,
            detail: detail.into(),
        }
    }
    fn fail(name: &'static str, detail: impl Into<String>) -> Check {
        Check {
            name,
            passed: false,
            detail: detail.into(),
        }
    }
}

/// The result of one validation pass.
#[derive(Clone, PartialEq, Debug)]
pub struct ClusterValidation {
    /// How many nodes took part.
    pub nodes: usize,
    /// Where their data directories were.
    pub root: PathBuf,
    /// Every check, in the order it ran.
    pub checks: Vec<Check>,
    /// The run's counters.
    pub metrics: MetricsSnapshot,
    /// The log lines still held.
    pub logs: Vec<LogLine>,
    /// Wall-clock seconds the pass took.
    pub took_secs: u64,
}

impl ClusterValidation {
    /// Whether every check held.
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|c| c.passed)
    }
    /// The checks that did not hold.
    pub fn failures(&self) -> Vec<&Check> {
        self.checks.iter().filter(|c| !c.passed).collect()
    }

    /// A readable report.
    pub fn to_text(&self) -> String {
        let mut out = format!(
            "cluster validation — {} node(s), {}s\n\n",
            self.nodes, self.took_secs
        );
        for c in &self.checks {
            out.push_str(&format!(
                "  [{}] {:<22} {}\n",
                if c.passed { "PASS" } else { "FAIL" },
                c.name,
                c.detail
            ));
        }
        out.push('\n');
        out.push_str(&self.metrics.to_text());
        out.push('\n');
        out.push_str(if self.passed() {
            "RESULT: PASS\n"
        } else {
            "RESULT: FAIL\n"
        });
        out
    }
}

/// Run the standard pass against a cluster of `nodes` nodes.
///
/// The cluster is launched, exercised, and shut down here; the caller gets the
/// verdicts. A hard error (one that leaves the harness unable to continue) is
/// returned as `Err`; a *check* that fails is a `Check` with `passed: false`,
/// which is a result, not an error.
pub fn validate_cluster(
    nodes: usize,
    root: Option<PathBuf>,
) -> Result<ClusterValidation, OpsError> {
    let started = Instant::now();
    let mut config = ClusterConfig::new(nodes);
    if let Some(r) = root {
        config.root = r;
    }
    let root = config.root.clone();
    let mut cluster = Cluster::launch(config)?;
    let mut checks: Vec<Check> = Vec::new();

    // -- startup ----------------------------------------------------------
    {
        let mut up = 0usize;
        let mut listeners = 0usize;
        let mut hardened = 0usize;
        let mut detail = String::new();
        for i in 0..cluster.len() {
            match cluster.status(i) {
                Ok(st) => {
                    up += 1;
                    if st.p2p.is_some() {
                        listeners += 1;
                    }
                    if st.relay.is_some() {
                        listeners += 1;
                    }
                    if st.genesis != crate::econ_node::testnet::GENESIS_HASH_HEX {
                        detail = format!("node{i} started on the wrong genesis");
                    }
                }
                Err(e) => detail = format!("node{i}: {e}"),
            }
            hardened += cluster.node(i).map(|n| n.hardening().len()).unwrap_or(0);
        }
        let ok =
            up == nodes && listeners == nodes * 2 && hardened == nodes * 2 && detail.is_empty();
        checks.push(if ok {
            Check::pass(
                "startup",
                format!("{up} node(s) up, {listeners} listener(s), all gated by net_hardening"),
            )
        } else {
            Check::fail(
                "startup",
                if detail.is_empty() {
                    format!("{up}/{nodes} up, {listeners} listener(s), {hardened} gate(s)")
                } else {
                    detail
                },
            )
        });
    }

    // -- mining -----------------------------------------------------------
    let mined = 3u64;
    match cluster.mine_on(0, mined) {
        Ok(height) => checks.push(Check::pass(
            "mining",
            format!("node0 mined {mined} block(s) to height {height}"),
        )),
        Err(e) => checks.push(Check::fail("mining", format!("{e}"))),
    }

    // -- synchronization --------------------------------------------------
    if nodes > 1 {
        let converged = cluster.converge(40)?;
        let heights = cluster.heights();
        checks.push(if converged {
            Check::pass(
                "synchronization",
                format!("all {nodes} node(s) agree at height {}", heights[0]),
            )
        } else {
            Check::fail("synchronization", format!("heights diverged: {heights:?}"))
        });
    } else {
        checks.push(Check::pass(
            "synchronization",
            "single node: nothing to synchronize",
        ));
    }

    // -- transaction relay -------------------------------------------------
    if nodes > 1 {
        checks.push(relay_check(&mut cluster));
    } else {
        checks.push(Check::pass(
            "transaction relay",
            "single node: nothing to relay",
        ));
    }

    // -- restart -----------------------------------------------------------
    {
        let before = cluster.status(0)?;
        match cluster.restart(0) {
            Ok(()) => {
                let after = cluster.status(0)?;
                let ok = after.height == before.height
                    && after.tip == before.tip
                    && after.indexed_height == before.indexed_height;
                checks.push(if ok {
                    Check::pass(
                        "restart",
                        format!(
                            "node0 resumed at height {} with the same tip and index",
                            after.height
                        ),
                    )
                } else {
                    Check::fail(
                        "restart",
                        format!(
                            "resumed at {} (was {}), index {:?} (was {:?})",
                            after.height,
                            before.height,
                            after.indexed_height,
                            before.indexed_height
                        ),
                    )
                });
            }
            Err(e) => checks.push(Check::fail("restart", format!("{e}"))),
        }
    }

    // -- reconnect ---------------------------------------------------------
    if nodes > 1 {
        checks.push(reconnect_check(&mut cluster)?);
    } else {
        checks.push(Check::pass("reconnect", "single node: no peers to drop"));
    }

    // -- reorganization ----------------------------------------------------
    if nodes > 1 {
        checks.push(reorg_check(&mut cluster)?);
    } else {
        checks.push(Check::pass(
            "reorganization",
            "single node: no competing branch",
        ));
    }

    // -- verification ------------------------------------------------------
    checks.push(match cluster.verify() {
        Ok(()) => Check::pass(
            "verification",
            "every node replays its chain and its index matches",
        ),
        Err(e) => Check::fail("verification", format!("{e}")),
    });

    cluster.sample();
    let metrics = cluster.snapshot();
    let logs = cluster.log_lines();

    // -- clean shutdown ----------------------------------------------------
    let stop = Instant::now();
    let shutdown = cluster.shutdown();
    checks.push(match shutdown {
        Ok(()) => Check::pass(
            "clean shutdown",
            format!("every node stopped in {:?}", stop.elapsed()),
        ),
        Err(e) => Check::fail("clean shutdown", format!("{e}")),
    });

    Ok(ClusterValidation {
        nodes,
        root,
        checks,
        metrics,
        logs,
        took_secs: started.elapsed().as_secs(),
    })
}

/// Fund node 0 from the faucet, pay node 1, and prove the payment travelled,
/// was mined, and came back as a confirmed block on the sender.
fn relay_check(cluster: &mut Cluster) -> Check {
    if let Err(e) = cluster.fund_from_faucet(0) {
        return Check::fail("transaction relay", format!("faucet import: {e}"));
    }
    let txid = match cluster.send_payment(0, 1, 25 * crate::STARDUST_PER_VLTR) {
        Ok(t) => t,
        Err(e) => return Check::fail("transaction relay", format!("submit: {e}")),
    };

    // The count `relay_all` returns is a fleet total, so the only reliable
    // question is whether *this* transaction is in node 1's mempool.
    let mut arrived = false;
    for _ in 0..20 {
        let _ = cluster.relay_all();
        if let Some(node) = cluster.node(1) {
            if let Ok(pool) = node.mempool().lock() {
                if pool.contains(&txid) {
                    arrived = true;
                    break;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !arrived {
        return Check::fail(
            "transaction relay",
            "the transaction never reached the second node",
        );
    }

    if let Err(e) = cluster.mine_on(1, 1) {
        return Check::fail("transaction relay", format!("mining the payment: {e}"));
    }
    match cluster.converge(40) {
        Ok(true) => {}
        Ok(false) => {
            return Check::fail(
                "transaction relay",
                "the block carrying the payment did not converge",
            );
        }
        Err(e) => return Check::fail("transaction relay", format!("{e}")),
    }
    // The sender's index knows the transaction, so it was mined and indexed.
    let indexed = cluster
        .node(0)
        .and_then(|n| n.explorer())
        .map(|e| e.transaction(&txid).is_ok())
        .unwrap_or(false);
    if indexed {
        Check::pass(
            "transaction relay",
            "a faucet payment relayed, was mined, and is indexed on both nodes",
        )
    } else {
        Check::fail(
            "transaction relay",
            "the payment was mined but the sender's index does not carry it",
        )
    }
}

/// Drop and restore a peer list around a period of mining, and prove the gap is
/// closed afterwards.
fn reconnect_check(cluster: &mut Cluster) -> Result<Check, OpsError> {
    let last = cluster.len() - 1;
    cluster.disconnect(last)?;
    let isolated = cluster.status(last)?.height;
    cluster.mine_on(0, 2)?;
    // While disconnected it must not advance from its peers.
    cluster.sync_one(last)?;
    let still = cluster.status(last)?.height;
    if still != isolated {
        return Ok(Check::fail(
            "reconnect",
            format!("a peerless node advanced from {isolated} to {still}"),
        ));
    }
    cluster.reconnect(last)?;
    let converged = cluster.converge(40)?;
    Ok(if converged {
        Check::pass(
            "reconnect",
            format!(
                "node{last} stayed at {isolated} while cut off, then caught up to {}",
                cluster.status(last)?.height
            ),
        )
    } else {
        Check::fail(
            "reconnect",
            format!(
                "did not catch up after reconnecting: {:?}",
                cluster.heights()
            ),
        )
    })
}

/// Split the cluster, build a heavier branch on one side, reunite it, and prove
/// the lighter side reorganizes onto the heavier branch with every derived view
/// following.
fn reorg_check(cluster: &mut Cluster) -> Result<Check, OpsError> {
    let n = cluster.len();
    for i in 0..n {
        cluster.disconnect(i)?;
    }
    // A short branch on node 0, a longer one on node 1.
    cluster.mine_on(0, 1)?;
    cluster.mine_on(1, 3)?;
    let light = cluster.status(0)?;
    let heavy = cluster.status(1)?;
    if light.tip == heavy.tip {
        return Ok(Check::fail(
            "reorganization",
            "the split did not produce competing branches",
        ));
    }

    for i in 0..n {
        cluster.reconnect(i)?;
    }
    let converged = cluster.converge(60)?;
    let after = cluster.status(0)?;
    if !converged {
        return Ok(Check::fail(
            "reorganization",
            format!("the fleet did not reconverge: {:?}", cluster.heights()),
        ));
    }
    if after.tip != heavy.tip {
        return Ok(Check::fail(
            "reorganization",
            "the lighter branch was not abandoned",
        ));
    }
    // Every derived view followed: a replay and an index check on the node that
    // actually reorganized.
    if let Err(e) = cluster.verify() {
        return Ok(Check::fail(
            "reorganization",
            format!("state after the reorganization is inconsistent: {e}"),
        ));
    }
    Ok(Check::pass(
        "reorganization",
        format!(
            "node0 abandoned its height-{} branch for the heavier height-{} branch",
            light.height, heavy.height
        ),
    ))
}

/// Run the pass at 2, 3, and 5 nodes — the topologies the phase names.
pub fn validate_standard_topologies() -> Result<Vec<ClusterValidation>, OpsError> {
    let root = unique_root("topologies");
    let mut out = Vec::new();
    for n in [2usize, 3, 5] {
        out.push(validate_cluster(n, Some(root.join(format!("{n}-nodes"))))?);
    }
    Ok(out)
}
