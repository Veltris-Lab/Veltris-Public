# Veltris Consensus Specification v1.1 (Draft)

**Status:** Draft — normative in intent, **conditionally frozen**, **not
implemented**. Covers proof of work, timestamps, difficulty and chain work
only. **This is not a complete node specification.** See §19.

**Supersedes v1.** v1.1 applies three errata (E-1, E-2, E-3) from Phase 84D
ratification. Changes are confined to §5, §10, §12, §13, §14 and §16. Every
other section is byte-identical to
[Veltris-Consensus-Spec-v1.md](Veltris-Consensus-Spec-v1.md). The rationale,
before/after wording and impact of each change are in
[Consensus-Spec-Errata-v1.1.md](Consensus-Spec-Errata-v1.1.md).

**No published vector value changes between v1 and v1.1** (one derived
*statistic*, the ASERT error bound, is corrected — see §12 and the errata).

**Scope:** Veltris mainnet. Other networks re-parameterise §16 only.

## Conventions

The key words **MUST**, **MUST NOT**, **SHALL**, **SHOULD** and **MAY** are to
be interpreted as in RFC 2119.

All arithmetic in this document is **exact integer arithmetic**. A conforming
implementation **MUST NOT** use floating point anywhere in consensus
evaluation. Where a width is given (`u32`, `i64`, `u64`, `U256`, `U512`),
operations **MUST** be performed at least at that width and **MUST** detect
rather than wrap on overflow, except where wrapping is explicitly specified.

`U256` denotes an unsigned 256-bit integer, `U512` an unsigned 512-bit integer.
`//` denotes exact mathematical division as qualified at each use site —
**never** assume a language default.

---

## 1. Block header fields

*(Unchanged from v1.)*

A block header consists of the following fields. Only the *consensus meaning*
is specified here; the byte serialization is out of scope for v1.1 (§19).

| Field | Type | Meaning |
|---|---|---|
| `height` | `u64` | Position in the chain. Genesis is 0. |
| `prev_hash` | 32 bytes | Hash of the parent. Genesis uses the sentinel defined in §15. |
| `timestamp` | `u64` | Seconds since the Unix epoch, UTC. See §2. |
| `nonce` | `u64` | Proof-of-work search counter. |
| `nbits` | `u32` | Compact target. See §5. |
| `merkle_root` | 32 bytes | Merkle root of the block's transactions. |

`timestamp` **MUST** be interpreted as an unsigned count of SI seconds since
1970-01-01T00:00:00Z, **ignoring leap seconds**, with **no timezone, locale, or
calendar interpretation of any kind**. Implementations **MUST NOT** convert it
to a broken-down local time at any point in consensus evaluation.

---

## 2. Timestamp rules

*(Unchanged from v1.)*

Let `ts` be the candidate block's timestamp, `MTP` the value from §3, `now` the
validating node's current Unix time, and `MAX_DRIFT = 1800` seconds.

```
R1 (lower bound):   ts > MTP
R2 (upper bound):   ts <= now + MAX_DRIFT
```

**R1 is an objective consensus rule.** It reads only chain data. A block
failing R1 is **permanently invalid** — `MTP` is non-decreasing along a chain,
so the block can never become valid.

**R2 is NOT an objective consensus rule.** It depends on the validator's local
clock. A block failing R2 **MUST NOT** be treated as invalid. It **MUST** be
classified `TOO_FAR_IN_FUTURE`, and the validator:

- **MUST NOT** record the block as permanently invalid;
- **MUST NOT** attribute misbehaviour to the peer that supplied it;
- **SHOULD** retain it and re-evaluate as local time advances;
- **MUST** bound the memory used to retain such blocks.

> **Rationale.** R2 makes acceptance observer-dependent near the boundary. If a
> failure of R2 were treated as invalidity, two honest nodes whose clocks differ
> would each consider the other's blocks invalid, and any peer-scoring system
> would ban honest peers.

`now + MAX_DRIFT` **MUST** be computed with **saturating** addition. If `now` is
near `u64::MAX`, a wrapping addition would make an arbitrarily large `ts`
acceptable.

The genesis block (§15) is **exempt** from R1 and R2.

---

## 3. Median Time Past

*(Unchanged from v1.)*

Let `A` be the list of timestamps of the candidate block's ancestors in chain
order, oldest first, with the parent last. Let `N = 11`.

```
W    = the last min(|A|, N) elements of A
S    = W sorted in non-decreasing order
MTP  = S[ floor( (|S| - 1) / 2 ) ]
```

Three points are normative and **MUST** be implemented exactly:

1. `W` is the **last** `min(|A|, N)` elements — the most recent — not the first.
2. `S` **MUST** be sorted before indexing. The input order is not the sorted
   order.
3. For even `|S|`, the index `floor((|S|-1)/2)` selects the **lower** of the two
   central elements. This case arises only below height 11, but it is
   consensus-relevant there and implementations **MUST NOT** average, round up,
   or use `|S|/2`.

`MTP` is non-decreasing along any chain.

---

## 4. Future drift

*(Unchanged from v1.)*

`MAX_DRIFT = 1800` seconds (30 minutes) for Veltris mainnet.

The comparison is against the validator's own clock. Veltris has **no
network-adjusted time**: no timestamp is exchanged in any P2P message, and
implementations **MUST NOT** invent one, as that would be a protocol change.

Node operators **SHOULD** run synchronised time. A node whose clock is more than
`MAX_DRIFT` from the network's will systematically defer valid blocks.

---

## 5. Compact target encoding

**Changed by E-1: introduces `MIN_TARGET`.**

A target is a `U256`. It is carried in the 32-bit `nbits` field:

```
e = nbits >> 24                 // 8-bit exponent, unsigned
m = nbits & 0x00FFFFFF          // 24-bit mantissa, unsigned

target = m * 256^(e - 3)  =  m * 2^(8*(e-3))
```

**There is no sign bit.** Bit 23 of `nbits` (the top bit of `m`) is an ordinary
data bit. Implementations **MUST NOT** import Bitcoin's sign convention.

### Representable range (E-1)

The canonical mantissa band `2^16 ≤ m < 2^24` (§13) means the **smallest
representable target** is:

```
MIN_TARGET = 2^16          (nBits 0x03010000)
```

**No target below `MIN_TARGET` is canonically encodable.** Any consensus rule
that computes a target (§10) therefore **MUST** clamp its result to at least
`MIN_TARGET`; see §10. A target of `1`, which v1 produced at its minimum clamp,
has no valid `nbits` and is forbidden.

### Encoding a target to `nbits`

Given a target `T` with `MIN_TARGET <= T <= POW_LIMIT`, `nbits` is the unique
value produced by:

```
e := 3
loop:
    s := T >> (8 * (e - 3))
    if s < 2^24 and s >= 2^16:
        return (e << 24) | s
    e := e + 1
```

This **truncates** — the encoded target is the largest representable value not
exceeding `T`. Encoding therefore rounds toward a **harder** target, never an
easier one. The input precondition `T >= MIN_TARGET` guarantees the loop
terminates with a canonical mantissa.

> **This is consensus-critical.** §9 computes a target as a `U256` and then
> encodes it; validation compares the block's `nbits` for **exact equality**
> with the expected `nbits`. Two implementations that round differently produce
> different `nbits` and will split the chain.

---

## 6. Compact target decoding

*(Unchanged from v1.)*

```
decode(nbits) -> target or error:
    e := nbits >> 24
    m := nbits & 0x00FFFFFF

    if m < 2^16 or m >= 2^24:        reject: NON_CANONICAL_MANTISSA
    if e < 3:                        reject: INVALID_EXPONENT
    shift := 8 * (e - 3)
    if shift >= 256:                 reject: TARGET_OVERFLOW
    if m << shift overflows U256:    reject: TARGET_OVERFLOW
    target := m << shift
    if target == 0:                  reject: TARGET_ZERO
    if target > POW_LIMIT:           reject: TARGET_ABOVE_LIMIT
    return target
```

The overflow check **MUST** be performed before or during the shift. An
implementation that shifts in a wrapping fashion and checks afterwards will
accept targets it should reject.

Note that a canonical `nbits` never decodes below `MIN_TARGET = 2^16`, so decode
needs no explicit lower bound — the mantissa band enforces it.

---

## 7. Target comparison

*(Unchanged from v1.)*

Let `H` be the block's 32-byte proof-of-work digest.

```
valid_pow(H, target)  ⟺  be256(H) <= target
```

`be256(H)` interprets the 32 bytes as a **big-endian** unsigned 256-bit integer:
`H[0]` is the most significant byte, `H[31]` the least.

Two points are normative:

1. **Byte order is big-endian.** This matches the conventional hex rendering of
   a digest, in which leading zeros appear on the left. Bitcoin interprets its
   digest little-endian; Veltris **MUST NOT**.
2. **The comparison is inclusive** (`<=`). A digest exactly equal to the target
   is valid.

When comparing two `U256` values held as arrays of limbs, implementations
**MUST** compare from the most significant limb downward. A structural or
derived comparison over a little-endian limb array compares the least
significant limb first and is **wrong**.

---

## 8. Chain work

*(Unchanged from v1.)*

Per-block work is the expected number of digests required:

```
W(target) = floor( 2^256 / (target + 1) )
```

The `+1` is exact, not a fudge: `target` is an inclusive bound, so `target + 1`
digests out of `2^256` are accepted.

Since `2^256` is not representable in `U256`, implementations **SHOULD** use the
identity

```
W(target) = floor( (2^256 - 1 - target) / (target + 1) ) + 1
```

which is exact and stays within 256 bits for all `target < 2^256 - 1`. For
`target == 2^256 - 1`, `W = 1` by definition. (That value exceeds `POW_LIMIT`
and is unreachable in consensus, but the function is total.)

Cumulative work:

```
Work(chain) = Σ W(target(b))  for every block b in the chain
```

Implementations **MUST** accumulate with **saturating** addition at a width of at
least 128 bits. Wrapping accumulation is a chain-split condition.

**Fork choice:** the chain with strictly greater cumulative work wins. On an
exact tie the incumbent chain is retained.

---

## 9. Difficulty adjustment

*(Unchanged from v1.)*

For every block at height `h > 0`, the required target is computed by §10 and
then encoded by §5. A block's `nbits` **MUST** equal that encoding exactly.

The anchor is the **genesis block**: `anchor_height = 0`,
`anchor_target = decode(genesis_nbits)`, `anchor_time = genesis_timestamp`.

The time inputs are **median time past values**, not raw timestamps:

- `t_parent` = `MTP` computed over the parent and its ancestors (§3).
- `t_anchor` = `MTP` at the anchor. For a genesis anchor this is the genesis
  timestamp.

> **Rationale.** Using medians means no single block's timestamp can move a
> retarget input, which removes the manipulation described in
> [Current-Difficulty-Mathematics.md](Current-Difficulty-Mathematics.md).

---

## 10. ASERT equations

**Changed by E-1 (minimum clamp) and E-2 (overflow and shift handling).**

Parameters: `TARGET_SPACING = 150` seconds, `HALF_LIFE = 3600` seconds.

```
Δt := t_parent - t_anchor                       // i64, MAY be negative
Δh := parent_height - anchor_height             // i64, >= 0

ideal        := TARGET_SPACING * (Δh + 1)       // i64
exponent_num := (Δt - ideal) * 65536            // i64
exponent     := trunc_div(exponent_num, HALF_LIFE)   // i64, see §11

frac   := exponent AND 0xFFFF                   // u64, always in [0, 65535]
shifts := (exponent - frac) >> 16               // i64, arithmetic shift

factor := 65536 + poly(frac)                    // u64, factor in [65536, 131071]

// --- E-2: bound the shift count BEFORE shifting ---
if shifts >  232:   return POW_LIMIT            // TERMINAL, skip the rest
if shifts < -232:   return MIN_TARGET           // TERMINAL, skip the rest

// --- E-2: compute in >= 512-bit, no intermediate substitution ---
P    := anchor_target * factor                  // U512 exact, < 2^273
Q    := (shifts >= 0) ? (P << shifts) : (P >> (-shifts))   // U512 exact, < 2^505
next := Q >> 16                                 // U512, may exceed 2^256

// --- E-1 + clamp, applied ONCE at the end ---
if next < MIN_TARGET:   next := MIN_TARGET
if next > POW_LIMIT:    next := POW_LIMIT
```

where `poly` approximates `(2^(frac/65536) - 1) * 65536`:

```
poly(f) = ( 195766423245049 * f
          +      971821376 * f^2
          +           5127 * f^3
          +           2^47
          ) >> 48
```

`poly` **MUST** be evaluated in **unsigned 64-bit** arithmetic or wider. See
§12 for why this is not optional.

The `frac`/`shifts` decomposition is exact for negative `exponent` **provided**
`AND` and `>>` behave as two's-complement operations on an infinite-precision
or 64-bit signed value. See §11.

### Notes on the E-2 changes

- **Terminal substitutions are final.** When `|shifts| > 232`, the returned
  value is the result — steps below it are **not** applied, and no further
  clamp is needed (both substituted values are already in band). The bound 232
  is exact: `POW_LIMIT / MIN_TARGET = 2^216`, so no larger shift can change
  which end of the band the result lands on, and 232 carries margin over 216.
- **No intermediate overflow substitution.** v1 permitted "detect overflow past
  256 bits, substitute `POW_LIMIT`" mid-computation. That is **removed**: a
  `>> 16` after the shift can legitimately bring an intermediate that exceeded
  256 bits back into range, so substituting early produces a different, wrong
  target. Compute the full width and clamp once.

---

## 11. Integer rounding rules

*(Unchanged from v1.)*

These are the highest-risk rules in this document.

### 11.1 Division: truncation toward zero

`trunc_div(a, b)` **MUST** round toward zero, not toward negative infinity.

```
trunc_div(-65536, 3600) = -18        (NOT -19)
trunc_div(    -3, 3600) =   0        (NOT -1)
```

Rust, C, C++ and Go `/` on integers truncate toward zero and are correct as
written. **Python's `//` floors and is WRONG here.** Python implementations
**MUST** use `int(a / b)` with exact integers, or
`-(-a // b) if a < 0 else a // b`, or an explicit truncating helper.

Of the seven division vectors in
[Veltris-Consensus-Vectors-v1.md](Veltris-Consensus-Vectors-v1.md), **four
differ** between the two conventions. A conforming implementation must
reproduce the truncating column.

### 11.2 Right shift of a negative value: arithmetic

`(exponent - frac) >> 16` **MUST** be an **arithmetic** shift (sign-propagating,
equivalent to flooring division by 65536).

In C++17 and earlier, right-shifting a negative signed integer is
**implementation-defined**. C++ implementations **MUST NOT** rely on `>>`; they
**MUST** use a floor-division helper, or target C++20 or later where the
behaviour is defined as arithmetic. Rust `>>` on `i64` is arithmetic. Go `>>`
on a signed type is arithmetic. Python `>>` on a negative `int` floors.

### 11.3 Bitwise AND on a negative value

`exponent AND 0xFFFF` **MUST** yield the low 16 bits of the two's-complement
representation, always in `[0, 65535]`. This holds in Rust, C, C++, Go and
Python without special handling.

### 11.4 All other divisions and shifts

Every other division in this specification (§5, §6, §8) has non-negative
operands only, and **MUST** floor. `>>` on unsigned values is a logical shift.

---

## 12. Overflow handling

**Changed by E-2 (wide arithmetic, terminal behaviour, shift bounds) and E-3
(error-bound wording).**

| Site | Rule |
|---|---|
| §6 `m << shift` | **MUST** detect loss of significant bits and reject `TARGET_OVERFLOW`. |
| §10 shift count | **MUST** bound `shifts` to `[-232, 232]` **before** shifting; outside that range substitute `MIN_TARGET` / `POW_LIMIT` **terminally**. |
| §10 `anchor_target * factor` | **MUST** be computed exactly in **≥ 512-bit** arithmetic. `< 2^273`. **No mid-computation substitution.** |
| §10 `P << shifts` / `P >> -shifts` | **MUST** be exact in **≥ 512-bit**. `< 2^505`. Clamp only the final `next`. |
| §10 `exponent_num` | `(Δt - ideal) * 65536` **MUST** be computed in `i64` or wider. |
| §10 `poly(f)` | **MUST** be `u64` or wider — see below. |
| §8 `Σ W` | **MUST** saturate, at ≥128 bits. |
| §2 `now + MAX_DRIFT` | **MUST** saturate. |

### Terminal behaviour (E-2)

A **terminal** substitution returns immediately with the substituted value and
applies no further step. Only the two shift-bound cases in §10 are terminal.
Every other clamp in §10 is applied once, at the end, to a fully computed value.

### Wide-arithmetic requirement (E-2)

The ASERT intermediate **MUST NOT** be truncated or substituted before the
final `>> 16` and clamp. Required width, derived:

- `factor ≤ 131071 < 2^17`, `anchor_target ≤ POW_LIMIT < 2^256` ⇒ `P < 2^273`.
- `|shifts| ≤ 232` ⇒ the widest intermediate is `< 2^505`.

**512-bit arithmetic is required and sufficient.** A value still wider than 256
bits after `>> 16` is, by definition, greater than `POW_LIMIT` and clamps to it
— which is the correct result, not an overflow to substitute.

### Shift-count behaviour (E-2)

`shifts` derives from a `u64` timestamp difference and can exceed 250,000
(measured `277777` at `Δt = 10^9`). Shifting an integer by **≥ its type width**
is **undefined behaviour in C and C++** and panics in Rust debug builds.
Implementations **MUST** apply the `[-232, 232]` bound before performing any
shift.

### Canonical-implementation requirement

Every value returned by §10 **MUST** be canonically encodable per §5/§13. This
is guaranteed by the `MIN_TARGET`/`POW_LIMIT` clamp and has been verified across
160 anchor/schedule combinations. Implementations **MUST NOT** return a target
outside `[MIN_TARGET, POW_LIMIT]`.

### The `poly` headroom is razor-thin

At the maximum input `f = 65535`, the sum before the final shift is

```
18,446,563,080,438,344,768
```

against `u64::MAX = 18,446,744,073,709,551,615` — **99.9990% of the unsigned
64-bit range.**

Consequences that are **not** optional:

- An implementation using **signed** 64-bit (`i64`, `int64_t`, Go `int64`) for
  this sum **WILL overflow**: the value exceeds `i64::MAX ≈ 9.22×10^18` by
  roughly a factor of two. This is a silent wrong answer in C++ and Go, and a
  panic or wrap in Rust.
- An implementation computing the terms in a different order or with different
  grouping **MUST** still keep every partial sum within `u64`. The order given
  in §10 does.
- Implementations **SHOULD** compute in 128-bit where available, which removes
  the hazard entirely at no correctness cost.

### Error bound of `poly` (E-3, corrected)

`poly` approximates the ideal `(2^(f/65536) − 1)·65536`. Over the **exhaustive**
domain `f ∈ [0, 65535]`:

- worst **relative** error: **1.172956×10⁻⁴ (0.011730%)**, at `f = 7057`;
- worst **absolute** error: **14 units of 2⁻¹⁶**, at `f = 55461`.

This supersedes v1's `1.05×10⁻⁴`, which was the worst of seven **sampled**
points, not an exhaustive bound. It remains below the `1.3×10⁻⁴` (0.013%) figure
documented for the inherited `aserti3-2d` design. **The bound describes the
approximation's distance from the ideal exponential; it is NOT a permitted
deviation between implementations.** Implementations **MUST** reproduce `poly`
exactly.

---

## 13. Canonical encoding rules

**Changed by E-1: lower bound is `MIN_TARGET`, not `1`.**

A `nbits` value is **canonical** if and only if:

```
2^16 <= (nbits & 0x00FFFFFF) < 2^24
(nbits >> 24) >= 3
decode(nbits) does not overflow
MIN_TARGET <= decode(nbits) <= POW_LIMIT
```

where `MIN_TARGET = 2^16`. The mantissa band already implies
`decode(nbits) >= 2^16`, so this lower bound is automatically satisfied by any
value passing the mantissa check; it is stated so the invariant is explicit and
so §10's clamp target is unambiguous.

The mantissa band makes the encoding **injective**: each representable target
has exactly one `nbits`. Without it, `m = 0x000100, e = 4` and
`m = 0x010000, e = 3` denote the same target, and a miner could grind over
encodings.

Every block's `nbits` **MUST** be canonical, **and** **MUST** equal the value
computed by §9 exactly. The equality check subsumes canonicality for
non-genesis blocks, but implementations **MUST** still validate canonicality
explicitly so that genesis and any externally supplied `nbits` are checked.

---

## 14. Invalid encoding rules

**Changed by E-1: `TARGET_ZERO` becomes `TARGET_BELOW_MINIMUM`.**

| Condition | Error |
|---|---|
| `m < 2^16` or `m >= 2^24` | `NON_CANONICAL_MANTISSA` |
| `e < 3` | `INVALID_EXPONENT` |
| `m << 8*(e-3)` exceeds 256 bits | `TARGET_OVERFLOW` |
| decoded target `< MIN_TARGET` | `TARGET_BELOW_MINIMUM` |
| decoded target `> POW_LIMIT` | `TARGET_ABOVE_LIMIT` |
| `nbits != expected_nbits` (§9) | `WRONG_DIFFICULTY` |

`TARGET_BELOW_MINIMUM` replaces v1's `TARGET_ZERO`: since the mantissa band
forbids any decoded value below `2^16`, "zero" was a special case of a broader
condition. A canonical `nbits` cannot trigger it; it exists to reject
externally supplied non-canonical encodings. All are **permanent** invalidity.
None may be deferred.

---

## 15. Genesis

*(Unchanged from v1.)*

The genesis block is defined by consensus constants, not derived:

| Constant | Mainnet value |
|---|---|
| `height` | 0 |
| `prev_hash` | The sentinel `"GENESIS"` (see §19 — serialization not yet fixed) |
| `timestamp` | **UNDECIDED** — chosen at launch |
| `nbits` | **`0x1F080000`** — DECIDED (Phase 86A, G-01 = VeltrisHash); see below |
| `POW_LIMIT` | `decode(genesis_nbits)` = `2^243` |
| transactions | none — **no premine** |

`POW_LIMIT` is defined to equal the genesis target: **no block may ever be
easier than genesis.**

Genesis is exempt from §2 (timestamps) and §9 (difficulty). Its `nbits` **MUST**
still be canonical per §13.

### Genesis target selection

```
genesis_target = 2^256 / (R0 * TARGET_SPACING)
```

`R0` is the expected launch hash rate in digests per second. It depends on the
proof-of-work algorithm, which is **decided (Phase 86A, G-01): VeltrisHash**
([record](G-01-PoW-Decision.md)). Both candidate values are retained for the
record; **only the VeltrisHash row is binding**, and the SHA-256 row is
reference-only (SHA-256 is not valid for mainnet consensus):

| Algorithm | `nbits` | target | work | Status |
|---|---|---|---|---|
| **VeltrisHash (16 MiB, 2^19 iterations)** | **`0x1F080000`** | **`2^243`** | **`2^13`** | **BINDING** |
| SHA-256 | `0x1E010000` | `2^232` | `2^24` | reference-only, not mainnet |

The genesis **`nbits` is fixed**; the genesis **timestamp** is still chosen at
launch (§15 table). Both are deliberately biased easier than a realistic launch.

---

## 16. Bootstrap behaviour

**Clarified by E-1.**

There is no special bootstrap rule. §10 is defined at every height `h >= 1`,
with the genesis anchor. There is no window to fill and no warm-up period; the
first adjustment occurs at height 1.

Because `POW_LIMIT` equals the genesis target, a chain whose genesis target was
set too easy will tighten normally, while one set too hard will loosen only
until it reaches `POW_LIMIT` — it can never become easier than genesis. In the
other direction, difficulty can rise only until the target reaches `MIN_TARGET`
(work `2^240`), which is not physically attainable and exists only to keep every
computed target canonically encodable. Implementations **MUST NOT** add a
"minimum difficulty" or "testnet reset" rule; Veltris mainnet has none.

---

## 17. Validation order

*(Unchanged from v1.)*

A conforming validator **MUST** evaluate a candidate block in this order and
**MUST** return the first error encountered. The order is normative because it
determines which error a peer observes and, for R2, whether a block is deferred
or rejected.

```
 1. Height          — height == parent.height + 1
 2. Linkage         — prev_hash == hash(parent)
 3. Timestamp R1    — ts > MTP                       [permanent]
 4. Timestamp R2    — ts <= now + MAX_DRIFT          [DEFER, not invalid]
 5. nBits canonical — §13
 6. nBits expected  — nbits == encode(asert(...))    §9, §10
 7. Header hash     — the header hashes to the claimed value
 8. Proof of work   — be256(H) <= decode(nbits)      §7
 9. Merkle root     — matches the block's transactions
10. Transaction rules — out of scope for v1.1 (§19)
```

Step 4 is the only step that may produce a deferral. Steps 1–3 and 5–9 produce
permanent invalidity.

> Step 4 is placed before the expensive steps deliberately: a far-future block
> should be cheap to set aside. It is placed *after* R1 so that a block which is
> both too old and too far in the future is reported as permanently invalid
> rather than deferred forever.

---

## 18. Consensus error conditions

**Changed by E-1: `TARGET_ZERO` → `TARGET_BELOW_MINIMUM`.**

| Error | Class | Meaning |
|---|---|---|
| `WRONG_HEIGHT` | permanent | §17.1 |
| `WRONG_PREV_HASH` | permanent | §17.2 |
| `TIMESTAMP_TOO_OLD` | permanent | R1 |
| `TOO_FAR_IN_FUTURE` | **deferred** | R2 — **not invalid, not misbehaviour** |
| `NON_CANONICAL_MANTISSA` | permanent | §14 |
| `INVALID_EXPONENT` | permanent | §14 |
| `TARGET_OVERFLOW` | permanent | §14 |
| `TARGET_BELOW_MINIMUM` | permanent | §14 |
| `TARGET_ABOVE_LIMIT` | permanent | §14 |
| `WRONG_DIFFICULTY` | permanent | §9 |
| `BAD_HEADER_HASH` | permanent | §17.7 |
| `INSUFFICIENT_POW` | permanent | §7 |
| `BAD_MERKLE_ROOT` | permanent | §17.9 |

A validator **MUST** distinguish the deferred class from the permanent class in
its API, its caching, and its peer scoring.

---

## 19. What this specification does NOT cover

*(Unchanged from v1.)*

Stated explicitly so no reader mistakes this for a full node specification.

- **Byte-level serialization** of blocks, headers and transactions.
- **The proof-of-work function itself** — whether SHA-256 or VeltrisHash, and
  its exact preimage construction. Governance item G-01, undecided.
- **Merkle root construction**, including the duplicate-last-element rule.
- **Transaction format**, signature scheme, signature preimage, and txid.
- **Coinbase rules**, subsidy schedule and supply cap. (Unchanged from the
  current implementation; not restated here.)
- **Block size and transaction count limits.** Governance item G-02, undecided.
- **P2P protocol**, message framing, and handshake.
- **Storage and reorg mechanics.**
- **Genesis timestamp.** Undecided; chosen at launch. (The genesis `nbits` and
  the PoW algorithm are decided — see §15 and [G-01-PoW-Decision.md](G-01-PoW-Decision.md).)

An implementer working only from this document could build the difficulty,
timestamp and proof-of-work-comparison subsystem correctly. They could **not**
build an interoperable Veltris node.
