# Operational Size Policy

The size limits Veltris applies to *operating* — storing, relaying and serving —
and why they are not consensus rules. Produced by Phase 82 Task 3.

> **No consensus rule was introduced.** A block over these limits is still a
> consensus-valid object. `BlockSizeLimit` and `TransactionCountLimit` remain
> unscheduled on every network, and governance item **G-02 remains open**.

## The policy

**One shared operational bound, equal to the smallest persistable capability.**

```
MAX_OPERATIONAL_BLOCK_BYTES = MAX_RECORD_BYTES = 33,554,432 (32 MiB)
```

Applied identically by storage v1 and storage v2 when **accepting a new block**,
at the persistence seam. Never applied on the load path, so a data directory that
already holds a larger block stays readable.

This is **Option C** from the original Phase 82 matrix, implemented as a
capability contract rather than a new rule.

## Re-scoring after Phases 82A–82C

The original matrix was scored against a codebase where persistence happened
*after* state mutation and restart semantics were undefined. Both changed, so
the options were re-scored (see
[Phase82-Reconciliation.md](Phase82-Reconciliation.md)).

| Criterion | A — lower transport | B — raise storage | **C — shared bound** | D — distinct caps, clean rejection |
|---|---|---|---|---|
| Removes the v1/v2 split | No | Yes | **Yes** | **No** — it is the split, handled politely |
| Storage format change | No | **Yes** — v2 record cap is on-disk framing | No | No |
| Breaks sync batches | **Yes** — 500-block batches exceed 32 MiB with modest blocks | No | No | No |
| Memory bound | unchanged | **worse** — 64 MiB records | unchanged | unchanged |
| Existing stores readable | Yes | Yes | **Yes** (enforced at persist only) | Yes |
| Implementation size | small | large | **~40 lines** | **already done** |
| Consensus impact | none | none | **none** | none |

**Option D was withdrawn as a candidate**, because Phases 82A and 82B already
implemented everything it describes: rejection before mutation, explicit bounded
errors, deterministic restart. It is the status quo, and the status quo still
leaves v1 and v2 disagreeing — which is the defect.

**Option B** was rejected: raising `MAX_RECORD_BYTES` changes the on-disk record
framing contract, which Phase 82's constraints forbid, and doubles the worst-case
record allocation.

**Option A** was rejected on measurement, not preference: `MAX_SERVED_BATCH` is
500 blocks, so a batch of blocks averaging more than ~67 KiB (~180 transactions)
would exceed a 32 MiB transport cap. Lowering transport to match storage would
break ordinary synchronization.

### Did the recommendation change?

**Yes.** Phase 82's original report leaned toward treating the mismatch as
something to reject cleanly (D) *or* to unify (C), without deciding. After
82A–82C, D is no longer a choice and C is the only option that both removes the
split and avoids a format change. The recommendation is now unambiguous.

## Where it is enforced

| Path | Function | Applies to |
|---|---|---|
| Extend the tip | `Chain::persist_new_tip` → `check_operational_capacity` | v1 and v2 |
| Store a side block | `Chain::persist_side` → `check_operational_capacity` | v1 and v2 |
| Serve a sync batch | `p2p::fit_to_message_budget` | all peers |

Side blocks are gated too: storing a branch this node could never activate would
let a reorg strand it on a chain it cannot follow.

Because the gate sits at the persistence seam it inherits Phase 82A's ordering
guarantee — nothing has mutated when it fires — and Phase 82B's restart
guarantee: the refused block is not on disk, so no restart can adopt it.

## Serving: the message budget

`MAX_SERVED_BATCH` is a **count** (500), not a byte budget, and `send` applies no
size limit while `recv` refuses anything over `MAX_MESSAGE_BYTES`. A node could
therefore emit a `Blocks` response every peer is obliged to reject.

`fit_to_message_budget` trims a batch to fit, leaving 64 KiB of headroom for the
JSON envelope. Serving fewer blocks is always valid — the requester asks again
from the next height. At least one block is always returned, so a syncing peer
can never be stalled by an empty batch.

## What an operator sees

A refusal is explicit, bounded, and never claims damage or invalidity:

```
block at height 1 serializes to 33739306 bytes, over this node's 33554432-byte
operational limit for storing and relaying a block. The block is not invalid;
this node cannot handle it (see docs/Operational-Size-Policy.md)
```

Logged at warn level with the block hash prefix, height, size and limit — no
payload contents. Two Prometheus counters, on the existing `/metrics` endpoint:

| Metric | Meaning |
|---|---|
| `veltris_blocks_oversized_rejected_total` | blocks refused by the operational limit (**not** a consensus rejection) |
| `veltris_batches_trimmed_for_size_total` | sync responses shortened to fit the peer message limit |

## Residual risk, stated plainly

Before this change, an oversized block split the network by storage class: v1
nodes followed it, v2 nodes could not. After it, **all** Veltris nodes refuse it
uniformly.

That is better — a consistent, loud, diagnosable refusal beats a silent partition
— but it is not the same as safe. If such a block ever became the
highest-work chain, every node would stall at that height rather than some nodes
following it. The failure is uniform and visible instead of divided and silent.

This is exactly why **G-02 remains open**. Only a consensus rule can make such a
block *invalid* rather than merely unhandleable, and that decision has not been
taken. The bound is a compile-time constant and is deliberately not
operator-configurable: divergent per-operator limits would recreate the
partition this phase removed. If governance later wants configurability, that is
a follow-up with its own analysis.

In practice no honest miner produces such a block: `DEFAULT_MAX_BLOCK_TXS` caps
the local template at 1,000 transactions — about 372 KiB, or 0.9% of the bound.
