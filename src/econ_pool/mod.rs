//! Deterministic mining-pool protocol (Phase 118).
//!
//! **The pool is not consensus.** It is a bounded, authenticated *distribution*
//! layer over machinery that already exists: it hands out Phase-114 templates,
//! checks candidate nonces with the frozen proof-of-work hash, and pushes a
//! winning candidate down the same staleness-checked connection path a locally
//! mined block takes. It defines no rule, relaxes none, and duplicates none.
//!
//! ```text
//!  EconomicChain + Mempool         (authoritative)
//!          │
//!          ▼
//!  BlockTemplateBuilder            (Phase 114 — the only source of jobs)
//!          │  MiningTemplate  ─────────────────────────────┐
//!          ▼                                               │
//!    econ_pool  ── jobs · share targets · partitions       │ frozen
//!          │                                               │ header_pow_hash
//!          ▼                                               │
//!    remote miners ── nonces ──► share validation ◄─────────┘
//!                                    │
//!                    network-target solution
//!                                    ▼
//!             block_template::submit_template_if_current
//!                                    ▼
//!               EconomicChain::connect_block  (sole authority)
//! ```
//!
//! # What a miner cannot do
//!
//! A miner cannot choose the parent, the Merkle root, the transactions, the
//! coinbase, the payout, `nBits`, or the network target; cannot submit a
//! serialized block; cannot make the pool trust a hash or a target it supplied;
//! and cannot reach the wallet or the Phase-116 JSON-RPC surface — neither is
//! linked into this layer. The only miner-chosen value in the whole protocol is a
//! 64-bit nonce, and it must fall inside the session's assigned partition.
//!
//! # Layout
//!
//! - [`protocol`] — framing, the message table, the credential wrapper;
//! - [`session`] — sessions, authentication, per-session bounds;
//! - [`jobs`] — jobs, nonce partitioning, the bounded job table;
//! - [`shares`] — the share-validation pipeline and block submission;
//! - [`accounting`] — exact integer work accounting;
//! - [`store`] — restart-safe accounting persistence;
//! - [`server`] — the TCP listener and session threads;
//! - [`client`] — a minimal client, used by the tests and by future miners;
//! - [`errors`] — typed errors and the stable client-visible reject codes.
//!
//! # Naming
//!
//! It is `econ_pool` because [`crate::pool`] is the **legacy** account/nonce pool
//! of the incompatible legacy stack, which this phase does not touch.

pub mod accounting;
pub mod client;
pub mod errors;
pub mod jobs;
pub mod protocol;
pub mod server;
pub mod session;
pub mod shares;
pub mod store;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::block_template::{
    BlockTemplate, BlockTemplateBuilder, TemplateBinding, TemplateConfig, mempool_fingerprint,
};
use crate::econ_address::{Address, AddressNetwork};
use crate::econ_chain::EconomicChain;
use crate::econ_mempool::Mempool;
use crate::u256::U256;

pub use accounting::{
    Accounting, AccountingSnapshot, BlockSolution, PoolTotals, WorkerShare, WorkerStats,
};
pub use errors::{PoolError, RejectReason};
pub use jobs::{Job, JobId, JobTable, NoncePartition};
pub use session::{PoolAuth, Session, SessionState, SessionTable, worker_token};
pub use shares::ShareOutcome;

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

/// Every bound the pool enforces against remote input. Nothing the network can
/// influence grows without one of these.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PoolLimits {
    /// Hard cap on one frame, prefix included.
    pub max_frame_bytes: usize,
    /// Concurrent sessions the server will hold.
    pub max_sessions: usize,
    /// Concurrent sessions from one address.
    pub max_sessions_per_addr: usize,
    /// Concurrent sessions for one worker name (the duplicate-session policy).
    pub max_sessions_per_worker: usize,
    /// Live jobs retained; the oldest is evicted first.
    pub max_jobs: usize,
    /// Nonces remembered per job for duplicate detection.
    pub max_nonces_per_job: usize,
    /// Worker records tracked in accounting.
    pub max_workers: usize,
    /// Block-solution records retained.
    pub max_block_records: usize,
    /// Addresses tracked by the authentication throttle.
    pub max_throttled_addrs: usize,
    /// Failed authentications from one address before it is blocked.
    pub max_auth_failures: u32,
    /// How long a blocked address stays blocked.
    pub auth_backoff: Duration,
    /// Requests one session may make per rate window.
    pub max_requests_per_window: u32,
    /// The rate window.
    pub rate_window: Duration,
    /// Maximum canonical worker-name length.
    pub max_worker_name_len: usize,
    /// Maximum credential length accepted.
    pub max_credential_bytes: usize,
    /// Server-initiated messages queued per session before backpressure.
    pub max_outbound_queue: usize,
    /// How long a job stays valid.
    pub job_lifetime: Duration,
    /// How long a session may be silent.
    pub idle_timeout: Duration,
    /// How long the handshake may take.
    pub handshake_timeout: Duration,
    /// Socket read/write timeout.
    pub io_timeout: Duration,
    /// How often a session wakes to flush pushes and check deadlines.
    pub poll_interval: Duration,
}

impl Default for PoolLimits {
    fn default() -> PoolLimits {
        PoolLimits {
            max_frame_bytes: protocol::MAX_FRAME_BYTES,
            max_sessions: 256,
            max_sessions_per_addr: 32,
            max_sessions_per_worker: 16,
            max_jobs: 4096,
            max_nonces_per_job: 4096,
            max_workers: 1024,
            max_block_records: 256,
            max_throttled_addrs: 1024,
            max_auth_failures: 5,
            auth_backoff: Duration::from_secs(60),
            max_requests_per_window: 600,
            rate_window: Duration::from_secs(60),
            max_worker_name_len: 32,
            max_credential_bytes: protocol::MAX_CREDENTIAL_BYTES,
            max_outbound_queue: 32,
            job_lifetime: Duration::from_secs(600),
            idle_timeout: Duration::from_secs(300),
            handshake_timeout: Duration::from_secs(30),
            io_timeout: Duration::from_secs(30),
            poll_interval: Duration::from_millis(250),
        }
    }
}

impl PoolLimits {
    /// Small bounds and short timeouts for tests.
    pub fn testing() -> PoolLimits {
        PoolLimits {
            max_sessions: 8,
            max_sessions_per_addr: 4,
            max_sessions_per_worker: 2,
            max_jobs: 16,
            max_nonces_per_job: 8,
            max_workers: 8,
            max_block_records: 8,
            max_throttled_addrs: 8,
            max_auth_failures: 3,
            auth_backoff: Duration::from_secs(30),
            max_requests_per_window: 50,
            rate_window: Duration::from_secs(10),
            max_outbound_queue: 4,
            job_lifetime: Duration::from_secs(60),
            idle_timeout: Duration::from_secs(30),
            handshake_timeout: Duration::from_secs(5),
            io_timeout: Duration::from_secs(3),
            poll_interval: Duration::from_millis(50),
            ..PoolLimits::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// The pool's operating policy.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PoolConfig {
    /// The address network the pool serves. A payout address for any other
    /// network is refused.
    pub network: AddressNetwork,
    /// The sighash chain id the pool serves (reported in the handshake).
    pub chain_id: u32,
    /// The pool's payout address, in its canonical text form. **No private key
    /// is needed** — a payout address is only a locking identity.
    pub payout_address: String,
    /// The 24-byte coinbase tag templates carry.
    pub coinbase_tag: [u8; 24],
    /// The configured share target (a fixed share difficulty).
    pub share_target: U256,
    /// The easiest share target permitted — the safety floor on share difficulty.
    /// A configured target easier than this is clamped to it.
    pub max_share_target: U256,
    /// How many partitions the 64-bit nonce space is split into.
    pub partitions: u32,
    /// How workers authenticate.
    pub auth: PoolAuth,
    /// Every resource bound.
    pub limits: PoolLimits,
}

impl PoolConfig {
    /// A configuration paying `payout_address` on `network`, with default bounds.
    pub fn new(network: AddressNetwork, chain_id: u32, payout_address: &str) -> PoolConfig {
        PoolConfig {
            network,
            chain_id,
            payout_address: payout_address.to_string(),
            coinbase_tag: *b"veltris-pool/1\0\0\0\0\0\0\0\0\0\0",
            // Defaults: the share target is clamped up to the network target, so
            // an unconfigured pool credits shares exactly at block difficulty.
            share_target: U256::ZERO,
            max_share_target: U256::pow2(255),
            partitions: 64,
            auth: PoolAuth::none(),
            limits: PoolLimits::default(),
        }
    }
}

/// The effective share target for a job.
///
/// Two rules, applied in this order, using comparisons only — no multiplication,
/// no division, so no overflow is possible:
///
/// 1. **safety floor** — never easier than `ceiling` (the configured floor on
///    share difficulty);
/// 2. **never harder than the network** — a share target below the network target
///    would make shares rarer than blocks, so it is clamped up.
///
/// Rule 2 wins, so an unusually easy network target simply makes every share a
/// block candidate rather than producing an incoherent target.
pub fn effective_share_target(configured: U256, ceiling: U256, network: U256) -> U256 {
    let floored = if configured > ceiling {
        ceiling
    } else {
        configured
    };
    if floored < network { network } else { floored }
}

// ---------------------------------------------------------------------------
// The node the pool serves
// ---------------------------------------------------------------------------

/// The chain state the pool reads and (only through the frozen connect path)
/// advances. **No wallet.** The pool never holds key material.
pub struct PoolNode {
    /// The authoritative chain coordinator.
    pub chain: EconomicChain,
    /// The deterministic mempool that feeds templates.
    pub mempool: Mempool,
}

/// The template currently being handed out.
#[derive(Clone, Debug)]
pub struct CurrentTemplate {
    /// The Phase-114 template. Jobs are cut from exactly this.
    pub template: BlockTemplate,
    /// Its generation number.
    pub generation: u64,
    /// When it was built (unix seconds).
    pub created_at: u64,
    /// Whether the parent moved relative to the previous generation, so miners
    /// must abandon outstanding work.
    pub clean_jobs: bool,
}

// ---------------------------------------------------------------------------
// Status views
// ---------------------------------------------------------------------------

/// A safe status view. Deliberately carries no credential, no key, no path.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PoolStatus {
    /// The address network served.
    pub network: &'static str,
    /// The sighash chain id served.
    pub chain_id: u32,
    /// The configured payout address (public by nature).
    pub payout_address: String,
    /// The active economic height.
    pub height: u64,
    /// The active economic tip.
    pub tip: [u8; 32],
    /// The current template generation (`0` if none has been built).
    pub generation: u64,
    /// What the current template is bound to.
    pub binding: Option<TemplateBinding>,
    /// The configured share target.
    pub configured_share_target: U256,
    /// The effective share target at the current network target.
    pub effective_share_target: U256,
    /// The current network target, if a template exists.
    pub network_target: Option<U256>,
    /// Live jobs.
    pub jobs: usize,
    /// Live sessions.
    pub sessions: usize,
    /// Live sessions that have authorized a worker.
    pub authorized_sessions: usize,
    /// Workers tracked in accounting.
    pub workers: usize,
    /// Transactions in the mempool.
    pub mempool_txs: usize,
    /// Pool-wide accounting totals.
    pub totals: PoolTotals,
    /// Seconds since accounting began.
    pub uptime: u64,
    /// Whether a shutdown has been requested.
    pub shutting_down: bool,
}

/// A safe per-session view. Never carries a credential.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionInfo {
    /// The session identity.
    pub id: u64,
    /// The peer address.
    pub addr: String,
    /// The client-supplied agent string.
    pub agent: String,
    /// The authorized worker, if any.
    pub worker: Option<String>,
    /// Handshake progress.
    pub state: SessionState,
    /// The assigned partition index, once subscribed.
    pub partition: Option<u32>,
    /// The share target in force for this session.
    pub share_target: U256,
    /// When the session opened.
    pub created_at: u64,
    /// When it was last active.
    pub last_activity: u64,
    /// Submissions it made.
    pub submissions: u64,
    /// Shares it had credited.
    pub accepted: u64,
}

/// A safe per-job view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct JobInfo {
    /// The job identity.
    pub id: JobId,
    /// The session it belongs to.
    pub session: u64,
    /// The template generation.
    pub generation: u64,
    /// The candidate height.
    pub height: u64,
    /// The assigned partition index.
    pub partition: u32,
    /// The share target.
    pub share_target: U256,
    /// When it was created.
    pub created_at: u64,
    /// Whether its template still describes the current state.
    pub stale: bool,
}

// ---------------------------------------------------------------------------
// The pool
// ---------------------------------------------------------------------------

/// The mining pool: one lock over the chain, the mempool, the jobs, the
/// sessions, and the accounting.
///
/// Every mutation goes through this one structure, so concurrent clients can
/// interleave freely at the socket level without ever interleaving *state*
/// changes — the mutex serializes them, exactly as the Phase-116 RPC node does.
pub struct Pool {
    config: PoolConfig,
    payout: Address,
    node: PoolNode,
    builder: BlockTemplateBuilder,
    current: Option<CurrentTemplate>,
    generation: u64,
    jobs: JobTable,
    sessions: SessionTable,
    accounting: Accounting,
    throttle: session::AuthThrottle,
    next_session: u64,
    next_job: JobId,
    /// Set on shutdown; every server thread observes it.
    pub stop: Arc<AtomicBool>,
}

impl Pool {
    /// Build a pool from an already-open chain and mempool.
    ///
    /// The payout address is validated **for this network** before anything else:
    /// a pool that cannot be paid must not start.
    pub fn new(config: PoolConfig, node: PoolNode, now: u64) -> Result<Pool, PoolError> {
        let payout = Address::decode(&config.payout_address)?;
        if payout.network() != config.network {
            return Err(PoolError::WrongNetwork {
                expected: config.network.name(),
                got: payout.network().name(),
            });
        }
        let builder = BlockTemplateBuilder::new(TemplateConfig {
            payout_pkh: payout.pkh(),
            payout_output_type: payout.output_type(),
            coinbase_tag: config.coinbase_tag,
            ..TemplateConfig::default()
        });
        let limits = config.limits;
        Ok(Pool {
            jobs: JobTable::new(limits.max_jobs, limits.max_nonces_per_job),
            sessions: SessionTable::new(
                config.partitions,
                limits.max_sessions,
                limits.max_sessions_per_addr,
                limits.max_sessions_per_worker,
            ),
            accounting: Accounting::new(now, limits.max_workers, limits.max_block_records),
            throttle: session::AuthThrottle::new(limits.max_throttled_addrs),
            payout,
            builder,
            current: None,
            generation: 0,
            next_session: 1,
            next_job: 1,
            stop: Arc::new(AtomicBool::new(false)),
            config,
            node,
        })
    }

    // -- accessors ---------------------------------------------------------

    /// The policy in force.
    pub fn config(&self) -> &PoolConfig {
        &self.config
    }
    /// The resource bounds in force.
    pub fn limits(&self) -> &PoolLimits {
        &self.config.limits
    }
    /// The validated payout address.
    pub fn payout_address(&self) -> &Address {
        &self.payout
    }
    /// The chain and mempool the pool serves.
    pub fn node(&self) -> &PoolNode {
        &self.node
    }
    /// The chain and mempool, mutably (used by tests and by embedding nodes).
    pub fn node_mut(&mut self) -> &mut PoolNode {
        &mut self.node
    }
    /// The template builder (Phase 114) — the only source of jobs.
    pub fn builder(&self) -> &BlockTemplateBuilder {
        &self.builder
    }
    /// The template currently being handed out.
    pub fn current_template(&self) -> Option<&CurrentTemplate> {
        self.current.as_ref()
    }
    /// The current template generation.
    pub fn generation(&self) -> u64 {
        self.generation
    }
    /// The live job table.
    pub fn jobs(&self) -> &JobTable {
        &self.jobs
    }
    /// The live session table.
    pub fn sessions(&self) -> &SessionTable {
        &self.sessions
    }
    /// The accounting ledger.
    pub fn accounting(&self) -> &Accounting {
        &self.accounting
    }
    /// The accounting ledger, mutably (used by restore).
    pub fn accounting_mut(&mut self) -> &mut Accounting {
        &mut self.accounting
    }
    /// The authentication throttle.
    pub fn throttle(&self) -> &session::AuthThrottle {
        &self.throttle
    }
    /// Whether a shutdown has been requested.
    pub fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    /// Request shutdown.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// What the current chain and mempool state binds a template to. Comparing a
    /// job's binding with this is the whole staleness rule.
    pub fn state_binding(&self) -> TemplateBinding {
        let tip = self.node.chain.economic_tip();
        TemplateBinding {
            parent_hash: tip.hash,
            parent_height: tip.height,
            mempool_fingerprint: mempool_fingerprint(&self.node.mempool),
        }
    }

    // -- queries -----------------------------------------------------------

    /// A safe status view.
    pub fn status(&self, now: u64) -> PoolStatus {
        let tip = self.node.chain.economic_tip();
        let network_target = self.current.as_ref().map(|c| c.template.target);
        PoolStatus {
            network: self.config.network.name(),
            chain_id: self.config.chain_id,
            payout_address: self.payout.encode(),
            height: tip.height,
            tip: tip.hash,
            generation: self.generation,
            binding: self.current.as_ref().map(|c| c.template.binding),
            configured_share_target: self.config.share_target,
            effective_share_target: match network_target {
                Some(n) => effective_share_target(
                    self.config.share_target,
                    self.config.max_share_target,
                    n,
                ),
                None => self.config.share_target,
            },
            network_target,
            jobs: self.jobs.len(),
            sessions: self.sessions.len(),
            authorized_sessions: self.sessions.iter().filter(|s| s.is_authorized()).count(),
            workers: self.accounting.worker_count(),
            mempool_txs: self.node.mempool.len(),
            totals: self.accounting.totals(),
            uptime: self.accounting.uptime(now),
            shutting_down: self.is_stopping(),
        }
    }

    /// Every live session, ascending by id.
    pub fn session_infos(&self) -> Vec<SessionInfo> {
        self.sessions
            .iter()
            .map(|s| SessionInfo {
                id: s.id,
                addr: s.addr.clone(),
                agent: s.agent.clone(),
                worker: s.worker.clone(),
                state: s.state,
                partition: s.partition.map(|p| p.index),
                share_target: s.share_target,
                created_at: s.created_at,
                last_activity: s.last_activity,
                submissions: s.submissions,
                accepted: s.accepted,
            })
            .collect()
    }

    /// Every worker that has authorized at least once, ascending by name.
    pub fn authorized_workers(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .sessions
            .iter()
            .filter_map(|s| s.worker.clone())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// Every live job, ascending by id.
    pub fn job_infos(&self) -> Vec<JobInfo> {
        let current = self.state_binding();
        self.jobs
            .iter()
            .map(|j| JobInfo {
                id: j.id,
                session: j.session,
                generation: j.generation,
                height: j.height,
                partition: j.partition.index,
                share_target: j.share_target,
                created_at: j.created_at,
                stale: j.is_stale(&current),
            })
            .collect()
    }

    /// One worker's statistics.
    pub fn worker_stats(&self, worker: &str) -> Option<&WorkerStats> {
        self.accounting.worker(worker)
    }

    /// Every worker's statistics, ascending by name.
    pub fn worker_statistics(&self) -> Vec<&WorkerStats> {
        self.accounting.workers()
    }

    /// Recorded block solutions, oldest first.
    pub fn block_solutions(&self) -> &[BlockSolution] {
        self.accounting.blocks()
    }

    /// A proportional accounting snapshot — **contributed work, not a payment**.
    pub fn snapshot(&self, now: u64) -> AccountingSnapshot {
        self.accounting.snapshot(now)
    }

    // -- operator controls -------------------------------------------------

    /// Change the payout address. Validated for this network, and every
    /// outstanding job is invalidated: work already handed out pays the old
    /// address, so it must not be creditable against the new one.
    pub fn set_payout_address(&mut self, address: &str) -> Result<(), PoolError> {
        let decoded = Address::decode(address)?;
        if decoded.network() != self.config.network {
            return Err(PoolError::WrongNetwork {
                expected: self.config.network.name(),
                got: decoded.network().name(),
            });
        }
        self.payout = decoded;
        self.config.payout_address = decoded.encode();
        self.builder = BlockTemplateBuilder::new(TemplateConfig {
            payout_pkh: decoded.pkh(),
            payout_output_type: decoded.output_type(),
            coinbase_tag: self.config.coinbase_tag,
            ..TemplateConfig::default()
        });
        self.invalidate_jobs();
        Ok(())
    }

    /// Change the configured share target. Outstanding jobs were issued at the
    /// old target, so they are invalidated too.
    pub fn set_share_target(&mut self, target: U256) {
        self.config.share_target = target;
        self.invalidate_jobs();
    }

    /// Force the next request to rebuild the template (an operator refresh).
    pub fn force_refresh(&mut self) {
        self.invalidate_jobs();
    }

    /// Drop the current template and every outstanding job.
    fn invalidate_jobs(&mut self) {
        self.current = None;
        self.jobs.retire_all();
    }
}

/// The shared handle every server thread uses.
pub type SharedPool = Arc<Mutex<Pool>>;

/// Wrap a pool for sharing.
pub fn share(pool: Pool) -> SharedPool {
    Arc::new(Mutex::new(pool))
}

/// Lock the shared pool, mapping a poisoned lock to a typed error rather than
/// propagating a panic across threads.
pub fn lock(pool: &SharedPool) -> Result<std::sync::MutexGuard<'_, Pool>, PoolError> {
    pool.lock().map_err(|_| PoolError::LockContention)
}

/// Wall-clock seconds since the Unix epoch, for callers that have no better
/// clock. Every state-changing API takes `now` explicitly so that behaviour is
/// reproducible in tests and identical across two servers.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
