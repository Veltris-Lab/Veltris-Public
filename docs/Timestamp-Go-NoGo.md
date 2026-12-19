# Timestamp Consensus — Go / No-Go (G-03)

Phase 84A recommendation and dependency graph. **Nothing was implemented.**

## Correction to the Phase 84 report

Phase 84 recommended that timestamp consensus "be registered as a separate
governance item". **It already is.** G-03 (*Block timestamp policy*) exists in
[Protocol-Governance.md](Protocol-Governance.md), is marked a **mainnet
blocker**, has an option matrix at D-03 in
[Protocol-Decisions.md](Protocol-Decisions.md), and `Rule::TimestampBounds`
already exists in `src/activation.rs`, unscheduled on every network.

Phase 84 did not need to create the item. What it added was **evidence that
G-03 gates G-07**, which was not previously recorded. That dependency is the
main structural output of this phase.

## Recommendation

### **Package C — median-time-past validity rules, plus a difficulty algorithm that does not trust timestamps.**

Adopt in two separable parts:

**C-validity** (identical to Package A):
```
ts > MTP(11)
ts <= now + 1800          # 30 minutes
```

**C-retarget** (the part that distinguishes it):
```
retarget endpoints are MTP(11) at each end, not raw timestamps
span is clamped to [W*T/4, W*T*4] before use
```

### Why it is the safest

It is the only candidate that **closes** the attack this phase exists to
address, rather than bounding it. Measured: a boundary-block attacker moves the
retarget input by 6.8×10¹⁴ under today's rules, by ~10% under Package A, and by
**nothing** under C. The reason is structural rather than parametric — a median
endpoint cannot be moved by one block, so the attack requires an actual sustained
majority across a specific 11-block window, and the 4× span clamp bounds even
that.

Package A leaves Bitcoin's time-warp residue in place. Bitcoin has lived with it
because retrofitting is expensive; Veltris has not launched, so it does not have
to inherit it.

### Why it is easiest to audit

Its **validity surface is identical to Package A's** — the well-understood
Bitcoin rules, with the same two predicates and the same measured 0.08% honest
cost. A reviewer familiar with Bitcoin can audit C-validity by inspection.

The retarget changes are two lines of arithmetic with no new state, no new
serialization, and no clock access. C is *more work to test* than A, but it is
not harder to reason about.

### Why it suits Veltris specifically

At the participation Veltris will actually launch with — a handful to a few
dozen CPU miners — attack row 10 (few-miner collusion) is the realistic threat,
not a 51% adversary. With five miners, two colluding parties frequently hold the
boundary block by luck alone. Package A gives them the retarget outright.
Package C's span clamp bounds the damage per window to the ±1 step that already
exists.

### Why not the alternatives

- **Package B** is disqualified on measurement: 26–37% honest rejection at
  realistic skew, and it makes partition and NTP attacks worse. Its simplicity
  does not survive the numbers.
- **Package A** is acceptable and would be a defensible choice if C's retarget
  changes were judged too risky to specify correctly before genesis. It is the
  fallback, not the recommendation.
- **Status quo** is not viable for mainnet, per G-03's existing blocker status
  and Phase 84's finding T-1.

### How it supports the G-07 difficulty redesign

This is the load-bearing part.

G-07 must choose among windowed, EMA, ASERT, LWMA and DigiShield retargets. Every
one of them consumes timestamps, and **the more responsive designs are more
exposed to manipulated ones**. Under today's rules the comparison is not
well-posed; under Package A it is well-posed but every candidate inherits a ±10%
input error that the responsive algorithms amplify.

Under Package C, the retarget consumes a **median-derived, clamped** input. That
makes the G-07 comparison meaningful *and* lets G-07 choose a responsive
algorithm without that responsiveness becoming an attack surface — which matters
because Phase 84's other finding is that the current sluggish ±1/16× ladder
cannot track plausible participation.

**C-retarget and G-07 touch the same function.** They should be specified
together, in one change, rather than sequentially.

## Conflict found — this must be decided explicitly

**Any future-drift bound destroys the property that validation is a pure
function of `(state, block)`.** Veltris has that property today: no validation
path reads the clock. D-03 identifies this and correctly treats it as valuable.

I did **not** treat this as a hard stop, and the reasoning should be visible so
it can be overruled:

1. Every surveyed chain accepts clock dependence for the upper bound. No
   production chain achieves a future bound without one.
2. Without an upper bound, a colluding majority drags the chain's median ahead of
   real time and permanently excludes honest miners (attack row 11). A purely
   clock-free package is not merely weaker — it has a **worse** failure mode.
3. The dependence is confined to the upper bound and to blocks at the tip.
   Historical re-validation on the v1 and v2 load paths is unaffected, because a
   stored block's timestamp only recedes further into the past. The property is
   lost for *tip acceptance*, not for *replay*.

**If preserving pure-function validation is judged more important than bounding
future timestamps, the correct package is A/C with rule 2 removed** — and
attack row 11 must then be accepted in writing. That is a decision for the
project, not for this phase.

## Prerequisites that are not consensus changes

Both must ship with, or before, any package:

- **TS-1** — `P2pError::Chain(_) → Misbehavior::InvalidBlock` scores 100 against
  a ban threshold of 100, so a single timestamp rejection bans an honest peer
  instantly. A too-far-future block must be a **deferred** outcome, not
  misbehavior. Non-consensus; fixable now.
- **TS-4** — `now_unix_seconds()` panics on a pre-1970 clock. Validation paths
  need a non-panicking read.

And one operational requirement, from finding TS-2: **slow-clocked miners are
excluded silently**, so an operator-facing clock check (`veltris doctor`) and a
clear error message are mandatory, not polish.

## Dependency graph

```mermaid
graph TD
    TS1["TS-1: peer-ban reclassification<br/>(non-consensus, ready now)"]
    TS4["TS-4: non-panicking clock read<br/>(non-consensus, ready now)"]
    G03["G-03: block timestamp policy<br/>(this phase — recommends Package C)"]
    G07["G-07: difficulty representation<br/>(Phase 84 — blocked)"]
    RETARGET["Retarget algorithm choice<br/>(windowed / EMA / ASERT / LWMA)"]
    INTERVAL["Target block interval<br/>(re-derive; do not inherit 150s)"]
    GENESIS["Genesis parameters<br/>(starting difficulty, genesis timestamp)"]
    EMERGENCY["Emergency recovery rules<br/>(hashrate-exodus escape hatch)"]
    POW["VeltrisHash activation<br/>(blocked by Phase 83 + G-07)"]
    G04["G-04: signature domain separation"]
    TS3["TS-3: transaction timestamp policy"]
    LAUNCH["Mainnet genesis"]

    TS1 --> G03
    TS4 --> G03
    G03 --> G07
    G03 --> RETARGET
    G07 --> RETARGET
    RETARGET --> INTERVAL
    RETARGET --> EMERGENCY
    INTERVAL --> GENESIS
    G07 --> GENESIS
    POW --> INTERVAL
    G04 --> TS3
    TS3 --> LAUNCH
    GENESIS --> LAUNCH
    EMERGENCY --> LAUNCH
```

### Reading the graph

- **G-03 is the root of the difficulty cluster.** Nothing downstream of it can be
  settled first. This is the dependency Phase 84 discovered and this phase
  confirms.
- **TS-1 and TS-4 are the only items with no prerequisites.** They are
  non-consensus and can be fixed immediately, independently of every decision
  above them.
- **`next_difficulty` is touched by both G-03 (C-retarget) and G-07.** They
  should be one change, not two.
- **The target block interval depends on the PoW decision**, because VeltrisHash's
  absolute hash rate determines what interval is achievable — so Phase 83's
  blocked VeltrisHash decision feeds this cluster too.
- **TS-3 (transaction timestamps) hangs off G-04**, not off G-03. It is a
  separate, lower-severity track that happens to share a field with the
  signature preimage, and both are cheap only before genesis.

## Status

| Item | Status after this phase |
|---|---|
| G-03 | **Recommendation made (Package C). Not decided, not implemented.** |
| G-07 | Still blocked. Unblocked by a G-03 decision, not by this document. |
| TS-1 | **New finding.** Non-consensus, unfixed, ready to fix. |
| TS-2 | **New finding.** Inherent cost of any median lower bound; needs diagnostics. |
| TS-3 | **New finding.** Low severity, pre-genesis window only. |
| TS-4 | **New finding.** Non-consensus, unfixed, trivial. |
| `Rule::TimestampBounds` | Still unscheduled on every network. Unchanged. |
| VeltrisHash activation | Still blocked. Unchanged. |

No consensus code, block serialization, difficulty algorithm, genesis
parameter, network configuration or activation schedule was changed.
