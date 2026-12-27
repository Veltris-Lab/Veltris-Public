# Consensus Lockdown Report (Phase 77)

Findings from mapping the consensus contract, auditing validation/application
equivalence and determinism, and adding regression tests to pin current behavior.

**Nothing in this phase changed consensus.** Production code was left unchanged;
the only additions are tests and documentation.

Companions: [Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md) (shipping; [Consensus-Surface.md](Consensus-Surface.md) is the retired prototype) ·
[Consensus-Test-Matrix.md](Consensus-Test-Matrix.md) ·
[Consensus-Constants.md](Consensus-Constants.md) ·
[Core-Code-Audit.md](Core-Code-Audit.md)

---

## Executive summary

The consensus contract is **narrower and more deterministic than expected**, and
in good shape. Two structural properties stood out as genuinely strong:

1. **Consensus hashing never touches JSON.** `Block::compute_hash` and
   `Tx::signable_bytes` build a manual pipe-delimited canonical string over an
   explicit field list. Serde field order, unknown fields, locale, and platform
   therefore cannot influence a block hash, a tx id, or a signature.
2. **Validation is a pure function of (state, block).** No map iteration, wall
   clock, randomness, filesystem order, or floating point participates in an
   accept/reject decision.

I found **no Critical and no High defects**, and **no unsafe divergence** between
validation, application, and replay. The one asymmetry that exists (coinbase) is
intentional, safe (stricter), and is now locked by a test.

The most significant finding is **F-1: there is no consensus block-size or
transaction-count limit.** A block is consensus-valid at any size, while storage
caps a record at 32 MiB and P2P caps a message at 64 MiB. That gap is both a DoS
surface and a potential v1/v2 node-class divergence. **Fixing it is a hard fork,
so it is reported and not fixed** — it requires a governance decision.

**14 regression tests** were added, locking 11 previously unlocked or
only-indirectly-covered rules, including the own-block coinbase-spend rule that
Phase 76 identified as an implicit, undocumented consensus rule.

## Scope

- **In scope:** every rule affecting whether honest nodes agree on a block, tx,
  tip, work total, balance, reward, fee, or supply figure.
- **Out of scope:** mempool relay policy, transport limits, RPC/explorer, and
  anything node-local — noted where it interacts with consensus.
- **Method:** read the validation and application paths line by line, inventory
  constants, then write tests that assert *current* behavior. Where a listed
  concept has no rule in Veltris, it is recorded as **N/A** or **Ambiguous**
  rather than invented.

## Consensus surface summary

55 rules catalogued for the RETIRED PROTOTYPE ([Consensus-Surface.md](Consensus-Surface.md); the shipping chain is [Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md)) across block
identity/PoW, chain linkage, genesis, coinbase, emission/supply/fees,
transactions, block limits, serialization/network identity, and state
application/replay.

Notable shape of the contract:

- Difficulty is a **leading-zero-hex-digit count** (a string prefix test), not a
  compact/nBits numeric target — so "compact representation boundary" cases are
  **N/A**.
- Veltris is **account/balance based**, not UTXO — "duplicate inputs" is **N/A**.
- There is **no timestamp rule** and **no block-size rule** (F-1, F-2).
- Coinbase maturity is exactly one block deep, expressed implicitly by excluding
  the coinbase from the validation overlay.

## Test coverage before and after

| | Before Phase 77 | After Phase 77 |
|---|---|---|
| Total tests | **400** | **414** |
| Test suites | 21 | 22 |
| Consensus rules explicitly locked | 33 | **44** |
| Rules only indirectly covered | 8 | 3 |
| Documented gaps / ambiguities | mixed, unrecorded | 1 gap, 2 ambiguities, 4 N/A, 1 deferred — all recorded |

### Tests added (14) — `tests/consensus_lockdown.rs`

| Test | Rule locked |
|---|---|
| `own_block_coinbase_output_is_not_spendable_in_the_same_block` | **C-20** — the Phase 76 finding, now pinned |
| `coinbase_must_be_the_first_transaction_in_the_block` | C-16 |
| `non_genesis_block_without_a_coinbase_is_rejected` | C-15 |
| `coinbase_paying_one_stardust_over_subsidy_plus_fees_is_rejected` | C-18 (accept + reject boundary) |
| `coinbase_with_a_fee_or_wrong_nonce_is_rejected` | C-19 |
| `block_reward_halving_boundaries_are_pinned` | C-22 (era boundaries + genesis + tail) |
| `total_emission_terminates_just_below_the_supply_cap` | C-23 *(later replaced by `total_emission_equals_the_supply_cap_exactly` in the 40M exact-emission change)* |
| `spending_exactly_the_entire_balance_is_accepted` | C-35 boundary |
| `funds_received_earlier_in_the_same_block_are_spendable` | C-38 |
| `same_block_dependent_transactions_in_reverse_order_are_rejected` | C-38 (ordering significance) |
| `a_nonce_gap_is_rejected` | C-34 |
| `repeated_validation_of_the_same_block_is_deterministic` | C-51 |
| `storage_replay_reproduces_identical_consensus_state` | C-52 |
| `malformed_consensus_payloads_fail_safely` | C-44 |

All are pure library tests: no sockets, no fixed ports, no network, no wall-clock
dependence. The suite runs in **~0.9 s**.

## Validation vs application equivalence

Audited: `validate_next_block` vs `IndexState::apply_block`, live acceptance vs
startup replay, and mempool admission vs block admission.

| # | Difference | Classification | Detail |
|---|---|---|---|
| 1 | Coinbase excluded from the validation overlay, credited by apply | **Intentional — safe (stricter)** | Validate rejects a same-block coinbase spend; apply would have allowed it. Validate always runs first, so apply never sees such a block. Now locked by C-20 and documented in `src/chain.rs`. |
| 2 | Supply: validate uses `checked_add` (rejects overflow), apply uses `saturating_add` | **Safe (stricter)** | Validate rejects before apply can saturate. Unreachable divergence. |
| 3 | Apply uses `.expect()` on `total_cost` / `checked_sub` | **Undocumented → now documented** | Invariant-dependent panics that hold only by call-order convention (Phase 76 A-2). Panic is preferable to silent corruption; no change made. |
| 4 | Live acceptance vs startup replay | **Equivalent — verified** | Load re-validates the full chain and rebuilds indexes. Test C-52 asserts identical tip, cumulative work, total supply, and every balance and nonce. |
| 5 | Mempool admission vs block admission | **Intentional — mempool stricter (policy)** | Mempool enforces min relay fee and count/per-address caps; a zero-fee tx rejected by relay policy is still consensus-valid inside a block. Not a defect. |
| 6 | Duplicate detection | **Consistent** | Block-level duplicate tx ids rejected via a `HashSet`; mempool dedups separately. No conflict. |
| 7 | Fee/reward accounting | **Consistent** | Validate pins coinbase = subsidy + fees; apply credits the validated amount. |

**No unsafe divergence found.** One intentional asymmetry, two safe-stricter
differences, one previously undocumented invariant now documented.

## Determinism findings

| Risk probed | Result |
|---|---|
| `HashMap`/`HashSet` iteration feeding a consensus value | **None.** Maps are lookup tables; the `HashSet` is used for membership, not ordered iteration. Consensus sums iterate ordered `Vec`s. |
| Serialization order affecting hashes | **Not possible.** `compute_hash`/`signable_bytes` use a manual canonical `format!` string over an explicit field list — JSON ordering is irrelevant to consensus. |
| Unstable sorting | None in the consensus path. Storage index rebuild sorts explicitly by offset. |
| Local time in validation | **None.** `now_unix_seconds()` only stamps newly mined blocks. Validation never reads the clock. |
| Randomness | None in validation (RNG only in wallet key generation). |
| Filesystem ordering | Not used; block order comes from the chain vector. |
| Locale-sensitive parsing | None; `parse_vltr` is manual ASCII parsing. |
| Floating point | **None anywhere in consensus.** Work is `u128`; difficulty is an integer digit count. |
| Architecture-dependent integers | Widths are explicit (`u32`/`u64`/`u128`). `difficulty as usize` is safe for difficulty ≤ 12 on any pointer width. |
| Unchecked overflow | `checked_*`/`saturating_*` at decision points. Two unchecked balance additions remain, provably bounded by the supply cap (pre-existing **I-1**). |
| Concurrency affecting acceptance | Validation takes `&self`; acceptance is serialized under the chain mutex. |

**Residual determinism risk:** block timestamps are miner-controlled and feed the
difficulty retarget with no bounds (**F-2**). This does not make validation
nondeterministic — every node computes the same retarget from the same
timestamps — but it lets a miner influence difficulty.

New test **C-51** locks repeated-validation determinism.

## Consensus constants findings

Full inventory: [Consensus-Constants.md](Consensus-Constants.md).

- All 15 global consensus constants and 11 per-network constants are catalogued
  with source, purpose, pinning test, and hard-fork status.
- **No conflicting definitions found.**
- Difficulty/spacing constants exist in **two places** (generic in `types.rs`,
  per-network in `network.rs`). They do not conflict — the per-network accessors
  are the authority — but a maintainer editing the `types.rs` values may wrongly
  believe they changed all networks (**F-5**). Not consolidated (out of scope).
- The `era >= 64` guard in `block_reward_stardust` is **unreachable**: the reward
  already truncates to 0 at era 34. Harmless defensive code.

## Findings

### F-1 — No consensus block-size or transaction-count limit (Medium)

**Description.** Neither `Block::validate_with_pow` nor `Chain::validate_next_block`
caps block byte size or transaction count. `DEFAULT_MAX_BLOCK_TXS` (1,000) in
`miner.rs` is a **template-building** limit for blocks this node mines — it is not
a validation rule, so a block containing far more transactions is consensus-valid.

**Impact.** Two distinct problems:
1. **Resource exposure.** An adversarial miner can craft an arbitrarily large
   valid block; every node must deserialize, validate, and relay it.
2. **Node-class divergence.** Storage v2 caps a record at `MAX_RECORD_BYTES`
   (32 MiB); P2P allows messages up to `MAX_MESSAGE_BYTES` (64 MiB). A block in
   the ~32–64 MiB window is consensus-valid and relayable, storable by a
   Storage **v1** node (`chain.json`, no record cap) but **not persistable by a
   Storage v2 node**.

**Failure scenario.** A miner includes ~40 MiB of transactions in an otherwise
valid block. v1 nodes accept and persist it. v2 nodes accept it as valid but fail
to write the record, triggering the persistence-failure path. The network
effectively partitions along storage format rather than along consensus rules.

**Evidence.** `types.rs::validate_with_pow` and `chain.rs::validate_next_block`
contain no size/count check; `miner.rs:17` (`DEFAULT_MAX_BLOCK_TXS`, template
only); `storage_v2.rs:38` (`MAX_RECORD_BYTES = 32 MiB`); `p2p.rs:357`
(`MAX_MESSAGE_BYTES = 64 MiB`).

**Recommended action.** **Do not fix in this phase.** Introducing a block-size or
tx-count consensus limit invalidates blocks that are valid today — a hard fork
requiring a governance decision on the exact limit. A **non-consensus** interim
mitigation is to align the storage and transport caps (e.g. raise
`MAX_RECORD_BYTES` to ≥ `MAX_MESSAGE_BYTES`) so v1 and v2 nodes at least behave
identically; note this removes the divergence but **not** the DoS surface.

**Changes consensus?** Adding a limit: **Yes (hard fork).** Aligning
storage/transport caps: **No.**
**Blocks public testnet / mainnet?** Should be resolved **before public testnet**
(where adversarial miners are unconstrained) and **must** be before mainnet.

### F-2 — No block-timestamp validation (Medium, pre-existing M-2)

**Description.** No bound of any kind is placed on `Block::timestamp`. Timestamps
feed the difficulty retarget through
`tip.timestamp.saturating_sub(window_start.timestamp)`.

**Impact.** A miner can set arbitrary timestamps to influence the retarget
direction. Bounded in practice: the retarget moves ±1 per window and is clamped to
`[MIN_DIFFICULTY, MAX_DIFFICULTY]`. Coins, PoW, and signatures cannot be forged.

**Failure scenario.** Sustained timestamp manipulation across retarget windows
drives difficulty toward the clamp, altering effective block spacing.

**Evidence.** No timestamp check in `validate_with_pow` or `validate_next_block`;
`chain.rs::next_difficulty` consumes the raw values.

**Recommended action.** Report only. Any timestamp rule (median-time-past, future
drift limit) must be specified through governance. **This is why C-12 is recorded
as Ambiguous rather than tested** — writing a boundary test would require me to
invent the rule.

**Changes consensus?** **Yes (hard fork).**
**Blocks public testnet / mainnet?** Yes for mainnet; recommended before public
testnet. Accepted for the isolated private beta.

### F-3 — Unknown/extra fields are ignored on deserialize (Low, accepted)

**Description.** `Block`/`Tx` do not use `#[serde(deny_unknown_fields)]`, so extra
JSON fields are silently dropped.

**Impact.** **Materially none for consensus**, because hashing does not use JSON:
`compute_hash` and `signable_bytes` build a canonical string over an explicit
field list, so an extra field cannot alter a block hash, tx id, or signature. The
field is simply discarded.

**Recommended action.** Accept and document. Tightening to `deny_unknown_fields`
would reject messages currently accepted — a protocol-compatibility change.

**Changes consensus?** Tightening: yes (protocol). Leaving as-is: no.
**Blocks launch?** No.

### F-4 — `MAX_SUPPLY` is a ceiling, not the emitted total (Low, accepted)

**Description.** Integer truncation in halving (`INITIAL >> era`) means the
schedule emits **4,199,999,997,690,000 Stardust** — **2,310,000 Stardust
(~0.0231 VLTR) below** the 42,000,000 VLTR cap.

**Impact.** None; the cap is a ceiling and is never exceeded. This mirrors
Bitcoin's sub-21M terminal supply. Documented so it is not mistaken for a bug and
"corrected" into a consensus change.

**Evidence.** Discovered empirically: an initial test asserting exact equality
failed with `left: 4199999997690000, right: 4200000000000000`. The test now pins
the true value.

**Recommended action.** None. Locked by
`total_emission_terminates_just_below_the_supply_cap`.
**Changes consensus?** No (documentation). "Fixing" the shortfall would.
**Blocks launch?** No.

> *Superseded (later change):* the 40M exact-emission consensus change deliberately
> made emission equal the cap. `MAX_SUPPLY_VLTR` is now 40,000,000 and the subsidy
> ends after height 940,000 (`FINAL_SUBSIDY_HEIGHT`), so the schedule emits exactly
> 4,000,000,000,000,000 Stardust with no residue. The test above was replaced by
> `total_emission_equals_the_supply_cap_exactly`.

### F-5 — Difficulty/spacing constants duplicated across modules (Low)

**Description.** `GENESIS_DIFFICULTY`, `TARGET_BLOCK_TIME_SECS`, and
`DIFFICULTY_WINDOW` exist in `types.rs` (used by testnet/mainnet) while
`DEVNET_*`/`BETA_*` equivalents live in `network.rs`. They do not conflict — the
per-network accessors are authoritative — but the split invites a maintainer to
change one and believe all networks moved.

**Recommended action.** Do **not** consolidate in this phase (explicitly out of
scope). Consider a single per-network table later, behind governance review.
**Changes consensus?** No (if values are preserved). **Blocks launch?** No.

## Ambiguous rules — require a decision before they can be tested

Per the phase rules I stopped rather than choosing silently:

| ID | Ambiguity | Why it cannot be tested today |
|---|---|---|
| **C-12** | Timestamp validity bounds | No rule exists (F-2). A boundary test would require inventing the acceptable drift/ordering rule. |
| **C-39** | Block-size / tx-count limit | No rule exists (F-1). "At limit accepted / over limit rejected" requires deciding the limit. |

Both need a governance decision, then implementation plus tests.

> **Later note on C-12 (2026-10-02):** the timestamp rule has since been decided
> (G-03), implemented in the frozen header pipeline of the shipped economic stack,
> and boundary-tested. See [Consensus-Test-Matrix](Consensus-Test-Matrix.md) C-12
> and [Mainnet-Criteria](Mainnet-Criteria.md) M-02. This Phase 77 record is
> otherwise left as written.

## Deferred consensus issues

| Item | Why deferred |
|---|---|
| **L-2** — signatures lack a chain-id domain separator | Adding one invalidates every existing signature: hard fork. Mitigated by distinct genesis/magic and `tests/cross_network.rs`. |
| **F-1**, **F-2** | Hard forks; governance decisions required. |
| Coinbase maturity beyond one block | No rule exists; adding one is a hard fork. |

## Risk matrix

| ID | Finding | Severity | Consensus fix? | Blocks public testnet | Blocks mainnet | Status |
|---|---|---|---|---|---|---|
| F-1 | No block-size / tx-count limit | **Medium** | Yes (hard fork) | **Recommended** | **Yes** | Reported — awaiting decision |
| F-2 | No timestamp bounds (M-2) | **Medium** | Yes (hard fork) | Recommended | **Yes** | Reported — awaiting decision |
| L-2 | No signature domain separator | Low | Yes (hard fork) | No | Recommended | Deferred |
| F-3 | Unknown fields ignored | Low | No (leave as-is) | No | No | Accepted |
| F-4 | Emission below cap | Low | No | No | No | Accepted + locked |
| F-5 | Duplicated constants | Low | No | No | No | Accepted (not consolidated) |
| A-2 | Invariant `.expect()` in apply | Low | No | No | No | Accepted (Phase 76) |
| I-1 | Unchecked balance additions | Informational | No | No | No | Accepted (bounded by cap) |

**No Critical or High findings.** No stop condition was triggered: no
nondeterministic acceptance, no validation/application state divergence, no
replay divergence, and no incorrect reward or supply behavior was found.

## Final recommendation

The consensus contract is now **documented, inventoried, and locked by tests**.
For the isolated private beta the implementation is sound and the residual risks
are understood and bounded.

Before opening a **public testnet**, two governance decisions should be taken:

1. **F-1 — block-size / transaction-count limit.** Decide the limit (or decide
   explicitly to accept unbounded blocks), then implement and test C-39. At
   minimum, align the storage and transport caps so v1 and v2 nodes cannot
   diverge.
2. **F-2 — timestamp bounds.** Specify the rule, then implement and test C-12.

Both are hard forks and are cheapest to make **before** a public chain exists.
Neither was changed in this phase.

Ongoing: treat `tests/consensus_lockdown.rs` as a tripwire. If one of those tests
fails after a change, the change altered consensus — that is a hard fork and a
governance matter, not a test to update.
