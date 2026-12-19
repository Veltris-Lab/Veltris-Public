# Veltris Node Troubleshooting

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Common issues running a Veltris node, and how to diagnose them.

## First: get a status summary

```bash
node status --rpc 127.0.0.1:9800
curl -s http://127.0.0.1:9800/health
curl -s http://127.0.0.1:9800/bootstrap    # seed contact results
curl -s http://127.0.0.1:9800/metrics      # Prometheus metrics
```

## Node won't start

| Symptom | Cause | Fix |
|---|---|---|
| `data directory is locked` / `another node is using <dir>` | A second node on the same data dir (single-writer lock, storage v2) | Stop the other node; one node per data directory |
| `this data directory uses storage v2; start with --storage-format v2` | A v2 store was opened while explicitly forcing v1 mode | Remove the v1 override or use `--storage-format v2`; use `migrate-storage --rollback` only when intentionally returning to v1 |
| `this data directory uses storage v1; run migrate-storage` | A legacy v1 store was opened while v2 is selected/default | Run `node migrate-storage --data <dir>`, or explicitly use `--storage-format v1` for legacy compatibility |
| `failed to listen on port` | Port in use | Choose a free `--port` / `--rpc-port` / `--explorer-port` |
| `metadata.json is present but blocks.dat holds no data` | Damaged v2 store | Restore `blocks.dat`, or `migrate-storage --rollback` to the preserved `chain.json.bak` |

## No peers / not syncing

- Check `GET /bootstrap`: `seeds_attempted` vs `seeds_reachable`. If seeds are
  unreachable, verify the addresses and that the seed's P2P port is open.
- Seeds are retried with backoff+jitter but **never block startup** — a node can
  come up peerless and connect later.
- Confirm you passed `--seeds` (or `--boot`) and that your firewall allows the
  P2P port outbound (and inbound if you want others to connect to you).
- IPv6 seeds must be bracketed: `[2001:db8::1]:9700`.

## Recovery messages (storage)

- `torn tail` / trailing garbage after the last record → **recovered
  automatically** (the partial tail is trimmed).
- `interior corruption at offset N` → the store is damaged in the middle and the
  node **fails clearly** rather than serving a lie. Restore from backup or
  re-sync a fresh data directory.
- A deleted/corrupt `metadata.json` or `blocks.idx` is **rebuilt from
  `blocks.dat`** on the next start (v2); a deleted `index.json` is rebuilt (v1).

## Storage & disk usage

- `veltris_storage_bytes` / `veltris_blocks_dat_bytes` in `/metrics`, or the
  `storage_bytes` on the node.
- v1 rewrites `chain.json` per block (grows O(n)); v2 appends to `blocks.dat`.

## High handle/socket count under heavy mining

- Sustained aggressive RPC polling (many external miners) can raise the node's
  socket count (CLOSE_WAIT churn). Mitigations are built in: the GPU miner throttles
  its template polling and the RPC server uses a worker pool. If you still see
  growth, reduce miner poll frequency or place a reverse proxy with keep-alive in
  front of the RPC port.

## Logs

- `--log-level error|warn|info|debug`, `--log-file <path>`.
- **Rotation:** Veltris writes a single log file; rotate it with your platform's
  tooling. Linux `logrotate` example:
  ```
  /var/log/veltris/node.log {
      daily
      rotate 7
      compress
      missingok
      copytruncate
  }
  ```
  On Windows, use a scheduled task to rename/trim the file, or run under a
  service manager (NSSM) that caps log size.

## Getting help / reporting a bug

Include: OS + version, node `build_version` and `git_commit` (from `/health`),
`--network`, storage format, the exact command line, and the relevant log lines
(never include `wallet.json` or private keys). See the bug-report template in the
release package.
