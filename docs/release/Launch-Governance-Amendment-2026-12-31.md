# Launch governance amendment — 2026-12-31

**Status: ADOPTED by the project owner on 2026-12-31.** This is not a proposal.
It supersedes the *scope* of `M-22-Amendment-Proposal.md` (which argued 90 days
down to 50) without deleting it; that document and
`M-11-Amendment-Proposal-2026-12-17.md` remain in the record as history.

## What this amendment does, in one sentence

It separates **essential cryptocurrency safety** — which is unchanged and
unweakened — from **network-maturity objectives**, which are moved from absolute
initial-launch prerequisites to subsequent milestones, with their risks disclosed
rather than hidden.

## What this amendment does NOT do

- **It marks nothing as passed.** Not one criterion's disposition changes. The
  tally stays **9 satisfied, 22 outstanding, 31 actual criteria**.
- **It does not retrospectively classify an unsatisfied requirement as
  satisfied.** A moved requirement is still unsatisfied; it is moved, and said to
  be moved, and the evidence it will still need is written down below.
- **It does not weaken any protection** listed under "Unchanged" below.
- **It does not authorize a new public testnet.** The historical
  `veltris-public-testnet-1` is the network, with its original genesis
  `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`.
- **It does not amend M-11.** See §5.

---

## 1. The amendments

### A-1 — Independent operator count

| | |
| --- | --- |
| **Was** | Part of **M-22**: *"≥ 10 genuinely independent operators"*, an absolute prerequisite of initial public launch |
| **Now** | A **decentralization milestone**, to be satisfied after launch |
| **Unchanged** | AI systems, and multiple virtual machines on the owner's computer, **do not count** as independent operators. That exclusion is not amended and is not amendable |

**Risk accepted.** A network run by one operator can be **stopped, censored or
reorganized by that operator**. Until this milestone is satisfied Veltris is
**not decentralized in practice**, whatever its code permits, and participants
must be told so in plain language in the download material.

**Evidence still required to declare it satisfied.** Ten operators who are not
the owner, not each other, and not processes on one machine: distinct people,
distinct networks, each running a node they control, each able to be contacted
independently. Self-attestation by one party on behalf of several does not
qualify.

### A-2 — Independent bootstrap infrastructure count

| | |
| --- | --- |
| **Was** | **M-23**: *"≥ 3 geographically distinct bootstrap hosts"*, an absolute prerequisite |
| **Now** | An **infrastructure milestone** |
| **Unchanged** | `DEFAULT_SEEDS` remains empty by design, and bootstrap remains address-only per `Static-Bootstrap-Policy.md` §1.2, §1.4 |

**Risk accepted.** One bootstrap is **one point of failure**. If it is offline,
**new participants cannot find the network at all**. Peers that already know
each other may continue; nobody new can join. Availability must therefore not be
described as continuous.

**Evidence still required.** Three bootstrap endpoints, under three operators who
satisfy A-1's independence test, on three distinct networks, each reachable and
each published through the authenticated bootstrap channel.

### A-3 — Sustained operation period

| | |
| --- | --- |
| **Was** | Part of **M-22**: *"90 consecutive days"* of public testnet operation, an absolute prerequisite |
| **Now** | A **network-maturity milestone** |

**Risk accepted.** Faults that only appear over weeks — difficulty drift, storage
growth under sustained load, reorg handling, an upgrade performed on a live
network — will now appear **in public, with participants present**, instead of
during a soak. This is the most consequential of the four amendments and it is
the one whose risk is hardest to bound.

**Evidence still required.** The original criterion's substance, unchanged in
kind: a continuous operating period with a surviving reorg, a surviving upgrade,
and a surviving restart, recorded with dates and heights.

### A-4 — Founder-operated bootstrap, permitted with disclosure

| | |
| --- | --- |
| **Was** | Not contemplated; the criteria assumed independent infrastructure from the start |
| **Now** | **Permitted** as the initial posture, on condition of transparent disclosure |

**Conditions, all mandatory.**

1. The bootstrap node **does not mine**. Verified in configuration before
   activation, not asserted afterwards.
2. The download material states plainly that **one person operates the only
   bootstrap**, and what that means for availability and for censorship
   resistance.
3. No privileged founder control, hidden administrative functionality or
   unauthorized issuance is introduced. Nothing in this amendment creates one,
   and `public_testnet.rs` keeps **no privileged key at genesis** (M-30's
   structural half).
4. No personal information about the operator — identity, location, machine
   details, circumstances — appears in any public material.

---

## 2. The historical testnet record, preserved exactly

This amendment does **not** restart any clock, and the record is kept as it
happened:

- `veltris-public-testnet-1`, magic `0x564C5443`.
- Genesis `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`,
  **height 1**, tip
  `00a316c1f3fb42fbef3b8514dbcf2eda35450648721418597c5843bd66a8e5d0`.
- Issuance 100 VLTR. **Genesis allocation: none** — no premine, no faucet, no
  privileged balance.
- **It produced its first block.**
- **No independent miners participated.**
- **Its intended operating period was not completed.**

Those last three sentences are part of the public record and are not to be
omitted from launch material, summarized away, or described as a soft start.

---

## 3. Unchanged, and not amendable by this document

Every one of these remains exactly as it was. No part of this amendment relaxes,
reinterprets or defers any of them:

maximum supply and emission · consensus rules · genesis integrity · proof of work
· mining rewards · transaction authorization · signature verification ·
double-spend prevention · wallet security · private-key protection · block
validation · chain synchronization · transaction propagation · software
distribution authenticity · recovery and rollback.

Specifically: **40,000,000 VLTR maximum supply, final subsidized block at height
940,000**, and `mainnet_launchable: false` until M-10 is flipped as the last act
with every other criterion satisfied.

---

## 4. What this changes about the mainnet decision — and what it does not

Moving A-1, A-2 and A-3 out of the initial-launch prerequisite set **does not
bring mainnet closer**, because none of the four hard blockers is among them:

| Blocker | Why the amendment does not touch it |
| --- | --- |
| **M-20** — ≥ 1 CPU-week of clean fuzzing | A wall-clock requirement, defined in wall-clock terms |
| **M-11** — independent human security audit | Not amended. See §5 |
| **M-14** — participants cannot spend; `PARTICIPANT_SIGNING_ACCEPTED = false` | **Unfinished essential software.** A currency whose holders cannot transfer is not a mainnet |
| **M-08** — mainnet genesis requires ≥ 3 independent witnesses | An independent-person requirement, and the ceremony is separately authorized |

Plus the open technical findings: **G-14** (fork-activation enforcement absent),
**M-12**'s remaining C-2 and H-6, **M-26** (release integrity / production
signing), and the open relay, S-46, S-48, S-35 and S-38 findings.

**M-14 is the one that matters most and is least often stated.** It is software
work, not administration, and it is the honest reason mainnet is not near.

---

## 5. Independent security review — deliberately NOT amended

**M-11 stands.** No amendment is made to it, and the reason is that it cannot be
amended into something this project can satisfy by itself without the amendment
being a fiction.

**The actual outstanding assurance.** There has been **no independent human
security audit of Veltris**. What exists is AI-assisted internal review across
28 cycles, a consensus-lockdown suite, fuzz targets, adversarial robustness
work, and a privacy-screening regime. That is substantial engineering evidence
and it is **not** independent assurance.

**The implication for a real-value mainnet, stated plainly.** Launching a
cryptocurrency that holds real financial value without an independent human
security audit means **accepting unquantified risk of a loss-bearing defect** in
consensus, authorization, signature handling, or wallet storage — a class of
defect that internal review, including AI-assisted internal review, is
structurally poor at finding, because the same assumptions that produced the code
produced the review of it.

**AI-assisted review is not an independent security audit and must never be
presented as one.** Neither are virtual machines on the owner's computer
independent reviewers or operators.

**The route that remains open** is the community audit route in
`Community-Audit-Proposal-2026-12-17.md`: public source, a published
vulnerability-reporting channel, and an open invitation to independent reviewers,
with **no promise of payment, tokens, allocations, donations, investment returns
or ownership** to anyone who participates.

---

## 6. Record of adoption

| | |
| --- | --- |
| **Directed by** | the project owner, 2026-12-31 |
| **Applied by** | this document, and the corresponding entries in the acceptance register addendum |
| **Criterion dispositions changed** | **none** |
| **Tally** | **9 satisfied / 22 outstanding / 31 actual criteria — unchanged** |
| **Supersedes the scope of** | `M-22-Amendment-Proposal.md` |
| **Does not amend** | M-11, M-20, M-14, M-08, or anything in §3 |
