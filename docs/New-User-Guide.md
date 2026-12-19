# Veltris — New User Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

> **Prototype stack — not the current node.** This page describes the earlier
> prototype launcher, `veltris`, and the prototype's own networks (`devnet`,
> `beta` and a SHA-256 `testnet`). It is kept for reference. The node being
> prepared for public testing is `veltris-node`, which this page does not
> cover: start with [Run a node](../README.md#run-a-node) in the README, then
> the [Public-Testnet-Guide](testnet/Public-Testnet-Guide.md) and the
> [Node-Operator-Guide](testnet/Node-Operator-Guide.md).

For the prototype stack, the `veltris` command does the setup for you.

> Veltris is experimental. On the private beta and testnet, **coins have no
> value** and are for testing only. Mainnet is not released.

---

## 1. One command to start

```
veltris start
```

That's it. On the first run this:

1. **Creates a home folder** (`veltris-data/`) for everything — config, wallet,
   chain data, and logs. One folder to back up or delete.
2. **Writes a config** (`veltris-data/veltris.toml`) with sensible defaults. It's
   plain text you can edit later.
3. **Creates a wallet** (`veltris-data/wallet.json`) and shows your address.
   > ⚠️ Back up `wallet.json` privately — it holds your only key. Never share it.
4. **Starts a node** and connects to the network.
5. **Shows a live status screen** (see below). Press **Ctrl+C** to stop.

By default it joins **devnet**, a local sandbox that works on its own — perfect
for a first run. To join another network:

```
veltris start --network beta      # invitation-only private beta
veltris start --network testnet   # public test network
```

## 2. The status screen

While the node runs (or any time, with `veltris status`) you'll see:

```
  Veltris node — devnet
  ────────────────────────────────
  Sync        synced ✓
  Height      114
  Peers       3
  Mempool     0 pending
  Wallet      1140 VLTR
  Mining      cpu  (CPU)
  Hashrate    920.00 kH/s
  Uptime      2m 5s
  Version     0.1.37 (6528e83)
```

- **Sync** — `synced ✓` once your node is caught up, `syncing…` while catching up.
- **Height / Peers / Mempool** — the chain tip, connected peers, pending txs.
- **Wallet** — your confirmed balance.
- **Mining / Hashrate** — whether you're mining and how fast.
- **Version** — the build you're running.

## 3. Mining (optional)

Mining earns the block reward to your wallet.

```
veltris start --mine cpu     # CPU mining — works on any machine
veltris start --mine gpu     # NVIDIA/CUDA GPU mining (much faster)
```

For a full walkthrough of CPU, GPU, and pool mining:

```
veltris mine
```

## 4. Is my machine ready? — `veltris doctor`

```
veltris doctor
```

Runs a quick health check and prints **PASS / WARN / FAIL** for: config, ports,
GPU, wallet, storage, network, permissions, disk space, and the system clock.
Run it any time something isn't working.

```
  [PASS] ports          9333/8645/8650 free
  [WARN] gpu            no CUDA GPU (CPU mining is available)
  [PASS] disk           596.1 GiB free
  ...
  All clear: 5 passed, 4 warnings.
```

Warnings are fine (e.g. "no GPU" just means you'll mine on CPU). Fix anything
marked **FAIL**.

## 5. If the node stops

Nothing is lost — the chain store is crash-safe. If the node stops unexpectedly,
`veltris` tells you exactly what to do:

1. Check the log: `veltris-data/logs/node.log`.
2. Run `veltris doctor`.
3. Start again — it resumes from the last saved block: `veltris start`.

For a detailed error trace, set the debug flag first:

```
# PowerShell:
$env:VELTRIS_DEBUG = 1
veltris start
```

(Without it, `veltris` shows friendly one-line errors instead of raw stack
traces.)

## 6. Everyday commands

| Command | What it does |
|---|---|
| `veltris start` | Create setup if needed, then run a node |
| `veltris start --mine cpu` | …and start CPU mining |
| `veltris status` | Show the status screen for a running node |
| `veltris doctor` | Check your machine/setup |
| `veltris mine` | First-time mining guide |
| `veltris version` | Print the version |
| `veltris help` | List commands and options |

**Options:** `--home <dir>` (choose the data folder), `--network <net>`,
`--mine <off|cpu|gpu>`, `--for <seconds>` (run a fixed time then stop — handy for
demos), `--no-color`.

## 7. Backing up

Everything lives under your home folder (default `veltris-data/`). Copy it to
back up; the important file is `wallet.json`. To start over, stop the node and
delete the folder.

---

Stuck? Run `veltris doctor`, read `veltris-data/logs/node.log`, and if you found
a bug, file it with `BUG-REPORT-TEMPLATE.md` (never include your wallet file or
private key).
