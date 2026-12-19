# Public-testnet seed configurations — DRAFT

`seed-1.toml`, `seed-2.toml` and `seed-3.toml` are the configurations for the
three public-testnet seed nodes. They are **drafts**:

- the ports (29444 / 29445 / 29446) were approved on 2026-10-14;
- the peer addresses are reserved documentation IPs (192.0.2.11, 198.51.100.12,
  203.0.113.13) that reach nobody and must be replaced with the real seeds;
- `veltris-node` refuses `veltris-public-testnet-1` until the launch lock is
  lifted, so none of this can be activated by accident.

Each file is `deploy/testnet/config/node.seed.toml` with only the network, the
ports and the seed mesh changed. Deployment steps and hosting requirements:
[docs/release/Public-Testnet-Seed-Deployment.md](../../docs/release/Public-Testnet-Seed-Deployment.md).
