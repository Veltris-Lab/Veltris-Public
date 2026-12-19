# Beta Metrics

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Operational metrics an independent tester collects while running
[E2E-Validation.md](E2E-Validation.md). These quantify whether the beta build is
usable and stable on real hardware, and feed the
[Private-Beta-Readiness.md](Private-Beta-Readiness.md) review. Each metric lists
**how to read it** so no special tooling is required.

> All sources are non-identifying. Do **not** report addresses, keys, seeds, or
> IPs — only the timings and aggregate numbers below.

Beta RPC port is **8945** in the examples (`--home` maps to your data folder).

---

## Timings — record each once

| Metric | How to measure | Notes |
|---|---|---|
| **Installation time** | wall-clock: download → verified → extracted → `doctor` clean | includes checksum verification |
| **Sync time** | from first `veltris start` to **`synced ✓`** on the status screen | depends on chain height + bandwidth |
| **First peer time** | from start until **Peers ≥ 1** (status screen or `curl /health`) | seeds retried with backoff |
| **First block time** | from `--mine cpu` until the wallet balance first increases | luck/difficulty dependent |
| **Transaction confirmation time** | from a `/wallet/send` accept until it leaves the mempool (confirmed) | ~one block interval when mining |
| **Restart time** | from Ctrl+C (clean stop) to **`synced ✓`** again | should resume from the last block, not resync from zero |

Record each as a single number (seconds/minutes). If a step never completes, note
that instead — it is a finding.

## Resource usage — sample a few times

| Metric | How to read | Healthy signal |
|---|---|---|
| **CPU** | Task Manager / `windows_exporter`; a mining node uses more | steady; not pinned when idle |
| **RAM** | Task Manager working set for `node.exe`/`veltris.exe` | flat/bounded over time (no steady climb) |
| **Disk growth** | size of the home folder (`beta-data\`) over the session; `curl /metrics` → `veltris_storage_bytes` | grows with the chain, no runaway |
| **Peer count** | status screen **Peers**, or `curl /health` → peers | ≥ 1, stable |

Take a reading at start, after sync, and after ~30–60 min of running (and mining,
if you mine).

## Network stability — observe over the session

- **Sync held?** Did the node stay at the network tip, or did height stall/diverge?
  Compare `curl http://127.0.0.1:8945/health` `height`/`chain_work` against a peer
  or the beta explorer.
- **Peers held?** Did the peer count stay ≥ 1, or drop to 0 and recover?
- **Crashes/restarts?** Any unexpected exits? (If a crash, copy the data dir + logs
  **before** restarting and file a High bug.)
- **Handle/socket growth?** On a long mining session, watch that `node.exe`'s
  handle/socket count is bounded (see [Monitoring.md](Monitoring.md) and
  [Node-Troubleshooting.md](Node-Troubleshooting.md)).

## Reporting template

```
Build:            v0.1.37-beta-rc3 (git_commit ____)
OS / CPU / RAM:   ____
Installation:     ____ min
Sync:             ____ (height ____)
First peer:       ____
First block:      ____
Tx confirmation:  ____
Restart:          ____
CPU (idle/mining):____ / ____
RAM (start/end):  ____ / ____
Disk growth:      ____ over ____ min
Peer count:       min ____ / typical ____
Stability:        crashes ____, height stalls ____, peer drops ____
Notes:            ____
```

Compare your timings/rates against the expected ranges in
[Benchmarks.md](Benchmarks.md); large deviations are a **Performance** finding
([BUG-TRIAGE.md](BUG-TRIAGE.md)). Return this alongside
[Tester-Feedback.md](Tester-Feedback.md).
