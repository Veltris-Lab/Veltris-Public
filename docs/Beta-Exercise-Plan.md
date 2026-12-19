# Beta Exercise Plan

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

A structured schedule for the private beta. Recommended window: **3–14 days**,
**5–20 testers**, multiple GPU/CPU types, and **at least one independent pool
operator**. Track each item against [Beta-Triage-Policy.md](Beta-Triage-Policy.md)
and record outcomes in the final report (template in
[Private-Beta.md](Private-Beta.md) §9).

Legend: mark each PASS / FAIL / N-A with notes (hardware, version, logs).

## Phase A — Onboarding (Day 1)

| # | Exercise | How | Expected |
|---|---|---|---|
| A1 | Node install | verify checksums, extract | all checksums match |
| A2 | Wallet creation | `wallet_gen --out beta-wallet.json` | unique address; key held locally |
| A3 | Identity check | `node status` / `/health` | `network=beta`, `chain_id=veltris-beta`, genesis matches invite |
| A4 | Seed connect | configure seeds, start node | peers > 0; node reaches tip |

## Phase B — Mining (Days 1–3)

| # | Exercise | How | Expected |
|---|---|---|---|
| B1 | Solo CPU mining | `miner --rpc … --threads N` | blocks accepted; height rises |
| B2 | NVIDIA GPU mining | `gpu-miner --rpc …` | CUDA backend mines; report GPU model |
| B3 | AMD / no-CUDA fallback | `gpu-miner` on non-NVIDIA | reports CPU fallback; **record GPU model** |
| B4 | Independent pool | operator runs `pool --rpc … --port …`; miners point at it | shares accepted; pool stats update |

## Phase C — Transactions (Days 2–4)

| # | Exercise | How | Expected |
|---|---|---|---|
| C1 | Wallet-to-wallet transfer | `tx <addr> <amt> <fee>` between two independently generated wallets | balances update after a block |
| C2 | Transaction relay | submit on node A, observe on node B | tx propagates to B's mempool |
| C3 | Mempool synchronization | multiple pending txs across nodes | mempools converge before mining |

## Phase D — Resilience (Days 3–7)

| # | Exercise | How | Expected |
|---|---|---|---|
| D1 | Seed outage | stop one seed | network keeps producing; new nodes still bootstrap |
| D2 | Node restart | clean stop + restart | resumes from disk at last tip |
| D3 | Forced node kill | hard-kill the process mid-operation | restarts; index/metadata rebuild if needed |
| D4 | Network partition & heal | split miners, then reconnect | heavier chain wins; balances reconcile |
| D5 | Competing miners | many CPU/GPU miners at once | difficulty retargets; network stays live |

## Phase E — Storage (Days 4–8)

| # | Exercise | How | Expected |
|---|---|---|---|
| E1 | Storage v2 opt-in | restart with `--storage-format v2` | node runs on append-only store |
| E2 | v2 migration | `node migrate-storage --data … ` (dry-run then apply) | migrates without data loss |
| E3 | v2 rollback | `migrate-storage --rollback` | returns to v1 cleanly |
| E4 | Index/metadata recovery | delete `index.json` / `blocks.idx` / `metadata.json` on a stopped node | rebuilt from block data on restart |

See [Storage-v2.md](Storage-v2.md) and [Storage-Migration.md](Storage-Migration.md).

## Phase F — Lifecycle (Days 7–14)

| # | Exercise | How | Expected |
|---|---|---|---|
| F1 | Version upgrade | swap to a new beta build, verify checksums, restart | version distribution rolls forward |
| F2 | Full beta reset | coordinator runs `deploy/beta-reset.ps1` | data archived; cross-network rejection verified; no mainnet genesis |

## Cross-cutting checks (throughout)

- **Cross-network rejection:** beta data never loads as devnet/testnet/mainnet
  (`cargo test --test cross_network`).
- **Telemetry stays aggregate & non-sensitive**
  ([Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md)).
- **No privileged key / no premine / no beta-balance import**
  ([Fair-Launch-Policy.md](Fair-Launch-Policy.md)).
