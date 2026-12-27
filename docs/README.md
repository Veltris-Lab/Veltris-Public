# Veltris Documentation

Canonical index for Veltris (VLTR) docs. Some pages are concise **canonical
entries that link to an authoritative spec** to avoid duplicating large documents.

> **Status:** experimental, pre-release software. **The public testnet is
> being prepared; there is no mainnet.** No independent external audit has
> occurred. See the [README](../README.md#current-status) and
> [../KNOWN-LIMITATIONS.md](../KNOWN-LIMITATIONS.md).
>
> **To mine VLTR, read [Mine VLTR](testnet/Mine-VLTR.md).** Pages marked
> *Legacy — not the public mining release* describe the earlier prototype stack
> and must not be followed for the public testnet.
>
> Commit hashes and tags cited in historical documents refer to the project's
> private development history; the public source is a clean snapshot without
> it, so they are not expected to exist in a public clone. A few documents
> also name private operational records that the public source leaves out
> ([`scripts/public-snapshot.exclude`](../scripts/public-snapshot.exclude));
> they are marked as such where they are mentioned.

## Two stacks — read the right documents

| | current node stack | earlier prototype stack |
|---|---|---|
| binaries | `veltris-node`, `veltris-faucet`, `veltris-ops` | `veltris`, `node`, `miner`, `gpu-miner`, `pool`, `faucet`, `wallet_gen`, `devnet`, … |
| network | `veltris-public-testnet-1` (being prepared), `veltris-private-testnet-1` (development fixture) | `devnet`, `beta`, SHA-256 `testnet` |
| status | the public mining release | kept for research and test harnesses |
| documents | [`testnet/`](testnet/), [`release/`](release/), [`consensus/`](consensus/) | most pages directly in this directory |

**For the current node, start with:**
[Mine VLTR](testnet/Mine-VLTR.md) ·
[Public-Testnet-Guide](testnet/Public-Testnet-Guide.md) ·
[Node-Operator-Guide](testnet/Node-Operator-Guide.md) ·
[Deployment-Guide](testnet/Deployment-Guide.md) ·
[CLI-Reference](testnet/CLI-Reference.md) ·
[Troubleshooting](testnet/Troubleshooting.md) ·
[Runbooks](testnet/Runbooks.md) ·
[Faucet-Operations](testnet/Faucet-Operations.md) ·
[Static-Bootstrap-Policy](testnet/Static-Bootstrap-Policy.md) ·
[Economic-Consensus-v1](consensus/Economic-Consensus-v1.md).

**Releases and publication:**
[Release-Verification](Release-Verification.md) ·
[Reproducible-Builds](release/Reproducible-Builds.md) ·
[Release-Authentication](release/Release-Authentication.md) ·
[Public-Snapshot](release/Public-Snapshot.md) ·
[Phase-127-Plan](release/Phase-127-Plan.md) ·
[Security policy](../SECURITY.md).

Many engineering records below cite commit hashes. They refer to the project's
private development history, which is not published (see
[Public-Snapshot](release/Public-Snapshot.md) §1), so they will not resolve in
the public repository.

The rest of this index is the historical catalogue, most of it for the
prototype stack.

## Start here (prototype stack)
- [New-User-Guide](New-User-Guide.md) — zero-to-mining with the `veltris` launcher
- [Getting-Started](Getting-Started.md) — clone → build → test → devnet → mine
- [Architecture](Architecture.md) — components and how they fit together
- [FAQ](FAQ.md) · [Troubleshooting](Troubleshooting.md)

## Pre-genesis consensus decisions
- [Network-Consensus-Configuration](Network-Consensus-Configuration.md) — per-network PoW/genesis/difficulty, verified from code
- [G-01-PoW-Decision](G-01-PoW-Decision.md) — **BINDING: mainnet PoW is VeltrisHash** (Phase 86A)
- [Mainnet-PoW-Decision](Mainnet-PoW-Decision.md) — SHA-256 vs VeltrisHash vs staged transition (superseded by the decision record)
- [PoW-Verification-Report](PoW-Verification-Report.md) — what was executed vs only inspected
- [PoW-Inventory](PoW-Inventory.md) — every hashing/mining/selection path, traced from code
- [PoW-Benchmarks](PoW-Benchmarks.md) — SHA-256 vs VeltrisHash, CPU and GPU, measured
- [VeltrisHash-Go-NoGo](VeltrisHash-Go-NoGo.md) — final pre-genesis PoW recommendation
- [Difficulty-Inventory](Difficulty-Inventory.md) — every difficulty encode/compare/retarget path
- [Current-Difficulty-Mathematics](Current-Difficulty-Mathematics.md) — exact current maths + finding T-1
- [Difficulty-Go-NoGo](Difficulty-Go-NoGo.md) — G-07 recommendation (blocked on timestamp rules)
- [Timestamp-Inventory](Timestamp-Inventory.md) — every timestamp site, classified; findings TS-1…TS-4
- [Timestamp-Consensus-Survey](Timestamp-Consensus-Survey.md) — how 7 PoW chains bound timestamps
- [Timestamp-Candidate-Designs](Timestamp-Candidate-Designs.md) — rule packages A, B, C in full
- [Timestamp-Attack-Analysis](Timestamp-Attack-Analysis.md) — 11 attacks scored per package
- [Timestamp-Launch-Simulation](Timestamp-Launch-Simulation.md) — measured rejection + manipulation rates
- [Timestamp-Go-NoGo](Timestamp-Go-NoGo.md) — G-03 recommendation + dependency graph
- [Difficulty-Mathematics](Difficulty-Mathematics.md) — formal spec of the recommended target/work/retarget
- [Target-Representation](Target-Representation.md) — compact target vs the alternatives
- [Retarget-Algorithm-Selection](Retarget-Algorithm-Selection.md) — ASERT vs LWMA/DigiShield/Bitcoin/EMA, measured
- [Difficulty-Parameter-Search](Difficulty-Parameter-Search.md) — half-life, participation sweep, bootstrap
- [Emission-Accuracy](Emission-Accuracy.md) — halving/supply accuracy under the recommendation
- [Consensus-Package-Recommendation](Consensus-Package-Recommendation.md) — the complete package + genesis target
- [Genesis-Consensus-Freeze](Genesis-Consensus-Freeze.md) — every remaining consensus decision, DONE/OPEN/BLOCKED
- [Signature-Domain-Separation](Signature-Domain-Separation.md) — cross-network replay exposure and options
- [Fork-Activation-Design](Fork-Activation-Design.md) — minimal rule-activation mechanism
- [Fork-Activation-Implementation](Fork-Activation-Implementation.md) — the implemented framework (inert; activates nothing)
- [Genesis-Time-Decisions](Genesis-Time-Decisions.md) — what must be decided before genesis
- [Consensus-Decision-Dependencies](Consensus-Decision-Dependencies.md) — decision ordering
- [Pre-Genesis-Implementation-Plans](Pre-Genesis-Implementation-Plans.md) — plans, not implementations
- [Pre-Genesis-Decision-Report](Pre-Genesis-Decision-Report.md) — recommendations and approval gates

## Consensus specification (draft, conditionally frozen at v1.1)
- [Veltris-Consensus-Spec-v1.1](Veltris-Consensus-Spec-v1.1.md) — **current** normative RFC (v1 + errata E-1/E-2/E-3)
- [Consensus-Spec-Errata-v1.1](Consensus-Spec-Errata-v1.1.md) — the three errata + freeze review
- [Consensus-Implementation-Plan](Consensus-Implementation-Plan.md) — build order (no code)
- [Consensus-Readiness-Review](Consensus-Readiness-Review.md) — Phase 85 go/no-go: **Go** (G-01 now decided — see decision record)
- [Consensus-Implementation-Risk-Register](Consensus-Implementation-Risk-Register.md) — 17 risks, likelihood/impact/mitigation/tests
- [Independent-Consensus-Ratification](Independent-Consensus-Ratification.md) — Phase 84D: 73/73 vectors, 42/42 edges, independent impl
- [Veltris-Consensus-Spec-v1](Veltris-Consensus-Spec-v1.md) — superseded by v1.1; kept for provenance
- [Veltris-Consensus-Vectors-v1](Veltris-Consensus-Vectors-v1.md) — generated conformance fixtures (unchanged by v1.1)
- [Consensus-Spec-Cross-Language-Audit](Consensus-Spec-Cross-Language-Audit.md) — 14 ambiguities, Rust/C++/Go/Python

## Governance & readiness
- [Protocol-Governance](Protocol-Governance.md) — every deferred protocol/consensus decision (G-01…G-17)
- [Protocol-Decisions](Protocol-Decisions.md) — option matrix and recommendations per decision
- [Architecture-Decisions](Architecture-Decisions.md) — why the current design (ADR-01…ADR-13)
- [Wallet-Encryption-Design](wallet/Wallet-Encryption-Design.md) — M-13 design decision for encrypting `wallet.vwlt` (not implemented; M-13 unmet)
- [Technical-Debt](Technical-Debt.md) — full debt register by area
- [Public-Testnet-Scorecard](Public-Testnet-Scorecard.md) — category-by-category go/no-go
- [Mainnet-Criteria](Mainnet-Criteria.md) — the 31 mandatory pre-mainnet requirements
- [Project-Roadmap-Review](Project-Roadmap-Review.md) — Phases 1–78 retrospective

## Adversarial robustness
- [Adversarial-Threat-Model](Adversarial-Threat-Model.md) — attack/failure sources, protections, residual risk
- [Panic-Crash-Audit](Panic-Crash-Audit.md) — every abort path, classified by reachability
- [Resource-Exhaustion-Audit](Resource-Exhaustion-Audit.md) — untrusted-input paths, caps, worst cases
- [Fuzzing-Plan](Fuzzing-Plan.md) — fuzz/property assessment and targets
- [Adversarial-Robustness-Report](Adversarial-Robustness-Report.md) — findings, tests, blockers

## Consensus lockdown
- [Consensus-Surface-Shipping](Consensus-Surface-Shipping.md) — **the consensus rules this node actually enforces.** Start here
- [Consensus-Surface](Consensus-Surface.md) — the RETIRED PROTOTYPE surface, kept for history. Not what runs
- [Consensus-Test-Matrix](Consensus-Test-Matrix.md) — rule → test map (locked / indirect / gap / ambiguous / N/A)
- [Consensus-Constants](Consensus-Constants.md) — consensus-sensitive constants and what pins them
- [Consensus-Lockdown-Report](Consensus-Lockdown-Report.md) — findings, determinism audit, risk matrix

## Protocol & consensus
- [Consensus](Consensus.md) — PoW, difficulty, supply, validation rules
- [VeltrisHash](VeltrisHash.md) — the memory-hard proof-of-work
- [Networks](Networks.md) — devnet / beta / testnet / mainnet parameters

## Running & operating
- [Run-a-Node](Run-a-Node.md) · [Public-Testnet](Public-Testnet.md)
- [Networks](Networks.md) · [Release-Verification](Release-Verification.md)

## Public testnet operations
- [Testnet-Operations](Testnet-Operations.md) — operator manual: config, node roles, upgrades, incidents
- [Public-Testnet-Checklist](Public-Testnet-Checklist.md) — go/no-go before opening the network
- [Faucet-Design](Faucet-Design.md) — testnet faucet API, abuse prevention, captcha, logging
- [Monitoring](Monitoring.md) — health/peers/sync/disk/CPU/mem/height + recommended stack
- [Backup-Recovery](Backup-Recovery.md) — wallet backup/restore, node migration, storage recovery, upgrades

## Independent validation (private beta)
- [Independent-Test-Plan](Independent-Test-Plan.md) — purpose, requirements, success criteria
- [E2E-Validation](E2E-Validation.md) — download → verify → mine → send → restart → verify
- [Beta-Metrics](Beta-Metrics.md) — timings + resource usage a tester collects
- [Tester-Feedback](Tester-Feedback.md) — the feedback form
- [BUG-TRIAGE](BUG-TRIAGE.md) — severity + type classification and response priority
- [Private-Beta-Readiness](Private-Beta-Readiness.md) — Go / No-Go for the exercise

## Private beta & fair launch
- [Private-Beta](Private-Beta.md) — invitation-only mining beta (overview)
- [Private-Beta-Tester-Guide](Private-Beta-Tester-Guide.md) · [Private-Beta-Coordinator-Guide](Private-Beta-Coordinator-Guide.md) · [Private-Beta-Security](Private-Beta-Security.md)
- [Beta-Seed-Deployment](Beta-Seed-Deployment.md) — deploy the 3 private seeds
- [Beta-Exercise-Plan](Beta-Exercise-Plan.md) · [Beta-Triage-Policy](Beta-Triage-Policy.md) · [Beta-Telemetry-Privacy](Beta-Telemetry-Privacy.md)
- [Fair-Launch-Policy](Fair-Launch-Policy.md) — no premine, no privileged keys, fresh mainnet genesis
- [Genesis-Ceremony-Template](Genesis-Ceremony-Template.md) — future public-launch template (not a launch)

## Mining (prototype stack; the current node mines on the CPU only)
- [Mining](Mining.md) — CPU, GPU, and pool overview
- [GPU-Miner](GPU-Miner.md) — CUDA build, verify, benchmark
- [Pool](Pool.md) — run and mine against a pool

## Integrating
- [RPC](RPC.md) · [API-Reference](API-Reference.md) · [Metrics-Reference](Metrics-Reference.md)
- [Wallet](Wallet.md) · [Wallet-Integration-Guide](Wallet-Integration-Guide.md)
- [Exchange-Integration-Guide](Exchange-Integration-Guide.md)

## Storage
- [Storage-v1](Storage-v1.md) — legacy `chain.json` store
- [Storage-v2](Storage-v2.md) — default append-only, crash-safe store
- [Storage-Migration](Storage-Migration.md) — migrate/rollback

## Build & deploy
- [Build-Windows](Build-Windows.md) · [Build-Linux](Build-Linux.md) · [Docker](Docker.md)

## Quality & security
- [Testing](Testing.md) — run every test & simulation harness
- [Core-Code-Audit](Core-Code-Audit.md) — deep per-module defect review + risk matrix
- [Size-Boundary-Map](Size-Boundary-Map.md) — every size limit, its class, and where it is enforced
- [Cap-Mismatch-Reproduction](Cap-Mismatch-Reproduction.md) — measured transport/storage mismatch + findings
- [Operational-Size-Policy](Operational-Size-Policy.md) — the shared operational bound and why it is not consensus
- [Storage-Transport-Cap-Alignment](Storage-Transport-Cap-Alignment.md) — outcome, sync audit, findings status
- [Phase82-Reconciliation](Phase82-Reconciliation.md) — how 82A–82C changed the original plan
- [Durable-Commit-Model](Durable-Commit-Model.md) — what "committed" means and what stays invisible until it
- [Durable-Commit-Ordering](Durable-Commit-Ordering.md) — persist-before-visible commit ordering
- [Storage-V2-Commit-Protocol](Storage-V2-Commit-Protocol.md) — traced v2 ordering, sync behavior, authority model
- [Storage-V2-Crash-Matrix](Storage-V2-Crash-Matrix.md) — outcome at every v2 commit crash point
- [Storage-V2-Atomicity-Decision](Storage-V2-Atomicity-Decision.md) — options weighed and the model chosen
- [Storage-V2-Atomic-Recovery](Storage-V2-Atomic-Recovery.md) — commit marker authority + uncommitted-tail recovery
- [Filesystem-Durability](Filesystem-Durability.md) — guarantees, non-guarantees, operator recommendations
- [Filesystem-Durability-Audit](Filesystem-Durability-Audit.md) — per-call, per-platform, per-filesystem evidence
- [Benchmarks](Benchmarks.md) — expected startup/sync/mining rates + hardware
- [Fuzzing](Fuzzing.md)
- [Security-Model](Security-Model.md) · [Threat-Model](Threat-Model.md)

## Release candidate
- [Release-Freeze](Release-Freeze.md) — frozen surfaces + permitted changes
- [Release-Readiness-Checklist](Release-Readiness-Checklist.md) — beta / testnet / mainnet gates
- [Known-Issues](Known-Issues.md) — categorized, with workaround/impact/fix
- [RC-Soak-Plan](RC-Soak-Plan.md) — the 72-hour certification soak

## Beta operations
- [Seed-Operator-Handbook](Seed-Operator-Handbook.md) — install/update/backup/recovery/incident
- [Operations-Checklist](Operations-Checklist.md) — daily/weekly/monthly/release/incident runbooks
- Seed deployment dirs: [`deploy/beta-seed-1..3/`](../deploy/); monitor: [`deploy/beta-monitor.ps1`](../deploy/beta-monitor.ps1)

## Tester onboarding
- [New-User-Guide](New-User-Guide.md) — beginner walkthrough of the `veltris` launcher
- [Private-Beta-Acknowledgment](Private-Beta-Acknowledgment.md) — terms every tester accepts
- [First-Week-Beta-Plan](First-Week-Beta-Plan.md) — 7-day plan with acceptance criteria
- [First-Private-Beta-Checklist](First-Private-Beta-Checklist.md) — coordinator go-live + interim seeds
- [GPU-Validation-Form](GPU-Validation-Form.md) — non-identifying GPU results ([`deploy/gpu-validation.ps1`](../deploy/gpu-validation.ps1))

## Community & process
- [Community](Community.md) — discussions, labels, triage
- [Governance](../GOVERNANCE.md) · [Roadmap](../ROADMAP.md)
- [Release-Process](Release-Process.md)

## Reference specs (authoritative, may be lengthy)
- [VeltrisHash-v1](VeltrisHash-v1.md) — full hash specification
- [Storage-v2-Design](Storage-v2-Design.md) · [Storage-Migration-Plan](Storage-Migration-Plan.md)
- [GPU-Miner-Design](GPU-Miner-Design.md) · [GPU-Miner-Build](GPU-Miner-Build.md)
- [Testnet-Genesis](Testnet-Genesis.md) · [Public-Testnet-Launch-Checklist](Public-Testnet-Launch-Checklist.md)
