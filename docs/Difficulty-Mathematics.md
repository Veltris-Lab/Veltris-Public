# Difficulty Mathematics

Phase 84B Task 1. The complete mathematical definition of the **recommended**
Veltris difficulty system.

> **This is a specification, not an implementation.** Nothing here is in
> production. The current system is described in
> [Current-Difficulty-Mathematics.md](Current-Difficulty-Mathematics.md); this
> document defines what replaces it.

## Notation

| Symbol | Meaning |
|---|---|
| `H(b)` | The proof-of-work digest of block `b`, a 256-bit integer |
| `2^256` | One more than the largest representable digest |
| `Θ(b)` | The **target** of block `b`: a 256-bit integer threshold |
| `Θ_max` | The largest permitted target (the easiest difficulty) |
| `W(b)` | The **work** of block `b` |
| `T` | Target block interval, seconds |
| `λ` | Retarget half-life, seconds |
| `t(b)` | The time value the retarget reads for `b` — under Package C, a median |
| `h(b)` | The height of block `b` |
| `a` | The retarget **anchor** block |

## 1. Target

The target is a 256-bit unsigned integer, stored in the existing `u32`
`difficulty` field using a **compact encoding** (Task 2):

```
nBits = (e << 24) | m        where  e ∈ [0, 255],  m ∈ [2^16, 2^24)

Θ(nBits) = m · 256^(e − 3)
```

Validity of the encoding itself:

```
valid_encoding(nBits)  ⟺  2^16 ≤ m < 2^24  ∧  Θ(nBits) ≤ Θ_max  ∧  Θ(nBits) ≥ 1
```

Requiring `m ≥ 2^16` makes the encoding **canonical**: every representable
target has exactly one encoding, so a miner cannot grind alternate encodings of
the same threshold. This is a rule Bitcoin acquired late and Veltris should have
from genesis.

## 2. Valid block

```
valid_pow(b)  ⟺  H(b) ≤ Θ(b)
```

The comparison is a **numeric comparison of 256-bit integers**, not a string
prefix test. This replaces `hash_meets_difficulty`'s count of leading `'0'`
characters and is the single change that removes the 16× ladder.

Full block validity additionally requires, unchanged from today: hash
correctness, the coinbase rules, transaction signatures, no duplicate txids, the
supply cap, and `Θ(b) = Θ_next(parent)` exactly.

## 3. Work

The expected number of digests a miner must try to satisfy `Θ` is `2^256 / Θ`,
because digests are uniform over `[0, 2^256)`. Work is defined to be exactly
that quantity:

```
W(b) = 2^256 / (Θ(b) + 1)
```

The `+1` makes the expression exact — `Θ` is an inclusive bound, so there are
`Θ + 1` accepting digests — and simultaneously prevents division by zero.

**Consistency requirement (stop condition 2).** `W` must equal the expected
hash count implied by `valid_pow`, or fork choice and validation disagree about
what a block cost. Both are `2^256 / (Θ + 1)`. They agree exactly, by
construction, exactly as `16^d` did before.

## 4. Cumulative work

```
Work(chain) = Σ  W(bᵢ)        over every block in the chain
```

Fork choice: strictly greater cumulative work wins; a tie keeps the incumbent.
Unchanged from today.

**Representation.** Veltris accumulates in `u128`. With SHA-256 at the measured
single-core rate, an equilibrium `W` at mainnet's 150 s target is ≈2²⁷ for ten
cores and ≈2³⁴ for a thousand. `u128` overflows only after ~2¹⁰⁰ such blocks, so
the bound is not reachable — but it is a bound, not a proof, and it depends on
the target never becoming absurdly small.

**Requirement:** `total_work` must use **saturating** addition. It currently
uses a plain `sum()`, which is safe only by the `MAX_DIFFICULTY = 12` bound that
this design removes. This is Phase 84's finding G-07d, and this design makes it
load-bearing.

## 5. Retarget — ASERT

Difficulty for the block at height `h` is a function of the anchor and of how
far the chain's clock has drifted from its ideal schedule:

```
Θ_next = Θ_a · 2^( (Δt − T·Δh) / λ )

  where   Δt = t(parent) − t(a)
          Δh = h(parent) + 1 − h(a)
```

Clamped to the representable range:

```
Θ_next ← min(Θ_next, Θ_max)
Θ_next ← max(Θ_next, 1)
```

### Why this form

`Δt − T·Δh` is the chain's **schedule error**: how many seconds ahead of or
behind the ideal timetable the chain is. If blocks have been fast, `Δt < T·Δh`,
the exponent is negative, the target shrinks, and difficulty rises.

The property that matters is **absolute scheduling**: `Θ_next` depends only on
`(Θ_a, h(a), t(a), h(parent), t(parent))`. It does **not** depend on the
intervening difficulties. Per-block estimation errors therefore cannot
accumulate — an error corrects itself at the next block rather than being baked
into a running average.

This is measured, not asserted: at matched responsiveness, ASERT's long-run mean
interval error is **+0.01%** against **+0.97%** for LWMA and **+1.14%** for
DigiShield. See [Emission-Accuracy.md](Emission-Accuracy.md).

### Exponentiation

`2^x` for real `x` must be computed **deterministically in integer
arithmetic** — floating point is forbidden in consensus. The standard approach
(BCH's `aserti3-2d`) splits the exponent into an integer shift and a fractional
part approximated by a fixed cubic polynomial over 16-bit fixed point:

```
x = n + f,  n = ⌊x⌋,  f ∈ [0, 1)

2^f ≈ (195766423245049·f + 971821376·f² + 5127·f³ + 2^47) >> 48     [f in 2^16 units]
```

The polynomial has error < 0.013%. The exact constants and shift schedule are an
implementation decision that must be **frozen and vector-tested**, because two
nodes disagreeing by one unit in the last place disagree about consensus.

### Time input under Package C

`t(b)` is the **median of the trailing 11 block timestamps**, not the raw
timestamp. This is what prevents a single miner at any position from moving a
retarget endpoint.

Phase 84A flagged a possible ~10% calibration offset from median endpoints. That
measurement was taken across a window anchored at genesis, where the low-end
median has no history to sit in the middle of. **At steady state there is no
bias** — measured: raw endpoints 0.9993×, median endpoints 0.9993×. No
recalibration of `T` is required. The Phase 84A caveat is withdrawn.

## 6. Retarget interval

Every block. ASERT has no window and no boundary; `Θ_next` is defined for every
height.

This removes an entire attack surface: with a windowed retarget, the block at
the boundary is uniquely valuable, which is what makes Bitcoin's time warp and
Veltris's finding T-1 possible. With a per-block schedule there is no
distinguished block to capture.

## 7. Block interval

```
E[interval] = Θ_expected_hashes / hashrate = W / R
```

Intervals are **exponentially distributed**, not constant. Consequently, at
equilibrium:

```
median interval = T · ln 2  ≈  0.693 · T
P(interval > 3T) ≈ e^-3 ≈ 5%
```

Measured at equilibrium: median 0.70×, p95 3.05× — matching `ln 2` and `−ln
0.05` respectively, which confirms the model rather than the algorithm. **These
are properties of proof of work, not defects to tune away.** No retarget
algorithm can reduce them, and any that appears to is over-fitting to noise.

## 8. Genesis target

Genesis has no parent, so `Θ(genesis)` is a hard-coded consensus constant per
network, and genesis is exempt from the retarget rule. It is also the ASERT
anchor:

```
a = genesis,  Θ_a = Θ(genesis),  t(a) = genesis_timestamp,  h(a) = 0
```

Using genesis as a permanent anchor means the schedule error is measured against
the chain's entire history. That is the strictest form of absolute scheduling
and gives the strongest long-run emission accuracy.

**Caveat, stated because it is a real trade:** a permanent anchor means a long
early period of off-schedule blocks is corrected *forever after*, potentially
holding difficulty away from equilibrium to repay historical drift. Chains
using ASERT in production re-anchor at the activation height for this reason. For
a chain anchoring at its own genesis the debt is bounded by the bootstrap error,
which the parameter search bounds at ~350 blocks for a 100× mis-set target.

## Choosing the genesis target

```
Θ(genesis) = 2^256 / (R₀ · T)
```

where `R₀` is the expected launch hashrate in digests/second. `R₀` is not
knowable in advance; the bootstrap analysis in
[Difficulty-Parameter-Search.md](Difficulty-Parameter-Search.md) establishes the
tolerance for getting it wrong.

## Summary of changes from the current system

| | Current | Recommended |
|---|---|---|
| Difficulty meaning | count of leading `'0'` hex digits | 256-bit target |
| Representable levels | **12** | ~2³² (relative precision 1.5×10⁻⁵) |
| Granularity | 16× per step | 1.5×10⁻⁵ per step |
| PoW test | hex string prefix | 256-bit numeric compare |
| Work | `16^d` | `2^256/(Θ+1)` |
| Retarget cadence | every 100 blocks | every block |
| Retarget rule | ±1 step | ASERT, absolutely scheduled |
| Retarget input | raw endpoint timestamps | median-time-past endpoints |
| Serialization | `u32` | **`u32` — unchanged** |
