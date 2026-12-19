# Timestamp Consensus — Industry Survey

Phase 84A Task 2. How seven proof-of-work chains constrain block timestamps.
**No recommendation is made here**; see [Timestamp-Go-NoGo.md](Timestamp-Go-NoGo.md).

> **Confidence and provenance.** This survey is compiled from protocol
> knowledge, **not** verified against those projects' source trees in this
> phase — no external network access was used. Constants are given with a
> confidence marker. **Anything marked Medium or Low must be re-checked against
> the upstream source before it is used to justify a Veltris parameter.** This
> is recorded as an assumption requiring external review.

## Summary table

| Chain | Lower bound | Upper bound | Strict monotonic? | MTP used for | Time source | Confidence |
|---|---|---|---|---|---|---|
| Bitcoin | > MTP of last 11 | ≤ network-adjusted time + 2 h | No | Bound + locktime (BIP113) | Peer median offset, capped | **High** |
| Litecoin | > MTP of last 11 | ≤ adjusted time + 2 h | No | Same as Bitcoin | Peer median offset | **High** |
| Zcash | > MTP of last 11 | ≤ adjusted time + 2 h | No | Bound + **difficulty averaging endpoints** | Peer median offset | Medium-High |
| Monero | > median of a trailing window (≈60) | ≤ local time + a fixed future limit | No | Bound; DAA trims outliers | Local clock | Medium |
| Ethereum (PoW) | > parent timestamp (strict) | ≤ local time + ~15 s | **Yes** | Not used | Local clock | **High** |
| Kaspa | ≥ median of a past window | ≤ local time + a small allowance | No | Bound + DAA window | Local clock | **Low** |
| Grin | > previous, within a clamped delta | ≤ local time + ~12 block times | Effectively | Not median-based; **delta clamping** | Local clock | Medium |

## Per-chain detail

### Bitcoin

- **Lower bound.** A block's timestamp must be **strictly greater than the
  median of the previous 11 blocks** (MTP). This reads only chain data, so it is
  fully deterministic and replay-stable.
- **Upper bound.** At most 2 hours ahead of "network-adjusted time" — the node's
  clock plus the median offset reported by peers, itself capped. Newer Bitcoin
  Core versions have progressively **reduced reliance on peer time**, treating it
  as advisory, because the peer-offset mechanism was itself an attack surface.
- **Monotonicity.** Deliberately *not* required. Individual blocks may go
  backwards relative to their parent; only the median must advance.
- **Known attacks.** The **time warp** attack: at a retarget boundary, a miner
  stamps the boundary block far in the past to inflate the measured interval and
  crash difficulty. Bitcoin's 2016-block retarget has an off-by-one that makes a
  variant of this viable with majority hashrate; it is a known, unfixed
  wart. Exploited in practice on **testnet3**, where a 20-minute rule
  additionally allows difficulty to be reset to 1.
- **Strengths.** The lower bound never reads a clock, so validation of historical
  blocks is deterministic. Two-hour tolerance is far above realistic skew.
- **Weaknesses.** The upper bound *is* clock-dependent, making acceptance
  observer-dependent near the boundary. Time warp remains possible.
- **Launch suitability.** High. The design is battle-tested at every scale
  including a cold start.

### Litecoin

Materially identical to Bitcoin: MTP-11 lower bound, 2-hour future drift, no
strict monotonicity. It inherits both the strengths and the time-warp wart.
Its faster 2.5-minute block target makes the 2-hour tolerance proportionally
much larger — **48 block intervals** rather than Bitcoin's 12 — which is a
consideration for Veltris, whose 150 s target is similar.

### Zcash

Bitcoin-derived bounds, but the interesting part is the **difficulty algorithm**:
DigiShield v3 averages over a short window (≈17 blocks) and **uses median times
as the window endpoints** rather than raw endpoint timestamps, then damps and
clamps the resulting adjustment.

This is direct prior art for the idea that a single miner should not be able to
move a retarget endpoint, and it is the strongest argument that the approach is
practical rather than novel. It is the design Package C borrows from.

### Monero

- **Lower bound.** Greater than the **median of a trailing window** of roughly
  60 blocks — a longer window than Bitcoin's 11, so harder for a minority to
  shift, at the cost of excluding lagging clocks more aggressively.
- **Upper bound.** A fixed future limit against the node's local clock.
- **Difficulty.** The notable design: the DAA sorts the window's timestamps and
  **discards outliers from both tails** before computing the interval. This is
  robust to a minority of manipulated timestamps *by construction*, rather than
  relying on the validity rules to keep them honest.
- **Weakness.** Longer medians increase the exclusion pressure documented as
  TS-2 below.
- **Launch suitability.** Good, but the parameters assume meaningful
  participation; a 60-block median is a long warm-up on a young chain.

### Ethereum (historical proof-of-work)

- **Strictly monotonic**: a block's timestamp had to exceed its parent's, at
  1-second granularity.
- **Upper bound**: clients rejected blocks more than roughly 15 seconds ahead of
  local time — a very tight tolerance.
- **Why it worked.** A 13–15 s block time meant a strict `>` rule was almost
  never violated by honest miners, and the tight future bound was tolerable
  because operators were expected to run NTP.
- **Why it is a poor fit for Veltris.** Strict monotonicity with a slow block
  target and *heterogeneous, unmanaged* miner clocks is exactly the case the
  simulation shows failing — see Package B's measured rejection rates.

### Kaspa

Uses a blockDAG with GHOSTDAG ordering and a difficulty algorithm over a
sliding window of past blocks, with a median-based past bound and a small
future allowance appropriate to sub-second block times.

**Low confidence on specifics**, and the DAG structure means its timestamp
handling does not transfer cleanly to a linear chain. Recorded for completeness;
it should not be used to justify a Veltris parameter without direct review.

### Grin

- Uses a sliding-window difficulty adjustment (≈60 blocks).
- The notable technique is **clamping the per-block time delta** into a bounded
  range before it reaches the DAA, so an extreme timestamp is neutralised at the
  point of consumption rather than only at the point of validation.
- A future time limit on the order of a small multiple of the block time.

Grin and Monero converge on the same insight from different directions: **do not
rely solely on validity rules to protect the difficulty algorithm — make the
algorithm itself insensitive to extreme inputs.** That insight is the basis of
Package C.

## What the survey establishes

1. **Every surveyed chain constrains timestamps.** Veltris's current position —
   no constraint at all — is not represented anywhere in the field.
2. **The lower bound is nearly always median-based, not strictly monotonic.**
   Ethereum is the exception, and it had a 13-second block time and tight
   operational expectations. This is evidence against Package B.
3. **Every chain accepts wall-clock dependence for the upper bound.** No
   surveyed chain achieves a future bound without reading a clock. This matters
   directly for Veltris because D-03 treats clock-independence as a property
   worth preserving; the field's unanimous verdict is that it cannot be
   preserved *and* have a future bound.
4. **The strongest designs protect the difficulty algorithm separately** from
   the validity rules — Zcash via median endpoints, Monero via outlier trimming,
   Grin via delta clamping. All three treat the validity rule as necessary but
   **not sufficient**.
5. **Bitcoin's time warp survives its MTP rule**, which is the clearest possible
   demonstration of point 4: a correct lower bound did not save the retarget.
