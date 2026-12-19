# Proposal: amend mainnet criterion M-22 from 90 to 50 days

> **SUPERSEDED 2026-12-17 — NOT ADOPTED.** The instruction approving the
> community-first audit strategy restates M-22 as **ninety consecutive qualifying
> days** with ten independent operators, a demonstrated reorg, an upgrade and a
> seed-outage survival event. The 90-day window therefore stands and this
> proposal is closed. It is kept for the record rather than left open, because a
> criterion that is easier than the one on the books should not stay available to
> be adopted by drift. See
> [`M-22-Qualification-And-Evidence-Plan.md`](M-22-Qualification-And-Evidence-Plan.md)
> for how the 90-day requirement is evidenced.


**Status: SUPERSEDED, not adopted** (see the note above). `docs/Mainnet-Criteria.md` is not
changed by this document. If accepted, the change is made in a reviewed commit
that edits M-22 and cites this proposal.

## Current criterion

> **M-22 — Public testnet run at scale.** The public testnet has run ≥90
> consecutive days with ≥10 independent operators, surviving at least one reorg,
> one upgrade, and one seed outage. (`docs/Mainnet-Criteria.md`, M-22)

## Proposed criterion

> **M-22 — Public testnet run at scale.** The public testnet (`veltris-public-testnet-1`,
> running the exact mainnet proof of work) has run **≥ 50 consecutive days** with
> **≥ 10 independent operators**, and within that window has **survived at least
> one reorg, one coordinated upgrade, and one seed outage**, with **no open
> Critical or High security issue** at its end. A consensus failure, a chain
> reset, or a genesis change restarts the count.

## What is kept, unchanged

- **≥ 10 independent operators.** Independent means not controlled by the
  project: ten different people, each running at least one node that is
  reachable or observed by the seeds for **≥ 14 days** of the window.
- **At least one reorg, one upgrade, one seed outage.** These are the events
  that prove the network recovers; they are kept in full.
- **The security bar.** No open Critical or High issue at the end of the window;
  every incident in the window has a written post-mortem.
- **Everything else in Mainnet-Criteria.md** — external audit (M-11), seed
  infrastructure (M-23), signed releases (M-26), wallet encryption (M-13) and the
  rest — is unaffected.

## Why 50 days is enough, if the events are made to happen

90 days mostly buys *time for rare events to occur on their own*. With a small
early network, waiting is the wrong tool; the window is shortened and the events
are scheduled instead, announced in advance, with pass criteria fixed beforehand:

| Event | When (day) | How | Pass criterion |
|---|---|---|---|
| Seed outage | ~10 | Stop one seed for ≥ 6 h, announced | New nodes started during the outage join via the other two seeds; the stopped seed rejoins and catches up |
| Reorg | ~15–25 | Natural reorgs are likely with few miners; if none occurs, a controlled partition of two announced mining groups for ~1 h, then rejoin | A reorg of depth ≥ 1 observed and recorded by ≥ 2 independent operators; all nodes converge on one tip |
| Coordinated upgrade | ~25–30 | A non-consensus release (e.g. a fix accumulated since launch) published with notes; operators upgrade at will | ≥ 50% of observed nodes upgrade within 7 days with no chain split and no lost blocks |
| Second seed outage or upgrade (stretch) | ~40 | as above | as above |

The **30-day exact-PoW requirement (M-03)** is satisfied inside the same window,
because the public testnet runs the mainnet proof of work.

## Risks of the shorter window

- Fewer natural events and less operator churn are observed.
- Slow resource growth (disk, memory leaks) has less time to show; mitigated by
  the existing 72 h soak practice and by watching seed metrics daily.
- Ten independent operators in 50 days is the hard part; it depends on outreach,
  not on engineering.

## Effect on the schedule

| | Date |
|---|---|
| Public testnet launch (target) | 2026-10-30 / 31 |
| Day 50 | **2026-12-19 / 20** |
| Mainnet target | 2027-01-01 |

That leaves **~12 days** after day 50 for the mainnet genesis ceremony, the launch
release and its verification. M-22 stops being the bottleneck; these remain:

- **M-11 — independent external security audit** of the economic stack. Not yet
  engaged; audits typically take several weeks plus remediation. This is the
  most likely blocker for 2027-01-01.
- **M-23 — production seed infrastructure** requires *DNS seeds* and ≥ 30 days of
  ≥ 99% measured availability. The shipped node accepts **IP addresses only**
  (a documented policy decision), so M-23 needs either DNS-seed support or an
  amendment of its own; the 30-day availability clock can run inside the testnet
  window if the mainnet seed hosts are provisioned early.
- **M-13** wallet encryption, **M-16** disclosure channel, **M-26** signed
  releases and checksums verified by two parties, and the mainnet genesis
  ceremony (**M-08**).

## Decision requested

1. Accept, reject, or modify the 50-day M-22 text above.
2. If accepted: approve the event schedule, and who announces and runs each event.
