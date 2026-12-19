# Storage V2 — Atomic Recovery

What changed in Phase 82B, and how storage v2 now behaves across a restart.

Companion documents: the traced protocol in
[Storage-V2-Commit-Protocol.md](Storage-V2-Commit-Protocol.md), the crash
behavior in [Storage-V2-Crash-Matrix.md](Storage-V2-Crash-Matrix.md), and the
choice of model in
[Storage-V2-Atomicity-Decision.md](Storage-V2-Atomicity-Decision.md).

> **No consensus change, no format change, no migration.** Validation rules,
> block and transaction serialization, proof-of-work, genesis, monetary policy,
> wallet formats and the wire protocol are untouched. Storage format version
> stays **2** and existing stores open unchanged.

## The former ambiguous behavior

Storage v2 committed a block in two durable steps: append the record to
`blocks.dat`, then move the tip marker in `metadata.json`. If the append
succeeded and the marker write failed:

- the submission returned an error;
- Phase 82A guaranteed the running node showed nothing;
- **but the record bytes stayed on disk**, and recovery admitted every
  well-formed record into fork choice.

So a restart could adopt the block. "Submission failed" and "block active after
restart" were both true — the commit result was ambiguous across a restart.

## The commit model now

**A block is committed if and only if the durable commit marker covers its
record.**

The marker is `metadata.json`'s `blocks_dat_verified_len`: the length
`blocks.dat` had at the last successful `commit_tip`. `commit_tip` writes
`self.blocks_len`, which already includes the record appended immediately
before, so the field is an exact watermark — it has been written correctly by
every format-2 build, and Phase 82B only changes how it is *read*.

**Exact durable commit point:** the `rename` of `metadata.json.tmp` over
`metadata.json` inside `commit_tip`.

## Uncommitted tails

On `open`, after the existing verify-and-trim scan:

- verified length **>** watermark → the excess is an uncommitted tail. It is
  logged at warn level as an expected, non-corrupt recovery, truncated, and the
  file rescanned so locators, sequence numbers and length all agree.
- verified length **<** watermark → committed bytes are missing (external
  truncation or media loss). Nothing can restore them, so recovery proceeds to
  the furthest verifiable record and logs at **error** level rather than
  continuing quietly.
- **equal** → nothing to do.

Truncation rather than passive ignoring is deliberate: `append_block` writes in
append mode, so leaving stale bytes in place would desynchronize recorded
offsets from the real end of file.

## Startup recovery

Unchanged except for the watermark step: stale temps are cleaned, every record
is verified (framing + payload CRC + record CRC), a torn tail is trimmed,
interior corruption is still a hard error, the uncommitted tail is discarded,
the genesis identity is checked, `blocks.idx` is rebuilt if it disagrees, and
the tip is re-derived by deterministic fork choice and re-validated by the
caller through the full consensus path. **The tip is still never read from
metadata** — the marker says only where committed data ends.

## Side blocks

A side block is appended and then the *unchanged* tip is re-committed, advancing
the watermark to cover the record. Committed side blocks therefore still survive
a restart, as documented before this phase, while a side block whose commit
fails is discarded like any other uncommitted tail.

## Reorgs

Branch blocks are appended as side blocks (each committing the watermark), and
the reorg itself commits the new tip after the whole candidate chain is
validated and written. A reorg whose commit fails leaves the original chain
active in memory (Phase 82A) and active after restart (Phase 82B).

## `fatal_persist`

Unchanged in policy. A durable-write failure halts the process with `exit(70)`,
the guard runs before any in-memory mutation, and the restart returns to the
committed tip with the failed candidate discarded. An incomplete commit is
reported as recovery, not as corruption — verified by a subprocess test that
asserts the exit code, the recovered tip, and the absence of any corruption
warning.

## Compatibility with existing stores

| Store shape | Behavior |
|---|---|
| Normal store with a clean committed tip | opens unchanged |
| Store written before this phase | opens unchanged — the watermark field was always written |
| Genesis-only store | opens unchanged (`create` commits genesis) |
| Empty / absent `blocks.dat` | unchanged |
| Store with an appended uncommitted tail | tail logged and truncated; committed tip preserved |
| Truncated final record | trimmed by the existing torn-tail path; committed blocks preserved |
| Valid side-block record | preserved (committed via the watermark) |
| Committed reorg | preserved |
| Missing `metadata.json` | no watermark → historical record-authoritative recovery; **nothing discarded** |
| Corrupt `metadata.json` | as above — never treated as a watermark of zero |
| Foreign format version | unchanged: still a hard `WrongFormat` error |

No store requires migration, and no committed data is ever deleted.

## Filesystem assumptions and limits

`sync_all` is performed on `blocks.dat` and `blocks.idx` after every append, and
on `metadata.json.tmp` before the rename. The rename is assumed atomic within a
directory (true on NTFS and mainstream POSIX filesystems).

Phase 82C added an `fsync` on the containing directory immediately after the
rename, so **power-loss durability of the commit marker is now guaranteed on
Linux and macOS**. It is **not** guaranteed on Windows, where no directory fsync
is reachable through `std` (measured: `FlushFileBuffers` on a directory handle
returns `ERROR_ACCESS_DENIED`).

Where the guarantee is absent and the rename is lost to a power cut, recovery
sees the older marker and treats the block as uncommitted — the safe direction.
The cost is bounded to blocks committed since the last durable directory update,
the chain is never inconsistent, and the block is re-obtained from peers. Full
detail, including the macOS `F_FULLFSYNC` caveat and operator guidance, is in
[Filesystem-Durability.md](Filesystem-Durability.md).

Concurrent writers are excluded by the single-writer directory lock, not by this
protocol.

## Remaining Phase 82 work

The **operational cap alignment** is still open. Storage v2 still refuses blocks
over `MAX_RECORD_BYTES` that transport and storage v1 both accept, so a v1 node
and a v2 node still diverge on such a block — the v2 node now declines it
cleanly, safely and unambiguously across restart, but it still cannot follow that
chain. That is Phase 82 Tasks 3–9.

The **consensus** block-size question (governance G-02; Phase 77 F-1; Phase 78
AR-2) is untouched. `BlockSizeLimit` and `TransactionCountLimit` remain
unscheduled on every network.
