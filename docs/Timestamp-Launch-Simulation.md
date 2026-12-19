# Timestamp Consensus — Launch Simulation

Phase 84A Task 5. Every number here was produced by executing
`tests/timestamp_simulation.rs`, not asserted from reasoning.

## Method

A deterministic model, self-contained in the test file. Nothing in `src/` is
involved; the rule packages are re-implemented locally as pure functions.

- **Block discovery** is a Poisson process — inter-arrival times are
  exponentially distributed with mean `T`. Using a fixed interval would
  understate how often honest timestamps land far apart, which is exactly what a
  monotonicity rule punishes.
- **Miner clocks** each carry a fixed offset drawn uniformly from `±max_skew`.
- **The validator** holds offset zero and sees each block after a propagation
  delay, which *helps* a future-drift bound (real time has advanced by then) and
  is modelled rather than assumed away.
- **Parameters** are the real mainnet ones read from `Network::Mainnet`:
  `T = 150 s`, `W = 100`.
- 5,000 blocks per scenario, fixed PRNG seed, fully reproducible.

Reproduce with:

```
cargo test --test timestamp_simulation -- --nocapture --test-threads=1
```

## Result 1 — Honest rejection rate

Fraction of honestly produced blocks a validator would reject.

```
=== honest rejection rate (mainnet target 150s, 5000 blocks) ===
scenario                    current          A          B          C
1 miner,   no skew            0.00%      0.00%      0.32%      0.00%
5 miners,  +/-5 min           0.00%      0.00%     26.14%      0.00%
5 miners,  +/-30 min          0.00%      7.32%     61.80%      7.32%
50 miners, +/-5 min           0.00%      0.08%     36.62%      0.08%
50 miners, +/-30 min          0.00%     23.48%     68.68%     23.48%
```

**Package B is disqualified by this table.** Strict monotonicity rejects a
quarter to two-thirds of honest blocks once miners hold different clocks,
because exponentially distributed intervals routinely produce a block whose
honest timestamp precedes its parent's. B also rejects 0.32% with a *single*
miner and no skew at all — one-second granularity against a Poisson process
occasionally produces two blocks in the same second.

A and C are identical by construction (they share a validity surface) and cost
essentially nothing at realistic skew.

## Result 2 — Why the rejections happen

The decomposition that overturned the assumption this phase started with.

```
=== rejection cause decomposition (50 miners, package A rules) ===
max skew          total    below MTP  above drift
+/-   5 min  drift  30 min     0.08%        0.08%        0.00%
+/-   5 min  drift 120 min     0.08%        0.08%        0.00%
+/-  15 min  drift  30 min     5.30%        5.30%        0.00%
+/-  15 min  drift 120 min     5.30%        5.30%        0.00%
+/-  30 min  drift  30 min    23.48%       23.48%        0.00%
+/-  30 min  drift 120 min    23.48%       23.48%        0.00%
```

**Every honest rejection comes from the median lower bound. The future-drift
bound never binds — not once, in any scenario.** Quadrupling the drift tolerance
from 30 to 120 minutes changes the rejection rate by exactly zero.

This is **finding TS-2**, and it inverts the conventional framing. D-03
recommends the median lower bound *because* it never reads a clock and so
preserves validation determinism. That reasoning is sound about determinism and
wrong about cost: the clock-free rule is the expensive one. It does not read the
clock at validation time, but it still requires miners' clocks to be
approximately correct, and enforces that requirement by **silently excluding**
slow-clocked miners rather than by reporting a bound violation.

The practical consequence, combined with **TS-1** (a chain-validation failure
scores 100 against a ban threshold of 100): a miner whose clock is 15 minutes
slow loses 5% of its blocks *and is banned by its peers on the first one*, with
no diagnostic explaining why.

## Result 3 — Retarget manipulation

Ratio of the span the retarget *measures* to the span that actually elapsed,
when the attacker mines the block at the window boundary. That is the block
whose timestamp `next_difficulty` reads, so this is the worst case in which the
opportunity is actually taken. The opportunity arises with probability equal to
the attacker's hashrate share per window; it is reported separately rather than
averaged in, because averaging would understate a threat that is fully available
whenever it occurs.

```
=== measured span / true span, attacker mines the boundary block
    (mainnet window 100 blocks, target 150s) ===
push                current         A         B         C
forward            6.819e14     1.13x     1.07x     0.90x
backward            0.000e0     0.95x     0.98x     0.90x
```

- **Current rules**: forward inflation of 6.8×10¹⁴ and total backward collapse to
  zero, from **one block**. This is finding T-1 quantified.
- **A and B** confine it to roughly ±10%. Real, but a single window's ±1
  difficulty step is then all the attacker gains — the *rate* is bounded while
  the destination is not.
- **C** produces the **same value in both directions**, meaning the attacker's
  block changed the retarget input by nothing at all. Median endpoints leave a
  single boundary block with no leverage.

### The 0.90 is a real finding, not noise

C's ratio is 0.90 in both directions because measuring median-to-median spans a
systematically shorter interval than measuring endpoint-to-endpoint. **If
Package C is adopted, the target block interval must be calibrated against
MTP-to-MTP spans**, or the chain will run persistently ~10% fast in this model.
Recorded as a design requirement in the candidate designs document.

## Result 4 — The span clamp

Package C's `clamp(span, W·T/4, W·T·4)` was verified to bound the implied
average interval into `[T/4, 4T]` for inputs of 0, `W·T/100`, `W·T`, and
`W·T·1000`. A single window can therefore never justify more than the existing
±1 difficulty step, whatever the timestamps say.

## Operational simplicity

| | A | B | C |
|---|---|---|---|
| New consensus predicates | 2 | 2 | 2 |
| Changes to `next_difficulty` | none | none | **2 rules** |
| New test lockdown surface | moderate | small | **large** |
| Operator burden | NTP required | **NTP strictly required** | NTP required |
| New diagnostics needed | clock check | clock check | clock check |

## Limitations of this model

Stated plainly, because they bound what these numbers support:

1. **Clock offsets are fixed per miner and uniformly distributed.** Real skew is
   heavy-tailed — most operators run NTP and are within milliseconds; a few are
   badly wrong. The ±30-minute rows should be read as "what happens to the
   miners who are badly wrong", not as a network-wide condition.
2. **No reorg modelling.** Blocks rejected in the model are simply not extended
   onto. A real node would see competing branches, and branch-dependent validity
   under B is not captured — so **B's real cost is understated here**.
3. **Propagation is a constant**, not a distribution, and there is no partition
   modelling. Attack rows 6 and 7 in the attack analysis are reasoned, not
   measured.
4. **Attacker behaviour is a single strategy** (stamp extremally at the
   boundary). No adaptive or multi-window strategy was searched, so these are
   lower bounds on manipulation, not maxima.
5. **The retarget model is the current ±1-per-window rule.** If G-07 replaces it
   with a more responsive algorithm, manipulation exposure changes and this
   analysis must be re-run — the more responsive the algorithm, the worse the
   exposure.
6. **Hashrate is uniform across miners.** Concentration would make attack row 10
   easier than modelled.
