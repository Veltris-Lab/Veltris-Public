# Veltris Roadmap

A realistic, public roadmap organized as **Completed · In Progress · Future**.
**No dates are promised** — Veltris is a volunteer, community-driven project and
priorities shift with contributions and findings. **Mainnet has no announced
launch date and cannot be launched by any current build.**

Reflects the state at **`v0.1.37`**, Phase 127, after M3B (2026-09-27). The RC3
private-beta release candidate was packaged but **not tagged**; `v0.1.37-beta-rc1`
and `-rc2` are the tagged candidates.

---

## ✅ Completed

- **Core chain** — blocks, transactions, Merkle proofs/SPV, cumulative-work fork
  choice and reorg, O(1) indexes, and full-chain revalidation on load.
- **P2P networking** — header-first sync, inventory gossip, peer book with
  misbehavior scoring + temporary bans, mempool sync, and anti-spam mempool
  policy. **Inbound connection limits** (default 128 total / 8 per IP) close
  audit finding **M-1**.
- **VeltrisHash v1** — a memory-hard, integer-only PoW with a frozen spec, a
  reference implementation + test vectors, and a **CUDA backend that reproduces
  the CPU reference bit-for-bit**. Live on **devnet and beta**.
- **Mining ecosystem** — CPU miner, CUDA GPU miner, a mining pool, and a faucet.
- **Wallet** — Ed25519 keys/addresses, signing, wallet files, and send RPC/UI.
- **Storage v2** — an append-only, crash-safe store with atomic commits,
  migration + rollback, a single-writer directory lock, and a fault-injection
  suite. **The default** since RC3 readiness.
- **Storage v2 certification** — v1→v2 migration and rollback certified at
  ≥100k blocks; the 72-hour high-churn soak passed (72.05 h).
- **Operability** — `/health`, `/ready`, Prometheus `/metrics`, bootstrap
  diagnostics, a `status` command, a built-in block explorer, and structured
  logging.
- **New-user launcher (`veltris`)** — one-command startup, a first-launch wizard,
  a live status screen, `veltris doctor` diagnostics, and crash-recovery
  guidance. (RC3.)
- **Networks** — `devnet`, `beta` (private, invitation-only), and `testnet`
  profiles with isolated identities and cross-network rejection tests.
- **Quality harnesses** — unit + property tests, `attack-sim`, `fuzz-smoke`
  (14 targets), `net-sim`, `stress`, `bench`, and a `soak` harness, wired into CI.
- **Private-beta readiness** — packaged Windows binaries + checksums + manifest,
  release/upgrade notes, a fair-launch policy, and tester/coordinator onboarding
  docs, through the **RC3** release candidate (packaged; not tagged).
- **Kernel-managed process locking** — an abruptly killed node restarts with no
  operator action (Phase 127 M3R; validated on Linux, Windows accepted with
  rationale pending a Windows runtime battery).
- **Linux deployment** — install, systemd service, upgrade and rollback, firewall
  and log rotation validated on Debian 13 (Phase 127 M3B: 33 of 33 scenarios plus
  a reboot test; see
  [M3B-Linux-Validation-Report.md](docs/release/M3B-Linux-Validation-Report.md)).
  Other distributions are untested.
- **Faucet hardening** — budget cap, cooldowns, kill switch, and abuse reporting
  (Phase 127 M5).
- **Repository & contributor readiness** — README, architecture, governance,
  security policy, code of conduct, contributing guide, issue/PR templates, and
  CI (fmt / check / test / build).

## 🔄 In Progress

- **Private beta operation** — running the invitation-only `beta` network and
  triaging tester feedback toward a stable beta release.
- **Repository publication** — pushed to GitHub; not yet publicly readable. Public
  visibility and the seed-list publication location are pending.
- **Public testnet (Phase 127)** — multi-host seed deployment (M4), a 24-hour soak
  (M6), publication and independent reproduction (M7), then genesis (M8), gated
  by the launch gates in
  [Phase-127-Plan.md](docs/release/Phase-127-Plan.md) §6.

## 🔭 Future

- **Public seed infrastructure** — stable seed nodes run by independent
  operators, and a published, authenticated list of their addresses so outside
  operators can bootstrap ([Static-Bootstrap-Policy](docs/testnet/Static-Bootstrap-Policy.md)).
- **Docker validation** — build and smoke-test the container image on a real
  Linux host (templates exist under [`deploy/`](deploy/), unvalidated).
- **Wallet & explorer ecosystem** — reference wallet integrations, third-party
  wallet support, and a richer web explorer beyond the built-in HTML + JSON.
- **SDKs** — client libraries for common languages built on the RPC/API.
- **Testnet/mainnet VeltrisHash switch** — move testnet (and eventually mainnet)
  from SHA-256 to VeltrisHash via the coordinated [governance process](GOVERNANCE.md).
- **M-2 remediation** — block-timestamp bounds, deferred to a coordinated
  consensus upgrade (see [SECURITY-AUDIT.md](SECURITY-AUDIT.md)).
- **Security assurance** — a coordinated **bug bounty** and an **independent
  external review/audit** of consensus, storage, and cryptography. *None has
  occurred yet — do not represent the software as audited.*
- **Mainnet readiness review** — a formal, public readiness assessment covering
  consensus stability, storage certification, security review, and network
  health. **Only after** the above; **no date is announced.**

---

Want to help move something forward? Check the `help wanted` / `good first issue`
labels and [CONTRIBUTING.md](CONTRIBUTING.md).
