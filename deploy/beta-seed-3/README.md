# Beta Seed #3 - deployment directory

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](../../docs/testnet/Mine-VLTR.md).

Self-contained deployment for Veltris private beta seed #3. NON-MINING.
Full procedures: [../../docs/Seed-Operator-Handbook.md](../../docs/Seed-Operator-Handbook.md).

## Contents
- `veltris.toml` - node config (P2P 9637, RPC 8965, explorer 8970; RPC/explorer localhost-only)
- `veltris-beta-seed-3.service` - systemd unit (Linux; **unvalidated** in this build)
- `watchdog-seed-3.ps1` + `install-windows-service.ps1` - Windows auto-restart at boot
- `backup.ps1` - timestamped chain-data backup (wallet excluded by default)
- `health-check.ps1` - health + readiness probe (exit 0 = ready)

## Install (Windows)
1. Copy this folder + packaged binaries into `C:\veltris\beta-seed-3`.
2. Generate a UNIQUE wallet: `.\wallet_gen.exe --out beta-seed3-wallet.json`.
3. Edit `veltris.toml` `seeds` with the real private endpoints (out of band).
4. `powershell -File install-windows-service.ps1`; then `schtasks /Run /TN VeltrisBetaSeed3`.

## Install (Linux - unvalidated)
Copy to `/opt/veltris/beta-seed-3`, install the `.service`, `systemctl enable --now veltris-beta-seed-3`.

## Restart policy
Auto-restart on crash (systemd Restart=on-failure/RestartSec=5/burst-capped; Windows
watchdog loop with a 5s pause so a killed port releases before rebind).

## Updates / Log rotation / Monitoring / Backups
See [../../docs/Seed-Operator-Handbook.md](../../docs/Seed-Operator-Handbook.md) and
[../../docs/Operations-Checklist.md](../../docs/Operations-Checklist.md). Local health:
`powershell -File health-check.ps1`. Fleet: `../beta-monitor.ps1` over SSH tunnels.

## Firewall
Open TCP 9637 (P2P) inbound. Keep RPC (8965)/explorer (8970) on 127.0.0.1.
