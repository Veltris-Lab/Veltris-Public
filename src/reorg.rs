//! Deterministic chain reorganization driver (Phase 107).
//!
//! **Coordination only — no consensus rule changes.** This module drives a switch
//! from the active economic chain to a higher-work competing branch by *reusing*
//! the already-frozen pieces:
//!
//! - **fork choice** — greatest cumulative proof-of-work, via
//!   [`crate::chain_work`] over each block's target ([`crate::compact_target`]);
//! - **disconnect** — the persisted per-block undo records, via
//!   [`crate::econ_store::EconStore::disconnect`] (it never reconstructs historical
//!   state);
//! - **connect** — full economic validation, via
//!   [`crate::econ_block::validate_economic_block`];
//! - **persistence** — every step is an atomic [`crate::econ_store`] commit.
//!
//! It changes nothing about the frozen header, serialization, `txid`/`wtxid`, the
//! Merkle algorithm, authorization, the UTXO semantics, the subsidy/issuance logic,
//! or the persistent storage format.
//!
//! # Model
//!
//! A branch is a height-contiguous list of [`EconBlock`]s (`height 1..n`, sharing
//! the fixed genesis at height 0). The common ancestor of two branches is the last
//! height at which their headers are byte-identical. A reorg disconnects the active
//! blocks above the common ancestor, then connects the candidate blocks above it.
//!
//! # Atomicity & recovery
//!
//! Each disconnect/connect is a Phase-106 atomic commit, so the persisted state is
//! always the complete result of some prefix of the reorg — never a half-written
//! block. If a candidate block fails validation, the driver **rolls back**:
//! it unwinds the candidate blocks it connected and reconnects the original branch,
//! leaving the node exactly on the original chain (fail closed). Because the driver
//! disconnects from the *store's current height* down to the common ancestor using
//! the store's own undo window, it is **resumable after a crash**: re-invoking
//! [`reorganize`] with the same branch definitions completes an interrupted reorg
//! from whatever committed height the store is at.

use crate::block_body::BlockBody;
use crate::chain_work::{add_work, block_work};
use crate::compact_target::decode_compact_target;
use crate::econ_block::{EconBlockError, validate_economic_block};
use crate::econ_store::{
    EconStore, EconStoreError, ReplayedState, replay_economic_state, verify_replay_equivalence,
};
use crate::header::CanonicalHeader;
use crate::u256::U256;
use crate::utxo::UtxoSet;

/// One economic block: its frozen header (height, `merkle_root`, and — with the
/// network magic — its PoW) and its body. The header's `nbits` gives the block's
/// work for fork choice.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EconBlock {
    /// The frozen 92-byte header.
    pub header: CanonicalHeader,
    /// The economic block body.
    pub body: BlockBody,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Why a reorganization failed. State never advances past the last atomic commit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReorgError {
    /// The two branches share no common ancestor, or the store is below it, or a
    /// branch is not height-contiguous — ancestry could not be established.
    MissingAncestor,
    /// The reorg would disconnect deeper than the retained undo window (spec §12);
    /// a reorg this deep requires re-sync from an archival source.
    MissingUndo { needed: u64, available: u64 },
    /// A candidate block failed economic validation; the whole branch is rejected
    /// and the node is rolled back to the original chain.
    InvalidReplacementBlock { height: u64, source: EconBlockError },
    /// The candidate branch does not have strictly greater cumulative work (used by
    /// [`require_reorganize`]; [`reorganize`] reports this as
    /// [`ReorgOutcome::NoChange`] instead).
    InsufficientWork { active: U256, candidate: U256 },
    /// A persistence operation failed.
    Storage(EconStoreError),
    /// A rollback/recovery could not complete — the node may be mid-reorg (this
    /// should not happen for valid original blocks; surfaced rather than hidden).
    InterruptedReorg(String),
    /// The post-reorg state did not match a fresh replay of the winning branch (a
    /// determinism guard; must never fire).
    ReplayMismatch(String),
    /// A block's target/`nbits` could not be decoded, or its work is unrepresentable.
    WorkComputation(String),
}

impl From<EconStoreError> for ReorgError {
    fn from(e: EconStoreError) -> ReorgError {
        ReorgError::Storage(e)
    }
}

impl core::fmt::Display for ReorgError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReorgError::MissingAncestor => write!(f, "no common ancestor"),
            ReorgError::MissingUndo { needed, available } => {
                write!(
                    f,
                    "reorg too deep: need {needed} undo records, have {available}"
                )
            }
            ReorgError::InvalidReplacementBlock { height, source } => {
                write!(f, "invalid replacement block at height {height}: {source}")
            }
            ReorgError::InsufficientWork { .. } => {
                write!(f, "candidate branch has insufficient cumulative work")
            }
            ReorgError::Storage(e) => write!(f, "storage failure: {e}"),
            ReorgError::InterruptedReorg(m) => write!(f, "interrupted reorg: {m}"),
            ReorgError::ReplayMismatch(m) => write!(f, "replay mismatch: {m}"),
            ReorgError::WorkComputation(m) => write!(f, "work computation: {m}"),
        }
    }
}

impl std::error::Error for ReorgError {}

// ---------------------------------------------------------------------------
// Fork choice & ancestry (frozen rules reused)
// ---------------------------------------------------------------------------

/// The proof-of-work of a single block, from its header's target (spec §8),
/// reusing the frozen [`crate::chain_work`] / [`crate::compact_target`] logic.
pub fn header_work(header: &CanonicalHeader, pow_limit: U256) -> Result<U256, ReorgError> {
    let target = decode_compact_target(header.nbits, pow_limit)
        .map_err(|e| ReorgError::WorkComputation(format!("{e:?}")))?;
    block_work(target).ok_or_else(|| ReorgError::WorkComputation("unrepresentable work".into()))
}

/// Cumulative work of a branch (saturating sum, spec §8, §12).
pub fn branch_work(blocks: &[EconBlock], pow_limit: U256) -> Result<U256, ReorgError> {
    let mut total = U256::ZERO;
    for blk in blocks {
        total = add_work(total, header_work(&blk.header, pow_limit)?);
    }
    Ok(total)
}

/// The number of leading blocks two branches share (byte-identical headers).
fn common_prefix_len(a: &[EconBlock], b: &[EconBlock]) -> usize {
    let mut i = 0;
    while i < a.len() && i < b.len() && a[i].header == b[i].header {
        i += 1;
    }
    i
}

/// The height of the common ancestor of two branches (0 = genesis).
fn common_ancestor_height(a: &[EconBlock], b: &[EconBlock]) -> u64 {
    let p = common_prefix_len(a, b);
    if p == 0 { 0 } else { a[p - 1].header.height }
}

/// Reject a branch whose heights are not `1, 2, 3, …` contiguous.
fn check_contiguous(blocks: &[EconBlock]) -> Result<(), ReorgError> {
    for (i, blk) in blocks.iter().enumerate() {
        if blk.header.height != (i as u64) + 1 {
            return Err(ReorgError::MissingAncestor);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Outcome
// ---------------------------------------------------------------------------

/// The result of a reorganization attempt.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ReorgOutcome {
    /// The candidate did not have greater cumulative work; the active chain stands.
    NoChange {
        active_work: U256,
        candidate_work: U256,
    },
    /// The node switched to the candidate branch.
    Switched {
        /// Height of the common ancestor the reorg pivoted on.
        common_ancestor_height: u64,
        /// Number of blocks disconnected from the old branch.
        disconnected: u64,
        /// Number of blocks connected from the new branch.
        connected: u64,
        /// The new tip height.
        new_height: u64,
    },
}

// ---------------------------------------------------------------------------
// Connect / disconnect primitives
// ---------------------------------------------------------------------------

/// Connect every block of `blocks` (assumed already above the current tip) via full
/// economic validation. On the first validation failure, **self-unwinds** the
/// blocks it connected (disconnecting back to the starting height) and returns the
/// error, so the caller sees the store at the height it started from.
fn connect_range(
    store: &mut EconStore,
    blocks: &[&EconBlock],
    chain_id: u32,
) -> Result<(), ReorgError> {
    let mut connected = 0u64;
    for blk in blocks {
        match validate_economic_block(
            store.utxos(),
            &blk.header,
            &blk.body,
            chain_id,
            store.cumulative_issuance(),
        ) {
            Ok(o) => {
                store.connect(
                    o.child,
                    o.undo,
                    o.net_issuance,
                    blk.header.height,
                    o.cumulative_issuance_after,
                )?;
                connected += 1;
            }
            Err(source) => {
                // Unwind the blocks we connected in this call, back to the start.
                for _ in 0..connected {
                    store.disconnect()?;
                }
                return Err(ReorgError::InvalidReplacementBlock {
                    height: blk.header.height,
                    source,
                });
            }
        }
    }
    Ok(())
}

/// Drive the store from its current height down to `ancestor_height` (via persisted
/// undo), then connect `target`'s blocks above the ancestor. On a candidate failure,
/// reconnect `rollback` (the original suffix) so the node ends on the original
/// chain. Returns `(disconnected, connected)`.
fn switch_to(
    store: &mut EconStore,
    target: &[EconBlock],
    ancestor_height: u64,
    chain_id: u32,
    rollback: Option<&[EconBlock]>,
) -> Result<(u64, u64), ReorgError> {
    let start = store.height();
    let depth = start
        .checked_sub(ancestor_height)
        .ok_or(ReorgError::MissingAncestor)?;
    let available = store.snapshot().undos().len() as u64;
    if depth > available {
        return Err(ReorgError::MissingUndo {
            needed: depth,
            available,
        });
    }
    // Disconnect down to the common ancestor using only persisted undo.
    for _ in 0..depth {
        store.disconnect()?;
    }
    let to_connect: Vec<&EconBlock> = target
        .iter()
        .filter(|b| b.header.height > ancestor_height)
        .collect();
    match connect_range(store, &to_connect, chain_id) {
        Ok(()) => Ok((depth, to_connect.len() as u64)),
        Err(e) => {
            // connect_range unwound itself back to the ancestor; restore the
            // original branch so the node ends exactly on the original chain.
            if let Some(rb) = rollback {
                let rb_connect: Vec<&EconBlock> = rb
                    .iter()
                    .filter(|b| b.header.height > ancestor_height)
                    .collect();
                connect_range(store, &rb_connect, chain_id).map_err(|re| {
                    ReorgError::InterruptedReorg(format!(
                        "rollback of the original chain failed: {re}"
                    ))
                })?;
            }
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------
// Public driver
// ---------------------------------------------------------------------------

/// Consider switching the node from the `active` branch to a `candidate` branch,
/// applying the frozen greatest-cumulative-work fork-choice rule. If the candidate
/// is not strictly heavier, returns [`ReorgOutcome::NoChange`] (a no-op reorg).
///
/// Preconditions: the store's committed state is the tip of `active` (or, after an
/// interrupted reorg, any height between the common ancestor and either tip — the
/// driver disconnects from the store's actual height, so re-invoking this completes
/// a crashed reorg). Both branches must be height-contiguous from 1 and share the
/// genesis.
///
/// Atomic: on a candidate-validation failure the node is rolled back to the original
/// chain. On success the persisted state equals a full replay of the candidate.
pub fn reorganize(
    store: &mut EconStore,
    active: &[EconBlock],
    candidate: &[EconBlock],
    chain_id: u32,
    pow_limit: U256,
) -> Result<ReorgOutcome, ReorgError> {
    check_contiguous(active)?;
    check_contiguous(candidate)?;
    let active_work = branch_work(active, pow_limit)?;
    let candidate_work = branch_work(candidate, pow_limit)?;
    // Frozen fork choice: strictly greater work wins; ties keep the active chain
    // (first-seen). No checkpoints, no trusted peers, no manual overrides.
    if candidate_work <= active_work {
        return Ok(ReorgOutcome::NoChange {
            active_work,
            candidate_work,
        });
    }
    let hc = common_ancestor_height(active, candidate);
    let (disconnected, connected) = switch_to(store, candidate, hc, chain_id, Some(active))?;
    Ok(ReorgOutcome::Switched {
        common_ancestor_height: hc,
        disconnected,
        connected,
        new_height: store.height(),
    })
}

/// Like [`reorganize`], but returns [`ReorgError::InsufficientWork`] instead of a
/// [`ReorgOutcome::NoChange`] when the candidate is not strictly heavier — for
/// callers that treat a non-switch as an error.
pub fn require_reorganize(
    store: &mut EconStore,
    active: &[EconBlock],
    candidate: &[EconBlock],
    chain_id: u32,
    pow_limit: U256,
) -> Result<ReorgOutcome, ReorgError> {
    match reorganize(store, active, candidate, chain_id, pow_limit)? {
        ReorgOutcome::NoChange {
            active_work,
            candidate_work,
        } => Err(ReorgError::InsufficientWork {
            active: active_work,
            candidate: candidate_work,
        }),
        switched => Ok(switched),
    }
}

// ---------------------------------------------------------------------------
// Replay-equivalence verification (property check)
// ---------------------------------------------------------------------------

/// Verify that the store's state equals a fresh replay of `winner` from
/// `genesis_utxos` — the property `replay(best chain) == state(after reorg)`.
pub fn verify_reorg_equivalence(
    store: &EconStore,
    winner: &[EconBlock],
    genesis_utxos: &UtxoSet,
    chain_id: u32,
) -> Result<(), ReorgError> {
    let pairs: Vec<(CanonicalHeader, BlockBody)> = winner
        .iter()
        .map(|b| (b.header.clone(), b.body.clone()))
        .collect();
    let replayed: ReplayedState = replay_economic_state(genesis_utxos.clone(), &pairs, chain_id)
        .map_err(|e| ReorgError::ReplayMismatch(format!("replay failed: {e}")))?;
    verify_replay_equivalence(store.snapshot(), &replayed)
        .map_err(|e| ReorgError::ReplayMismatch(format!("{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authorization::{TxSighashCache, pubkey_hash, sighash};
    use crate::block_body::{SEQUENCE_FINAL, TX_VERSION, Transaction, TxInput, TxOutput};
    use crate::compact_target::encode_compact_target;
    use crate::econ_block::block_subsidy;
    use crate::utxo::{OutPoint, Utxo};
    use ed25519_dalek::{Signer, SigningKey};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const CHAIN_ID: u32 = 0x564C_5454;
    const POW_LIMIT: U256 = U256::pow2(255);
    const SUBSIDY0: u64 = 10_000_000_000;

    fn easy_nbits() -> u32 {
        encode_compact_target(U256::pow2(254)).unwrap()
    }
    fn hard_nbits() -> u32 {
        // A much harder target ⇒ vastly more per-block work.
        encode_compact_target(U256::pow2(100)).unwrap()
    }

    fn tmp(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vltr_reorg_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("econ-state.dat")
    }

    fn out(amount: u64, pkh_byte: u8) -> TxOutput {
        TxOutput {
            amount,
            output_type: 0,
            pkh: [pkh_byte; 32],
        }
    }

    /// A coinbase-only block at `height`, tagged (to differentiate branches), with
    /// the given target difficulty.
    fn cb_block(height: u64, tag: [u8; 24], nbits: u32) -> EconBlock {
        let body = BlockBody {
            transactions: vec![Transaction::new_coinbase(
                height,
                tag,
                vec![out(block_subsidy(height), 0xC0)],
            )],
        };
        let header = CanonicalHeader {
            height,
            prev_hash: [0u8; 32],
            merkle_root: body.merkle_root(),
            timestamp: 0,
            nbits,
            nonce: 0,
        };
        EconBlock { header, body }
    }

    /// A branch with `common` shared blocks (tag 0) then `extra` divergent blocks
    /// tagged by `branch_id`, all at `nbits` difficulty.
    fn branch(common: usize, extra: usize, branch_id: u8, nbits: u32) -> Vec<EconBlock> {
        let mut v = Vec::new();
        for h in 1..=common {
            v.push(cb_block(h as u64, [0u8; 24], nbits));
        }
        for h in (common + 1)..=(common + extra) {
            let mut tag = [0u8; 24];
            tag[0] = branch_id;
            tag[1] = h as u8;
            v.push(cb_block(h as u64, tag, nbits));
        }
        v
    }

    /// Build an active chain in a fresh store by connecting each block.
    fn build_active(store: &mut EconStore, blocks: &[EconBlock], chain_id: u32) {
        for blk in blocks {
            let o = validate_economic_block(
                store.utxos(),
                &blk.header,
                &blk.body,
                chain_id,
                store.cumulative_issuance(),
            )
            .expect("active block validates");
            store
                .connect(
                    o.child,
                    o.undo,
                    o.net_issuance,
                    blk.header.height,
                    o.cumulative_issuance_after,
                )
                .expect("connect commits");
        }
    }

    // ---- fork choice / ancestry units ----

    #[test]
    fn common_ancestor_cases() {
        let a = branch(2, 1, 1, easy_nbits()); // heights 1,2 shared; 3 = A
        let b = branch(2, 3, 2, easy_nbits()); // heights 1,2 shared; 3,4,5 = B
        assert_eq!(common_ancestor_height(&a, &b), 2);
        // Identical branches → ancestor is the tip.
        assert_eq!(common_ancestor_height(&a, &a), 3);
        // Shorter fork that is a prefix.
        let short = branch(2, 0, 0, easy_nbits());
        assert_eq!(common_ancestor_height(&short, &a), 2);
        // Diverge from genesis.
        let x = branch(0, 2, 1, easy_nbits());
        let y = branch(0, 2, 2, easy_nbits());
        assert_eq!(common_ancestor_height(&x, &y), 0);
    }

    // ---- positive reorgs ----

    #[test]
    fn no_op_reorg_when_candidate_not_heavier() {
        let path = tmp("noop");
        let a = branch(2, 2, 1, easy_nbits()); // length 4
        let b = branch(2, 1, 2, easy_nbits()); // length 3, lighter
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(r, ReorgOutcome::NoChange { .. }));
        assert_eq!(store.height(), 4); // unchanged
        verify_reorg_equivalence(&store, &a, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn equal_work_is_a_no_op_first_seen() {
        let path = tmp("equal");
        let a = branch(2, 2, 1, easy_nbits());
        let b = branch(2, 2, 2, easy_nbits()); // same length ⇒ equal work
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(r, ReorgOutcome::NoChange { .. }));
        assert_eq!(store.height(), 4);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn one_block_reorg() {
        let path = tmp("one");
        let a = branch(2, 1, 1, easy_nbits()); // length 3
        let b = branch(2, 2, 2, easy_nbits()); // length 4, heavier
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert_eq!(
            r,
            ReorgOutcome::Switched {
                common_ancestor_height: 2,
                disconnected: 1,
                connected: 2,
                new_height: 4,
            }
        );
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn multiple_block_reorg() {
        let path = tmp("multi");
        let a = branch(3, 2, 1, easy_nbits()); // length 5
        let b = branch(3, 5, 2, easy_nbits()); // length 8, heavier
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(
            r,
            ReorgOutcome::Switched {
                common_ancestor_height: 3,
                disconnected: 2,
                connected: 5,
                new_height: 8,
            }
        ));
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        assert_eq!(store.cumulative_issuance(), 8 * SUBSIDY0);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn deep_reorg_from_genesis() {
        let path = tmp("deep");
        let a = branch(0, 4, 1, easy_nbits()); // diverge at genesis, length 4
        let b = branch(0, 6, 2, easy_nbits()); // diverge at genesis, length 6
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(
            r,
            ReorgOutcome::Switched {
                common_ancestor_height: 0,
                disconnected: 4,
                connected: 6,
                ..
            }
        ));
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn heavier_shorter_branch_wins() {
        // A short branch of hard blocks outweighs a long branch of easy blocks.
        let path = tmp("heavy");
        let a = branch(1, 4, 1, easy_nbits()); // length 5, easy
        let b = branch(1, 1, 2, hard_nbits()); // length 2, but block 2 is hard
        assert!(branch_work(&b, POW_LIMIT).unwrap() > branch_work(&a, POW_LIMIT).unwrap());
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(r, ReorgOutcome::Switched { new_height: 2, .. }));
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn restart_after_successful_reorg() {
        let path = tmp("restart");
        let a = branch(2, 1, 1, easy_nbits());
        let b = branch(2, 3, 2, easy_nbits());
        {
            let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
            build_active(&mut store, &a, CHAIN_ID);
            reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        }
        // Reopen from disk: must be on branch B.
        let store = EconStore::open(&path).unwrap();
        assert_eq!(store.height(), 5);
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- reorg with spends (exercises undo restore) ----

    #[test]
    fn reorg_with_spend_restores_utxos_exactly() {
        // Genesis holds a spendable coin. Branch A spends it; branch B (heavier)
        // does not. Reorg A→B must restore the coin.
        let path = tmp("spend");
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let op = OutPoint::new([0x22u8; 32], 0);
        let genesis = UtxoSet::from_entries([(
            op,
            Utxo {
                amount: 1000,
                output_type: 0,
                pkh: pubkey_hash(&sk.verifying_key().to_bytes()),
                height_created: 0,
                is_coinbase: false,
            },
        )]);
        // Branch A block 1: coinbase + a spend of the genesis coin.
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut pay = Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: [0x22u8; 32],
                prev_index: 0,
                pubkey: pk,
                signature: [0u8; 64],
                sequence: SEQUENCE_FINAL,
            }],
            outputs: vec![out(900, 0x55)],
            locktime: 0,
        };
        let cache = TxSighashCache::new(&pay);
        let sh = sighash(&pay, &cache, 0, 1000, 0, &pkh, CHAIN_ID);
        pay.inputs[0].signature = sk.sign(&sh).to_bytes();
        let a1_body = BlockBody {
            transactions: vec![
                Transaction::new_coinbase(1, [1u8; 24], vec![out(SUBSIDY0 + 100, 0xC0)]),
                pay,
            ],
        };
        let a1 = EconBlock {
            header: CanonicalHeader {
                height: 1,
                prev_hash: [0u8; 32],
                merkle_root: a1_body.merkle_root(),
                timestamp: 0,
                nbits: easy_nbits(),
                nonce: 0,
            },
            body: a1_body,
        };
        let a = vec![a1];
        // Branch B: two coinbase-only blocks (heavier by length), never spends the coin.
        let b = vec![
            cb_block(1, [2u8; 24], easy_nbits()),
            cb_block(2, [2u8; 24], easy_nbits()),
        ];

        let mut store = EconStore::create(&path, genesis.clone()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        assert!(!store.utxos().contains(&op)); // coin spent on A

        reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(store.utxos().contains(&op)); // coin restored on B
        assert_eq!(store.utxos().get(&op).unwrap().amount, 1000);
        verify_reorg_equivalence(&store, &b, &genesis, CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- negative ----

    #[test]
    fn invalid_replacement_block_rolls_back_to_original() {
        let path = tmp("invalid");
        let a = branch(1, 2, 1, easy_nbits()); // length 3
        // Candidate diverges at height 1 and is LONGER (heavier), but its block 2
        // over-claims the reward (invalid).
        let mut bad2 = cb_block(2, [9u8; 24], easy_nbits());
        bad2.body.transactions[0] =
            Transaction::new_coinbase(2, [9u8; 24], vec![out(SUBSIDY0 + 1, 0xC0)]); // > subsidy
        bad2.header.merkle_root = bad2.body.merkle_root();
        let b = vec![
            cb_block(1, [9u8; 24], easy_nbits()),
            bad2,
            cb_block(3, [9u8; 24], easy_nbits()),
            cb_block(4, [9u8; 24], easy_nbits()),
        ];
        assert!(branch_work(&b, POW_LIMIT).unwrap() > branch_work(&a, POW_LIMIT).unwrap());

        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        let before = store.snapshot().state_commitment();

        let e = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap_err();
        assert!(matches!(
            e,
            ReorgError::InvalidReplacementBlock { height: 2, .. }
        ));
        // Rolled back to the original chain exactly.
        assert_eq!(store.height(), 3);
        assert_eq!(store.snapshot().state_commitment(), before);
        verify_reorg_equivalence(&store, &a, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn insufficient_work_is_an_error_for_require_variant() {
        let path = tmp("insuf");
        let a = branch(1, 3, 1, easy_nbits()); // length 4
        let b = branch(1, 1, 2, easy_nbits()); // length 2, lighter
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        assert!(matches!(
            require_reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT),
            Err(ReorgError::InsufficientWork { .. })
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn deep_reorg_beyond_undo_window_is_missing_undo() {
        // Active chain longer than the retained undo window; a heavier candidate
        // that forks at genesis cannot be applied without re-sync.
        let path = tmp("missundo");
        let depth = crate::econ_store::MAX_UNDO_RETENTION + 1; // 1001
        let a = branch(0, depth, 1, easy_nbits());
        // Candidate: a single very-hard block (heavier than the whole easy chain),
        // forking at genesis.
        let b = vec![cb_block(1, [2u8; 24], hard_nbits())];
        assert!(branch_work(&b, POW_LIMIT).unwrap() > branch_work(&a, POW_LIMIT).unwrap());

        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        assert_eq!(store.height() as usize, depth);
        let before = store.snapshot().state_commitment();

        let e = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap_err();
        assert!(matches!(e, ReorgError::MissingUndo { .. }));
        // The store is untouched (the depth check runs before any disconnect).
        assert_eq!(store.snapshot().state_commitment(), before);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- crash recovery ----

    #[test]
    fn interrupted_reorg_is_completed_on_restart() {
        // Simulate a crash mid-reorg by manually disconnecting part-way and
        // connecting some candidate blocks, then reopening the store and re-invoking
        // reorganize — it must complete to the winning branch.
        let path = tmp("interrupt");
        let a = branch(2, 3, 1, easy_nbits()); // length 5
        let b = branch(2, 5, 2, easy_nbits()); // length 7, heavier
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);

        // Partial reorg: disconnect A's 3 blocks above height 2, then connect only
        // TWO of B's blocks (heights 3,4) — a crash before finishing.
        for _ in 0..3 {
            store.disconnect().unwrap();
        }
        assert_eq!(store.height(), 2);
        for blk in b
            .iter()
            .filter(|x| x.header.height == 3 || x.header.height == 4)
        {
            let o = validate_economic_block(
                store.utxos(),
                &blk.header,
                &blk.body,
                CHAIN_ID,
                store.cumulative_issuance(),
            )
            .unwrap();
            store
                .connect(
                    o.child,
                    o.undo,
                    o.net_issuance,
                    blk.header.height,
                    o.cumulative_issuance_after,
                )
                .unwrap();
        }
        assert_eq!(store.height(), 4); // mid-reorg, on branch B partially
        drop(store);

        // Restart: reopen and re-drive the reorg. It must complete to B.
        let mut store = EconStore::open(&path).unwrap();
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(r, ReorgOutcome::Switched { new_height: 7, .. }));
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn crash_while_descending_is_recovered() {
        // Crash while still disconnecting the OLD branch (store on A partway down),
        // then re-drive: must still reach B.
        let path = tmp("descend");
        let a = branch(1, 4, 1, easy_nbits()); // length 5
        let b = branch(1, 6, 2, easy_nbits()); // length 7, heavier
        let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
        build_active(&mut store, &a, CHAIN_ID);
        // Descend two blocks (still on A, at height 3), then "crash".
        store.disconnect().unwrap();
        store.disconnect().unwrap();
        assert_eq!(store.height(), 3);
        drop(store);

        let mut store = EconStore::open(&path).unwrap();
        let r = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
        assert!(matches!(r, ReorgOutcome::Switched { new_height: 7, .. }));
        verify_reorg_equivalence(&store, &b, &UtxoSet::new(), CHAIN_ID).unwrap();
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    // ---- property: replay(best) == state(after reorg) over many branch pairs ----

    #[test]
    fn property_replay_equals_state_after_reorg() {
        for common in 0..=3usize {
            for extra_a in 1..=3usize {
                for extra_b in 1..=4usize {
                    let a = branch(common, extra_a, 1, easy_nbits());
                    let b = branch(common, extra_b, 2, easy_nbits());
                    let wa = branch_work(&a, POW_LIMIT).unwrap();
                    let wb = branch_work(&b, POW_LIMIT).unwrap();
                    let path = tmp(&format!("prop_{common}_{extra_a}_{extra_b}"));
                    let mut store = EconStore::create(&path, UtxoSet::new()).unwrap();
                    build_active(&mut store, &a, CHAIN_ID);
                    let out = reorganize(&mut store, &a, &b, CHAIN_ID, POW_LIMIT).unwrap();
                    // The winner is whichever has more work (tie ⇒ A).
                    let winner = if wb > wa { &b } else { &a };
                    verify_reorg_equivalence(&store, winner, &UtxoSet::new(), CHAIN_ID).unwrap();
                    match out {
                        ReorgOutcome::Switched { .. } => assert!(wb > wa),
                        ReorgOutcome::NoChange { .. } => assert!(wb <= wa),
                    }
                    let _ = std::fs::remove_dir_all(path.parent().unwrap());
                }
            }
        }
    }

    // ---- regression: earlier phases unchanged ----

    #[test]
    fn regression_validation_and_serialization_unchanged() {
        // A single-block reorg still produces exactly the economic outcome, and the
        // block-body serialization is unchanged.
        let blk = cb_block(1, [0u8; 24], easy_nbits());
        let o =
            validate_economic_block(&UtxoSet::new(), &blk.header, &blk.body, CHAIN_ID, 0).unwrap();
        assert_eq!(o.cumulative_issuance_after, SUBSIDY0);
        assert_eq!(blk.body.merkle_root(), blk.header.merkle_root);
    }
}
