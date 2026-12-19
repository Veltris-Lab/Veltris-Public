# M-07 — ASERT shock validation on the shipped stack (2026-10-02)

The difficulty-response evidence for Mainnet-Criteria M-07, produced with the
**production** ASERT implementation. This report records results. On the strength
of them, and of the owner decisions in §1 and §8, M-07 is recorded as met in
[Mainnet-Criteria](../Mainnet-Criteria.md).

## 1. The criterion and the scope decision

Frozen M-07 wording (`docs/Mainnet-Criteria.md`):

> **Difficulty response modelled** (G-07) — A written simulation report covers
> ≥10× influx, ≥90% exodus, and whether `MAX_DIFFICULTY=12` is reachable; any
> resulting change is implemented and tested.

M-07 was written in Phase 79 against the legacy difficulty ladder: a ±1 step per
retarget window, clamped to `[MIN_DIFFICULTY = 1, MAX_DIFFICULTY = 12]`. G-07
asked whether that ceiling could be reached and whether the ladder responded fast
enough. Phase 84 recommended replacing the ladder; Phase 84B modelled ASERT in
floating point; Phase 90 implemented the integer ASERT that ships.

**Owner scope decision (2026-10-02):** M-07 applies to the difficulty algorithm
of the stack being launched. The `MAX_DIFFICULTY=12` clause names the legacy
ladder's hard ceiling; for the shipped integer ASERT the equivalent question is
whether its target bounds — `MIN_TARGET` and the network `pow_limit` — are
reachable under the modelled conditions, and whether they create an unacceptable
response. This maps the requirement onto the replacement architecture; it does
not amend it, and it does not by itself make M-07 met.

## 2. What was exercised

Every target in every run is computed by production code, in the order a
validator and a miner compute it:

| step | production function |
|---|---|
| median time past over the parent and its ancestors | `veltris::types::median_time_past` |
| the next target, from the genesis anchor | `veltris::asert::asert_next_target` |
| the `nBits` a validator requires, and the target the proof of work must meet | `veltris::compact_target::encode_compact_target`, then `decode_compact_target` |
| the miner's timestamp | `veltris::frozen_runtime::candidate_timestamp` |

Consensus constants, all from production: `TARGET_SPACING` = 150 s,
`HALF_LIFE` = 3600 s, `MIN_TARGET` = 2^16, the network `pow_limit`, and a genesis
anchor (height 0, genesis target, genesis time).

| network | parameters | anchor |
|---|---|---|
| mainnet | `ConsensusParams::mainnet`: `pow_limit` = genesis target = 2^243 | genesis target 2^243; genesis time is an unset launch value, so a stand-in (`1_800_000_000`) is used — ASERT depends only on differences from it |
| shipped private testnet | `testnet::genesis()`: `pow_limit` 2^250 | its real genesis: target 2^248, time `1785196800` |

No ASERT arithmetic is reimplemented. The harness checks, for every block, that the
target is inside `[MIN_TARGET, pow_limit]` and encodable.

## 3. Method

Only block discovery is simulated, exactly as in Phase 84B: the time to the next
block is exponential with mean `expected_hashes / hashrate`, where
`expected_hashes = 2^256 / (target + 1)`, drawn from Phase 84B's seeded linear
congruential generator. Miners stamp their own clock (rounded down to whole
seconds), subject to the production timestamp rule.

| parameter | value |
|---|---|
| run length | 20,000 blocks from genesis |
| step | at block 2,000, permanent |
| shocks | ×10 (influx) and ×0.1 (−90% exodus), exactly |
| base hashrate | 250.8 H/s (Phase 84B's 10 cores × 25.08 H/s), and 2,508 H/s |
| seeds | 5 (Phase 84B's half-life search) and 7 (its algorithm comparison); 1–20 for the sweep |
| recovery | Phase 84B's rule, unchanged: blocks after the step until the *expected* interval sits within 15% of 150 s for 10 consecutive blocks |
| bootstrap | the same rule, counted from genesis |
| tail statistics | the second half of the run, as multiples of 150 s |

Phase 84B warm-started at equilibrium with an anchor at block 100. Production
anchors at genesis, so every run here starts from the genesis target and
converges first; the bootstrap column records how long that took. The step at
block 2,000 is after convergence in every run.

The absolute hashrate matters only near the target bounds: away from them ASERT
is scale-free. 250.8 H/s is Phase 84B's figure (measured for a different
VeltrisHash parameter set); it is an assumption about network size, not a
measurement of mainnet. 2,508 H/s is chosen so that every pre- and post-shock
equilibrium is inside mainnet's bounds, isolating the algorithm's own response.

## 4. Results

Reproduce with:

```text
cargo test --release --test asert_shock_validation -- --ignored --nocapture
```

The report is deterministic: the test builds it twice and asserts the two are
identical, and two separate process runs produced byte-identical output.

Interval figures are multiples of the 150 s target. "expected after step" is the
range of the expected interval (`expected_hashes / hashrate`) over all blocks
after the step. "target log2" is the range of block targets.

### 4.1 Steady state

| network, hashrate, seed | bootstrap | tail mean | tail median | tail stdev | at `pow_limit` | at `MIN_TARGET` |
|---|---|---|---|---|---|---|
| mainnet, 250.8, 5 | 108 | 1.000 | 0.688 | 1.023 | 0 | 0 |
| mainnet, 250.8, 7 | 100 | 1.000 | 0.687 | 1.015 | 0 | 0 |
| mainnet, 2508, 5 | 202 | 1.000 | 0.688 | 1.023 | 0 | 0 |
| testnet, 250.8, 5 | 234 | 1.000 | 0.688 | 1.023 | 0 | 0 |

The median ≈ 0.69 and stdev ≈ 1.0 are the exponential distribution's own values
(ln 2 and 1): the chain behaves like proof of work at target.

### 4.2 +10× influx

| network, hashrate, seed | recovery | first 10 blocks after step | step→recovery mean / median | expected after step | at a bound |
|---|---|---|---|---|---|
| mainnet, 250.8, 5 | **130** | 0.180 | 0.432 / 0.274 | 0.103 – 1.655 | none |
| mainnet, 250.8, 7 | 142 | 0.079 | 0.430 / 0.213 | 0.083 – 1.595 | none |
| mainnet, 2508, 5 | **130** | 0.180 | 0.432 / 0.274 | 0.103 – 1.656 | none |
| testnet, 250.8, 5 | **130** | 0.180 | 0.432 / 0.274 | 0.103 – 1.655 | none |

Seeds 1–20 (mainnet 2,508 H/s; testnet 250.8 H/s; mainnet 250.8 H/s — identical):
recovery min 94, median 136, max 179 blocks; none failed to recover. Blocks run
about 10× fast immediately after the shock, and the chain recovers in roughly
5.4 half-lives' worth of blocks. Afterwards the tail returns to mean 1.000.

### 4.3 −90% exodus

| network, hashrate, seed | recovery | first 10 blocks after step | step→recovery mean / median | expected after step | at `pow_limit` after step |
|---|---|---|---|---|---|
| mainnet, 2508, 5 | **130** | 15.58 | 1.647 / 0.389 | 0.218 – 11.07 | 17 |
| mainnet, 2508, 7 | 20 | 6.47 | 4.313 / 1.794 | 0.627 – 8.75 | 0 |
| testnet, 250.8, 5 | **130** | 15.58 | 1.646 / 0.390 | 0.160 – 11.07 | 0 |
| testnet, 250.8, 7 | 20 | 6.47 | 4.313 / 1.794 | 0.627 – 8.75 | 0 |
| **mainnet, 250.8, 5** | **never** | 15.58 | 2.187 / 1.493 | 2.178 – 11.07 | **17,989 of 18,000** |
| **mainnet, 250.8, 7** | **never** | 6.47 | 2.172 / 1.500 | 2.178 – 8.75 | **17,987 of 18,000** |

Seeds 1–20: mainnet at 2,508 H/s and testnet at 250.8 H/s recover in min 11,
median 64, max 130 blocks, none failing. Mainnet at 250.8 H/s: none of the 20
recover.

ASERT adjusts on elapsed time, so after an exodus the slow blocks themselves
accumulate the lag that eases the target: recovery is short **in blocks** but
long in wall-clock time, because those blocks are slow. A short count such as 20
means the exodus hit while the chain happened to be behind schedule, so the
target was already partly eased; the expected-interval range confirms an
overshoot to 0.63× before settling.

The mainnet 2,508 H/s seed-5 run touched `pow_limit` for 17 blocks during its
easing overshoot and then returned inside the band; the clamp held the target and
nothing else happened.

### 4.4 The mainnet 250.8 H/s exodus

After a −90% exodus from 250.8 H/s, the network is at 25.08 H/s. Mainnet's
`pow_limit` is its genesis target, 2^243 — at most 8,192 expected hashes per
block — so the easiest possible block takes 8,192 / 25.08 ≈ 327 s. ASERT eases the
target until it reaches `pow_limit` and is clamped there: blocks then run at about
**2.2× the target interval for as long as the hashrate stays that low**, and the
recovery rule is never met. This is the `pow_limit` bound being reached (§5), not a
stall: the chain keeps producing blocks, and recovers as soon as the hashrate
returns above the threshold.

## 5. Target-bound reachability (the current-stack form of `MAX_DIFFICULTY=12`)

| | mainnet | shipped private testnet |
|---|---|---|
| genesis target | 2^243 | 2^248 |
| `pow_limit` | 2^243 (= genesis target) | 2^250 |
| easiest block | 8,192 expected hashes | 64 expected hashes |
| **`pow_limit` reached at equilibrium below** | **54.6 H/s** | 0.43 H/s |
| hardest block (`MIN_TARGET` = 2^16) | 1.77 × 10^72 expected hashes | same |
| **`MIN_TARGET` reached at equilibrium above** | **1.18 × 10^70 H/s** | same |
| `MIN_TARGET` from the genesis anchor needs | 227 halvings = a 9.5-day schedule lead | 232 halvings = 9.7 days |

**`MIN_TARGET` cannot be reached.** Reaching it needs a hashrate of about
10^70 H/s, or equivalently a chain about 9.5 days ahead of its schedule — and every
hour of lead halves the target, so the work required grows exponentially. Timestamp
manipulation does not avoid that: stamping the minimum timestamp the rules allow
makes the chain *look* ahead of schedule, which raises the difficulty the
manipulator must meet. It was not reached in any run, including a ×1,000,000
influx from 2,508 H/s (lowest target 2^216.94, 10,000 blocks).

**`pow_limit` can be reached, by design, whenever the network hashrate is below
the threshold above.** On mainnet that is 54.6 H/s, because the genesis target is
also the easiest target the chain may ever have (Phase 84B: "no block may ever be
easier than genesis"). It is not reached in the required +10× or −90% scenarios at
2,508 H/s (apart from a 17-block transient), nor on the shipped private testnet at
250.8 H/s. It **is** reached, and held, in the −90% scenario at Phase 84B's
250.8 H/s scale on mainnet (§4.4), and after a ×0.000001 exodus (reached on 7,994 of
8,000 blocks after the step).

Neither bound causes arithmetic failure, a panic, a non-encodable target, or
oscillation: every target in every run was inside `[MIN_TARGET, pow_limit]` and
encodable, and the clamp held steady when reached.

## 6. Comparison with Phase 84B (historical reference only)

| | Phase 84B model (f64, 24-block half-life) | production ASERT |
|---|---|---|
| steady-state stdev | 1.02× | 1.023× (seed 5) |
| +10× recovery, seed 5 | 130 | **130** |
| −90% recovery, seed 5 | 130 | **130** (inside the bounds) |

The step response is the same because it is governed by the half-life, which is
identical. The implementations differ in ways that move the *absolute* schedule
offset, not the rate of response:

- **arithmetic:** production uses integer fixed point with a cubic approximation
  of `2^x` (maximum relative error 1.17 × 10^-4, Phase 84D) and truncating
  division; the model used `f64` and `powf`;
- **representation:** production works on a 256-bit target and then rounds it to
  compact `nBits`; the model used a continuous difficulty;
- **anchor:** production anchors at genesis with the genesis time; the model
  anchored at block 100 with an MTP time, after a warm start at equilibrium;
- **schedule term:** production uses `TARGET_SPACING·(Δh + 1)`, the model
  `T·Δh` — a one-block offset, a constant factor of 2^(150/3600) ≈ 1.03 absorbed into
  the schedule lead;
- **bounds:** the model had no `MIN_TARGET` or `pow_limit` clamp, so it could not
  show the §4.4 behaviour at all.

The exact match at seed 5 is not a claim of numerical identity: recovery is a
threshold count, and these differences happened not to move it in these runs.

## 7. Defects

**None found in the production implementation.** No arithmetic failure, panic,
non-encodable target, pathological oscillation, or unexpected movement. Miner and
validator compute the target with the same function and inputs (production
`block_template.rs` and `block_validation.rs` both call `asert_next_target` from the
genesis anchor and MTP); this harness drives that function, it does not run the two
call sites side by side.

## 8. Conclusion

**While the post-shock equilibrium stays inside the target bounds**, the shipped
integer ASERT responds to a ≥10× influx and a ≥90% exodus as the Phase 84B model
predicted: recovery within 130 blocks at seed 5, and 94–179 blocks (influx) and
11–130 blocks (exodus) across seeds 1–20, every seed recovering. No production
defect was found.

**When it does not**, the target saturates at `pow_limit`. `MIN_TARGET` is
unreachable. `pow_limit` is reachable whenever the network hashrate falls below a
fixed threshold — **54.6 H/s on mainnet**, where the genesis target is the easiest
target — and while below it, blocks run slower than 150 s in proportion and the
recovery rule is not met. In the required −90% scenario at Phase 84B's base of
250.8 H/s, mainnet falls to 25.08 H/s, below that threshold: none of seeds 1–20
recovers, and blocks settle at about 2.2× the target interval until hashrate
returns. A −90% exodus therefore does **not** always end in 150 s blocks; it does
whenever the remaining hashrate can sustain the interval at `pow_limit`.

**Owner acceptance (2026-10-02).** The project owner accepts this response for
M-07: reaching `pow_limit` after a sufficiently severe hashrate loss is the
intentional easiest-target bound of the proof-of-work system, not a consensus
defect, and block intervals necessarily stretch below it until hashrate returns.
M-07 is recorded as met in [Mainnet-Criteria](../Mainnet-Criteria.md).

## 9. Files

- `tests/asert_shock_validation.rs` — the harness. `production_asert_shocks_stay_in_band`
  runs with the normal test suite and checks structural invariants only (targets in
  band and encodable, runs reproducible); `m07_report` produces this report's numbers
  and is run explicitly with `--ignored`.
- Historical reference: `tests/difficulty_simulation.rs`,
  [Difficulty-Parameter-Search](../Difficulty-Parameter-Search.md),
  [Retarget-Algorithm-Selection](../Retarget-Algorithm-Selection.md).
