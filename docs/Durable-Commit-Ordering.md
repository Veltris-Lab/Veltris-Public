# Durable Commit Ordering

The Phase 82A change: block commits are now durable-first. What was wrong, what
changed, and how the system behaves on failure and recovery.

The state inventory and the definition of "committed" live in
[Durable-Commit-Model.md](Durable-Commit-Model.md).

> **No consensus change.** No validation rule, serialization format, storage
> format, wire message, activation schedule or monetary rule was touched. A
> block that was valid before is valid now, and is accepted or rejected for
> exactly the same reasons. Only the *order* of persistence and visibility
> changed.

## The defect

Reproduced and measured in Phase 82
([Cap-Mismatch-Reproduction.md](Cap-Mismatch-Reproduction.md), finding B-1).

### Old flow

```
validate_next_block(&block)?     ok
index.apply_block(&block)        <-- balances, nonces, supply, tx index moved
blocks.push(block)               <-- height, tip, work moved
persist()?                       <-- COULD FAIL HERE
return
```

A failed persist returned to a caller whose chain had already advanced past
disk. Measured on a 33,739,306-byte consensus-valid block against storage v2:

```
HEIGHT_BEFORE=1  HEIGHT_AFTER=2
TIP_MUTATED=YES — in-memory state advanced despite persistence failure
BALANCE_AFTER=19999910000
```

With `fatal_persist` enabled (the node default) the process then exited *after*
mutating, making any peer able to halt every storage-v2 node by mining one
oversized but perfectly valid block. With it disabled, execution continued on
state that disk did not agree with.

The same ordering existed on all three commit paths — extend, side block, and
reorg — so a failed reorg persist could leave the node on a branch that was
never written.

### New flow

```
validate_next_block(&block)?     ok
persist_new_tip(&block)?         <-- DURABLE COMMIT BOUNDARY; may fail
guard_persist(..)?               <-- fatal policy fires HERE, before mutation
index.apply_block(&block)        <-- only now
blocks.push(block)               <-- only now
refresh_index_cache()            <-- derived cache, best effort
```

## Commit boundary

| Path | Function | Durable write |
|---|---|---|
| Extend the tip | `Chain::commit_extend` | `persist_new_tip` |
| Side block | `Chain::submit_inner` | `persist_side` before `side_blocks.insert` |
| Reorg | `Chain::reorg_to` | `persist_reorged_chain` before the in-memory swap |

Per backend:

- **v1** — writes `chain.json` as the active chain plus the borrowed candidate,
  so the candidate never has to join `self.blocks` to be serialized. Output is
  byte-identical to the previous writer.
- **v2** — appends any un-stored tail blocks, appends the candidate record, then
  `commit_tip`. Block data before the tip marker, unchanged from before.

## Failure behavior

A failed commit leaves height, tip, active block set, cumulative work, balances,
nonces, total supply, transaction index, address history and the side-block pool
byte-identical to their pre-attempt values. Nothing is observable through any
query surface: `height()`, `tip()`, `blocks()`, `blocks_from()`,
`block_by_hash()`, `has_block()`, `balance()`, `total_supply()`, `total_work()`,
`tx_location()`, and therefore nothing through RPC, the explorer, P2P `Tip`
announcements or mining templates.

Repeated attempts fail identically and leave the same state every time.

## Recovery behavior

- **v1** — a failed write leaves `chain.json` untouched. A restart loads the last
  committed tip; the uncommitted block and its transactions are absent.
- **v2** — if the append failed, nothing was written and recovery is as above. If
  the append succeeded and only `commit_tip` failed, the record is on disk but
  falls beyond the durable commit watermark, so it is logged and truncated on the
  next open and the restart returns the committed tip.

  > **Phase 82A scope note.** As shipped, Phase 82A guaranteed only the
  > in-memory half of this: the running node never exposed the block, but a
  > restart could still adopt the record. **Phase 82B** closed the restart half —
  > see [Storage-V2-Atomic-Recovery.md](Storage-V2-Atomic-Recovery.md). Nothing
  > in Phase 82A should be read as having guaranteed restart atomicity.

## `fatal_persist`

Unchanged in policy, corrected in timing. `Chain::set_persist_fatal(true)` (set
by the node) still halts the process with `exit(70)` on a durable-write failure,
but the guard now runs before any mutation. Verified by a subprocess test that
asserts both the exit code and that the on-disk chain still matches what the
child observed immediately before the fatal commit.

## Error semantics

`StorageError` gained a variant so a capability limit is no longer reported as
data damage:

| Variant | Meaning | Operator action |
|---|---|---|
| `Corrupt` | committed data failed an integrity check | investigate the store; recovery/repair |
| `Unsupported` | the store is intact but cannot represent this object | nothing to repair; a size/capability limit |
| `Io` | transient or environmental I/O failure | check disk, permissions, space |
| `Locked`, `WrongNetwork`, `WrongFormat` | unchanged | unchanged |

An oversized block now reports the block hash prefix, height, actual size and
the cap, with no payload contents. `StorageError` is stringified at the
`ChainError` boundary, so no public API signature changed.

Corruption detected while *reading* (`parse_record`, `read_block_at`) is still
`Corrupt` — a bad length read from disk genuinely is damage.

## Compatibility

No storage migration. No format change. `chain.json`, `blocks.dat`,
`blocks.idx` and `metadata.json` are written exactly as before, and existing
data directories load unchanged. A node can be upgraded or rolled back across
this change without touching its data.

## What this phase did not do

The operational cap mismatch itself is **still open**. Storage v2 still refuses
blocks over `MAX_RECORD_BYTES` that transport and storage v1 both accept, so a
v1 node and a v2 node still diverge on such a block — the v2 node now declines
it cleanly and safely instead of mutating and halting, but it still cannot
follow that chain. That work is Phase 82's Tasks 3–9 and remains to be done.

The **consensus** block-size question (governance G-02; Phase 77 F-1; Phase 78
AR-2) is untouched. `BlockSizeLimit` and `TransactionCountLimit` remain
unscheduled on every network in the Phase 81 activation registry.
