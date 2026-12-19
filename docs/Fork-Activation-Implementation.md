# Fork Activation — Implementation

The implemented fixed-height rule-activation framework (Phase 81). The design
rationale and the options that were rejected live in
[Fork-Activation-Design.md](Fork-Activation-Design.md); this document describes
what the code actually does.

> **This phase activated nothing.** The framework is behaviorally inert: every
> rule Veltris enforced before it is enforced identically, and every reserved
> rule remains unadopted. Consensus behavior is unchanged.

---

## Architecture

One module, `src/activation.rs`, exposing three things:

| Item | Purpose |
|---|---|
| `enum Rule` | The identity of a consensus rule |
| `activation_height(network, rule) -> Option<u64>` | **The registry** — a `const fn` mapping a rule to its activation height on a network, or `None` if unscheduled |
| `is_active(network, rule, height) -> bool` | The query used by consensus code |

Plus `active_at(activation, height)`, the pure boundary predicate that
`is_active` is built from — separated so the boundary can be tested directly
without inventing a fake scheduled rule.

### Properties

- **Deterministic.** Activation is a pure function of `(network, rule, height)` —
  all chain-intrinsic. No clock, no config file, no environment variable, no peer
  input. Two honest nodes always agree.
- **Compile-time only.** `activation_height` is a `const fn` over constants.
  There is deliberately no way to change an activation height at runtime.
- **Fail safe.** An unscheduled rule (`None`) is **inactive**. An undecided rule
  can never begin rejecting blocks by accident.
- **No format change.** No block, transaction, storage, or wire field was added.
  Activation is implicit in the height that blocks already carry.

## Data flow

```
Chain::validate_next_block(block)
        │
        │  block.height  ─────────────┐
        │  self.network  ─────────────┤
        ▼                             ▼
   consensus check   ◄──── activation::is_active(network, rule, height)
        │                             │
        │                             └── activation_height(network, rule)
        │                                        │
        ▼                                        ▼
   Ok(()) / Err(..)                    Some(h) → height >= h
                                       None    → false  (fail safe)
```

**The height passed is the height of the block being validated, never the chain
tip.** This is the property that preserves replay equality: a historical block
re-validates under the rules that applied when it was made, so a resync from
genesis reproduces the same accept/reject decisions forever (the guarantee
locked by Phase 77's `storage_replay_reproduces_identical_consensus_state`).

## Activation lookup

```rust
pub const fn active_at(activation: Option<u64>, height: u64) -> bool {
    match activation {
        Some(h) => height >= h,   // inclusive at the scheduled height
        None => false,            // unscheduled → never active
    }
}
```

The boundary is **inclusive**: a rule scheduled at height `H` is inactive at
`H-1` and active at `H`.

## The registry

### Genesis-active rules — scheduled at height 0 on every network

These are rules Veltris has enforced since genesis. Scheduling them at
`GENESIS_ACTIVATION` (0) is exactly what makes routing their checks through the
framework a no-op: `is_active` is `true` for every block.

| Rule | Identifier | Meaning |
|---|---|---|
| `SupplyCap` | `supply-cap` | Cumulative issuance may never exceed the cap |
| `DuplicateTxId` | `duplicate-txid` | No two transactions in a block share an id |
| `NonceSequencing` | `nonce-sequencing` | Each sender's nonce is exactly the next expected |
| `BalanceSufficiency` | `balance-sufficiency` | No sender spends more than its balance |
| `CoinbaseMaturity` | `coinbase-maturity` | A block's own coinbase is unspendable within it |

### Reserved rules — unscheduled on every network, never active

Designed and analyzed, **not adopted**. Each corresponds to an open governance
decision. They are present so future rules can be added without redesign — and
so that *scheduling* one is a small, obvious, reviewable diff.

| Rule | Identifier | Governance item |
|---|---|---|
| `BlockSizeLimit` | `block-size-limit` | G-02 |
| `TransactionCountLimit` | `tx-count-limit` | G-02 |
| `TimestampBounds` | `timestamp-bounds` | G-03 / M-2 |
| `SignatureDomainSeparation` | `sig-domain-separation` | G-04 / L-2 |
| `FuturePoW` | `future-pow` | G-01 |
| `FutureDifficultyRule` | `future-difficulty-rule` | G-07 |

**Identifiers are stable vocabulary.** They appear in release notes and
diagnostics; an identifier is never reused for a different rule.

## Consensus integration

Two checks in `Chain::validate_next_block` were routed through the framework as
the reference pattern:

```rust
// 5. No duplicate tx ids within the block.
if activation::is_active(self.network, activation::Rule::DuplicateTxId, block.height) {
    // ... unchanged check ...
}

// 6. Supply cap.
if activation::is_active(self.network, activation::Rule::SupplyCap, block.height) {
    // ... unchanged check ...
}
```

Because both rules are scheduled at height 0 on every network, the predicate is
`true` for every block and the checks run exactly as before. The check bodies are
byte-for-byte unchanged.

The remaining genesis-active rules (`NonceSequencing`, `BalanceSufficiency`,
`CoinbaseMaturity`) are **registered but not yet wrapped**. They are enforced
by the same single overlay loop in step 7, and splitting that loop into three
independently-gated pieces would restructure the most delicate code in the
validator for no behavioral benefit. They are registered so that when one of them
*does* need to change, the identity already exists. This is a deliberate
stopping point, not an oversight.

## Future upgrade workflow

Adopting a new consensus rule, once governance approves it:

1. **Add the variant** to `Rule` (or use the reserved one) with a stable identifier.
2. **Schedule it** in `activation_height`: a concrete future height for the
   networks adopting it; leave others `None`.
3. **Write the check**, guarded by `is_active(network, rule, block.height)`.
4. **Test both sides of the boundary** — the old behavior below the height, the
   new behavior at and above it — plus a resync-reproduces-the-same-chain test.
5. **Rehearse on testnet** at a real non-zero height before mainnet relies on it.
6. **Announce** in release notes: rule identifier, per-network heights, estimated
   dates, what happens to non-upgraded nodes, and the upgrade deadline.

### Cancelling or delaying

The height lives in the binary, so cancellation is a **release action**: ship a
build with the height changed or removed **before the height is reached**. This
is why heights need generous lead time. Once a height has passed on a live
network, the change is history and can only be undone by another fork.

### Emergencies

Height activation is deliberately slow and is **not** an incident-response tool.
Emergencies remain an out-of-band coordinated release plus operator action. Do
not overload this mechanism with an emergency path — that is where
accidental-split risk concentrates.

## Examples

**Query a rule** (what consensus code does):

```rust
use veltris::activation::{self, Rule};

if activation::is_active(network, Rule::SupplyCap, block.height) {
    // enforce the supply cap
}
```

**Schedule a future rule** (what a governance-approved upgrade looks like):

```rust
Rule::TransactionCountLimit => match network {
    Network::Testnet => Some(150_000),   // rehearsal fork
    Network::Mainnet => Some(0),         // active from genesis
    Network::Devnet | Network::Beta => None,
},
```

**Check the boundary directly** (what tests do):

```rust
assert!(!activation::active_at(Some(150_000), 149_999));
assert!( activation::active_at(Some(150_000), 150_000));
assert!(!activation::active_at(None, u64::MAX));   // fail safe
```

## Test coverage

**16 tests added** — 7 unit (`src/activation.rs`) and 9 integration
(`tests/activation_framework.rs`):

| Property | Test |
|---|---|
| Genesis rules active at every height, every network | `genesis_rules_are_active_everywhere_so_routing_is_a_no_op` |
| **No reserved rule active anywhere, including mainnet** | `no_reserved_rule_is_active_on_any_network` |
| Each deferred rule individually unscheduled | `specific_deferred_rules_remain_unadopted` |
| Routed duplicate-txid check still rejects | `routed_duplicate_txid_rule_still_rejects` |
| Routed supply-cap check still rejects over-issuance | `routed_supply_cap_rule_still_rejects_over_issuance` |
| Valid blocks still accepted | `a_valid_block_is_still_accepted_after_routing` |
| Lookup deterministic over repeated queries | `activation_queries_are_deterministic` |
| Boundary inclusive; unscheduled fails safe | `activation_boundary_and_fail_safe_behavior` |
| Identifiers unique and stable | `rule_identifiers_are_unique` |
| Registry has no gaps (active + reserved == all) | `every_rule_is_listed_in_all` |

**Behavior-change tripwires re-run and green:** Phase 77's consensus-lockdown
suite (14/14) and Phase 78's adversarial-robustness suite (9/9). If the routing
had altered any accept/reject decision, those suites would have failed.
