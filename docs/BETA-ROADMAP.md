# Veltris — Beta Roadmap

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The staged path from the current RC1 candidate to mainnet. Each stage has an
objective, objective success criteria, current blockers, and the exit conditions
that must all be true before advancing. Consensus/protocol are **frozen** across
the beta stages — changes that alter them belong to a coordinated upgrade, not a
beta rotation.

```
Private Beta RC1  →  Private Beta RC2  →  Expanded Beta  →  Public Testnet  →  Mainnet
```

---

## Stage 1 — Private Beta RC1  *(current)*

- **Objective:** validate the frozen build (`private-beta-rc1-candidate`,
  `5f3f4638`) with a small trusted group on the isolated beta network.
- **Success criteria:**
  - Testers connect, CPU/GPU/pool mine, send transactions, restart, and recover.
  - No consensus bug, no chain corruption, no accepted-invalid block/tx.
  - GPU miners run `--verify-gpu` bit-exact; no CPU-verify failures.
- **Blockers (operational):** ≥3 real seed hosts not yet provisioned; package not
  yet built + distributed; doc consolidation (D1–D7) pending. The 72 h
  certification soak passed in Round 2 (72.05 h).
- **Exit conditions:** all RC1 Critical/High issues resolved; regression checklist
  green; ≥3 testers complete the tester checklist; seeds stable for the window.

## Stage 2 — Private Beta RC2

- **Objective:** ship the first rotated build folding in RC1 fixes + operational
  completeness; broaden confidence on the same small group.
- **Success criteria:**
  - **72-hour certification soak completed** (0 crashes/violations/data-loss,
    GPU ≥95% participation).
  - Clean fresh-install + upgrade + rollback verified by ≥2 testers.
  - Storage v2 exercised by ≥2 testers with no data loss.
  - Documentation consolidated; tester onboarding is smooth (no blocking confusion).
- **Blockers:** dependent on RC1 outcomes; any unresolved High issue.
- **Exit conditions:** RC2 regression checklist green; zero open Critical/High;
  upgrade path proven; soak certification on file.

## Stage 3 — Expanded Beta

- **Objective:** widen to more testers and **more platforms** while still
  invite-only; stress the network with real diversity.
- **Success criteria:**
  - At least one **Linux** build validated end-to-end (node + mine + sync); ideally
    a second platform.
  - ≥3 distinct NVIDIA GPUs validated; multi-tester concurrent mining stable.
  - Seeds and pool stable under higher, more varied load; backup/restore rehearsed.
- **Blockers:** non-Windows binaries unvalidated; larger-scale storage growth
  (append-only path) not yet exercised at length.
- **Exit conditions:** multi-platform parity demonstrated; no consensus/corruption
  events across the expanded group; triage backlog cleared to Medium-or-below.

## Stage 4 — Public Testnet

- **Objective:** open, permissionless participation with public seeds — the first
  non-invite network. SHA-256 PoW on testnet by design.
- **Success criteria:**
  - Independent/second-reviewer pass on consensus + networking (external review).
  - Public seed infrastructure with DNS, monitoring, and an incident runbook.
  - Public docs + faucet hardening (abuse resistance) + a launch checklist executed.
  - Sustained multi-operator uptime with no consensus divergence.
- **Blockers:** no external audit yet; public seed hosting/DNS not provisioned;
  faucet abuse controls (beyond cooldowns/budget) for open access.
- **Exit conditions:** all Stage-3 exits met; external review complete; public
  launch checklist ([Public-Testnet-Launch-Checklist.md](Public-Testnet-Launch-Checklist.md)) green.

## Stage 5 — Mainnet

- **Objective:** launch the production network from a **fresh, fair genesis**.
- **Success criteria:**
  - Fair launch honored: **no premine, no privileged keys** (see
    [Fair-Launch-Policy.md](Fair-Launch-Policy.md)); genesis reproducible and
    publicly verifiable.
  - Extended public-testnet stability with independent miners/nodes and no
    consensus incidents.
  - Security review(s) closed; economic parameters finalized; genesis ceremony
    executed ([Genesis-Ceremony-Template.md](Genesis-Ceremony-Template.md)).
- **Blockers:** everything above; mainnet is currently **not launchable** in code
  by design.
- **Exit conditions:** governance sign-off; verified fair genesis; testnet track
  record; audits complete. Beta/testnet coins are **not** carried over.

---

### One-line stage summary

| Stage | Gate to advance |
|---|---|
| RC1 | Testers succeed; 0 consensus/corruption; RC1 High issues fixed |
| RC2 | **72 h soak completed**; upgrades/rollback proven; docs consolidated |
| Expanded Beta | **Linux validated**; multi-tester/multi-GPU stable |
| Public Testnet | **External review**; public seeds; launch checklist executed |
| Mainnet | Fair genesis verified; audits closed; testnet track record |
