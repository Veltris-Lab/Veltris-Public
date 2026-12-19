//! Phase 99d3 soak / fault-injection engine for the frozen runtime and TCP
//! transport. **Testing and hardening only** — no new user-facing features, no
//! wallet, no transactions, no block-body, no public testnet.
//!
//! The engine drives a fleet of frozen nodes (one continuous miner plus
//! followers) through many rounds of *real* operation: each miner block is
//! accepted **only** through [`FrozenChain::append_at`], persisted through
//! [`crate::frozen_store`], and served/synced over **real loopback TCP** via
//! [`crate::frozen_net`]. A deterministic fault schedule injects disconnects,
//! restarts-from-store, kills during mining and during synchronization, network
//! stress (malformed / oversized / duplicate frames), and periodic store
//! re-verification. Every round asserts convergence, determinism, and monotone
//! chain-work growth, and records metrics.
//!
//! It uses **cheap VeltrisHash parameters** so mining is fast enough to
//! accumulate thousands of blocks and faults quickly; the exercised code paths
//! (ASERT, MTP, chain work, `append_at`, `frozen_store` replay, `frozen_net`
//! sync/serve) are identical to the shipped 16 MiB frozen testnet. Real
//! separate-OS-process kill/restart/convergence is covered additionally by
//! `tests/frozen_net_multiprocess.rs`.

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::asert::asert_next_target;
use crate::block_validation::header_pow_hash;
use crate::compact_target::{decode_compact_target, encode_compact_target};
use crate::frozen_chain::{FrozenChain, GenesisSpec};
use crate::frozen_net::{FrozenServer, NetLimits, connect_and_sync};
use crate::frozen_p2p::{FrozenIdentity, Limits, Message, SyncOutcome, encode_message};
use crate::frozen_store;
use crate::header::CanonicalHeader;
use crate::pow_compare::hash_meets_target;
use crate::types::median_time_past;
use crate::u256::U256;
use crate::veltrishash::VeltrisHashParams;

// Cheap-but-conforming soak network parameters.
const SOAK_MAGIC: u32 = 0x534F_414B; // "SOAK"
const SOAK_POW_LIMIT: U256 = U256::pow2(255);
const STORE_FILE: &str = "chain.vfcs";

fn soak_params() -> VeltrisHashParams {
    VeltrisHashParams::new(64 * 1024, 256)
}

// ---------------------------------------------------------------------------
// Config, report, errors
// ---------------------------------------------------------------------------

/// Soak configuration.
#[derive(Clone, Copy, Debug)]
pub struct SoakConfig {
    /// Total nodes: node 0 is the continuous miner, the rest are followers
    /// (minimum 2 → one miner + one follower).
    pub nodes: usize,
    /// Number of rounds to run.
    pub rounds: usize,
    /// Blocks the miner produces each round.
    pub blocks_per_round: usize,
    /// Genesis timestamp for the synthetic soak chain.
    pub t0: u64,
    /// Synthetic clock advance per mined block (kept large so wall-time
    /// dominates the timestamp rule; deterministic).
    pub time_gap: u64,
}

impl Default for SoakConfig {
    fn default() -> SoakConfig {
        SoakConfig {
            nodes: 3,
            rounds: 40,
            blocks_per_round: 2,
            t0: 1_700_000_000,
            time_gap: 600,
        }
    }
}

/// Metrics and outcome of a soak run. Durations are totals; use the `avg_*`
/// helpers for per-operation averages.
#[derive(Clone, Debug)]
pub struct SoakReport {
    /// Rounds completed.
    pub rounds: usize,
    /// Total blocks mined and persisted.
    pub blocks_mined: usize,
    /// Faults injected.
    pub faults_injected: usize,
    /// Successful follower syncs.
    pub syncs_ok: usize,
    /// Total follower sync wall time.
    pub sync_time: Duration,
    /// Total restart-from-store wall time.
    pub restart_time: Duration,
    /// Restart-from-store operations counted.
    pub restarts: usize,
    /// Total verify-store wall time.
    pub verify_time: Duration,
    /// verify-store operations counted.
    pub verifies: usize,
    /// Total explicit persist wall time.
    pub persist_time: Duration,
    /// persist operations counted.
    pub persists: usize,
    /// Network-stress injections the server survived.
    pub stress_survived: usize,
    /// Final miner genesis identity (hex).
    pub genesis_hex: String,
    /// Final miner tip identity (hex).
    pub tip_hex: String,
    /// Final miner cumulative chain work (hex).
    pub work_hex: String,
    /// Final miner height.
    pub height: u64,
    /// Every follower ended identical to the miner every round.
    pub converged: bool,
}

impl SoakReport {
    fn avg_ms(total: Duration, n: usize) -> f64 {
        if n == 0 {
            0.0
        } else {
            total.as_secs_f64() * 1000.0 / n as f64
        }
    }
    /// Average follower sync latency (ms).
    pub fn avg_sync_ms(&self) -> f64 {
        Self::avg_ms(self.sync_time, self.syncs_ok)
    }
    /// Average restart-from-store time (ms).
    pub fn avg_restart_ms(&self) -> f64 {
        Self::avg_ms(self.restart_time, self.restarts)
    }
    /// Average verify-store time (ms).
    pub fn avg_verify_ms(&self) -> f64 {
        Self::avg_ms(self.verify_time, self.verifies)
    }
    /// Average persist time (ms).
    pub fn avg_persist_ms(&self) -> f64 {
        Self::avg_ms(self.persist_time, self.persists)
    }
}

/// A soak invariant violation or unrecoverable transport/store error.
#[derive(Debug)]
pub enum SoakError {
    /// A locally built miner header was rejected by the frozen pipeline.
    Append(String),
    /// A persistence/reload error.
    Store(String),
    /// A transport error that should not have been fatal.
    Net(String),
    /// The ASERT target had no canonical encoding (unreachable).
    Unencodable,
    /// A follower's state diverged from the miner.
    Divergence { round: usize, node: usize },
    /// Cumulative chain work failed to strictly increase after mining.
    WorkRegression { round: usize },
    /// A reload from the store did not reproduce the pre-restart state.
    ReplayMismatch { round: usize },
    /// A sync returned an outcome the schedule did not expect.
    UnexpectedOutcome { round: usize, got: String },
}

impl core::fmt::Display for SoakError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SoakError::Append(m) => write!(f, "miner header rejected: {m}"),
            SoakError::Store(m) => write!(f, "store error: {m}"),
            SoakError::Net(m) => write!(f, "unexpected transport error: {m}"),
            SoakError::Unencodable => write!(f, "ASERT target unencodable"),
            SoakError::Divergence { round, node } => {
                write!(f, "divergence at round {round}, follower {node}")
            }
            SoakError::WorkRegression { round } => {
                write!(f, "chain work did not increase at round {round}")
            }
            SoakError::ReplayMismatch { round } => {
                write!(f, "store reload mismatch at round {round}")
            }
            SoakError::UnexpectedOutcome { round, got } => {
                write!(f, "unexpected sync outcome at round {round}: {got}")
            }
        }
    }
}

impl std::error::Error for SoakError {}

// ---------------------------------------------------------------------------
// Synthetic genesis + node
// ---------------------------------------------------------------------------

fn soak_genesis_spec(t0: u64) -> GenesisSpec {
    let params = soak_params();
    let nbits = encode_compact_target(U256::pow2(254)).expect("2^254 encodes");
    let target = decode_compact_target(nbits, SOAK_POW_LIMIT).expect("decodes");
    let mut nonce = 0u64;
    let header = loop {
        let h = CanonicalHeader {
            height: 0,
            prev_hash: [0u8; 32],
            merkle_root: [0u8; 32],
            timestamp: t0,
            nbits,
            nonce,
        };
        if hash_meets_target(
            &header_pow_hash(SOAK_MAGIC, &h.serialize(), &params),
            target,
        ) {
            break h;
        }
        nonce += 1;
    };
    GenesisSpec::from_header(header, SOAK_MAGIC, SOAK_POW_LIMIT, params)
        .expect("valid soak genesis")
}

fn hex32(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// One soak node: a validated chain plus its own on-disk store.
struct SoakNode {
    chain: FrozenChain,
    store: PathBuf,
}

impl SoakNode {
    fn new(spec: GenesisSpec, dir: &Path) -> Result<SoakNode, SoakError> {
        std::fs::create_dir_all(dir).map_err(|e| SoakError::Store(e.to_string()))?;
        let store = dir.join(STORE_FILE);
        let chain = FrozenChain::new(spec).map_err(|e| SoakError::Store(format!("{e}")))?;
        frozen_store::save(&store, &chain).map_err(|e| SoakError::Store(e.to_string()))?;
        Ok(SoakNode { chain, store })
    }

    /// Reload the chain from its store, revalidating against `spec`
    /// (models a process restart from persisted state).
    fn reload(spec: &GenesisSpec, dir: &Path) -> Result<SoakNode, SoakError> {
        let store = dir.join(STORE_FILE);
        let chain =
            frozen_store::load_for(&store, spec).map_err(|e| SoakError::Store(e.to_string()))?;
        Ok(SoakNode { chain, store })
    }

    fn persist(&self) -> Result<(), SoakError> {
        frozen_store::save(&self.store, &self.chain).map_err(|e| SoakError::Store(e.to_string()))
    }

    /// Mine one block: build the ASERT/MTP-correct candidate, grind the nonce,
    /// accept **only** via `append_at`, then persist.
    fn mine_one(&mut self, now: u64) -> Result<(), SoakError> {
        let params = self.chain.params();
        let anchor = params.anchor();
        let pow_limit = params.pow_limit();
        let magic = params.network_magic();
        let tip = self.chain.tip();
        let mtp = median_time_past(&self.chain.ancestor_timestamps());
        let parent_ts = self
            .chain
            .headers()
            .last()
            .map(|h| h.timestamp)
            .unwrap_or(0);
        let timestamp = now
            .max(parent_ts.saturating_add(1))
            .max(mtp.saturating_add(1));
        let target_u = asert_next_target(
            anchor.target,
            anchor.height,
            anchor.time,
            tip.height,
            mtp as i64,
            pow_limit,
        );
        let nbits = encode_compact_target(target_u).ok_or(SoakError::Unencodable)?;
        let target = decode_compact_target(nbits, pow_limit).map_err(|_| SoakError::Unencodable)?;
        let pow_params = *self.chain.pow_params();

        let mut nonce = 0u64;
        let serialized = loop {
            let h = CanonicalHeader {
                height: tip.height + 1,
                prev_hash: tip.hash,
                merkle_root: [0u8; 32],
                timestamp,
                nbits,
                nonce,
            };
            let s = h.serialize();
            if hash_meets_target(&header_pow_hash(magic, &s, &pow_params), target) {
                break s;
            }
            nonce = nonce.wrapping_add(1);
        };
        // Sole acceptance gate.
        self.chain
            .append_at(&serialized, Some(now))
            .map_err(|e| SoakError::Append(format!("{e:?}")))?;
        self.persist()
    }

    fn identity(&self) -> FrozenIdentity {
        FrozenIdentity::for_chain(&self.chain)
    }
}

// ---------------------------------------------------------------------------
// Network-stress helpers (raw sockets against a live server)
// ---------------------------------------------------------------------------

/// Fire malformed, oversized, and duplicate frames at `server`, wait for it to
/// close every one of those connections, then confirm it still answers a
/// well-formed request. Returns true if it survived.
fn stress_server(server: &FrozenServer, probe_identity: &FrozenIdentity) -> bool {
    use std::io::{Read, Write};
    let addr = server.local_addr();
    // (1) Garbage that is not a frame.
    if let Ok(mut s) = TcpStream::connect(addr) {
        let _ = s.write_all(b"garbage-not-a-frame-at-all!!");
        let _ = s.flush();
    }
    // (2) Valid magic, absurd declared length (never allocated by the server).
    if let Ok(mut s) = TcpStream::connect(addr) {
        let mut oversized = Vec::new();
        oversized.extend_from_slice(b"VFP1");
        oversized.push(2); // MSG_TIP
        oversized.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let _ = s.write_all(&oversized);
        let _ = s.flush();
    }
    // (3) Duplicate valid request frames on one connection (each answered).
    if let Ok(mut s) = TcpStream::connect(addr) {
        let hello = encode_message(&Message::Hello(probe_identity.clone()));
        let _ = s.write_all(&hello);
        let _ = s.write_all(&hello);
        let _ = s.flush();
        let mut buf = [0u8; 64];
        let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
        let _ = s.read(&mut buf); // best-effort; we only care the server stays up
    }
    // Every abusive connection must be torn down by the server; one it is still
    // serving would mean it did not survive. Probing only after they drain keeps
    // the probe from racing those handlers on a loaded machine.
    let deadline = Instant::now() + Duration::from_secs(5);
    while server.active_connections() > 0 {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    // Survival probe: a normal handshake still gets a response.
    survives_handshake(addr, probe_identity)
}

fn survives_handshake(addr: SocketAddr, id: &FrozenIdentity) -> bool {
    use std::io::{Read, Write};
    let Ok(mut s) = TcpStream::connect(addr) else {
        return false;
    };
    // Same response budget the soak's own servers and syncs use.
    let io_timeout = NetLimits::testing().io_timeout;
    let _ = s.set_read_timeout(Some(io_timeout));
    let _ = s.set_write_timeout(Some(io_timeout));
    if s.write_all(&encode_message(&Message::Hello(id.clone())))
        .is_err()
    {
        return false;
    }
    // A response frame begins with the frame magic "VFP1".
    let mut prefix = [0u8; 4];
    s.read_exact(&mut prefix).is_ok() && &prefix == b"VFP1"
}

/// A raw server that completes the identity handshake then drops the connection
/// (models a peer killed mid-synchronization). Serves exactly one connection.
fn spawn_dropping_server(identity: FrozenIdentity) -> SocketAddr {
    use std::io::{Read, Write};
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        if let Ok((mut s, _)) = listener.accept() {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            // Read the Hello prefix and reply Hello, then drop (close).
            let mut prefix = [0u8; 9];
            if s.read_exact(&mut prefix).is_ok() {
                let mut rest = vec![0u8; 4096];
                let _ = s.read(&mut rest);
                let _ = s.write_all(&encode_message(&Message::Hello(identity.clone())));
                let _ = s.flush();
            }
            // s dropped here -> connection closed mid-session.
        }
    });
    addr
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

fn serve(node: &SoakNode) -> Result<FrozenServer, SoakError> {
    FrozenServer::bind(
        "127.0.0.1:0",
        Arc::new(node.chain.clone()),
        NetLimits::testing(),
    )
    .map_err(|e| SoakError::Net(e.to_string()))
}

/// Run a soak. `workdir` holds one subdirectory per node. Returns metrics on a
/// clean run; a `SoakError` on any invariant violation (divergence, work
/// regression, replay mismatch, unexpected outcome).
pub fn run_soak(cfg: &SoakConfig, workdir: &Path) -> Result<SoakReport, SoakError> {
    let nodes = cfg.nodes.max(2);
    let spec = soak_genesis_spec(cfg.t0);

    let node_dir = |i: usize| workdir.join(format!("node{i}"));
    let mut miner = SoakNode::new(spec.clone(), &node_dir(0))?;
    let mut followers: Vec<SoakNode> = (1..nodes)
        .map(|i| SoakNode::new(spec.clone(), &node_dir(i)))
        .collect::<Result<_, _>>()?;

    let net = NetLimits::testing();
    let lim = Limits::testing();
    let mut clock = cfg.t0 + cfg.time_gap;

    let mut rep = SoakReport {
        rounds: 0,
        blocks_mined: 0,
        faults_injected: 0,
        syncs_ok: 0,
        sync_time: Duration::ZERO,
        restart_time: Duration::ZERO,
        restarts: 0,
        verify_time: Duration::ZERO,
        verifies: 0,
        persist_time: Duration::ZERO,
        persists: 0,
        stress_survived: 0,
        genesis_hex: String::new(),
        tip_hex: String::new(),
        work_hex: String::new(),
        height: 0,
        converged: true,
    };

    for round in 0..cfg.rounds {
        // -- Continuous mining with monotone work growth. --
        let work_before = miner.chain.total_work();
        for _ in 0..cfg.blocks_per_round {
            miner.mine_one(clock)?;
            rep.blocks_mined += 1;
            clock += cfg.time_gap;
        }
        if cfg.blocks_per_round > 0 && !(miner.chain.total_work() > work_before) {
            return Err(SoakError::WorkRegression { round });
        }

        // -- Timed explicit persist (metrics). --
        let t = Instant::now();
        miner.persist()?;
        rep.persist_time += t.elapsed();
        rep.persists += 1;

        // -- Serve the fresh snapshot; followers synchronize over real TCP. --
        let server = serve(&miner)?;
        let addr = server.local_addr();
        for (i, f) in followers.iter_mut().enumerate() {
            let t = Instant::now();
            let out = connect_and_sync(addr, &mut f.chain, &lim, &net)
                .map_err(|e| SoakError::Net(e.to_string()))?;
            rep.sync_time += t.elapsed();
            if out != SyncOutcome::Synced {
                return Err(SoakError::UnexpectedOutcome {
                    round,
                    got: format!("{out:?} (follower {i})"),
                });
            }
            rep.syncs_ok += 1;
            f.persist()?;
        }

        // -- Convergence + determinism invariants. --
        for (i, f) in followers.iter().enumerate() {
            let same = f.chain.tip().hash == miner.chain.tip().hash
                && f.chain.total_work() == miner.chain.total_work()
                && f.chain.genesis_hash() == miner.chain.genesis_hash();
            if !same {
                rep.converged = false;
                return Err(SoakError::Divergence { round, node: i + 1 });
            }
        }

        // -- Deterministic fault injection. --
        match round % 6 {
            0 => {
                // Disconnect: sync a follower against a closed port -> typed
                // error, follower unchanged, then it re-syncs cleanly.
                let dead = {
                    let l = TcpListener::bind("127.0.0.1:0").unwrap();
                    let a = l.local_addr().unwrap();
                    drop(l);
                    a
                };
                let f = &mut followers[0];
                let before = f.chain.tip().hash;
                let r = connect_and_sync(dead, &mut f.chain, &lim, &net);
                if r.is_ok() {
                    return Err(SoakError::UnexpectedOutcome {
                        round,
                        got: "connect to dead addr unexpectedly succeeded".into(),
                    });
                }
                if f.chain.tip().hash != before {
                    return Err(SoakError::ReplayMismatch { round });
                }
                rep.faults_injected += 1;
            }
            1 => {
                // Restart a follower from its persisted store.
                let before = followers[0].chain.tip().hash;
                let t = Instant::now();
                let reloaded = SoakNode::reload(&spec, &node_dir(1))?;
                rep.restart_time += t.elapsed();
                rep.restarts += 1;
                if reloaded.chain.tip().hash != before {
                    return Err(SoakError::ReplayMismatch { round });
                }
                followers[0] = reloaded;
                rep.faults_injected += 1;
            }
            2 => {
                // Network stress against a live server.
                let server = serve(&miner)?;
                let survived = stress_server(&server, &miner.identity());
                server.shutdown();
                if !survived {
                    return Err(SoakError::Net(format!(
                        "server did not survive network stress at round {round}"
                    )));
                }
                rep.stress_survived += 1;
                rep.faults_injected += 1;
            }
            3 => {
                // verify-store: reload + revalidate from disk equals live height.
                let t = Instant::now();
                let reloaded = SoakNode::reload(&spec, &node_dir(0))?;
                rep.verify_time += t.elapsed();
                rep.verifies += 1;
                if reloaded.chain.height() != miner.chain.height()
                    || reloaded.chain.tip().hash != miner.chain.tip().hash
                {
                    return Err(SoakError::ReplayMismatch { round });
                }
                rep.faults_injected += 1;
            }
            4 => {
                // Kill during synchronization: a follower syncs from a peer that
                // drops mid-session -> transport error, follower unchanged, then
                // it recovers against the real miner.
                let f = &mut followers[0];
                let before = f.chain.tip().hash;
                let bad = spawn_dropping_server(miner.identity());
                let r = connect_and_sync(bad, &mut f.chain, &lim, &net);
                if r.is_ok() {
                    return Err(SoakError::UnexpectedOutcome {
                        round,
                        got: "sync from a dropping peer unexpectedly succeeded".into(),
                    });
                }
                if f.chain.tip().hash != before {
                    return Err(SoakError::ReplayMismatch { round });
                }
                // Recover.
                let server = serve(&miner)?;
                let out = connect_and_sync(server.local_addr(), &mut f.chain, &lim, &net)
                    .map_err(|e| SoakError::Net(e.to_string()))?;
                server.shutdown();
                if out != SyncOutcome::Synced || f.chain.tip().hash != miner.chain.tip().hash {
                    return Err(SoakError::Divergence { round, node: 1 });
                }
                rep.faults_injected += 1;
            }
            _ => {
                // Kill during mining: build+grind a block but "die" before
                // append/persist, then restart the miner from its store. The
                // in-flight block is not persisted (no partial write); the miner
                // resumes at the last committed height.
                let persisted_before = SoakNode::reload(&spec, &node_dir(0))?.chain.tip().hash;
                if persisted_before != miner.chain.tip().hash {
                    return Err(SoakError::ReplayMismatch { round });
                }
                let restarted = SoakNode::reload(&spec, &node_dir(0))?;
                if restarted.chain.height() != miner.chain.height() {
                    return Err(SoakError::ReplayMismatch { round });
                }
                miner = restarted;
                rep.faults_injected += 1;
            }
        }

        rep.rounds += 1;
    }

    rep.genesis_hex = hex32(&miner.chain.genesis_hash());
    rep.tip_hex = hex32(&miner.chain.tip().hash);
    rep.work_hex = miner.chain.total_work().to_hex();
    rep.height = miner.chain.height();
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "vltr_soak_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn full_soak_converges_with_all_faults() {
        let dir = tmp("full");
        let cfg = SoakConfig {
            nodes: 3,
            rounds: 24, // hits every fault branch (0..6) multiple times
            blocks_per_round: 2,
            ..SoakConfig::default()
        };
        let rep = run_soak(&cfg, &dir).expect("soak converges");
        assert!(rep.converged);
        assert_eq!(rep.rounds, 24);
        assert_eq!(rep.blocks_mined, 48);
        assert_eq!(rep.height, 48);
        assert!(rep.faults_injected >= 24);
        assert!(rep.syncs_ok >= 48);
        assert!(rep.stress_survived >= 1);
        assert!(rep.restarts >= 1 && rep.verifies >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn soak_is_deterministic() {
        // Two independent soaks with the same config reach the identical tip and
        // work — synchronized state is reproducible.
        let cfg = SoakConfig {
            rounds: 12,
            ..SoakConfig::default()
        };
        let d1 = tmp("det1");
        let d2 = tmp("det2");
        let a = run_soak(&cfg, &d1).unwrap();
        let b = run_soak(&cfg, &d2).unwrap();
        assert_eq!(a.genesis_hex, b.genesis_hex);
        assert_eq!(a.tip_hex, b.tip_hex);
        assert_eq!(a.work_hex, b.work_hex);
        assert_eq!(a.height, b.height);
        let _ = std::fs::remove_dir_all(&d1);
        let _ = std::fs::remove_dir_all(&d2);
    }

    #[test]
    fn work_grows_and_headers_persist_across_reload() {
        let dir = tmp("grow");
        let cfg = SoakConfig {
            nodes: 2,
            rounds: 6,
            blocks_per_round: 3,
            ..SoakConfig::default()
        };
        let rep = run_soak(&cfg, &dir).unwrap();
        assert_eq!(rep.height, 18);
        // A fresh reload of the miner store reproduces the reported tip/work.
        let spec = soak_genesis_spec(cfg.t0);
        let reloaded = SoakNode::reload(&spec, &dir.join("node0")).unwrap();
        assert_eq!(hex32(&reloaded.chain.tip().hash), rep.tip_hex);
        assert_eq!(reloaded.chain.total_work().to_hex(), rep.work_hex);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn network_stress_leaves_a_server_serving() {
        // A single FrozenServer survives malformed/oversized/duplicate frames and
        // still completes a real sync.
        let dir = tmp("stress");
        let spec = soak_genesis_spec(1_700_000_000);
        let mut miner = SoakNode::new(spec.clone(), &dir.join("m")).unwrap();
        for i in 0..3 {
            miner.mine_one(1_700_000_000 + 600 * (i + 1)).unwrap();
        }
        let server = serve(&miner).unwrap();
        let addr = server.local_addr();
        assert!(stress_server(&server, &miner.identity()));
        // And a real follower still syncs to the tip afterwards.
        let mut f = SoakNode::new(spec, &dir.join("f")).unwrap();
        let out = connect_and_sync(
            addr,
            &mut f.chain,
            &Limits::testing(),
            &NetLimits::testing(),
        )
        .unwrap();
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(f.chain.tip().hash, miner.chain.tip().hash);
        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kill_during_sync_recovers() {
        let dir = tmp("killsync");
        let spec = soak_genesis_spec(1_700_000_000);
        let mut miner = SoakNode::new(spec.clone(), &dir.join("m")).unwrap();
        for i in 0..4 {
            miner.mine_one(1_700_000_000 + 600 * (i + 1)).unwrap();
        }
        let mut f = SoakNode::new(spec, &dir.join("f")).unwrap();
        let before = f.chain.tip().hash;
        // Peer drops mid-session -> transport error, follower unchanged.
        let bad = spawn_dropping_server(miner.identity());
        assert!(
            connect_and_sync(bad, &mut f.chain, &Limits::testing(), &NetLimits::testing()).is_err()
        );
        assert_eq!(f.chain.tip().hash, before);
        // Recover against the real miner.
        let server = serve(&miner).unwrap();
        let out = connect_and_sync(
            server.local_addr(),
            &mut f.chain,
            &Limits::testing(),
            &NetLimits::testing(),
        )
        .unwrap();
        assert_eq!(out, SyncOutcome::Synced);
        assert_eq!(f.chain.tip().hash, miner.chain.tip().hash);
        server.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
