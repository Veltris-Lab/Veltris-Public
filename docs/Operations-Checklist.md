# Operations Checklist — Veltris Private Beta

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Operational cadence and runbooks for the beta seed fleet. Pairs with
[Seed-Operator-Handbook.md](Seed-Operator-Handbook.md). All monitoring is
RPC-only and non-sensitive ([Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md)).

---

## Daily

- [ ] Run the monitor over all seeds; confirm **all up**, all `ready`, all on
      `veltris-beta`, and heights converged.
- [ ] Check observed **restart count** did not spike; investigate any node that
      flapped.
- [ ] Confirm peers > 0 on each seed and blocks/hour is non-zero (miners active).
- [ ] Check disk free space on each seed host (`-Local` monitor / `Get-PSDrive`).
- [ ] Skim node logs for errors/warnings (sanitized).

## Weekly

- [ ] Take a **data-only backup** of each seed (`backup.ps1`); verify the zip
      opens and contains chain data (no wallet).
- [ ] Verify a backup **restores** on a scratch dir and loads to the same height
      (spot-check one seed).
- [ ] Review the coordinator's **version + storage-format distribution**;
      confirm all seeds on the current version.
- [ ] Review open beta issues against [Beta-Triage-Policy.md](Beta-Triage-Policy.md).
- [ ] Confirm RPC/explorer are still bound to localhost (no accidental exposure).

## Monthly

- [ ] Rotate/archive logs; confirm log-size caps and OS rotation are working.
- [ ] Test **seed replacement**: bring up a spare, sync it, retire it (drill).
- [ ] Review firewall rules and OS/security patches on each host.
- [ ] Verify wallet backups are present, encrypted, and stored separately.
- [ ] Re-run the **backup rehearsal** end-to-end (restore → identical
      chain/balances/supply/work).

## Release / upgrade

- [ ] Receive new binaries + checksums (private channel).
- [ ] **Backup** each seed's data before touching binaries.
- [ ] Verify checksums.
- [ ] Rolling upgrade: stop → replace `*.exe` (keep config + data) → start → confirm
      `ready` + expected version, **one seed at a time** so the mesh stays up.
- [ ] Watch version distribution roll forward; confirm heights still converge.

## Rollback (upgrade gone wrong)

- [ ] Stop the affected seed.
- [ ] Restore the pre-upgrade binaries (and, if a storage migration was involved,
      `migrate-storage --rollback`).
- [ ] Start; confirm the node resumes at the same height with identical
      chain/balances/supply/work.
- [ ] Record the failure; do not widen the beta until root-caused.

## Incident

- [ ] Detect (monitor alert / node down / divergence flag).
- [ ] Contain (isolate host if compromise suspected; peer bans are automatic).
- [ ] Recover (auto-restart / restore backup / replace host).
- [ ] For a leaked package/seed: rotate seed endpoints; consider a beta reset.
- [ ] Triage by severity; a **critical** finding pauses new-tester onboarding.
- [ ] Record (no wallet data / PII).

## Shutdown (planned)

- [ ] Stop miners/pool first, then the node (graceful; the node flushes on exit).
- [ ] For a full beta wind-down, use `deploy/beta-reset.ps1` (archives data,
      keeps logs without secrets, verifies cross-network rejection). It does
      **not** generate a mainnet genesis.

## Restart

- [ ] Start the node with the same `--config`; it resumes from disk at its last
      tip (index rebuilds automatically if needed).
- [ ] If restarting on the **same port** right after a kill, allow a few seconds
      for the OS to release the port (Known-Issues LOW-4).
- [ ] Confirm `ready=True` and peers reconnect.

## Pre-invite gate (once, before the first testers)

- [ ] 3 real seeds deployed on distinct hosts; placeholders filled; seed list
      distributed out of band.
- [ ] Monitoring + backups verified on all three.
- [ ] 72-hour RC soak completed ([RC-Soak-Plan.md](RC-Soak-Plan.md)).
- [ ] Real NVIDIA/CUDA GPU mining validated on tester hardware.
- [ ] Private pre-release tagged `v0.1.37-beta-rc1` (repo private) or out-of-band.
