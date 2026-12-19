# Panic and Crash-Path Audit

An inventory of every way the node can abort, classified by whether untrusted
input can reach it. Produced in Phase 78.

> **Invariant assertions were not removed to make this audit look clean.** A
> panic that guards an impossible state is *better* than silently corrupting
> balances; those are classified as intentional and kept.

Counts below are **production code only** — everything before each file's
`#[cfg(test)]` module.

---

## Summary by module

| Module | `.unwrap()` | of which lock | `.expect()` | `panic!`/`assert!` | Classification |
|---|---|---|---|---|---|
| `p2p.rs` | 42 | **42** | 1 | 0 | Lock poisoning only |
| `rpc.rs` | 41 | **38** | 4 | 0 | Lock + 3 guarded slice accesses |
| `explorer.rs` | 13 | **13** | 2 | 0 | Lock poisoning only |
| `chain.rs` | 0 | — | 5 | 0 | Invariant assertions |
| `storage_v2.rs` | 3 | 0 | 0 | 1 | Parser-internal, guarded |
| `types.rs` | 0 | — | 3 | 0 | Invariant / clock |
| `veltrishash.rs` | 4 | 0 | 0 | 5 | Parameter assertions |
| `mempool.rs` | 0 | — | 3 | 0 | Invariant |
| `miner.rs` | 2 | 2 | 2 | 0 | Lock + invariant |
| `logging.rs` | 3 | 3 | 0 | 0 | Lock poisoning only |
| `bootstrap.rs` | 3 | 3 | 0 | 0 | Lock poisoning only |
| `wallet.rs` | **0** | — | **0** | 0 | Clean |
| `network.rs` | **0** | — | **0** | 0 | Clean |
| `metrics.rs` | **0** | — | **0** | 0 | Clean |

**Headline:** the production panic surface is dominated by **mutex-lock
poisoning** (`.lock().unwrap()`), not by unguarded parsing of untrusted input.
**No unguarded `.unwrap()` on attacker-controlled data was found** in the audited
modules.

## Classification

### 1. Lock poisoning — *guarded by invariant, intentional*

`.lock().unwrap()` on a `Mutex` panics only if a previous holder already panicked
while holding it. At that point an invariant is already broken and the node's
state is untrustworthy.

- **Count:** ~114 of the ~121 production `unwrap()`s.
- **Reachable by untrusted input?** Only transitively — an attacker would first
  need to cause a panic inside a lock, which is the very thing this audit looked
  for and did not find.
- **Verdict:** **Accepted.** Failing fast is correct for a node; the alternative
  (continuing on poisoned state) risks corrupting balances. Converting these to
  error paths would be a large refactor with no safety gain.

### 2. Guarded slice accesses — *unreachable*

`rpc.rs::estimated_hashrate` uses `blocks.last().unwrap()`,
`window.last().unwrap()`, `window.first().unwrap()`.

- **Guard:** an early `if blocks.len() < 2 { return 0.0 }`, and the window start is
  clamped with `.min(blocks.len().saturating_sub(2))`, so the slice always holds
  ≥ 2 elements.
- **Verified:** by reading the function; the guards dominate every path.
- **Verdict:** **Unreachable by untrusted input.** No change.
- *Note:* this function returns `f64`. It is an **RPC reporting** value explicitly
  documented as "no consensus input", so it does not contradict the Phase 77
  finding that consensus contains no floating point.

### 3. Chain invariant assertions — *intentional, documented*

`chain.rs` has 5 `.expect()`s, notably in `IndexState::apply_block`:
`"validated chain has no overflow"` and `"validated chain never overspends"`.

- **Guard:** `validate_next_block` always runs before `apply_block`, and the store
  is fully re-validated on load.
- **Reachable by untrusted input?** No — a hostile block is rejected by validation
  before application. Locked by Phase 77 tests plus the new
  `rejected_blocks_do_not_mutate_chain_state`.
- **Verdict:** **Accepted** (Phase 76 finding A-2). If ever changed, convert to a
  returned error — never remove the check.

### 4. Storage parser internals — *guarded*

`storage_v2.rs` has 3 `.unwrap()`s and 1 `assert!`. The unwraps are
`try_into().unwrap()` on fixed-width slices **after** explicit length checks
(`buf.len() < HEADER_LEN + 8`, `buf.len() < total`, `payload_len > MAX_RECORD_BYTES`).

- **Reachable by corrupt input?** No — every index is dominated by a length guard,
  verified by reading `parse_record` in Phase 76.
- **Coverage:** `oversized_length_rejected`, `interior_truncated_header_is_fatal_not_silent`,
  torn-tail tests, and fuzz target `index_recovery`.
- **Verdict:** **Unreachable.** No change.

### 5. VeltrisHash parameter assertions — *construction-time*

`veltrishash.rs` has 5 `assert!`s validating scratchpad/iteration parameters, and
4 unwraps on fixed-size conversions.

- **Guard:** parameters come from the **network profile** (compile-time constants),
  not from the wire.
- **Verdict:** **Guarded by invariant.** Fuzz target `veltrishash_input` exercises
  the input path (not the parameters) without panics.

### 6. Clock assumption — *operational*

`types.rs::now_unix_seconds` uses `.expect("system clock is set before 1970")`.

- **Reachable?** Only with a system clock set before 1970.
- **Impact:** process abort at block-stamping time; **not** reachable from the
  network (validation never reads the clock).
- **Verdict:** **Recoverable operational failure**, accepted (pre-existing I-2).

### 7. Deliberate process exits

| Location | Exit | Purpose | Verdict |
|---|---|---|---|
| `chain.rs:696` | `exit(70)` (EX_SOFTWARE) | **Fatal persistence policy** — if a durable write fails, print `FATAL:` and halt rather than continue on non-durable state | **Intentional and correct.** Converting this into "silent recovery" would violate this phase's own rule against hiding corruption. Not unit-tested (would require FS fault injection at the process level) — documented gap. |
| `faucet.rs:711`, `miner_cli.rs:342`, `pool.rs:438`, `bench.rs:574` | `exit(0)`/`exit(1)` | CLI/tool termination paths | Fine — not library code |

### 8. Categories searched and **not** found

| Pattern | Result |
|---|---|
| `unreachable!()` in production | **None** |
| Indexing without a prior bounds check on untrusted data | **None found** |
| Allocation sized directly from an untrusted length | **None** — every path caps first (`MAX_RECORD_BYTES`, `MAX_MESSAGE_BYTES`) |
| Input-influenced recursion | **None** — parsers are iterative; Merkle is bounded by tx count |
| Blocking work inside async tasks | **N/A** — the node is threaded, not async; no runtime to starve |
| Unchecked arithmetic at a decision point | **None** — `checked_*`/`saturating_*` used; the two unchecked balance adds are bounded by the supply cap (I-1) |
| UTF-8 assumptions on untrusted bytes | **None found** — untrusted bytes go through `serde_json`/`from_utf8` with error handling; the fuzz sweep includes invalid-UTF-8 payloads |

## Needs a regression test

| Item | Status |
|---|---|
| Hostile input must not panic any parser | **Added** — `hostile_input_never_panics_any_parser` runs all 14 fuzz targets under `cargo test` (previously only the separate `fuzz-smoke` binary did) |
| Explicit hostile payloads (traversal, script, invalid UTF-8, unbalanced JSON) | **Added** — `explicitly_hostile_payloads_are_handled_safely` |
| Fatal persistence exit path (`chain.rs:696`) | **Gap** — needs process-level FS fault injection; documented, not added (would require a child-process harness beyond this phase's scope) |

## Verdict

No **potential crash path reachable by untrusted input** was identified in the
audited modules. The remaining panic surface is intentional (lock poisoning,
invariant assertions, fatal persistence) and is documented rather than removed.
