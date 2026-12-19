# Testnet Operations Manual

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How to operate Veltris nodes on the **public testnet** — configuration, node
roles, day-to-day operations, upgrades, failures, and incident response. This is
the operator's working manual; for the pre-launch gate see
[Public-Testnet-Checklist.md](Public-Testnet-Checklist.md), and for symptom-first
help see [Troubleshooting.md](Troubleshooting.md).

> **Testnet only.** Testnet VLTR has **no value**. Mainnet is **not launchable**
> by this build. Never reuse a testnet wallet or key anywhere of value.

---

## 1. Testnet configuration

| Setting | Value |
|---|---|
| Network name | `testnet` (`--network testnet`) |
| Chain id | `veltris-testnet` |
| Network magic | `0x564C5454` |
| PoW algorithm | **SHA-256** (testnet); VeltrisHash is live on devnet/beta |
| Genesis hash | `0007b6aa3ef570a50f6058ebb987d8e2faa487192e5e5f37f171723980f043ce` |
| Default ports | P2P **9433** · RPC **8745** · Explorer **8750** |
| Target block time | 150 s · genesis difficulty 3 · difficulty window 100 |

Start from the tracked template [`testnet.example.toml`](../testnet.example.toml):
copy it to `testnet.toml`, set your seeds/ports, and run `node --config
testnet.toml`. CLI flags override config values; unknown keys are rejected, and a
private key can never live in the config (the wallet is referenced by path only).

**Recommended settings** (already the defaults in the template):

- `data_dir` / `wallet_path` dedicated to testnet (a data dir is locked to one
  network's genesis — never point a testnet node at a devnet dir).
- `log_level = "info"`, and set `log_file` on long-running nodes.
- Mempool anti-spam left at defaults (`max_mempool_txs`, `max_mempool_per_address`,
  `min_relay_fee`); ban policy at defaults (`ban_threshold`, `ban_duration_seconds`).
- Inbound connection caps at defaults (128 total / 8 per IP); raise on a seed with
  many expected peers via `--max-inbound`.

Full parameter reference: [Networks.md](Networks.md).

---

## 2. Node roles

An independent developer can run any of three roles. All use the same `node`
binary; the role is a matter of configuration and exposure.

### Bootstrap (seed) node

The stable, well-known node others contact first.

- **Config:** static public IP/DNS, fixed P2P port (9433), advertised in
  `testnet.example.toml`. Run headless as a service.
- **Exposure:** **P2P port open to the internet**; RPC/explorer bound to
  `127.0.0.1` (never public — or only behind an authenticated TLS reverse proxy).
- **Hardware (recommended):** 2 vCPU / 2–4 GB RAM / SSD with chain-growth
  headroom. Minimum: 1 vCPU / 1 GB / SSD.
- **Firewall:** allow inbound **TCP 9433**; deny inbound 8745/8750. Allow outbound
  to peers.
- **Uptime:** target **24/7**; this is what new nodes depend on. Run at least
  **two** seeds on independent hosts so one restart never blackholes bootstrap.
- Deep reference: [Seed-Operator-Handbook.md](Seed-Operator-Handbook.md).

### Regular (full) node

A participant that validates and relays but is not a public bootstrap.

- **Config:** point `--seeds` at the published bootstrap nodes; no inbound
  P2P required (you can still open it to help the network).
- **Exposure:** RPC/explorer local only.
- **Hardware:** 1–2 vCPU / 1–2 GB RAM / SSD. Minimum: any 64-bit CPU / a few
  hundred MB free / disk for the chain.
- **Firewall:** outbound to seeds/peers is enough; open inbound 9433 only if you
  want others to connect to you.
- **Uptime:** best-effort; it resyncs on restart with no data loss.

### Mining node

A node (or a node + external miner) that produces blocks.

- **Config:** either set `mine_interval` on the node, or run the external `miner`
  (CPU) / `gpu-miner` (CUDA) against the node's RPC (`--rpc 127.0.0.1:8745`).
- **Hardware:** CPU mining scales with cores; GPU mining needs an NVIDIA CUDA GPU
  with VRAM ≥ `contexts × scratchpad`. See [Benchmarks.md](Benchmarks.md).
- **Firewall:** same as a regular node; keep the RPC local — the miner runs on the
  same host or a trusted LAN.
- **Uptime:** as desired; mining is optional and interruptible.
- Guides: [Mining-Testnet.md](Mining-Testnet.md) · [GPU-Miner-Build.md](GPU-Miner-Build.md).

---

## 3. Explorer readiness (audit)

Every node ships a built-in read-only HTML explorer on the explorer port. Audited
capabilities (all **present and testnet-ready**):

| Requirement | Route | Status |
|---|---|---|
| Block display | `/blocks`, `/block/<height>` | ✅ full block + its transactions |
| Transaction display | `/tx/<txid>` | ✅ details + confirmation state + proof link |
| Address lookup | `/address/<address>` | ✅ confirmed + pending history |
| Balance lookup | `/address/<address>` (or RPC `/balance/<address>`) | ✅ confirmed/pending/projected |

Also served: homepage stats (height, supply, target/avg block time, pending),
`/mempool`, `/peers`, and a local `/wallet` page. Block timestamps render as
readable UTC.

**Remaining work for a public explorer deployment** (operational, not code):

- The built-in explorer reflects **one node's** view of the chain. For a public
  instance, run it on a well-synced node behind a **read-only reverse proxy** with
  caching and rate limiting; expose only the explorer port, never RPC.
- No search-box/autocomplete — lookups are by exact height/txid/address (or via
  the JSON data endpoints). A richer web explorer is a future item
  ([ROADMAP.md](../ROADMAP.md)).
- The `/wallet` page is for a local operator; do **not** expose it publicly.

---

## 4. Starting nodes

```bash
# Bootstrap/seed (headless service):
node --config testnet.toml --headless

# Regular node joining via published seeds:
node --network testnet --data ./testnet-data --wallet ./testnet-wallet.json \
     --seeds seed1.testnet.example:9433,seed2.testnet.example:9433

# Verify it came up and is on the right chain:
node status --rpc 127.0.0.1:8745
curl -s http://127.0.0.1:8745/ready       # 200 when synced enough to serve
curl -s http://127.0.0.1:8745/health      # network, chain_id, genesis_hash, height
```

Confirm `network=testnet`, `chain_id=veltris-testnet`, and that `genesis_hash`
matches other operators. Seeds are retried with backoff and **never block
startup**.

## 5. Upgrading

1. Announce the version + checksums; publish binaries.
2. Operators **verify checksums** (`sha256sum -c SHA256SUMS.txt`) and cross-check
   `manifest.json` `version`/`git_commit`.
3. **Back up** the wallet and data dir ([Backup-Recovery.md](Backup-Recovery.md)).
4. Stop the node, replace binaries, restart with the same data dir.
5. Confirm `/health` shows the new `build_version`/`git_commit` and the node
   rejoins and stays at tip.

A testnet upgrade that changes no protocol/storage format is drop-in; if a release
notes a storage-format or protocol change, follow its upgrade notes exactly.

## 6. Rolling restarts (multi-seed)

To upgrade or restart seeds without a bootstrap outage:

1. Restart seeds **one at a time**; keep at least one seed up throughout.
2. Wait for the restarted seed to reach `/ready` and re-peer before moving on.
3. On Windows, allow ~1 s between stop and same-port restart (a listening port is
   released slightly late — Known-Issues LOW-4).
4. Verify all seeds converge to the same tip + chain work before finishing.

## 7. Common failures

| Symptom | First check | Fix |
|---|---|---|
| New nodes can't bootstrap | Are ≥1 seed up + P2P port open? | Restore a seed; verify firewall 9433 inbound |
| Node won't start on a port | Port in use / duplicate local port | Free the port, wait ~1 s (Windows), or choose another |
| Wrong-network / genesis mismatch | `/health` `chain_id`/`genesis_hash` | Use a fresh testnet data dir; don't mix networks |
| Data dir locked | Second node on same dir | One node per data dir |
| Storage recovery message | See storage section | [Node-Troubleshooting.md](Node-Troubleshooting.md) |
| Rising socket/handle count | Aggressive miner RPC polling | Throttle miner; reverse proxy w/ keep-alive |

Full matrix: [Troubleshooting.md](Troubleshooting.md).

## 8. Incident response

1. **Assess:** `veltris status` / `/health` / `/metrics` / `/bootstrap` on the
   affected node(s); check peer count, height vs peers, and error logs.
2. **Contain:** if a node is serving bad data or crash-looping, stop it; keep at
   least one healthy seed serving bootstrap.
3. **Preserve evidence:** before restarting a crashed node, copy its data dir +
   logs (a crash may be needed for a bug report).
4. **Recover:** restart from the same data dir (index/metadata rebuild
   automatically); if the store is interior-corrupt, restore from backup or resync
   a fresh data dir ([Backup-Recovery.md](Backup-Recovery.md)).
5. **Communicate:** post status to the operator channel; if it's a security issue,
   use the private process in [../SECURITY.md](../SECURITY.md) — never a public issue.
6. **Follow up:** file a bug with version/commit, network, storage format, command
   line, and redacted logs (never a private key).

## 9. Maintenance

- **Daily:** confirm seeds are `/ready`, peer counts are healthy, and heights
  agree; watch disk free and log size.
- **Weekly:** verify backups restore; check for releases; review abuse/ban metrics.
- **Monthly:** rotate/prune logs; rehearse a restore; re-verify checksums of the
  running release.
- Routines by cadence: [Operations-Checklist.md](Operations-Checklist.md).
- Monitoring setup: [Monitoring.md](Monitoring.md).
