# Storage V2 — Commit Protocol

The actual ordering, flushing and authority model of storage v2, traced from
code rather than from comments. Produced by Phase 82B Task 1.

Storage format version: **2** (unchanged by this phase — no new fields, no
migration).

## Authority model

> **Verified answer: the commit marker is authoritative for *what is committed*;
> `blocks.dat` remains authoritative for *block contents and branch structure*.**

Before Phase 82B the module header and `open()` documented `blocks.dat` as
solely authoritative and `metadata.json` as "only a hint". That was accurate as
a description of the code and is precisely why an appended-but-uncommitted
record could be adopted after restart: `scan_blocks` admitted every well-formed
record into `locators`, and `candidate_tips()` ran fork choice over all of them.
`metadata.json`'s `blocks_dat_verified_len` was written on every commit but was
never consulted as a boundary — its doc comment described it as a scan
optimization.

Phase 82B keeps the structure but adds one rule: **records at or beyond the last
committed `blocks_dat_verified_len` are uncommitted and do not participate in
fork choice.** Metadata is still not trusted for *tip selection* — the tip is
still re-derived by deterministic fork choice — it is trusted only for *where
committed data ends*.

| Question | Authority |
|---|---|
| What are the bytes of a block? | `blocks.dat` |
| Which branches exist? | `blocks.dat`, up to the watermark |
| Where does committed data end? | `metadata.json` → `blocks_dat_verified_len` |
| Which branch is the active tip? | deterministic fork choice, re-derived on every open |
| Locator offsets | `blocks.idx`, fully rebuildable from `blocks.dat` |

If no usable watermark exists (metadata missing, unparseable, or a different
format version) the historical record-authoritative behavior applies unchanged.

## Operation ordering

### `append_block` (`src/storage_v2.rs`)

| Step | File | Sync | Notes |
|---|---|---|---|
| 1 | — | — | dedup: return `Ok(())` if the hash is already in `locators` |
| 2 | — | — | `frame_record`: serialize, size-check, CRC (payload CRC + record CRC) |
| 3 | `blocks.dat` | `write_all` then **`sync_all`** | record appended in open-append mode |
| 4 | `blocks.idx` | `write_all` then **`sync_all`** | fixed-width locator entry |
| 5 | memory | — | `locators` insert, `next_seq += 1`, `blocks_len += rec.len()` |

Both file writes are individually `sync_all`'d before any pointer advances.

### `commit_tip`

| Step | File | Sync | Notes |
|---|---|---|---|
| 1 | — | — | build `Metadata`, including `blocks_dat_verified_len = self.blocks_len` |
| 2 | `metadata.json.tmp` | `write_all` then **`sync_all`** | full metadata document |
| 3 | `metadata.json` | `rename`, then **`fsync` on the directory (Unix only, Phase 82C)** | atomic replace, made durable where the platform allows |

**`blocks_dat_verified_len` is written as `self.blocks_len`, which already
includes the record appended immediately before.** That is what makes it an
exact commit watermark with no format change.

### Startup (`open`)

| Step | Action |
|---|---|
| 1 | `clean_stale_temps` — removes `metadata.json.tmp` and `blocks.idx.tmp` (only ever rename *sources*, never committed files) |
| 2 | `scan_blocks` — stream every record, verify framing + both CRCs, trim a torn tail, hard-error on interior corruption |
| 3 | **Phase 82B**: read the commit watermark; if the verified length exceeds it, log and truncate the uncommitted tail, then rescan so locators/seq/length agree |
| 4 | genesis identity check against this network's genesis |
| 5 | metadata validation (format version, chain id, magic, genesis hash) — errors on mismatch |
| 6 | `rebuild_idx_if_needed` — regenerates `blocks.idx` when it disagrees with the recovered record set |
| 7 | `candidate_tips` — fork choice: structural work descending, then tip hash ascending |
| 8 | caller (`Chain::load_v2`) re-validates the selected branch through the full consensus path |

## Torn tails, orphans and duplicates

- **Torn tail** — a short read, or a framing/CRC failure with no valid record
  after it, is truncated. `resolve_break` distinguishes this from **interior
  corruption** (a failure with a valid record later in the file), which is a
  hard error: committed data is never silently dropped.
- **Duplicates** — `append_block` is idempotent by hash; a repeated append is a
  no-op, and `locators` is keyed by hash so a duplicate on disk collapses.
- **Orphans** — a record whose parent is absent simply never accumulates
  structural work in `structural_work` (which stops at a missing parent), so it
  cannot win fork choice.

## Filesystem assumptions

| Assumption | Status |
|---|---|
| `sync_all` on `blocks.dat` / `blocks.idx` after each append | **performed** |
| `sync_all` on `metadata.json.tmp` before rename | **performed** |
| `rename` is atomic within a directory | assumed; holds on NTFS and on POSIX filesystems |
| Directory entry durability after `rename` | **performed on Unix** (Phase 82C); **not available on Windows** through `std` |

Process-crash consistency is guaranteed everywhere, because the rename is atomic
with respect to other processes.

Power-loss durability of the commit marker is now guaranteed on Linux and macOS,
where the directory is `fsync`ed immediately after the rename. It is **not**
guaranteed on Windows: no directory fsync is reachable through `std` there
(measured — `FlushFileBuffers` on a directory handle returns
`ERROR_ACCESS_DENIED`). If the rename is lost, recovery treats the commit as
never having happened — the safe direction. See
[Filesystem-Durability.md](Filesystem-Durability.md).

## `fatal_persist`

`Chain::set_persist_fatal(true)` (set by the node) turns a durable-write failure
into `exit(70)`. Since Phase 82A the guard runs before any in-memory mutation,
so the process halts with memory still matching disk; since Phase 82B the
restart also discards any uncommitted tail, so the halted submission cannot
reappear as an active block.
