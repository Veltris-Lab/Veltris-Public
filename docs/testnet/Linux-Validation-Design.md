# Linux validation design

**Phase 127, milestone 3A; executed in M3B.** Designed in M3A. Every scenario
below was run on Debian 13 by `scripts/validate-deployment.sh` — 33 of 33
passed in the final run, and L3 passed across a real reboot. Results, per
scenario, are in [M3B-Linux-Validation-Report.md](../release/M3B-Linux-Validation-Report.md).

The harness that will prove [Linux-Deployment-Architecture.md](Linux-Deployment-Architecture.md),
the scenarios it must run, and the checklist that says when M3B can begin.

---

## 1. The parity baseline, stated precisely

`scripts/validate-deployment.ps1` contains **19 scenario call sites** and reports
**24 scenarios** at runtime. Both numbers are correct: one call site is
parameterised over six bad-port cases inside a loop, so 18 fixed + 6 generated =
24.

**Parity is against 24 runtime scenarios, not 19 source blocks.** M3.1's
"scenario count ≥ 24" therefore means 24 executed cases. A Linux harness with 19
scenarios would satisfy the source-block count and miss five real cases — which
is exactly the kind of number that gets quoted in a report without being checked.

## 2. Harness design

**Language.** POSIX shell or bash, matching the platform an operator already
has. No Python, no additional runtime to install on a seed host.

**Output discipline — a lesson carried over rather than relearned.** The Windows
harness prints its summary with `Write-Host` (line 630), which in PowerShell 5.1
writes to the host rather than the pipeline. Redirecting its output to a file
loses the summary. Phase 126 M6 hit exactly this in `verify-docs.ps1` and fixed
it there; `validate-deployment.ps1` still has it.

The Linux harness writes **everything to stdout**, diagnostics to stderr, so
`validate-deployment.sh > report.txt` captures a complete record. A validation
tool whose findings cannot be redirected into the record is half a tool.

**Result model.** Each scenario is PASS or FAIL, exit 0 only when all pass. A
scenario that could not run is a **failure**, not a skip — the standing rule that
an unmeasurable value is never reported as a pass.

**Isolation.** Each scenario gets its own data directory under a per-run
temporary root, removed on success and **retained on failure** so the evidence
survives. Fixture collisions in `%TEMP%` are a recorded Windows defect; the Linux
harness uses `mktemp -d` per run to avoid inheriting it.

**No performance thresholds.** Timings are recorded, never asserted.

## 3. Scenario catalogue

24 scenarios, mapped from the Windows baseline. **Corrected in M3B:** M3A
described cases 3–8 as six variants of the port collision. The Windows harness
actually loops over five bad configurations and adds the port collision as a
sixth, separate scenario (`validate-deployment.ps1` lines 163–187); the Linux
harness does the same. The count, 24, was right. "Adaptation" names what changes
because the platform differs, not merely the syntax.

| # | scenario | adaptation for Linux |
|---|---|---|
| 1 | every binary reports a version | none |
| 2 | the node names its network alongside its version | none |
| 3–7 | refused by name: foreign network, unusable bind, unknown log level, unparseable peer, oversized tag (**5 parameterised cases**) | none; preserve all five |
| 8 | refused by name: two listeners on one port | none |
| 9 | a valid configuration is accepted with its advisories | none |
| 10 | starts, mines, and stops cleanly | stop via `SIGTERM`, verify lock released |
| 11 | the operator surface answers while it runs | bind loopback; no tunnel in-scenario |
| 12 | a restart resumes the same chain | via systemd restart, not bare process |
| 13 | a lost explorer index is rebuilt | none |
| 14 | an abrupt kill leaves a recoverable directory | `SIGKILL`, distinct from scenario 10 |
| 15 | log_level changes what a running node writes | check both file and journald |
| 16 | debug adds the per-round trace, and info does not | none |
| 17 | warnings go to stderr, not stdout | none |
| 18 | install is idempotent and never overwrites a backup | **D-1 equivalence**: back-to-back installs, no sleep, no clock-boundary dependency |
| 19 | install preserves the wallet and the chain | plus ownership and mode preserved |
| 20 | service install and uninstall are idempotent | systemd enable/disable, unit state asserted |
| 21 | firewall audit is read-only and repeatable | nftables ruleset unchanged after audit |
| 22 | upgrading to the version already installed does nothing | none |
| 23 | a genesis mismatch is refused before anything is stopped | assert the unit is **still running** after refusal |
| 24 | rollback keeps operator edits rather than discarding them | plus `node.toml` restored **with** the binary |

### 3.1 Linux-specific scenarios to add

Not present on Windows because the platform has no equivalent. Proposed in M3A
as additions beyond the 24; **all six were run in M3B**, named L1–L6 in the
harness:

| scenario | why |
|---|---|
| L1 — the node runs as `veltris`, never as root | a privilege regression is silent until it matters |
| L2 — the data directory is 0700 and the wallet is not world-readable | the wallet lives there |
| L3 — the unit survives a host reboot | `WantedBy` actually enables it. Run separately: `--reboot-prepare`, reboot, `--after-reboot` |
| L4 — `Restart=on-failure` does not mask a bad configuration | a node refusing a bad config must stay down, not loop |
| L5 — logrotate rotates without disturbing the running node | rotation while holding an open log file. **As run:** the harness's L5 checks journald output and that the shipped file parses; real rotation of a running node's log was run separately (F-B3-10), and needs an appending writer |
| L6 — a clean stop releases the data-directory lock | otherwise the next start fails `LockContention` |

The last one is the scenario I would expect to fail first on a new platform, and
it is the one whose failure an operator would misdiagnose, because the error
message historically advised restoring the wallet.

## 4. Readiness checklist for M3B

M3B does not begin until every row holds.

| | requirement | status |
|---|---|---|
| R-1 | a real Linux host, root or sudo, reachable | **MET (2026-09-26)** — a Debian 13 VM (hostname withheld), with a snapshot before execution |
| R-2 | supported distro and version **decided and recorded** | **MET (2026-09-24)** — Debian 13, recorded in `Linux-Execution-Decisions.md` |
| R-3 | init system confirmed as systemd on that distro | **CONFIRMED** — systemd 257 (257.13-1~deb13u1) |
| R-4 | firewall backend confirmed (nftables vs firewalld) | **CONFIRMED** — nftables 1.1.3, no firewalld |
| R-5 | a Linux toolchain able to build, or a trusted cross-built binary | **MET** — rustc 1.97.0, built on the host |
| R-6 | whether the host may be reused across runs, or must be reprovisioned | **REUSED** — each run cleans up after itself and refuses to start over a previous run's leftovers; the host's own node was left untouched throughout |
| R-7 | this document and the architecture reviewed and approved | **MET (2026-09-27)** — satisfied by the project owner's review and approval, recorded at M3B's acceptance (Phase-127-Plan §12). M3B itself proceeded on the owner's approval of each step |
| R-8 | **M3R** (kernel-managed locking, launch gate L-17) complete | **MET (2026-09-26)** — M3R complete (Phase-127-Plan §12), so M3B validates the corrected locking behaviour, as the plan's M3A → M3R → M3B sequence intends. Windows half accepted with rationale |

**R-2 is not a formality.** It determines the init system, the firewall backend,
the package layout, and whether the shipped unit file and nftables config are
even applicable. Writing the missing scripts before R-2 would mean writing them
against a guess.

**R-1 verified absent, not assumed:** WSL is not installed on the authoring
machine (`wsl --status` reports the subsystem is not installed) and Docker is not
present. There is no Linux execution environment here, real or simulated.

**M3B ran (2026-09-26/27) and was accepted on 2026-09-27.** R-1 to R-6 and R-8
held when it began; R-7 was satisfied by the project owner's review and approval
at acceptance. Every scenario in this document has been executed on Linux.

## 5. What M3B does, in order (all seven done)

1. Confirm the readiness checklist.
2. Write `service-node.sh`, `upgrade-node.sh`, `firewall-node.sh`,
   `validate-deployment.sh` against §3 and the architecture's §4 contracts.
3. Execute. Expect defects; §6 of the architecture explains why a clean first
   run would warrant suspicion rather than confidence.
4. Triage each defect: fix and revalidate, or record as accepted with reasoning.
   **If a defect turns out to be in Rust rather than in a script, stop and seek
   explicit approval** — that is a protected-component question, not a
   deployment one.
5. Write the Linux operator documentation from what executed, not from this
   design.
6. Extend `verify-docs` to cover Linux blocks — `scripts/verify-docs.sh`,
   which also runs on a host without PowerShell.
7. Report, naming distro and version.

## 6. Related

- [Linux-Deployment-Architecture.md](Linux-Deployment-Architecture.md) — the capability contracts these scenarios prove
- [Operational-Validation.md](Operational-Validation.md) — the Windows validation record this mirrors
- [../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) — M3 metrics, external resource 1
