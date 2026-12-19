# Veltris Public Testnet — Operator Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How to run a Veltris (VLTR) testnet node that outside operators and miners can
connect to. Veltris is a proof-of-work coin (VeltrisHash v1); 1 VLTR =
100,000,000 Stardust; max supply 40,000,000 VLTR; no premine.

> **This is a testnet. Do not run mainnet.** Testnet coins have no value.

## 1. Get the binaries

Download the release package for your platform and verify checksums:

```bash
sha256sum -c SHA256SUMS.txt        # Linux/macOS
```
```powershell
Get-FileHash node.exe -Algorithm SHA256   # Windows — compare to SHA256SUMS.txt
```

Binaries: `node`, `wallet_gen`, `miner`, `gpu-miner`, `pool`, `faucet`,
plus tooling (`net-sim`, `attack-sim`, `soak`, `bench`, …).

## 2. Create a wallet

```bash
wallet_gen --out wallet.json
```
Back up `wallet.json` — it holds your private key. Never share it.

## 3. Start a node

```bash
node --network testnet \
     --data ./data \
     --wallet ./wallet.json \
     --port 9700 --rpc-port 9800 --explorer-port 9801 \
     --seeds seed1.testnet.example:9700,seed2.testnet.example:9700 \
     --log-level info --log-file ./node.log
```

- Seeds are contacted with retry/backoff+jitter and de-duplicated against
  `peers.json`. **A seed failure never blocks startup.** Check contact results
  at `GET /bootstrap`.
- Config file alternative: `node --config veltris.toml` (see
  `veltris.example.toml`, `seed-1.example.toml`).
- IPv4 and bracketed IPv6 seed addresses are both accepted
  (`[2001:db8::1]:9700`), as are DNS seed names.

## 4. Verify it is healthy

```bash
node status --rpc 127.0.0.1:9800     # one-shot operator summary
curl -s http://127.0.0.1:9800/health
curl -s http://127.0.0.1:9800/ready  # 200 == ready
```

## 5. Mine (optional)

Enable in-node mining with `--mine-interval <secs>`, or attach an external
miner — see [Public-Mining-Guide.md](Public-Mining-Guide.md).

## 6. Observe

- **Metrics:** `GET /metrics` (Prometheus). See
  [Metrics-Reference.md](Metrics-Reference.md).
- **Explorer:** `http://127.0.0.1:9801`.
- **Status command:** `node status --rpc 127.0.0.1:9800`.

## 7. Storage

- **Storage v2 (`blocks.dat`) is the default** append-only, crash-safe store.
- Storage v1 (`chain.json`) remains explicitly selectable with `--storage-format v1` for legacy compatibility, migration, and rollback. Existing v1 directories are not silently converted and
  must be migrated before using v2. To convert an existing v1 directory:
  `node migrate-storage --data ./data` (validate-before-commit; keeps
  `chain.json.bak`; `--dry-run` and `--rollback` available). See
  [Storage-Migration-Plan.md](Storage-Migration-Plan.md).

## 8. Run a seed node

A seed is a normal node with a stable address that others list in `--seeds`.
Use `seed-*.example.toml` as a starting config, run it with a public P2P port,
and publish its `host:port` (and/or a DNS name resolving to it).

**DNS seeds.** Point a hostname (e.g. `seed.testnet.veltris.example`) at one or
more node IPs (A/AAAA records). Operators then use the name in `--seeds`; the
node resolves it at startup. This lets you rotate the underlying hosts without
operators changing config.

## 9. Logs

Use `--log-file` to write logs to disk and `--log-level`
(`error|warn|info|debug`) to control verbosity. For long-running public nodes,
rotate the log file with your platform's tooling (`logrotate` on Linux, or a
scheduled task on Windows) — see [Node-Troubleshooting.md](Node-Troubleshooting.md).

## Security checklist

- Bind RPC/explorer to `127.0.0.1` (default). Only expose read-only endpoints
  publicly, behind a TLS reverse proxy.
- **Never** expose `POST /wallet/send` — it spends your wallet.
- Keep `wallet.json` offline/backed up.
- One node per data directory (enforced by a single-writer lock under v2).
