# First Private Beta — Coordinator Checklist

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The go-live checklist for the coordinator of the invitation-only Veltris beta.
Work top to bottom before inviting the first testers, then use the runbooks for
day-to-day operation. Pairs with
[Private-Beta-Coordinator-Guide.md](Private-Beta-Coordinator-Guide.md),
[Seed-Operator-Handbook.md](Seed-Operator-Handbook.md), and
[Operations-Checklist.md](Operations-Checklist.md).

---

## Seed readiness

- [ ] At least one reachable beta seed running (`network = beta`, non-mining,
      `ready: true`) — see interim strategy below until 3 VPS hosts exist.
- [ ] Seed P2P port open; RPC/explorer on localhost only.
- [ ] Seed genesis hash recorded and matches the RC notes
      (`00e0a94c…805f8`) for distribution to testers.
- [ ] Monitoring reachable (`health-check.ps1` / `beta-monitor.ps1` via tunnels).

### Interim private-seed strategy (TEMPORARY)

Until three independent VPS seed hosts exist, run a minimal, safe topology:

- **One coordinator-hosted seed** (the primary bootstrap node).
- **One backup seed hosted by a trusted tester** (a second always-on node).
- **Direct peer addresses distributed out of band** — testers may also `--boot`
  directly to each other's `host:port` when seeds are sparse.
- **Private-repo collaborators only** — access is limited to invited GitHub
  collaborators on the private repository.

> This interim topology is **temporary** and **not suitable for a public
> network**. It has minimal redundancy (a two-seed mesh) and relies on
> out-of-band trust. Move to three independent VPS seeds
> ([Beta-Seed-Deployment.md](Beta-Seed-Deployment.md)) before any public step.

## Release + checksum verification

- [ ] Beta bundle built with `package --beta`; `manifest.json` `private_beta: true`.
- [ ] `SHA256SUMS.txt` recorded; coordinator re-verified 10/10 locally.
- [ ] RC notes ([../BETA-RC1-RELEASE-NOTES.md](../BETA-RC1-RELEASE-NOTES.md)),
      [Known-Issues.md](Known-Issues.md), and the fair-launch policy included.

## Tester access

- [ ] 5–20 trusted testers selected (mixed GPUs; ≥1 independent pool operator).
- [ ] Invitation labels assigned in the roster (`deploy/tester-roster.example.csv`
      → local, non-committed copy).
- [ ] Each tester added as a **private-repo collaborator** (if using the private
      pre-release) or sent the bundle out of band.
- [ ] Seed addresses + genesis hash distributed **separately** from binaries.
- [ ] **Acknowledgment received** from each tester
      ([Private-Beta-Acknowledgment.md](Private-Beta-Acknowledgment.md)).

## Monitoring

- [ ] `beta-monitor.ps1` shows all seeds up, ready, on `veltris-beta`, converged.
- [ ] Alert path defined for a node going down or diverging.

## Backups

- [ ] Baseline backup of each seed taken (`backup.ps1`) and a restore spot-checked.
- [ ] Wallet backups stored separately + encrypted.

## Incident contacts

- [ ] Private channel established; coordinator + backup contact identified.
- [ ] Escalation path for a **critical** finding (pauses new-tester onboarding).

## Package leak response

- [ ] Confirm what leaked (binaries and/or seed list). Binaries carry no secrets
      or privileged keys, so no key compromise.
- [ ] Rotate seed endpoints (retire old, distribute new to remaining testers).
- [ ] If broad, roll a fresh beta genesis (`deploy/beta-reset.ps1`) and
      redistribute. Record the incident (no PII).

## Version mismatch response

- [ ] Coordinator monitor shows version distribution; identify stragglers.
- [ ] Re-send correct binaries + checksums; testers verify and re-launch.
- [ ] If a version changes the beta genesis/identity, treat as a **beta reset**
      (new data dir).

## Chain reset procedure

- [ ] Announce the reset window to testers.
- [ ] Stop nodes; run `deploy/beta-reset.ps1` (archives data, keeps logs without
      secrets, verifies cross-network rejection). **No mainnet genesis generated.**
- [ ] Restart seeds on the fresh chain; testers wipe their data dirs and re-sync.

## Stop-beta procedure

- [ ] Announce the wind-down.
- [ ] Stop miners/pools, then nodes (graceful).
- [ ] Archive final chain data + sanitized logs; preserve reports (no wallet data).
- [ ] Confirm no mainnet genesis was created; beta balances are not exported.

## Final report procedure

- [ ] Collect testers' sanitized final reports (by invitation label).
- [ ] Compile the beta report (participation, results, stability, findings,
      hardware compatibility, fixes required) — template in
      [Private-Beta.md](Private-Beta.md) §9.
- [ ] Do not publish personal info or wallet addresses without consent.
- [ ] Gate the next stage on **zero open critical/high**.
