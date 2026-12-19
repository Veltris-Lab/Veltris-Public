# M-22 — qualification and evidence plan

**Status: PREPARED, NOT STARTED.** Prepared 2026-12-17. The public testnet is not
running, the count is at **zero days and zero independent operators**, and nothing
in this document starts, restarts or schedules anything.

## The criterion, unchanged

> **M-22 — Public testnet run at scale.** The public testnet has run ≥90
> consecutive days with ≥10 independent operators, surviving at least one reorg,
> one upgrade, and one seed outage. — `docs/Mainnet-Criteria.md`

**Ninety days, not fifty.** [`M-22-Amendment-Proposal.md`](M-22-Amendment-Proposal.md)
proposed reducing the window to 50 days and remains **NOT ADOPTED**; the
instruction establishing this plan restates the requirement as ninety consecutive
qualifying days, so that proposal should be marked superseded rather than left
open to be adopted by drift.

## Why this is the longest pole

Current state, measured: **0 of 90 days, 0 of 10 independent operators, 0 of the
3 survival events.** The clock reads zero, cannot be compressed, and cannot start
until the network runs. It is longer than any audit, volunteer or paid, and it
does not depend on the audit-funding decision in either direction.

---

## 1. Ten independent operators

### 1.1 What counts, and what explicitly does not

**Multiple virtual machines on one physical host do not count as independent
operators.** Neither does:

* several nodes behind one residential connection or one NAT;
* several instances in one cloud account, or one region of one provider;
* nodes the founder operates, pays for, or can reach with their own credentials —
  **the founder counts as at most one operator, and on current evidence as that one**;
* a node whose operator will not be named.

An **independent operator** is a distinct person or organization, named or stably
pseudonymous, running a node on infrastructure they control, which is not
founder-controlled, not on the founder's LAN, and not in an account the founder
can administer.

### 1.2 How each one is evidenced

| evidence | produced by | independently checkable? |
|---|---|---|
| **Operator attestation** — a signed statement naming the operator, the node identity, the infrastructure (provider or "own hardware, own premises"), and that none of §1.1's exclusions apply | the operator | **Partly.** The signature binds the statement to a key, not the key to a distinct person |
| **Distinct network origin** — the node's observed address resolves to a distinct autonomous system, and at least seven distinct ASNs across the ten | the bootstrap's own connection log | **Yes**, by any peer that sees the same connections |
| **Distinct uptime pattern** — independent nodes do not start, stop and lose connectivity in lockstep | any observer keeping a peer log | **Yes.** Correlated downtime across "independent" nodes is the signal that they are not |
| **Independent confirmation** — at least three operators publish their own view of the peer set, not relayed through the founder | the operators | **Yes**, and this is the strongest single item |
| **A published roster** — operator, node identity, provider or self-hosted, start date, and whether the founder has any relationship to them | the project | **Yes**, and auditable against the three rows above |

### 1.3 The limit, stated rather than papered over

**None of this cryptographically proves ten distinct people.** A determined
operator could run ten nodes at ten providers and attest ten times. What the
evidence above does establish is that passing M-22 requires a deliberate,
sustained, documented deception rather than a configuration convenience — and
that a reader of the roster can see exactly what was and was not verified.

The project states this limit in the M-22 evidence record rather than claiming an
independence it cannot prove.

---

## 2. Ninety consecutive qualifying days

### 2.1 What a qualifying day is

A day qualifies when **all** of the following held for that UTC day:

1. The chain advanced — at least one block accepted, with no gap longer than the
   stated maximum inter-block interval times a published tolerance.
2. **At least ten independent operators' nodes were reachable**, by the §1.2
   measurements, for the majority of the day.
3. No chain reset, genesis change or consensus failure occurred.
4. No node was running a build outside the published, supported set.

**The count restarts at zero** on a consensus failure, a chain reset, or a genesis
change. It restarts, not pauses, and this is the point of the criterion: 90 days
means 90 days of the network as it will be, not 90 days of attempts.

A **day below ten operators** does not restart the count but does not qualify
either, so the window simply does not close until ninety qualifying days have
accumulated consecutively without a resetting event.

### 2.2 How the days are evidenced

* **A continuous public chain-state record** — height, tip hash, timestamp,
  observed peer count — published at a fixed interval from **at least two nodes
  run by different operators**, so that no single party's record is the only one.
* **Each operator's own uptime record**, published by that operator.
* **The chain itself** is the primary artefact: block timestamps and heights are
  checkable by anyone who syncs, for the whole window, after the fact.
* **A gap in the record is treated as a non-qualifying day**, not as a qualifying
  one with missing paperwork. The default is "did not qualify".

### 2.3 Who checks it

Not the founder alone. The count is confirmed by **at least two operators who are
not the founder**, each publishing their own tally and the data behind it. A
disagreement between tallies is published and resolved against the chain, not
against whoever's node is authoritative — because no node is.

---

## 3. The three survival events

Each must be **demonstrated and recorded from more than one node's view**. A
single node's log of a reorg is a single node's log.

### 3.1 A reorg

| | |
|---|---|
| **What it is** | The network converges after two valid competing chains, with at least one block reorganized out |
| **How it happens** | Deliberately: two miners partitioned briefly, then reconnected. Waiting for one to happen by chance is not a plan |
| **Evidence** | The orphaned block(s), the surviving chain, and **the reorg recorded independently by at least three operators** including the depth and the height at which it resolved; no node left on the losing chain afterwards; no funds double-counted |
| **Also closes** | M-04 needs a real fork on testnet, so the work is shared |

### 3.2 An upgrade

| | |
|---|---|
| **What it is** | A coordinated version change across the operator set, with the network continuing |
| **How it happens** | A published version, a published window, operators upgrading on their own schedule within it |
| **Evidence** | Both versions observed on the network simultaneously during the window; the chain advancing throughout; **every operator's before-and-after version recorded by that operator**; no fork attributable to the version difference; the upgrade's own release provenance verifiable |
| **Also closes** | M-05 needs a rolling upgrade on testnet |

### 3.3 A seed outage

| | |
|---|---|
| **What it is** | Every published seed is taken down and the network keeps running and keeps accepting new joiners' existing peers |
| **How it happens** | Deliberately, announced in advance, for a stated duration |
| **Evidence** | The seeds confirmed down from outside; the chain advancing throughout; **peer counts from at least three operators showing the network held**; the seeds' return, and a new node joining after it |
| **Note** | `DEFAULT_SEEDS` is empty in the shipped client, so a new node during the outage has nothing to bootstrap from by design. The criterion is that the **running** network survives, not that new nodes can join without seeds |

---

## 4. Prerequisites before the count can start

None of these is authorized by this document.

| # | prerequisite | status |
|---|---|---|
| 1 | The testnet is running again | **not done** — see [`03-Testnet-Recovery-Plan.md`](mainnet-readiness/03-Testnet-Recovery-Plan.md) and §5 of the preparation report |
| 2 | **M-23** — at least three independent seeds on independent infrastructure | **not done.** `DEFAULT_SEEDS` is empty and nothing serves the published address |
| 3 | A bootstrap not on founder-controlled hardware or the founder's LAN | **not done.** This requirement was not met at launch either |
| 4 | A published notice procedure for when the network stops | **not done.** Its absence is the whole of the 2026-12-05 record |
| 5 | Nine other people willing to run a node for three months | **not started.** Not a technical problem and not solvable on this computer |
| 6 | The public status corrected, so nobody is recruited on a false picture | **drafted, not published** — `docs/public/prepared-2026-12-15/` |

**Prerequisite 6 comes before prerequisite 5.** Recruiting operators while the
public record still says the testnet has not launched, and while the
founder-mined block is undisclosed, would be recruiting on a false picture. The
disclosure is not a nicety here; it is a precondition for asking anyone to
participate.

---

## 5. What would make this fail quietly

Recorded now, so it is harder later:

* **Counting the founder's own machines.** The single most likely shortcut, and
  explicitly excluded in §1.1.
* **Letting a gap in the record count as a qualifying day.** §2.2 defaults it to
  non-qualifying for exactly this reason.
* **Waiting for a reorg instead of causing one**, and then describing a chance
  event, or none, as the demonstration.
* **A single-party tally.** §2.3 requires two non-founder tallies because a
  self-reported 90 days is not evidence of 90 days.
* **Reducing the window to fit a schedule.** The 50-day proposal is on the books,
  unadopted; it should be marked superseded rather than left available.
