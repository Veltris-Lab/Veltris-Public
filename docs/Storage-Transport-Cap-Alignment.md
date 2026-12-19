# Storage / Transport Cap Alignment

The Phase 82 outcome: what the mismatch was, what changed, and what deliberately
did not. Task 6's synchronization audit is included below.

Policy and option scoring: [Operational-Size-Policy.md](Operational-Size-Policy.md).
Measurements: [Cap-Mismatch-Reproduction.md](Cap-Mismatch-Reproduction.md).
All limits: [Size-Boundary-Map.md](Size-Boundary-Map.md).

> **No consensus rule introduced. No format change. No migration.** An oversized
> block is still consensus-valid; nodes simply declare they cannot handle it.
> **G-02 remains open.**

## The mismatch

Measured in Phase 82 with one real block of **33,739,306 bytes / 90,001
transactions**:

| Property | Before |
|---|---|
| Under `MAX_MESSAGE_BYTES` (64 MiB)? | Yes — relayable |
| Consensus-valid? | **Yes** |
| Storage v1 | **accepted and persisted** |
| Storage v2 | **refused** |

Two nodes running the same software on the same network diverged on the same
valid block, decided purely by which storage backend the operator chose.

## What changed

**One shared operational bound**, equal to the smallest persistable capability:

```
MAX_OPERATIONAL_BLOCK_BYTES = MAX_RECORD_BYTES = 33,554,432 (32 MiB)
```

| | Before | After |
|---|---|---|
| Storage v1 block limit | none | 32 MiB |
| Storage v2 block limit | 32 MiB | 32 MiB |
| Transport (`MAX_MESSAGE_BYTES`) | 64 MiB | 64 MiB (unchanged) |
| Served batch limit | 500 blocks (count only) | 500 blocks **and** a byte budget |
| v1 / v2 agreement | **No** | **Yes** |

Enforced at the persistence seam, so it inherits Phase 82A's ordering guarantee
(nothing has mutated when it fires) and Phase 82B's restart guarantee (the
refused block is not on disk, so no restart can adopt it). Never applied on the
load path — **existing data directories remain readable**.

## Task 6 — synchronization audit

| Scenario | Outcome |
|---|---|
| **Oversized object advertised** (`inv`) | Announcement is just a hash; no size is known yet. The receiver requests it normally. |
| **Oversized object requested** (`GetBlock`) | A node that refused the block never stored it, so it answers `Block { block: None }`. A peer that *does* hold it serves it. |
| **Oversized object received** | Refused at the persistence seam. State unchanged; the peer is not banned — this is a capability limit, not misbehavior. |
| **Oversized object relayed** | Never relayed onward: it was never stored, so it cannot be served. Propagation stops at the first aligned node. |
| **Oversized object persisted** | Impossible on both backends. `veltris_blocks_oversized_rejected_total` increments and a bounded warn line is logged. |
| **Oversized sync batch** | `fit_to_message_budget` trims the response below `MAX_MESSAGE_BYTES`; `veltris_batches_trimmed_for_size_total` increments. The requester continues from the next height. |
| **Mixed-version peers** | An un-upgraded v1 node still accepts an oversized block and will diverge from upgraded nodes. This is a transitional operator concern, not a consensus split — the block is valid on both. Upgrading resolves it. |
| **v1 and v2 coexisting** | Identical accept/refuse behavior, identical resulting state. This is the defect that is now closed. |

**Deliberate non-behavior:** a peer sending an oversized block is *not* scored or
banned. It did nothing wrong — it relayed a valid block this node cannot hold.
Banning would punish honest peers for a local capability limit.

## Findings status

| Finding | Status | Resolved by |
|---|---|---|
| **B-1** state mutated before persistence failed | **Resolved** | Phase 82A — durable-first commit ordering |
| **B-2** send path enforced no size limit | **Resolved** | Phase 82 Task 4 — `fit_to_message_budget` |
| **B-3** size limit misreported as corruption | **Resolved** | Phase 82A — `StorageError::Unsupported`, plus the chain-level capability error |
| **B-4** v1/v2 unequal capability, no declared contract | **Resolved** | Phase 82 Task 4 — shared operational bound |
| **G-02** consensus block-size / tx-count decision | **OPEN — deliberately** | governance |

### G-02 is not resolved by this work

Nothing here makes an oversized block *invalid*. It remains a valid object that
nodes decline to handle. `BlockSizeLimit` and `TransactionCountLimit` remain
**unscheduled on every network** in the Phase 81 activation registry.

The residual risk is stated in
[Operational-Size-Policy.md](Operational-Size-Policy.md): if such a block ever
became the highest-work chain, every node would now stall uniformly rather than
splitting by storage class. Uniform and visible beats divided and silent — but
only a consensus rule can make it impossible, and that decision is still yours.

## Compatibility

- **No storage format change.** `chain.json`, `blocks.dat`, `blocks.idx` and
  `metadata.json` are written exactly as before. Storage format version stays 2.
- **No migration.** Existing data directories open unchanged.
- **Existing oversized data stays readable.** The bound is enforced only when
  accepting new blocks; `load_on_network` and `load_v2` bypass the persist path.
- **Downgrade-safe.** An older build reads anything a current build writes.
