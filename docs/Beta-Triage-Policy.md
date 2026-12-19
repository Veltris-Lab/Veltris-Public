# Beta Triage Policy

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How beta reports are categorized and prioritized. Use with the beta issue
templates (see `.github/ISSUE_TEMPLATE/beta_report.yml`) while the repository is
private.

## Categories

Every beta report is tagged with one category (label `beta` plus one of):

| Category | Covers |
|---|---|
| `beta-crash` | node/miner/pool process crash, panic, hang |
| `sync-failure` | node can't reach tip, stuck height, stalled bootstrap |
| `mining-failure` | miner/pool rejects work, no shares/blocks, template errors |
| `gpu-mismatch` | GPU backend != CPU result, CUDA build/run issues, fallback surprises |
| `wallet-problem` | wallet creation, balance, transfer, address issues |
| `pool-problem` | pool shares, stats, payout accounting, connectivity |
| `storage-recovery` | v1/v2 corruption, migration/rollback, index/metadata rebuild |
| `performance` | throughput, latency, memory/handle growth, hashrate regressions |
| `documentation` | wrong/missing/unclear docs |

## Severity levels

| Severity | Definition | Response target |
|---|---|---|
| **critical** | consensus divergence, data loss, accepted-invalid block, fund-loss-equivalent, or a crash that halts the network | investigate immediately; block the beta from widening until understood |
| **high** | reproducible crash on one node, failed storage recovery, GPU≠CPU hash, sync stuck for a class of nodes | fix before the next version bump |
| **medium** | intermittent failure with a workaround, notable performance regression | schedule within the beta |
| **low** | minor UX/log issue, cosmetic, rare non-blocking glitch | batch; fix opportunistically |
| **informational** | question, observation, doc nit, enhancement idea | acknowledge; convert to a task if actionable |

## Handling rules

- **Security-relevant** reports (consensus, key handling, isolation) are treated
  as at least **high**, and anything touching cross-network isolation or the
  fair-launch guarantees is **critical**.
- A **critical** finding pauses onboarding new testers until root-caused.
- Every **critical/high** fix must land with a regression test and re-run the
  validation battery (see [Testing.md](Testing.md)) before a new beta build.
- Reports must be **sanitized** (no keys, wallet files, IPs, or PII) per
  [Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md).

## Go / No-Go influence

The beta exits toward a public track only when there are **zero open critical**
findings, **no open high** findings in consensus/storage/isolation, and the
exercise plan ([Beta-Exercise-Plan.md](Beta-Exercise-Plan.md)) is complete.
