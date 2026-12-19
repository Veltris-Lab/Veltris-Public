# Changelog

All notable changes to Veltris are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions use
`v0.x.y-testnet` (see [docs/Release-Process.md](docs/Release-Process.md)).

This project is pre-1.0 experimental testnet software; interfaces may change.
**No consensus, PoW, difficulty, supply, serialization, wallet, or P2P-protocol
change** is made without the process in [GOVERNANCE.md](GOVERNANCE.md).

## [Unreleased]

### Added
- GitHub public-repository preparation: root community files (README homepage,
  CONTRIBUTING, SECURITY, CODE_OF_CONDUCT, GOVERNANCE, SUPPORT, ROADMAP),
  reorganized `docs/` with a canonical index, issue/PR templates, CI workflows,
  and a release process.

### Changed / Fixed
- Repository hygiene: comprehensive `.gitignore` excluding wallets, node data,
  logs, reports, and build artifacts.

## Recent milestones (pre-publication)

> Condensed history of the major development milestones leading to the public
> testnet package. Full details live in `TESTNET-RELEASE-NOTES.md` and the docs.

### Public testnet ecosystem
- **Observability:** Prometheus `GET /metrics`, dashboard/data endpoints
  (`/network`, `/blocks/recent`, `/history/*`, `/mempool/stats`, `/hashrate`),
  bootstrap diagnostics (`/bootstrap`), and a `node status` operator command.
- **Faucet hardening:** per-address/per-IP cooldowns + daily budget, admin
  `/status`, abuse logging, and a disabled-by-default CAPTCHA abstraction.
- **Deployment:** Dockerfile, docker-compose, systemd unit, and start scripts
  under `deploy/` (provided; Linux/Docker not yet validated by maintainers).

### Storage
- **Storage v2** (append-only `blocks.dat`) — opt-in (`--storage-format v2`),
  crash-safe (atomic commits, torn-tail + corruption recovery), fork-choice
  authority over `blocks.dat`, single-writer lock, migrate/rollback tooling, and
  an 18-scenario fault-injection suite. **v1 remains the default**; the ≥24 h v2
  certification soak is **not yet complete**.

### Networking, mining, quality
- P2P sync (header-first, inventory gossip), peer scoring/bans, mempool anti-spam
  policy; CPU miner, mining pool, and a **CUDA GPU miner** proven bit-exact
  against frozen VeltrisHash vectors.
- Test & simulation harnesses: property tests, fuzzing (14 targets), `attack-sim`,
  `net-sim`, `stress`, `soak`, and `bench`.

[Unreleased]: https://github.com/Veltris-Lab/Veltris-Public/commits/main
