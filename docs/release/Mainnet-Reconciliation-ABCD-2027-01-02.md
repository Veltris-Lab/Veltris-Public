# The 31 criteria, sorted into what blocks safety, what I do, what you decide, and what only other people can supply

Written 2027-01-02. The master acceptance register is the record and is **not
altered by this document**; this is a re-cut of the same 31 criteria along the
four lines that were asked for, plus a recommendation on every genuine policy
decision.

**The tally it re-cuts:** PASS 10 · FAIL 3 · NOT VERIFIED 4 · OPEN 9 ·
BLOCKED 5 = 31. M-20 moved OPEN → PASS on 2027-01-02 when its fuzz evidence was
published; nothing else has moved.

A criterion appears in **exactly one** group below and the groups sum to 31:
**A 19 · B 7 · C 0 · D 5**. Group C holds decisions rather than criteria, which
is why it contributes nothing to the sum. Where a group-A blocker's remaining
work is mine, that is stated in its row rather than by listing it twice — the
register's own arithmetic fault was caused by a criterion appearing in two
places, and it is not repeated here. Group A includes the safety criteria that
already **pass**: a satisfied consensus rule is still a consensus rule, and
moving it out of the safety group to make the group look smaller would be the
same dishonesty in a different direction.

---

## The short version

**The public testnet can be launched. Mainnet cannot, and the gap is not
paperwork.**

Ten criteria pass. Three fail outright and every one of the three is a
*consensus* matter needing your authorization before a line is written. Four are
unverified and all four are mine to verify. Nine are open, of which I can close
six without you. Five are blocked and four of those five are blocked on **other
people existing** — which no amount of engineering produces.

So the honest separation is this: **what is ready to be public is the testnet**,
and it is ready now apart from one address that does not exist yet. Mainnet is
not close, and the reason is not a missing feature — it is that nobody
independent has ever audited the code, reproduced the genesis, or run a node.

---

## Group A — genuine production safety blockers

Consensus correctness, monetary integrity, wallet security, unauthorized-spending
prevention, chain recovery, and demonstrated release-blocking defects. **None of
these may be amended, staged or waived.** Where the work is mine I say so, and
those rows are not also counted in group B.

| ID | What it is | Status | Whose work |
|---|---|---|---|
| **M-04** | Fork-activation mechanism. The registry exists and is **inert** — enforcement is absent from the shipping chain. | **FAIL** | **Yours to authorize first** (a consensus change), then mine to implement |
| **M-05** | Protocol version negotiation and a rolling upgrade without synchronized restart. | **FAIL** | **Yours to authorize** (a frozen-protocol governance decision), then mine |
| **M-21** | The consensus regression suite is green; the **enforcement half does not exist** — no workflow fails a change to the lockdown file without a governance reference. | **FAIL** | **Mine.** CI guard, small, no consensus change |
| **M-12** | Every Critical/High closed against the intended shipping source, each regression-tested. Cycles 7–28 are not reconciled into one register. | **NOT VERIFIED** | **Mine** |
| **M-18** | Storage v2 default, with migration **and rollback** verified on a ≥100k-block chain. | **NOT VERIFIED** | **Mine**, with one caveat below |
| **M-30** | No privileged keys — structurally true, unconfirmed externally. | **NOT VERIFIED** | Depends on M-11 |
| **M-11** | Independent external audit of consensus, storage, cryptography and networking, published after coordinated disclosure. | **BLOCKED** | **Other people.** See the recommendation — this is the one I will not propose amending |
| **M-08** | Mainnet genesis finalized and reproduced identically by ≥3 independent parties. | **BLOCKED** | Yours to run, other people to reproduce |
| **M-14** | Authenticated spending boundary. **Passes as written** — the criterion is about the boundary, and the boundary holds. Participants still cannot spend. | **PASS** (criterion) | Decision + mine; see [M-14-Decision-2027-01-02.md](M-14-Decision-2027-01-02.md) |
| **M-13** | Wallet passphrase encryption, both platforms, with the recorded no-scripted-Windows-source limitation. | **PASS** | done |
| **M-29** | Emission: terminal issuance exactly 4,000,000,000,000,000 stardust = 40,000,000 VLTR, last subsidy at height 940,000, test-locked. | **PASS** | done |
| **M-01** | Block-size and transaction-count limit, `MAX_BLOCK_BODY_BYTES` = 1,000,000, both boundary tests green. | **PASS** | done |
| **M-02** | Timestamp policy, accept and reject boundaries green. | **PASS** | done |
| **M-06** | Signature domain separation — chain-id in the sighash, replay across chains rejected. | **PASS** | done |
| **M-07** | Difficulty response under ≥10× influx and ≥90% exodus, accepted. | **PASS** | done |
| **M-20** | Continuous fuzzing: 613,336 CPU-seconds, 17,943,222,179 executions, 23 targets, 46 shards, zero crashes, **published 2027-01-02**. | **PASS** | done |
| **M-26** | Release integrity: provenance, checksums, authentication, independent verification by ≥2 parties. | **OPEN** | Custody is yours; everything else is ready |
| **M-27** | Backup and restore verified **on a clean machine, from documentation alone**. | **OPEN** | **Mine** — a hosted CI runner is a clean machine |
| **M-10** | The launch gate, flipped in a dedicated reviewed commit, last. | **BLOCKED** by design | **Yours**, and only after everything else |

**The M-18 caveat, stated rather than buried.** A 100,000-block chain has to be
produced before migration and rollback can be measured at that scale. On the
private development network that is mining time, not a consensus change, and it
is the kind of thing that runs unattended. I have not yet established how long,
and I will not claim M-18 is a small item until I have.

**The M-14 subtlety, because it is easy to misread.** M-14 is written as a
boundary criterion and it passes: nothing network-accessible can spend, and local
spending is gated. It is *not* a transfers-work criterion. So the register is
right and the product is still incomplete, which is why the decision document
exists. **A currency whose holders cannot transfer is not a currency**, and that
shortfall is real even though no criterion records it as a failure.

---

## Group B — technical work I complete without asking you

Six criteria and several parts. I will not ask for authorization for any of it.

| ID | What I do | Needs you? |
|---|---|---|
| **M-09** | Reconcile the documented consensus surface against what the shipping code actually enforces at HEAD. Documentation follows the code, never the reverse — the confirmed rules do not change. | no |
| **M-15** | The combined-flood cause. The accept throttle passes; the combined case is unexplained, and an unexplained bound is not a bound. | no |
| **M-17** | The ≥72-hour soak of the shipping stack. Hosted CI cannot hold a job that long, so this runs on this machine and is **labelled same-host**, which is not independent evidence and will not be presented as any. | no |
| **M-19** | The Linux build and a clean full suite, on hosted CI. Multi-day live operation is the part that needs a host that stays up. | no (partly) |
| **M-24** | The monitoring and alerting configuration, and the three drills — node-down, no-peer, chain-stalled — against what exists. Alerting **over every seed** waits on seeds existing. | no (partly) |
| **M-25** | The incident drill and its postmortem, as soon as there is a live network to hold it on. | no, once live |
| **M-31** | Draft every piece of the launch communications: genesis parameters, authenticated seeds, release integrity, operator instructions, risk disclosures, the no-value disclaimer. **Publishing them is yours.** | drafting no, publishing yes |

Plus, not criteria but on the same list: the Windows pipe-DACL measurement
against a second account (hosted CI can create one; this machine cannot), the
relay intermittent's integrated regression, and the remaining M-14 engineering
items 1, 2, 3, 5 and 6.

---

## Group C — your decisions, in one list

Ten, each with my recommendation. Nothing below is me asking you to re-decide
something already decided.

| # | Decision | My recommendation |
|---|---|---|
| **C1** | Authorize publication of the participant packages as an **evaluation** release, clearly labelled, not as an accepted production release. | **Yes.** The documents, checksums and honest limitations all exist. Nothing gets more ready by waiting. |
| **C2** | Authorize reopening Debian for **one** consolidated restoration session. | **Yes.** Every preparatory item that does not need you is done; G4's rollback is now tested. |
| **C3** | Which build runs the restored bootstrap: the accepted release, or an `experimental-ap1` build that loads the historical `node.toml` as written. | **The accepted release**, with a restoration config beside the preserved original. The Tor ingress it drops was already recorded unreachable. |
| **C4** | Signing custody: move the encrypted secret to removable media, separate the two paper sheets, publish the public key. **The key already exists** — no generation. | **Do all three in the same session.** Until then releases stay honestly UNSIGNED. |
| **C5** | M-14's confirmation surface: terminal, or a separate desktop. | **Terminal now for the testnet, separate desktop before mainnet.** Reasoning in the decision document. |
| **C6** | Whether the installer may provision a service account for Model 1. | **Yes** — and the node must never create it itself. |
| **C7** | Authorize the consensus work behind **M-04 and M-05**. No line is written without this. | **Yes, and soon.** A chain with no activation mechanism cannot be safely fixed after launch. |
| **C8** | Accept or reject the staged-launch amendments below. | Accept the four marked *recommended*; reject the one marked *not recommended*. |
| **C9** | Flip `PARTICIPANT_SIGNING_ACCEPTED`. | **Not yet.** After C5, C6, the engineering, and independent review. |
| **C10** | Flip `mainnet_launchable`. | **Not yet, and not close.** Last act, after everything. |

---

## Group D — external adoption and operational maturity

Independent operators, long-term observation, community participation,
infrastructure diversity. **No engineering shortens these**, and nothing in this
project may count a virtual machine on your computer or an AI as an independent
operator or reviewer.

| ID | What it needs | Earliest it can start |
|---|---|---|
| **M-03** | 30 consecutive days of live multi-node testnet on the shipped PoW | the day the bootstrap is reachable |
| **M-22** | 90 consecutive days, **≥10 genuinely independent operators**, surviving a reorg, an upgrade and a seed outage | the day the first independent operator joins |
| **M-23** | ≥3 geographically distinct seeds on independent infrastructure, ≥99% over 30 days | when volunteers exist |
| **M-16** | One real security report processed end to end | when a reporter exists |
| **M-28** | Third-party reproduction of the genesis (the policy and testnet halves already **PASS**) | with M-08 |

**M-22's clock has not started and cannot start today**, because the network has
no published address. That single missing item — not a feature, an address — is
what stands between the current state and the start of every clock in this group.

---

## The staged-launch amendments I propose

Each says what is relaxed, what is lost, and what is published so nobody is
misled. **None of them touches consensus, supply, emission, genesis or proof of
work, and none is applied by this document.**

### Amendment 1 — M-03 and M-22's observation periods run *after* a declared Stage 1 — **recommended**

**Relaxed:** mainnet genesis may occur before 30 and 90 consecutive days of
multi-operator testnet have accumulated, *provided* every group-A criterion is
satisfied first.

**Lost:** the long-run evidence that the network survives time. A defect that
only appears after weeks of operation would appear after launch instead of
before.

**Published:** that the network is in Stage 1, how many independent operators
there actually are, and how long it has actually run. Real numbers, updated, not
a label.

**Why recommended:** the observation periods measure elapsed time with other
people present. One person with one computer cannot manufacture either, and
holding a finished, audited chain indefinitely for a clock that cannot start is
not caution — it is a different failure. The condition that every group-A
criterion comes first is what keeps this honest.

### Amendment 2 — M-23's three seeds become one disclosed seed at Stage 1 — **recommended**

**Relaxed:** launch with a single authenticated bootstrap rather than ≥3 on
independent infrastructure.

**Lost:** redundancy. One seed going down means new nodes cannot find the
network until it returns. Existing peers keep working.

**Published:** the single-bootstrap limitation in those words, in the launch
communications and in the participant bundle — which already says it.

**Why recommended:** this is already the disclosed reality of the testnet and
disclosing it is the whole remedy. It is an availability limit, not a security
one, and it resolves itself the moment anyone else runs a node.

### Amendment 3 — M-17's soak may be same-host, labelled — **recommended**

**Relaxed:** the ≥72-hour soak may run on this machine.

**Lost:** independence. It shows the software is stable for 72 hours; it shows
nothing about a network of separate machines.

**Published:** the label, on the evidence itself, permanently.

**Why recommended:** the alternative is no soak evidence at all, and a labelled
same-host soak is strictly more informative than nothing as long as it is never
cited as the multi-host result.

### Amendment 4 — M-25's drill may be rehearsed before a live network exists — **recommended**

**Relaxed:** the incident drill may be conducted against a local fixture fleet
rather than the live testnet, with a written postmortem, and repeated against the
live network once there is one.

**Lost:** realism. A rehearsal is not an incident.

**Published:** both, distinctly, with the rehearsal never retired by the real one.

### Amendment 5 — M-11's independent audit — **NOT RECOMMENDED, and I will not propose a form of it**

This is the requirement most tempting to stage and the one that must not be.
No audit has happened. AI-assisted review is not an independent human audit and
will not be presented as one; neither is a green test suite, a hosted CI run, or
this document.

**My recommendation is to keep M-11 exactly as written and accept its
consequence**, which is concrete and not a delay tactic: **mainnet does not
launch until a real person who is not you has audited consensus, storage,
cryptography and networking.** Until then the thing that is public is the
testnet, where coins have no value and a missed defect costs nobody anything.

That is not a hold on the project. It is the difference between launching a
currency and launching a liability, and it is the one place where waiting is
cheaper than proceeding.

---

## What genuinely prevents what

**Prevents public connectivity — one item.** The public testnet has no published
authenticated bootstrap address. `peers = []`, the seed files carry reserved
documentation addresses, `DEFAULT_SEEDS` is empty by design. Everything else a
participant needs exists: packages for both platforms, checksums, install,
wallet, mining and troubleshooting instructions, and an honest limitations list.
**One consolidated session with you produces that address.**

**Prevents mainnet — twenty-one items**, which is simply 31 minus the 10 that
pass: 3 failing (M-04, M-05, M-21), 4 unverified (M-09, M-12, M-18, M-30),
9 open (M-03, M-16, M-17, M-19, M-24, M-25, M-26, M-27, M-31) and 5 blocked
(M-08, M-10, M-11, M-22, M-23). Counting them is less useful than ranking them,
so ranked by what would actually hurt:

1. **M-11** — nobody independent has audited this. Everything else is recoverable.
2. **M-04/M-05** — no way to ship a consensus fix after launch.
3. **M-14's function** — participants cannot transfer. Not a criterion failure,
   and still a reason the product is not the product.
4. **M-08** — no mainnet genesis, and no third party to reproduce it.
5. **M-18/M-27** — chain recovery unproven at scale and on a clean machine.

Everything else is time, other people, or work already scheduled.
