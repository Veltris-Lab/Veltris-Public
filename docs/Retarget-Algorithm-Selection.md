# Retarget Algorithm Selection

Phase 84B Task 3. Five algorithms compared under Package C timestamps.
All numbers from `tests/difficulty_simulation.rs`.

## Recommendation

### **ASERT**, per block, half-life **24 blocks (1 hour)**, anchored at genesis.

## Method

Difficulty is modelled continuously (as expected hashes per block), because the
whole question is what a continuous representation makes possible. Block
discovery is Poisson. Timestamps follow Package C — miners stamp their own
clocks and the retarget reads **median-time-past endpoints**.

Reproduce:

```
cargo test --test difficulty_simulation -- --nocapture --test-threads=1
```

### A correction to this phase's own first result

My initial DigiShield model applied a per-block correction recursively to the
*previous block's* difficulty. That double-counts each observation once per
block and oscillates violently — it scored mean 1.38×, median 0.03×, and never
recovered from a step change.

That was a modelling error, not a property of DigiShield. Anchoring on the
**average difficulty over the window** (the correct formulation) moved it to
mean 1.01× and the fastest step recovery of any algorithm tested. The corrected
numbers are used throughout. Flagged because the wrong version would have
produced a confidently wrong recommendation.

## Steady state — 10 miners, 20,000 blocks

```
algorithm                mean   median    stdev      p95
Veltris (current)       3.90x    0.52x    9.60x   23.00x
Bitcoin                 1.01x    0.70x    1.02x    3.09x
DigiShield              1.01x    0.70x    1.02x    3.10x
LWMA                    1.01x    0.70x    1.02x    3.06x
EMA                     1.00x    0.70x    1.00x    3.05x
ASERT                   1.00x    0.70x    1.00x    3.05x
```

**Read the median and p95 columns as a model check, not a result.** For an
exponential distribution the median is `ln 2 ≈ 0.693` of the mean and the 95th
percentile is `−ln(0.05) ≈ 3.0`. Every viable algorithm reproduces both, which
confirms the simulation is behaving like proof of work. An algorithm that
appeared to beat these would be over-fitting noise.

**The current Veltris rule is catastrophic here** and this is the phase's
clearest single result: a mean interval of **3.90× target** with a standard
deviation of 9.60×. The 16× ladder cannot sit at equilibrium — it oscillates
between two settings, one far too fast and one far too slow, and the mean is
dragged by the slow one.

## Step response (blocks to return within 15% of target)

```
                      +10x hashrate    -90% hashrate
Veltris (current)     never recovered  never recovered
Bitcoin                    198              198
DigiShield                 141               41
LWMA                       142              124
EMA                       1590              897
ASERT                     1590              897
```

ASERT and EMA look poor here **only because they were run at the default
43,200 s (288-block) half-life**. Tuned to a 24-block half-life they recover in
130/130 — competitive with DigiShield and LWMA. See the parameter search.

The current rule **never recovers** from either shock, at any parameter setting,
because a ±1 step on a 16× ladder cannot land near equilibrium.

## Oscillating hashrate (±50%, period 500 blocks)

```
algorithm                mean    stdev
Veltris (current)       3.53x    8.87x
Bitcoin                 1.12x    1.36x
DigiShield              1.02x    1.06x
LWMA                    1.04x    1.10x
EMA                     1.00x    1.14x
ASERT                   1.00x    1.14x
```

DigiShield has the lowest variance under oscillation; ASERT has the most
accurate mean. Bitcoin's 100-block window aliases against the oscillation period
and degrades to 1.12×.

## The deciding measurement — emission accuracy at matched responsiveness

The comparisons above could be dismissed as tuning artifacts. This one controls
for that, running each algorithm at ~130-block step recovery over 40,000 blocks:

```
ASERT (hl=24)        mean 1.0001x  (+0.01%)
EMA (hl=24)          mean 1.0001x  (+0.01%)
LWMA (w=100)         mean 1.0097x  (+0.97%)
DigiShield (w=17)    mean 1.0114x  (+1.14%)
```

**ASERT is ~100× more accurate on long-run interval, at equal responsiveness.**
The advantage is structural, not tuning: ASERT computes difficulty from an
*absolute* schedule anchored at a fixed block, so a per-block estimation error
corrects itself immediately. LWMA and DigiShield compute a *relative*
adjustment from a rolling average, so errors persist in the average and bias the
long-run mean.

For a chain whose halving schedule is denominated in blocks, that bias is a
**monetary-policy error**. See [Emission-Accuracy.md](Emission-Accuracy.md).

## ASERT vs EMA

They score identically because the recursive EMA modelled here is the relative
form of the same exponential response. The difference is not in the response
curve but in the anchoring:

- **EMA** is recursive: `Θ_next = f(Θ_parent, …)`. Difficulty depends on the
  entire chain of previous difficulties.
- **ASERT** is absolute: `Θ_next = f(Θ_anchor, height, time)`. Difficulty is a
  **pure function of the anchor and the parent's height and time**.

ASERT is preferred for three reasons that the simulation cannot show:

1. **Auditability.** Difficulty at any height can be computed independently,
   without replaying history. A reviewer can check one block in isolation.
2. **No accumulated drift.** A recursive rule accumulates rounding error from
   its own fixed-point arithmetic at every block, forever. An absolute rule
   re-derives from the anchor each time, so rounding error stays bounded.
3. **No difficulty-history dependence.** Removes a class of implementation bug
   in which a reorg leaves a stale difficulty chain.

Point 2 matters specifically because consensus arithmetic must be integer
fixed-point. A recursive exponential compounds its own approximation error;
an absolutely scheduled one does not.

## Attack resistance under Package C

| Algorithm | Boundary block valuable? | Manipulation exposure |
|---|---|---|
| Bitcoin (windowed) | **Yes** — one block per 100 sets the retarget | Highest; this is finding T-1's mechanism |
| Veltris (current) | **Yes** | Highest |
| DigiShield | No — but short window, so few blocks dominate | Moderate |
| LWMA | No — but recent blocks weighted highest | Moderate |
| EMA | No | Low |
| **ASERT** | **No** — every block is on the same schedule | **Lowest** |

ASERT's per-block schedule **removes the distinguished block entirely**. There
is no boundary to capture, so the specific attack Phase 84 found has no
analogue. Combined with Package C's median endpoints — which already prevent a
single miner from moving an endpoint — the two mitigations are independent and
compose.

**Stop condition 4 check: Package C safely supports ASERT.** Median endpoints
introduce no steady-state bias (raw 0.9993× vs median 0.9993×), and ASERT's
input is a time difference over many blocks, which medians estimate well.

## Launch suitability

| Algorithm | Verdict |
|---|---|
| Veltris (current) | **Unusable.** 3.90× mean, never recovers. |
| Bitcoin | Poor for a small chain: 100-block window means ~4 hours between corrections, and the boundary block is a target. |
| DigiShield | Good. Fast, stable, proven at small scale. Weaker long-run emission accuracy. |
| LWMA | Good. Designed for exactly this case (low-hashrate chains under attack). Weaker emission accuracy. |
| EMA | Good response; recursive drift and auditability concerns. |
| **ASERT** | **Recommended.** Best emission accuracy, no boundary block, per-block response, auditable in isolation. |

## The honest counter-argument

**LWMA was designed for small chains under hashrate attack and has more
production history in that exact niche than ASERT.** If the project weights
"proven in this specific situation" above emission accuracy and auditability,
LWMA at a 100-block window is a defensible alternative, and its measured step
recovery (142/124) is more symmetric than tuned ASERT's.

The recommendation rests on ASERT's ~100× emission-accuracy advantage and its
elimination of the boundary block. Those are the two properties that map
directly onto Veltris's two known defects — a distorted halving schedule and
finding T-1. A different weighting could justify LWMA; it could not justify the
status quo, Bitcoin's windowed rule, or any windowed algorithm at all.

## Implementation risk

ASERT's one genuine risk is the **integer fixed-point `2^x` approximation**. It
must be:

- computed in integer arithmetic only, never floating point;
- frozen with published test vectors covering the full exponent range,
  both signs, and the boundaries between integer shift and fractional part;
- cross-checked against an independent implementation before genesis.

A one-unit disagreement in the last place is a chain split. This is the single
highest-risk item in the whole package and must be gated on vector testing.
