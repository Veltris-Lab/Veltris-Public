# Public Testnet Readiness Scorecard

Category-by-category assessment of readiness to open a **public testnet**. Each
category carries a status, the concrete evidence behind it, what remains, and a
Go / No-Go.

**No percentages are used.** A percentage would imply a precision this evidence
does not support. Status values are: **Ready** · **Ready with conditions** ·
**Not ready**.

This is about the **public testnet**, not mainnet — see
[Mainnet-Criteria.md](Mainnet-Criteria.md) for that bar.

---

## 1. Consensus

**Status: Ready with conditions**

**Scope — which consensus stack this assesses.** This section assesses the
**frozen economic consensus path**, the consensus carried by the shipped
`veltris-node` binary (`src/econ_node_cli.rs`). The **legacy** consensus stack
(`types.rs` / `chain.rs`) is a separate implementation with different rules, and
it is what [Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md) documents rule by rule.
The two must not be read as one surface: where they disagree, the frozen path is
what the public testnet runs.

**Evidence — legacy surface (Phases 76–78, historical).** The legacy consensus
surface is mapped for the shipping chain ([Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md); the 55-rule count belongs to the retired prototype)
and locked by tests — 44 rules have explicit regression coverage, including the
previously-implicit own-block coinbase-spend rule. Validation is provably
deterministic: no map-iteration, clock, randomness, or floating point
participates in an accept/reject decision, and consensus hashing bypasses JSON
entirely. Replay from storage reproduces identical tip, work, supply, balances
and nonces. No Critical or High consensus defect was found across Phases 76–78.
This paragraph is evidence about the **legacy** stack and is retained as the
historical record.

**Resolved in the frozen economic path.**
- **G-02 / C-1 — RESOLVED.** `MAX_BLOCK_BODY_BYTES = 1,000,000` bytes is
  enforced at body parse (`src/block_body.rs`), with C-39 boundary coverage.
  Storage's `MAX_RECORD_BYTES` (32 MiB) exceeds the consensus limit, so nothing
  consensus-valid is unstorable and the v1/v2 divergence does not arise.
- **G-03 — RESOLVED.** 11-block median-time-past and a +1800-second
  future-drift policy are enforced in `src/block_validation.rs`, with boundary
  tests.
- **G-07 — RESOLVED.** Canonical compact targets and ASERT from height 1 with
  the genesis anchor.
- **G-14 — RESOLVED.** The Phase 81 hard-fork activation framework is
  implemented and currently inert.

**Still open in the legacy stack.** The legacy stack has no timestamp bounds at
all ([Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md) §2) and retains the
±1-per-window retarget with `MAX_DIFFICULTY = 12`. Neither is fixed there. The
testnet is unaffected **only because the legacy stack is not in the shipped
path** — a claim that Phase 127 **M10.3** exists to confirm from evidence, and
which has not yet been recorded.

**Go / No-Go: GO with conditions.** G-02, G-03, G-07 and G-14 are resolved in
the frozen economic consensus path that `veltris-node` ships. **Condition —
M10.3:** written confirmation, from evidence rather than assumption, that the
legacy stack carrying the gaps above is absent from the shipped `veltris-node`
path. Until M10.3 is recorded, that absence rests on inspection, not on
demonstration.

## 2. Security

**Status: Ready with conditions**

**Evidence.** Audit finding M-1 (unbounded inbound connections) is fixed with
RAII-accounted caps. Hostile input cannot panic any of the 14 parsers — now
asserted under `cargo test`. Rejected blocks, rejected transactions, and forged
signatures provably do not mutate state. Private keys are redacted from logs and
never printed (verified live during RC3). The production panic surface is
essentially lock-poisoning; `wallet.rs`, `network.rs` and `metrics.rs` contain zero
`unwrap`/`expect`. attack-sim reports 0 accepted-invalid across all scenarios.

**Remaining work.**
- **No independent external security audit** (O-2) — the single largest gap.
- Connection **rate** limiting (N-1) — only concurrency is capped.
- Faucet CAPTCHA not wired (O-7). **Not a launch blocker:** Phase 127 M5 put
  challenge mechanisms in its *future* tier, adopted only if measurement shows the
  launch-critical controls (budget cap, cooldowns, kill switch, abuse logging)
  insufficient ([Faucet-Hardening.md](testnet/Faucet-Hardening.md)).
- RPC spending endpoint is unauthenticated (R-1) — safe on localhost, operator risk.

**Go / No-Go: GO with conditions** for a testnet with no real value. Require
front-of-node rate limiting on public seeds and unambiguous RPC-exposure docs.

## 3. Testing

**Status: Ready with conditions**

**Evidence.** The whole library suite, **1641 passed / 0 failed** at M3R's close
(Debian 13, 2026-09-26; Phase-127-Plan §12) — earlier, 423 tests across 23 suites,
green on two consecutive full runs (~290 s each). Property tests, the 14 prototype-era fuzz targets M-20 names (deterministic, double-run),
9 shipped-stack fuzz targets for `veltris-node`'s parsers (added in commit `e034002`; short runs only, not M-20 evidence),
attack-sim (7 scenarios), net-sim (multi-node), a fault-injection suite, and
consensus-lockdown + adversarial-robustness suites. Storage corruption, torn tails,
crash-restart, and repeated-recovery determinism are all covered.

**Remaining work.**
- ~~**Windows-only validation** (T-1)~~ — **closed 2026-09-27**: Linux deployment
  validated on Debian 13 in Phase 127 M3B
  ([M3B-Linux-Validation-Report.md](release/M3B-Linux-Validation-Report.md)).
  Docker was not part of M3B and remains unvalidated.
- **72-hour Storage v2 certification soak completed and passed** (T-7) - Round 2 completed 72.05 h with final convergence, zero crashes, zero recovery failures, and zero violations.
- Integration tests share fixed ports (T-2), making `--test-threads=1` the de facto
  requirement and risking masked regressions.
- No continuous fuzzing (T-3).

**Go / No-Go: GO with conditions.** The correctness evidence is strong, and Linux
deployment is now validated on Debian 13 (M3B). Docker and other distributions
are not.

## 4. Documentation

**Status: Ready**

**Evidence.** A zero-knowledge user path exists end to end
([New-User-Guide](New-User-Guide.md) → [E2E-Validation](E2E-Validation.md)), backed
by an operator manual ([Testnet-Operations](Testnet-Operations.md)), troubleshooting,
backup/recovery, benchmarks, monitoring, faucet design, and a go/no-go checklist.
A Phase 75 dry-run audit confirmed every required task is documented, and verified
that the documented RPC endpoints actually exist in code. All internal links
resolve.

**Remaining work.** Doc sprawl (~90 files, D-1) with some overlapping scope;
point-in-time reports should be archived (D-4); the coinbase-maturity consensus
rule should be stated in `Consensus.md` (D-5).

**Go / No-Go: GO.** This is the strongest category.

## 5. Operations

**Status: Not ready**

**Evidence.** Runbooks, rolling-restart and incident-response procedures, seed
operator handbook, deployment templates (Docker/systemd), and a monitoring guide
all exist and are thorough.

**Remaining work.** The **infrastructure described does not exist yet**:
- **No real independent seed hosts, externally reachable seed addresses, or
  published, authenticated address seed list** (O-1) — configs are placeholders.
- **No monitoring/alerting deployed** against live seeds (O-6).
- No public explorer or faucet instance (O-5).
- Release binaries (O-4): the platform question is **closed 2026-09-27** — Linux
  validated on Debian 13 (M3B). A Linux bundle can now be built
  (`scripts/package-testnet.sh`, §10), but no Linux artifact has been
  published or signed.

**Go / No-Go: NO-GO until seeds are live.** This is the binding constraint: a
public testnet with no reachable seeds is not a testnet. Everything here is
execution, not engineering.

## 6. Performance

**Status: Ready with conditions**

**Evidence.** Profiled and optimized in P53 with measured results (mining template
~35× faster; mempool insert ~3×; validation allocations −64%). Stress runs sustain
~1,600 tx/s. Expected startup, sync, and mining rates are documented in
[Benchmarks.md](Benchmarks.md) with honest caveats about scratchpad-size dominance.
GPU mining is memory-bandwidth-bound as designed.

**Remaining work.**
- **Storage v2 is now the default.** The >=100k-block v1-to-v2 migration and
  rollback certification has passed, and the required 72-hour Storage v2 certification
  soak passed in Round 2 (72.05 h); G-12 / M-18 are complete.
- O(height) startup revalidation (S-3).
- Single-threaded signature verification (M-4).

**Go / No-Go: GO with conditions** - the storage-default scaling blocker is
resolved for public-testnet operation. The required 72-hour Storage v2
certification soak passed in Round 2 (72.05 h), closing G-12 / M-18.

## 7. Developer Experience

**Status: Ready**

**Evidence.** The `veltris` launcher gives one-command startup, a live status
screen, `doctor` diagnostics with PASS/WARN/FAIL, and crash-recovery guidance.
Errors state what failed and how to fix it; backtraces are hidden unless
`VELTRIS_DEBUG` is set. Config is validated before startup with actionable
messages. Contributor docs, issue/PR templates, and CI (fmt/check/test/build) are
in place.

**Remaining work.** `--help`/`-h` isn't universally handled and individual binaries
lack `--version` (LOW-2/LOW-3); not a standard RPC dialect (R-3).

**Go / No-Go: GO.**

## 8. Recovery

**Status: Ready with conditions**

**Evidence.** Torn tails trim; interior corruption fails **loudly rather than
silently**; index and metadata rebuild from `blocks.dat`; a single-writer lock
prevents two nodes opening the same data directory. Phase 78 adds proof that
**repeated recovery is deterministic** and that a corrupt chain file fails
explicitly every time. Backup, restore, migration, and upgrade/rollback are
documented and rehearsed across three beta RCs.

**Correction — PE-5 / R-20.** The previous claim in this section that
"forced-kill restart recovers cleanly" is **withdrawn**. The single-writer lock
is a sentinel file created with `create_new` whose recorded PID is never read
back, so it performs no liveness check. Any termination that skips destructors
— SIGKILL, the OOM killer, power loss — leaves the file behind, and the next
start is refused; under `Restart=on-failure` the retries meet the same refusal
until `StartLimitBurst` trips, and the error points away from the cause (it says
the wallet could not be opened and advises restoring it from a backup).
The same pattern exists at four lock sites. Recorded as risk **R-20** and
remediated by **M3R**, which replaces it with kernel-managed locking. **M3R is
complete (2026-09-26):** on Linux (Debian 13, systemd), a SIGKILLed node and a
hard-reset host both restart with no operator action and no file removed. The
Windows half is accepted with rationale, not validated at runtime
(Phase-127-Plan §12).

**Remaining work.** **L-17** is satisfied for the Linux validation scope.
Windows runtime validation remains outstanding under the M3R.9 acceptance
condition.
The fatal-persistence exit path is untested (S-4); no process-level fault
injection (T-6).

**Go / No-Go: GO with conditions** — conditional on **L-17**: process locking
kernel-managed on every supported platform, and an abruptly terminated node
restarting with no operator action. L-17 is satisfied for the Linux validation
scope (M3R live validation, 2026-09-26). Windows runtime validation remains
outstanding under the M3R.9 acceptance condition.

## 9. Monitoring

**Status: Ready with conditions**

**Evidence.** Prometheus `/metrics` with 20+ non-identifying gauges/counters,
`/health`, `/ready`, `/bootstrap` diagnostics, a documented signal→metric mapping,
a recommended Prometheus/Grafana/Alertmanager stack with example alerts, and a
dependency-free fleet monitor script.

**Remaining work.** **Nothing is actually deployed** (O-6); no orphan/reorg metric
(O-8); RSS is Linux-only (host exporter needed on Windows).

**Go / No-Go: GO with conditions** — the instrumentation is ready; the deployment
is not.

## 10. Packaging

**Status: Ready with conditions**

**Evidence.** Deterministic, version-consistent packaging: version flows from a
single source, git commit is baked at build time, every binary is SHA-256 summed,
and the manifest is generated by a pure, unit-tested function. Three beta RCs were
packaged, checksum-verified (11/11), and secret-scanned clean. RC1 and RC2 are
tagged (`v0.1.37-beta-rc1`, `-rc2`); **RC3 was packaged but not tagged**.

**Linux bundle (2026-09-28).** `scripts/package-testnet.sh` builds a Linux
x86_64 bundle and a `.tar.gz` from the `build-release.sh` binaries. Local
validation on one Debian 13 machine: 54 checksummed files; every checksum and
the manifest verify; zero dead links on the operator path; the generated template
is accepted by the bundled `veltris-node check`; the privacy scan is clean on
every file and on the archive; the unpacked archive runs `version`, `--help`,
`init` and `check` with no source tree and no Rust toolchain; and two runs give
byte-identical archives. That is local packaging evidence only. A release
checklist now exists ([release/Release-Checklist.md](release/Release-Checklist.md)).
Its first local run (2026-09-28) found ten defects: seven fixed, and three open,
among them a `cargo fmt` failure. Signing, publication and disclosure remain
pending, so **M7.6 is pending**
(run report (a private development record, not part of the public source)).

**Remaining work.** **No release artifact is published, for either platform, and
none is signed** (O-4; signing waits on the release key, L-11). Builds are toolchain-pinned but
**not bit-for-bit reproducible** (O-3, MSVC linker timestamps).

**Go / No-Go: GO with conditions** — solid for Windows; publish Linux binaries or
state the limitation explicitly.

---

## Overall

| Category | Status | Go / No-Go |
|---|---|---|
| Consensus | Ready with conditions | GO with conditions |
| Security | Ready with conditions | GO with conditions |
| Testing | Ready with conditions | GO with conditions |
| Documentation | **Ready** | **GO** |
| **Operations** | **Not ready** | **NO-GO** |
| Performance | Ready with conditions | GO with conditions |
| Developer Experience | **Ready** | **GO** |
| Recovery | Ready with conditions | GO with conditions |
| Monitoring | Ready with conditions | GO with conditions |
| Packaging | Ready with conditions | GO with conditions |

## Overall verdict: **NO-GO — blocked on Operations, not on engineering**

The software is in good shape. Nine of ten categories are GO or GO-with-conditions,
and the conditions are mostly *decisions* and *deployments* rather than code.

**Hard blockers for opening a public testnet:**

1. **O-1 — real independent seed hosts, at externally reachable addresses,
   with a published, authenticated address seed list.** Nothing else matters
   without them.
2. **O-6 — monitoring/alerting deployed** against those seeds.
3. **L-17 / M3R — kernel-managed process locking.** L-17 is satisfied for the
   Linux validation scope (M3R complete, 2026-09-26): an abruptly killed or
   power-cut node restarts with no operator action (R-20 remediated). Windows
   runtime validation remains outstanding under the M3R.9 acceptance condition.
4. ~~**T-1 / O-4 — resolve the platform story**~~ — **CLOSED 2026-09-27** by the
   project owner on the M3B evidence: Linux deployment validated on Debian 13
   (2026-09-26/27) — see
   [M3B-Linux-Validation-Report.md](release/M3B-Linux-Validation-Report.md).
5. ~~**O-7 — wire the faucet CAPTCHA** if a public faucet is offered.~~ **Not a
   hard blocker** (2026-09-27): per Phase 127 M5, a CAPTCHA is adopted only if
   measurement shows the launch-critical faucet controls insufficient — see §2.

**Also outstanding, not a hard blocker on its own:** **M10.3** — written
confirmation that the legacy consensus stack is absent from the shipped
`veltris-node` path (§1).

**Strongly recommended alongside:** add front-of-node connection rate limiting (N-1).

Of the five, T-1/O-4 is closed (M3B, 2026-09-27), O-7 is no longer a hard
blocker (M5's tiering), and **L-17 — the one code change — has landed** (M3R,
2026-09-26). The two still open, **O-1 and O-6**, are operational execution. L-17 is
satisfied for the Linux validation scope. Windows runtime validation remains
outstanding under the M3R.9 acceptance condition.


