# Veltris Metrics Reference

The node exposes Prometheus metrics at **`GET /metrics`** on the RPC port
(`text/plain; version=0.0.4`). Metrics are purely observational — no consensus,
PoW, or wallet input — and **contain no wallet addresses, keys, or identifying
data**.

```bash
curl -s http://127.0.0.1:9800/metrics
```
```powershell
Invoke-RestMethod http://127.0.0.1:9800/metrics
```

## Exposed metrics

| Metric | Type | Meaning |
|---|---|---|
| `veltris_up` | gauge | 1 while the node is serving |
| `veltris_ready` | gauge | 1 once startup completed |
| `veltris_uptime_seconds` | gauge | seconds since server start |
| `veltris_chain_height` | gauge | active chain height |
| `veltris_chain_work` | gauge | cumulative PoW (loses precision past 2⁵³) |
| `veltris_peers_connected` | gauge | known peers |
| `veltris_peers_banned` | gauge | banned peers |
| `veltris_mempool_transactions` | gauge | pending transactions |
| `veltris_storage_bytes` | gauge | authoritative store size (chain.json v1 / blocks.dat v2) |
| `veltris_blocks_dat_bytes` | gauge | blocks.dat size (0 under storage v1) |
| `veltris_rpc_requests_total` | counter | RPC requests served |
| `veltris_rpc_errors_total` | counter | RPC responses with status ≥ 400 |
| `veltris_rpc_latency_microseconds_avg` | gauge | mean RPC handler latency |
| `veltris_transactions_accepted_total` | counter | transactions admitted via RPC |
| `veltris_transactions_rejected_total` | counter | transactions rejected via RPC |
| `veltris_blocks_accepted_total` | counter | externally submitted blocks accepted |
| `veltris_blocks_rejected_total` | counter | externally submitted blocks rejected |
| `veltris_network_bytes_in_total` | counter | bytes read from peers (P2P) |
| `veltris_network_bytes_out_total` | counter | bytes written to peers (P2P) |
| `veltris_p2p_inbound_connections` | gauge | current inbound P2P connections |
| `veltris_p2p_inbound_connections_peak` | gauge | peak simultaneous inbound P2P connections |
| `veltris_p2p_inbound_rejected_total` | counter | inbound connections rejected for hitting a cap |
| `veltris_p2p_outbound_connections` | gauge | current in-flight outbound P2P dials |
| `veltris_p2p_inbound_distinct_ips` | gauge | distinct remote IPs holding an inbound connection |
| `veltris_p2p_inbound_max_per_ip` | gauge | largest inbound connection count held by one IP |
| `veltris_p2p_max_inbound` | gauge | configured total inbound connection cap |
| `veltris_p2p_max_inbound_per_ip` | gauge | configured per-IP inbound connection cap |
| `veltris_process_resident_bytes` | gauge | process RSS (Linux only; omitted on Windows) |

## Notes

- **`veltris_process_resident_bytes`** is emitted only where the platform makes
  RSS cheaply available (Linux, via `/proc/self/statm`). On Windows it is omitted;
  scrape RSS with a host exporter (windows_exporter) instead.
- **`veltris_chain_work`** is a float; beyond 2⁵³ it loses integer precision. For
  exact cumulative work, read the decimal string from `GET /health.chain_work`.
- Counters reset when the process restarts (standard Prometheus counter
  semantics — use `rate()`/`increase()`).
- **`veltris_p2p_*`** connection metrics are emitted only when a P2P listener is
  running (`--port`/`p2p_port` set). They are aggregates only and never expose a
  peer address. A rising `veltris_p2p_inbound_rejected_total` or an inbound gauge
  pinned at `veltris_p2p_max_inbound` indicates the connection cap is being hit —
  raise `max_inbound_connections` (and per-IP) or place a rate-limiter in front.

## Example Prometheus scrape config

```yaml
scrape_configs:
  - job_name: veltris-node
    metrics_path: /metrics
    static_configs:
      - targets: ['127.0.0.1:9800']
```

## Example alerts

```yaml
groups:
  - name: veltris
    rules:
      - alert: VeltrisNodeDown
        expr: up{job="veltris-node"} == 0
        for: 2m
      - alert: VeltrisNoPeers
        expr: veltris_peers_connected == 0
        for: 10m
      - alert: VeltrisChainStalled
        expr: increase(veltris_chain_height[15m]) == 0
        for: 15m
```
