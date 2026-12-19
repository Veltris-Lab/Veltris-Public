# Consensus Package Recommendation

Phase 84B Tasks 6 and 8. One complete consensus package for mainnet genesis.

> **Recommendation only.** No production code was changed in Phases 84, 84A or
> 84B. Adopting this package is a separate decision, and implementing it is a
> separate phase.

## The package

### 1. Timestamp rules (G-03, from Phase 84A)

```
ts > MTP(11)                    # lower bound, reads only chain data
ts <= now + 1800                # upper bound, 30 minutes
```

- Lower-bound failure is **permanent invalidity**.
- Upper-bound failure is **deferred**, not invalid, and **must not** be scored
  as peer misbehavior (finding TS-1).
- Genesis is exempt.

### 2. Difficulty representation (G-07, Task 2)

Compact target packed into the existing `u32` field:

```
nBits = (e << 24) | m,   Θ = m · 256^(e−3),   2^16 ≤ m < 2^24
```

Canonical form enforced at validation. No sign bit. **No serialization change;
no block hash changes.**

### 3. Proof-of-work test

```
valid_pow(b)  ⟺  H(b) ≤ Θ(b)          # 256-bit numeric compare
```

Replaces the leading-zero-hex-digit count.

### 4. Work and cumulative work

```
W(b) = 2^256 / (Θ(b) + 1)
Work(chain) = Σ W(bᵢ)                  # saturating u128 addition
```

### 5. Retarget algorithm (Task 3)

**ASERT**, evaluated at every block, anchored at genesis:

```
Θ_next = Θ_genesis · 2^( (Δt − T·Δh) / λ )
```

with `Δt` and the anchor time both read as **median-time-past**, per Package C.

### 6. Parameters (Task 4)

| Parameter | Value |
|---|---|
| Target interval `T` | **150 s** |
| Half-life `λ` | **24 blocks (3,600 s)** |
| Retarget cadence | every block |
| Per-block clamp | **none** (Package C's C4 span clamp is withdrawn — see below) |
| Target ceiling | genesis target |

### 7. Genesis target (Task 6, mainnet)

```
Θ_genesis = 2^256 / (R₀ · T)
```

**`R₀` cannot be fixed until G-01 resolves**, because it is the launch hash rate
of whichever algorithm is active. Both instantiations, biased deliberately
toward "too easy" per the bootstrap analysis:

| If mainnet is… | Measured rate | Assumed `R₀` | Work | `Θ_genesis` | nBits |
|---|---|---|---|---|---|
| **SHA-256** (current config) | 79,089 H/s/core | **1.4 cores** | 2²⁴ | 2²³² | `0x1E010000` |
| **VeltrisHash** (32 MiB) | 25.08 H/s/core | **2.2 cores** | 2¹³ | 2²⁴³ | `0x1F080000` |

Both nBits values are verified by computation in
`tests/difficulty_simulation.rs::candidate_genesis_nbits_decode_correctly`,
including the canonical-mantissa check.

Both are set easier than a realistic launch, on purpose: bootstrap from 10×
too-easy converges in hours, while 1000× too-hard produces **7.4 days of
near-stall** at launch — far more damaging for a fair-launch chain.

**Tolerance: within 100× of true launch hashrate, biased low.**

### 8. Bootstrap and first retarget

No special bootstrap rule. ASERT is defined from height 1 with genesis as the
anchor; there is no window to fill and no warm-up period. The first retarget
happens at block 1.

## Changes to earlier recommendations

Stated explicitly because they revise prior phases:

| Prior | Revision | Reason |
|---|---|---|
| Phase 84: "re-derive `T` for Veltris; don't inherit 150 s" | **Withdrawn.** Keep 150 s. | The objection was that a 16× ladder couldn't express 150 s at plausible hashrates. A continuous target can, at every rate from 25 to 3,198 H/s. |
| Phase 84A: Package C rule C4, clamp the retarget span to `[W·T/4, W·T·4]` | **Withdrawn.** No clamp. | C4 protected a *windowed* retarget's boundary block. ASERT has no window and no boundary, so the clamp protects nothing and would slow bootstrap when speed matters most. |
| Phase 84A: median endpoints need ~10% recalibration of `T` | **Withdrawn.** No bias exists. | The 0.90× measurement was an artifact of a window anchored at genesis. At steady state: raw 0.9993×, median 0.9993×. |

Package C's C3 (median endpoints) is **retained** and is load-bearing.

## Outstanding risks

| # | Risk | Severity | Status |
|---|---|---|---|
| **N-1** | Fixed-point `2^x` must be bit-exact across implementations | **Critical** | A one-ulp disagreement is a chain split. Must be frozen and vector-tested before genesis. |
| **G-01** | Genesis target cannot be fixed until the PoW algorithm is | **Blocker** | Blocks the whole package. |
| N-3 | Mining-template protocol breaks for external miners and pools | High | `target_prefix` becomes meaningless. Needs a version bump. |
| N-4 | `total_work` uses non-saturating `sum()` | Medium | Safe today only via `MAX_DIFFICULTY = 12`, which this design removes. |
| TS-1 | A timestamp rejection bans an honest peer instantly | High | Non-consensus; must ship with the package. |
| TS-2 | Slow-clocked miners are silently excluded | Medium | Inherent to any median lower bound. Needs diagnostics, not a fix. |
| N-5 | Genesis anchoring means early drift is repaid forever | Low | Bounded by bootstrap error (~350 blocks at 100× error). |
| N-6 | Devnet and beta chain data become invalid | Medium | Must be **reset**, not migrated. |
| — | Sustained exponential growth not modelled | Low | Only single steps and oscillation were simulated. |

## Required implementation tests

An implementing phase must not be considered complete without all of these.

**Consensus lockdown**

1. `2^x` fixed-point vectors: full exponent range, both signs, integer/fraction
   boundaries, cross-checked against an independent implementation. **Gate the
   whole change on this.**
2. Compact-target round trip over the full range, including non-canonical
   encodings, which must be **rejected**.
3. `W(b) = 2^256/(Θ+1)` equals the measured expected hash count, empirically,
   at several targets.
4. `Θ_next` is a pure function of `(Θ_anchor, h, t)` — recomputing at any height
   from the anchor alone reproduces the chain's difficulty exactly.
5. Genesis target and nBits pinned as literals.

**Timestamp rules**

6. `ts = MTP` rejected; `ts = MTP + 1` accepted.
7. `ts = now + 1800` accepted; `ts = now + 1801` **deferred, not invalid, and
   not scored as misbehavior**.
8. Deferred blocks are retried and accepted once the clock advances.
9. The holding buffer for deferred blocks is bounded (resource exhaustion).

**Behavioural**

10. Bootstrap converges from genesis targets 100× too easy and 100× too hard.
11. Mean interval within 1% of target across 1 → 100 miners.
12. Step response to +10× and −90× recovers within ~130 blocks.
13. A single miner controlling any one block cannot move `Θ_next` measurably.
14. `total_work` saturates rather than wrapping.

**Regression**

15. `tests/difficulty_findings.rs::timestamps_are_currently_unvalidated` **will
    fail** — it pins the defect. Rewrite it to assert the new rules; do not
    delete it.
16. Existing devnet/beta fixtures will fail. They must be regenerated, and the
    reset must be deliberate and documented.

## What this package does not solve

- **G-02** (block size / tx count) — untouched.
- **G-12** (storage v2 default, 72-hour soak) — untouched.
- **G-16**, **G-17** — untouched.
- **G-01** — this package *depends* on it and cannot proceed without it.
- **G-04** and **TS-3** — cheap now, expensive after genesis; not addressed.

**Five of eight mainnet blockers remain open.** This package addresses two
(G-03, G-07) and creates seven new requirements. See
[Genesis-Consensus-Freeze.md](Genesis-Consensus-Freeze.md).

## Stop-condition report

| Stop condition | Result |
|---|---|
| Recommended parameters produce unstable block intervals | **Clear.** Mean 1.00×, stdev 1.02× (the inherent Poisson CV), at every participation level from 1 to 100 miners. |
| Cumulative work mathematics inconsistent | **Clear.** Validation and work are both exactly `2^256/(Θ+1)`. |
| Emission schedule materially inaccurate | **Clear.** +0.01% at matched responsiveness; era 0 lands within ~13 hours of 365 days. |
| Package C cannot safely support the chosen retarget | **Clear.** Median endpoints introduce no steady-state bias (0.9993× both), and ASERT's per-block schedule removes the boundary block that Package C's clamp was designed to protect. |

**No stop condition triggered.**
