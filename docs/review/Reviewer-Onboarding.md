# Reviewer onboarding — read this first

**Status: PREPARED, NOT OPEN.** The repository is not public yet and no review
has begun. When it opens, this is the page a volunteer security reviewer starts
from.

You are being asked to look for defects in a from-scratch proof-of-work
blockchain that has **never been audited by anyone outside the project**. The
project's own internal review refuses to call itself an audit, in its own text.

---

## 0. What you are not being offered

Said at the top, so nobody reads further under a wrong impression:

* **No payment, no bounty, no retainer.**
* **No tokens, no allocation, no premine, no future grant, and no promise of
  any.** The [Fair-Launch Policy](../Fair-Launch-Policy.md) commits to no premine
  and no founder allocation: the genesis block mints nothing and no address is
  funded at or before launch. There is nothing to give, and nothing will be
  invented to give.
* **No position, title or authority** over the project.

What you get is credit in a published report under your own name, and whatever
you take from reading an unusual codebase. If that is not enough, this is the
right place to stop, and nobody will think less of it.

---

## 1. Build it reproducibly

The build is pinned so that your binary matches everyone else's.

```
rust-toolchain.toml   → 1.97.0, pinned
Cargo.lock            → committed
edition               → 2024
```

```sh
cargo build --release
cargo test --lib
cargo test --features experimental-ap1 --lib
```

Notes that will otherwise cost you an hour:

* **The experimental feature gate matters.** Parts of the admission path are
  behind `--features experimental-ap1` and are invisible without it.
* **Some targets are `#![cfg(unix)]`.** Five of them, **24 tests, never executed
  on any host the project has**. If you are on Linux you can run them, and you
  would be the first. Say so if you do.
* **Line endings.** `.gitattributes` forces LF for `*.sh` and `harness/**`; the
  docs carry CRLF. A diff that is nothing but line endings is line endings.
* **`cargo` exiting 0 does not prove a binary was produced.** A stale
  `CARGO_TARGET_DIR` once voided a 43-suite run here. Check the artefact, not the
  exit code.

---

## 2. Read the specification before the code

Reading implementation without stated intent produces style opinions, not
findings.

| what | where |
|---|---|
| Economic consensus (the stack that ships) | `docs/consensus/Economic-Consensus-v1.md` |
| Genesis definition | `docs/consensus/Genesis-Definition-v1.md` |
| Legacy consensus surface, rule by rule | `docs/Consensus-Surface.md` |
| Which stack is which | `docs/Public-Testnet-Scorecard.md` §1 |
| Governance register G-01…G-17 (what is frozen) | `docs/Protocol-Governance.md` |
| PoW decision | `docs/G-01-PoW-Decision.md` |
| Networks, chain ids, parameters | `docs/Networks.md` |

**There are two consensus stacks.** The **frozen economic path**
(`src/econ_node_cli.rs`) is what the shipped node runs. The legacy
`types.rs`/`chain.rs` surface has different rules and is what
`Consensus-Surface.md` documents. Where they disagree, the frozen path wins.
Reviewing the wrong one is the most common way to waste a weekend here.

---

## 3. Read what the project already knows is wrong

**This is the most valuable thing on this page.** The project publishes its own
known-issues register, unedited. Start there, so you spend your time on what
nobody has found yet rather than rediscovering what has already been written
down.

| what | where |
|---|---|
| Known issues, open and closed | `docs/release/audit-candidate/03-Known-Issues-Register.md` |
| Mainnet criteria, each marked done or not done | `docs/Mainnet-Criteria.md` |
| Public-testnet readiness, by category, no percentages | `docs/Public-Testnet-Scorecard.md` |
| The auditor cover document, including nine coverage gaps | `docs/release/audit-candidate/09-Auditor-Handoff.md` |

A sample of what is already known and does **not** need rediscovering:

* **Power-loss durability has never been tested.** Zero evidence, not partial.
* **Two-account Windows signing IPC has never been exercised live.** It needs
  administrator rights and two disposable accounts.
* **Eight build-provenance controls do not execute** on the project's current
  host, because the prior-cycle rebuild artefacts they compare against were
  swept. They are **unexecuted, not passing**.
* **The `tiny_http` denial behaviour is measured and documented** — oversized
  declared length, stalled `Content-Length`, threads held after disconnect. The
  exposable services were moved off it; three internal ones still use it bound to
  a literal loopback address.
* **The advertised onion service is down** and has been since 2026-12-05.
* **`DEFAULT_SEEDS` is empty**, deliberately. The client cannot contact anything
  it was not explicitly told about.

If you find one of these again, that is a confirmation and it is still useful.
Say that it is a confirmation.

---

## 4. Test procedures

| | |
|---|---|
| Library tests | `cargo test --lib` — 2,128 pass / 0 fail / 4 ignored at the audited commit |
| Integration targets | 92 of 92 green, 2,623 assertions, 18 ignored |
| With the experimental gate | `cargo test --features experimental-ap1 --lib` |
| Privacy screens | `scripts/check-artifact-privacy.sh`, `scripts/check-private-keys.sh` |
| Screen self-test | `scripts/privacy-scanner-controls.sh` — 59 controls, including negative ones |
| Snapshot verification | `scripts/verify-snapshot.sh` against the published manifest |

**Intermittency is real and is being tracked.** Several suites have historically
disagreed with themselves on identical source. When a test fails for you, run it
again and say whether it reproduced — a one-off failure is information, not
noise, and the project would rather hear about it than not.

---

## 5. Pick a track and write down your scope

The four tracks, their reading lists and their threat statements are in
[`Community-Review-Program.md`](Community-Review-Program.md). Before you start,
post your scope: which track, which files, what you intend to look at.
Afterwards, post your coverage: what you actually covered and **what you did
not**.

The second half is not a formality. A review that says "I read the difficulty
adjustment and did not look at storage" is worth more than one that implies it
looked at everything, and the final report depends on those statements to say
honestly what remains unreviewed.

---

## 6. How to report what you find

**Do not put vulnerability details in a public issue, discussion, pull request or
commit.** Use the private process in [`SECURITY.md`](../../SECURITY.md).

What a report should contain:

* what the defect is, in one sentence;
* how to reproduce it — inputs, state, exact commands;
* what you expected and what happened;
* a failing test if you can write one, which makes the fix and its regression
  test almost automatic;
* your own severity view (the project rates independently, and a disputed
  rating is published as disputed).

What happens next: acknowledgement, then a severity rating set by someone who is
not writing the fix, embargo until a fix ships with a stated maximum after which
you may publish regardless, a fix commit naming your finding id, a regression
test, and an independent retest by someone who did not write the fix.

> **One gap, said rather than glossed.** `SECURITY.md` currently promises only
> *"best effort: acknowledgement within a few days"* — **no committed window**. A
> channel with no stated response time is the kind of thing that quietly turns
> into no channel, so adopting a concrete window is on the owner's decision list
> and this page will state it once it exists.

---

## 7. Two standing limits on participants

* **Participant signing is disabled, and stays disabled.** No reviewer, and no
  participant, signs a release, a binary or a genesis. Review does not confer
  signing authority and no signing key is distributed.
* **Nothing here authorizes touching the network.** Mainnet is not launchable —
  `--network mainnet` is refused by the binary and the genesis is unset. The
  public testnet is not running. Run the private testnet locally; it needs no
  bootstrap and works today.

---

## 8. Conflicts, and why we ask

Before you begin, file the four-question declaration in
[`Community-Review-Program.md`](Community-Review-Program.md) §3: employment,
holdings or expected payment, intent to mine at launch, and prior involvement in
this codebase. It is published with the report.

The third question is the one that matters. There is no premine, so nobody holds
a pre-genesis stake — but a reviewer who finds a consensus weakness and plans to
mine at launch has an incentive not to report it. Declaring that does not
disqualify you. Concealing it is the only answer that does.
