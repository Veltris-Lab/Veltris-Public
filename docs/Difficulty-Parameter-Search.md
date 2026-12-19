# Difficulty Parameter Search

Phase 84B Task 4. Parameters for the recommended ASERT design, measured across
participation levels, hardware mixes, and shocks.

## Recommended parameters (mainnet)

| Parameter | Value | Basis |
|---|---|---|
| Target block interval `T` | **150 s** (unchanged) | See "should T change?" below |
| Half-life `λ` | **24 blocks = 3,600 s (1 hour)** | Fastest recovery with stable steady state |
| Retarget cadence | **Every block** | ASERT has no window |
| Anchor | **Genesis** | Strongest long-run schedule accuracy |
| Target ceiling `Θ_max` | Genesis target | No block may ever be easier than genesis |
| Target floor | 1 | Encoding bound, not reachable |
| Per-block clamp | **None required** | See "clamp limits" below |

## Half-life search

```
half-life                  mean    stdev   recover +10x   recover -90%
    6 blocks (  0.2 h)    1.00x    1.13x           291           193
   12 blocks (  0.5 h)    1.00x    1.05x           118           162
   24 blocks (  1.0 h)    1.00x    1.02x           130           130
   48 blocks (  2.0 h)    1.00x    1.01x           230            42
   96 blocks (  4.0 h)    1.00x    1.01x           616           350
  288 blocks ( 12.0 h)    1.00x    1.01x          1730           706
  576 blocks ( 24.0 h)    1.00x    1.01x          3188          1480
 1152 blocks ( 48.0 h)    1.00x    1.01x          6698          3308
```

The mean is 1.00× at **every** setting — ASERT tracks the target regardless of
half-life, which is the absolute-scheduling property doing its job. Half-life
trades **responsiveness against noise amplification**, not accuracy.

- Below 12 blocks the algorithm starts chasing Poisson noise: stdev rises to
  1.13× at 6 blocks, and recovery gets *worse* (291 blocks) because the
  algorithm is reacting to randomness rather than signal. **Faster is not
  better below ~12 blocks.**
- Above 48 blocks, recovery degrades roughly linearly with no stability gain.
- **24 blocks is the knee**: symmetric 130/130 recovery at 1.02× stdev.

48 blocks recovers faster from a hashrate *drop* (42 blocks) but much slower
from a *rise* (230). For a young chain, a hashrate exodus is the more dangerous
event — a stalled chain is worse than a fast one — which argues for 48. **24 is
recommended for its symmetry**, with 48 as a defensible alternative if
exodus resilience is weighted above growth response. Both are safe; anything
outside [12, 96] is not.

## Participation sweep

ASERT at the recommended parameters, VeltrisHash 32 MiB measured rates
(25.08 H/s per CPU core, 69 H/s per RTX 4060):

```
scenario                            H/s     mean    stdev
1 CPU core                           25    1.00x    0.98x
5 CPU cores                         125    1.00x    0.98x
10 CPU cores                        251    1.00x    0.98x
25 CPU cores                        627    1.00x    0.98x
50 CPU cores                       1254    1.00x    0.98x
100 CPU cores                      2508    1.00x    0.98x
GPU only (4x RTX 4060)              276    1.00x    0.98x
mixed: 20 CPU + 2 GPU               640    1.00x    0.98x
mixed: 100 CPU + 10 GPU            3198    1.00x    0.98x
```

**Every scenario tracks the target exactly.** This is the direct refutation of
Phase 84's central finding: the 16× ladder could not fit participation between
~2 and ~30 cores at all, missing the target by 5.4× in one direction or 3.0× in
the other. A continuous target has no such gap — hashrate simply sets the
equilibrium target, and any hashrate has one.

CPU-only, GPU-only and mixed are indistinguishable, as they should be: the
algorithm sees only aggregate hashrate. The hardware mix matters for
*decentralisation* (Phase 83's concern), not for difficulty tracking.

## Shock response

**Oscillation (±50%, period 500 blocks):** mean 1.00×, stdev 1.14×. Stable — the
half-life is short relative to the oscillation period, so the algorithm tracks
rather than aliases. Bitcoin's windowed rule, by contrast, aliases against the
period and degrades to 1.12× mean.

**+10× step:** 130 blocks (~5.4 h at target) to within 15%.
**−90% step:** 130 blocks. During recovery, blocks are ~10× slower, so the
wall-clock cost of an exodus is roughly 5 hours of slow blocks — a real but
survivable stall.

## Clamp limits

**No per-block clamp is required, and none is recommended.**

This is a deliberate departure from Package C's original C4 proposal (clamping
the retarget span to `[W·T/4, W·T·4]`). That clamp was designed to protect a
*windowed* retarget, where one boundary block sets the whole adjustment. ASERT
has no window and no boundary block, so there is nothing for the clamp to
protect — and a clamp would actively harm bootstrap, capping the correction rate
exactly when the chain most needs to move fast.

The exponent is bounded in practice by Package C's timestamp rules: the maximum
per-block schedule error a miner can inject is bounded by the future-drift
tolerance (30 min = 12 target intervals), and the median endpoints mean a single
miner cannot inject even that.

**However**, the *implementation* must bound the exponent to prevent overflow in
the fixed-point `2^x` routine. That is an arithmetic safety bound (e.g. clamp
the shift to ±2⁰), not a consensus damping policy, and it should be set far
outside any reachable value.

## Bootstrap behaviour

Convergence from a mis-set genesis target, ASERT at half-life 24:

```
genesis error         blocks to 15%      wall clock
    0.01x too hard             215           2.9 h
    0.10x too hard             123           2.4 h
   10.00x too hard              58           6.2 h
  100.00x too hard             348          21.8 h
 1000.00x too hard            4009         177.4 h
```

**The chain converges from every error tested**, which is the primary bootstrap
requirement. But the asymmetry is the operationally important result:

- **Too easy** (0.01×): converges in 2.9 hours, at the cost of ~215 blocks
  minted faster than schedule.
- **Too hard** (1000×): **7.4 days of near-stall.** The chain looks dead.

**Recommendation: err on the side of too easy.** A genesis target set 10× too
easy costs a few hundred fast blocks and self-corrects within hours. A genesis
target set 1000× too hard produces a week-long stall at launch, which for a
fair-launch chain is far more damaging — it looks like failure, drives away the
early miners the chain depends on, and cannot be fixed without a new genesis.

**Tolerance: set the genesis target within 100× of the expected launch
hashrate, biased low (easier).** Within that band the worst case is under a day.

## Should the target interval change?

**No. Keep `T = 150 s`.**

Phase 84 recommended re-deriving `T` rather than inheriting it, on the grounds
that VeltrisHash's low absolute hash rate constrained achievable intervals. That
reasoning was sound **for the 16× ladder**, where the achievable intervals were
a discrete set and 150 s might not be in it.

With a continuous target that constraint disappears entirely: the participation
sweep shows 150 s is achievable at every hashrate from 25 H/s to 3,198 H/s. The
original objection is resolved by the representation change, not by moving `T`.

150 s remains a reasonable choice on its own merits — long enough that
propagation is negligible and orphan rates stay low at this scale, short enough
for usable confirmation times. **Phase 84's recommendation to re-derive `T` is
therefore withdrawn**, with the reasoning above rather than by dropping it.

## Parameters for other networks

Not decided here — this phase's scope is mainnet. Devnet and beta currently use
15 s/20 and 30 s/20. If the representation changes, their genesis targets and
half-lives need the same derivation, and their existing chain data becomes
invalid (the retarget rule changes what `Θ_next` should have been at every
height). **Devnet and beta must be reset**, not migrated.
