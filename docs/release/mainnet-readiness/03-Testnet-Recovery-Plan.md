# Public testnet recovery — execution-ready plan

**Status: PREPARED, NOT EXECUTED.** No recovery, mount, startup, publication or seed
change is authorized by this document.

---

## 0. What is actually established, and what is not

Stated precisely, because the difference governs every step below.

| claim | status |
|---|---|
| The onion **public** key is in the VDI chain at a known offset | **ESTABLISHED.** Base32 of the 32 bytes at offset 1,340,350,464 reproduces **all 256 bits** of the published `g4nddfct…` address |
| A 96-byte region consistent with the **secret** key sits at offset 1,340,346,368 | **LOCATED, NOT READ, NOT VERIFIED.** No byte of it has been examined |
| The secret key is **recoverable and usable** | **NOT DEMONSTRATED.** This is the gap |
| The differencing chain can be read | **ESTABLISHED** from the VDI headers themselves |
| Sufficient storage exists | **NO.** 86.5 GB required against 61.2 GB free — a **25.3 GB shortfall** |
| A protected backup destination exists | **NO** |
| The published chain's current height | **CANNOT BE VERIFIED FROM THIS HOST** — the onion service is down (SOCKS5 0x04) |

**On "the existing height-1 chain" — corrected 2026-12-16.** Three distinct events
share the name `veltris-public-testnet-1` and must not be conflated:

| event | genesis | status |
|---|---|---|
| **2026-10-14 pre-ceremony rehearsal** | `00d3be31aa87f2c3…` — **never in `public_testnet.rs` in any commit** | a local rehearsal, not the published network |
| **2026-11-04 public-testnet genesis** | `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`, timestamp `1793808250`, nonce `28` | **VERIFIED** against `src/econ_node/public_testnet.rs` and commit `1240b58` |
| **2026-11-12 founder-mined block 1** | 100 VLTR, no premine, block timestamp `1794499289` | **VERIFIED**; tip hash `00a316c1…` **awaiting verification** |

An earlier draft of this document attributed the height-1 record to the October 14
rehearsal. That was wrong: both height-1 facts are real and they are **different
chains**. The November record is corroborated three ways by commit `1240b58` — the
sealed ceremony transcript, a commit-reveal chain that still verifies with values
fixed two days before disclosure, and the live chain store.

**Current operational status cannot be inferred from any of this.** The service is
down; the historical records say what the chain *was*, not what it *is*.

**Finding the public key proves the identity is present. It does not prove the
secret key is intact, unencrypted, or loadable by Tor.** Treat recovery as
unproven until step 4 produces a matching address from the recovered key itself.

## 1. Storage prerequisites — the current hard blocker

| requirement | why |
|---|---|
| **NTFS or exFAT**, never FAT32 | FAT32's 4 GB file cap excludes five of the six disks outright |
| **≥ 90 GB free** for full-chain recovery, or **≥ 30 GB** for Route B | 86.5 GB chain + working space |
| **Removable or separate physical volume** | the source and the backup must not share a failure domain |
| Write-protected after capture | the backup is evidence |

**`D:` is disqualified three times over** and must not be used: it is the Debian
13.7.0 install medium, it is FAT32, and it is too small.

### Two routes

**Route A — full differencing chain.** Faithful; needs 86.5 GB; **blocked today**.

**Route B — the 12.1 GB leaf alone. Fits today, and is the recommended first
step.** The leaf is read directly with no mount, no parent disks, and no
VirtualBox. It is sufficient to attempt identity recovery. It is **not** sufficient
to recover chain data that lives in a parent image, so Route A remains required for
full chain recovery.

**Never delete a snapshot to free space.** Merging writes to the chain, and this leaf
is the evidence.

## 2. Safest supported method

Ordered most to least safe. **Do not skip to a later one because an earlier one is
inconvenient.**

1. **Read-only byte extraction from the leaf** (Route B). No VirtualBox, no mount,
   no VM start. Open the `.vdi` read-only, copy the 96-byte region to an encrypted
   container. **This is the recommended method.**
2. **Read-only loopback mount of a cloned chain** (Route A), on the clone, never the
   original.
3. **Starting the original VM — rejected.** It would write to the disks, change
   mtimes, possibly start Tor and publish the service. Prohibited by the governing
   directive and by good practice.

**Preconditions for any of the above:** the original VMs are powered off and stay
off; the originals are opened read-only; `Veltris-Debian13` is **evidence** and is
never the working copy; and a SHA-256 of the leaf is recorded before and after so any
accidental write is detectable.

## 3. Key custody and encrypted backup

1. The 96-byte region is written **only** into an encrypted container — never to a
   log, a console, a transcript, a scratch file, or this repository.
2. Passphrase supplied interactively by the operator. Never stored on the same
   volume, never in a script.
3. **At least two copies on separate physical media**, both encrypted.
4. The container's SHA-256 is recorded; the key bytes' hash is not published.
5. Working copies are shredded after verification.
6. **No step prints key bytes.** Verification compares *derived public* values only.

## 4. Read-only verification before any restoration

**The gate.** Recovery is not demonstrated until this passes.

1. Derive the ed25519 public key from the recovered secret key.
2. Base32-encode it with the v3 onion checksum and version byte.
3. **Compare against the published `g4nddfct…` address.**
4. A match proves recovery. A mismatch proves the region is not the key, or is
   encrypted, or is damaged — **and that is a result, not a failure to hide.**
5. Independently, confirm the chain's genesis matches `src/econ_node/public_testnet.rs`:
   hash `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`,
   `GENESIS_TIMESTAMP = 1793808250`, `GENESIS_NONCE = 28`, `GENESIS_TARGET = 2^248`,
   chain id `0x564C5443`.

**Nothing is restored and no service is started until step 3 matches.**

## 5. Restart and synchronization validation — requires separate authorization

In order: start with Tor **not** publishing; verify the local chain loads and its tip
matches what the backup contained; verify genesis still matches §4.5; only then
enable publication; confirm the onion address resolves to the **same** address;
connect a second node and confirm it syncs to the same tip.

## 6. Health checks before any mining is allowed

All must pass: genesis hash unchanged; chain id `0x564C5443`; tip height and hash
match the pre-restoration record; no fork; wallet balances match the pre-restoration
record; at least one independent peer syncing; the observer reporting on loopback.

**If any check fails, mining stays off.** A restored-but-wrong chain that then mines
is far worse than a chain that stays down.

## 7. Founder-mining disclosure and public correction

Two obligations, neither optional:

1. **Disclose** the pre-recovery issuance: every block mined by the founder,
   with heights, amounts and addresses, published before soliciting independent
   operators. Participants are entitled to know the distribution they are joining.
2. **Correct** any prior public statement about testnet uptime or participation that
   the outage falsified. The service has been unreachable; if anything published
   implies otherwise, it is corrected explicitly rather than quietly edited.

## 8. Independent participant onboarding

Covered by [04-Independent-Operator-Plan.md](04-Independent-Operator-Plan.md).
**The M-22 clock does not start at restoration** — see that document for the exact
starting event, which is later than operators generally expect.
