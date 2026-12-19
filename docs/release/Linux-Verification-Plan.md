# Isolated Linux verification: what it costs and how to run it

Written 2026-12-14 under the Cycle 28 GPU/harness decision, which asks for the
safe disk-space requirement and a plan, and says not to start all seven VMs or
delete historical evidence. **Nothing here has been run.** No VM was started to
produce this document; every number below is measured on the host.

---

## 0. What Linux verification is actually for

Exactly five integration targets, and nothing else:

| target | lines | gate |
|---|---|---|
| `tests/econ_node_send_encrypted.rs` | 259 | `#![cfg(unix)]` |
| `tests/multihost_remote_control.rs` | 306 | `#![cfg(unix)]` |
| `tests/wallet_decrypt_cli.rs` | 300 | `#![cfg(unix)]` |
| `tests/wallet_migrate_cli.rs` | 295 | `#![cfg(unix)]` |
| `tests/wallet_pty_cli.rs` | 184 | `#![cfg(unix)]` |

They compile to nothing on Windows, so the 2,458-passing Windows gate covers
none of them: four of the five are wallet-credential paths and the fifth is
remote control over a Unix socket. They are the only coverage gap a Linux run
closes. It is a real gap and a small one, and conflating it with anything
larger would be the error this document exists to avoid.

**What a Linux run does NOT give.** It is one more guest on this one laptop.
It is not a second operator, it is not independent verification, and it does
not touch M-22. The decision says so and this plan does not argue otherwise.

---

## 1. The measured disk requirement

Inputs, measured on the host:

| item | size |
|---|---|
| tracked source (1,001 files, harness included) | 10.1 MB |
| dependency closure, 91 crates in `Cargo.lock` | 86 MB (`~/.cargo/registry`) |
| Rust toolchain, `rustup` + `cargo` + one stable `std` | ~1.5 GB |
| `libveltris` rlib, debug | 244 MB |
| all dependency rlibs, debug | 755 MB |
| `veltris-node` + lib, debug | 673 MB |
| build-script output | 79 MB |

The Windows `target/debug` is 17 GB, and that figure must not be carried over:
**9.9 GB of it is `.pdb` files**, which exist only on MSVC. Linux embeds debug
info in the ELF images instead, so a Linux build of the same tree is smaller in
total but its binaries are individually much fatter. A *targeted* build — the
library, `veltris-node`, and five test binaries, not the other 87 targets —
lands at roughly **3–4 GB** of build output.

**Guest requirement: 12 GB free inside the VM.** That is 5.5 GB of real need
(toolchain, registry, source, targeted build) with roughly a 2× margin, because
a cargo build that runs out of space fails in ways that look like compiler
errors and cost more to diagnose than the disk costs to provide.

**Host requirement: 15 GB free, and that is the binding constraint.** The guest
disks are dynamically allocated and every VM here runs on a differencing image,
so whatever the guest writes the host allocates. A new snapshot taken before
the run — which isolation wants — adds a further differencing layer.

Host state as measured: **70.5 GB free, 92.4% used.** A single targeted run
fits with room to spare. Two things make that less comfortable than it sounds:

* `Veltris-Debian13` already occupies **95.47 GB on disk** for a 60 GB virtual
  disk, across **5 snapshots**. The VM directory as a whole is **197.9 GB**.
* This repository's own `target/` is **21.3 GB**, and it grew during the GPU
  work because `VELTRIS_REQUIRE_CUDA=1` and `--release` each produce a separate
  artefact set.

`cargo clean` on the host would free ~21 GB and costs only rebuild time. It is
the cheapest headroom available and it destroys no evidence. Deleting a VM
snapshot would free more and **must not be done** — those are historical
evidence.

---

## 2. Which VM, and why

| VM | OS | RAM | CPUs | on disk | snapshots | state |
|---|---|---|---|---|---|---|
| `Veltris-Debian13` | Debian 13 Trixie | 4 GB | 4 | 95.47 GB | 5 | poweroff |
| `veltris-m3b-deb13` | Debian 13 Trixie | 4 GB | 4 | 63.26 GB | 3 | poweroff |
| `Veltris-Node-A` | — | — | — | 20.9 GB | 3 | poweroff |
| `Veltris-Node-B` | — | — | — | 15.53 GB | 1 | poweroff |
| `Veltris-L19-Disposable` | Debian | 1 GB | 2 | 2.71 GB | 2 | **aborted** |
| `Veltris-Sign` | — | — | — | — | — | poweroff |
| `Veltris-Recover-TMP` | — | — | — | 0 GB | — | poweroff |

**Use `veltris-m3b-deb13`.** Same specification as `Veltris-Debian13` — 4 GB
and 4 CPUs, which a Rust build wants — on a 32 GB smaller footprint and two
fewer snapshots, so a new differencing layer is cheaper.

Explicitly not `Veltris-L19-Disposable`, despite the name: 1 GB of RAM will not
link this crate, it has 2 CPUs, its `SATA-0-0` is `none` so it has no boot disk
attached, and it is in `aborted` state. `Veltris-Sign` is the signing VM and
has no business compiling anything.

**One VM is started. Not seven.**

---

## 3. The run

1. **Free the host first.** `cargo clean` in the repository (~21 GB). Confirm
   ≥15 GB free before touching VirtualBox. Do not delete a snapshot.
2. **Snapshot `veltris-m3b-deb13` before starting it,** so the run is revertible
   and the guest's prior state is preserved rather than mutated.
3. **Start that one VM, headless.**
4. **Get the source in without a network path.** A read-only shared folder of
   the repository, or `VBoxManage guestcontrol copyto` of a `git archive`
   tarball. The guest must not fetch from a remote, both because the branch is
   unpushed and because `--locked --offline` is the build contract: carry
   `~/.cargo/registry` in the same way (86 MB).
5. **Build and run only the five, and name them:**
   ```
   cargo test --offline --locked --no-fail-fast \
     --test econ_node_send_encrypted --test multihost_remote_control \
     --test wallet_decrypt_cli --test wallet_migrate_cli --test wallet_pty_cli
   ```
   `VELTRIS_DISABLE_CUDA=1`, because the guest has no GPU and the production
   release configuration is CPU-only anyway. Not a full `cargo test`: 87 other
   targets would be rebuilt for nothing, at several times the disk.
6. **Record per-target counts, not a verdict.** Passed, failed, ignored, for
   each of the five, plus the toolchain version. A target that reports zero
   tests is reported as zero, never as covered — the accounting rule the
   previous decision set.
7. **Capture the log out of the guest, then power off and revert to the
   snapshot from step 2.** The result is the log; the guest is not the record.

**Must not happen in that guest:** no public-testnet connection, no mining
against a live network, no real wallet or signing key, no restoring of chain
state. The five targets create their own fixtures in temp directories.

---

## 4. Two requirements this does not close, stated so they are not lost

* **Authenticated IPC between separate non-privileged Windows principals.**
  Still unimplemented, and still the control that would replace `same-account`
  signing trust. A Linux run says nothing about it: it is a Windows security
  boundary, it needs two real Windows accounts, and it stays open until it is
  independently tested.
* **Power-loss durability on sacrificial storage.** A separate acceptance
  requirement, not a Linux one. It needs storage that may be destroyed and a
  real interruption, not a graceful shutdown inside a VM, and reverting a
  snapshot afterwards is not the same as surviving the event.

---

## 5. Related

* `docs/release/Harness-Import-Proposal.md` and `harness/README.md` — the
  Windows side, which has the same skipped-is-not-passed problem.
* `docs/release/Mainnet-Ceremony-Authorization-Boundary.md`.
