# Public Testnet — Go / No-Go Checklist

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The consolidated readiness checklist for **opening the public testnet** to
independent developers. This is the operator's single go/no-go page; it ties
together the release, network, seed, faucet, monitoring, and support pieces.

- For the detailed **build / network-parameter / resilience gates**, see
  [Public-Testnet-Launch-Checklist.md](Public-Testnet-Launch-Checklist.md) (not
  duplicated here).
- For day-to-day operation after launch, see
  [Testnet-Operations.md](Testnet-Operations.md).

**Do not announce the testnet until every MUST is checked.**

---

## The one-sentence bar

> An independent developer can **download** verified binaries, **join** the
> network from published seeds, **mine**, **send a transaction**, **restart**,
> **recover**, and **verify** the chain — **without contacting the maintainers**.

Run this end-to-end on a clean machine as the final gate ([§7](#7-independent-dry-run-must)).

## 1. Release & verification (MUST)

- [ ] Clean `cargo build --release` on the pinned toolchain; `cargo test` green.
- [ ] `package` produced the bundle with all binaries, `SHA256SUMS.txt`, and
      `manifest.json`; **checksums verified on a second machine**.
- [ ] `manifest.json`: correct `version`/`git_commit`/`build_date`,
      `protocol_version`, and **`mainnet_launchable: false`**.
- [ ] Binaries published where developers can fetch them, checksums alongside.
- [ ] Detail: [Public-Testnet-Launch-Checklist.md](Public-Testnet-Launch-Checklist.md) §A–B, E.

## 2. Network parameters frozen (MUST)

- [ ] Testnet `chain_id` (`veltris-testnet`), `network_magic` (`0x564C5454`),
      `genesis_hash`, `protocol_version` final and matching `manifest.json`.
- [ ] Genesis identical across independent nodes (compare `/health.genesis_hash`).
- [ ] PoW (SHA-256) + difficulty schedule documented in [Networks.md](Networks.md).

## 3. Seed infrastructure (MUST)

- [ ] **≥ 2 seed nodes** on stable hosts/DNS, run headless as services.
- [ ] Seed **P2P port (9433) open**; RPC/explorer **not** exposed.
- [ ] Seed addresses published and placed in
      [`testnet.example.toml`](../testnet.example.toml).
- [ ] A fresh node with only the seeds reaches `≥1 reachable, ≥1 peer learned` and
      syncs to tip; `/ready` returns 200 on the seeds.
- [ ] Roles, hardware, firewall, and uptime per
      [Testnet-Operations.md](Testnet-Operations.md#2-node-roles) and
      [Seed-Operator-Handbook.md](Seed-Operator-Handbook.md).

## 4. Explorer (SHOULD)

- [ ] A read-only public explorer instance on a well-synced node, behind a reverse
      proxy (explorer port only; **never** RPC or `/wallet`).
- [ ] Block / transaction / address / balance pages verified against a peer's view.
- [ ] Readiness audit reviewed:
      [Testnet-Operations.md](Testnet-Operations.md#3-explorer-readiness-audit).

## 5. Faucet (SHOULD)

- [ ] A funded, always-synced funding node (RPC kept local).
- [ ] `faucet serve` behind a TLS reverse proxy with an edge rate limit.
- [ ] Cooldowns / `--max-payout` / `--daily-budget` set for funding capacity.
- [ ] A CAPTCHA provider wired and enabled (`/status` shows `captcha_enabled:true`).
- [ ] Design + operation: [Faucet-Design.md](Faucet-Design.md).

## 6. Monitoring & operations (MUST)

- [ ] Node health, peer count, sync/height, disk, CPU, memory monitored; alerts
      for node-down / no-peers / chain-stalled. Stack + signals:
      [Monitoring.md](Monitoring.md).
- [ ] Backup/restore, migration, and recovery rehearsed:
      [Backup-Recovery.md](Backup-Recovery.md).
- [ ] Upgrade / rolling-restart / incident-response runbooks reviewed:
      [Testnet-Operations.md](Testnet-Operations.md).

## 7. Independent dry-run (MUST)

On a **clean machine**, with only the published binaries + docs (no maintainer
help), complete the full loop:

- [ ] Download binaries and **verify checksums**.
- [ ] Generate a wallet; start a node from **published seeds**; reach tip and
      `/ready` 200.
- [ ] Mine at least one block (CPU), and/or request coins from the faucet.
- [ ] **Send a transaction**; see it confirm in a mined block and in the explorer.
- [ ] **Restart** the node; confirm it resumes from the same data dir.
- [ ] **Recover:** kill the node, restart, confirm index/metadata rebuild; restore
      the wallet from backup on a second machine and see the balance.
- [ ] **Verify** the chain: `/health` `genesis_hash`/`chain_id` match the network;
      height + chain work agree with a peer.

## 8. Support & safety (MUST)

- [ ] Bug-reporting channel documented; issue templates live.
- [ ] Security reporting is **private** ([../SECURITY.md](../SECURITY.md)); never a
      public issue.
- [ ] Prominent warnings: testnet VLTR has **no value**; never share keys; keep RPC
      local; `--network mainnet` is refused.
- [ ] [Troubleshooting.md](Troubleshooting.md), [FAQ.md](FAQ.md),
      [New-User-Guide.md](New-User-Guide.md), and [Benchmarks.md](Benchmarks.md)
      published.

## 9. Out of scope (confirm)

- [ ] **Mainnet remains not launchable** (`--network mainnet` refused).
- [ ] No real-value coins, exchanges, or bridges implied anywhere.
- [ ] Fair-launch stance intact: testnet coins never convert to mainnet
      ([Fair-Launch-Policy.md](Fair-Launch-Policy.md)).

---

### Known remaining blockers (fill in before launch)

1. Real seed-node hosts + DNS provisioned (templates only today).
2. Public explorer + faucet instances deployed and hardened.
3. Monitoring/alerting stack stood up against the live seeds.
4. GPU miner hardware-validation is environment-dependent (else document
   CPU-fallback only).
5. Reproducible builds are toolchain-pinned, not bit-for-bit (MSVC linker).
