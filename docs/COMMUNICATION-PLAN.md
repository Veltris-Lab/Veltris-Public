# Veltris — Beta Communication Plan

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

How the maintainer and trusted testers stay in sync during the private beta.
Scaled for a small invite-only group and a solo maintainer: lightweight,
written, and traceable. Channels are private (a dedicated group chat + the
private GitHub issues); the seed list and binaries are shared **out-of-band**
only.

---

## 1. Announcing new builds

- Post a **build announcement** to the tester channel for every RC, containing:
  version + tag + commit, what changed (and what did **not**), whether a **beta
  reset** is required, the download location, and the `SHA256SUMS.txt`.
- Update BETA-TRACKER.md (a private development record, not part of the public source) → *Current RC Candidate* first, so the
  repo and the announcement agree.
- Testers **must re-verify SHA256** before running a new build.
- If consensus/genesis parameters changed, state clearly: "beta data must be
  wiped (`deploy/beta-reset.ps1`)."

## 2. Handling bug reports

- All bugs go through `BUG-REPORT-TEMPLATE.md` or the **Beta report** issue form —
  not ad-hoc chat messages (chat reports get converted to an issue).
- Acknowledge within the [BUG-TRIAGE.md](BUG-TRIAGE.md) target for the severity;
  assign an ID and add it to *Active Issues* in the tracker.
- Ask for the data dir + logs for crash/data bugs **before** the tester restarts.
- Close the loop: when fixed, note the resolving build in *Fixed Issues* and tell
  the reporter which RC to verify against.

## 3. Responding to outages

- **Seed outage:** the coordinator monitor (`deploy/beta-monitor.ps1`) flags an
  unreachable/diverged seed. Post a short status ("seed-2 down, investigating"),
  restart via the watchdog/service, confirm re-convergence, then post "resolved."
- **Network-wide issue** (e.g., all seeds diverge, suspected consensus bug):
  **pause the beta** — tell testers to stop mining, capture state, and hold.
  Treat as Critical per triage.
- Keep a brief incident note (time, symptom, cause, fix) for the retrospective.

## 4. Coordinating upgrades

- Give testers a short lead time and a one-line upgrade procedure: stop node →
  verify new SHA256 → start node on the **same data dir** (or reset if required).
- Roll out in waves for larger groups (a few testers first, confirm, then the
  rest) so a bad build doesn't hit everyone at once.
- Confirm each tester is on the current commit (`GET /health` → `git_commit`)
  and record it in the roster.

## 5. Collecting tester feedback

- **Bugs** → issues (structured). **UX/setup friction** → the *Tester Feedback*
  table in BETA-TRACKER.md (a private development record, not part of the public source).
- Ask every tester to submit the **GPU-Validation-Form** once, and to run the
  tester checklist end-to-end in week 1.
- Hold a short weekly written check-in (what worked, what broke, what was
  confusing). Feed confusion items into the next RC's doc/packaging work.
- At beta end, write a brief retrospective mapped to the
  [BETA-ROADMAP.md](BETA-ROADMAP.md) exit criteria.

---

### Cadence at a glance

| Event | Channel | Who | When |
|---|---|---|---|
| New RC | Tester channel + tracker | Maintainer | On each build |
| Bug report | Issue form | Tester → Maintainer | As found |
| Bug ack | Issue | Maintainer | Per severity target |
| Outage | Tester channel | Maintainer | Immediately |
| Upgrade notice | Tester channel | Maintainer | Before rollout |
| Weekly check-in | Tester channel | All | Weekly |
| Retrospective | Repo doc | Maintainer | Beta end |

**Privacy:** never post wallet files, private keys, IPs, or the seed list in any
shared channel. Keep the beta invite-only.
