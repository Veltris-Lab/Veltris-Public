# Tester Feedback Form

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Fill this in **after** completing (or attempting) [E2E-Validation.md](E2E-Validation.md).
Your honest answers — especially where you got stuck — are the point of the
private beta. Copy the form, fill it in, and return it to the coordinator.

> **Never include** a `wallet.json`, private key, seed address, or IP. Logs are
> auto-redacted, but redact anything else yourself. Bugs go through
> [BUG-TRIAGE.md](BUG-TRIAGE.md) / `BUG-REPORT-TEMPLATE.md`; this form is for the
> overall experience.

---

## Environment

- OS + version:
- CPU / RAM / disk (type):
- GPU (if any):
- Build tested (`veltris version` → `build_version` + `git_commit`):
- Network: `beta`
- Date:

## Scored questions (1 = very poor, 5 = excellent)

| # | Question | Score (1–5) | Notes |
|---|---|---|---|
| 1 | **Installation difficulty** — download, verify checksums, extract, first run | | |
| 2 | **Documentation clarity** — could you follow the docs without outside help? | | |
| 3 | **Mining success** — did CPU (or GPU) mining work and credit your wallet? | | |
| 4 | **Wallet usability** — creating a wallet, sending, and reading balances | | |
| 5 | **Performance** — responsiveness, sync speed, resource use vs [Benchmarks.md](Benchmarks.md) | | |

For any score ≤ 3, please add a note explaining what went wrong.

## Completion

- Did you complete the full E2E flow **using only the docs**?
  ☐ Yes ☐ Yes, with notes ☐ No
- If "with notes" or "No": which step, and what was missing or unclear?

## Open questions

- **Confusing steps** — where did you have to guess, re-read, or search outside the
  docs? (List each; these become Documentation/UX findings.)

- **Errors encountered** — the exact message and what you were doing. (File real
  bugs via the template; summarize here.)

- **What worked well** — anything that was smooth or pleasant?

- **Suggestions** — what would you change to make this easier for the next tester?
  (Enhancement ideas are welcome; they don't block the release.)

## Would you recommend?

- Could a friend with your level of experience complete this from the docs alone?
  ☐ Yes ☐ Maybe ☐ No — why?

---

Thank you. Your metrics (times, resource use) go in
[Beta-Metrics.md](Beta-Metrics.md); this qualitative feedback and your metrics
together drive the [Private-Beta-Readiness.md](Private-Beta-Readiness.md) review.
