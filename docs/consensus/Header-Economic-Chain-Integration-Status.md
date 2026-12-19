# Header ↔ Economic Chain Integration — Phase 108

An authoritative active-chain **coordinator** in
[`src/econ_chain.rs`](../../src/econ_chain.rs) that wires the frozen header chain to
the completed economic consensus, persistent state, and reorganization driver.
**Coordination only — no new consensus rule.** The canonical header serialization,
PoW/ASERT, chain-work, block-body/tx serialization, `txid`/`wtxid`, Merkle,
authorization, subsidy/issuance, economic storage format, and reorg rules are all
unchanged (the coordinator only *reads* them).

## Architecture & authoritative sources

| Source | Authoritative for | Persisted as |
|---|---|---|
| [`crate::frozen_chain::FrozenChain`] / [`crate::frozen_store`] | validated headers, ancestry, cumulative work, active header tip | `headers.vfcs` |
| [`crate::econ_store::EconStore`] | economic height, UTXO set, undo window, cumulative issuance | `econ-state.dat` |
| coordinator meta | **binding** of the economic tip ↔ its header hash + header tip | `econ-chain.meta` |

Headers are validated through the frozen §17 pipeline
([`block_validation::validate_header`] for side branches;
`FrozenChain::append` for committed-chain extensions). Bodies/economics reuse
[`crate::block_body`]/[`crate::econ_block`]; reorgs reuse the Phase-107
[`crate::reorg`] driver; the single-writer lock reuses
[`crate::frozen_runtime::FrozenDirLock`]. The **block identity is the frozen header
hash** (`header_pow_hash`) — no second identifier.

## Header/body state machine

```
HeaderOnly ──body(Merkle ok)──▶ BodyAvailable ──economics ok──▶ Active
                                     │                      └──▶ EconomicallyValid (side branch)
                                     └──economics fail──▶ InvalidBody (terminal for this body)
```

A missing body is **not** consensus-invalid. A body whose Merkle root ≠
`header.merkle_root` is invalid and cannot attach — **and because the Merkle root
commits the canonical body, only the unique body matching that root is ever
accepted** (a different body is a `MerkleMismatch`). An economically-invalid body
marks the block `InvalidBody`; the header stays valid but can never become active
with that body.

## Active-tip model

Two tips are tracked and reported by `status()`:

- **active header tip** = the committed `FrozenChain` tip; it runs **ahead** of the
  economic tip as header-only blocks arrive on the same chain.
- **active economic tip** = the greatest-work, fully-body-available,
  economically-validated block — always reproducible from persistent state, and
  **never** reported as the header tip.

## Commit & recovery protocol

Two separate store files are committed in a fixed order per block:

1. **header** → `headers.vfcs` (validated header persisted first);
2. **economics** → `econ-state.dat` (atomic Phase-106 commit);
3. **binding** → `econ-chain.meta` (atomic; binds `econ_tip ↔ header hash`).

Each write is atomic (temp + fsync + rename). Consequences:

- A crash may leave a **stored header without applied economics** (header ahead) —
  acceptable and recoverable: re-supply the body and resume (`add_body` →
  advancement).
- A crash may leave economics committed but the binding not yet written — recovered
  by re-binding on startup.
- A crash can **never** leave economics ahead of stored headers; startup rejects
  that as `StorageInconsistency`.

**Startup reconciliation** (`EconomicChain::open`): open+verify the header store
(re-validates every header), open+verify the economic store, then compare — reject
if economics exceeds the header height (`StorageInconsistency`); verify the persisted
economic tip equals the header at its height (`TipLinkageCorrupt` otherwise); re-bind
a lagging meta; and expose a header-ahead state so bodies can be re-supplied. It
never silently resets or rebuilds. `verify_replay()` is an explicit deterministic
verification that replaying the active branch from genesis equals the persisted
state (a **live** check requiring the branch bodies in memory).

## Locking

A single [`FrozenDirLock`] over `base_dir/<network>/` covers the combined node state
(both stores). A second writer is rejected (`LockContention`); the lock releases on
clean shutdown (drop). `read_status(dir, network)` is a **lock-free** read of the
persisted binding + header store — safe during live operation because every write is
atomic.

## Branch activation algorithm

Header fork choice stays **greatest cumulative work** (via [`crate::chain_work`]).
Economic activation is stricter: a branch is *activatable* only if every block from
genesis to its tip has a stored valid header **and** an available body **and**
passes economic validation. On each body arrival:

1. **extend** the economic tip along the committed chain while the next block has a
   valid body (validate → `econ_store.connect` → meta);
2. if a **heavier complete** side branch exists, invoke the Phase-107 reorg driver
   (persist the winning branch's headers first, then reorganize economics, then
   rebind meta).

If the greatest-work header branch is **incomplete** (missing bodies), it is retained
in the in-memory graph as preferred; the active economic branch is unchanged.
**Incomplete branches never alter UTXO state.** When the missing bodies arrive and
the branch becomes complete + heavier, the reorg fires.

## Side-branch / orphan index

An in-memory `HashMap<header_hash, node>` indexes every known valid header: parent,
height, cumulative work, body availability, and an economically-invalid marker, and
supports candidate-branch construction. **Retention limit:** header-only side
branches are **not persisted** — after a restart the graph is rebuilt from the
committed header chain only, and side branches must be re-received. This is the
minimum index for integration; a public networking orphan pool is deferred.

## Invalidity handling (differentiated `ChainIntegrationError`)

`InvalidHeader`, `UnknownParent`, `DuplicateHeader`, `UnknownHeader`, `MissingBody`,
`MerkleMismatch`, `EconomicallyInvalidBody`, `IncompletePreferredBranch`,
`TipLinkageCorrupt`, `MissingBranchBlock`, `StorageInconsistency`, `ReorgFailure`,
`LockContention`, `Storage`/`EconStorage`/`Genesis`, `ReplayMismatch`.

## Tests (22 in `src/econ_chain.rs`, over a real block miner)

Positive: connect one / many complete blocks; header-first-body-later; multiple
header-only then bodies; restart with header ahead + resume; interrupted-commit
(header stored, economics not) + resume; clean-restart stability; heavier complete
branch reorg; heavier **incomplete** branch does not reorg; missing bodies arrive
then reorg; side-branch body validation without changing active state; status
reports distinct header/economic tips (incl. lock-free `read_status`); replay ==
persisted. Negative: Merkle mismatch / wrong body; economically invalid body (header
stays valid); unknown parent; duplicate header; second-writer lock rejected + lock
released on drop; economics ahead of headers → rejected; corrupted tip linkage →
rejected. Property: a deterministic `la × lb` branch matrix asserts the active branch
is the greatest-work complete branch and replay == persisted. Regression: genesis
identity and single-block issuance unchanged (earlier phases' focused suites carry
their own golden vectors).

## Explicitly deferred (networking & beyond)

- **Body persistence** — bodies are held in memory only; a body/undo-body store is a
  later phase. Consequently `verify_replay()` and a full mid-reorg crash-resume need
  bodies re-supplied after a restart (realistic once the body-networking phase
  lands). The persistent invariants (header-before-economics ordering, meta binding,
  atomic per-store commits, economics-never-ahead-of-headers) hold regardless.
- **Public P2P block-body protocol**, mempool, wallet, user-facing RPC, explorer,
  mining-pool integration, public economic testnet, and mainnet parameters — all
  out of scope (mainnet placeholders remain `Unset`).
