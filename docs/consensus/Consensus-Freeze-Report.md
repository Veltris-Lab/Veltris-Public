# Veltris Consensus Freeze Report

**Phase 93 — Consensus Freeze Audit.** Final engineering review of the frozen
Veltris consensus engine before the public genesis timestamp is announced.

**Scope.** The *frozen consensus engine* is the set of modules implementing
[`Veltris-Consensus-Spec-v1.1`](../Veltris-Consensus-Spec-v1.1.md) §2–§17 and the
[Genesis Definition](Genesis-Definition-v1.md): `types.rs` (timestamp
primitives), `compact_target.rs`, `pow_compare.rs`, `chain_work.rs`, `u256.rs`,
`asert.rs`, `header.rs`, `genesis.rs`, `block_validation.rs`, and the memory-hard
hash primitive `veltrishash.rs`. This report does **not** cover the legacy
SHA-256 node (`chain.rs` difficulty/MTP, `storage_v2.rs`, `network.rs`, RPC/P2P),
which coexists but is **not part of the freeze** and is **not wired** to the
engine (see *Future non-consensus work*).

**Verdict: the consensus engine is internally complete, deterministic,
documented, and ready to freeze.** The only unresolved consensus items are the
three launch-time genesis values.

---

## 1. Per-phase verification

| Phase | Rule | Spec | Production | Independent reference | Determinism |
|---|---|---|---|---|---|
| 86B | Timestamps (MTP, R1/R2) | §2–§4 | `types.rs` | `tests/timestamp_consensus.rs`, published §8/§9 vectors | pure fn of chain data; R2 clock is an explicit input |
| 87 | Compact target (nBits) | §5, §6, §13, §14 | `compact_target.rs` | `tests/compact_target_reference.rs` | total, never panics (200k+ sweep) |
| 88 | PoW comparison | §7 | `pow_compare.rs` | `tests/pow_comparison_reference.rs` | big-endian, MSB-first `U256` order |
| 89 | Chain work | §8 | `chain_work.rs` | `tests/chain_work_reference.rs` | saturating; identity avoids `2^256` |
| 90 | ASERT | §9–§12 | `asert.rs` | `tests/asert_reference.rs` | i128 scalar + private U512; integer-only |
| 91A | Genesis definition | Genesis-Definition-v1 | *(doc, PRE-LAUNCH FROZEN)* | — | design frozen |
| 91B | Genesis framework | §15, Genesis-Definition | `genesis.rs`, `header.rs` | `tests/genesis_framework_reference.rs` | fixed 92-byte header; deterministic build |
| 92 | Canonical validation pipeline | §17 | `block_validation.rs` | `tests/header_validation_reference.rs` | single ordered path; panic-free; clock is an input |

Each phase: implementation exists ✓, matches the frozen spec ✓, deterministic ✓,
has unit tests ✓, tests are deterministic ✓, has an independent reference where
applicable ✓ (91A is a design document). No duplicated consensus logic, no
alternate implementation, no dead consensus code, no deprecated implementation.

---

## 2. Repository search — classification

Searched the whole tree for: `TODO`, `FIXME`, `panic!`, `unwrap`, `expect`,
`unsafe`, `legacy`, `obsolete`, `deprecated`, old difficulty/chain-work/target/
ASERT/timestamp, native/host-endian serialization, `temporary`, `hack`,
`workaround`, `experimental`.

- **`TODO` / `FIXME` / `hack` / `workaround` / `experimental`:** **zero** in the
  entire `src/` tree.
- **`panic!` / `unwrap` / `expect` / `unsafe` / float / host-endian in the frozen
  consensus modules** (`compact_target`, `pow_compare`, `chain_work`, `u256`,
  `asert`, `header`, `genesis`, `block_validation`), production regions: **none**.
  Every fallible step returns a typed `Result`/`Option`/outcome. All byte
  conversions are explicit `to_le_bytes` / `to_be_bytes` (no `*_ne_bytes`).
- **`veltrishash.rs` (the memory-hard hash primitive on the header-hash path):**

  | Hit | Classification |
  |---|---|
  | `unsafe fn aes_round_ni` (AES-NI intrinsic) | **Acceptable — documented.** Feature-gated (`use_aesni` is only true when `aesni_enabled()` confirmed the `aes`/`sse2` CPU features at runtime), `SAFETY`-commented, and proven **bit-identical** to the portable software round by `aes_ni_matches_software` and `software_and_hardware_paths_agree_on_every_vector`. The digest is therefore identical on every CPU — an optimization with no effect on the consensus output. |
  | `assert!(scratchpad size valid)` in `core_from_seed` | **Acceptable — documented.** A configuration precondition on `VeltrisHashParams` (a network parameter), not on any per-block/attacker-supplied value. Mainnet params (16 MiB, multiple of 64) always satisfy it, so it is unreachable from block data. |
  | `chunk.try_into().unwrap()` (×2, on `chunks_exact(8)`) | **Acceptable.** Infallible by construction: `chunks_exact(8)` yields exactly-8-byte chunks. |
  | `f64` + `assert!` in `BenchReport` / `benchmark()` | **Acceptable.** Non-consensus throughput reporting only; documented "not part of the hash". Not on the hash path. |

- **Everything else** (`chain.rs` legacy difficulty/MTP, `storage_v2.rs`,
  `stress.rs`, `net_sim.rs`, RPC/P2P, miners, tooling): **out of freeze scope**
  (legacy SHA-256 node and test/ops tooling). The frozen engine does not import
  any of it (`block_validation` depends only on the frozen `chain_work`,
  `compact_target`, `asert`, `pow_compare`, `header`, `genesis`, `types`,
  `veltrishash`, `u256`).

**No must-remove findings. No consensus code was changed by this audit.**

---

## 3. Frozen constants — single definition, no conflict

| Constant | Value | Canonical location |
|---|---|---|
| `MIN_TARGET` | `2^16` | `compact_target.rs` (re-exported once as `genesis::GENESIS_MIN_TARGET`) |
| `MIN_TARGET_NBITS` | `0x03010000` | `compact_target.rs` |
| `TARGET_SPACING` | `150` | `asert.rs` |
| `HALF_LIFE` | `3600` | `asert.rs` |
| `SHIFT_BOUND` | `232` (private) | `asert.rs` |
| `MAINNET_MAGIC` | `0x564C544D` | `genesis.rs` |
| `GENESIS_NBITS` | `0x1F080000` | `genesis.rs` |
| `GENESIS_TARGET` | `2^243` | `genesis.rs` |
| `POW_LIMIT` | `2^243` | `genesis.rs` |
| `GENESIS_HEIGHT` | `0` | `genesis.rs` |
| `GENESIS_PREV_HASH` / `GENESIS_MERKLE_ROOT` | `[0; 32]` | `genesis.rs` |
| `MEDIAN_TIME_SPAN` | `11` | `types.rs` |
| `MAX_FUTURE_DRIFT_SECS` | `1800` | `types.rs` |
| `HEADER_LEN` | `92` | `header.rs` |

All values are pinned by `tests/consensus_freeze.rs` (drift tripwire).
`GENESIS_TARGET == POW_LIMIT` is intentional (§15: no block may be easier than
genesis) and asserted by a test.

**Same-valued mirrors elsewhere (classified, not conflicts):**

- `veltrishash.rs` defines a **private** `MAINNET_MAGIC = 0x564C544D` for its own
  self-contained reference test vectors and the full-input `veltris_hash` path.
  It is **not** on the consensus header-hash path (`veltris_hash_from_seed`
  receives an already-magic-folded seed). `genesis.rs` depends on `veltrishash`,
  so the consensus constant cannot be the single cross-module source without a
  dependency cycle; the value is identical, so there is no conflict. **Acceptable
  — documented.**
- `storage_v2.rs` defines a **private** `HEADER_LEN = 92` meaning the *storage
  record frame* size (`magic+ver+type+flags+seq+height+hash+prev+len`). It
  coincidentally equals the consensus header length but is a semantically
  unrelated, non-consensus constant. **Acceptable — name collision only.**
- All `0x564C544D` occurrences across the tree agree; no conflicting magic exists.

---

## 4. Public API audit

Every public consensus function has a **single responsibility**, **no hidden
mutable state** (all take values / `&self` and return values), and is exercised
by tests. There is **one** validation entry point, `validate_header`; the
per-rule primitives (`decode_compact_target`, `hash_meets_target`,
`asert_next_target`, `checked_block_work`, …) are composed by it, not alternate
validators.

- **No alternate validation entry / no duplicated logic:** `validate_header` is
  the sole pipeline; it reuses the frozen primitives with no re-implementation.
- **No caller-controlled consensus decisions:** network identity is set only via
  `ConsensusParams::mainnet` (frozen magic/limit) or `for_network` (which refuses
  the mainnet magic); `now` (R2 clock) and `claimed_hash` are non-consensus
  inputs (deferral gating and an optional integrity check that can only *add* a
  rejection, never change identity or create a second acceptance path).
- **No unused public functions:** the convenience/observability helpers
  (`validate_compact_target`, `is_canonical_compact`, `checked_block_work`,
  `checked_add_work`, `build_from_descriptor`, `pow_preimage`, `Placeholder::*`)
  are the intended integration surface and are all covered by in-module unit
  tests. `add_work` (saturating) is the normative accumulator; `checked_add_work`
  is a documented non-consensus observability variant.

---

## 5. Test coverage matrix

| Rule | Production | Reference | Unit tests (in-module) | Integration tests |
|---|---|---|---|---|
| MTP / R1 / R2 | `types.rs` | published vectors | `types.rs` | `timestamp_consensus.rs`, `timestamp_simulation.rs`, `consensus_spec_vectors.rs` |
| Compact target | `compact_target.rs` | `compact_target_reference.rs` | 20+ (decode/encode/bounds/precedence/never-panics/round-trip sweep) | `consensus_spec_vectors.rs`, `consensus_spec_v1_1.rs`, `consensus_lockdown.rs` |
| PoW comparison | `pow_compare.rs` | `pow_comparison_reference.rs` | 12 (byte-order, inclusive, boundaries, 50k random) | `pow_consistency.rs` |
| Chain work | `chain_work.rs` | `chain_work_reference.rs` | 19 (edge targets, monotonicity, saturation, exhaustive small-width) | — |
| ASERT | `asert.rs` | `asert_reference.rs` | 14 (§5 vectors, halving, shift matrix ±232/±233, exhaustive poly, 10k random) | `difficulty_simulation.rs` |
| Genesis framework | `genesis.rs`, `header.rs` | `genesis_framework_reference.rs` | 14 (constants, placeholders, determinism, digest interpretation) | — |
| Validation pipeline | `block_validation.rs` | `header_validation_reference.rs` | 24 (all 14 required cases + height/empty-ancestors/ordering + Phase 92A: cross-network, MTP window/ordering/candidate-exclusion, genesis boundary, precedence boundaries) | — |
| Frozen constants | all | — | — | `consensus_freeze.rs` (8) |

Edge cases explicitly covered: `target = 0` / `2^256-1`; mantissa band edges and
overflow; shift bound ±232 vs ±233 terminal; even-sized and oversized MTP windows
with permutation; future-timestamp deferral short-circuit; first-failure ordering
at every §17 boundary; saturation vs wrap in cumulative work; digest big-endian
limb placement.

---

## 6. Freeze status

### Implemented
Timestamps (86B), compact target (87), PoW comparison (88), chain work (89),
ASERT (90), genesis framework (91B) with the frozen genesis definition (91A), and
the canonical §17 validation pipeline (92).

### Verified
Deterministic, integer-only, panic-free on any externally-supplied consensus
value, platform-independent (AES-NI proven bit-identical to the portable path),
no floating point on any consensus path, no host-endian behaviour, each rule
cross-checked by an independent reference, debug == release.

### Frozen
Every constant in §3 and every rule in §1. The genesis header schema (92 bytes),
the header-only PoW preimage (`seed = BLAKE3(magic_le ‖ header)`), and the
mantissa-band canonical encoding.

### Still intentionally unresolved (consensus)
Exactly three, and nothing else:

1. **`GENESIS_TIMESTAMP`** — chosen at launch (`Placeholder::Unset`).
2. **`GENESIS_NONCE`** — found by the launch search (`Placeholder::Unset`).
3. **`GENESIS_HASH`** — the canonical genesis digest, which is defined only once
   the timestamp and nonce are set; **not** computed or claimed anywhere.

### Launch-time placeholders
`GenesisDescriptor::mainnet()` carries the timestamp and nonce as explicit
`Placeholder::Unset`; `Anchor::from_genesis` and `build_from_descriptor` return a
typed error until both are set — no path silently defaults them to zero.

### Future non-consensus work (out of freeze scope)
Wiring `block_validation` into the live node; retiring the legacy SHA-256
difficulty/timestamp/serialization in `chain.rs`; storage/P2P integration of the
frozen header format; the genesis search itself. None of these change the frozen
consensus rules.

---

## 7. Verification battery

`cargo fmt --all --check`, `cargo check --all-targets`, `cargo test
--no-fail-fast`, `cargo test --release --no-fail-fast`, `cargo build --release`,
`git diff --check` — all clean. Debug and release test totals are equal. The only
intermittent failure observed across runs is the environmental loopback-mining
timing assertion in `stress.rs` (non-consensus; the consensus suites are fully
deterministic and pass every run in debug, release, and detached-worktree
checkouts).

---

*This report documents the state as of the Phase 93 audit. It changes no
consensus behaviour; it records the freeze and installs `tests/consensus_freeze.rs`
as the drift tripwire.*
