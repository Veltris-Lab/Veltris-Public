# Seed Operator Handbook — Veltris Private Beta

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Everything an operator needs to run a Veltris private-beta **seed** node
(stable, always-on, **non-mining**). Deployment dirs:
[`../deploy/beta-seed-1/`](../deploy/beta-seed-1/),
[`beta-seed-2/`](../deploy/beta-seed-2/), [`beta-seed-3/`](../deploy/beta-seed-3/).
Seeds are isolated to the `beta` network ([Networks.md](Networks.md)); their data
can never load as any public network. Keep the GitHub repo private; no mainnet.

Related: [Beta-Seed-Deployment.md](Beta-Seed-Deployment.md) (firewall/ports),
[Operations-Checklist.md](Operations-Checklist.md) (cadence),
[Private-Beta-Security.md](Private-Beta-Security.md),
[Known-Issues.md](Known-Issues.md).

---

## 1. Installation

1. Verify the packaged binaries (never run unverified binaries):
   ```powershell
   Get-Content SHA256SUMS.txt | ForEach-Object {
     $p=$_ -split '\s+'; if($p.Count -ge 2){
       $h=(Get-FileHash $p[1] -Algorithm SHA256).Hash.ToLower()
       if($h -ne $p[0].ToLower()){"MISMATCH $($p[1])"}else{"ok $($p[1])"}}}
   ```
2. Copy the packaged binaries **into** the seed dir (e.g. `C:\veltris\beta-seed-1`).
3. Generate a **unique** wallet on the host: `.\wallet_gen.exe --out beta-seed1-wallet.json`.
4. Edit `veltris.toml` `seeds = [...]` with the **other** seeds' real endpoints
   (distributed out of band). Confirm `network = "beta"` and no `mine_interval`.
5. Install the restart service:
   - **Windows:** `powershell -File install-windows-service.ps1`, then
     `schtasks /Run /TN VeltrisBetaSeed1`.
   - **Linux (unvalidated):** install `veltris-beta-seed-1.service`, then
     `systemctl enable --now veltris-beta-seed-1`.
6. Verify identity + readiness: `powershell -File health-check.ps1` →
   `ready=True`, `network veltris-beta`.
7. Firewall: open TCP P2P (9633/9635/9637) inbound; keep RPC/explorer on
   `127.0.0.1`.

## 2. Updates

The protocol is frozen for the RC ([Release-Freeze.md](Release-Freeze.md)); an
update swaps binaries, never the data or config format.

1. Receive the new version + checksums via the private channel.
2. Verify checksums for the new binaries.
3. Stop the service (Windows: `schtasks /End /TN VeltrisBetaSeedN`; Linux:
   `systemctl stop`).
4. Replace the `*.exe` (keep `veltris.toml`, the wallet, and the data dir).
5. Start the service; confirm `health-check.ps1` shows `ready=True` and the
   expected version (`node status`).
6. Watch the monitor's **version distribution** roll forward.

If an update changes the beta genesis/identity, treat it as a **beta reset**
(new data dir) — see [Private-Beta.md](Private-Beta.md) §7.

## 3. Backups

Use each seed's `backup.ps1` (chain data; wallet **excluded** by default):

```powershell
powershell -File backup.ps1                 # data-only zip -> C:\veltris\backups
powershell -File backup.ps1 -IncludeWallet  # include wallet (store encrypted, separately)
```

- Back up **before every update** and on the daily/weekly cadence
  ([Operations-Checklist.md](Operations-Checklist.md)).
- Store wallet backups **separately and encrypted**; never alongside chain data
  in a shared location.
- Backups contain no secrets by default; sanitize before sharing
  ([Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md)).

## 4. Recovery

- **Restore from backup:** stop the node, replace the data dir with the backup's
  contents, restart. The node re-validates the chain on load; if the index is
  missing/stale it is **rebuilt automatically** from the block data.
- **Lost host:** stand up a replacement on a new host with a fresh wallet, add it
  to the seed list, and let it sync from the other seeds. Retire the old
  endpoint. A seed's identity is not special — replacement is safe.
- **Corrupted data dir:** the node fails to load with a clear error (no crash).
  Restore from backup, or wipe the data dir and re-sync from peers.

## 5. Migration (Storage v1 → v2)

v2 is the default append-only, crash-safe store. Existing v1 seed data directories must be migrated before using v2. To migrate a seed:

```powershell
.\node.exe migrate-storage --data beta-seed1-data --network beta --dry-run   # inspect
.\node.exe migrate-storage --data beta-seed1-data --network beta             # apply
# then start the node normally; v2 is now the default
```

Migration is atomic (marker-first ordering); it keeps a v1 backup so a failed or
partial migration is recoverable. Deleting `metadata.json`/`blocks.idx` is safe
— both rebuild from `blocks.dat` on next start.

## 6. Rollback

```powershell
.\node.exe migrate-storage --data beta-seed1-data --network beta --rollback
# restores chain.json from backup, removes v2 files; start the node on v1
```

Validated: after rollback the node resumes on v1 at the same height, with
identical chain/balances/supply/work. See [Storage-Migration.md](Storage-Migration.md).

## 7. Monitoring

- **Local health/readiness:** `health-check.ps1` (exit 0 = ready).
- **Fleet dashboard:** [`../deploy/beta-monitor.ps1`](../deploy/beta-monitor.ps1)
  over SSH tunnels — height, work, peers, blocks/hour, hashrate, mempool,
  storage format, ready, uptime, observed restarts, RPC latency; add `-Local` on
  a seed host for CPU/RAM/disk.
- **Coordinator aggregate:** [`../deploy/beta-coordinator.ps1`](../deploy/beta-coordinator.ps1).
- Endpoints (localhost): `GET /ready`, `GET /health`, `GET /metrics`,
  `GET /hashrate`.

## 8. Common failures

| Symptom | Likely cause | Action |
|---|---|---|
| `port in use` on start | previous process still holding the port | wait a few seconds, retry (Known-Issues LOW-4) |
| Node exits immediately, "invalid config" | unknown key / bad value in `veltris.toml` | fix the config; unknown keys are rejected by design |
| "failed to load … chain" | corrupted data dir | restore from backup or wipe + re-sync |
| Peers = 0 | wrong/blocked seed endpoints or firewall | check seed list + open P2P port |
| "data directory is locked" | second node on the same dir | run one node per data dir (v2 single-writer lock) |
| GPU miner falls back to CPU | no CUDA toolkit/driver | expected on seeds (seeds don't mine) |

## 9. Security checklist

- [ ] Binaries checksum-verified before running.
- [ ] Unique wallet per seed, generated locally; **private key never shared**.
- [ ] RPC/explorer bound to `127.0.0.1`; only the P2P port is public.
- [ ] Seed list distributed out of band; no filled-in seed list committed.
- [ ] No `mine_interval` on a seed (no privileged mining).
- [ ] Backups exclude wallet secrets by default; wallet backups stored encrypted.
- [ ] Logs sanitized (IPs/paths removed) before sharing.
- [ ] OS + firewall patched; only required ports open.
- [ ] Mainnet not launched; repo private.

## 10. Incident response

1. **Detect** via the monitor (node down, not converging, warning flags).
2. **Contain:** for a suspected compromise, isolate the host; the peer-scoring
   ban system already bans abusive peers automatically.
3. **Recover:** restart the service (auto on crash), or restore from backup /
   replace the host.
4. **Leaked package/seed:** rotate seed endpoints and, if broad, roll a fresh
   beta genesis — [Private-Beta-Security.md](Private-Beta-Security.md). Binaries
   carry no secrets, so a leak does not endanger mainnet fairness.
5. **Record** the incident (no wallet data / PII) and triage by
   [Beta-Triage-Policy.md](Beta-Triage-Policy.md); a critical finding pauses
   onboarding until root-caused.

