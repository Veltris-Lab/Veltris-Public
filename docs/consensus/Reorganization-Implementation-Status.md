# Chain Reorganization — Phase 107

A deterministic chain-reorganization **driver** in
[`src/reorg.rs`](../../src/reorg.rs). It switches the node from the active economic
chain to a higher-work competing branch by **coordinating** the frozen pieces — it
introduces **no** consensus rule and modifies nothing: not the frozen header,
serialization, `txid`/`wtxid`, the Merkle algorithm, authorization, the UTXO
semantics, the subsidy/issuance logic, or the persistent storage format.

## Reused components (no consensus logic duplicated)

| Concern | Reused from |
|---|---|
| Fork choice (greatest cumulative work) | [`crate::chain_work`] (`block_work`/`add_work`) over [`crate::compact_target`] targets |
| Disconnect (persisted undo, no state reconstruction) | [`crate::econ_store::EconStore::disconnect`] → Phase-103 `disconnect_block` |
| Connect (full economic validation) | [`crate::econ_block::validate_economic_block`] |
| Atomic persistence | [`crate::econ_store`] (Phase 106 commit) |
| Replay-equivalence check | [`crate::econ_store::replay_economic_state`] / `verify_replay_equivalence` |

## Branch selection

The active chain wins unless a candidate has **strictly greater cumulative
proof-of-work** (`branch_work` = saturating sum of per-block `block_work`, spec §8,
§12); ties keep the active chain (first-seen). **No checkpoints, no trusted peers,
no manual overrides.** [`reorganize`] returns [`ReorgOutcome::NoChange`] for a
non-heavier candidate; [`require_reorganize`] instead returns
[`ReorgError::InsufficientWork`].

## Common ancestor

A branch is a height-contiguous list of `EconBlock`s (`height 1..n`) sharing the
fixed genesis (height 0). `common_ancestor_height` is the deepest height at which
the two branches' headers are byte-identical. Handled: **equal chains** (ancestor =
tip → no-op), **shorter forks** (a prefix → ancestor at the shorter tip),
**longer forks**, **deep forks** (ancestor = genesis, height 0), and **identical
tips**.

## Rollback (disconnect) process

`switch_to` computes `depth = store.height() − ancestor_height`. If `depth` exceeds
the retained undo window it returns [`ReorgError::MissingUndo`] (a reorg this deep
needs re-sync, spec §12) **before touching state**. Otherwise it calls
`store.disconnect()` `depth` times — each restores the exact previous UTXO state
from a **persisted** undo record (no historical replay). Because it disconnects from
the *store's current height* (not a fixed tip), it works from any committed height.

## Reconnect (connect) process

`connect_range` validates each candidate block above the ancestor with
`validate_economic_block` and commits it via `store.connect()`. On the first
validation failure it **self-unwinds** (disconnects the blocks it connected, back to
the ancestor) and returns [`ReorgError::InvalidReplacementBlock`]. `switch_to` then
reconnects the original branch, so a failed reorg leaves the node **exactly on the
original chain** (fail closed, favour correctness).

## Atomicity

Every disconnect and connect is a Phase-106 atomic `tmp+fsync+rename` commit, so the
persisted state is always the complete result of some prefix of the reorg — never a
half-applied block. A failed candidate is fully rolled back to the original chain.

## Crash recovery

The driver disconnects from the store's *actual* committed height down to the common
ancestor using the store's own undo window, then connects the winner. This makes it
**resumable**: after a crash mid-reorg (whether interrupted while descending the old
branch or ascending the new one), re-invoking [`reorganize`] with the same branch
definitions reaches the winning branch from whatever height the store is at. Two
tests simulate a crash (partial disconnect/connect, reopen the store) and confirm
the re-drive completes to the winner, byte-identical to a full replay.

## Property: replay equivalence

`verify_reorg_equivalence` recomputes the state by replaying the winning branch from
genesis and asserts it equals the store's post-reorg state. A property test sweeps
`common × extra_a × extra_b` branch pairs and asserts `replay(best) == state(after
reorg)` for every one — and that a switch happens iff the candidate is strictly
heavier.

## Error model (typed, differentiated)

`MissingAncestor`, `MissingUndo{needed,available}`,
`InvalidReplacementBlock{height,source}`, `InsufficientWork{active,candidate}`,
`Storage(EconStoreError)`, `InterruptedReorg` (rollback could not complete),
`ReplayMismatch`, `WorkComputation` (undecodable target).

## Tests (16 in `src/reorg.rs`)

**Positive:** common-ancestor cases; no-op reorg; equal-work no-op (first-seen);
one-block reorg; multiple-block reorg; deep reorg from genesis; heavier-shorter
branch wins; reorg with a spend (undo restores the coin); restart after a successful
reorg. **Negative:** invalid replacement block → rollback to original;
`InsufficientWork` (require variant); deep reorg beyond the undo window →
`MissingUndo` (no state change). **Crash recovery:** interrupted mid-connect
completed on restart; crash while descending recovered. **Property:** replay ==
state across all swept branch pairs. **Regression:** economic validation and
block-body serialization unchanged.

## Deferred work (out of scope)

- **Header-chain integration.** The driver takes branch block lists directly; wiring
  it to the frozen header store (`frozen_store`/`FrozenChain`) as the source of
  branch identities/work — and validating the frozen §17 header pipeline before the
  economic pipeline — is a later phase.
- **Multi-branch selection** (choosing among more than two candidates) and an
  orphan/side-branch pool.
- **Single-writer lock** wiring for the economic store.
- **Mempool, wallet, RPC, explorer, mining-pool integration, networking protocol
  changes, and the public economic testnet.**
