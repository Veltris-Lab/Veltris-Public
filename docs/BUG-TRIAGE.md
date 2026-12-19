# Veltris — Bug Triage

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How beta bugs are classified, how fast we respond, and how each class affects
releases. This is the severity reference used by BETA-TRACKER.md (a private development record, not part of the public source);
the coordinator-facing process lives in [Beta-Triage-Policy.md](Beta-Triage-Policy.md).

Times below are **targets** for a small, invite-only private beta (best-effort,
solo maintainer) — an acknowledgement target and a fix/mitigation target.

---

## Severity classes

### Critical
Consensus break, chain corruption, committed-block or fund loss, accepted
invalid/forged block or transaction, remote crash/DoS, or any private-key leak.

- **Acknowledge:** ≤ 24 hours
- **Mitigate/fix:** immediate — pause the beta if the issue is live; hotfix RC
- **Release policy:** **blocks any promotion.** Freeze rotations until fixed,
  root-caused, and covered by a regression test. May require a beta reset if
  chain data is affected.

### High
Reproducible node crash under normal use, failed restart/recovery, storage
migration/rollback data loss, sync stall, GPU miner producing wrong output
(CPU-verify failure), or a seed unable to stay online.

- **Acknowledge:** ≤ 48 hours
- **Fix:** in the next RC (days)
- **Release policy:** **blocks RC promotion to more testers.** Must be fixed +
  regression-tested before the next RC ships.

### Medium
Non-fatal functional bug with a workaround: intermittent peer drop that
recovers, incorrect non-consensus RPC/explorer field, pool share-accounting
quirk (node re-validates), degraded-but-working GPU performance.

- **Acknowledge:** ≤ 3–5 days
- **Fix:** scheduled into an RC, or explicitly deferred with rationale
- **Release policy:** does not block promotion; tracked in BETA-TRACKER.md (a private development record, not part of the public source).

### Low
Minor issues with negligible impact: confusing log line, missing metric, edge-case
that requires an unusual setup, small ergonomics gaps.

- **Acknowledge:** ≤ 1 week
- **Fix:** batched when convenient
- **Release policy:** non-blocking.

### Cosmetic
Typos, formatting, wording, doc links, UI polish — no behavioral impact.

- **Acknowledge:** best-effort
- **Fix:** batched with doc updates
- **Release policy:** non-blocking; may ship in doc-only updates without an RC bump.

---

## Classification for validation testers

For the independent validation exercise ([Independent-Test-Plan.md](Independent-Test-Plan.md)),
each report gets **one severity** (the release impact, above) **and one type**
(what kind of issue it is). The type sets the response priority when severity is
equal.

| Type | Covers | Response priority |
|---|---|---|
| **Critical** | consensus break, fund/data loss, accepted invalid block, key leak, remote crash | **P0** — immediate; blocks everything (see severity: Critical) |
| **High** | reproducible crash, failed restart/recovery, sync stall, GPU≠CPU output | **P1** — before the next RC (see severity: High) |
| **Medium** | non-fatal functional bug with a workaround | **P2** — scheduled into an RC |
| **Low** | minor issue, negligible impact | **P3** — batched |
| **Documentation** | wrong/missing/unclear instructions; a step a tester couldn't do from the docs alone | **P2** for a blocker (tester stuck), else **P3**; fixable in doc-only updates |
| **UX** | confusing output, unclear error, awkward flow — the software works but is hard to use | **P2** if it blocks a tester, else **P3** |
| **Performance** | throughput/latency/memory/handle/hashrate regression vs [Benchmarks.md](Benchmarks.md) | **P2** if severe/blocking, else **P3**; escalates to High if it breaks usability |
| **Enhancement** | a suggestion or new capability (not a defect) | **P4** — logged for the roadmap, not a release gate |

- Severity drives the **release gate** (below); type drives **ordering** within a
  severity and routes the fix (code vs docs vs roadmap).
- A **Documentation** or **UX** finding that stops a tester from completing a
  required E2E step is treated as at least **P2** and must be fixed before widening
  the invite, even though it doesn't change code behavior.
- **Enhancement** items never block a release; they become roadmap tasks.

## Reporting → triage flow

1. Tester files via `BUG-REPORT-TEMPLATE.md` or the **Beta report** GitHub issue
   form (never include wallet files, private keys, or IPs — logs are auto-redacted).
2. Maintainer assigns a **severity** (above) and an **ID**, adds it to
   *Active Issues* in BETA-TRACKER.md (a private development record, not part of the public source).
3. Reproduce; capture the data dir + logs **before** any restart for crash/data bugs.
4. Fix (+ regression test for Critical/High) or defer with a written reason.
5. On fix, move to *Fixed Issues* with the resolving build and verification note.

## Release gate summary

| Severity | Blocks new RC? | Blocks wider invite? | Requires regression test |
|---|---|---|---|
| Critical | **Yes** (freeze) | Yes | Yes |
| High | Yes | Yes | Yes |
| Medium | No | No | Recommended |
| Low | No | No | Optional |
| Cosmetic | No | No | No |

No RC is promoted to testers until the BETA-TRACKER.md (a private development record, not part of the public source)
**Regression Checklist** passes in full.
