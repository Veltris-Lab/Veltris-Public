# Fork-Activation Design

A minimal, deterministic mechanism for activating new consensus rules. **Design
only — nothing implemented.**

**Why this matters most.** Phase 79 found that Veltris has *no* activation
mechanism, and that this is the root cause of its longest-lived deferrals: the
block-size rule (open since P52), timestamp bounds (open since P51), and the
mainnet PoW question (open since P42) all persisted because there was no way to
*ship* a consensus change. **This mechanism unblocks the others.**

---

## Options compared

| | Fixed height | Version-gated height | Miner signalling | Node-version | Timestamp | None (today) |
|---|---|---|---|---|---|---|
| **Determinism** | **Total** — every node computes the same activation from chain data | Total | Depends on signalling window | **Poor** — activation differs per node | Good, but depends on miner-set timestamps | N/A |
| **Complexity** | **Very low** | Low | **High** (signal field, thresholds, lock-in, timeout) | Low | Low | None |
| **Governance fit** | Decision is explicit and public | Explicit | Measures real miner adoption | None — no coordination point | Explicit | None |
| **Accidental split risk** | Low — but old nodes fork off at the height (expected) | Low | Low if the threshold is met; **high if it stalls** | **Very high** — nodes disagree at arbitrary moments | Medium — timestamps are miner-controlled (see G-03) | **High** — every change is an unrehearsed flag-day |
| **Replay behavior** | Clean, height-delimited | Clean | Clean after lock-in | Undefined | Clean-ish | Undefined |
| **Rollback** | Change the height in a release **before** it passes | Same | Abort if the threshold isn't met | Impossible to coordinate | Same as fixed | N/A |
| **Miner coordination** | Upgrade before height H | Same | Miners drive it | None | Same | Manual |
| **User coordination** | Upgrade before height H | Same | Watch signalling | None | Same | Manual |
| **Testability** | **Trivial** — mine to H-1, assert old rule; mine to H, assert new | Trivial | Needs a simulated miner majority | Hard | Needs timestamp control | — |
| **Fit for a small new network** | **Excellent** | Good | **Overkill** — needs a real miner ecosystem to be meaningful | Unsafe | Workable but couples to an unresolved rule | Unacceptable |

**Timestamp activation is specifically disqualified** for Veltris: block timestamps
are entirely unvalidated (G-03), so activation would be driven by a value miners
can set arbitrarily. Coupling activation to an unresolved rule is the wrong order.

**Miner signalling is disqualified for now**: it measures adoption across an
independent miner population that Veltris does not yet have. With a handful of
operators, it adds substantial complexity to measure a consensus we can simply
agree on out-of-band.

## Recommendation: **fixed activation height, per network**

The simplest design that is fully deterministic and testable.

**Confidence: High.** This is well-trodden, matches the project's scale, and is the
option most consistent with the codebase's existing "keep consensus small" principle
(ADR cross-cutting note).

---

## Design

### 1. How rules are identified

Each consensus rule change gets a **stable identifier** — a short, never-reused
name (e.g. `tx-count-limit`, `timestamp-mtp`, `sig-domain-v1`). Identifiers appear
in code, release notes, and the activation table, so a rule can be discussed
unambiguously across documents and versions.

### 2. How activation heights are encoded

A per-network table of `(rule id → activation height)`, alongside the existing
per-network constants in `src/network.rs`:

```text
Network::Mainnet => &[
    (Rule::TxCountLimit,  0),        // active from genesis
    (Rule::TimestampMtp,  0),        // active from genesis
],
Network::Testnet => &[
    (Rule::TxCountLimit,  150_000),  // rehearsal fork
    (Rule::TimestampMtp,  160_000),
],
```

`0` means **active from genesis** — the natural encoding for rules adopted before a
network exists. This matters: for mainnet, every rule decided now activates at
height 0 and the mechanism costs nothing at runtime.

### 3. How a node knows which rule set applies

A single pure function:

```text
fn rule_active(network, rule, height) -> bool
```

Validation consults it where behavior differs. Because activation is a function of
**(network, rule, height)** — all chain-intrinsic — every node computes the same
answer for the same block. **No clock, no config, no peer input.**

Crucially, this is evaluated at **the height of the block being validated**, not
the chain tip, so historical blocks re-validate under the rules that applied when
they were made. This preserves the Phase 77 replay-equality guarantee: a full
resync must reproduce the same accept/reject decisions forever.

### 4. How old nodes behave

At the activation height, an old node applies the old rules and will **fork off**
from upgraded nodes — the expected, intended outcome. Mitigations:

- Publish the height with enough lead time.
- Have the node **log a prominent warning** when it is running a build whose latest
  known activation height is already behind the chain tip ("this build may be
  outside consensus — upgrade").
- Surface the build's rule table in `/health` so operators can diff it.

### 5. How testnet rehearsals work

Set the testnet activation height a few thousand blocks ahead, ship the release,
and let testnet actually cross it. A rehearsal is only complete when: the fork
activated at the expected height, upgraded nodes stayed converged, a
deliberately-old node forked off as predicted, and a resync from genesis reproduced
the same chain. **No rule should activate on mainnet that has not crossed a
rehearsal height on testnet.**

### 6. How activation is cancelled or delayed

Because the height lives in the binary, cancellation is a **release action**: ship
a build with the height changed or removed **before the height is reached**. This
is why heights need generous lead time. Once a height has passed on a live network
the change is history and can only be undone by another fork.

### 7. How emergency fixes work

Height activation is deliberately slow, so it is **not** an incident-response tool.
Emergencies are handled the way they are today — an out-of-band coordinated release
plus operator action — and should be documented separately in the incident
runbook. Do not overload this mechanism with an emergency path; that is where
accidental-split risk concentrates.

### 8. How chain data records the activation

**It does not, and should not.** No new block or transaction field is introduced —
adding one would be exactly the block-format change this phase forbids. Activation
is *implicit* in the height, and the chain records the consequences (blocks that
obey the new rule). For observability, expose the active rule set at the current
height via `/health` and `/metrics` — that is node-local reporting, not consensus
data.

### 9. How release notes communicate it

Every release that introduces or moves an activation height must state: rule id and
plain-language description, per-network activation heights, the estimated date for
each, what happens to non-upgraded nodes, and the upgrade deadline. This slots into
the existing release-notes template.

---

## Properties

- **No block or transaction format change.** Purely a validation-time predicate.
- **No storage format change.** Historical blocks re-validate correctly because the
  predicate is a function of their own height.
- **Replay-safe** — preserves Phase 77's replay-equality guarantee.
- **Testable without a network** — `rule_active` is pure and unit-testable; the
  fork can be exercised in-process by mining across a low activation height.
- **Consistent with existing design** — a per-network table beside the other
  `const fn` parameters in `network.rs`.

## Implementation sketch (not implemented)

| File | Change |
|---|---|
| `src/network.rs` (or a new `src/rules.rs`) | `enum Rule`, per-network activation table, `pub fn rule_active(network, rule, height) -> bool` |
| `src/chain.rs` / `src/types.rs` | Call `rule_active` only where a rule's behavior actually differs |
| `src/rpc.rs` | Report the active rule set at the tip in `/health` (non-consensus) |
| `tests/` | Pure-function tests; a "mine across the activation height" test asserting old rule below H and new rule at/after H; a resync-reproduces-the-same-chain test |

**Estimated effort:** small for the mechanism itself (it is a table plus a pure
function). The cost is in the *rules* it gates, not the gate.

## Recommended first use

Introduce the mechanism **with all currently-decided rules set to height 0 on
mainnet**, and use **testnet as the rehearsal ground** with a real non-zero height.
This proves the machinery works before it is needed for something contentious.

## Decision status

**NOT DECIDED — design proposed, not implemented.** Adding the mechanism is itself
a consensus-relevant change and requires explicit approval. See
[Pre-Genesis-Implementation-Plans.md](Pre-Genesis-Implementation-Plans.md).
