# Beta Telemetry & Privacy

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The private beta collects **only aggregate, non-sensitive operational data** to
gauge network health. This document defines exactly what is collected, what is
never collected, and how reports are sanitized.

---

## Collected (aggregate only)

| Metric | Source |
|---|---|
| node count | reachable nodes in the coordinator monitor |
| version count / distribution | `/health` → `build_version` + `git_commit` |
| peer count | `/health` → `peer_count` (summed) |
| blocks / height / chain work | `/health` → `height`, `chain_work` |
| transactions / mempool size | `/health` → `mempool_count` |
| estimated hashrate | `/hashrate` → `estimated_hashrate_hps` |
| orphan / reorg rate | node logs / best-effort (see limitations) |
| crashes | tester-reported + service restart counts |
| sync failures | tester-reported + `/ready` transitions |
| storage-format distribution | `/health` → `storage_format_version` |
| GPU / CPU model | **only when a tester volunteers it** |

All of this is produced by `deploy/beta-coordinator.ps1`, which reads only the
public `/health` and `/hashrate` JSON.

## Never collected

- private keys or wallet seed material
- wallet files
- **IP addresses in public/shared reports** (the coordinator labels nodes by
  index; scrub IPs from any shared logs)
- personally identifying information
- exact wallet balances linked to a person's identity

## Sanitizing shared logs

Before any log leaves a tester's machine, remove IPs, user-containing paths, and
never include a wallet file or key. Quick filter:

```powershell
(Get-Content beta-node.log) `
  -replace '(\d{1,3}\.){3}\d{1,3}','<ip>' `
  -replace 'C:\\Users\\[^\\]+','C:\Users\<user>' |
  Set-Content beta-node.sanitized.log
```

## In the final report

Aggregate numbers only. Do not publish personal information or wallet addresses
without the participant's explicit consent. Invitation labels (`beta-tester-NN`)
may be used for coordination but should not be tied to real identities in any
shared document.

## Limitations (honest)

- **Orphan/reorg rate** and **active-miner counts** are not directly exposed by
  the node RPC; the coordinator infers them best-effort (height progression,
  reported hashrate). Treat them as estimates.
- Telemetry is **opt-in and localhost-bound**: seeds expose RPC only on
  `127.0.0.1`, so aggregation requires the operator's own tunnels — there is no
  automatic phone-home.
