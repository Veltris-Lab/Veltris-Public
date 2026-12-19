# First-Week Private Beta Plan (7 days)

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

A day-by-day schedule for the first week of the invitation-only beta. Each day
lists activities and **acceptance criteria** (what "done + healthy" looks like).
Testers report results by invitation label through the private channel; the
coordinator tracks against [First-Private-Beta-Checklist.md](First-Private-Beta-Checklist.md)
and triages by [Beta-Triage-Policy.md](Beta-Triage-Policy.md).

Prerequisite: each tester has acknowledged the terms
([Private-Beta-Acknowledgment.md](Private-Beta-Acknowledgment.md)) and received
the package + seed addresses out of band.

---

## Day 1 — Install & connect

Activities: verify checksums, install, create a wallet, connect a node.
Guides: [Private-Beta-Tester-Guide.md](Private-Beta-Tester-Guide.md) §1–4.

**Acceptance criteria**
- [ ] All binary checksums match `SHA256SUMS.txt`.
- [ ] `manifest.json` shows `private_beta: true`, `networks.beta.chain_id = veltris-beta`.
- [ ] `wallet_gen` created a local wallet; the tester holds the key.
- [ ] `node status` shows `network "beta"`, the expected genesis hash, `ready: true`.
- [ ] Peers > 0 (connected to a seed).

## Day 2 — Solo mining (CPU + GPU)

Activities: solo CPU mining; solo GPU mining (NVIDIA/CUDA); non-CUDA testers
report the CPU fallback + GPU model.

**Acceptance criteria**
- [ ] CPU miner accepts work; node height rises.
- [ ] GPU miner mines on CUDA hosts (or cleanly reports CPU fallback on non-CUDA).
- [ ] GPU validation form submitted ([GPU-Validation-Form.md](GPU-Validation-Form.md)) — model/driver/CUDA/verify/rate.
- [ ] No crashes; hashrate visible via `node status` / `/hashrate`.

## Day 3 — Transfers & mempool

Activities: wallet-to-wallet transfers between independently generated wallets;
observe relay and mempool sync across nodes.

**Acceptance criteria**
- [ ] A transfer confirms; recipient balance updates after a block.
- [ ] A tx submitted on one node appears in another node's mempool before mining.
- [ ] No stuck/duplicate transactions; balances reconcile.

## Day 4 — Independent pool

Activities: at least one tester runs a `pool`; others mine against it.

**Acceptance criteria**
- [ ] Pool `/pool/stats` and `/pool/template` respond; share difficulty < network.
- [ ] Miners' shares are accepted; a network-valid share forwards a block.
- [ ] Pool operator confirms no crash over the session.

## Day 5 — Seed outage & restart

Activities: coordinator takes a seed offline; testers restart their nodes;
optional forced kill.

**Acceptance criteria**
- [ ] With one seed down, existing nodes keep peering and the chain advances.
- [ ] A restarted node resumes from disk at its last tip (index rebuilt if needed).
- [ ] A hard-killed node restarts cleanly (crash-safe); no corruption.
- [ ] Network re-converges to a single tip (no split).

## Day 6 — Storage v2 (opt-in, migration, rollback, recovery)

Activities: opt into v2 (`--storage-format v2`); migrate v1→v2; rollback;
delete `index.json`/`metadata.json` and confirm rebuild.
Guides: [Storage-v2.md](Storage-v2.md), [Storage-Migration.md](Storage-Migration.md).

**Acceptance criteria**
- [ ] `migrate-storage` (dry-run then apply) migrates with no data loss; v2 runs.
- [ ] `migrate-storage --rollback` restores v1; node resumes at same height.
- [ ] Deleting `index.json` (v1/v2) or `metadata.json` (v2) → rebuilt on restart.
- [ ] Height/balances/supply identical before vs. after each operation.

## Day 7 — Reset rehearsal & final reports

Activities: coordinator rehearses a network reset (`deploy/beta-reset.ps1` in a
scratch environment); testers submit final reports.

**Acceptance criteria**
- [ ] Reset tooling archives data, keeps logs without secrets, and
      `cargo test --test cross_network` passes (isolation verified).
- [ ] No mainnet genesis generated (confirmed).
- [ ] Each tester submits a sanitized final report (issues, hardware, findings).
- [ ] Coordinator compiles the beta report; **zero open critical/high** to widen.

---

### Go / No-Go after week 1

Proceed toward the public track only if the exercise plan
([Beta-Exercise-Plan.md](Beta-Exercise-Plan.md)) is complete, there are **zero
open critical** and no open high consensus/storage/isolation issues, and the
72-hour RC soak has passed ([RC-Soak-Plan.md](RC-Soak-Plan.md)).
