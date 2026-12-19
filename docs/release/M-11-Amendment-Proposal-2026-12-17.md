# Governance proposal — amending M-11

**Status: NOT ADOPTED. NOT RECOMMENDED.** Prepared 2026-12-17 at the project
owner's request, as the second half of
[`Community-Audit-Proposal-2026-12-17.md`](Community-Audit-Proposal-2026-12-17.md)
item 7. M-11 is **unchanged** and stands exactly as written in
[`Mainnet-Criteria.md`](../Mainnet-Criteria.md).

This document exists so that, if the criterion is ever changed, the change is
made deliberately and with its cost written down — rather than arrived at by
drift, by a generous reading, or by a status line that says "met" without
saying how.

---

## 1. Why this proposal may not be needed at all

The companion proposal's §6 concludes that **a volunteer audit can satisfy M-11
as written**. The criterion says:

> A third party has audited consensus, storage, cryptography and networking; the
> report is published; all Critical and High findings are fixed and
> regression-tested

**It does not say "firm". It does not say "paid". It does not say "commercial".**
If a volunteer route is run to the four conditions in that §6 — attributable
per-area coverage, severity rated by someone who is not fixing it, every
Critical and High fixed with a test that is run and shown, and the report
stating its own limits — then nothing needs amending and this document should
stay unadopted.

**Read that sentence as a warning, not an escape.** The reason M-11 does not
need amending is that its text is about *evidence*, not about *vendors*. Anything
that reduces the evidence is an amendment whatever it is called.

---

## 2. There is precedent for the right way to do this, and for the wrong way

The project has already mapped a criterion onto a changed architecture without
amending it — **M-14**, whose status reads:

> *Decision, approved by the project owner:* M-14 applies to the spending
> interfaces of the stack being launched. … **This maps the requirement onto the
> replacement architecture; it does not amend or weaken it.**

That is the right shape: the owner states the decision, states its reasoning,
names what the criterion was protecting, and asserts the protection is intact.

**The wrong way is already visible in this repository too.**
`Launch-Critical-Split-2026-12-15.md` row B1 describes M-11 as *"a third-party
firm engaged and paid"*. Nobody decided that. It is a gloss that hardened into a
description, and it would have made a volunteer route look like an amendment when
it is not. **A criterion drifts by being restated.** If M-11 is ever changed, it
should be changed in `Mainnet-Criteria.md` by an owner decision that says so —
never by a restatement somewhere else.

---

## 3. The three amendments that could be proposed, and what each costs

### Option A — define "third party" to include a co-ordinated volunteer review

**Change:** add to M-11 that the third party may be one or more independent
volunteer reviewers of record, under a published independence and scope policy.

**What it costs:** on the face of it, nothing — this is arguably already the
text's meaning. **The real cost is that it makes the gate turn on a policy
document rather than on a party**, and policy documents are easier to relax than
criteria. If adopted, the independence policy must be named in M-11 itself and
changed only by the same process.

**Verdict: unnecessary.** Prefer an owner decision in the M-14 shape, which
records the reading without rewriting the criterion.

### Option B — narrow the audited scope

**Change:** reduce M-11's four areas, or allow an area to be marked "reviewed to
the extent volunteers covered it".

**What it costs:** this is a real weakening and should be called one. M-11's four
areas are consensus, storage, cryptography and networking. **Storage is the area
with no power-loss evidence at all** and the one volunteers are least likely to
touch; narrowing the scope would remove precisely the area where the project's
own evidence is weakest. **Cryptography is custom** — a custom hash, a custom
P2P protocol, an Argon2/XChaCha20-Poly1305 wallet format — and custom
cryptography is where from-scratch chains lose money.

**Verdict: reject.** If an area cannot be covered, the honest move is to say the
area is uncovered, not to redefine the gate so that uncovered counts as done.

### Option C — allow mainnet with M-11 open, under disclosure

**Change:** move M-11 from MANDATORY to a disclosed open risk, with a published
statement that mainnet launched unaudited.

**What it costs:** everything M-11 was for, plus **M-12 and M-30, which sit
behind it** — M-30 is "no key can mint, freeze, censor or upgrade", *"verified by
audit (M-11)"* by name. Launching with M-30 unverified means launching without an
independent statement that no privileged key exists. For a fixed-supply,
no-premine chain whose entire pitch is that nobody is privileged, **that is the
one claim that most needs an outside voice.**

**Verdict: reject**, unless the project genuinely intends to launch as an
explicitly unaudited network and to say so on its front page — in which case the
amendment is not the problem, the framing is the product.

---

## 4. The security tradeoffs, stated without hedging

If M-11 is weakened by any route:

* **The storage layer ships with no durability evidence.** Not "limited
  evidence" — none. Power-loss testing has never been run, and VM snapshot
  reversion was explicitly rejected as a substitute.
* **Custom cryptography ships unreviewed by anyone outside the project.** The
  internal review refuses to call itself an audit, in its own text, at
  `SECURITY-AUDIT.md:11`.
* **The privileged-key claim becomes self-attested.** M-30 delegates it to M-11
  deliberately, because a project asserting its own powerlessness is not
  evidence.
* **Consensus bugs are not recoverable after genesis.** Four criteria are marked
  ⚑ PRE-GENESIS precisely because they need a flag-day hard fork afterwards. A
  consensus defect found after launch is a different kind of problem from one
  found before it.
* **The project loses the standard it has been holding itself to.** Across this
  work the recurring finding has been *tests that passed while the thing they
  checked was not running*. The answer each time was a harder standard, never a
  softer gate. Weakening M-11 would be the first time the project did the
  opposite, and it would be the precedent that matters more than the change.

---

## 5. What is recommended instead

1. **Do not amend M-11.**
2. **Record an owner decision in the M-14 shape** — in `Mainnet-Criteria.md`,
   not elsewhere — stating that M-11's "third party" is satisfied by independent
   reviewers of record under a named independence and scope policy, and that this
   reads the criterion rather than relaxing it.
3. **Correct the B1 gloss** in `Launch-Critical-Split-2026-12-15.md` so the
   repository stops describing M-11 as requiring a paid firm.
4. **Close the two areas volunteers cannot cover with project work**, not with
   an amendment: A1 (two-account Windows IPC) and A4 (power-loss durability) need
   elevation and about 11 GB of disk, not money.
5. **If after a stated period an area is still uncovered, say so publicly and
   leave M-11 open.** An open gate honestly reported is worth more than a closed
   one that nobody believes.

---

## 6. If the owner adopts an amendment anyway

Minimum conditions for doing it cleanly:

* The change is made **in `Mainnet-Criteria.md`**, as its text, with a dated
  owner decision and the reasoning beside it.
* The decision states **what the criterion was protecting** and **what now
  protects it instead**, or that nothing does.
* Every document that restates M-11 is updated in the **same change**, so no copy
  survives describing the old bar.
* `SECURITY.md` and any public launch material state the resulting posture in
  plain words, where a user will see it before they put money at risk.
* **The amendment is published.** A gate lowered privately is the one thing this
  project has consistently refused to do.
