# Veltris Private Beta — Tester Quickstart (invitation-only)

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

Welcome to the Veltris (VLTR) private mining beta. This is a **closed, invitation-only**
rehearsal on the isolated **`beta`** network. Please do not share these binaries,
seed addresses, or this document outside the beta.

> **Beta coins are test-only.** They exist only on the beta network and will
> **never** become public-mainnet balances. The public mainnet will launch from
> a fresh genesis block that everyone receives at the same time. See
> `docs/Fair-Launch-Policy.md`.

---

## 0. Before you start

- Windows 10/11, x86-64.
- (Optional, for GPU mining) an NVIDIA GPU with a recent driver + CUDA toolkit.
- The private **seed list** from your invitation (host:port entries).

## 1. Verify your download

Confirm the binaries match the published checksums before running anything.

```powershell
cd <folder-with-the-beta-package>
Get-Content SHA256SUMS.txt | ForEach-Object {
  $parts = $_ -split '\s+'
  if ($parts.Count -ge 2) {
    $have = (Get-FileHash $parts[1] -Algorithm SHA256).Hash.ToLower()
    if ($have -ne $parts[0].ToLower()) { Write-Host "MISMATCH: $($parts[1])" -Foreground Red }
    else { Write-Host "ok: $($parts[1])" }
  }
}
```

Also open `manifest.json` and confirm:
- `"private_beta": true`
- `networks.beta.chain_id` = `veltris-beta`
- `networks.beta.genesis_hash` matches the value in your invitation.

If any checksum mismatches, **stop** and report it — do not run the binary.

## 2. Generate YOUR OWN wallet

Every tester controls their own keys. **Never** run a wallet file someone sent you.

```powershell
.\wallet_gen.exe --out beta-wallet.json
```

Keep `beta-wallet.json` private. Your address is printed on generation; back up
the file. Losing it means losing your beta coins (which are test-only anyway).

## 3. Configure your node

Copy `beta.example.toml` to `veltris.toml` and paste your invitation's seed
addresses into the `seeds = [...]` line. Set `wallet_path = "beta-wallet.json"`.

## 4. Run a beta node

```powershell
.\node.exe --config veltris.toml
```

The node joins the `beta` network on port 9633 (P2P), 8945 (RPC), 8950 (explorer).
Check it synced:

```powershell
.\node.exe status --rpc 127.0.0.1:8945
```

## 5. Mine

**Solo CPU mining** (rewards go to the node's wallet):

```powershell
.\miner.exe --rpc 127.0.0.1:8945 --threads 4
```

**Solo GPU mining** (NVIDIA + CUDA):

```powershell
.\gpu-miner.exe --rpc 127.0.0.1:8945
# pick a specific GPU with --device 0
```

**Mine to a pool** instead of your own node:

```powershell
.\miner.exe --rpc <POOL_HOST:PORT>
# or GPU:
.\gpu-miner.exe --pool <POOL_HOST:PORT>
```

**Run your own pool** (optional — for the independent pool operator):

```powershell
.\pool.exe --rpc 127.0.0.1:8945 --port 8946
```

## 6. Send a transfer

Wallet-to-wallet transfer from the node console:

```
tx <recipient_address> <amount_vltr> <fee_vltr>
```

## 7. Report bugs

Fill in `BUG-REPORT-TEMPLATE.md` and send it through the private beta channel.
Include: OS + GPU model, binary version (`manifest.json` → `version` + `git_commit`),
what you did, what you expected, what happened, and relevant node log lines.

**Never paste your wallet file, private key, or seed phrase into a bug report.**

## What we collect (and what we never collect)

We ask only for **non-sensitive operational** info: node/miner counts, hashrate
estimates, blocks mined, orphan/reorg rate, tx counts, sync failures, crash
reports, and (voluntarily) your GPU model. We **never** collect private keys,
wallet seed material, wallet files, or personal identity. See
`docs/Private-Beta.md` for the full policy.

## Troubleshooting

See `docs/Node-Troubleshooting.md`. Common beta issues:
- **Can't connect to seeds** → check the seed host:port and that port 9633 is open.
- **"data directory is locked to one network"** → you pointed a beta node at a
  non-beta `data_dir`. Beta must use its own directory (e.g. `beta-data`). Beta
  data can never load as devnet/testnet/mainnet, by design.
- **GPU miner falls back to CPU** → CUDA toolkit/driver not found; see
  `docs/GPU-Miner.md`.
