//! Deterministic pool accounting (Phase 118).
//!
//! **Accounting only — never a payment.** Nothing in this module constructs,
//! signs, or sends a transaction; the wallet is not even linked into the pool
//! layer. What it produces is an exact integer record of contributed work that a
//! future payout engine could consume.
//!
//! # Integer work is the source of truth
//!
//! A share is credited the **exact** frozen work value of the target it
//! satisfied, `W(share_target) = floor(2^256 / (share_target + 1))`, from
//! [`crate::chain_work::block_work`] — the same function consensus uses for chain
//! work. No floating point value is ever stored, summed, or compared;
//! [`share_ppm`] exists purely as a display convenience and is itself computed
//! with integer division.
//!
//! # Determinism
//!
//! Every collection is a [`BTreeMap`] keyed by a canonical identity, and every
//! timestamp is supplied by the caller rather than read from a clock. Two pools
//! that see the same chain, the same configuration, and the same submissions in
//! any interleaving end at byte-identical accounting.

use std::collections::BTreeMap;

use crate::chain_work::{add_work, block_work};
use crate::u256::U256;

use super::errors::{REJECT_REASON_COUNT, RejectReason};

/// The work one share at `share_target` is worth. `None` only for a zero target,
/// which no configuration can produce (the share target is clamped to at least
/// the network target, which consensus never lets reach zero).
pub fn share_work(share_target: U256) -> Option<U256> {
    block_work(share_target)
}

/// A worker's contribution, in exact integers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkerStats {
    /// The canonical worker name.
    pub worker: String,
    /// Shares credited.
    pub accepted: u64,
    /// Shares refused, for any reason.
    pub rejected: u64,
    /// Refusals by classification, indexed by [`RejectReason::index`].
    pub by_reason: [u64; REJECT_REASON_COUNT],
    /// Refusals that were stale (the chain moved under the miner).
    pub stale: u64,
    /// Refusals that were duplicates.
    pub duplicate: u64,
    /// Network blocks this worker found and the chain accepted.
    pub blocks_found: u64,
    /// Σ exact share work.
    pub work: U256,
    /// When the last credited share arrived (unix seconds; `0` if none).
    pub last_share_time: u64,
    /// When the worker was first seen (unix seconds).
    pub first_seen: u64,
    /// How many sessions this worker has opened since accounting began.
    pub sessions: u64,
}

impl WorkerStats {
    /// A fresh record for `worker`, first seen at `now`.
    pub fn new(worker: &str, now: u64) -> WorkerStats {
        WorkerStats {
            worker: worker.to_string(),
            accepted: 0,
            rejected: 0,
            by_reason: [0u64; REJECT_REASON_COUNT],
            stale: 0,
            duplicate: 0,
            blocks_found: 0,
            work: U256::ZERO,
            last_share_time: 0,
            first_seen: now,
            sessions: 0,
        }
    }

    /// Refusals under one classification.
    pub fn rejected_as(&self, reason: RejectReason) -> u64 {
        self.by_reason[reason.index()]
    }
}

/// Pool-wide totals.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PoolTotals {
    /// Submissions seen, accepted or not.
    pub submissions: u64,
    /// Shares credited.
    pub accepted: u64,
    /// Shares refused.
    pub rejected: u64,
    /// Refusals that were stale.
    pub stale: u64,
    /// Refusals that were duplicates.
    pub duplicate: u64,
    /// Network blocks found and accepted.
    pub blocks_found: u64,
    /// Network solutions the chain refused.
    pub blocks_rejected: u64,
    /// Σ exact share work.
    pub work: U256,
}

/// The frozen [`U256`] has no `Default` (it is consensus code and is not
/// changed here), so the zero value is written out explicitly.
impl Default for PoolTotals {
    fn default() -> PoolTotals {
        PoolTotals {
            submissions: 0,
            accepted: 0,
            rejected: 0,
            stale: 0,
            duplicate: 0,
            blocks_found: 0,
            blocks_rejected: 0,
            work: U256::ZERO,
        }
    }
}

/// A network block a share produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BlockSolution {
    /// The height it occupies.
    pub height: u64,
    /// The block identity.
    pub hash: [u8; 32],
    /// The worker whose share produced it.
    pub worker: String,
    /// The job it came from.
    pub job_id: u64,
    /// The winning nonce.
    pub nonce: u64,
    /// When it was found (unix seconds).
    pub found_at: u64,
    /// Whether the chain accepted it.
    pub accepted: bool,
}

/// Per-job totals, for operators inspecting a single job's yield.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct JobTotals {
    /// Shares credited against this job.
    pub accepted: u64,
    /// Submissions refused against this job.
    pub rejected: u64,
    /// Σ exact share work credited against this job.
    pub work: U256,
}

impl Default for JobTotals {
    fn default() -> JobTotals {
        JobTotals {
            accepted: 0,
            rejected: 0,
            work: U256::ZERO,
        }
    }
}

/// One worker's slice of the accounting window.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct WorkerShare {
    /// The canonical worker name.
    pub worker: String,
    /// Its exact integer work — the authoritative value.
    pub work: U256,
    /// Its share of the pool's work in parts per million (**display only**).
    pub share_ppm: u64,
    /// Shares credited.
    pub accepted: u64,
    /// Blocks found.
    pub blocks_found: u64,
}

/// A proportional view of contributed work at one instant.
///
/// **This is accounting output, not an owed or transmitted payment.** It states
/// who contributed what work; it does not compute a balance, a debt, or a
/// transfer, and this phase never constructs a payout transaction.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AccountingSnapshot {
    /// When the snapshot was taken (unix seconds, caller-supplied).
    pub generated_at: u64,
    /// Σ exact work over every worker.
    pub total_work: U256,
    /// Per-worker slices, ordered by worker name.
    pub workers: Vec<WorkerShare>,
    /// A fixed disclaimer carried with the data.
    pub note: &'static str,
}

/// The disclaimer every snapshot carries.
pub const SNAPSHOT_NOTE: &str =
    "accounting only: contributed work, not an owed or transmitted payment";

/// `work / total` in parts per million, by integer arithmetic only.
///
/// Scales by `2^20` first (exact in `U256`), divides, then converts the ≤ `2^20`
/// result to ppm in `u128`. Both steps floor, so the value is reproducible on any
/// machine. Used for display; [`WorkerShare::work`] remains the source of truth.
pub fn share_ppm(work: U256, total: U256) -> u64 {
    if total.is_zero() {
        return 0;
    }
    let scaled = match work.checked_shl(20) {
        Some(s) => s.checked_div(total).unwrap_or(U256::ZERO),
        // Only reachable for astronomically large totals; divide the total down
        // instead so the answer stays defined rather than saturating.
        None => {
            let d = total.shr(20);
            if d.is_zero() {
                return 0;
            }
            work.checked_div(d).unwrap_or(U256::ZERO)
        }
    };
    // `scaled <= 2^20` whenever `work <= total`, so its low 128 bits are exact.
    let bytes = scaled.to_be_bytes();
    let mut v: u128 = 0;
    for b in &bytes[16..32] {
        v = (v << 8) | *b as u128;
    }
    ((v * 1_000_000) >> 20).min(u64::MAX as u128) as u64
}

/// The deterministic accounting ledger.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Accounting {
    workers: BTreeMap<String, WorkerStats>,
    totals: PoolTotals,
    blocks: Vec<BlockSolution>,
    per_job: BTreeMap<u64, JobTotals>,
    started_at: u64,
    max_workers: usize,
    max_blocks: usize,
    max_jobs_tracked: usize,
}

impl Accounting {
    /// An empty ledger.
    pub fn new(started_at: u64, max_workers: usize, max_blocks: usize) -> Accounting {
        Accounting {
            workers: BTreeMap::new(),
            totals: PoolTotals::default(),
            blocks: Vec::new(),
            per_job: BTreeMap::new(),
            started_at,
            max_workers: max_workers.max(1),
            max_blocks: max_blocks.max(1),
            max_jobs_tracked: max_workers.max(1) * 4,
        }
    }

    /// When accounting began (unix seconds).
    pub fn started_at(&self) -> u64 {
        self.started_at
    }
    /// Pool-wide totals.
    pub fn totals(&self) -> PoolTotals {
        self.totals
    }
    /// Every worker record, ordered by name.
    pub fn workers(&self) -> Vec<&WorkerStats> {
        self.workers.values().collect()
    }
    /// One worker's record.
    pub fn worker(&self, name: &str) -> Option<&WorkerStats> {
        self.workers.get(name)
    }
    /// Number of tracked workers.
    pub fn worker_count(&self) -> usize {
        self.workers.len()
    }
    /// Recorded block solutions, oldest first.
    pub fn blocks(&self) -> &[BlockSolution] {
        &self.blocks
    }
    /// Per-job totals for a live job.
    pub fn job_totals(&self, job_id: u64) -> Option<JobTotals> {
        self.per_job.get(&job_id).copied()
    }
    /// Uptime in seconds at `now`.
    pub fn uptime(&self, now: u64) -> u64 {
        now.saturating_sub(self.started_at)
    }

    /// Ensure a record exists for `worker`, bounded by `max_workers`.
    ///
    /// At the bound, a *new* name is refused rather than evicting an existing
    /// record: dropping a record would silently erase credited work, which is
    /// worse than refusing to track an unbounded number of names.
    fn entry(&mut self, worker: &str, now: u64) -> Option<&mut WorkerStats> {
        if !self.workers.contains_key(worker) && self.workers.len() >= self.max_workers {
            return None;
        }
        Some(
            self.workers
                .entry(worker.to_string())
                .or_insert_with(|| WorkerStats::new(worker, now)),
        )
    }

    /// Note that `worker` opened a session.
    pub fn note_session(&mut self, worker: &str, now: u64) {
        if let Some(w) = self.entry(worker, now) {
            w.sessions += 1;
        }
    }

    /// Credit one accepted share. Returns the worker's accepted count after it.
    pub fn credit_share(&mut self, worker: &str, job_id: u64, work: U256, now: u64) -> u64 {
        self.totals.submissions += 1;
        self.totals.accepted += 1;
        self.totals.work = add_work(self.totals.work, work);
        self.note_job(job_id, true, work);
        match self.entry(worker, now) {
            Some(w) => {
                w.accepted += 1;
                w.work = add_work(w.work, work);
                w.last_share_time = now;
                w.accepted
            }
            None => 0,
        }
    }

    /// Record one refused submission under its classification.
    pub fn record_rejection(&mut self, worker: &str, job_id: u64, reason: RejectReason, now: u64) {
        self.totals.submissions += 1;
        self.totals.rejected += 1;
        if reason.is_stale() {
            self.totals.stale += 1;
        }
        if reason == RejectReason::Duplicate {
            self.totals.duplicate += 1;
        }
        self.note_job(job_id, false, U256::ZERO);
        if let Some(w) = self.entry(worker, now) {
            w.rejected += 1;
            w.by_reason[reason.index()] += 1;
            if reason.is_stale() {
                w.stale += 1;
            }
            if reason == RejectReason::Duplicate {
                w.duplicate += 1;
            }
        }
    }

    /// Record a network solution and whether the chain accepted it.
    pub fn record_block(&mut self, solution: BlockSolution) {
        if solution.accepted {
            self.totals.blocks_found += 1;
            let worker = solution.worker.clone();
            let at = solution.found_at;
            if let Some(w) = self.entry(&worker, at) {
                w.blocks_found += 1;
            }
        } else {
            self.totals.blocks_rejected += 1;
        }
        self.blocks.push(solution);
        // Bounded history: the oldest record is dropped, never the totals.
        while self.blocks.len() > self.max_blocks {
            self.blocks.remove(0);
        }
    }

    fn note_job(&mut self, job_id: u64, accepted: bool, work: U256) {
        let e = self.per_job.entry(job_id).or_default();
        if accepted {
            e.accepted += 1;
            e.work = add_work(e.work, work);
        } else {
            e.rejected += 1;
        }
        while self.per_job.len() > self.max_jobs_tracked {
            let oldest = match self.per_job.keys().next().copied() {
                Some(k) => k,
                None => break,
            };
            self.per_job.remove(&oldest);
        }
    }

    /// A proportional snapshot at `now`.
    pub fn snapshot(&self, now: u64) -> AccountingSnapshot {
        let total = self.totals.work;
        let workers = self
            .workers
            .values()
            .map(|w| WorkerShare {
                worker: w.worker.clone(),
                work: w.work,
                share_ppm: share_ppm(w.work, total),
                accepted: w.accepted,
                blocks_found: w.blocks_found,
            })
            .collect();
        AccountingSnapshot {
            generated_at: now,
            total_work: total,
            workers,
            note: SNAPSHOT_NOTE,
        }
    }

    // -- restoration -------------------------------------------------------

    /// Rebuild a ledger from stored parts (used by [`super::store`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_parts(
        workers: BTreeMap<String, WorkerStats>,
        totals: PoolTotals,
        blocks: Vec<BlockSolution>,
        started_at: u64,
        max_workers: usize,
        max_blocks: usize,
    ) -> Accounting {
        Accounting {
            workers,
            totals,
            blocks,
            per_job: BTreeMap::new(),
            started_at,
            max_workers: max_workers.max(1),
            max_blocks: max_blocks.max(1),
            max_jobs_tracked: max_workers.max(1) * 4,
        }
    }

    /// The parts the store writes.
    pub(crate) fn parts(&self) -> (&BTreeMap<String, WorkerStats>, PoolTotals, &[BlockSolution]) {
        (&self.workers, self.totals, &self.blocks)
    }
}
