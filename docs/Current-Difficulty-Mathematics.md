# Current Difficulty Mathematics

The exact mathematics Veltris uses today for proof of work, chain work, and
retargeting. Produced by Phase 84 Task 2, derived from source and verified by
execution.

> **Phase 84 stopped here.** A stop condition fired: block timestamps are
> completely unvalidated, which makes every timestamp-driven retarget algorithm
> manipulable. See [the finding](#finding-t-1--block-timestamps-are-entirely-unvalidated-high)
> and [Difficulty-Go-NoGo.md](Difficulty-Go-NoGo.md).

## Definitions

Let `d` be a block's `difficulty` field (`u32`), and `H` the block's
proof-of-work digest rendered as a 64-character lowercase hex string.

### Valid proof of work

```
valid(H, d)  ⟺  len(H) ≥ d  ∧  H[0..d] = "0" × d
```

`hash_meets_difficulty` (`src/types.rs`). The comparison is on the **hex string**,
not on a numeric target. There is no target integer anywhere in the codebase.

### Target threshold (implied)

The rule is equivalent to a target of

```
T(d) = 16^(64−d) − 1        interpreted over the 256-bit digest
```

i.e. the digest must be strictly below `16^(64−d)`. Veltris never materialises
this value; it exists only as the mathematical meaning of the prefix test.

### Expected hashes per block

For a uniform digest, each hex character is uniform over 16 values, so

```
P(valid) = 16^(−d)          exactly
E[hashes] = 16^d            exactly
```

### Per-block work

```
block_work(d) = 16^d        (u128, saturating_pow)
```

### Cumulative work

```
total_work(chain) = Σ block_work(bᵢ.difficulty)     (u128, plain sum)
```

### Fork choice

Strictly greater cumulative work wins; on a tie the incumbent chain is kept
(`prefix_work + branch_work <= self.total_work()` → `SideChain`). At restart,
storage v2 re-derives the tip by work descending, then tip hash ascending.

### Retarget

```
next_difficulty():
  if tip.height < W  or  tip.height mod W ≠ 0:  return clamp(tip.difficulty)
  span   = tip.timestamp ⊖ blocks[tip.height − W].timestamp     (saturating)
  avg    = span / W                                              (integer)
  d' = d + 1   if avg < target
     = d − 1   if avg > target
     = d       if avg = target
  return clamp(d', 1, 12)
```

`adjust_difficulty` + `Chain::next_difficulty`. Non-genesis blocks must carry
**exactly** `next_difficulty()`; a mismatch is `ChainError::WrongDifficulty`.

## Per-network parameters

| Network | Genesis `d` | Target interval | Window `W` |
|---|---|---|---|
| Devnet | 2 | 15 s | 20 |
| Beta | 2 | 30 s | 20 |
| Testnet | 3 | 150 s | 100 |
| **Mainnet** | **3** | **150 s** | **100** |

`MIN_DIFFICULTY = 1`, `MAX_DIFFICULTY = 12`.

## Is one step exactly 16×?

**Exactly 16×.** Not approximately. Each additional required leading hex zero
multiplies the expected hash count by exactly 16, because the prefix test is on
independent uniform hex characters.

The representable ladder is therefore, in expected hashes:

| `d` | Expected hashes | Ratio to `d−1` |
|---|---|---|
| 1 | 16 | — |
| 2 | 256 | 16× |
| 3 | 4,096 | 16× |
| 4 | 65,536 | 16× |
| … | … | 16× |
| 12 | 281,474,976,710,656 | 16× |

**There are exactly 12 representable difficulty levels for the whole life of the
chain**, and no value between any two of them. This is the substance of G-07.

## Safety checks

| Check | Result |
|---|---|
| **Validation work vs chain work consistent?** | **Yes, exactly.** `E[hashes] = 16^d` and `block_work = 16^d` are the same function. No discrepancy. |
| **Integer overflow in `block_work`?** | No. `saturating_pow`, and `d ≤ 12` ⇒ max `16^12 = 2.8×10^14`, far under `u128::MAX`. |
| **Overflow in `total_work` (plain `sum()`)?** | Not reachable. Would need ~1.2×10^24 blocks at max difficulty. Safe by bound, **not** by saturation — worth noting, since the bound depends on `MAX_DIFFICULTY` staying small. |
| **Malformed difficulty accepted?** | No. Non-genesis must equal `next_difficulty()`, which is clamped to `[1,12]`. Genesis is bound-checked in `validate_with_pow`. `d > 64` is unmineable anyway (`len(H) ≥ d` fails). |
| **Division by zero in retarget?** | No. `W` is a non-zero compile-time constant on every network (20/20/100). |
| **Underflow in `span`?** | Guarded by `saturating_sub`, so a backwards timestamp yields `span = 0`. See T-1 — the guard prevents a panic but **not** the manipulation. |
| **Integer truncation in `avg = span / W`?** | Yes, floor division. Biases marginally toward "too fast" ⇒ raise difficulty. Negligible at these magnitudes, but it means `avg = target` is reached only on exact multiples. |
| **Off-by-one in the comparison?** | `< target` raises, `> target` lowers, `= target` holds. Symmetric and correct. |
| **Endianness assumptions?** | None. The test is on a hex string; no byte-order interpretation exists. |

**Stop conditions 1, 2, 3 and 5 are all clear.** Validation and chain work use
identical mathematics, overflow cannot alter fork choice, malformed encodings
cannot be accepted, and the existing `u32` field can represent a safe design
without changing block serialization (it is wide enough for any encoding
discussed in Phase 84).

## Finding T-1 — Block timestamps are entirely unvalidated (High)

**This is the finding that stopped the phase.**

There is **no timestamp validation anywhere in consensus**. Not a future-drift
limit, not a median-time-past rule, not even monotonicity. `BlockError` has no
timestamp variant at all. `Block::validate_with_pow` checks hash correctness,
proof of work, genesis shape, coinbase and transaction signatures.
`Chain::validate_next_block` checks height, prev_hash, difficulty, block
validity, duplicate txids, the supply cap, nonces and balances. Neither looks at
`timestamp`.

Verified by execution, not by reading. On a devnet chain, blocks were mined and
validated with:

```
GENESIS_TS=1735689600 DIFF=2
ZERO:              ts=0                     valid=true
ONE:               ts=1                     valid=true
FAR_FUTURE:        ts=18446744073709        valid=true
MAX:               ts=18446744073709551615  valid=true
FINAL_HEIGHT=4  TIP_TS=18446744073709551615
```

All four were accepted and applied. The chain tip now carries a timestamp of
`u64::MAX`, in sequence after a block timestamped 0.

### Why this blocks G-07

The retarget input is `span = tip.timestamp − blocks[tip.height − W].timestamp`,
and **both endpoints are attacker-chosen** whenever the attacker mines the block
at a window boundary. Concretely:

- Setting the boundary block's timestamp far in the future makes `avg > target`
  ⇒ difficulty drops by 1 ⇒ blocks become 16× cheaper.
- Repeating across windows walks difficulty down to `MIN_DIFFICULTY = 1`
  (16 expected hashes per block) regardless of real hashrate.
- Setting it in the past makes `span` saturate to 0 ⇒ `avg = 0 < target`
  ⇒ difficulty rises, which can be used to stall competitors.

The ±1-per-window clamp bounds the *rate* of manipulation but not its
*destination*. The existing 12-level ladder does not mitigate this; it only
makes each successful step worth 16×.

**Every retarget algorithm the phase was asked to compare — Bitcoin-style
windowed, per-block EMA, ASERT, LWMA, DigiShield — takes timestamps as its
primary input.** With timestamps unconstrained, all of them are manipulable, and
the more responsive designs (ASERT, LWMA, EMA) are *more* exposed than the
current sluggish one, because they react faster to the value being forged.

This is why the phase cannot answer "which retarget algorithm?" yet: the
question is not well-posed until timestamps are constrained.

### Current exposure

Mainnet is not launched, and the beta network is invitation-only with known
participants, so this is not a live incident. It is a **pre-genesis blocker**:
timestamp rules are consensus rules, and adding them after genesis requires a
fork — exactly the class of decision G-07 exists to force before launch.
