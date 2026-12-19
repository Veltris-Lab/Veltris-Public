# Veltris Public API Reference

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

This reference covers every HTTP surface a node operator, miner, wallet, or
exchange integrates against: **Node RPC**, **Mining API**, **Pool API**,
**Explorer**, **Faucet**, and **Metrics**.

> **Binding & authentication.** All node servers bind `127.0.0.1` by default and
> have **no authentication** — they assume a trusted local machine. To expose an
> endpoint publicly, put it behind a reverse proxy (nginx/Caddy) that adds TLS,
> auth, and rate limiting. Never expose `/wallet/send` publicly: it spends the
> node's own wallet.

All responses are JSON (`Content-Type: application/json`) except `GET /metrics`
(Prometheus text). Errors are `{"error":"..."}` with an HTTP status. Request
bodies are capped at 16 MiB.

Default ports (devnet examples): RPC `9800`, explorer `9801`, P2P `9700`,
faucet `8790`, pool `8600`.

---

## Node RPC

### `GET /health`
Node liveness + coin identity + chain summary.
```bash
curl -s http://127.0.0.1:9800/health
```
```powershell
Invoke-RestMethod http://127.0.0.1:9800/health
```
Returns `name`, `ticker`, `build_version`, `git_commit`, `storage_format_version`,
`network`, `chain_id`, `network_magic`, `genesis_hash`, `protocol_version`,
`pow_algorithm`, `height`, `chain_work`, `mempool_count`, `peer_count`,
`banned_peer_count`, `uptime_secs`, `ready`.

### `GET /ready`
Kubernetes-style readiness. `200` once startup completed, else `503`.

### `GET /tip`
`{ height, hash, difficulty, timestamp, tx_count }`.

### `GET /network`
Explorer/dashboard overview: `height`, `tip_hash`, `difficulty`,
`next_difficulty`, `estimated_hashrate_hps`, `chain_work`, `issued_stardust`,
`max_supply_stardust`, `mempool_count`, `peer_count`, `uptime_secs`, `ready`.

### `GET /bootstrap`
Seed bootstrap diagnostics: `seeds_configured`, `seeds_attempted`,
`seeds_reachable`, `peers_learned`, `last_successful_contact_unix`, `last_error`.

### `GET /blocks/recent?limit=N`
Newest-first block summaries (`limit` 1–100, default 20): each
`{ height, hash, timestamp, difficulty, tx_count }`.

### `GET /block/<height>`
Full block JSON, or `404`.

### `GET /tx/<txid>`
Confirmed tx (with height) or pending tx, or `404`.

### `GET /tx_proof/<txid>`
Merkle (SPV) proof that a tx is confirmed, or `404`.

### `GET /balance/<address>`
`{ address, confirmed_stardust, pending_stardust, projected_stardust, nonce,
next_nonce, spendable_stardust }`. 1 VLTR = 100,000,000 Stardust.

### `GET /address/<address>/history`
`{ confirmed_stardust, first_seen_height, last_activity_height, tx_count, history[] }`.

### `GET /supply`
Issued vs max supply (Stardust).

### `GET /stats`
Aggregate chain statistics (supply, height, etc.).

### `GET /history/difficulty?window=N` · `GET /history/supply?window=N`
Per-block series over the last `window` blocks (1–2000, default 100).

### `GET /mempool` · `GET /mempool/count` · `GET /mempool/stats`
Pending transactions, count, and `{ count, total_fees_stardust, total_bytes }`.

### `GET /peers`
Known peers with misbehavior score + ban status.

### `POST /tx`
Submit a signed transaction JSON. `{ accepted, txid, announced_to }` or `400`.
```bash
curl -s -X POST http://127.0.0.1:9800/tx -d '<signed-tx-json>'
```

### `POST /wallet/send` *(local only — spends the node wallet)*
```bash
curl -s -X POST http://127.0.0.1:9800/wallet/send \
  -H 'Content-Type: application/json' \
  -d '{"to":"<address>","amount_vltr":"1.5","fee_vltr":"0.0001","relay":true}'
```

---

## Mining API

### `GET /mining/template`
An unmined block candidate: `height`, `prev_hash`, `difficulty`, `target`,
`pow_algorithm`, `coinbase_reward`, `fees`, `txs`, `merkle_root`, `miner_address`.

### `POST /mining/submit`
Submit a mined block JSON. `{ accepted, block_hash, connected, announced_to }`
or `400` with a reason (stale prev, bad PoW, invalid coinbase, …).

External CPU miner:
```bash
miner --rpc 127.0.0.1:9800 --threads 4 --poll-interval 1
```
GPU miner:
```bash
gpu-miner --rpc 127.0.0.1:9800
```

---

## Pool API

Run: `pool --rpc <node host:port> --port <pool port> --share-difficulty <n>`.

- `GET /pool/template` — a share-difficulty template for pool miners.
- `POST /pool/submit_share` — submit a share; network-valid shares are forwarded
  to the node.
- `GET /pool/stats` — pool statistics (shares, miners).

---

## Explorer

HTML explorer on the explorer port. Machine-readable data is available from the
Node RPC endpoints above (`/network`, `/blocks/recent`, `/history/*`,
`/mempool/stats`, `/hashrate`). Unified search accepts a block height, block
hash, txid, or address.

---

## Faucet API

Run: `faucet serve --listen <host:port> --miner-rpc <node rpc> [...]`.

### `GET /health`
`{ status, name, ticker, budget_remaining_vltr }`.

### `POST /request` (or `GET /request?address=<hex>`)
```bash
curl -s -X POST http://127.0.0.1:8790/request -d '{"address":"<hex>"}'
```
`{ ok:true, txid, address, amount_vltr }` on success. On refusal:
`{ ok:false, error }` with status **400** (bad address / amount),
**429** (address or IP cooldown, or daily budget exhausted), or **502** (the
funding node rejected the payment).

### `GET /status` *(admin)*
Aggregate counters only (no addresses/IPs): `served_total`, `rejected_total`,
`spent_today_stardust`, `daily_budget_stardust`, `budget_remaining_stardust`,
`unique_addresses_tracked`, `unique_ips_tracked`, `address_cooldown_secs`,
`ip_cooldown_secs`, `max_payout_stardust`, `captcha_enabled`.

Rate limits: one payout per address per `--address-cooldown`, one per IP per
`--ip-cooldown`, capped by `--daily-budget`. CAPTCHA is pluggable and **disabled
by default**.

---

## Metrics

### `GET /metrics`
Prometheus text exposition format. See [Metrics-Reference.md](Metrics-Reference.md).

---

## Status codes

| Code | Meaning |
|---|---|
| 200 | Success |
| 400 | Bad request (malformed JSON, invalid address/amount, invalid block/tx) |
| 404 | Not found (unknown block/tx/endpoint) |
| 405 | Method not allowed |
| 429 | Rate limited (faucet cooldown / budget) |
| 502 | Upstream funding node rejected the payment (faucet) |
| 503 | Not ready (node startup incomplete) |
