# Timestamp Consensus — Candidate Designs

Phase 84A Task 3. Three complete rule packages. **None of these is implemented**;
this document specifies them precisely enough to be implemented, reviewed, or
rejected.

Notation: `ts` is the candidate block's timestamp, `parent` its predecessor,
`MTP(n)` the median of the last `n` block timestamps, `now` the validating
node's own clock, `T` the network target block interval, `W` the difficulty
window.

## Shared preliminaries

All three packages share these, because they are forced by the codebase rather
than chosen:

- **No serialization change.** `Block::timestamp` already exists, is already
  `u64`, and is already committed under both proof-of-work algorithms. No block
  hash changes.
- **Genesis is exempt.** Height 0 carries `Network::genesis_timestamp()` and is
  compared against a hard-coded expected genesis; no rule may be applied to it.
- **Activation via `Rule::TimestampBounds`.** The registry entry already exists
  and is unscheduled. Any package activates at a fixed height, per network.
- **Rejection must not be a ban (TS-1).** `P2pError::Chain(_)` currently maps to
  `Misbehavior::InvalidBlock` at exactly the ban threshold. Every package
  requires a new, distinct failure class for "too far in the future" that is
  **not** scored as misbehavior. This is non-consensus and must ship with the
  rule.
- **Non-panicking clock reads (TS-4).** Validation may not use
  `now_unix_seconds()` as written.

## Package A — Median-time-past with a tolerant future bound

The Bitcoin design, adapted.

### Validation rules

```
A1  ts > MTP(11)                       # lower bound, clock-free
A2  ts <= now + 1800                   # upper bound, 30 minutes
```

For heights below 11, `MTP(n)` uses however many blocks exist.

### Rejection behavior

- **A1 fails** → permanent invalidity. The block can never become valid, because
  MTP only advances. Score as `InvalidBlock`.
- **A2 fails** → **deferred**, not invalid. The block may become valid as the
  validator's clock advances. Do not score misbehavior; do not cache as
  invalid; re-evaluate on a later tick or on reconnection.

That asymmetry is not optional. Treating A2 as invalidity produces TS-1.

### Miner requirements

Set `ts = max(now, MTP(11) + 1)`. A miner with a clock more than ~15 minutes
slow will be excluded — see the launch simulation.

### Complexity

**Low.** One median over 11 values on the hot validation path, one clock read.
The median is over a bounded window so cost is constant.

### Interaction with difficulty

**Partial.** A1/A2 bound how far the retarget input can be moved, from
unbounded to a small multiple (measured: 1.13× forward, 0.95× backward). But the
retarget still reads **raw endpoint timestamps**, so a single miner holding the
boundary block still moves the input by its full permitted envelope. Bitcoin's
surviving time-warp is the same shape of residue.

### Interaction with chain work

None. Chain work is `Σ 16^difficulty` and does not read timestamps. Timestamps
influence work only indirectly, through the difficulty schedule.

### Interaction with orphan handling

A block deferred under A2 must be held, not discarded, or a node with a slow
clock will fail to follow the chain. This requires a real holding buffer with
its own bound — a new resource-exhaustion surface that must be capped.

## Package B — Strict monotonicity with a tight future bound

The Ethereum design, adapted.

### Validation rules

```
B1  ts > parent.timestamp              # strict monotonicity
B2  ts <= now + 900                    # upper bound, 15 minutes
```

### Rejection behavior

Same asymmetry as A: B1 permanent, B2 deferred.

### Miner requirements

`ts = max(now, parent.timestamp + 1)`. In practice, **every** miner must run
accurate time; there is no median to absorb disagreement.

### Complexity

**Lowest of the three.** One comparison. No window, no median, no allocation.

### Interaction with difficulty

Bounds the input comparably to A (measured 1.07× forward, 0.98× backward) and,
being strictly monotonic, eliminates backwards jumps entirely — `span` can never
saturate to zero.

### Interaction with chain work

None, as A.

### Interaction with orphan handling

Same deferral requirement as A, plus a sharper problem: because B1 is relative
to the immediate parent, a reorg changes which parent applies, so a block's
validity is **branch-dependent** in a way A's median bound also has but B
expresses more abruptly at every height rather than being smoothed over 11.

### Why it is nonetheless rejected

Measured honest rejection: **26–37%** at realistic skew. See the simulation.
Simplicity does not survive that.

## Package C — Package A, plus a difficulty algorithm that does not trust timestamps

The Zcash/Monero/Grin insight applied to Veltris: constrain the timestamps
*and* make the consumer insensitive to what remains.

### Validation rules

Identical to Package A. **C is not a different validity surface** — it is A plus
two changes to how `next_difficulty` consumes timestamps.

```
C1  ts > MTP(11)                       # identical to A1
C2  ts <= now + 1800                   # identical to A2
```

### Retarget rules (the actual difference)

```
C3  The retarget endpoints are medians, not raw timestamps:
        span = MTP(11) at the window end  -  MTP(11) at the window start

C4  The span is clamped before use:
        span = clamp(span, W*T/4, W*T*4)
```

### Rejection behavior

As A.

### Miner requirements

As A.

### Complexity

**Medium.** C3 requires the median at a historical offset, which is cheap given
the blocks are already in memory, but it is a **consensus-visible change to
`next_difficulty`** and therefore needs its own test lockdown. C4 is trivial.

### Interaction with difficulty

This is the point of the package.

- **C3** means no single miner can move either endpoint. Moving the window-end
  median requires controlling a majority of 11 consecutive blocks. Measured:
  a boundary-block attacker changes the retarget input by **0%** — the forward
  and backward manipulations produce an identical result.
- **C4** bounds the difficulty response even if the medians themselves are
  skewed, capping the implied average interval to `[T/4, 4T]` in both
  directions. This is Bitcoin's 4× retarget clamp, which Veltris currently lacks.

### Interaction with chain work

None directly — but note that C3 changes `next_difficulty`, which
`validate_next_block` enforces exactly. **Every existing chain's difficulty
schedule would be recomputed under the new rule**, so C is only safe to adopt
**at genesis** or at an activation height, never retroactively. On existing
devnet/beta data it is a chain-invalidating change.

### Interaction with orphan handling

As A, plus: because C3 reads a median at a historical offset, the retarget is
slightly more expensive to evaluate on candidate branches during a reorg. Bounded
and small, but it is on the fork-choice path.

### Calibration caveat found by simulation

Measuring median-to-median rather than endpoint-to-endpoint yields a
systematically **different span** — measured at ≈0.90× the raw span in the
model. The target interval must be calibrated against MTP-to-MTP spans, or the
chain will run persistently fast by roughly that factor. This is a real design
detail, not an artifact to ignore.

## Comparison

| | A | B | C |
|---|---|---|---|
| Validity rules | MTP(11), 30 min | parent, 15 min | MTP(11), 30 min |
| Clock-free? | Lower bound only | Lower bound only | Lower bound only |
| Honest rejection (±5 min skew) | **0.08%** | **36.6%** | **0.08%** |
| Boundary-block manipulation | 1.13× / 0.95× | 1.07× / 0.98× | **1.00× (no effect)** |
| Difficulty response clamped? | No | No | **Yes, 4×** |
| Implementation complexity | Low | Lowest | Medium |
| Changes `next_difficulty`? | No | No | **Yes** |
| Safe to activate mid-chain? | Yes | Yes | **No — genesis or activation height only** |
| Prior art | Bitcoin, Litecoin | Ethereum PoW | Zcash, Monero, Grin |
