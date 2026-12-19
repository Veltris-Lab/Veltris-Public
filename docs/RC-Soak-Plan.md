# RC Soak Plan — 72-hour Private Beta Certification

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The official long-duration soak that gates the private-beta RC. It exercises a
full fleet under continuous load and injected chaos for **72 hours**, recording
resource and consensus health throughout. This must be run on **dedicated
hardware** — it is not run to completion on a development machine.

Harness: the `soak` binary (`--phase58` v2 profile), which drives a real fleet
of `node` + miners + pool + faucet under continuous transactions and a
deterministic fault schedule, checking every interval that no node corrupts
state, leaks memory, loses peers, or fails to recover. It changes no consensus,
PoW, wallet, protocol, or storage-format behavior.

## Command

```powershell
# 72 hours, 5+ nodes, v2 store, full aux fleet + deterministic fault schedule.
$env:VELTRIS_DISABLE_CUDA = "1"   # unset on a CUDA host to include GPU mining
./soak.exe --phase58 --nodes 6 --miners 3 --tx-rate 8 `
           --duration-hours 72 --seed 64 --report-dir rc-soak-72h
```

`--phase58` selects the v2-only fleet, full aux fleet (pool/CPU/GPU miners),
high-churn fault schedule, and checkpoint resumability. Override `--nodes`,
`--miners`, `--tx-rate`, `--duration-hours` after `--phase58`. Resume an
interrupted run with `--resume` against the same `--report-dir`.

## Coverage (mapped to the required matrix)

| Required | Provided by |
|---|---|
| 5+ nodes | `--nodes 6` |
| CPU miner | aux CPU miners in the full fleet |
| GPU miner | aux GPU miner (run on a CUDA host; CPU fallback otherwise) |
| pool | aux pool in the full fleet |
| wallet traffic / continuous transfers | continuous tx load at `--tx-rate` |
| stress | tx-rate load + periodic bursts |
| automatic restarts | `--restart-interval-minutes` (2m in phase58 profile) |
| forced kills | fault schedule (hard-kill events) |
| Storage v2 migration / rollback | fault schedule migrate/rollback events |
| seed outages | fault schedule seed-down events |
| network partitions / healing | fault schedule partition + heal events |
| continuous mining | aux miners run for the whole duration |

## Metrics recorded (every `--check-interval-secs`)

Written to `<report-dir>/timeseries.csv`, `events.log`, `report.json`,
`final-summary.md`, and per-node logs:

- **memory** (RSS per node) and **growth** over time
- **handles / sockets** per node
- **CPU** utilization
- **disk** usage / growth
- **recovery** outcomes after each restart/kill/partition
- **chain height** convergence across nodes
- **forks / orphans / reorgs**
- **crashes** (should be zero)
- **resource leaks** (flagged if RSS/handles grow unbounded)

## Pass criteria (readiness gate)

- **Zero** crashes, zero accepted-invalid blocks, zero unrecovered nodes.
- All nodes **converge** to the same tip after each partition/heal.
- **No data loss / no divergence / no truncation** across all restarts, kills,
  and v2 migrate/rollback cycles.
- Memory and handle counts **stabilize** (bounded), not monotonic growth (see
  Known-Issues MED-2 re: bounded RPC socket churn).
- Balances and supply agree across nodes; supply never exceeds the 42M cap
  (the cap in the RC1 build this plan certifies; builds after the later 40M
  exact-emission consensus change enforce 40,000,000 VLTR).

## In-session validation of the harness (short sample)

A short representative sample of this exact harness (`--phase58`, 5 nodes,
`--duration-hours 0.06`) was run during Phase 64 to confirm the fleet spins up,
injects faults, checks invariants, and produces a report. Results are recorded
in ../Release-Candidate-Report.md (a private development record, not part of the public source). The full
**72-hour run completed and passed on dedicated hardware** in Round 2 (72.05 h; final convergence; zero crashes, recovery failures, or violations). The Release-Readiness-Checklist stage A soak requirement is complete.

## After the run

1. Archive `<report-dir>` (logs contain no wallet secrets; sanitize IPs before
   sharing — see [Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md)).
2. File any findings against [Beta-Triage-Policy.md](Beta-Triage-Policy.md).
3. The private beta may widen only with **zero open critical/high** issues.
