//! Share validation and network-block submission (Phase 118).
//!
//! # The pipeline
//!
//! Every submission runs the same ordered gate, and nothing a miner sends is
//! trusted except the 64-bit nonce itself:
//!
//! 1. the server is running;
//! 2. the session exists, is authorized, and is subscribed;
//! 3. the echoed partition is the session's own;
//! 4. the job exists **and belongs to that session**;
//! 5. the job has not outlived its lifetime;
//! 6. the job's template still describes the current chain and mempool;
//! 7. the nonce lies inside the session's assigned partition;
//! 8. `(job, nonce)` has not been submitted before — the duplicate gate runs
//!    **before** any accounting credit, and before the hash is even computed, so
//!    a replay costs the server nothing;
//! 9. the candidate header is rebuilt from the job and hashed with the **frozen**
//!    [`header_pow_hash`](crate::block_validation::header_pow_hash) — a
//!    miner-supplied digest is never accepted, because the protocol has no field
//!    to supply one in;
//! 10. the digest is compared against the assigned share target with the frozen
//!     integer comparison ([`hash_meets_target`]) — no floating point anywhere;
//! 11. the share is credited its exact integer work;
//! 12. if the digest also meets the **network** target, the full block is
//!     assembled from the same Phase-114 template and submitted through
//!     [`submit_template_if_current`] — the existing staleness-checked connection
//!     path, the same one a locally mined block takes.
//!
//! A stale share never reaches step 12, so it can never move the chain.

use crate::block_template::{MineError, TemplateError, submit_template_if_current};
use crate::econ_chain::{ChainIntegrationError, ConnectOutcome};
use crate::pow_compare::hash_meets_target;
use crate::u256::U256;

use super::accounting::{BlockSolution, share_work};
use super::errors::PoolError;
use super::jobs::JobId;
use super::{Pool, RejectReason};

/// What an accepted submission produced.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ShareOutcome {
    /// A valid share below the network target.
    Share {
        /// The exact integer work credited.
        work: U256,
        /// The worker's accepted-share count after this share.
        accepted: u64,
    },
    /// A valid share that also met the network target and was connected.
    Block {
        /// The exact integer work credited.
        work: U256,
        /// The worker's accepted-share count after this share.
        accepted: u64,
        /// The height the block occupies.
        height: u64,
        /// The block identity.
        hash: [u8; 32],
        /// What the chain did with it.
        outcome: ConnectOutcome,
    },
    /// A valid share that met the network target, but whose block the chain
    /// refused. **The share still counts** — the miner did the work.
    BlockRefused {
        /// The exact integer work credited.
        work: U256,
        /// The worker's accepted-share count after this share.
        accepted: u64,
        /// A fixed classification of the refusal (never a path).
        reason: &'static str,
    },
}

/// A coarse, path-free label for a chain refusal. Only the variant name is used,
/// so no inner string — which could carry a path — can escape.
pub fn chain_reject_label(e: &ChainIntegrationError) -> &'static str {
    match e {
        ChainIntegrationError::LockContention(_) => "lock contention",
        // A DIFFERENT LABEL, because it is a different fact: this one does not
        // mean another process has the chain. The inner string can name a
        // path, so as everywhere in this function only the label escapes.
        ChainIntegrationError::ChainLockUnavailable(_) => "chain lock unavailable",
        // The inner string names a store path; only this label escapes.
        ChainIntegrationError::WouldModifyReadOnly(_) => "read-only open would modify",
        ChainIntegrationError::InvalidHeader(_) => "invalid header",
        ChainIntegrationError::DeferredHeader => "header deferred",
        ChainIntegrationError::UnknownParent { .. } => "unknown parent",
        ChainIntegrationError::DuplicateHeader { .. } => "duplicate header",
        ChainIntegrationError::UnknownHeader { .. } => "unknown header",
        ChainIntegrationError::MissingBody { .. } => "missing body",
        ChainIntegrationError::MerkleMismatch { .. } => "merkle mismatch",
        ChainIntegrationError::EconomicallyInvalidBody { .. } => "economically invalid body",
        ChainIntegrationError::IncompletePreferredBranch => "incomplete branch",
        ChainIntegrationError::TipLinkageCorrupt => "tip linkage corrupt",
        ChainIntegrationError::MissingBranchBlock { .. } => "missing branch block",
        ChainIntegrationError::StorageInconsistency(_) => "storage inconsistency",
        ChainIntegrationError::ReorgFailure(_) => "reorganization failed",
        ChainIntegrationError::Storage(_) => "storage error",
        ChainIntegrationError::EconStorage(_) => "storage error",
        ChainIntegrationError::BodyStorage(_) => "storage error",
        ChainIntegrationError::Genesis(_) => "genesis error",
        ChainIntegrationError::ReplayMismatch(_) => "replay mismatch",
        ChainIntegrationError::ReorgCommit(_) => "storage error",
    }
}

impl Pool {
    /// Validate and account for one submitted nonce.
    ///
    /// Refusals are recorded against the worker under their classification before
    /// the error is returned, so accounting and the client's answer can never
    /// disagree about what happened.
    pub fn submit_share(
        &mut self,
        session_id: u64,
        job_id: JobId,
        partition: u32,
        nonce: u64,
        now: u64,
    ) -> Result<ShareOutcome, PoolError> {
        let worker = self
            .sessions
            .get(session_id)
            .and_then(|s| s.worker.clone())
            .unwrap_or_default();
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.submissions = s.submissions.saturating_add(1);
            s.last_activity = now;
        }
        let result = self.validate_share(session_id, job_id, partition, nonce, now);
        match &result {
            Ok(_) => {}
            Err(e) => {
                if !worker.is_empty() {
                    self.accounting
                        .record_rejection(&worker, job_id, e.reason(), now);
                }
            }
        }
        result
    }

    /// The gate itself. Split out so [`Pool::submit_share`] can account for every
    /// exit uniformly.
    fn validate_share(
        &mut self,
        session_id: u64,
        job_id: JobId,
        partition: u32,
        nonce: u64,
        now: u64,
    ) -> Result<ShareOutcome, PoolError> {
        if self.is_stopping() {
            return Err(PoolError::ShuttingDown);
        }

        // 2–3: the session, and the partition it claims.
        let (worker, own_partition) = match self.sessions.get(session_id) {
            None => return Err(PoolError::UnknownSession { id: session_id }),
            Some(s) if !s.is_authorized() => return Err(PoolError::Unauthorized),
            Some(s) => match (&s.worker, s.partition) {
                (Some(w), Some(p)) => (w.clone(), p),
                _ => return Err(PoolError::NotSubscribed),
            },
        };
        if partition != own_partition.index {
            return Err(PoolError::InvalidNonceRange {
                nonce,
                start: own_partition.start,
                end: own_partition.end,
            });
        }

        // 4: the job, bound to this session.
        let lifetime = self.config.limits.job_lifetime.as_secs().max(1);
        let binding_now = self.state_binding();
        let (generation, share_target, network_target, mining, job_partition) =
            match self.jobs.get(job_id) {
                None => {
                    return Err(if self.jobs.is_retired(job_id) {
                        PoolError::ExpiredJob { job_id }
                    } else {
                        PoolError::UnknownJob { job_id }
                    });
                }
                Some(j) => {
                    if j.session != session_id {
                        return Err(PoolError::UnknownJob { job_id });
                    }
                    // 5–6: lifetime, then staleness.
                    if j.is_expired(now, lifetime) {
                        return Err(PoolError::ExpiredJob { job_id });
                    }
                    if j.is_stale(&binding_now) {
                        return Err(PoolError::StaleJob { job_id });
                    }
                    (
                        j.generation,
                        j.share_target,
                        j.network_target,
                        j.mining,
                        j.partition,
                    )
                }
            };

        // 7: the nonce must be inside the assigned partition.
        if !job_partition.contains(nonce) {
            return Err(PoolError::InvalidNonceRange {
                nonce,
                start: job_partition.start,
                end: job_partition.end,
            });
        }

        // 8: the duplicate gate, before any work is done or credited.
        self.jobs.record_nonce(job_id, nonce)?;

        // 9–10: the frozen hash, then the frozen integer comparison.
        let digest = mining.pow_hash(nonce);
        if !hash_meets_target(&digest, share_target) {
            return Err(PoolError::ShareBelowTarget { job_id, nonce });
        }

        // 11: credit the exact integer work of the target it satisfied.
        let work = share_work(share_target).unwrap_or(U256::ZERO);
        let accepted = self.accounting.credit_share(&worker, job_id, work, now);
        if let Some(s) = self.sessions.get_mut(session_id) {
            s.accepted = s.accepted.saturating_add(1);
        }
        if !hash_meets_target(&digest, network_target) {
            return Ok(ShareOutcome::Share { work, accepted });
        }

        // 12: a network solution — assemble from the same template and submit
        // through the existing staleness-checked path.
        self.submit_solution(job_id, generation, nonce, &worker, work, accepted, now)
    }

    /// Turn a network-target nonce into a block and hand it to the chain.
    #[allow(clippy::too_many_arguments)]
    fn submit_solution(
        &mut self,
        job_id: JobId,
        generation: u64,
        nonce: u64,
        worker: &str,
        work: U256,
        accepted: u64,
        now: u64,
    ) -> Result<ShareOutcome, PoolError> {
        let template = match &self.current {
            Some(c) if c.generation == generation => c.template.clone(),
            // The job's generation is gone: the solution is stale and must not be
            // submitted. The share itself was already credited.
            _ => {
                return Ok(ShareOutcome::BlockRefused {
                    work,
                    accepted,
                    reason: "stale template",
                });
            }
        };
        let mined = match template.assemble(nonce) {
            Some(m) => m,
            // The digest met the network target a moment ago; if assembly's own
            // re-verification disagrees, the submission is refused rather than
            // forced through.
            None => return Err(PoolError::InvalidPow { job_id, nonce }),
        };
        let height = mined.header.height;
        let hash = mined.hash;
        let outcome = submit_template_if_current(
            &mut self.node.chain,
            &mut self.node.mempool,
            &template,
            &mined,
        );
        match outcome {
            Ok(outcome) => {
                self.accounting.record_block(BlockSolution {
                    height,
                    hash,
                    worker: worker.to_string(),
                    job_id,
                    nonce,
                    found_at: now,
                    accepted: true,
                });
                // The tip moved: the next request rebuilds the template, and every
                // outstanding job is stale by binding.
                Ok(ShareOutcome::Block {
                    work,
                    accepted,
                    height,
                    hash,
                    outcome,
                })
            }
            Err(e) => {
                let reason = match &e {
                    MineError::Template(TemplateError::Stale { .. }) => "stale template",
                    MineError::Template(_) => "template error",
                    MineError::Chain(c) => chain_reject_label(c),
                    MineError::Exhausted { .. } | MineError::Interrupted { .. } => "not mined",
                };
                self.accounting.record_block(BlockSolution {
                    height,
                    hash,
                    worker: worker.to_string(),
                    job_id,
                    nonce,
                    found_at: now,
                    accepted: false,
                });
                Ok(ShareOutcome::BlockRefused {
                    work,
                    accepted,
                    reason,
                })
            }
        }
    }
}

/// The classification a client is told for an outcome that is not an error.
pub fn outcome_reason(outcome: &ShareOutcome) -> Option<RejectReason> {
    match outcome {
        ShareOutcome::BlockRefused { .. } => Some(RejectReason::BlockRejected),
        _ => None,
    }
}
