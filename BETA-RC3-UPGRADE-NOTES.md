# Veltris — Private Beta RC2 → RC3 Upgrade Notes

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

**Target:** `v0.1.37-beta-rc3` (exact commit pinned in `manifest.json` →
`git_commit`, tagged `v0.1.37-beta-rc3`) · Windows x86_64 · `beta` network

RC3 is protocol-compatible with RC2 on the beta network — **no beta reset is
required**. RC3 only **adds the beginner `veltris` launcher** and rebuilds the
other binaries at the same commit. It does **not** change consensus, PoW,
difficulty, timestamps, the wallet format, the storage format, serialization,
protocol messages, or networking behavior. Your existing config and data
directories are preserved.

Do the steps in order. If anything looks wrong, use the **Rollback** section.

---

## 1. Stop RC2 processes

Stop, in this order: miner / gpu-miner, pool, faucet, then the node. On Windows,
`Ctrl+C` in each window, or:

```
Get-Process node,miner,gpu-miner,pool,faucet,veltris -ErrorAction SilentlyContinue | Stop-Process
```

## 2. Back up your wallet and node data

**Before replacing anything**, copy (do not move) your wallet file and data dir:

```
Copy-Item beta-wallet.json  beta-wallet.json.rc2.bak
Copy-Item -Recurse data      data.rc2.bak
```

Your wallet holds your private key — keep the backup private, never share it.

## 3. Verify the RC3 download

```
sha256sum -c SHA256SUMS.txt                                       # every binary
sha256sum -c veltris-v0.1.37-beta-rc3-windows-x86_64.zip.sha256   # the ZIP
```

(Or `CertUtil -hashfile <file> SHA256`.) Do not proceed if any checksum fails.
Confirm `manifest.json` shows `version: v0.1.37-beta-rc3`, `launcher_included:
true`, and `shipped_binary_count: 11`.

## 4. Replace the binaries

Replace **all** RC2 `.exe` files with the RC3 ones, and add the **new
`veltris.exe`**. Do not mix RC2 and RC3 binaries. Overwrite executables only —
leave your config and data in place.

## 5. Preserve config and data

Keep your existing config and `data/` directory. RC3 reads them unchanged. You do
**not** need to regenerate a wallet or wipe data.

## 6. Optional — try the new launcher

You can keep running `node`/`miner` exactly as before, **or** switch to the
friendlier front door:

```
veltris status     # see sync/height/peers/balance/hashrate for a running node
veltris doctor     # check your environment
veltris start      # (on a fresh machine) create config+wallet and run a node
```

`veltris start` uses its own home folder (default `veltris-data/`). To point it
at an existing setup, use `--home <your-folder>` and `--network beta`. If you
prefer your current manual setup, you can ignore `veltris start` entirely.

## 7. Restart and confirm

Start the node (then miner/pool as before) and confirm you are on the right chain
and running RC3:

```
veltris status            # or: GET /health
```

Check: `network` = `beta`, `chain_id` = `veltris-beta`, and the build/commit
matches `manifest.json`. Your node reloads from the **same** data directory and
rejoins peers automatically — no resync from scratch.

## 8. Rollback procedure

If RC3 misbehaves:

1. Stop all RC3 processes (step 1).
2. Restore your RC2 binaries (or re-extract the RC2 package). You can simply stop
   using `veltris.exe`; it adds no state of its own.
3. Restore data only if needed (normally unnecessary — RC3 does not change the
   storage format, so the same data directory works with RC2):
   `Remove-Item -Recurse data; Rename-Item data.rc2.bak data`
4. Restart on RC2 and confirm `GET /health` matches your RC2 build.
5. Report the problem via [BUG-REPORT-TEMPLATE.md](BUG-REPORT-TEMPLATE.md),
   attaching the data dir + logs **before** restarting if it was a crash.

Because RC3 changes no consensus, storage, or protocol behavior — it only adds a
launcher — rolling back to RC2 on the same data directory is safe.
