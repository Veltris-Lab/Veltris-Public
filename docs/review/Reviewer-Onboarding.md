# Reviewer onboarding — read this first

**Status: OPEN.** The source is public at
<https://github.com/Veltris-Lab/Veltris-Public> and independent community review
is open. This is the page to start from.

**No review has been completed, and none is under way that the project knows of.**
"Open" means the door is open, nothing more.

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
| **Shipping consensus surface, rule by rule** | **`docs/Consensus-Surface-Shipping.md`** |
| Legacy consensus surface, rule by rule (RETIRED PROTOTYPE) | `docs/Consensus-Surface.md` |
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
* **Two build-provenance controls FAIL** on the current build host: `BP401`
  ("the commit-2 rebuild is available for the real comparison") and `BP411`
  ("the snapshot rebuild is available for the negative control"). The
  prior-cycle rebuild outputs they compare against were swept from that host.
  The suite reports **44 unique test ids: 42 passed, 2 failed** — nothing is
  silently skipped, these two report as failures. But both are *availability
  preconditions*, so the real rebuild comparison and the negative control they
  guard are **not exercised at all** and must be read as unavailable rather than
  as passing. (An earlier revision of this page said *eight* controls do not
  execute. No run on this host supports that figure; it is withdrawn.)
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
| Library tests, LATEST FULL RUN | `cargo test --lib` — **2,191 passed / 2 FAILED**. Both failures are open; see section 7. |
| Library tests, historical | 2,128 passed / 0 failed / 4 ignored **at the earlier audited commit**. History, not the current state, and it does not supersede the line above. |
| Integration targets, historical | 92 of 92 green, 2,623 assertions, 18 ignored, at that same earlier commit |
| With the experimental gate | `cargo test --features experimental-ap1 --lib` |
| Privacy screens | `scripts/check-artifact-privacy.sh`, `scripts/check-private-keys.sh` |
| Screen self-test | `scripts/privacy-scanner-controls.sh` — reports **69 PASS lines**, which are *not* 69 controls; see section 7 |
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

---

## 7. Two counts on this page that are easy to misread

**The library result.** The latest full library run is **2,191 passed and 2
failed**. The two are `econ_node::tests::five_nodes_synchronize` and
`econ_node::tests::sq783_a_legacy_operation_record_does_not_outrank_a_tombstone`.
Both passed when re-run on their own. That is evidence of **intermittency, not of
a clean suite**, and both are open. The earlier 2,128 / 0 / 4 figure belongs to a
previous commit and is kept above only so the two are not confused. A focused
re-run does not replace a full-suite failure.

**The screen self-test.** `privacy-scanner-controls.sh` prints `controls: 69
passed, 0 failed`. That counter increments once per emitted line. The script
contains **16 distinct control assertions**; loops multiply them — one line per
fixture, one per shell, and **one line per entry in
`scripts/privacy-exceptions.tsv`** (8 entries today). So adding a single reviewed
exception raises the reported number by one **without anyone writing a new
control**, which is exactly what happened when it went from 68 to 69. Read the 69
as "every control passed", never as "there are 69 controls".

**Neither number is evidence that this code has been audited.** Nobody outside
the project has reviewed it. [`PUBLICATION.md`](../../PUBLICATION.md) states the
same figures from the publication side.
