# Veltris (VLTR) Testnet Operator Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How to run a node, miner, or pool on the Veltris **public testnet**. Testnet
coins have **no value**; testnet may be reset at any time.

> **mainnet is not launchable in this build.** `--network mainnet` is refused.

---

## 1. Install the binaries

1. Download the release for your platform: `dist/<version>/windows-x86_64/`.
2. **Verify the download** before running anything — see
   [`Release-Verification.md`](Release-Verification.md). Do not skip this.
3. Put the binaries somewhere on your `PATH` (or run them by full path).

You need at least `node.exe` and `wallet_gen.exe`. Miners also want `miner.exe`
(CPU) or `gpu-miner.exe` (NVIDIA/CUDA). Pool operators want `pool.exe`.

## 2. Generate a wallet

```
wallet_gen --out testnet-wallet.json
```

This writes a `wallet.json` containing your keypair and address.

- **Back it up** somewhere safe and private (see §10).
- **Never share the file or your private key.** Anyone with it controls your
  coins. Veltris will never ask for it. Logs never contain it.

## 3. Start a node

Copy `testnet.example.toml` to `testnet.toml`, edit it, then:

```
node --config testnet.toml
```

Or with flags:

```
node --network testnet --data testnet-data --wallet testnet-wallet.json ^
     --port 9433 --rpc-port 8745 --explorer-port 8750 ^
     --seeds seed1.testnet.veltris.example:9433,seed2.testnet.veltris.example:9433 ^
     --log-level info --headless
```

- `--headless` runs without the interactive prompt (for services); press Ctrl+C
  to stop cleanly.
- The node **refuses to start** on a port conflict, an occupied port, a
  data directory from the wrong network, a chain-identity/genesis mismatch, or
  an unsupported protocol version — with a clear message.

## 4. Open firewall ports

Only the **P2P port** (default `9433`) needs to be reachable from the internet
for inbound peers. Forward it in your router and allow it in your firewall
(TCP). The **RPC (`8745`) and explorer (`8750`) bind to `127.0.0.1` only** — do
**not** expose them publicly; they can move funds and read local state.

## 5. Add peers / seeds

- **Seeds** (startup bootstrap): `--seeds host:port,host:port` or the `seeds`
  list in the config. On startup the node prints
  `seeds: N attempted, M reachable, K new peer(s) learned`. Seed failures do not
  block startup.
- **Persistent peers**: the `peers` list in config, or the node commands
  `add_peer <host:port>` / `remove_peer <host:port>`. Peers are saved to
  `peers.json` and deduplicated.

## 6. Run a miner

Point an external miner at your node's RPC:

```
miner --rpc 127.0.0.1:8745                 (CPU)
gpu-miner --rpc 127.0.0.1:8745             (NVIDIA/CUDA; see GPU-Miner-Build.md)
```

Or enable the node's built-in miner with `mine_interval` in config (or
`--mine-interval <secs>`). By default the node does **not** auto-mine.

> GPU mining requires a validated CUDA build; if the CUDA toolkit is absent the
> `gpu-miner` runs a CPU fallback and prints `backend: CPU fallback`.

## 7. Run a pool

```
pool --rpc 127.0.0.1:8745 --port 8746 --share-difficulty 2
```

Miners then submit shares to `http://<pool-host>:8746`. See `pool --help`.

## 8. Check health / readiness

```
curl http://127.0.0.1:8745/health     # full status JSON
curl http://127.0.0.1:8745/ready      # 200 when startup is complete, else 503
```

`/health` reports build version, uptime, network, protocol version, chain height
and work, PoW algorithm, mempool count, and peer/banned-peer counts. Use
`/ready` in orchestration to wait for a node before using it.

## 9. Upgrading versions

1. Stop the node (Ctrl+C).
2. Verify and install the new binaries (§1).
3. Start the node again on the **same data directory**. The chain is
   re-validated on load; the index is rebuilt automatically if missing or
   corrupt. If a release notes a consensus break, wipe the data directory as
   instructed in the release notes (testnet may reset).

## 10. Backing up wallet files

- Copy `wallet.json` to secure, offline storage. That single file **is** your
  funds.
- Keep it **private**. Do not commit it to git (it is `.gitignore`d), email it,
  or paste it anywhere. There is no recovery if it is lost.

## 11. Recovering from bad data

- **Corrupt/partial index** (`index.json`): handled automatically — the node
  rebuilds the index from the validated chain on the next start. You can also run
  the `reindex` command.
- **Corrupt chain file** or **wrong-network data**: the node refuses to start
  with a clear error. Move the bad `data/` aside and re-sync from seeds (testnet
  data is disposable).
- Never hand-edit `chain.json` or `index.json`.

## 12. Reporting bugs

Include: the exact command line, the `--log-level debug` log (secrets are
redacted automatically), your node's `/health` JSON, the release `version` and
`git_commit` from `manifest.json`, and steps to reproduce. **Never include your
wallet file or private key.**

## 13. Security warnings

- **Never share your private key or wallet.json.** Full stop.
- Keep RPC/explorer bound to localhost; never expose them to the internet.
- Testnet coins are worthless; ignore anyone offering to buy them or asking for
  your keys — that is a scam.
- Only run binaries you verified against the published checksums (§1).
