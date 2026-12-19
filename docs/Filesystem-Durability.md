# Filesystem Durability

What Veltris storage v2 guarantees about surviving a crash, a kernel panic, or a
power cut — and, just as importantly, what it does not.

Evidence and per-platform detail: [Filesystem-Durability-Audit.md](Filesystem-Durability-Audit.md).
Commit ordering: [Storage-V2-Commit-Protocol.md](Storage-V2-Commit-Protocol.md).

> **No consensus, storage-format, metadata-schema or serialization change.**
> Phase 82C adds one `fsync` on Unix and documents the rest.

## Failure classes

These are routinely conflated; they have different guarantees here.

| Class | What happens | Page cache | Guarantee |
|---|---|---|---|
| **Process crash** | the node dies, OS keeps running | survives | **Full atomicity** — the page cache still holds every write, so the rename is either visible or not |
| **Kernel panic** | OS dies, hardware keeps power | **lost** | Same as power loss for anything not `fsync`ed |
| **Power loss** | machine loses power | lost | Only `fsync`ed data survives, and only if the drive honors cache flush |
| **Write-back delay** | writes sit in the page cache | pending | Not a failure by itself; it is why `fsync` placement matters |

Phase 82B established **process-crash atomicity**. Phase 82C addresses the
power-loss and kernel-panic classes.

## Guarantees

**On all platforms:**

- A block record is `fsync`ed to `blocks.dat` before the commit marker that
  covers it is written. The marker can therefore never point past the end of the
  log — asserted directly in `tests/filesystem_durability.rs`.
- The staged marker (`metadata.json.tmp`) is `fsync`ed before it is published.
- Publication is an atomic rename: an observer sees the old marker or the new
  one, never a partial one.
- A process crash at any point leaves a store that recovers deterministically to
  the last committed tip.

**Additionally on Linux and macOS (new in Phase 82C):**

- The directory containing `metadata.json` is `fsync`ed after the rename, so the
  directory entry that publishes the commit is itself durable. Without this, a
  power cut can lose an atomic rename that had already returned successfully.

## Non-guarantees

Stated plainly, because each is a real limit and none is hypothetical.

1. **Windows: the commit rename is not power-loss durable.** There is no
   directory fsync available through `std` — measured: opening a directory with
   `FILE_FLAG_BACKUP_SEMANTICS` succeeds but `FlushFileBuffers` on the handle
   returns `ERROR_ACCESS_DENIED`. NTFS journaling protects filesystem
   *consistency*, not the persistence of one specific rename at return. The
   documented fix is `MoveFileEx(.., MOVEFILE_WRITE_THROUGH)`, which needs a
   Win32 FFI dependency this crate deliberately does not take.

2. **macOS: the drive's own write cache is not flushed.** `fsync` on macOS does
   not issue `F_FULLFSYNC`, and Rust's `sync_all` does not either. Data reaches
   the drive but may sit in its volatile cache.

3. **No power-loss test has been run.** Verifying this properly requires cutting
   power to real hardware between two syscalls. Nothing in the test suite claims
   otherwise; the tests verify *ordering* and *atomicity*, which is what the
   argument rests on, not persistence itself.

4. **The Unix directory fsync is compile-verified, not run.** It was type-checked
   against `x86_64-unknown-linux-gnu`, but this environment is Windows, so the
   `#[cfg(unix)]` branch has never executed here. It should be exercised on a
   Linux host before being relied on.

5. **Drives that lie.** Some consumer SSDs acknowledge a cache flush without
   completing it. No software guarantee survives that.

6. **Untested storage stacks.** Network filesystems (NFS, SMB), overlay and
   container layers, and VM disk caches can reorder or weaken every guarantee
   above.

## Worst case, bounded

If the commit marker is lost to a power cut, recovery reads the previous marker,
treats the record beyond it as an uncommitted tail, and discards it. The node
comes back one or more blocks behind what a submission reported as successful.

That is the **safe direction**: the chain is never inconsistent, never corrupt,
and never partially applied. The missing blocks are re-obtained from peers on the
next sync. The loss is bounded by the blocks committed since the last durable
directory update.

## Operational recommendations

- **Run production nodes on Linux with ext4 or XFS.** This is the configuration
  with the strongest guarantees, and it matches the shipped deployment artifacts
  (Dockerfile, systemd units).
- **Use a UPS for seed and archival nodes.** It converts the power-loss class
  into the process-crash class, which is fully covered.
- **Prefer drives with power-loss protection** (enterprise SSDs with capacitors)
  where the chain data matters.
- **Do not put a data directory on a network filesystem.** Atomic-rename and
  fsync semantics there are outside what has been audited.
- **Windows is supported for development and testing.** For a node whose data
  loss would matter, prefer Linux until the `MOVEFILE_WRITE_THROUGH` work is
  done.
- **Back up wallets independently.** Wallet files are not part of this commit
  protocol; see [Backup-Recovery.md](Backup-Recovery.md).

## Remaining risks

| Risk | Severity | Status |
|---|---|---|
| Windows commit rename not power-loss durable | Medium on Windows, none on Linux | Documented; `MOVEFILE_WRITE_THROUGH` available as follow-up |
| macOS drive cache not flushed | Medium on macOS | Documented; would need `F_FULLFSYNC` via FFI |
| Unix directory fsync never executed in this environment | Low | Compile-verified; needs a run on a Linux host |
| No real power-loss testing | Low–Medium | Would need dedicated hardware |
| Consumer drives ignoring flush | Low | Outside software control |

None of these can produce a corrupt or inconsistent chain. The failure mode in
every case is the same bounded one: the node returns to an earlier committed tip
and re-syncs.
