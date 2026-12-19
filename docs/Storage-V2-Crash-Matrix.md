# Storage V2 — Crash-Point Matrix

Behavior at every point where a v2 block commit can be interrupted. Produced by
Phase 82B Task 2.

Rows marked **injected** are exercised by deterministic tests. Rows marked
*reasoned* follow from the ordering in
[Storage-V2-Commit-Protocol.md](Storage-V2-Commit-Protocol.md) and are not
separately injected — they are labelled honestly rather than claimed as tested.

Throughout: *candidate* is the block being submitted; *committed tip* is the tip
as of the last successful `commit_tip`.

## Matrix

| # | Crash / failure point | API result | Running-node state | Disk state | Restart-visible state | Candidate active after restart? | Unreachable tail bytes? | Manual repair? | Status |
|---|---|---|---|---|---|---|---|---|---|
| 1 | Before record append | `Err` | unchanged | unchanged | committed tip | **No** | No | No | **injected** (oversized block, Phase 82) |
| 2 | During record append (partial bytes) | `Err`/halt | unchanged | torn tail present | committed tip | **No** | trimmed by `scan_blocks` | No | **injected** (torn-record test) |
| 3 | After append, before its `sync_all` | `Err`/halt | unchanged | bytes may or may not be present | committed tip | **No** | trimmed if partial, else trimmed as uncommitted tail | No | *reasoned* |
| 4 | After append + sync, before temp metadata write | `Err` | unchanged | record on disk, marker old | committed tip | **No** | **truncated at open** | No | **injected** |
| 5 | During temp metadata write | `Err` | unchanged | record on disk, `.tmp` partial | committed tip | **No** | `.tmp` removed by `clean_stale_temps`; record truncated | No | **injected** |
| 6 | After temp write, before rename | `Err`/halt | unchanged | record on disk, marker old | committed tip | **No** | as #5 | No | **injected** |
| 7 | After rename, before directory sync | `Ok` | advanced | marker new *if the rename is durable* | new tip, **or** committed tip if the rename was lost | Yes / No | none / truncated | No | *reasoned* — see the power-loss note |
| 8 | Immediately after successful commit | `Ok` | advanced | marker new | new tip | **Yes** | No | No | **injected** |
| 9 | During best-effort derived-index refresh | `Ok` | advanced | committed; `index.json` stale (v1 only) | new tip | Yes | No | No — rebuilt on load | *reasoned* |

Points 4, 5 and 6 are indistinguishable to the code — all three leave "record
appended, marker not advanced" — and all three are injected by the same
deterministic fault (a directory occupying `metadata.json.tmp`, which makes
`File::create` fail while the preceding append still succeeds).

## Key rows

**#4–6 — the gap Phase 82B closed.** Previously: API returned `Err`, the running
node correctly showed nothing, but the record remained in `blocks.dat` and
`scan_blocks` + fork choice adopted it on restart. "Submission failed" and
"block active after restart" were both true. Now the record sits beyond the
commit watermark, is logged and truncated at open, and the restart returns the
committed tip.

**#7 — the one honestly-unresolved row.** The rename is atomic with respect to
other processes, so a *process crash* here is fully determined: the marker is
either the old one or the new one, and both are consistent. A *power loss* is
not determined, because no directory fsync follows the rename. If the rename is
lost, recovery sees the old marker, treats the record as uncommitted and
discards it — the node reports a tip one block behind what the API returned as
successful.

This is a real limitation and is stated rather than papered over. It is bounded:
it can cost at most the blocks committed since the last durable directory
update, it never produces an inconsistent or corrupt chain, and the block is
re-obtained from peers on the next sync. Adding a directory fsync would close it
and is recorded as follow-up work, not done here — it is outside "atomicity and
recovery semantics" and carries its own per-commit cost that deserves its own
measurement.

**#9 — v1 only.** `index.json` is a derived cache with no v2 equivalent; a
failed refresh is logged and the commit stands, because the index is rebuilt
from the chain on every load.

## Power-loss extension (Phase 82C)

The matrix above describes **process crashes**, where the page cache survives.
Power loss and kernel panics lose the page cache, so the outcome depends on what
was `fsync`ed. Detail and evidence:
[Filesystem-Durability-Audit.md](Filesystem-Durability-Audit.md).

Failure classes, which are not interchangeable:

| Class | Page cache | Covered by |
|---|---|---|
| Process crash | survives | Phase 82B — full atomicity |
| Kernel panic | lost | same guarantees as power loss |
| Power loss | lost | Phase 82C — Unix directory fsync |
| Write-back delay | pending | not a failure; it is why fsync placement matters |

| Point | Linux / macOS | Windows | Restart outcome | Candidate active? |
|---|---|---|---|---|
| Power loss **before rename** | staged `.tmp` may or may not survive; marker unchanged | same | committed tip; `.tmp` removed by `clean_stale_temps`; record trimmed as uncommitted tail | **No** |
| Power loss **after rename, before directory sync** | rename may be **lost** — the directory entry is not yet durable | **this is the permanent state on Windows**; no directory sync exists | committed tip (rename lost) **or** new tip (rename survived) | **Either** — undetermined |
| Power loss **after directory sync** | rename is durable | **not reachable** | new tip | **Yes** |
| Kernel panic, any point | as power loss | as power loss | as power loss | as power loss |

The middle row is the one Phase 82C narrows. On Linux and macOS it now closes
quickly — the directory fsync follows the rename immediately, so the undetermined
window is a few microseconds rather than an unbounded write-back interval. On
Windows the window cannot be closed through `std` and remains as wide as the
filesystem's own flush interval.

In every row the failure direction is safe: a lost rename means the block is
treated as uncommitted and discarded, never half-applied.

## What is not claimed

- **No power-loss durability claim for the commit marker.** `sync_all` is
  performed on `blocks.dat`, `blocks.idx` and `metadata.json.tmp`; the directory
  entry created by the final `rename` is not fsynced.
- **No claim about non-atomic `rename` filesystems.** NTFS and mainstream POSIX
  filesystems provide atomic same-directory rename; exotic or network
  filesystems are untested.
- **No claim about concurrent writers.** Excluded by the single-writer directory
  lock, not by this protocol.
