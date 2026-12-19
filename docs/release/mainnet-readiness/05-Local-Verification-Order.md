# Local operational verification — precise execution order

**Status: PREPARED, NOT EXECUTED.**

Ordered so that each step's prerequisite is satisfied before it, and so that the
cheapest blocker is discovered first. **Steps 1 and 3 cannot proceed without
operator action; step 4 can run today.**

---

## Prerequisite summary

| step | admin? | storage? | operator participation? | can run today |
|---|---|---|---|---|
| 1 — two-account IPC | **YES** | no | **YES** — accounts and passwords | **no** |
| 2 — five Unix targets | no | ~10 GB to free | no | **not until RAM/disk freed** |
| 3 — power-loss durability | **YES** (VBoxManage) | **8 GB sacrificial** | **YES** | **no** |
| 4 — provenance and artifacts | no | no | no | **YES** |

**Run step 4 first.** It is the only one with no external dependency, and it
validates the candidate the other three test against.

---

## Step 4 (run first) — provenance and artifact verification

No prerequisites. Establishes that the thing being tested is the thing that was
reviewed.

1. `git rev-parse HEAD` — confirm `b5b8c60` for source, `51eaafb` for docs.
2. `git diff --stat 58353ac..HEAD -- <the twelve>` → must be **empty**.
3. `git log --format=%H 3bba3eb..HEAD -- <the twelve>` → must print **only**
   `58353ac90bf86421f4d145a6068756bb40aba542`.
4. `cargo build --offline --locked --release`, then record each binary's SHA-256.
5. `cargo fmt --all --check` → clean.
6. Full regression; record **both** exit statuses from the process, not from the
   wrapper and not from a notification.
7. Record the manifest entry count and compare against the previous frozen package.

**Known caveat:** a `cargo` exit of 0 with a missing binary is a *location* fault,
not a success — verify each artifact exists at the expected path rather than
inferring it from the exit code. This has produced a voided run before.

---

## Step 1 — live two-account IPC

### Requires from the operator
* **Administrator elevation.** This session is not elevated
  (`IsInRole(Administrators) = False`, running as a non-elevated local account). Account
  creation cannot be attempted from here, and will not be.
* Two **disposable, non-privileged** local accounts, created by the operator, with
  passwords the operator sets and **never shares**. No existing account is modified.

### Procedure (operator runs the elevated parts)
1. Operator creates `veltris-ipc-a` and `veltris-ipc-b`, both standard users.
2. Operator records each account's SID (`wmic useraccount get name,sid`) and
   supplies **only the SIDs**.
3. Server runs as `veltris-ipc-a`, configured to accept **only** A's SID.
4. **Positive:** a client as A connects, submits signed terms, receives a result.
5. **Negative:** a client as B attempts to connect. Must fail **at `CreateFile`
   with `ERROR_ACCESS_DENIED` (5)**.
6. **Criterion 3 — the one nothing substitutes for:** the SID the server reports must
   be the **kernel's** view of the caller, obtained from the pipe, not the server's
   own identity. Verify by having A and B *both* authorized and confirming the
   server distinguishes them.
7. Modified terms rejected. Replayed nonce rejected.
8. No same-account signing fallback.
9. Abrupt client disconnect mid-transaction fails closed.
10. Operator deletes both accounts.

### Why the existing 30 passing tests do not cover this
**A server that always reported its own SID would pass all 30.** Criterion 3 is
precisely the thing the single-account suite cannot see. A failure **later** than
`CreateFile` means the kernel admitted the connection and our code refused it —
weaker, and recorded as such rather than as a pass.

Participant signing stays **disabled**; disposable wallets and test records only.

---

## Step 2 — the five Unix-only targets

### Requires
~10 GB disk freed and sufficient RAM. **Do not start a Linux VM until both are
met** — an under-resourced VM produces failures that are indistinguishable from real
defects and wastes the run.

### The five, named
`tests/econ_node_send_encrypted.rs`, `tests/multihost_remote_control.rs`,
`tests/wallet_decrypt_cli.rs`, `tests/wallet_migrate_cli.rs`,
`tests/wallet_pty_cli.rs`.

On Windows these are `#![cfg(unix)]` and contain **no tests at all** — not skipped
tests. **The Windows run says nothing about them in either direction.** This is why
they must actually run on Linux and cannot be inferred.

### Procedure
1. Use `veltris-m3b-deb13` or a fresh Debian 13 VM. **Never `Veltris-Debian13`** —
   it is evidence and holds the onion identity.
2. Clone the candidate at `b5b8c60`; verify the commit hash on the VM.
3. Install the pinned toolchain `1.97.0`.
4. `cargo test --locked --test <each of the five>` individually, so one target's
   failure does not mask another's.
5. **Record each target's own test count.** A target that reports zero tests on
   Linux too would mean the gate is narrower than assumed and must be investigated,
   not recorded as a pass.
6. Also run the full library gate on Linux and compare against the Windows 2,128 —
   **the first cross-platform comparison this project will have.**

---

## Step 3 — interrupted-write and power-loss durability

### Requires
* **Administrator** for `VBoxManage` host-cache control.
* An **8 GB sacrificial** virtual disk that is **never the boot disk**.
* A separate sacrificial VM — **not** `veltris-m3b-deb13`, **not**
  `Veltris-Debian13`.

### Non-negotiable settings
```
VBoxManage storagectl <vm> --name <ctl> --hostiocache off
```
**This is the single setting that decides whether the experiment is real.** With the
host cache on, the host absorbs writes the guest believes are durable and the test
measures nothing.

### Method
Use **`dm-log-writes`** so recovery can be replayed to **every** flush boundary,
rather than killing the VM once and inspecting one arbitrary point. A single kill
tests one moment; `dm-log-writes` tests all of them.

### Each run must establish
1. The chain store opens after interruption.
2. The tip is a block that was actually committed.
3. No index disagrees with the chain.
4. Wallet files are either the old or the new version, never a torn mixture.
5. The data-directory lock is reacquirable.
6. **A deliberately corrupted control is detected** — otherwise the test cannot
   distinguish durability from an absent integrity check.

### Explicitly rejected
**A VM snapshot revert is not power-loss evidence.** It restores a consistent
captured state and tests nothing about interrupted writes. Rejected again here so it
is not reintroduced as a shortcut.

---

## What the operator must decide or supply

1. **Elevation**, for steps 1 and 3 — the single largest local blocker.
2. **Two disposable accounts**, passwords never shared.
3. **~10 GB freed**, for step 2.
4. **An 8 GB sacrificial disk**, for step 3.
5. **A removable NTFS or exFAT volume**, for the separate recovery work.
