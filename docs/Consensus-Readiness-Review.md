# Consensus Readiness Review — Phase 85

> **STATUS UPDATE (Phase 86A):** the pacing item this review identified — **G-01**
> — is now **decided: mainnet PoW is VeltrisHash** ([record](G-01-PoW-Decision.md)),
> genesis target `0x1F080000`. The body below is preserved as the Phase 85
> record; references to G-01 as "the pacing item to resolve in parallel" are now
> satisfied. Steps 3, 5-genesis and 6 are no longer gated on the algorithm
> decision (they remain gated on the ASERT/genesis *implementation*). G-03
> timestamp R1 was implemented in Phase 86.

**Review only.** No production code, no consensus implementation, no decision
authority. This document answers one question: *is Veltris ready to begin
production consensus implementation?*

Inputs: [Veltris-Consensus-Spec-v1.1.md](Veltris-Consensus-Spec-v1.1.md),
[Consensus-Spec-Errata-v1.1.md](Consensus-Spec-Errata-v1.1.md),
[Independent-Consensus-Ratification.md](Independent-Consensus-Ratification.md)
(Phase 84D), [Genesis-Consensus-Freeze.md](Genesis-Consensus-Freeze.md),
[Consensus-Implementation-Plan.md](Consensus-Implementation-Plan.md),
[VeltrisHash-Go-NoGo.md](VeltrisHash-Go-NoGo.md).

---

## Task 1 — Every remaining OPEN blocker

Two axes matter and are kept separate: **severity**, and **whether the item
blocks production *implementation* or only *mainnet launch*.** They are not the
same question, and conflating them is the most common way a readiness review
goes wrong.

| ID | Item | Severity | Blocks implementation? | Blocks mainnet? |
|---|---|---|---|---|
| **G-01** | Proof-of-work algorithm (SHA-256 vs VeltrisHash) | **Critical** | **Partially** — blocks steps 3, 5-genesis, 6, 9; not steps 1, 2, 4 | Yes |
| **N-1** | ASERT `2^x` constants ratification | **High → downgraded** | No longer blocking — see Task 3 | No |
| G-02 | Block-size / tx-count limit | High | **No** — outside the difficulty/timestamp subsystem | Yes |
| G-12 | Storage v2 default + 72h soak | Medium | No | Yes |
| G-16 | Protocol version negotiation | Medium | No | Yes |
| G-17 | Chain upgrade policy | Medium | No | Yes |

**Decided (not open) but unimplemented:** G-03 (timestamps, 84A) and G-07
(difficulty, 84B) — these are *inputs to* implementation, now specified in v1.1,
not blockers of it. **Done:** G-14 (activation framework, inert).

Non-consensus prerequisites that must ship *with* implementation but do not
block *starting* it: **TS-1** (timestamp rejection must not ban a peer),
**TS-4** (non-panicking clock read), **N-3** (mining-template protocol version),
**N-4** (saturating `total_work`), **N-6** (devnet/beta reset). Each is in the
risk register.

### The key distinction

**Only G-01 blocks production implementation, and only partially.** Steps 1
(timestamps), 2 (compact target) and 4 (chain work) of the implementation plan
depend on neither G-01 nor N-1. They are fully specified, independently
ratified, and can begin immediately. Everything else — G-02, G-12, G-16, G-17 —
blocks *mainnet*, not the act of writing and testing consensus code.

---

## Task 2 — G-01: is the PoW decision settled?

### No. The decision has not been made.

The **technical** question is resolved; the **governance** decision is not.

- Phase 83's [VeltrisHash-Go-NoGo.md](VeltrisHash-Go-NoGo.md) rates VeltrisHash
  **"A — technically ready before genesis,"** conditional on three items, none
  of which is a defect in VeltrisHash itself.
- At the time of this review, mainnet and testnet were **configured for
  SHA-256**, pinned by `pow_consistency::mainnet_pow_selection_is_unchanged`.
  (Since superseded: see the Phase 86A status update above; the legacy mainnet
  SHA-256 configuration has also been retired and now fails closed.)
- The spec carries **both** genesis-target candidates (SHA-256 `2^232`,
  VeltrisHash `2^243`) precisely because the choice is unmade.

So "settled technically, undecided officially." The two are being conflated in
casual summaries and should not be.

### Why this genuinely blocks part of implementation

G-01 is not merely a mainnet-config toggle. It has **two concrete downstream
dependencies inside the consensus code**:

1. **The digest is undefined until PoW is chosen.** §7 (target comparison) and
   step 3 compare "the digest"; its width, preimage and byte order are the PoW
   function's, not the difficulty layer's. Step 3 cannot be correctly built
   without it.
2. **The E-2 overflow path is PoW-dependent.** 84D found the ASERT
   product-overflow substitution is **unreachable at SHA-256's `2^232` genesis
   target but reachable at VeltrisHash's `2^243`** (threshold ~`2^239`). v1.1's
   wide-arithmetic rule handles both, but the *test coverage* for step 5 differs
   by algorithm — the reachable path must be exercised if VeltrisHash is chosen.

### Evidence still required to settle G-01

A governance decision, not more analysis. Specifically:

- A recorded decision between SHA-256 and VeltrisHash (or a staged transition).
- **If VeltrisHash:** discharge Phase 83's three conditions, and add the E-2
  product-overflow test vector at `2^243` (the SHA-256 path does not reach it).
- **If SHA-256:** confirm the `2^232` genesis candidate and accept that the
  memory-hard GPU-resistance goal is deferred.
- Either way: fix the genesis `timestamp` and `nbits`, the last two UNDECIDED
  cells in spec §15.

**G-01 is the pacing item.** It should be decided in parallel with steps 1/2/4,
because step 3 and the genesis integration cannot proceed without it.

---

## Task 3 — N-1: does ASERT need an independent mathematical derivation?

### No. It already has one, and implementation need not wait.

This updates the more cautious position taken in Phase 84E, on the strength of
what Phase 84D actually did. 84E flagged that the constants were "verified but
not re-derived from first principles." **84D then re-derived them:**

- the scheduling equation was independently derived and matches;
- the exponent sign gives correct negative feedback;
- ±one half-life is **exactly** ×2 / ×½ (no rounding residue);
- the polynomial is identified as an **endpoint-anchored cubic fit**
  (c₁+c₂+c₃ = 1.000004);
- validated by **exhaustive** comparison of all 65,536 fractional inputs against
  a **128-bit integer fixed-point reference**, error ≤ 10⁻³⁷, no floating point;
- monotonic at every input, largest step 2 units, continuous across the `frac`
  wrap.

For a **16-bit fractional input space, exhaustive verification is stronger than
a symbolic derivation** — it checks every input that can ever occur, rather than
proving a bound that still has to be trusted at the endpoints. There is nothing
a further "independent mathematical derivation" would establish that the
exhaustive 128-bit check has not.

### Residual N-1 risk (now implementation, not mathematics)

The remaining risk is **bit-exact reproduction in the production language**, not
mathematical validity. That is risk **R-1** in the register and is handled by:
pinning the constants as frozen fixtures, forbidding tolerance, and differential
testing against the 84D reference. **N-1 is downgraded from a blocker to a
tested implementation requirement.**

One honest caveat: the 84D derivation and the 84E/85 reviews are all *internal*.
Genuine external cross-team review remains valuable before mainnet — but it is
not a precondition for *beginning* implementation, and the exhaustive check has
already retired the specific "constants might be wrong" concern.

---

## Task 5 — Go / No-Go

### YES — begin implementation.

With a scoping condition that is not optional: **begin the three unblocked
foundation modules now, resolve G-01 in parallel as the pacing item, and gate
the PoW-comparison and genesis-integration steps behind it.**

This is a real "yes," not a hedge. The specification is conditionally ratified
(84D: 73/73 vectors, 42/42 adversarial, independent implementation), the errata
are folded into v1.1, no published vector changed, the mathematics is
independently derived and exhaustively checked, and three substantial modules
have zero remaining specification ambiguity. Making a team wait on G-01 to write
timestamp validation — which does not depend on it — would be wrong.

It is equally not a blanket green light. G-01 is unmade, and it blocks the PoW
comparison and the genesis wiring. A "yes" that ignored that would be
dishonest.

### Exact implementation order

Per [Consensus-Implementation-Plan.md](Consensus-Implementation-Plan.md), with
each step's gate stated:

| Step | Module | Gate | Start |
|---|---|---|---|
| 1 | Timestamp validation (§2–4) + ship TS-1, TS-4 | none | **now** |
| 2 | Compact target encode/decode (§5, 6, 13, 14) | none | **now** |
| 4 | Chain work (§8) + N-4 saturating | none | **now** |
| 5 | ASERT (§9–12) | N-1 discharged ✓; genesis anchor needs G-01 | math now, anchor after G-01 |
| 3 | Target comparison (§7) | **G-01** (digest) | after G-01 |
| 6 | Genesis activation (§15–18) + N-6 reset | **G-01** (genesis target/timestamp) | after G-01 |
| 7 | Consensus tests (freeze every vector; flip R-16) | after 1–6 | — |
| 8 | Integration tests | after 7 | — |
| 9 | Public testnet | after 8; mainnet also needs G-02/G-12/G-16/G-17 | — |

Steps 1, 2, 4 and the ASERT math (5) are parallelisable and unblocked today.
G-01 is on the critical path for everything from step 3 onward and should be
prioritised as a decision, not a study.

### Minimum work before the *gated* steps (not before starting)

1. **Decide G-01** and fix the genesis `nbits` and `timestamp`.
2. That is the whole list for the difficulty/timestamp subsystem. G-02, G-12,
   G-16, G-17 are **mainnet** gates and do not block the testnet at step 9.

---

## One-paragraph verdict

The consensus specification is ready and the mathematics is settled; the single
unmade decision is *which proof-of-work function*, and even that blocks only the
half of the implementation that touches the digest and genesis. Begin the
timestamp, compact-target and chain-work modules now against v1.1; decide G-01
in parallel; gate the remainder behind it. **Go — with G-01 as the pacing
item.**
