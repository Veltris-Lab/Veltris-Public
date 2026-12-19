# Phase 84D — ASERT First-Principles Derivation and Error Analysis

Companion to [docs/Independent-Consensus-Ratification.md](../docs/Independent-Consensus-Ratification.md).
Produced by `ratification/asert_analysis.js`; raw output in
`ratification/results-asert-analysis.txt`. Inputs: the spec prose and the
published vector document only — no production source, no Rust generator.

## 1. Scheduling equation (derived independently)

An absolutely-scheduled exponential retarget must satisfy: the target is the
anchor target scaled by 2 to the power of (accumulated schedule deviation /
half-life). With the deviation measured at the parent:

```
target = anchor_target * 2^((t_parent − t_anchor − TARGET_SPACING·(Δh+1)) / HALF_LIFE)
```

The spec's `exponent = trunc_div((Δt − ideal)·65536, HALF_LIFE)` is exactly
this exponent in units of 2⁻¹⁶, and `factor/65536 · 2^shifts` reconstitutes
`2^exponent` with `exponent = shifts·65536 + frac`. The decomposition identity
was verified over `[−300000, 300000]` and is exact for negative exponents given
two's-complement `AND` and arithmetic `>>` (spec §11.2/§11.3).

**Exponent sign** (verified numerically): blocks slower than schedule ⇒
`Δt > ideal` ⇒ exponent > 0 ⇒ target rises (easier). Blocks faster ⇒ target
falls (harder). Correct negative feedback in both directions.

**Half-life direction**: +3600 s of accumulated lag exactly doubles the target;
−3600 s exactly halves it. Verified **exact with zero residue** at anchor 2^200
(matches the published exact-halving vectors).

## 2. Polynomial constants — independent characterisation

Writing `poly(f)/65536 ≈ p(x) = c₁x + c₂x² + c₃x³` with `x = f/65536`:

| | c₁ | c₂ | c₃ | c₁+c₂+c₃ |
|---|---|---|---|---|
| spec constants | 0.695502 | 0.226270 | 0.078232 | **1.000004** |
| Taylor of 2ˣ−1 | 0.693147 | 0.240227 | 0.055504 | 0.988878 |

The constants are **not** the Taylor series: they are an endpoint-anchored
cubic fit with `p(0)=0` and `p(1)≈1`, which makes the factor continuous across
whole-exponent boundaries (`factor(65535)=131071` vs `2·factor(0)=131072`, a
7.6×10⁻⁶ shortfall). Their validity is established below by exhaustive
comparison, not by provenance.

## 3. Exhaustive error sweep — all 65,536 fractional inputs

Reference: `2^(f/65536)` in **128-fractional-bit integer fixed point**, built
from sixteen nested integer square roots (`c₁=⌊√2·2¹²⁸⌋`, `c_{k+1}=⌊√(c_k·2¹²⁸)⌋`,
product over the set bits of `f`). Reference relative error ≤ ~31·2⁻¹²⁸ ≈ 10⁻³⁷
— arbitrary precision used **only as the external reference**, never in the
consensus path. No floating point in the reference either.

| Property | Result |
|---|---|
| Maximum \|relative error\| | **1.173×10⁻⁴ at f = 7057** |
| Max signed error, approx > exact | +1.173×10⁻⁴ (f = 7057) |
| Max signed error, approx < exact | −9.091×10⁻⁵ (f = 30712) |
| Monotonic non-decreasing over full domain | **yes** (all 65,536 inputs) |
| Largest single step `poly(f+1)−poly(f)` | 2 units (no discontinuities) |
| `poly(0)` | 0 exactly (on-schedule chain unchanged) |
| Full-pipeline monotonicity (anchor 2^200, exponent ∈ ±3 half-lives) | next target non-decreasing in exponent |

All seven published §6 table rows reproduce **exactly** (factors 65536, 65537,
71475, 77938, 92674, 110225, 131071), and the doc's per-row relative errors
match (e.g. 4.682×10⁻⁶ at f=1, 1.047×10⁻⁴ at f=8192, 2.947×10⁻⁶ at f=65535).

> **Clarification for the vector doc:** its "worst observed relative error
> 1.05×10⁻⁴" is the worst of the seven *tabulated* rows. The true full-domain
> maximum is **1.173×10⁻⁴ at f = 7057**. Not a vector defect — the tabulated
> values are exact — but the sentence should state its scope. (Erratum E-3.)

## 4. Overflow bounds

| Site | Finding |
|---|---|
| `poly` pre-shift sum at f=65535 | 18,446,563,080,438,344,768 — matches the doc digit-for-digit; margin to u64::MAX = 180,993,271,206,847 (0.00098%). A signed 64-bit accumulator overflows by ~2×. **Confirmed.** |
| `anchor_target · factor` | max factor 131071 < 2¹⁷. With POW_LIMIT 2²³² (SHA-256 candidate) max product = 2²⁴⁸ < 2²⁵⁶ — the §12 substitution is **unreachable**. With POW_LIMIT 2²⁴³ (VeltrisHash candidate) max product ≈ 2²⁵⁹ — the substitution is **reachable** (threshold: anchor > ~2²³⁹). See main report A-2. |
| `next << shifts` | reachable for any anchor after ~7+ hours of stall (shifts ≥ 7 at anchor 2²³²); substitution → POW_LIMIT, which equals what the exact math would clamp to. |
| `exponent_num` in i64 | requires \|Δt − ideal\| ≤ 2⁶³/65536 ≈ 1.4×10¹⁴ s (~4.5 M years). Safe for any physical chain; recorded as an external assumption. |

## 5. Minimum and maximum target behaviour

Upper: `next > POW_LIMIT` clamps to POW_LIMIT — exercised by published vectors
§5 #3 and #7 and reproduced exactly.

Lower: `next == 0 → next := 1` — but 1 is **below the canonical mantissa band**
(minimum representable target is 2¹⁶) and §5 encoding **does not terminate** on
it. Demonstrated concretely: a chain of 200,000 blocks at 1 s spacing yields
exponent ≈ −5.4×10⁸, shifts ≈ −8278, next = 1, and `encode(1)` diverges. This
is defect **D-1** in the main report (with proposed replacement wording);
practically unreachable because the ancestor chain would need astronomically
infeasible proof-of-work, but normatively broken.

## 6. Conclusion

The ASERT design is mathematically sound: correct feedback sign, exact
half-life semantics, monotone and continuous approximation with bounded error
(≤1.173×10⁻⁴), and razor-thin-but-verified u64 headroom. The two genuine
soundness-adjacent findings (D-1 lower-clamp encodability; A-2 overflow-
substitution wording) are specification-wording issues, not design failures.
