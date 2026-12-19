# Beta Seed Deployment

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How to deploy the private `beta` seed nodes that invited testers bootstrap
from. Seeds are stable, always-on, **non-mining** nodes. Run **at least three**
on separate hosts/providers so the beta keeps bootstrapping if one is offline.

Configs: [`../deploy/beta-seed-1.toml`](../deploy/beta-seed-1.toml),
[`beta-seed-2.toml`](../deploy/beta-seed-2.toml),
[`beta-seed-3.toml`](../deploy/beta-seed-3.toml). Use placeholders for real
IPs/hostnames until you deploy; distribute the real endpoints **out of band**
(see [Private-Beta-Security.md](Private-Beta-Security.md)). Never commit a
filled-in copy or a wallet file.

## 1. Host requirements

- 2+ CPU cores, 2–4 GB RAM, 10 GB SSD.
- **Stable public IPv4** address. Enable **IPv6** where the provider supports it.
- Three **distinct hosts/providers** where possible (avoid a single region/AZ).
- 24/7 uptime with automatic restart on crash/reboot (below).

## 2. Per-seed setup

1. Copy the matching `beta-seed-N.toml` to the host and edit ports/paths.
2. Generate a **unique** wallet on the host — never reuse a wallet across seeds
   and never copy one from elsewhere:
   ```powershell
   .\wallet_gen.exe --out beta-seed1-wallet.json
   ```
3. Fill each seed's `seeds = [...]` with the **other two** seeds' public
   `host:port` (P2P). This makes the mesh self-heal.
4. Start:
   ```powershell
   .\node.exe --config beta-seed-1.toml
   ```

Auto-mining is disabled on seeds (no `mine_interval`). A seed discovers peers
and relays blocks/transactions; it does not mine. This keeps issuance with the
testers and gives no seed a mining advantage.

## 3. Firewall

| Port | Bind | Firewall |
|---|---|---|
| P2P (9633/9635/9637) | `0.0.0.0` (+ IPv6) | **OPEN** inbound TCP to the internet |
| RPC (8945/8955/8965) | `127.0.0.1` | **CLOSED** to the internet — local only |
| Explorer (8950/8960/8970) | `127.0.0.1` | **CLOSED** to the internet — local only |

The node binds RPC and explorer to localhost. Do **not** proxy them to the
public internet. For remote admin or coordinator telemetry, use an **SSH
tunnel**:

```bash
ssh -N -L 18945:127.0.0.1:8945 operator@beta-seed-1-host   # then hit 127.0.0.1:18945
```

Windows firewall example (open P2P only):

```powershell
New-NetFirewallRule -DisplayName "Veltris beta P2P" -Direction Inbound `
  -Protocol TCP -LocalPort 9633 -Action Allow
```

## 4. Restart-on-failure service

**Linux (systemd).** Adapt [`../deploy/veltris-node.service`](../deploy/veltris-node.service):
set `ExecStart` to the node binary with `--config /etc/veltris/beta-seed-1.toml`,
keep `Restart=on-failure` and `RestartSec=5`, and run under a dedicated
unprivileged user. Enable with `systemctl enable --now veltris-beta-seed`.

> The systemd unit and any Linux/Docker artifacts are **provided but not
> validated on Linux in this build** — validate on your target OS before
> relying on them.

**Windows.** Run the node as a scheduled task or service wrapper set to restart
on failure. Minimal scheduled task (restart at boot; pair with a watchdog that
relaunches on exit):

```powershell
schtasks /Create /TN "VeltrisBetaSeed1" /SC ONSTART /RL LIMITED `
  /TR "C:\veltris\node.exe --config C:\veltris\beta-seed-1.toml"
```

## 5. Log rotation

The node caps its own log file size (see `logging::DEFAULT_MAX_LOG_BYTES`) so
`beta-seedN.log` cannot grow without bound. For long deployments also rotate at
the OS level (logrotate on Linux; a scheduled archive on Windows) and ship only
**sanitized** logs when reporting (see
[Private-Beta-Security.md](Private-Beta-Security.md) — remove IPs/paths before
sharing).

## 6. Health & readiness monitoring

Each seed exposes (localhost / via tunnel):

- `GET /ready` → `200` once startup completed, `503` otherwise (Kubernetes-style).
- `GET /health` → JSON: `ready`, `network`, `chain_id`, `genesis_hash`,
  `height`, `chain_work`, `peer_count`, `mempool_count`, `build_version`,
  `storage_format_version`.
- `GET /metrics` → Prometheus text (see [Metrics-Reference.md](Metrics-Reference.md)).

Confirm identity before trusting a seed:

```powershell
.\node.exe status --rpc 127.0.0.1:8945
# expect: network "beta" (chain_id "veltris-beta"), ready: true
```

The coordinator aggregates all seeds at once — see
[`../deploy/beta-coordinator.ps1`](../deploy/beta-coordinator.ps1) and
[Private-Beta-Coordinator-Guide.md](Private-Beta-Coordinator-Guide.md).

## 7. Seed failures must not stop the network

The beta is a mesh, not a hub. If one seed dies:

- Testers already connected keep peering with each other and any live seed.
- New testers still bootstrap from the remaining seeds (each config lists all
  the others).
- The node bootstrap loop backs off and retries dead seeds without blocking
  startup (Phase 59), so a dead seed never wedges a joining node.

Operational response: restart the failed seed (the service does this
automatically), and if a seed host is lost, stand up a replacement on a new
host and update the distributed seed list. To rotate seeds for access control,
see [Private-Beta-Security.md](Private-Beta-Security.md) → *Access rotation*.
