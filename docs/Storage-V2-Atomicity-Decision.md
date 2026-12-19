# Storage V2 — Atomicity Decision

Which commit model storage v2 adopts, and why. Produced by Phase 82B Task 3.

## The invariant chosen

> **A block is committed if and only if the durable commit marker covers its
> record. An appended record that the marker does not cover is an uncommitted
> tail: it must not become active on restart merely because its bytes exist.**

This is **Option A** — the metadata commit marker is authoritative for what is
committed — implemented against the *existing* `blocks_dat_verified_len` field.

## Why the existing field already suffices

`commit_tip` writes `blocks_dat_verified_len = self.blocks_len`, and
`append_block` advances `blocks_len` by the record length before returning. The
value therefore already equals "the length `blocks.dat` had at the instant of the
last successful commit" — an exact watermark, present in every store ever
written by format version 2.

The field was documented as a scan optimization and never consulted as a
boundary. Phase 82B changes only its interpretation. **No new field, no format
version bump, no migration, and no store becomes unreadable.**

## Options considered

| | A — marker authoritative | B — committed flag / journal record | C — transaction manifest + activation | D — treat append success as commit |
|---|---|---|---|---|
| **Atomicity** | Exact: one durable marker decides | Exact, but needs a second durable write per block | Exact, strongest | Weak — no durable record of intent |
| **Crash recovery** | Deterministic at every crash point | Deterministic | Deterministic | Ambiguous at #4–6 |
| **Format compatibility** | **No change; field already present** | New record type or flag → format bump | New manifest file → format bump | No change |
| **Data-loss risk** | Only ever discards records proven uncommitted | Low | Low | **None discarded, but failed submissions resurrect** |
| **Complexity** | ~30 lines in `open()` | Rewrite of append + scan | New file, new lifecycle | Trivial |
| **Windows** | rename + `sync_all`; fine | fine | more files to keep consistent | fine |
| **Unix** | same | same | same | same |
| **Filesystem assumptions** | atomic same-dir rename (already relied on) | durable in-file flag update — needs care with partial sector writes | atomic rename | none |
| **Power loss** | marker may be lost → block treated as uncommitted (safe direction) | flag write may tear | manifest may be lost (safe direction) | undefined |
| **Distinguishes committed from speculative** | **Yes — by byte offset** | Yes — by flag | Yes — by manifest | **No** |

### Why not D

Option D — declare append success to *be* the commit and let metadata refresh be
best-effort — is the least work and was rejected on semantics, exactly as the
phase brief requires.

It cannot deliver unambiguous caller-visible results. The submission would have
to return `Ok` once the record is appended, so a subsequent `commit_tip` failure
would leave the API reporting success while `metadata.json` names an older tip
and the running node has moved on. It also makes every partially-written
speculative record (side blocks, abandoned reorg branches) indistinguishable from
committed data, which is the ambiguity this phase exists to remove. And it would
mean a block that failed to commit is *guaranteed* to activate on restart —
converting a bounded failure into a silent one.

### Why not B or C

Both are sound and both are stronger in principle. Both also require a storage
format change and a migration path for existing beta stores, for a guarantee
that Option A already provides with the data on disk today. The phase brief asks
for the smallest safe design and stops the phase if a mandatory migration is
required; A satisfies the invariant without one.

## Consequences accepted

1. **Uncommitted tails are truncated, not merely ignored.** `append_block` opens
   `blocks.dat` in append mode, so writes land at end-of-file. Ignoring a tail
   while leaving the bytes in place would desynchronize the recorded offsets from
   the real write position. Truncation keeps offsets exact and reuses the
   existing torn-tail mechanism. Only bytes proven uncommitted are removed, and
   the removal is logged at warn level.

2. **Side blocks must be committed explicitly.** A side block is appended
   without moving the tip, so under this model it would fall beyond the watermark
   and vanish on restart — regressing the documented "branches survive a restart"
   behavior. `Chain::persist_side` therefore re-commits the *unchanged* tip after
   appending, advancing the watermark to cover the side record. The active tip is
   deliberately not moved.

3. **No usable watermark means no discarding.** Missing, unparseable, or
   foreign-format-version metadata yields `None`, and recovery falls back to the
   historical record-authoritative behavior. A watermark of zero is never
   assumed — that would discard an entire store on a corrupt metadata file.

4. **Power-loss durability of the marker is still not guaranteed**, because no
   directory fsync follows the rename. See
   [Storage-V2-Crash-Matrix.md](Storage-V2-Crash-Matrix.md) row 7. The failure
   direction is safe (the block is treated as uncommitted) and bounded.
