# Private Beta — Independent Validation Readiness

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

A focused **Go / No-Go** review for handing the private-beta build to
**independent testers** who will validate it using only the documentation
([Independent-Test-Plan.md](Independent-Test-Plan.md) /
[E2E-Validation.md](E2E-Validation.md)). For the full engineering readiness detail
see ../PRIVATE-BETA-READINESS.md (a private development record, not part of the public source) and
../RC-STATUS-REPORT.md (a private development record, not part of the public source).

Build under review: **`v0.1.37-beta-rc3`** (Windows x86_64, `beta` network).

---

## Completed

- **Software** — RC3 built, packaged, and checksum-verified; 11 shipped binaries
  including the `veltris` launcher. `manifest.json` pins version + commit and
  states `mainnet_launchable: false`.
- **Independent-tester path** — a zero-knowledge user can install, run `doctor`,
  start a node, connect to beta, sync, mine, create a wallet, send a transaction,
  restart, recover, and verify balances using only the docs
  ([New-User-Guide.md](New-User-Guide.md) + [E2E-Validation.md](E2E-Validation.md)).
- **Docs for the exercise** — test plan, E2E checklist, bug classification
  ([BUG-TRIAGE.md](BUG-TRIAGE.md)), feedback form ([Tester-Feedback.md](Tester-Feedback.md)),
  and metrics ([Beta-Metrics.md](Beta-Metrics.md)) are in place; troubleshooting,
  backup/recovery, benchmarks, and monitoring guides exist.
- **Correctness & safety** — full test suite green; adversarial attack-sim, fuzz
  smoke, multi-node net-sim, and a live 3-node beta smoke pass. Audit finding
  **M-1 fixed** (bounded inbound connections). Private keys are redacted from logs
  and never printed.
- **Dry-run audit** — every required E2E step is covered by the docs; the one
  external dependency (beta seed addresses) is documented; the previously
  undocumented "send a transaction" flow is now in the E2E checklist.

## Remaining

- **Run the exercise** — actually put the build in front of ≥1 independent tester
  and collect [Tester-Feedback.md](Tester-Feedback.md) + [Beta-Metrics.md](Beta-Metrics.md).
- **Beta seed availability** — the invite-only seeds must be online and published
  in `PRIVATE-BETA-INSTRUCTIONS.md` for the test window (not auto-embedded).
- **72-hour certification soak** — a **pre-mainnet** gate, still incomplete; not a
  blocker for private-beta validation but tracked.
- **Cross-platform** — Linux/Docker are provided but unvalidated; the exercise is
  Windows-only for now.
- **Explorer/faucet convenience** — a public read-only explorer and a running
  faucet are *nice-to-have* for testers, not required to validate the core loop.

## Known risks

- **M-2 (block-timestamp bounds) open** — bounded difficulty time-warp; cannot
  forge coins/PoW/signatures. Acceptable for an isolated beta; deferred to a
  coordinated consensus upgrade ([../SECURITY-AUDIT.md](../SECURITY-AUDIT.md)).
- **Single platform** — findings will only cover Windows.
- **No external audit** — the software is not independently audited; do not
  represent it as such.
- **Seed dependency** — if the beta seeds are down, testers can't connect; keep
  ≥2 seeds up for the window.
- **Small-sample results** — a handful of testers won't surface rare/long-run
  issues; treat green results as necessary, not sufficient.

## Go / No-Go recommendation

**GO for independent private-beta validation**, conditional on:

1. ≥ 2 beta seeds online and their addresses in `PRIVATE-BETA-INSTRUCTIONS.md`.
2. Testers receive the verified RC3 package + the docs in
   [Independent-Test-Plan.md#requirements](Independent-Test-Plan.md#requirements).
3. A bug-reporting channel is live and testers are told to report security issues
   privately.

**NOT a go for**: public testnet opening, mainnet, or any real-value use — those
remain gated on the 72-hour soak, cross-platform validation, wider review, and the
[Public-Testnet-Checklist.md](Public-Testnet-Checklist.md) / mainnet readiness
review. Beta VLTR has no value and never converts to mainnet
([Fair-Launch-Policy.md](Fair-Launch-Policy.md)).

---

Re-run this review after the exercise: fold tester findings into
[BUG-TRIAGE.md](BUG-TRIAGE.md), fix any Critical/High before widening the invite,
and update Completed/Remaining accordingly.
