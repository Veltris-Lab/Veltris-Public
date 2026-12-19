# Private Beta — Tester Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Everything an invited tester needs to run the Veltris (VLTR) private mining
beta on the isolated `beta` network. Please keep binaries, seed addresses, and
this material within the beta.

> **Beta coins are test-only.** They live only on the beta network and will
> **never** become public-mainnet balances. See
> [Fair-Launch-Policy.md](Fair-Launch-Policy.md).

Quick reference card also ships as `PRIVATE-BETA-INSTRUCTIONS.md` in the bundle.

---

## 1. Verify your download (SHA-256 checksums)

Never run a binary you have not verified.

```powershell
cd <beta-package-folder>
Get-Content SHA256SUMS.txt | ForEach-Object {
  $p = $_ -split '\s+'
  if ($p.Count -ge 2) {
    $have = (Get-FileHash $p[1] -Algorithm SHA256).Hash.ToLower()
    if ($have -ne $p[0].ToLower()) { Write-Host "MISMATCH $($p[1])" -Foreground Red }
    else { Write-Host "ok $($p[1])" }
  }
}
```

Any mismatch → **stop** and report it. Do not run the binary.

## 2. Generate and back up YOUR OWN wallet

```powershell
.\wallet_gen.exe --out beta-wallet.json
```

- This creates a wallet **you alone control**. Your address prints on creation.
- **Back up `beta-wallet.json`** somewhere safe. If you lose it you lose access
  to that wallet (the coins are test-only, but you'll want continuity).
- **Never share your private key or `beta-wallet.json` with anyone** — not the
  coordinator, not other testers, not in a bug report. No one in the beta will
  ever ask for it. Anyone who does is not acting for the beta.

## 3. Connect to the private seeds

Copy `beta.example.toml` to `veltris.toml`, set `wallet_path = "beta-wallet.json"`,
and paste the private seed `host:port` list from your invitation into
`seeds = [...]`. Seed addresses are shared **out of band** — do not repost them.

## 4. Check network identity BEFORE mining

Start your node, then confirm you are on beta and nowhere else:

```powershell
.\node.exe --config veltris.toml
.\node.exe status --rpc 127.0.0.1:8945
```

Confirm:
- `network: "beta"  (chain_id "veltris-beta")`
- the `genesis_hash` (via `GET /health`) matches the value in your invitation
- `ready: true`

If the chain id or genesis hash does not match, **stop** — you are not on the
beta network. This check ensures beta activity can never touch a public network.

## 5. Solo CPU mining

Mines to your node's wallet:

```powershell
.\miner.exe --rpc 127.0.0.1:8945 --threads 4
```

## 6. Solo GPU mining (NVIDIA + CUDA)

```powershell
.\gpu-miner.exe --rpc 127.0.0.1:8945
# select a specific GPU: --device 0
```

If CUDA is not present the GPU miner falls back to CPU and says so. See
[GPU-Miner.md](GPU-Miner.md). **AMD / non-CUDA GPUs are not accelerated** — the
fallback is CPU; please still report your GPU model (see §10) so we track
compatibility.

## 7. Pool mining

Point either miner at a pool instead of your node:

```powershell
.\miner.exe --rpc <POOL_HOST:PORT>
.\gpu-miner.exe --pool <POOL_HOST:PORT>
```

To **run** a pool (independent pool operator), see
[Pool.md](Pool.md): `pool --rpc 127.0.0.1:8945 --port 8946`.

## 8. Sending and receiving beta VLTR

From the node console:

```
tx <recipient_address> <amount_vltr> <fee_vltr>
```

To receive, share **your address** (never your private key). Confirm balances
with `node status` / the explorer after the transaction is mined into a block.

## 9. Reporting bugs

Use the beta issue template / `BUG-REPORT-TEMPLATE.md` and submit through the
private channel. Include: OS + GPU/CPU model, binary version (`manifest.json` →
`version` + `git_commit`), exact steps, expected vs. actual, and sanitized log
excerpts (§10–11). Severity guidance: [Beta-Triage-Policy.md](Beta-Triage-Policy.md).

## 10. Collecting safe logs

Run the node with a log file and grab the relevant lines:

```powershell
.\node.exe --config veltris.toml --log-level info --log-file beta-node.log
```

Attach only the excerpt around the problem, plus your **voluntarily** reported
GPU/CPU model. What we collect and never collect:
[Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md).

## 11. Remove private info before sharing logs

Before sending any log or screenshot, remove:
- your **public IP** and any home network addresses,
- absolute file paths that contain your **username**,
- your **wallet file / private key** (never include these),
- anything personally identifying.

Node logs do not contain your private key, but they may contain IPs and paths —
scrub them. A quick filter:

```powershell
(Get-Content beta-node.log) `
  -replace '(\d{1,3}\.){3}\d{1,3}','<ip>' `
  -replace 'C:\\Users\\[^\\]+','C:\Users\<user>' |
  Set-Content beta-node.sanitized.log
```

## 12. Clean shutdown and restart

- **Shutdown:** stop the miner first, then the node (Ctrl-C in its window, or
  `Stop-Process`). The node flushes state on exit; a clean stop avoids needing
  index recovery.
- **Restart:** relaunch with the same `--config`. The node resumes from disk at
  its last tip. If the index was interrupted, it rebuilds automatically from the
  block data on startup.

## 13. Beta data reset

To start clean (or when the coordinator announces a beta reset):

1. Stop the node and any miners/pool.
2. Delete or archive your beta data directory (e.g. `beta-data`). Your
   `beta-wallet.json` is separate — keep it if you want the same address.
3. Restart the node; it re-syncs from the seeds.

A full network-wide reset is coordinator-driven — see
[Private-Beta-Coordinator-Guide.md](Private-Beta-Coordinator-Guide.md) and the
reset tooling `deploy/beta-reset.ps1`. Beta balances are never imported into any
future public network.
