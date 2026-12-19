# Veltris — Private Beta RC1 → RC2 Upgrade Notes

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

**Target:** `v0.1.37-beta-rc2` (exact commit pinned in `manifest.json` →
`git_commit`, tagged `v0.1.37-beta-rc2`) · Windows x86_64 · `beta` network

RC2 is protocol-compatible with RC1 on the beta network — **no beta reset is
required**. RC2 only adds P2P inbound connection limits (audit fix M-1); it does
**not** change consensus, PoW, difficulty, timestamps, the wallet format, the
storage format, serialization, or protocol messages. Your existing config and
data directories are preserved.

Do the steps in order. If anything looks wrong, use the **Rollback** section.

---

## 1. Stop RC1 processes

Stop, in this order, anything you are running: miner / gpu-miner, pool, faucet,
then the node. On Windows, `Ctrl+C` in each window, or:

```
Get-Process node,miner,gpu-miner,pool,faucet -ErrorAction SilentlyContinue | Stop-Process
```

Confirm nothing is still bound to your P2P/RPC/explorer ports before continuing.

## 2. Back up your wallet and node data

**Do this before replacing anything.** Copy (do not move) your wallet file and
your data directory somewhere safe:

```
Copy-Item beta-wallet.json  beta-wallet.json.rc1.bak
Copy-Item -Recurse data      data.rc1.bak
```

Your wallet holds your private key — keep the backup private and never share it.

## 3. Verify the RC2 download

Before replacing binaries, verify integrity in the extracted RC2 folder:

```
# every binary:
sha256sum -c SHA256SUMS.txt
# the ZIP itself:
sha256sum -c veltris-v0.1.37-beta-rc2-windows-x86_64.zip.sha256
```

(Or `CertUtil -hashfile <file> SHA256` and compare by eye.) Do not proceed if any
checksum fails — re-download instead. Confirm `manifest.json` shows
`version: v0.1.37-beta-rc2` and a `git_commit` matching the tagged commit.

## 4. Replace the binaries

Replace **all** RC1 `.exe` files with the RC2 ones (node, miner, gpu-miner, pool,
faucet, wallet_gen, devnet, stress, net-sim, veltrishash). **Do not mix RC1 and
RC2 binaries.** Overwrite the executables only — leave your config and data in
place.

## 5. Preserve config and data

Keep your existing `veltris.toml` / `beta.example.toml`-derived config and your
`data/` directory. RC2 reads them unchanged. You do **not** need to regenerate a
wallet or wipe data.

## 6. Add or accept the new connection-limit defaults

RC2 introduces two new **optional** settings. If you do nothing, the safe
defaults apply automatically:

| Setting | Default | Config key | CLI flag |
|---|---|---|---|
| Total inbound connections | 128 | `max_inbound_connections` | `--max-inbound` |
| Inbound connections per IP | 8 | `max_inbound_connections_per_ip` | `--max-inbound-per-ip` |

- **Most testers:** do nothing — the defaults are appropriate.
- **To set them explicitly,** add to your `veltris.toml`:
  ```toml
  max_inbound_connections = 128
  max_inbound_connections_per_ip = 8
  ```
  Both must be nonzero and the per-IP cap cannot exceed the total, or the node
  refuses to start with a clear error.
- **Running many nodes on one machine (loopback):** all local peers share
  `127.0.0.1`, so raise `max_inbound_connections_per_ip` (e.g. to the number of
  local nodes) to avoid local peers being turned away.

## 7. Restart and confirm network identity

Start the node (then your miner/pool/faucet as before) and confirm you are on the
correct chain and running RC2:

```
GET /health
```

Check:
- `network` = `beta`, `chain_id` = `veltris-beta`
- `build_version` = `0.1.37`, `git_commit` matches the tagged commit (see `manifest.json`)
- a new `connections` object is present with `max_inbound` = 128, `max_inbound_per_ip` = 8
- `ready` becomes `true` once synced (`GET /ready` → 200)

Your node reloads the chain from the **same** data directory and rejoins peers
automatically. No re-sync-from-scratch is required.

## 8. Rollback procedure

If RC2 misbehaves for you:

1. Stop all RC2 processes (as in step 1).
2. Restore your RC1 binaries (or re-extract the RC1 package).
3. Restore data only if needed: `Remove-Item -Recurse data; Rename-Item data.rc1.bak data`
   (normally unnecessary — RC2 does not change the storage format, so the same
   data directory works with RC1).
4. Restart on RC1 and confirm `GET /health` → `git_commit` matches your RC1 build.
5. Report what went wrong via [BUG-REPORT-TEMPLATE.md](BUG-REPORT-TEMPLATE.md),
   attaching the data dir + logs **before** you restart if it was a crash/data
   issue.

Because RC2 changes only the network-connection layer (not storage or
consensus), rolling back to RC1 on the same data directory is safe.
