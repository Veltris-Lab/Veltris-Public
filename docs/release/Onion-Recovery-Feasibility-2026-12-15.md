# Onion recovery: the three prerequisites, measured

Read-only throughout. The original VM was not started, no disk was opened for
writing, and no private-key byte was read, decoded or exported. Every disk's
mtime is unchanged after this assessment.

## Prerequisite 1 — the differencing chain can be accessed safely: **SATISFIED**

Verified from the **disks themselves**, not from `Veltris-Debian13.vbox`. Reading
the VDI header of each file (signature at `0x40`, image type at `0x4C`, self UUID
at `0x188`, parent UUID at `0x1A8`) gives a chain that closes:

| file | type | self UUID | parent UUID |
|---|---|---|---|
| `Veltris-Debian13.vdi` | 1 — base | `ed79fb70-…7b16` | all zeroes |
| `{2605b6de-…}.vdi` | 4 — differencing | `2605b6de-…` | `ed79fb70-…7b16` |
| `{2b8773ab-…}.vdi` | 4 — differencing | `2b8773ab-…` | `2605b6de-…` |
| `{8e7821df-…}.vdi` | 4 — differencing | `8e7821df-…` | `2b8773ab-…` |
| `{64c7fe41-…}.vdi` | 4 — differencing | `64c7fe41-…` | `8e7821df-…` |
| `{08f7f0fe-…}.vdi` | 4 — differencing | `08f7f0fe-…` | `64c7fe41-…` |

Every signature is `0xbeda107f`. **Every parent UUID is the previous file's self
UUID**, with no gap and no fork, and only the base has a null parent. The chain is
complete, coherent and readable without VirtualBox and without starting anything.

This matters more than confirming the `.vbox` was right: a configuration file can
describe a chain whose files no longer agree with it. These files agree with each
other.

## Prerequisite 2 — sufficient storage: **NOT SATISFIED for a full clone**

| | |
|---|---|
| chain total (6 files) | **92,882,862,080 bytes = 86.5 GB** |
| `C:` free | **61.2 GB** (down from 64 GB; this cycle's builds) |
| **shortfall** | **25.3 GB** |
| largest single file | 24.4 GB (`Veltris-Debian13.vdi`) |

## Prerequisite 3 — a protected backup destination: **NOT SATISFIED**

The only non-system volume is `D:` — **27.7 GB free of 28.7 GB, FAT32,
removable** — and it is disqualified three times over:

1. **It is the Debian 13.7.0 installation medium**, not blank storage: it carries
   `.disk/`, `EFI/`, `README.mirrors.html` and a Debian shortcut. Writing a backup
   here would damage a tool that is presumably still wanted, and the Linux
   verification work in particular may need it.
2. **FAT32 caps a file at 4 GB.** Five of the six disks exceed that; the largest
   is 24.4 GB. The chain cannot be copied here whatever the free space says.
3. 28.7 GB total is smaller than the chain regardless.

**No adequate destination exists on this host.** External storage is required, and
it must be NTFS or exFAT rather than FAT32.

## Two routes, and the cheap one is also the less invasive one

### Route A — clone the chain and mount it read-only

What the six-step procedure assumed. Needs the full 86.5 GB staged plus a
destination, so it needs roughly **120 GB of external storage** and the shortfall
closed. It is the thorough route: it recovers `hostname` and the whole
`/var/lib/tor/veltris-bootstrap/` directory, giving a third independent
confirmation of the address.

### Route B — copy the leaf alone and carve at the known offset

Available **today**, and strictly less invasive:

* The leaf is **12.1 GB and fits in 61.2 GB free** with room to spare.
* The target offsets are already known and confirmed: the bootstrap's public key
  at **1,340,350,464** base32s to all 256 bits of the published address, and its
  secret-key header sits at **1,340,346,368** — exactly one 4,096-byte block
  before it.
* Tor's `hs_ed25519_secret_key` is 96 bytes: a 32-byte header then 64 bytes of
  key. Recovery is a copy of 96 bytes at a confirmed offset — **no mount, no
  parent disks, no VirtualBox, and nothing started**.

**Why the leaf alone is sufficient here, and when it would not be.** A
differencing disk holds only blocks written since its parent, so reading an
arbitrary file from it generally requires the whole chain. It is sufficient *in
this case* because the bytes are demonstrably physically present in the leaf —
that is how the public key was read at all.

**What Route B cannot do:** it cannot read `hostname`, so it gives no third
confirmation; and it touches the secret key, which Route A's mount also would.
Either way the key must go straight into an encrypted container, never to a log, a
terminal or a repository.

**Recommendation: Route B, after a destination exists** — the key material is
160 bytes in total, so the protected destination it needs is a small encrypted
container on any removable NTFS or exFAT volume, not 120 GB of staging. Route A
remains the right choice if an independent confirmation from `hostname` is wanted
before the identity is trusted.

## What is still required before any recovery runs

1. **External storage**, NTFS or exFAT: ~20 GB for Route B, ~120 GB for Route A.
   Not `D:`.
2. **A passphrase held by a person**, for the encrypted container. Not stored on
   this host, not in the repository, and not typed into this session.
3. **Your authorization.** Nothing above has been executed, and actual recovery,
   service startup, network publication and seed changes each remain separately
   unauthorized.

## Unchanged by this assessment

* `{08f7f0fe-…}.vdi`: 12,960,399,360 bytes, mtime `2026-12-05 04:30`.
* The five parents: mtimes `2026-10-15 19:56` through `2026-10-20 23:05`.
* **Do not delete a snapshot to free space.** Merging one writes to the chain, and
  this leaf is evidence. Freeing 25.3 GB must come from somewhere else entirely.
