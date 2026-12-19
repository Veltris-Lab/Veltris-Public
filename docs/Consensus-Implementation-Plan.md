# Consensus Implementation Plan

Phase 84E Task 5. The order in which the v1.1 consensus specification should be
implemented in production. **This document lists ordering and dependencies
only. It contains no code, and building any of it is a separate, unstarted
phase.**

Reference: [Veltris-Consensus-Spec-v1.1.md](Veltris-Consensus-Spec-v1.1.md),
[Veltris-Consensus-Vectors-v1.md](Veltris-Consensus-Vectors-v1.md).

## Before anything: two gates

- **G-01** (proof-of-work algorithm) — **DISCHARGED (Phase 86A):** mainnet PoW is
  **VeltrisHash**, genesis target `0x1F080000` ([record](G-01-PoW-Decision.md)).
  The §7 digest is now the VeltrisHash digest and the §15 genesis target is
  fixed, so steps 3 and 6 have defined inputs. (The code still configures mainnet
  as SHA-256 pending the activation phase — a code flip, not an open decision.)
- **N-1** (the ASERT fixed-point `2^x`) was independently re-derived and its
  constants exhaustively validated in Phase 84D; it remains the
  highest-consensus-risk item and step 5 must pin the constants as frozen
  fixtures and differential-test against the 84D reference.

Step 1 (timestamps) is **implemented** as of Phase 86 (R1 wired, R2 as a tested
function). Steps 1–4 never depended on G-01; steps 3, 5-genesis and 6 depended on
the algorithm decision, which is now made.

## Implementation order

### 1. Timestamp validation (spec §2, §3, §4)

**First, because it has no dependency on the target/work machinery and it is the
lowest-risk consensus surface.**

- Median time past (§3): window direction, sort, lower-median convention.
- R1 lower bound and R2 deferral (§2), with the `TOO_FAR_IN_FUTURE` class kept
  distinct from invalidity.
- Ship the two non-consensus prerequisites **with** this step, not after:
  **TS-1** (a timestamp rejection must not ban a peer) and **TS-4**
  (non-panicking clock read on validation paths).
- Vectors: §8 (MTP), §9 (timestamp validation), including the saturation case.

Depends on: nothing. Blocks: step 6 (validation order integrates it).

### 2. Compact target encoding/decoding (spec §5, §6, §13, §14)

- `decode` with all rejection paths (§14), canonicality (§13), overflow (§12).
- `encode` with truncation toward a harder target and the `MIN_TARGET` floor
  (E-1).
- The no-sign-bit rule and the `MIN_TARGET = 2^16` constant.
- Vectors: §1 (decode, incl. rejections and the no-sign-bit case), §2 (encode
  round trip), plus the E-1 additions (targets 1/2/65535 unencodable, `2^16`
  encodable).

Depends on: a `U256` type. Blocks: steps 3, 4, 5, 6.

### 3. Target comparison (spec §7)

- `be256` big-endian digest interpretation and the inclusive `<=`.
- Most-significant-limb-first comparison (the derived-`Ord` trap).
- Vectors: §3, including the endianness conformance case.

Depends on: `U256`, and **G-01** (defines the digest). Blocks: step 6.

### 4. Chain work (spec §8)

- `W = 2^256/(target+1)` via the in-range identity, the `2^256−1` boundary, and
  saturating cumulative accumulation at ≥128 bits (**N-4**).
- Fork choice: strictly-greater, incumbent-wins-ties.
- Vectors: §4, including boundaries and the monotonicity sweep.

Depends on: `U256`. Blocks: step 6 (fork choice), step 8.

### 5. ASERT (spec §9, §10, §11, §12)

**The highest-risk step. Do not start until N-1 is ratified.**

- The `2^x` fixed-point `poly` with exact constants, `u64`+ headroom (E-3
  characterises its error but does **not** license tolerance — it must be
  reproduced exactly).
- Truncating division (§11.1), arithmetic right shift (§11.2), two's-complement
  `AND` (§11.3).
- **E-2**: the `[-232, 232]` shift bound applied *before* shifting, terminal
  substitution, ≥512-bit intermediate arithmetic, single final clamp to
  `[MIN_TARGET, POW_LIMIT]` (E-1).
- Vectors: §5 (ASERT), §6 (poly table), §7 (division), plus the E-2 additions
  (terminal shift substitution, the reading-divergence vector) and E-1
  (every result canonically encodable).

Depends on: steps 2 and 4, **G-01**, **N-1**. Blocks: step 6.

### 6. Genesis activation (spec §9, §15, §16, §17)

- Wire steps 1–5 into the validation order (§17), first-error-wins, the
  deferred/permanent split (§18).
- Genesis constants (§15): `nbits` is **decided — `0x1F080000`** (Phase 86A,
  G-01 = VeltrisHash); the genesis **timestamp** is still chosen at launch.
  `POW_LIMIT = decode(genesis_nbits) = 2^243` is the anchor.
- No special bootstrap or minimum-difficulty rule (§16).
- Activate via the existing `Rule::FutureDifficultyRule` / `TimestampBounds`
  registry at a fixed height (genesis for a fresh chain).
- **N-6**: devnet and beta chain data become invalid under the new retarget and
  **must be reset, not migrated**.

Depends on: steps 1–5, **G-01**. Blocks: steps 7–9.

### 7. Consensus tests

- Port every published vector (v1 §1–§9 plus the v1.1 additions) into the
  production test suite as **frozen fixtures**.
- Re-point `tests/difficulty_findings.rs::timestamps_are_currently_unvalidated`:
  it pins the *defect* and is expected to fail once step 1 lands. Rewrite it to
  assert the new rules; **do not delete it.**
- Add the property tests from the analysis harnesses (bootstrap convergence,
  participation tracking, step response) as regression guards.

Depends on: steps 1–6.

### 8. Integration tests

- Multi-node retarget under the real P2P/storage stack, not just unit math.
- Reorg correctness with the new fork-choice work values.
- The deferred-block holding buffer bound (§2) under adversarial future
  timestamps, tied to the **TS-1** peer-scoring fix.

Depends on: step 7.

### 9. Public testnet

- A fresh-genesis network on the new consensus, with the chosen G-01 algorithm.
- Observe live retarget, bootstrap from the chosen genesis target, and emission
  timing against the modelled schedule before any mainnet consideration.
- This closes **G-07** and **G-03** in practice, not just on paper.

Depends on: step 8, and the still-open mainnet blockers (G-02, G-12, G-16,
G-17) for a *mainnet* — a testnet may proceed without them.

## Dependency summary

```mermaid
graph TD
    G01["G-01: PoW algorithm (BLOCKER)"]
    N1["N-1: 2^x ratification (BLOCKER)"]
    S1["1. Timestamps (+ TS-1, TS-4)"]
    S2["2. Compact target"]
    S3["3. Target comparison"]
    S4["4. Chain work"]
    S5["5. ASERT"]
    S6["6. Genesis activation"]
    S7["7. Consensus tests"]
    S8["8. Integration tests"]
    S9["9. Public testnet"]

    S2 --> S3
    S2 --> S4
    S2 --> S5
    S4 --> S5
    G01 --> S3
    G01 --> S5
    G01 --> S6
    N1 --> S5
    S1 --> S6
    S3 --> S6
    S5 --> S6
    S6 --> S7 --> S8 --> S9
```

Steps 1, 2 and 4 can be built in parallel and need neither gate. Step 3 needs
G-01. Step 5 needs both gates. Everything downstream of step 6 waits on all of
the above.

## What this plan is not

- Not a schedule. No effort estimates or dates.
- Not an authorisation to implement. G-01 and N-1 are unresolved; steps 5–9
  cannot correctly begin.
- Not a mainnet plan. Step 9 is a testnet. Mainnet additionally requires G-02,
  G-12, G-16 and G-17, none of which this consensus work touches.
