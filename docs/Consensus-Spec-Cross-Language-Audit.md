# Consensus Spec — Cross-Language and Risk Audit

Phase 84C Tasks 3, 4 and 5. An adversarial review of
[Veltris-Consensus-Spec-v1.md](Veltris-Consensus-Spec-v1.md), from the
perspective of Rust, C++, Go and Python implementations.

**Method:** every ambiguity below was found by writing the reference
implementation and asking, at each operation, "what would a different language
do here by default?" Several were found *because* the reference implementation
or its own tests got them wrong first; those are marked **[caught in practice]**.

## Summary

| | Count |
|---|---|
| Ambiguities identified | **14** |
| Resolved by a normative rule **and** a vector | 13 |
| Resolved by a normative rule, **no vector possible** | 1 (A-14) |
| **Unresolved** | **0** |

**No unresolved ambiguity remains in the specified subsystem.** That is a
narrower claim than "the specification is complete" — see
[Task 5](#task-5--completeness).

---

## A-1 — Integer division direction on negative operands

**Severity: Critical.** The single most likely source of a chain split.

`exponent = (Δt − ideal) × 65536 / HALF_LIFE` has a negative numerator whenever
the chain is ahead of schedule — roughly half the time.

| Language | `/` on negative integers |
|---|---|
| Rust | truncates toward zero |
| C, C++ (C99/C++11+) | truncates toward zero |
| Go | truncates toward zero |
| **Python** | **`//` floors toward −∞** |

`trunc_div(−3, 3600)` is `0`; `−3 // 3600` is `−1`. A one-unit difference in
`exponent` changes the resulting target and therefore `nbits`.

**Resolved:** spec §11.1 mandates truncation toward zero, names Python as the
exception, and gives the correct idiom. Vectors §7 include four cases that
differ between conventions.

## A-2 — Right shift of a negative signed integer

**Severity: Critical.**

`shifts = (exponent − frac) >> 16` operates on a negative value.

| Language | Behaviour |
|---|---|
| Rust | arithmetic, defined |
| **C++17 and earlier** | **implementation-defined** |
| C++20 and later | defined as arithmetic |
| Go | arithmetic, defined |
| Python | floors — equivalent to arithmetic |

Every mainstream C++17 compiler emits an arithmetic shift, but "in practice" is
not a consensus guarantee.

**Resolved:** spec §11.2 requires arithmetic semantics and directs C++
implementations to a floor-division helper or C++20. Vector §5.2 exercises it.

## A-3 — Signed vs unsigned accumulator in the ASERT polynomial

**Severity: Critical.**

At `f = 65535` the polynomial sum is `18,446,563,080,438,344,768` —
**99.9990% of `u64::MAX`**, and roughly **2× `i64::MAX`**.

| Accumulator | Result |
|---|---|
| `u64` / `uint64_t` / Go `uint64` | correct, 0.00098% margin |
| `i64` / `int64_t` / Go `int` | **overflow** — UB in C++, wraps in Go, panics or wraps in Rust |
| Python `int` | correct (arbitrary precision) |
| `u128` | correct, wide margin |

**Go is the notable hazard:** its default integer type is signed `int`, so a
literal transcription of the formula overflows silently.

**Resolved:** spec §12 requires unsigned 64-bit or wider, states the margin
numerically, and recommends 128-bit. Vectors §6 publish the exact worst-case sum
so implementations can assert against it.

## A-4 — Digest byte order

**Severity: Critical.**

A 32-byte digest must become an integer. Big-endian and little-endian readings
give different values, and **both are "natural"** depending on prior
experience — Bitcoin uses little-endian.

**Resolved:** spec §7 mandates big-endian and states the Bitcoin difference
explicitly. Vectors §3 include a dedicated endianness case: a digest valid
big-endian that **must** be invalid reversed.

## A-5 — Multi-limb comparison order

**Severity: High.** **[caught in practice]**

A `U256` held as `[u64; 4]` little-endian must be compared most-significant limb
first. Rust's `#[derive(Ord)]` compares index 0 first and is silently wrong;
Go's array comparison and C++'s `std::array` `operator<` share the trap.

The reference implementation uses a manual comparison *because* the derived one
is wrong, and its test suite asserts `2^192 > 2^64 − 1` specifically to catch it.

**Resolved:** spec §7 states the requirement and names the trap.

## A-6 — Chain work off-by-one

**Severity: High.**

`W = 2^256/(target + 1)` versus `2^256/target`. The `+1` is required — an
inclusive bound admits `target + 1` digests — but easy to drop, and the error is
invisible at large targets while changing every fork-choice comparison.

**Resolved:** spec §8 derives it. Vectors §4 are of the form `2^(256−b) − 1`,
which fail by exactly one bit pattern if the `+1` is omitted; they cannot pass by
accident.

## A-7 — Computing `2^256` in a 256-bit type

**Severity: High.** **[caught in practice]**

`2^256` is not representable in `U256`. A naive implementation overflows to zero
and then divides by it.

**Resolved:** spec §8 gives the exact in-range identity
`floor((2^256 − 1 − target)/(target + 1)) + 1` and defines the
`target = 2^256 − 1` boundary separately. The reference implementation panicked
on that boundary before the rule was added.

## A-8 — Median convention for even-sized windows

**Severity: Medium.**

Below height 11 the window has an even size. Lower median, upper median and
arithmetic mean are all defensible, and they differ.

**Resolved:** spec §3 mandates `S[floor((|S|−1)/2)]` — the lower median — and
forbids averaging. Vector §8.2 pins `[100, 200] → 100`.

## A-9 — MTP window direction

**Severity: Medium.**

"The last 11 blocks" is unambiguous in prose but easy to implement as the *first*
11, especially if the caller's list order is undocumented.

**Resolved:** spec §3 states the input order and that the window is the last
`min(|A|, 11)`. Vector §8.6 distinguishes them: a 12-element input yields 7,
not 6.

## A-10 — Sorting before indexing

**Severity: Medium.**

The median requires a sort. Indexing the chain-ordered list gives a different
value whenever timestamps are non-monotonic — which Veltris explicitly permits.

**Resolved:** spec §3 requires the sort. Vector §8.4 uses unsorted input.

## A-11 — Compact target rounding direction

**Severity: High.**

§10 produces a `U256`; the header carries `nbits`. Encoding must round. Round-up
and round-down differ by one mantissa unit, and validation compares `nbits` for
**exact equality** — so this is a split condition, not a cosmetic choice.

**Resolved:** spec §5 specifies truncation (toward a harder target) with the
exact algorithm. Vectors §2 verify round-tripping.

## A-12 — Canonical encoding and grinding

**Severity: High.**

Without the mantissa band, `(m = 0x000100, e = 4)` and `(m = 0x010000, e = 3)`
encode the same target. A miner could grind over encodings, and implementations
could disagree about which is expected.

**Resolved:** spec §13 mandates `2^16 ≤ m < 2^24` with explicit validation.
Vectors §1.3 and §1.7 are rejection cases.

## A-13 — The sign bit that isn't

**Severity: Medium.**

Bitcoin's `nBits` treats mantissa bit 23 as a sign flag, inherited from its
big-integer library. An implementer porting from Bitcoin will import that
handling and reject valid Veltris targets.

**Resolved:** spec §5 states there is no sign bit. Vector §1.8 (`0x1e800000`)
must decode successfully — a ported sign check fails it immediately.

## A-14 — Wall-clock semantics

**Severity: Medium. No vector possible.**

R2 compares against the validator's local clock. Ambiguities: leap seconds,
timezone conversion, monotonic vs wall clock, adjustment mid-evaluation.

**Resolved by rule, not fixture** — the input is the environment, not data.
Spec §1 requires Unix seconds UTC ignoring leap seconds and forbids
broken-down-time conversion anywhere in consensus; §2 makes R2 non-objective by
construction, so disagreement produces a **deferral, not a fork**.

This is the only item that cannot be pinned by a fixture, and also the one where
the design deliberately makes disagreement harmless.

---

## Hazards checked and found clean

| Checked | Finding |
|---|---|
| Floating point in consensus | **None.** No consensus quantity is computed in floating point; the reference implementation has no `f64` in any vector-producing path. |
| Timezone / locale dependence | None — no calendar conversion occurs. |
| Endianness of `nbits` itself | N/A — it is a `u32` field; only its serialization has byte order, and that is out of scope (§19). |
| Overflow in `exponent_num` | `(Δt − ideal) × 65536` in `i64` is safe for any timestamp difference under ~2.8×10^14 s. Specified in §12. |
| Overflow in `anchor_target × factor` | Can exceed 256 bits. §12 requires detection and clamping to `POW_LIMIT`. |
| Overflow in `next << shifts` | Same. §12 requires detection and clamping. |
| Drift-bound overflow | `now + MAX_DRIFT` near `u64::MAX`. §12 requires saturation; vectors §9 include the case. |
| Cumulative-work overflow | §8 requires saturating accumulation at ≥128 bits. |
| Division by zero | `target + 1` is never zero (§14 rejects `target = 0`); `HALF_LIFE` is a non-zero constant. |
| Genesis exemption ambiguity | §15 states the exemptions explicitly. |
| Hash-function ambiguity | **Out of scope, and blocking** — G-01 is undecided, so the PoW function is not yet specifiable. |

---

## Task 5 — Completeness

> **Is this specification complete enough that two independent teams could build
> compatible Veltris nodes?**

### **No.**

Not because an ambiguity is unresolved — there are none in what is specified —
but because **what is specified is a subsystem, not a protocol.**

Two teams working from v1 **could** build compatible implementations of
difficulty adjustment, timestamp validation, chain work and target comparison,
and could verify compatibility against the vectors. That is a real result and it
is what this phase was asked to produce.

They could **not** build interoperable nodes. v1 does not specify:

| Missing | Status |
|---|---|
| **The proof-of-work function** | **Blocked on G-01.** Without it, "the digest" in §7 is undefined and the genesis target in §15 cannot be chosen. |
| Byte-level serialization of blocks, headers, transactions | Not started. **Largest single gap** — two teams would compute different hashes for the same logical block. |
| Merkle root construction | Not specified, including the duplicate-last-element rule. |
| Transaction format, signature scheme, signing preimage, txid | Not specified. G-04 also undecided. |
| Coinbase rules, subsidy, supply cap | Implemented, but never written down normatively. |
| Block size / transaction count limits | **Blocked on G-02.** |
| P2P protocol, framing, handshake | Not specified. |
| Genesis timestamp and `nbits` | **Blocked on G-01.** |

### What would make the answer yes

In dependency order:

1. **Resolve G-01.** Everything is downstream: no PoW function, no digest, no
   genesis target.
2. **Specify serialization and the hash preimage.** The gap most likely to
   produce silent incompatibility.
3. **Specify the transaction format and signature preimage** (with G-04).
4. **Resolve G-02** and specify the limits.
5. **Specify the P2P protocol.**
6. **Fix the genesis constants** and publish the genesis block itself as a
   vector.

Items 2, 3 and 5 are each comparable in size to this document.

### An honest limitation of the vectors

The vectors were generated by **one** implementation. They prove the
specification is *implementable* and *self-consistent*. They do **not** prove it
is *unambiguous* — only a second implementation, written independently from the
prose by someone who did not write it, tests that.

The ASERT polynomial constants in §10 are inherited from an existing production
design (Bitcoin Cash's `aserti3-2d`). This phase verified their monotonicity
across all 65,536 inputs, their error bound (<0.0105%) and their overflow
margin. It did **not** re-derive them from first principles. Both should happen
before ratification.
