# Docker & Deployment

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Deployment assets live in [`../deploy/`](../deploy). The canonical guide is
**[Docker-Deployment.md](Docker-Deployment.md)**.

> **Validation status:** the Dockerfile, docker-compose, systemd unit, and start
> scripts are provided as reviewed templates but were **not built or run by the
> maintainers** (no Docker/Linux in the build environment). Build and smoke-test
> on your target platform. The Windows binaries and CPU test suite *are* validated.

```bash
docker build -f deploy/Dockerfile -t veltris/node:testnet .
docker compose -f deploy/docker-compose.yml up -d
```
