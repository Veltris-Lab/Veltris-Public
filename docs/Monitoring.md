# Monitoring

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How to monitor a Veltris node (seed, regular, or mining) in production. Each
signal below maps to a concrete endpoint or Prometheus metric. For the full metric
list, scrape config, and alert examples see
[Metrics-Reference.md](Metrics-Reference.md).

> All metrics are **observational and non-identifying** — no addresses, keys, or
> peer IPs. Safe to scrape and dashboard.

## Endpoints at a glance

| Endpoint | Use |
|---|---|
| `GET /health` | Liveness + identity + `height`, `chain_work`, peers, build/commit |
| `GET /ready` | `200` once the node is synced enough to serve (readiness probe) |
| `GET /metrics` | Prometheus metrics (on the RPC port) |
| `GET /bootstrap` | Seed contact results (attempted / reachable / peers learned) |
| `veltris status` / `node status --rpc <host:port>` | Human summary |

## Signals to watch

| Signal | Where | Healthy | Alert when |
|---|---|---|---|
| **Node health** | `veltris_up`, `/ready` | `up=1`, ready 200 | `up==0` for 2m |
| **Peer count** | `veltris_peers_connected` | ≥ 1 (seeds: several) | `==0` for 10m |
| **Sync status** | `veltris_chain_height` vs peers; `/ready` | height tracks the network | `increase(height[15m])==0` while peers > 0 |
| **Chain height** | `veltris_chain_height`, `/health.height` | rising with block time | stalled (see above) |
| **Disk usage** | `veltris_storage_bytes`, `veltris_blocks_dat_bytes` + host disk | steady growth, free space ample | free space low; v1 growth accelerating |
| **CPU** | host exporter (below) | headroom for validation/mining | sustained ~100% off a mining node |
| **Memory** | `veltris_process_resident_bytes` (Linux) or host exporter | flat/bounded | steady climb (possible leak) |
| **Banned peers** | `veltris_peers_banned` | low/stable | spikes (attack or misconfig) |
| **Inbound conn caps** | `veltris_p2p_inbound_rejected_total`, `_inbound_connections` vs `_max_inbound` | below the cap | rejects rising / gauge pinned at cap |
| **RPC errors** | `veltris_rpc_errors_total`, `_requests_total` | low error ratio | error rate climbs |
| **Sockets/handles** | host exporter (CLOSE_WAIT) | bounded | steady climb under miner polling |

### CPU & memory

The node exports RSS only on Linux (`veltris_process_resident_bytes`, via
`/proc`). For CPU%, memory, disk, and socket/handle counts on **any** platform,
run a host exporter alongside the node:

- **Linux:** `node_exporter`.
- **Windows:** `windows_exporter` (CPU, memory, disk, and TCP connection states).

### Orphan blocks / reorgs

There is **no dedicated orphan/reorg counter yet**. Monitor them **indirectly**:

- **`veltris_blocks_rejected_total`** rising — competing/stale block submissions
  (normal under multiple miners; a sharp spike is worth a look).
- **Height/tip disagreement across your nodes** — compare `/health` `height` and
  `chain_work` on several nodes; a healthy network converges. Persistent divergence
  signals a fork/reorg problem.
- A first-class orphan/reorg metric is a future enhancement ([ROADMAP.md](../ROADMAP.md)).

## Recommended monitoring stack

**Prometheus + Grafana + Alertmanager**, plus a host exporter per node:

```
node /metrics  ┐
host exporter  ├─> Prometheus ─> Grafana (dashboards)
               ┘              └─> Alertmanager (paging)
```

1. **Prometheus** scrapes each node's `/metrics` and each host exporter. Minimal
   scrape config: [Metrics-Reference.md](Metrics-Reference.md#example-prometheus-scrape-config).
2. **Grafana** dashboards: height + peers per node, chain-work agreement across the
   fleet, storage bytes + host disk free, CPU/mem, RPC request/error rates, inbound
   connection gauges vs cap.
3. **Alertmanager** on the example alerts (node down, no peers, chain stalled) plus
   your own (low disk, memory climb, rising rejects/bans).

For a lightweight, dependency-free option, the repo ships
[`deploy/beta-monitor.ps1`](../deploy/beta-monitor.ps1) which polls `/health`
across a fleet and prints a status table — useful before a full Prometheus stack
is in place.

## Health-probe / uptime checks

Point an external uptime monitor at each seed's `/ready` (through a proxy that
exposes only that path — never the raw RPC). Treat a non-200 `/ready` or a stalled
`veltris_chain_height` as the two primary "is the network alive" signals.

See also: [Operations-Checklist.md](Operations-Checklist.md) for cadence and
[Testnet-Operations.md](Testnet-Operations.md) for incident response.
