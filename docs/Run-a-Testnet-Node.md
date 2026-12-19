# Veltris (VLTR) — Run a Testnet Node

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How to install, configure, operate, monitor, and recover a Veltris **testnet**
node on Windows x86-64. Testnet is a public, resettable network; its coins have
no value.

---

## 1. Install

1. Download the release for your version and **verify it** — every binary must
   pass `SHA256SUMS.txt`. See [Release-Verification.md](Release-Verification.md).
   Do not skip this.
2. Unpack `dist/<version>/windows-x86_64/` somewhere stable, e.g.
   `C:\veltris\`. Keep `SHA256SUMS.txt` and `manifest.json` alongside the
   binaries.
3. Confirm the network parameters in `manifest.json` (`version`,
   `protocol_version`, testnet `genesis_hash`) match
   [Testnet-Genesis.md](Testnet-Genesis.md).

No installer, service, or admin rights are required — the binaries are
self-contained.

### System requirements

| | Minimum | Recommended |
|---|---|---|
| CPU | 2 cores | 4+ cores |
| RAM | 2 GB | 4 GB |
| Disk | 5 GB SSD | 10 GB SSD |
| Network | outbound internet | + inbound P2P port for a reachable node |

## 2. Create a wallet

```
wallet_gen --out testnet-wallet.json
```

This file holds your **private key**. Anyone with it controls the funds. Never
commit it, share it, paste it, or put it in a config file. Back it up (§5).

## 3. Configure

Start from the example and edit it:

```
copy testnet.example.toml testnet.toml
node --config testnet.toml
```

Key settings (full list in `testnet.example.toml`):

- `network = "testnet"` — required.
- `data_dir` / `wallet_path` — where the chain lives and which wallet to use.
- `seeds = [...]` — the published seed addresses; a fresh node needs at least
  one reachable seed to find the network.
- `log_level` / `log_file` — see §8.
- Unknown keys are **rejected**, and a private key in the config is refused — a
  guardrail so secrets never land in a shared file.

CLI flags override the config, so you can keep one file and vary ports per run.

## 4. Ports

| Port | Default (testnet) | Bind | Expose? |
|---|---|---|---|
| P2P | 9433 | all interfaces | **Yes** — open inbound TCP for a reachable node |
| RPC | 8745 | 127.0.0.1 | **No** — local only (admin/tools) |
| Explorer | 8750 | 127.0.0.1 | **No** — local only |

**Firewall:** allow inbound TCP on the P2P port only. Never expose RPC or the
explorer; for remote access use an SSH tunnel. The node **refuses to start** on
duplicate or already-occupied local ports (with a clear message), so a
misconfiguration fails fast instead of silently.

## 5. Backups

- **Wallet (critical):** back up `testnet-wallet.json` to secure, offline
  storage. It is the *only* thing that can't be rebuilt — lose it and you lose
  the funds. It never changes after creation, so one backup is enough.
- **Chain data (optional):** `data_dir` (blocks, `peers.json`, indexes) is fully
  reconstructible from the network, so it doesn't strictly need backups. Backing
  it up just saves a re-sync. Stop the node before copying for a clean snapshot.
- Never back up the wallet into the same archive you might share or publish.

## 6. Upgrades

1. Read [TESTNET-RELEASE-NOTES.md](../TESTNET-RELEASE-NOTES.md) for the new
   version — especially any protocol-version or network-parameter change.
2. Stop the node cleanly (§7).
3. Verify the new binaries' checksums, then replace the old ones.
4. Keep your `data_dir` and `wallet.json` — they carry over **as long as the
   `protocol_version` and testnet `genesis_hash` are unchanged**. If the release
   notes say the network reset, wipe `data_dir` (never the wallet) and re-sync.
5. Start the node and confirm `GET /health` shows the new `build_version` and
   the expected `genesis_hash`.

## 7. Shutdown

Press **Ctrl+C** (or send the process a stop). The node flushes state and exits
cleanly. A forced kill is safe too: on the next start the node validates the
chain and **rebuilds its indexes if they are missing or corrupt** — see §9.

## 8. Logging

Structured logs at four levels: `error`, `warn`, `info` (default), `debug`.

```
node --config testnet.toml --log-level info --log-file veltris-testnet.log
```

- Console stays concise; `error`/`warn` go to stderr.
- `--log-file` is **size-capped and rotated** to `<file>.1`, so it can't fill
  the disk unattended.
- **Private keys are never logged** — the logger redacts anything that looks like
  key material. Still, treat logs as sensitive (they reveal addresses and peers).
- Use `--log-level debug` when diagnosing sync or peering issues, then turn it
  back down.

## 9. Monitoring

Two local HTTP endpoints (RPC port):

- **`GET /health`** — always answers when RPC is up. Reports `build_version`,
  `git_commit`, `uptime_secs`, `ready`, `network`, `chain_id`, `genesis_hash`,
  `protocol_version`, `height`, `chain_work`, `mempool_count`, `peer_count`, and
  `banned_peer_count`. Use it for dashboards and to confirm you're on the right
  chain.
- **`GET /ready`** — Kubernetes-style readiness: **200** once startup completed
  (chain loaded, listeners up, initial sync done or safely timed out), **503**
  before that. Use it for load-balancer/health-check gating.

The local **explorer** (`http://127.0.0.1:8750/`) shows the same node status —
software/build/protocol version, network, tip, chain work, uptime, peers,
mempool, readiness — plus blocks, transactions, and peers, rendered as HTML.

Quick checks:

```
curl http://127.0.0.1:8745/health
curl -o NUL -w "%{http_code}\n" http://127.0.0.1:8745/ready
```

Watch that `height` advances, `peer_count` > 0, and `genesis_hash` matches other
operators. A stuck height with zero peers means a bootstrap/firewall problem
(§4) — check the seeds are reachable.

## 10. Recovery

| Situation | What to do |
|---|---|
| Node was force-killed / power loss | Just restart. The chain is validated on load and the index is **rebuilt automatically** if missing or corrupt. |
| `index.json` corrupted | No action — it is not trusted on load; the node rebuilds it from the validated chain. |
| Data dir points at the wrong network | The node **refuses to start** (genesis/identity mismatch). Fix `data_dir`, or wipe it and re-sync. |
| Suspected chain corruption | Stop, move `data_dir` aside, restart to re-sync from seeds. Your wallet is unaffected. |
| Lost `data_dir` entirely | Re-create/point `data_dir`, keep your wallet, restart — the node re-syncs the whole chain from the network. |
| Lost `wallet.json` | Unrecoverable. This is why §5 exists. |

Because all coins come from mining and the chain is public, a node can always be
rebuilt from the network — **only the wallet is irreplaceable.**

---

Problems or bugs: see the reporting channel in
[TESTNET-RELEASE-NOTES.md](../TESTNET-RELEASE-NOTES.md). Include your
`build_version`/`git_commit` (from `/health`), `log_level=debug` output around
the issue, and your OS — but **never** your wallet or private key.
