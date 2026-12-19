//! Mining jobs and the nonce-space partitioning (Phase 118).
//!
//! A job is an **immutable** cut of a Phase-114 [`BlockTemplate`]: the pool never
//! mutates a template after construction, and a miner never chooses any field of
//! it. Everything a job carries — parent, height, Merkle root, timestamp, `nBits`,
//! network target — comes from the template builder; the pool adds only the two
//! things the template does not know about: which nonce range this session owns
//! and what share target it is credited at.
//!
//! # Search partitioning
//!
//! The canonical 92-byte header is **not** extended. There is no extra nonce and
//! no coinbase mutation: two miners working the same generation receive the
//! *identical* Merkle root and differ only in the half-open nonce range they are
//! told to search. With `count` partitions, partition `i` owns
//!
//! ```text
//! span  = 2^64 / count            (integer division)
//! start = i * span
//! end   = start + span - 1        (the last partition ends at u64::MAX)
//! ```
//!
//! so the ranges are disjoint and cover the whole 64-bit nonce space. A share
//! whose nonce falls outside the session's range is rejected — a miner cannot
//! reach into another's work.

use std::collections::{BTreeMap, BTreeSet};

use crate::block_template::{MiningTemplate, TemplateBinding};
use crate::u256::U256;

use super::errors::PoolError;

/// A disjoint slice of the 64-bit nonce space.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NoncePartition {
    /// Which partition this is.
    pub index: u32,
    /// How many partitions the space is split into.
    pub count: u32,
    /// First nonce (inclusive).
    pub start: u64,
    /// Last nonce (inclusive).
    pub end: u64,
}

impl NoncePartition {
    /// Partition `index` of `count`, or `None` if the arguments are impossible
    /// (`count == 0`, or `index >= count`).
    pub fn new(index: u32, count: u32) -> Option<NoncePartition> {
        if count == 0 || index >= count {
            return None;
        }
        let span = (1u128 << 64) / count as u128;
        let start = (index as u128 * span) as u64;
        let end = if index == count - 1 {
            u64::MAX
        } else {
            (((index as u128 + 1) * span) - 1) as u64
        };
        Some(NoncePartition {
            index,
            count,
            start,
            end,
        })
    }

    /// The whole nonce space as a single partition.
    pub fn whole() -> NoncePartition {
        NoncePartition {
            index: 0,
            count: 1,
            start: 0,
            end: u64::MAX,
        }
    }

    /// Whether `nonce` belongs to this partition.
    pub fn contains(&self, nonce: u64) -> bool {
        nonce >= self.start && nonce <= self.end
    }

    /// How many nonces the partition holds (`2^64` is reported as [`u64::MAX`]).
    pub fn width(&self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

/// A job identity. Monotone within a server's lifetime; never reused, and never
/// persisted (a restart starts from zero and every old id is unknown).
pub type JobId = u64;

/// An immutable mining job handed to exactly one session.
///
/// No `PartialEq`: it carries a [`MiningTemplate`], which carries the frozen
/// [`VeltrisHashParams`](crate::veltrishash::VeltrisHashParams), which has none.
#[derive(Clone, Debug)]
pub struct Job {
    /// The job identity.
    pub id: JobId,
    /// The session that owns it.
    pub session: u64,
    /// The template generation it was cut from.
    pub generation: u64,
    /// What the underlying template is bound to (the staleness key).
    pub binding: TemplateBinding,
    /// The economic parent.
    pub parent_hash: [u8; 32],
    /// The parent's height.
    pub parent_height: u64,
    /// The height the candidate block would occupy.
    pub height: u64,
    /// The body commitment.
    pub merkle_root: [u8; 32],
    /// The header timestamp.
    pub timestamp: u64,
    /// The compact target.
    pub nbits: u32,
    /// The decoded network target (frozen; from the template).
    pub network_target: U256,
    /// The share target this job is credited at.
    pub share_target: U256,
    /// The session's assigned search partition.
    pub partition: NoncePartition,
    /// When the job was created (unix seconds).
    pub created_at: u64,
    /// Everything needed to compute the frozen proof-of-work hash.
    pub mining: MiningTemplate,
}

impl Job {
    /// The proof-of-work digest for `nonce`, using the **frozen** hash. The pool
    /// never trusts a miner-supplied digest; this is the only digest it uses.
    pub fn pow_hash(&self, nonce: u64) -> [u8; 32] {
        self.mining.pow_hash(nonce)
    }

    /// Whether this job's template still describes `current`.
    pub fn is_stale(&self, current: &TemplateBinding) -> bool {
        self.binding != *current
    }

    /// Whether the job has outlived `lifetime_secs` at `now`.
    pub fn is_expired(&self, now: u64, lifetime_secs: u64) -> bool {
        now.saturating_sub(self.created_at) > lifetime_secs
    }
}

/// The bounded set of live jobs, with per-job duplicate-nonce memory.
///
/// Both maps are bounded: at most `max_jobs` jobs, each holding at most
/// `max_nonces_per_job` remembered nonces. Eviction is deterministic — the lowest
/// (oldest) job id goes first — and evicting a job releases its nonce memory, so
/// remote input can never grow this structure without bound.
#[derive(Debug)]
pub struct JobTable {
    jobs: BTreeMap<JobId, Job>,
    nonces: BTreeMap<JobId, BTreeSet<u64>>,
    /// Ids that existed and were evicted or expired, so a late submission can be
    /// told `ExpiredJob` rather than `UnknownJob`. Bounded like the job table.
    retired: BTreeSet<JobId>,
    max_jobs: usize,
    max_nonces_per_job: usize,
}

impl JobTable {
    /// An empty table with the given bounds (both are clamped to at least one).
    pub fn new(max_jobs: usize, max_nonces_per_job: usize) -> JobTable {
        JobTable {
            jobs: BTreeMap::new(),
            nonces: BTreeMap::new(),
            retired: BTreeSet::new(),
            max_jobs: max_jobs.max(1),
            max_nonces_per_job: max_nonces_per_job.max(1),
        }
    }

    /// Live jobs.
    pub fn len(&self) -> usize {
        self.jobs.len()
    }
    /// Whether no job is live.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
    /// The live job ids, ascending.
    pub fn ids(&self) -> Vec<JobId> {
        self.jobs.keys().copied().collect()
    }
    /// Every live job, ascending by id.
    pub fn iter(&self) -> impl Iterator<Item = &Job> {
        self.jobs.values()
    }
    /// The live job `id`.
    pub fn get(&self, id: JobId) -> Option<&Job> {
        self.jobs.get(&id)
    }
    /// Whether `id` existed and is gone.
    pub fn is_retired(&self, id: JobId) -> bool {
        self.retired.contains(&id)
    }
    /// Remembered nonces for `id`.
    pub fn nonce_count(&self, id: JobId) -> usize {
        self.nonces.get(&id).map(|s| s.len()).unwrap_or(0)
    }
    /// Total remembered nonces across every live job.
    pub fn total_nonces(&self) -> usize {
        self.nonces.values().map(|s| s.len()).sum()
    }

    /// Insert a job, evicting the oldest if the table is full.
    pub fn insert(&mut self, job: Job) {
        let id = job.id;
        self.jobs.insert(id, job);
        self.nonces.entry(id).or_default();
        while self.jobs.len() > self.max_jobs {
            let oldest = match self.jobs.keys().next().copied() {
                Some(k) => k,
                None => break,
            };
            self.retire(oldest);
        }
    }

    /// Drop one job and remember that it existed.
    pub fn retire(&mut self, id: JobId) {
        self.jobs.remove(&id);
        self.nonces.remove(&id);
        self.retired.insert(id);
        // The retired set is bounded by the same order of magnitude as the job
        // table: it exists only to classify late submissions.
        while self.retired.len() > self.max_jobs * 4 {
            let oldest = match self.retired.iter().next().copied() {
                Some(k) => k,
                None => break,
            };
            self.retired.remove(&oldest);
        }
    }

    /// Retire every job older than `lifetime_secs`, returning their ids.
    pub fn expire(&mut self, now: u64, lifetime_secs: u64) -> Vec<JobId> {
        let doomed: Vec<JobId> = self
            .jobs
            .values()
            .filter(|j| j.is_expired(now, lifetime_secs))
            .map(|j| j.id)
            .collect();
        for id in &doomed {
            self.retire(*id);
        }
        doomed
    }

    /// Retire every job belonging to `session`.
    pub fn retire_session(&mut self, session: u64) -> Vec<JobId> {
        let doomed: Vec<JobId> = self
            .jobs
            .values()
            .filter(|j| j.session == session)
            .map(|j| j.id)
            .collect();
        for id in &doomed {
            self.retire(*id);
        }
        doomed
    }

    /// Retire every live job (a payout change, a target change, an operator
    /// refresh — anything that makes outstanding work invalid).
    pub fn retire_all(&mut self) -> Vec<JobId> {
        let doomed = self.ids();
        for id in &doomed {
            self.retire(*id);
        }
        doomed
    }

    /// Remember `(job, nonce)`, or report why it cannot be credited.
    ///
    /// This is the duplicate gate, and it runs **before** any accounting credit:
    /// a nonce already remembered for the job is [`PoolError::DuplicateShare`],
    /// and a job that has reached its nonce bound is a resource limit rather than
    /// unbounded memory.
    pub fn record_nonce(&mut self, id: JobId, nonce: u64) -> Result<(), PoolError> {
        let seen = self
            .nonces
            .get_mut(&id)
            .ok_or(PoolError::UnknownJob { job_id: id })?;
        if seen.contains(&nonce) {
            return Err(PoolError::DuplicateShare { job_id: id, nonce });
        }
        if seen.len() >= self.max_nonces_per_job {
            return Err(PoolError::ResourceLimit {
                what: "nonces_per_job",
                got: seen.len() + 1,
                max: self.max_nonces_per_job,
            });
        }
        seen.insert(nonce);
        Ok(())
    }

    /// Whether `(job, nonce)` has already been submitted.
    pub fn has_nonce(&self, id: JobId, nonce: u64) -> bool {
        self.nonces
            .get(&id)
            .map(|s| s.contains(&nonce))
            .unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// Job lifecycle on the pool
// ---------------------------------------------------------------------------

use super::protocol::{Message, target_bytes};
use super::{CurrentTemplate, Pool, effective_share_target};

impl Pool {
    /// Rebuild the template if the chain or mempool moved under it.
    ///
    /// The **only** source of a template is the Phase-114 builder; this function
    /// decides *when* to call it, never what it produces. Returns whether a new
    /// generation was cut.
    pub fn refresh_template(&mut self, now: u64) -> Result<bool, super::PoolError> {
        let binding_now = self.state_binding();
        let fresh = match &self.current {
            Some(c) => c.template.binding == binding_now,
            None => false,
        };
        if fresh {
            return Ok(false);
        }
        let template = self
            .builder
            .build(&self.node.chain, &self.node.mempool, now)?;
        let clean_jobs = match &self.current {
            Some(c) => c.template.binding.parent_hash != template.binding.parent_hash,
            None => true,
        };
        self.generation += 1;
        self.current = Some(CurrentTemplate {
            template,
            generation: self.generation,
            created_at: now,
            clean_jobs,
        });
        Ok(true)
    }

    /// Retire every job past its lifetime.
    pub fn expire_jobs(&mut self, now: u64) -> Vec<JobId> {
        let lifetime = self.config.limits.job_lifetime.as_secs().max(1);
        self.jobs.expire(now, lifetime)
    }

    /// Cut a fresh job for a subscribed session.
    ///
    /// Every field but the nonce range comes from the current template, so two
    /// sessions served from the same generation receive the identical parent,
    /// Merkle root, timestamp, `nBits`, and network target — and disjoint nonce
    /// ranges.
    pub fn next_job(&mut self, session_id: u64, now: u64) -> Result<Job, super::PoolError> {
        if self.is_stopping() {
            return Err(super::PoolError::ShuttingDown);
        }
        self.expire_jobs(now);
        self.refresh_template(now)?;

        let partition = match self.sessions.get(session_id) {
            None => return Err(super::PoolError::UnknownSession { id: session_id }),
            Some(s) if !s.is_authorized() => return Err(super::PoolError::Unauthorized),
            Some(s) => match s.partition {
                Some(p) => p,
                None => return Err(super::PoolError::NotSubscribed),
            },
        };
        let current = self
            .current
            .as_ref()
            .ok_or(super::PoolError::StaleTemplate)?;
        let share_target = effective_share_target(
            self.config.share_target,
            self.config.max_share_target,
            current.template.target,
        );
        let job = Job {
            id: self.next_job,
            session: session_id,
            generation: current.generation,
            binding: current.template.binding,
            parent_hash: current.template.prev_hash,
            parent_height: current.template.binding.parent_height,
            height: current.template.height,
            merkle_root: current.template.merkle_root,
            timestamp: current.template.timestamp,
            nbits: current.template.nbits,
            network_target: current.template.target,
            share_target,
            partition,
            created_at: now,
            mining: current.template.mining_template(),
        };
        self.next_job += 1;
        self.jobs.insert(job.clone());
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.share_target = share_target;
        }
        Ok(job)
    }

    /// The wire message for a job.
    pub fn job_message(&self, job: &Job) -> Message {
        let clean_jobs = self
            .current
            .as_ref()
            .map(|c| c.clean_jobs && c.generation == job.generation)
            .unwrap_or(false);
        Message::NewMiningJob {
            job_id: job.id,
            generation: job.generation,
            height: job.height,
            prev_hash: job.parent_hash,
            parent_height: job.parent_height,
            merkle_root: job.merkle_root,
            timestamp: job.timestamp,
            nbits: job.nbits,
            network_target: target_bytes(job.network_target),
            share_target: target_bytes(job.share_target),
            nonce_start: job.partition.start,
            nonce_end: job.partition.end,
            created_at: job.created_at,
            clean_jobs,
        }
    }

    /// Refresh the template and, if a new generation was cut, queue a fresh job
    /// for every subscribed session.
    ///
    /// Returns the sessions whose outbound queue was full: the caller disconnects
    /// them rather than growing a queue on their behalf.
    pub fn broadcast_jobs(&mut self, now: u64) -> Result<Vec<u64>, super::PoolError> {
        if !self.refresh_template(now)? {
            return Ok(Vec::new());
        }
        let max_queue = self.config.limits.max_outbound_queue;
        let subscribed: Vec<u64> = self
            .sessions
            .iter()
            .filter(|s| s.is_subscribed())
            .map(|s| s.id)
            .collect();
        let mut overflowed = Vec::new();
        for id in subscribed {
            let job = match self.next_job(id, now) {
                Ok(j) => j,
                Err(_) => continue,
            };
            let msg = self.job_message(&job);
            if let Some(s) = self.sessions.get_mut(id) {
                if s.push_outbound(msg, max_queue).is_err() {
                    overflowed.push(id);
                }
            }
        }
        Ok(overflowed)
    }
}
