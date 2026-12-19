# Emission Accuracy

Phase 84B Task 5. Whether the subsidy, halving and emission schedules remain
accurate under the recommended design.

## Verdict

**Accurate.** Era 0 lands at 365 days against an ideal of 365 days, a **+0.2%**
error. Stop condition 3 (*emission schedule becomes materially inaccurate*) is
**not** triggered.

The subsidy function and supply cap need **no change**.

## What is being checked

Emission is defined per block, not per unit time:

```
reward(h) = 100 VLTR >> ((h − 1) / 210,000)
```

The supply cap and halving schedule are therefore exact in *block* terms
regardless of difficulty. What difficulty controls is the **mapping from blocks
to wall-clock time** — and every published expectation about Veltris ("era 0
lasts a year") is a wall-clock statement.

So the question is precisely: **does the mean block interval equal the target?**

```
era_0_duration = 210,000 × T × (mean_interval / T)
```

## Measured

Era 0 duration under each algorithm, ideal 365 days:

```
Veltris (current)        1359 days  (+272.7%)
Bitcoin                   368 days  (+0.9%)
DigiShield                369 days  (+1.2%)
LWMA                      368 days  (+1.1%)
EMA                       365 days  (+0.2%)
ASERT                     365 days  (+0.2%)
```

**The current system distorts era 0 by +273%** — nearly four years instead of
one. This is the monetary consequence of the 16× ladder that Phase 84
identified, now measured directly rather than inferred: the ladder cannot sit at
equilibrium, oscillates between too-fast and too-slow settings, and the slow
setting dominates the mean.

At matched responsiveness over 40,000 blocks:

```
ASERT (hl=24)        mean 1.0001x  (+0.01%)
EMA (hl=24)          mean 1.0001x  (+0.01%)
LWMA (w=100)         mean 1.0097x  (+0.97%)
DigiShield (w=17)    mean 1.0114x  (+1.14%)
```

ASERT's residual error is **+0.01%**, or about **13 hours over a 365-day era**.

For context, LWMA's +0.97% would put era 0 about **3.5 days** late, and would
compound across eras — era 1 would be ~7 days late, and so on. Not a
correctness failure, but a systematic drift that a chain committing to a
published schedule should avoid when the alternative is free.

## Why ASERT is accurate

Because it is **absolutely scheduled**. `Θ_next` is computed from the schedule
error measured against a fixed anchor:

```
schedule_error = (t_parent − t_anchor) − T × (h_parent − h_anchor)
```

If the chain has run 1,000 seconds fast over its whole history, difficulty rises
to claw back exactly that. Errors cannot accumulate because the algorithm
re-measures against the anchor at every block rather than against a rolling
window.

Relative algorithms (LWMA, DigiShield, Bitcoin) adjust from a *recent average*.
They have no memory of accumulated drift, so a persistent small bias — from
Poisson skew, from integer truncation, from growth — persists forever.

## The permanent cost of hashrate growth

Difficulty always trails hashrate, so during any growth phase the chain produces
blocks faster than schedule. Those blocks are minted and never given back: the
halving arrives permanently earlier. This is intrinsic to every PoW chain
(Bitcoin's halvings run years ahead of a naive 10-minute projection).

Quantified for Veltris after a one-off step:

```
half-life          step     blocks ahead      era-0 advance
   48 blocks          2x              52           0.1 days
   48 blocks         10x             163           0.3 days
   48 blocks        100x             322           0.6 days
  288 blocks          2x             265           0.5 days
  288 blocks         10x             933           1.6 days
  288 blocks        100x            1890           3.3 days
```

At the recommended half-life, **even a 100× overnight hashrate increase advances
era 0 by 0.6 days** — 0.16% of the era. A shorter half-life directly reduces the
debt, which is a further argument for 24 blocks over 288.

Sustained exponential growth would cost more than a single step; that is not
modelled here and is listed as a limitation.

## What needs no change

| Item | Status |
|---|---|
| `INITIAL_BLOCK_REWARD_VLTR = 100` | **No change** |
| `HALVING_INTERVAL_BLOCKS = 210,000` | **No change** |
| `MAX_SUPPLY_STARDUST` (42,000,000 VLTR) | **No change** |
| `block_reward_stardust(height)` | **No change** |
| Supply-cap validation rule | **No change** |

The subsidy schedule is block-denominated and difficulty-independent. Nothing in
the recommended design touches it.

> *Superseded (later change):* this table records the Phase 84B analysis. The later
> 40M exact-emission consensus change set `MAX_SUPPLY_STARDUST` to 40,000,000 VLTR
> and ends the subsidy after height 940,000 (`FINAL_SUBSIDY_HEIGHT`), so scheduled
> emission now equals the cap exactly. Eras 0–3 are unaffected; era 4 ends at
> height 940,000.

## Documentation correction required

Any published material stating that era 0 lasts approximately one year is
**currently wrong** — under the shipped 16× ladder it would run closer to four
years at the modelled participation. That is a documentation defect that exists
today, independent of whether this design is adopted.

If the design is adopted, the statement becomes accurate to within hours. If it
is not adopted, the published schedule must be corrected instead.

## Limitations

1. **Steady hashrate and single-step shocks only.** Sustained exponential growth
   is not modelled and would produce a larger permanent advance.
2. **Honest timestamps.** Emission accuracy under adversarial timestamps is
   bounded by Package C's rules, analysed in
   [Timestamp-Attack-Analysis.md](Timestamp-Attack-Analysis.md), not re-measured
   here.
3. **Floating-point model.** The production fixed-point `2^x` approximation has
   its own error (<0.013% for the standard polynomial), which is of the same
   order as ASERT's measured advantage over EMA — but an order of magnitude
   below its advantage over LWMA and DigiShield, so the ranking holds.
