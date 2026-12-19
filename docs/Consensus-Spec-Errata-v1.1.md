# Consensus Specification Errata — v1 → v1.1

Phase 84E. Three errata against
[Veltris-Consensus-Spec-v1.md](Veltris-Consensus-Spec-v1.md), producing
[Veltris-Consensus-Spec-v1.1.md](Veltris-Consensus-Spec-v1.1.md).

All three were raised by the Phase 84D independent ratification, which
otherwise passed 73/73 consensus vectors and 42/42 adversarial tests with an
independent implementation reproducing every published vector.

**Every erratum below was independently re-derived against the committed v1
text before being applied.** None was accepted on the strength of the summary
alone. Evidence: `tests/consensus_spec_v1_1.rs`.

---

## E-1 — Minimum target clamp is not canonically encodable

**Severity: consensus-critical (unreachable in practice).**

### Previous wording (v1 §10)

```
if next == 0:           next := 1
if next > POW_LIMIT:    next := POW_LIMIT
```

### Corrected wording (v1.1 §10)

```
if next < MIN_TARGET:   next := MIN_TARGET
if next > POW_LIMIT:    next := POW_LIMIT
```

with a new constant in v1.1 §5:

```
MIN_TARGET = 2^16          (nBits 0x03010000)
```

### Reason

v1 §13 requires a canonical mantissa `2^16 ≤ m < 2^24`, so **the smallest
representable target is `2^16`**. A target of `1` has no canonical encoding.

v1 therefore contained a contradiction: §10 could produce a target that §5
cannot encode and §13 would reject. An implementation following v1 literally
would, on reaching the clamp, either fail to terminate its encoding search,
panic, or emit a non-canonical `nBits` that every other node rejects.

Verified: `encode(1)`, `encode(2)` and `encode(65535)` all fail; `encode(2^16)`
yields `0x03010000` and round-trips exactly.

### Consensus impact

**None reachable.** The clamp engages only when ASERT would return a target
below `2^16`, which corresponds to roughly `2^240` expected hashes per block.
That is not physically attainable.

Measured: the most extreme published scenario (100 blocks in zero time from
`POW_LIMIT`) lands at `≈2^227` — thirteen orders of magnitude above the clamp.

The correction closes a specification defect, not a live exposure.

### Implementation impact

Low. One constant and one comparison. Implementations **MUST NOT** treat the
minimum as `1`, and **MUST** confirm that every value returned by §10 is
canonically encodable — verified here across 160 anchor/schedule combinations.

---

## E-2 — Overflow handling and terminal substitution are ambiguous

**Severity: consensus-critical (reachable).** The most serious of the three.

### Previous wording (v1 §10, §12)

v1 §10:

```
next := anchor_target * factor                  // U256, see overflow rules
```

v1 §12:

| Site | Rule |
|---|---|
| §10 `anchor_target * factor` | Product may exceed 256 bits. **MUST** detect; on overflow, set `next := POW_LIMIT`. |
| §10 `next << shifts` | **MUST** detect loss of significant bits; on overflow, set `next := POW_LIMIT`. |

### Corrected wording (v1.1 §12)

v1.1 replaces detect-and-substitute with **mandatory wide arithmetic plus a
bounded shift count**, and defines terminal behaviour explicitly:

```
1. Bound the shift count FIRST:
     if shifts >  232:  next := POW_LIMIT   [TERMINAL]
     if shifts < -232:  next := MIN_TARGET  [TERMINAL]

2. Compute in at least 512-bit arithmetic, with NO intermediate substitution:
     P := anchor_target * factor            // exact, < 2^273
     Q := P << shifts  or  P >> (-shifts)   // exact, < 2^505
     next := Q >> 16

3. Clamp ONCE, at the end:
     if next < MIN_TARGET:  next := MIN_TARGET
     if next > POW_LIMIT:   next := POW_LIMIT
```

A value wider than 256 bits at step 3 is by definition greater than
`POW_LIMIT` and clamps to it. **There is no overflow substitution inside
step 2.**

### Reason

The two readings of v1 are **not equivalent**, and v1 did not say which
governs. This is demonstrated, not argued:

```
anchor 2^250, POW_LIMIT 2^255, Δt = 0, Δh = 0, factor = 127349

  detect-and-substitute -> 8000000000000000…  (= POW_LIMIT, terminal)
  wide arithmetic       -> 03e2ea0000000000…
```

Two conforming v1 implementations produce **different targets for the same
input**, hence different `nBits`, hence a chain split. The cause is that
`>> 16` at the end can bring an intermediate that exceeded 256 bits back into
range — so detecting overflow mid-computation discards a result the exact
arithmetic would have kept.

Three further gaps are closed at the same time:

- **Terminal behaviour was undefined.** v1 said "set `next := POW_LIMIT`" but
  not whether the remaining steps still apply. v1.1 marks the shift-bound
  substitutions **TERMINAL**: the value is final and steps 2–3 are skipped.
- **Shift-count behaviour was undefined.** `shifts` derives from a `u64`
  timestamp difference and can exceed 250,000 — measured `277777` for
  `Δt = 10^9`. Shifting by ≥ the type width is **undefined behaviour in C and
  C++** and panics in Rust debug builds. v1.1 bounds the count before shifting.
- **Required width was unstated.** v1.1 derives it: `factor < 2^17` and
  `anchor_target < 2^256` give `P < 2^273`; with `|shifts| ≤ 232` the widest
  intermediate is `2^505`. **512-bit arithmetic is required and sufficient.**

### Why 232 is the bound

`POW_LIMIT / MIN_TARGET = 2^232 / 2^16 = 2^216`, so no shift larger than that
can change which end of the band the result lands on. The bound is set at 232
with margin:

- `shifts ≥ 233` ⇒ `next ≥ 2^32 << 233 >> 16 = 2^249 > POW_LIMIT`;
- `shifts ≤ −233` ⇒ `next < 2^250 >> 233 >> 16 = 2^1 < MIN_TARGET`.

Both saturate regardless of the anchor, so substituting terminally is exact,
not an approximation.

### Consensus impact

**No published vector changes** — see Task 2 below. But the ambiguity was
reachable in principle, and two independent implementations could have
disagreed. This is the erratum that most justified the phase.

### Implementation impact

**Moderate — the largest of the three.** Implementations need a 512-bit
intermediate type (or a 288-bit product plus a shift-aware routine). Anyone who
built to the detect-and-substitute reading must change. The shift bound must be
applied *before* any shift operation, not after.

---

## E-3 — Documented ASERT error bound is understated

**Severity: documentation only.**

### Previous wording

`docs/Veltris-Consensus-Vectors-v1.md` §6:

> Worst observed relative error: **1.05×10⁻⁴** (0.0105%).

`docs/Consensus-Spec-Cross-Language-Audit.md`:

> …their error bound (<0.0105%)…

### Corrected wording

> Worst relative error over the **exhaustive** domain `f ∈ [0, 65535]`:
> **1.172956×10⁻⁴ (0.011730%)**, occurring at `f = 7057`.
> Worst absolute error: **14 units of 2⁻¹⁶**, at `f = 55461`.

### Reason

The v1 figure was the worst of **seven sampled points**, but was published as
though it were a bound. Exhaustive evaluation of all 65,536 inputs finds a
larger maximum — the v1 number understated the true worst case by about 12%.

The corrected bound remains **below** the 1.3×10⁻⁴ (0.013%) figure documented
for the inherited `aserti3-2d` design, so the polynomial still behaves as
claimed. No mathematics changes.

### Consensus impact

**None.** `poly` is unchanged; every output for every input is identical. Only
the documented characterisation of its accuracy changes.

### Implementation impact

**None**, beyond not relying on the understated figure when writing
conformance tolerances. Implementations **MUST** reproduce `poly` exactly, not
to within any tolerance — the error bound describes the approximation's
distance from the ideal exponential, **not** a permitted deviation between
implementations.

---

## Task 2 — Vector regeneration

### No published vector value changes. Here is why.

| Vector family | Affected by | Outcome |
|---|---|---|
| Compact target decode (9) | — | Unchanged; E-1/E-2 touch neither encode nor decode |
| Compact target encode (6) | — | Unchanged |
| Target comparison (5) | — | Unchanged; §7 untouched |
| Chain work (5 + 2 bounds) | — | Unchanged; §8 untouched |
| ASERT adjustment (8) | E-1, E-2 | **Re-derived under v1.1: all 8 identical** |
| ASERT exact-halving (2) | E-1, E-2 | Re-derived: `2^200 → 2^201 / 2^199`, identical |
| Polynomial table (7 rows) | E-3 | Unchanged — the row values are recomputed identically |
| Division (7) | — | Unchanged; §11.1 untouched |
| Median time past (6) | — | Unchanged; §3 untouched |
| Timestamp validation (6) | — | Unchanged; §2 untouched |

**Why the ASERT vectors are unmoved:**

- **E-1** engages only below `2^16`. The lowest published result is `≈2^227`.
- **E-2** engages only when an intermediate exceeds 256 bits. The published
  anchor is `2^232` and `factor < 2^17`, so `P < 2^249` — comfortably inside
  256 bits. Vectors 3 and 7 do clamp, but at the **final** `POW_LIMIT` clamp,
  which both readings share.

This is asserted mechanically, not by inspection:
`published_asert_vectors_are_unchanged_under_v1_1` re-derives all eight from
the published hex strings and fails if any differs.

### One published *statistic* changes

The E-3 bound is a derived statistic, not a vector. Stating it plainly rather
than editing it quietly: **1.05×10⁻⁴ → 1.172956×10⁻⁴**. The seven table rows
it summarised are unchanged.

### New vectors added by v1.1

These are **additions**, not replacements. No prior value is superseded.

#### N-1 — Minimum canonical target (E-1)

| target | encodable | nBits |
|---|---|---|
| `1` | **no** | — |
| `2` | **no** | — |
| `65535` (`2^16 − 1`) | **no** | — |
| `65536` (`2^16`) | **yes** | `0x03010000` |

#### N-2 — Terminal shift substitution (E-2)

Anchor `2^200`, `POW_LIMIT = 2^232`, spacing 150, half-life 3600:

| Δt | shifts | terminal | next target |
|---|---|---|---|
| `+1,000,000,000` | `277777` | **yes** | `POW_LIMIT` = `2^232` |
| `−1,000,000,000` | `−277778` | **yes** | `MIN_TARGET` = `2^16` |

#### N-3 — Reading divergence (E-2)

Anchor `2^250`, `POW_LIMIT = 2^255`, `Δt = 0`, `Δh = 0`, `factor = 127349`:

| Reading | Result |
|---|---|
| Detect-and-substitute (v1, reading A) | `8000…0000` (`2^255`) |
| **Wide arithmetic (v1.1, normative)** | **`03e2ea00…0000`** |

A conforming v1.1 implementation **MUST** produce the second value. This vector
exists specifically to detect the wrong reading.

---

## Task 4 — Freeze review

### Are any consensus decisions still open?

**Yes — five, and two of them block the specification itself.**

### Blocking the specification

| # | Item | Why it blocks |
|---|---|---|
| **G-01** | Proof-of-work algorithm (SHA-256 vs VeltrisHash) | §7 compares "the digest", which is undefined until the PoW function is fixed. §15's genesis target is derived from the algorithm's hash rate and cannot be chosen. **The single binding blocker.** |
| **N-1** | Bit-exact fixed-point `2^x` ratification | Constants are inherited from `aserti3-2d`. Verified here (monotonic over all 65,536 inputs, exhaustive error 1.173×10⁻⁴, no overflow) but **not re-derived from first principles**. A one-ulp disagreement is a chain split. |

### Blocking mainnet, outside this specification

| # | Item | Status |
|---|---|---|
| **G-02** | Block size / transaction count limit | Untouched by Phases 84–84E |
| **G-12** | Storage v2 as default + 72-hour soak | **Complete** - v2 is default; required 72-hour certification soak passed in Round 2 (72.05 h) |
| **G-16 / G-17** | Protocol version negotiation; chain upgrade policy | Not addressed by any phase |

### Explicitly non-blocking

Recorded so they are not mistaken for gates:

| Item | Why non-blocking |
|---|---|
| **TS-1** — timestamp rejection bans an honest peer | Non-consensus. Must ship *with* the implementation, but does not block the freeze. |
| **TS-2** — slow-clocked miners silently excluded | Inherent to any median lower bound. Needs diagnostics, not a rule change. |
| **TS-3** — transaction timestamps unvalidated | Low severity; entangles with G-04; separate track. |
| **TS-4** — `now_unix_seconds()` panics pre-1970 | Trivial, non-consensus. |
| **N-3** — mining-template protocol break | Non-consensus compatibility event; needs a version bump. |
| **N-4** — `total_work` non-saturating | Implementation requirement, already specified in §8. |
| **N-6** — devnet/beta reset | Operational consequence, not a decision. |
| Serialization, Merkle, transaction format, P2P | Out of v1.1 scope by declaration (§19), not undecided *within* it. |

### Freeze status

**The difficulty/timestamp/work/PoW-comparison subsystem is frozen at v1.1,
conditional on G-01 and N-1.**

Within its declared scope, no ambiguity remains: 14 identified in Phase 84C, all
resolved; 3 errata in Phase 84D, all resolved here. The specification cannot be
*fully* frozen until G-01 supplies the digest function and the genesis target,
because those are inputs to §7 and §15 rather than open questions inside them.
