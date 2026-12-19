# Filesystem Durability Audit

Every write involved in committing a storage-v2 block, and what each platform
actually guarantees about it. Produced by Phase 82C Task 1.

Nothing here is claimed on the basis of undocumented or incidental behavior.
Where a guarantee could not be established from documentation or measurement, it
is listed as **not guaranteed** rather than assumed.

## Writes in a committed block

In commit order. "Sync" is the call as it appears in `src/storage_v2.rs`.

| # | Operation | File | Call | Sync | Purpose |
|---|---|---|---|---|---|
| 1 | append record | `blocks.dat` | `write_all` | **`sync_all`** | block bytes + CRCs durable |
| 2 | append locator | `blocks.idx` | `write_all` | **`sync_all`** | rebuildable cache kept in step |
| 3 | write staged metadata | `metadata.json.tmp` | `File::create` + `write_all` | **`sync_all`** | new tip + watermark durable *before* it is visible |
| 4 | publish | `metadata.json` | `std::fs::rename` | — | **the commit point**: atomic replace |
| 5 | publish the directory entry | containing directory | `File::open(dir).sync_all()` | **`sync_all`** (Unix only) | make the rename itself durable |

`sync_all` (not `sync_data`) is used for 1–3 deliberately: each is an append or a
create, so the file *length* changes, and length is metadata. `sync_data`/
`fdatasync` is permitted to omit metadata a reader does not strictly need, so it
is the wrong tool for an append-only log.

Step 5 is new in Phase 82C. Steps 1–4 are unchanged.

## What each platform guarantees

### `write()` / `flush()`
No durability on any platform. Data may sit in the page cache indefinitely; a
flush of Rust's `BufWriter` only moves bytes into the kernel. Never relied upon
here for durability.

### `sync_all()`

| Platform | Maps to | Guarantee |
|---|---|---|
| Linux | `fsync(2)` | File data **and** inode metadata durable on the device, subject to the device honoring cache-flush |
| macOS | `fsync(2)` | Reaches the drive, but **macOS `fsync` does not force the drive to flush its own write cache**; `F_FULLFSYNC` is required for that. Rust's `sync_all` does not issue `F_FULLFSYNC` |
| Windows | `FlushFileBuffers` | File data and metadata flushed to the device |

The macOS caveat is a documented Apple behavior, not a suspicion, and it means
**macOS durability is weaker than Linux durability for the same code**.

### `rename()`

| Platform | Maps to | Guarantee |
|---|---|---|
| Linux / macOS | `rename(2)` | **Atomic** replace within a filesystem: a concurrent observer sees old or new, never partial |
| Windows | `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` | Atomic replace on NTFS |

Atomicity is not durability. On all three platforms the rename may be atomic and
still be lost to a power cut if the directory entry has not been persisted.

### Directory sync

| Platform | Available through `std`? | Notes |
|---|---|---|
| Linux | **Yes** | `File::open(dir)?.sync_all()` → `fsync` on the directory fd. This is the standard POSIX idiom |
| macOS | **Yes** | Same idiom; subject to the same `F_FULLFSYNC` caveat above |
| Windows | **No** — measured | `File::open` on a directory fails with `ERROR_ACCESS_DENIED`. Opening with `FILE_FLAG_BACKUP_SEMANTICS` succeeds, but `FlushFileBuffers` on that handle then also fails with `ERROR_ACCESS_DENIED`, because it requires `GENERIC_WRITE`, which a directory handle cannot carry |

The Windows result was established by running both variants on this machine
(Windows 11, NTFS), not inferred:

```
PLAIN_OPEN=err(Access is denied. (os error 5))
BACKUP_SEM_OPEN=ok SYNC=err(Access is denied. (os error 5))
```

## Filesystem assumptions

| Filesystem | Rename atomic | fsync(file) persists data | fsync(dir) persists the entry | Notes |
|---|---|---|---|---|
| **ext4** (`data=ordered`, default) | Yes | Yes | Yes | The directory fsync is required; ext4 has historically not persisted renames without it |
| **XFS** | Yes | Yes | Yes | Same requirement |
| **APFS** | Yes | Reaches device, **drive cache not flushed** without `F_FULLFSYNC` | Yes, with the same caveat | Weakest of the three under power loss |
| **NTFS** | Yes | Yes | **Not reachable** via `std` | Metadata operations are journaled, which protects filesystem *consistency*; it does not by itself guarantee that a specific rename is on the platter at return |

Explicitly **not** covered: network filesystems (NFS, SMB), overlay/container
layers, and virtual-machine disk caches. Each can weaken or reorder all of the
above, and none has been tested.

## Windows: the mechanism that would work, and why it is not used

The documented Win32 way to force a rename to disk is
`MoveFileEx(.., MOVEFILE_WRITE_THROUGH)`, which "does not return until the file
has actually been moved on the disk". `std::fs::rename` does not pass that flag,
and there is no way to request it through `std`.

Using it would require a Win32 binding (`windows-sys` or equivalent) plus an
`unsafe` call. Phase 82C's constraints say not to reduce portability for one
platform's guarantee, and this crate currently has **no platform-specific
dependencies at all** — its entire dependency set is portable Rust. Taking a
Windows-only FFI dependency to close a gap on the platform Veltris nodes are
*least* likely to run in production (deployment artifacts are Linux: Dockerfile,
systemd units) is the wrong trade at this stage.

It is recorded as a real, available option rather than an impossibility.

## Net position

| Guarantee | Linux | macOS | Windows |
|---|---|---|---|
| Block record durable before the marker is written | Yes | Yes (drive cache caveat) | Yes |
| Marker staged durably before publish | Yes | Yes (drive cache caveat) | Yes |
| Publish is atomic | Yes | Yes | Yes |
| Publish is durable against power loss | **Yes** (Phase 82C) | Partially — entry synced, drive cache not forced | **No** |
| Process-crash atomicity | Yes | Yes | Yes |

Process-crash atomicity, established in Phase 82B, is unchanged and holds
everywhere. Phase 82C strengthens the power-loss case on Unix and leaves
Windows documented rather than silently assumed.
