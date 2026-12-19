# Operator action sheet — the two tests that cannot be run from this session

Both are prepared and **neither has been started**. No Windows account has been
created, no password read or changed, no secret key recovered or exported, no
bootstrap restarted, and no historical VM disk modified.

Each section lists what must be true **before** you begin, then the exact actions,
then how to tell whether it passed.

---

# Test 1 — the live two-account signing IPC

Detail in [Two-Account-IPC-Setup-2026-12-15.md](Two-Account-IPC-Setup-2026-12-15.md).
**Three of the six acceptance criteria are already closed** and are not retested
here: modified terms and replayed nonces, no same-account fallback, and abrupt
disconnection.

## Prerequisites — all four must hold

| | prerequisite | how to check | currently |
|---|---|---|---|
| P1 | **An elevated PowerShell** | `([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole("Administrators")` → `True` | **this session: `False`** |
| P2 | Two account names not already in use | `Get-LocalUser` lists neither `vtest-signer` nor `vtest-requester` | satisfied |
| P3 | Two passwords **you** choose | not typed into this session, not reused from any real account | yours to do |
| P4 | The harness binary built | `target\debug\veltris-sign-ipc-harness.exe` exists | **does not exist — ~60 lines, written on your approval** |

**P1 is the only hard blocker.** P4 is work I will do as soon as you approve the
accounts; I have deliberately not written a binary targeting accounts that may
never exist.

## The actions, in order

1. Create the two accounts (`New-LocalUser`), **neither in Administrators** — an
   elevated requester can take ownership of the pipe and the test proves nothing.
2. Record both SIDs (`(Get-LocalUser …).Sid.Value`). **SIDs are safe to paste back
   to me; passwords are not.**
3. Grant both accounts read+execute on `target\debug` and give each a writable
   scratch directory.
4. Run the signer, then the requester, each under `runas` with **you** typing the
   password. **Not `/savecred`** — it caches the credential for every later
   `runas`.
5. Run the negative: the same requester command as a **third** principal.
6. Run the replay: the requester repeating its first nonce.
7. Tear down, including `icacls /remove` so no orphaned SID is left in a DACL.

## How to tell whether it passed

* **Criterion 3 is the one that matters** and the one no existing test can reach.
  The signer must print the **requester's** SID, read from the kernel — not its
  own. A server that always reported its own identity satisfies every one of the
  30 tests passing today.
* The negative must fail **at `CreateFile`, with `ERROR_ACCESS_DENIED` (5)**. A
  failure anywhere later is a *different and weaker* result: it would mean the
  kernel admitted the connection and our code refused it. Record it as such rather
  than as a pass.

## Limits that survive a pass

It proves the boundary between two local accounts on one machine. It says nothing
about a service account, a domain principal, or a token holding
`SeDebugPrivilege` — which opens the pipe whatever the DACL says. Participant
signing stays disabled throughout; the harness authorizes *terms* and produces no
signature over any real transaction.

---

# Test 2 — the original onion identity recovery

Detail in [Onion-Recovery-Feasibility-2026-12-15.md](Onion-Recovery-Feasibility-2026-12-15.md).
The identity is **already confirmed** from public key material: the 32 bytes at
offset 1,340,350,464 base32 to all 256 bits of the published address. What remains
is *possession*, not identification.

## Prerequisites

| | prerequisite | currently |
|---|---|---|
| P1 | **The differencing chain readable** | **satisfied** — verified from the VDI headers themselves; every parent UUID is the previous file's self UUID |
| P2 | **External storage, NTFS or exFAT** | **NOT satisfied.** ~20 GB for Route B, ~120 GB for Route A |
| P3 | **A protected backup destination** | **NOT satisfied.** `D:` is the Debian 13.7.0 install medium *and* FAT32, whose 4 GB file cap excludes five of the six disks regardless |
| P4 | **A passphrase held by a person** | yours — not on this host, not in the repository, not typed into this session |
| P5 | Separate authorization to recover | **not given, and not assumed** |

**P2 and P3 are one purchase.** Any removable NTFS or exFAT volume satisfies both
for Route B.

## Two routes — pick before buying storage

**Route B, recommended.** Copy the leaf alone — 12.1 GB, which **fits in the
61.2 GB free today** — and read 96 bytes at the confirmed offset 1,340,346,368.
No mount, no parent disks, no VirtualBox, nothing started. It works only because
those bytes are demonstrably physically present in the leaf, which is how the
public key was read at all. **It cannot read `hostname`, so it gives no third
independent confirmation.**

**Route A, thorough.** Clone all six disks and mount read-only. ~120 GB. Recovers
`hostname` and the whole hidden-service directory, giving that third confirmation.

## Standing constraints

* **Never delete a snapshot to free space.** Merging one *writes to the chain*, and
  this leaf is evidence. The 25.3 GB shortfall must be closed from elsewhere.
* The original VM is not started, and the original disks are never opened for
  writing.
* The key goes straight into an encrypted container — never a log, a terminal, a
  repository, or a message to me.
* Actual recovery, service startup, network publication and seed changes each
  remain **separately unauthorized**.

---

# What I need from you to proceed

* For Test 1: approval to create the two disposable accounts, after which I write
  the harness binary and give you the exact command lines.
* For Test 2: a removable NTFS or exFAT volume, and a choice between Route A and
  Route B.

Nothing else is blocked on you; the remaining local work is storage and time.
