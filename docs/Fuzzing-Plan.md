# Fuzzing and Property-Testing Plan

Assessment of what fuzzing/property infrastructure the repository already has,
what it covers, and what is worth adding. Produced in Phase 78.

---

## Current state

| Tool | Present? | Notes |
|---|---|---|
| `cargo-fuzz` / libFuzzer | **Layout only** | A `fuzz/` directory exists for a cargo-fuzz workspace; it is not part of the main build |
| `proptest` | **No** | Not a dependency |
| `arbitrary` | **No** | Not a dependency |
| `quickcheck` | **No** | Not a dependency |
| Mutation testing | **No** | Not configured |
| **Custom fuzz module** | **Yes** | `src/fuzz.rs` — 14 targets, a seed corpus, and a deterministic seeded mutation driver |
| **`fuzz-smoke` binary** | **Yes** | Runs every target for a fixed budget; used in CI |
| **`attack-sim` binary** | **Yes** | 7 adversarial scenarios (consensus, transactions, p2p, connections, rpc, wallet, mining) |
| **Property tests** | **Yes** | `tests/properties.rs` — 8 hand-written property tests |

**Assessment: the repository is better equipped than the absence of `proptest`
suggests.** It deliberately trades third-party fuzzing crates for a
dependency-free, deterministic in-tree harness. Given that the whole project has
only 10 direct dependencies and values reproducibility, that is a defensible
choice, not a gap.

## The 14 existing fuzz targets

| Target | Covers | High-value? |
|---|---|---|
| `tx_json` | Transaction deserialization | ✅ |
| `tx_verify` | Signature verification path | ✅ |
| `block_json` | Block deserialization | ✅ |
| `block_validate` | Full intrinsic block validation | ✅ |
| `merkle_proof` | Merkle proof verification | ✅ |
| `p2p_message` | P2P message parsing | ✅ |
| `rpc_route` | RPC request routing/parsing | ✅ |
| `explorer_decode` | Explorer path/param decoding | ✅ |
| `wallet_json` | Wallet loader | ✅ |
| `chain_json` | Chain file parsing | ✅ |
| `index_recovery` | Storage index recovery | ✅ |
| `pool_share` | Mining pool share submission | ✅ |
| `mining_template` | Mining template handling | ✅ |
| `veltrishash_input` | PoW input handling | ✅ |

Each target is flagged `deterministic`, and the smoke driver **runs deterministic
targets twice per input** to catch nondeterminism as well as panics.

### Coverage against the high-value list

| Requested target | Status |
|---|---|
| Transaction parser | ✅ `tx_json` |
| Block parser | ✅ `block_json` |
| Storage record parser | ✅ `index_recovery` (+ storage unit tests for framing/CRC) |
| RPC request parser | ✅ `rpc_route` |
| P2P message parser | ✅ `p2p_message` |
| Wallet loader | ✅ `wallet_json` |
| **Compact-target conversion** | **N/A** — Veltris difficulty is a leading-zero-hex digit count, not a compact/nBits target (Phase 77, C-41) |
| Signature verification | ✅ `tx_verify` |
| Chain replay | ✅ `chain_json` (+ Phase 77 replay-equality test) |

**Every applicable high-value target already exists.** No new fuzz targets were
needed.

## What Phase 78 changed

The targets existed but were only reachable through the **separate `fuzz-smoke`
binary**, which `cargo test` never invokes. A panic introduced on a hostile-input
path could therefore pass a normal `cargo test` run.

Phase 78 wires the corpus into the regular suite:

- `hostile_input_never_panics_any_parser` — runs **all 14 targets** over the seed
  corpus plus deterministic seeded mutations (fixed seed `0xA5A50078`, 96
  iterations/target) and asserts zero panics.
- `explicitly_hostile_payloads_are_handled_safely` — drives every target with
  curated hostile payloads: path traversal (POSIX and Windows), script injection,
  SQL-ish input, NUL/control bytes, **invalid UTF-8**, deeply unbalanced JSON,
  negative and oversized numerics, and empty input.

Both are deterministic, need no network, and add ~12 s to the suite.

No new dependency was added.

## Recommendations (not implemented — would need approval)

| Item | Value | Cost |
|---|---|---|
| Run `cargo-fuzz` continuously off-CI on the existing targets | High — finds deep bugs a fixed budget misses | Requires nightly Rust + a host to run it |
| Grow the seed corpus from real beta traffic (sanitized) | Medium-High | Small |
| Add `proptest` for chain/mempool state machines | Medium — would strengthen `properties.rs` | Adds a dependency + build time |
| Mutation testing (`cargo-mutants`) to score test quality | Medium — would validate the Phase 77 lockdown tests | Slow; best run occasionally |
| Coverage-guided fuzzing of `parse_record` specifically | Medium | Covered structurally today |

**Recommendation:** keep the dependency-free in-tree harness as the default, now
that it runs under `cargo test`. Add continuous `cargo-fuzz` on a host before
public testnet — it is the highest-value item and needs no code change.
