# Deterministic Transaction Mempool — Phase 112

A deterministic, in-memory transaction mempool for the frozen economic layer in
[`src/econ_mempool.rs`](../../src/econ_mempool.rs). **The mempool is not consensus.** It
holds transactions that are *currently* valid under the active economic chain so a future
miner and relay layer can use them; consensus ([`econ_block`](../../src/econ_block.rs),
[`utxo`](../../src/utxo.rs), [`authorization`](../../src/authorization.rs)) remains the
sole authority. This phase changes **no** consensus rule and touches no consensus,
serialization, storage, reorg, or networking source. It is a **new** module named
`econ_mempool` to avoid colliding with the pre-existing legacy account/nonce
[`mempool`](../../src/mempool.rs), which serves the incompatible legacy stack.

## Architecture

The mempool holds a clone of the active-chain confirmed UTXO set (its spendable view)
plus its own outpoint indices: `entries` (admitted transactions by `txid`), `spent`
(outpoint → spending `txid`, for double-spend detection), and `outputs` (outpoint → coin
created by a mempool transaction, for unconfirmed-parent chaining). Everything lives in
`BTreeMap`s keyed by `txid`, so all iteration and ordering is deterministic and
independent of insertion order.

## Admission pipeline

For each candidate (`admit`):

1. **Canonical** serialization round-trip; reject non-canonical.
2. Reject a **coinbase** (the mempool holds none) and a **duplicate** `txid`.
3. **Size** ≤ `max_tx_bytes`.
4. **Resolve inputs** against `spent` (→ `DoubleSpend`), `outputs` (unconfirmed parent),
   and the confirmed set. Any unresolved input → buffer as an **orphan** (or
   `MissingInputs` if orphaning is disabled/full).
5. **Consensus validation by reuse**: wrap the candidate with a synthetic coinbase and
   run [`utxo::apply_block_authorized`] against a minimal UTXO view of exactly this
   transaction's inputs — this reuses the frozen validator for authorization (E5.4/E5.5),
   UTXO transitions, amounts, no double-spend, and locktime, with **no re-implementation
   or mutation** of consensus. An `Authorization` failure → `InvalidAuthorization`; a
   state failure → `EconomicallyInvalid`.
6. **Coinbase maturity** (E5.3): a spent coinbase coin must satisfy
   `height ≥ height_created + COINBASE_MATURITY` at the height the transaction would be
   mined (`confirmed_height + 1`).
7. **Policy**: minimum relay fee (`fee ≥ min_relay_fee_rate × size`), ancestor and
   descendant limits.
8. Insert, then **evict** to bounds.

The fee is exactly the frozen validator's reported `total_fees` for the wrapped body —
the mempool never computes fees independently.

## Ordering algorithm

Fee rate is compared without floating point via the cross-multiplication
`fee_a·size_b ⇔ fee_b·size_a`; ties break by `txid`. Relay inventory and the block
template are fully determined by the entry set — the same transactions over the same
active chain always yield the same result.

## Ancestor tracking

Each entry stores its direct in-mempool `parents` and `children`. `ancestors`/
`descendants` compute the transitive closures deterministically. Cycles are structurally
impossible (a child can only spend an already-admitted parent's output, whose `txid`
precedes the child), and a defensive `Cycle` check plus a `has_cycle` (Kahn's algorithm)
invariant guard confirm acyclicity. Ancestor/descendant limits are enforced at admission.

## Orphan handling

A transaction with unresolved inputs is buffered separately (bounded by `max_orphans`,
`max_orphan_bytes`, and `orphan_expiry_ticks` on a per-admission logical clock; the oldest
orphan is evicted to make room). When a parent arrives, `process_orphans` retries every
now-resolvable orphan to a fixed point, promoting the ones that admit (reported in the
admission result). Expired orphans are pruned.

## Eviction

When over `max_bytes` or `max_txs`, the lowest-fee-rate **leaf** (no in-mempool children)
is evicted first (tie-break by the larger `txid`), so no child is ever orphaned by an
eviction. Confirmed transactions are never in the mempool, so they are never evicted; the
block template is a pure, stateless read, so it never conflicts with eviction.

## Block template

`block_template` is a deterministic dependency-respecting greedy selection: repeatedly
pick, among transactions whose parents are all already selected and which still fit, the
highest fee rate (tie: smallest `txid`), bounded by `max_block_weight` and `max_block_txs`.
Parents always precede children; no coinbase is included and no mining is performed. The
resulting list is deterministic.

## Chain-event integration

The mempool reacts to the active chain through `on_block_connected`,
`on_block_disconnected`, and `on_reorg` (all thin wrappers over `update_chain`). Each
re-points the mempool at the new confirmed UTXO set + height, removes newly-confirmed
transactions, reconsiders disconnected ones, then **revalidates every retained and
reconsidered transaction** by rebuilding deterministically (sorted candidates; the orphan
mechanism reconnects any child that precedes its parent). Transactions no longer valid are
dropped. This is convergent: two event sequences reaching the same active-chain state
produce the same mempool. `EconomicChain` exposes the confirmed set to wire these events
(the caller supplies the confirmed UTXO set, height, confirmed `txid`s, and disconnected
transactions).

## Error model (`MempoolError`, all distinct)

`Duplicate` · `DoubleSpend { conflict }` · `MissingInputs` · `InsufficientFee` ·
`Oversized` · `TooManyAncestors` · `TooManyDescendants` · `InvalidAuthorization` ·
`EconomicallyInvalid` · `ResourceLimit` · `Cycle` · `NonCanonical` · `IsCoinbase`.

## Tests (24)

Positive: simple admission; dependency chain (parents/children); orphan resolution;
deterministic ordering regardless of insertion order; block-template fee-rate +
dependency ordering; connect-block removal keeping a dependent; disconnect restoration;
reorg convergence; eviction of the lowest-fee transaction; ancestor and descendant
tracking. Negative: duplicate; double-spend; missing inputs (orphaning disabled);
oversized; low fee; bad authorization (corrupt signature and wrong-owner key); duplicate
orphan (harmless); orphan-pool bound; too-many-ancestors; too-many-descendants. Property:
identical input → identical template; reorg convergence over two paths; ancestor graph
acyclic. Regression: admission does not mutate the confirmed set and a mempool-valid
transaction validates inside a real economic block via the frozen validator.

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings) ·
`cargo test` / `cargo test --release` green · `cargo build --release` clean ·
`git diff --check` clean.

## Limitations

- **In-memory only** — nothing is persisted; a restart begins with an empty mempool (by
  design).
- The block template is a straightforward greedy selection, not a CPFP-optimal ancestor
  package selection (mining optimization is out of scope).
- "Weight" is the serialized byte size (no witness-discount model in this simplified
  layer).
- Chain-event refresh rebuilds the whole mempool each event (`O(n · validation)`); a
  fine-grained incremental update is deferred.

## Future relay work (deferred)

No transactions are relayed here. Only the relay *interfaces* are exposed
(`pending_relay` → sorted inventory, `contains`, `get`). Phase 113 will implement actual
transaction relay over the body-networking transport. Wallet, user-facing RPC, explorer,
mining-pool integration, public economic testnet, and mainnet launch remain out of scope;
mainnet placeholders stay `Unset`.
