# Veltris Public Testnet — Launch Checklist

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

Work through this before inviting outside operators and miners.

## Pre-launch (maintainers)
- [ ] Binaries built for each target platform and checksummed (`SHA256SUMS.txt`).
- [ ] `manifest.json` reviewed (network params, storage format versions).
- [ ] Genesis parameters frozen and published (see `docs/Testnet-Genesis.md`).
- [ ] Seed nodes deployed with stable public P2P addresses (and/or DNS seed names).
- [ ] At least one faucet deployed with sane cooldowns + daily budget.
- [ ] `docs/` reviewed: Operator, Mining, Wallet, Exchange, API, Metrics,
      Troubleshooting, Docker.
- [ ] Full validation battery green (build, test, attack-sim, fuzz, net-sim,
      stress ≥2000, gpu-verify).
- [ ] Deployment assets (`deploy/`) smoke-tested on the target OS **(Docker/Linux
      must be built and run on a real Linux host — they are unvalidated here).**

## Operator quick-start (published to operators)
- [ ] Download binaries; verify checksums.
- [ ] `wallet_gen --out wallet.json`; back it up.
- [ ] Start node with `--network testnet --seeds <seeds>`.
- [ ] Confirm `GET /ready` == 200 and `GET /bootstrap` shows reachable seeds.
- [ ] (Optional) attach a miner; confirm blocks via `GET /blocks/recent`.

## Security
- [ ] RPC/explorer bound to `127.0.0.1` (default); no public `POST /wallet/send`.
- [ ] Reverse proxy (TLS + auth + rate limit) in front of any public endpoint.
- [ ] Faucet CAPTCHA/anti-abuse considered for a public faucet.

## Observability
- [ ] Prometheus scraping `GET /metrics` for each node.
- [ ] Alerts: node down, zero peers, stalled height (see `docs/Metrics-Reference.md`).

## Constraints (must remain true)
- [ ] No consensus / PoW / difficulty / supply / wallet / serialization / P2P
      protocol change in this release.
- [ ] Storage v1 remains the default (v2 is opt-in until its certification gate).
- [ ] **Mainnet is NOT launched.**
