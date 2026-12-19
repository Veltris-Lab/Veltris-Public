# Target Representation

Phase 84B Task 2. Four candidate representations, one recommendation.

## Recommendation

### **Compact target — 8-bit exponent, 24-bit mantissa, packed into the existing `u32`.**

```
nBits = (e << 24) | m,     Θ = m · 256^(e−3),     2^16 ≤ m < 2^24
```

## Comparison

| | Compact target | Full 256-bit target | Integer difficulty | Scaled difficulty |
|---|---|---|---|---|
| **Precision** | 1.5×10⁻⁵ relative, uniform across the whole range | Exact | Exact at low values, coarse at high | Fixed absolute step; coarse at one end |
| **Serialization** | **`u32` — no change** | 32 bytes — **format change** | `u64`/`u128` — field change | `u32` if the range is narrow |
| **Range** | `Θ` from 1 to ~2²⁵⁵ | Full | Bounded by the integer width | **Narrow** |
| **Auditability** | Well understood; one subtlety (canonical form) | Trivial to reason about | Trivial | Trivial |
| **Complexity** | Encode/decode + canonicality check | Big-integer compare only | Requires a division to get a target | Requires a division |
| **Prior art** | Bitcoin, Litecoin, Zcash, BCH | — | Ethereum (PoW) | Various small chains |

## Why compact target

**It is the only candidate that needs no serialization change.** The `difficulty`
field is already `u32` and is already committed under both proof-of-work
algorithms. Phase 84 confirmed the field is wide enough for any candidate
encoding; this one uses it exactly.

That matters more than elegance: a serialization change would alter every block
hash, invalidate every frozen test vector, break the SPV header format, and
change the P2P wire format — and it would trip this phase's own stop condition.

**Its precision is uniform in relative terms**, which is the right property for
a quantity that spans many orders of magnitude. Measured worst-case round-trip
error over `D ∈ [2⁴, 2⁹⁶]`, probing non-power-of-two targets: **1.499×10⁻⁵**.
Against the current ladder's 16× (1.5×10⁺¹) steps, that is **one million times
finer**.

**Why not the full 256-bit target**, despite being exact: 32 bytes per block
header for a quantity that needs 5 significant digits, plus a serialization
change. The precision is not needed — 1.5×10⁻⁵ is far below one block interval's
worth of difficulty.

**Why not integer difficulty** (`D = Θ_max / Θ`): it inverts the natural
direction and needs a division to recover the target used in validation, which
introduces a rounding decision *inside consensus*. Every such decision is a
consensus-divergence risk. It also needs a wider field.

**Why not scaled difficulty**: fixed-point scaling gives a fixed *absolute* step,
so precision is wrong at one end of the range or the other. For a chain whose
difficulty may move by many orders of magnitude between launch and maturity,
this is the worst fit.

## The canonicality requirement

`m · 256^(e−3)` admits multiple encodings of the same numeric target — e.g.
`m = 2^8, e = 4` and `m = 2^16, e = 3` denote the same value. Left unchecked, a
miner could grind over encodings.

The rule `2^16 ≤ m < 2^24` makes the encoding **unique**. It must be enforced at
validation, not merely produced correctly by honest miners. Bitcoin acquired
this rule after the fact; Veltris should ship with it from genesis.

Additionally, and unlike Bitcoin: **the sign bit must not exist.** Bitcoin's
nBits inherits a sign convention from its big-integer library, and a negative
target is nonsense that has caused real implementation bugs. Veltris's encoding
should reserve no sign bit and reject `m` outside the canonical band outright.

## What this changes outside consensus

Honest accounting of the cost, because it is larger than "one comparison":

| Surface | Change |
|---|---|
| `hash_meets_difficulty` | Hex-prefix test → 256-bit numeric compare |
| Mining template RPC | **`target_prefix` (a `"000…"` string) becomes meaningless** |
| External CPU miner, pool | Must compare against a target, not count zeros |
| GPU CUDA kernel | `target_zeros` parameter → a 256-bit target |
| Pool share difficulty | Share targets become continuous rather than 16× tiers |
| Explorer, RPC, logs | Display a target or a derived difficulty number |

**The mining-template protocol change is a breaking change for external
miners and pools.** It is not a consensus change, but it is a compatibility
event and must be versioned. This is the single largest implementation cost of
the recommendation, and it is the reason the change is far cheaper before
genesis than after.

## Precision sanity check

At mainnet's 150 s target with the measured SHA-256 rate (≈79,000 H/s per core),
equilibrium work for ten cores is ≈1.19×10⁸. One unit of compact-target
precision at that magnitude corresponds to a change in expected block interval
of about **2 milliseconds**. The representation is not remotely the limiting
factor; Poisson variance dominates by five orders of magnitude.
