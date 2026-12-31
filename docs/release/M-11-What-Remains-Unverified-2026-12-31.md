# M-11 — exactly what remains unverified without independent human review

**M-11 is OPEN and unstarted.** No independent external security audit has taken
place. Internal review, automated test suites and AI-assisted review are not one
and are not presented as one anywhere in this repository.

This document answers a narrower question than "is it secure": **which specific
claims cannot be established by any amount of work done here, by the same party
that wrote the code.**

## What the work done here does establish

Stated fairly, because understating it is its own kind of dishonesty. The suites
establish that **the rules as written are enforced**: refusals are reached rather
than assumed, preconditions are measured rather than inferred, a zero-test run is
refused rather than counted as a pass, and a failure that cannot name its own
mechanism stays open rather than being closed by a passing rerun. That is real,
and it is the reason several defects in this project were found by its own
controls.

It is also the ceiling. Every one of those checks asks *does the code do what the
rules say*. None of them can ask *are these the right rules*.

## What cannot be established from here

| | What is unverified | Why no local work closes it |
| --- | --- | --- |
| **1** | **That the threat model is the right model.** The signing boundary is built on OS-level peer credentials — a Windows SID, a Linux `SO_PEERCRED` uid. The tests prove those are read correctly and that a claimed identity is never trusted. Whether credential-based attribution is the *right primitive* for this threat is a judgement nobody outside has made. | A test can only check the model it was written from. |
| **2** | **That no privileged key or backdoor exists.** M-30 names independent verification as its own method, and it is right to: the party that would have inserted one is the party running the search. | Self-attestation on exactly the question self-attestation cannot answer. |
| **3** | **The cryptographic construction.** Sighash composition, domain separation, address encoding, nonce handling, and the chain-id binding that prevents cross-network replay. No cryptographer outside this project has read any of it. | Correct-looking crypto that is wrong passes every test written from the same misunderstanding. |
| **4** | **Consensus-rule completeness against a hostile miner.** The lockdown suite asserts the rules that were written down. Whether that set is *complete* — whether a rule that should exist is simply absent — is a modelling question, not a test outcome. | A missing rule has no failing test. |
| **5** | **Incentive and difficulty behaviour under adversarial conditions.** M-07 is open; the difficulty response has not been modelled, and reorg and fee-market incentives have had no external scrutiny. | Simulation written by the same party inherits the same assumptions. |
| **6** | **The adequacy of the test suite itself.** The suites share the blind spots of the process that produced them. Negative controls and refusal-on-zero-tests narrow this; they do not remove it. | You cannot test for the test you did not think to write. |
| **7** | **Build and release integrity as a third party sees it.** M-08 (genesis reproduced by ≥3 independent parties) and M-26 (checksums independently verified by ≥2 parties) are specifically the *someone else* half of reproducibility. | A reproduction by the builder is a re-run, not a reproduction. |
| **8** | **Physical and operational failure.** Power loss on real hardware, media failure, host compromise, and sustained unattended operation have not been exercised by anyone other than the author, and the isolated mining demonstration is not physical power-loss testing. | Not a code property. |

## What this means for a real-value mainnet

Items 2, 3 and 4 are the ones that matter most, and all three are the same
shape: **a flaw of that kind produces no failing test, no crash, and no
anomalous log line.** It is found by a person reading the design with an intent
to break it, or it is found by whoever exploits it. There is no third way, and
automated coverage does not become a substitute by being thorough.

So the honest statement is not "probably fine, pending audit". It is: **the
assurance that an audit provides does not currently exist in any form**, and
running real financial value on software in that state is the specific risk the
governance amendment of 2026-12-31 deliberately did **not** amend away. M-11 was
left in force on purpose.

## The channels that stay open

Preserved and unchanged:

- **[SECURITY.md](../../SECURITY.md)** — the vulnerability reporting route, which
  states plainly that no independent audit has happened and names where review
  is most useful (the storage and wallet paths).
- **[Community-Audit-Proposal-2026-12-17.md](Community-Audit-Proposal-2026-12-17.md)**
  — the volunteer security-review invitation.
- **[KNOWN-LIMITATIONS.md](../../KNOWN-LIMITATIONS.md)** — what the build does
  not do.

A volunteer review is wanted and is worth having. It is **not** M-11. M-11 asks
for an independent external audit, and a volunteer reading some of the code does
not satisfy it any more than the author's own review does. Both are recorded for
what they are.

Nothing in this document is a reason to delay reporting something. If you have
found a defect, [SECURITY.md](../../SECURITY.md) is how to say so.
