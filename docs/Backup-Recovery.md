# Backup & Recovery

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Protecting your wallet and node data, moving a node between machines, recovering
storage, and upgrading versions safely. For the storage-format internals see
[Storage-Migration.md](Storage-Migration.md) and
[Node-Troubleshooting.md](Node-Troubleshooting.md).

> **The most important rule:** a wallet file *is* the key. There is **no
> recovery** if you lose it and have no backup. Keep backups **private** — never
> share, commit, or paste a `wallet.json`.

---

## Wallet backup

A wallet is a single JSON file (`wallet.json`, or `<home>/wallet.json` for the
launcher, or your configured `wallet_path`).

```bash
# Copy — do not move — to secure, offline storage.
cp wallet.json /secure/backups/veltris-wallet-$(date +%Y%m%d).json     # Linux/macOS
Copy-Item wallet.json D:\secure\veltris-wallet-20260718.json           # Windows
```

- Back up **after creating** the wallet and keep the copy offline/encrypted.
- The public **address** is safe to record; the file's private key is not.
- The launcher and node **never print** your private key — only the address.

## Wallet restore

Restoring is just putting the file back and pointing the node at it:

```bash
node --network testnet --wallet /secure/backups/veltris-wallet-20260718.json ...
# or copy it to the expected path:
cp /secure/backups/veltris-wallet-20260718.json ./testnet-wallet.json
```

The wallet's balance is **derived from the chain**, not stored in the file — once
the node syncs, your balance reappears. If you have no backup, you must generate a
new wallet (`wallet_gen --out wallet.json`), which is a **new address starting at
zero**; the old funds are unrecoverable.

## Node migration (move to another machine)

The chain data directory is portable across machines **of the same network**
(storage format and genesis are preserved).

1. **Stop** the node cleanly (Ctrl+C / stop the service).
2. Copy **both** the wallet file and the entire data directory (e.g.
   `testnet-data/`) to the new host. Keep the data dir intact — don't cherry-pick
   files.
3. On the new host, start the node with the **same** `--network`, `--data`, and
   `--wallet`.
4. Confirm `/health` shows the expected `network`/`chain_id`/`genesis_hash` and the
   node resumes from the last saved block (no resync from scratch).

Notes:
- Run **one** node per data directory — a single-writer lock prevents two nodes
  sharing a dir. Do not run the old and new host against the same dir at once.
- If you can't copy the data dir, a fresh data dir will **resync from peers** —
  only the wallet must be preserved.

## Storage recovery

Veltris storage is crash-safe; most recovery is automatic on the next start:

- **Torn tail / trailing garbage** after the last record → **trimmed
  automatically** (storage v2).
- **Deleted/corrupt `metadata.json` or `blocks.idx`** → **rebuilt from
  `blocks.dat`** (v2); a deleted v1 `index.json` is rebuilt.
- **Interior corruption** (damage in the middle of the store) → the node **fails
  clearly** rather than serving bad data. Restore the data dir from backup, or
  delete it and **resync a fresh data dir** from peers.

Migration/rollback between storage formats (opt-in v2):

```bash
node migrate-storage --data ./testnet-data --network testnet --dry-run   # preview
node migrate-storage --data ./testnet-data --network testnet             # v1 -> v2
node migrate-storage --data ./testnet-data --network testnet --rollback  # v2 -> v1
```

Migration re-validates the new store against the old chain before activating and
preserves `chain.json.bak` for rollback. Details:
[Storage-Migration.md](Storage-Migration.md).

**Before any recovery that deletes data**, copy the data dir + logs first — they
may be needed for a bug report if the cause was a crash.

## Upgrading versions

1. **Announce** the new version + checksums; publish binaries.
2. **Verify** the download: `sha256sum -c SHA256SUMS.txt` and cross-check
   `manifest.json` `version`/`git_commit`.
3. **Back up** the wallet and data dir (above) before replacing anything.
4. **Stop** the node, **replace** the binaries, and **restart** with the **same**
   data dir and wallet.
5. **Confirm** `/health` shows the new `build_version`/`git_commit`, and the node
   rejoins and holds at tip.

- A release that changes **no** protocol/storage format is a drop-in replacement.
- If a release notes a **storage-format** or **protocol** change, follow its
  upgrade notes exactly (e.g. run `migrate-storage`, or resync). The included
  beta upgrade notes are a model:
  [../BETA-RC3-UPGRADE-NOTES.md](../BETA-RC3-UPGRADE-NOTES.md).

## Rollback

If an upgrade misbehaves:

1. Stop the new version.
2. Restore the previous binaries (or re-extract the prior package).
3. Restore the data dir from your pre-upgrade backup **only if** the new version
   changed the storage format; otherwise the same data dir works with the old
   binaries.
4. Restart and confirm `/health` matches the previous build.

Because a same-format upgrade changes no on-disk data, rolling back on the same
data directory is safe.
