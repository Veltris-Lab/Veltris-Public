# Veltris Docker & Deployment

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Deployment assets live in [`deploy/`](../deploy): a `Dockerfile`,
`docker-compose.yml`, a `veltris-node.service` systemd unit, and
`start-node`/`start-faucet` scripts (Bash + PowerShell).

> **Validation status.** These assets are provided as templates. They were
> **authored and reviewed but not built or run in this environment** (no Docker
> or Linux toolchain was available here). Build and smoke-test them on your
> target platform before production use. The Windows binaries and the CPU test
> suite *were* built and tested.

## Docker

The image builds the **CPU** binaries (`node`, `wallet_gen`, `miner`, `pool`,
`faucet`) via a multi-stage Rust build with `VELTRIS_DISABLE_CUDA=1`. GPU mining
requires building `gpu-miner` on a CUDA host (see
[GPU-Miner-Build.md](GPU-Miner-Build.md)).

```bash
# Build
docker build -f deploy/Dockerfile -t veltris/node:testnet .

# Run a single node (persist data in a named volume)
docker run -d --name veltris-node \
  -p 9700:9700 -p 127.0.0.1:9800:9800 -p 127.0.0.1:9801:9801 \
  -v veltris-data:/data \
  veltris/node:testnet

# Smoke test
curl -s http://127.0.0.1:9800/ready
curl -s http://127.0.0.1:9800/metrics | head
```

### docker-compose

```bash
docker compose -f deploy/docker-compose.yml up -d
docker compose -f deploy/docker-compose.yml logs -f node
```
The compose file publishes only the P2P port publicly; RPC/explorer bind to
`127.0.0.1`. It includes a `/ready` healthcheck.

> **Never publish the RPC port (9800) to the internet.** `POST /wallet/send`
> spends the node wallet. Expose only read-only endpoints, behind a TLS reverse
> proxy with auth and rate limiting.

## systemd (Linux, bare metal)

```bash
sudo cp deploy/veltris-node.service /etc/systemd/system/
sudo useradd -r -s /usr/sbin/nologin veltris
sudo mkdir -p /var/lib/veltris && sudo chown veltris /var/lib/veltris
sudo cp target/release/node /usr/local/bin/node
sudo systemctl daemon-reload
sudo systemctl enable --now veltris-node
systemctl status veltris-node
```
The unit restarts on failure and applies standard hardening
(`NoNewPrivileges`, `ProtectSystem=strict`, `PrivateTmp`, a raised
`LimitNOFILE`).

## Startup scripts

```bash
VELTRIS_SEEDS=seedA:9700,seedB:9700 ./deploy/start-node.sh
./deploy/start-faucet.sh
```
```powershell
$env:VELTRIS_SEEDS = "seedA:9700,seedB:9700"; ./deploy/start-node.ps1
```
Both generate a wallet on first run and accept configuration via environment
variables (`VELTRIS_DATA`, `VELTRIS_NETWORK`, `VELTRIS_SEEDS`, …).

## Monitoring in production

Scrape `GET /metrics` with Prometheus (see
[Metrics-Reference.md](Metrics-Reference.md)) and alert on node down, zero
peers, and a stalled chain height. On Windows, pair with `windows_exporter` for
process RSS/handles; on Linux the node reports RSS directly.
