# Difficulty — Go / No-Go (G-07)

Phase 84 recommendation. **The phase stopped early** on a stop condition; this
document states what was established, what the modeling shows, and what must
happen before G-07 can be closed.

> **Later status (2026-10-02).** This Phase 84 record is kept as written. Its
> recommendation B was carried out: timestamp rules were decided and implemented
> (G-03), and the 16× ladder — with its `MAX_DIFFICULTY = 12` ceiling — was
> replaced before genesis by a compact target and integer ASERT, implemented in
> the frozen economic path (Phase 90). The Phase 84B simulations that chose ASERT
> were floating-point models. On 2026-10-02 the required hashrate shocks were run
> through the production `asert_next_target` instead, with an analysis of its
> `MIN_TARGET` and `pow_limit` bounds
> ([report](release/M-07-ASERT-Shock-Validation-2026-10-02.md)), and the project
> owner recorded Mainnet-Criteria M-07 as met. The ladder and its ceiling exist
> only in the legacy prototype chain; they are not part of current consensus.

## Recommendation

### **B — replace the difficulty system before genesis.**

### And: **VeltrisHash activation must remain blocked**, now on two counts.

The recommendation rests on the arithmetic and the participation modeling below,
not on preference. But the *specific replacement* cannot be chosen yet, because
of the finding that stopped the phase.

## Why the phase stopped

**Block timestamps are entirely unvalidated.** No future-drift limit, no
median-time-past, no monotonicity. `BlockError` has no timestamp variant.

Verified by execution on a devnet chain — blocks with timestamps `0`, `1`,
`18446744073709`, and `u64::MAX` were all mined, validated and applied in
sequence, leaving the tip at `u64::MAX`:

```
ZERO: ts=0                      valid=true
ONE:  ts=1                      valid=true
FAR:  ts=18446744073709         valid=true
MAX:  ts=18446744073709551615   valid=true
```

The retarget input is `span = tip.timestamp − blocks[tip.height − W].timestamp`,
and both endpoints are miner-chosen at a window boundary. A miner can walk
difficulty down to `MIN_DIFFICULTY = 1` — 16 expected hashes per block —
regardless of real hashrate.

This triggers the stop condition *"timestamp rules make every reasonable
retarget algorithm unsafe"*, and it does so literally: **every** algorithm Task 5
asked me to compare — Bitcoin-style windowed, per-block EMA, ASERT, LWMA,
DigiShield — takes timestamps as its primary input. The more responsive designs
are *more* exposed, because they react faster to a forged value.

Tasks 5–9 are therefore not merely unfinished; **the question they ask is not
well-posed** until timestamps are constrained. Choosing a retarget algorithm
against unvalidated timestamps would be choosing which manipulable function to
adopt.

## What the modeling establishes anyway

This part does not depend on the timestamp finding, and it is sufficient to
reject the current representation.

### One step is exactly 16×

Not approximately. The proof-of-work test is a hex-prefix comparison, so
`E[hashes] = 16^d` exactly, and `block_work = 16^d` exactly — the two agree
perfectly. **There are exactly 12 representable difficulty levels for the entire
life of the chain.**

### Mainnet participation vs the ladder

Using the Phase 83 measured CPU rate at the 16 MiB full tier — **14.71 H/s per
core**, hardware-specific to that machine — against the mainnet target of 150 s:

| Participation | `d=3` interval | `d=4` interval | Correct difficulty |
|---|---|---|---|
| 1 core | 278 s (4.6 min) | 74 min | between 2 and 3 |
| 2 cores | 139 s | 37 min | **3 (good fit)** |
| 5 cores | 56 s | 15 min | between 3 and 4 |
| 10 cores | 28 s | 7.4 min | between 3 and 4 |
| 30 cores | 9.3 s | 148 s | **4 (good fit)** |
| 50 cores | 5.6 s | 89 s | between 4 and 5 |

`d=3` fits at ~1.9 cores. `d=4` fits at ~30 cores. **Between those two points
there is no correct setting.** At 10 cores — an entirely plausible early
mainnet — `d=3` runs 5.4× too fast and `d=4` runs 3.0× too slow. The network
cannot land within 3× of its own target.

### The consequence is monetary, not just cosmetic

Emission is per block, halving every 210,000 blocks. A difficulty misfit
distorts the wall-clock emission schedule by the same factor:

| Effective interval | Era 0 duration |
|---|---|
| 150 s (intended) | **365 days** |
| 28 s (`d=3` at 10 cores) | **68 days** |
| 446 s (`d=4` at 10 cores) | 1,084 days |

A 16× ladder does not just produce awkward block times; it can compress the
first halving era to roughly two months or stretch it to three years, purely as
a side effect of where participation happens to fall. That is a monetary-policy
outcome decided by an encoding artefact.

### Variance makes it worse

Block intervals are exponentially distributed. At `d=4` with 10 cores
(mean 7.4 min): the median is 5.2 min, **5% of blocks exceed 22 minutes**, and
1% exceed 34 minutes. The ±1-per-window clamp then needs many windows to
correct, during which the misfit persists.

## Safety checks that came back clean

Recorded because they were genuinely verified, and they narrow what needs fixing:

| Stop condition | Result |
|---|---|
| Validation work vs cumulative work inconsistent | **Clear** — both are exactly `16^d` |
| Integer overflow can alter fork choice | **Clear** — `d ≤ 12`, max `16^12 = 2.8×10^14`, unreachable in `u128` |
| Malformed difficulty encodings accepted | **Clear** — non-genesis must equal `next_difficulty()`; genesis is bound-checked |
| Field cannot represent a safe design without changing serialization | **Clear** — `u32` is wide enough for a bit-count, a compact target, or a scaled integer difficulty |

The last one matters: **the block format does not need to change.** The `u32`
field can carry a different encoding, so this is a consensus-rule change and a
genesis decision, not a serialization migration.

## What must happen before G-07 can close

1. **Decide timestamp consensus rules first.** This is a separate governance
   item and should be registered as one — it is a prerequisite for G-07, not a
   part of it. At minimum: a median-time-past lower bound and a bounded
   future-drift upper bound. Both are consensus rules; both must exist at
   genesis.
2. **Then** re-run Tasks 5–9. With timestamps constrained, comparing windowed
   vs EMA vs ASERT vs LWMA vs DigiShield becomes meaningful, and their
   manipulation exposure can be quantified rather than assumed.
3. **Choose a finer target representation.** The modeling above already rules
   out keeping 16× steps. A bit-count encoding (2× steps) or a compact target
   (fine-grained) both fit the existing `u32`; the choice depends on the retarget
   algorithm picked in step 2.
4. **Re-derive the target block interval for Veltris** rather than inheriting
   150 s by default, in light of VeltrisHash's low absolute hash rate.

## Answering the four options directly

- **A — current system acceptable.** No. The 16× ladder cannot track plausible
  early-mainnet participation, and it propagates into the emission schedule.
- **B — replace before genesis.** **Yes**, and it is not optional: difficulty
  representation, retarget behavior and timestamp rules are all consensus, so
  every one of them is a one-way decision at genesis.
- **C — keep SHA-256 because VeltrisHash cannot be operated safely.** Not
  supported by the evidence. The granularity problem is in the *difficulty
  encoding*, not in VeltrisHash; SHA-256 has the identical 16× ladder and the
  identical absent timestamp rules. Switching algorithm does not fix either.
  SHA-256's higher hash rate only masks the problem by making participation
  land between steps more often.
- **D — more evidence required.** Not for the representation question, which is
  settled. **Yes** for the retarget-algorithm question, which is blocked on the
  timestamp decision.

## Unresolved risks

| # | Risk | Severity |
|---|---|---|
| T-1 | Block timestamps entirely unvalidated; retarget input is miner-controlled | **High** — pre-genesis blocker |
| G-07a | 16× granularity cannot track participation between ~2 and ~30 cores | **High** — pre-genesis blocker |
| G-07b | Difficulty misfit distorts the halving schedule by the same factor | **High** — monetary consequence |
| G-07c | ±1-per-window recovery is slow after an abrupt hashrate change | Medium |
| G-07d | `total_work` uses a plain `u128` sum; safety depends on `MAX_DIFFICULTY` staying small | Low — becomes relevant if the ladder is widened |

## Scope statement

No consensus code, block serialization, PoW selection, genesis, monetary policy
or network configuration was changed. At the time of this record, mainnet and
testnet remained configured for SHA-256 (since superseded: mainnet PoW is
VeltrisHash per [G-01](G-01-PoW-Decision.md), and the legacy SHA-256 mainnet
configuration now fails closed);
`FuturePoW` and `FutureDifficultyRule` remain unscheduled on every network.
No difficulty algorithm was implemented. G-02 also remains open.
