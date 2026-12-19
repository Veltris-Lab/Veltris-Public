# Timestamp Inventory

Every place a timestamp is stored, hashed, propagated, consumed or displayed in
Veltris. Produced by Phase 84A Task 1, traced from source.

Classification:

- **Consensus critical** — affects whether a block or transaction is accepted,
  or which chain wins.
- **Informational** — display, logging, metrics. Cannot affect acceptance.
- **Future dependency** — will become consensus critical under a proposed rule.

## There are two distinct timestamps

A point that must not be blurred: Veltris has **two independent timestamp
fields** with different exposure.

| | `Block::timestamp` | `Tx::timestamp` |
|---|---|---|
| Type | `u64` Unix seconds | `u64` Unix seconds |
| Committed to a hash? | Yes — block PoW preimage | Yes — `signable_bytes` ⇒ txid **and** signature |
| Validated? | **No** | **No** |
| Drives difficulty? | **Yes** | No |
| Changing the rules costs | A hard fork | A hard fork **that invalidates existing signatures** |

Phase 84 finding T-1 concerns the **block** timestamp. The transaction
timestamp is a separate, quieter exposure recorded below as **TS-3**.

## Block timestamp — consensus critical

| # | File | Site | Role |
|---|---|---|---|
| 1 | `types.rs` | `Block::timestamp` field | The value itself; `u64` seconds |
| 2 | `types.rs` | `Block::compute_hash` | In the SHA-256 preimage `height\|prev_hash\|timestamp\|nonce\|difficulty\|merkle_root` |
| 3 | `types.rs` | `Block::veltrishash_input` | Fed into the VeltrisHash input struct — committed under both algorithms |
| 4 | `types.rs` | `Block::header` | Copied into the SPV header, so it is covered by header/Merkle proofs |
| 5 | `types.rs` | `Block::mine_with_timestamp_pow` | The mining entry point that fixes the value before grinding |
| 6 | `chain.rs` | `Chain::next_difficulty` | **`span = tip.timestamp.saturating_sub(window_start.timestamp)`** — the retarget input |
| 7 | `network.rs` | `Network::genesis_timestamp` | Per-network genesis time; distinct per network so genesis hashes differ |

**There is no entry for validation, because none exists.** `BlockError` has no
timestamp variant; `Block::validate_with_pow` and `Chain::validate_next_block`
never read the field. That absence is finding T-1.

Because of #2 and #3 the field is already committed under proof of work — so a
timestamp rule needs **no serialization change and no change to any block
hash**. It is purely an additional acceptance predicate.

## Block timestamp — informational

| File | Site | Role |
|---|---|---|
| `rpc.rs` | `/tip`, `/status`, block JSON, `/difficulty` series | Reported to clients |
| `rpc.rs` | hashrate estimator (`tip_time`, window span) | Derived statistic only |
| `explorer.rs` | block pages, chain summary, average interval | Rendered via `format_utc` |
| `miner.rs`, `miner_cli.rs`, `pool.rs`, `gpu_miner.rs` | template + job construction | Miners choose the value with `now_unix_seconds()` |
| `logging.rs` | `format_utc` for log lines | Its own wall-clock read, unrelated to blocks |

`gpu_miner.rs` carries the timestamp into the CUDA `HashJob` and back out into
the submitted block, so it is fixed for the whole grind rather than per nonce.

## Block timestamp — future dependency

| Consumer | Becomes consensus critical when |
|---|---|
| `activation.rs` `Rule::TimestampBounds` | **Already registered** as a rule; currently unscheduled on every network |
| `chain.rs` `next_difficulty` | Any retarget redesign (G-07) increases its sensitivity to this field |
| `p2p.rs` misbehavior scoring | A timestamp rejection would map to `Misbehavior::InvalidBlock` — see TS-1 |
| `chain.rs` load path (v1 and v2) | Re-validates every stored block, so any rule must be replay-stable |

## Transaction timestamp

| # | File | Site | Class |
|---|---|---|---|
| 1 | `types.rs` | `Tx::signable_bytes` → `Tx::id` | **Consensus critical** — determines the txid and is covered by the signature |
| 2 | `types.rs` | `Tx::new`, `Tx::coinbase` | Set from `now_unix_seconds()` at creation |
| 3 | `mempool.rs` | eviction and selection ordering (`fee`, then `timestamp`) | **Informational** — policy, not consensus |
| 4 | `explorer.rs` | transaction pages | Informational |

## Networking

`p2p.rs` reads the clock **only** for peer-ban bookkeeping (`now_secs()` at the
ban/score sites). **No timestamp is exchanged in the P2P handshake or in any
protocol message**, and `NetworkIdentity` carries no time field.

This is a material design constraint: Veltris has **no network-adjusted time**.
Bitcoin's future-drift rule compares against a median of peer-reported clocks;
Veltris would have to compare against the node's own clock, or add a new
protocol field — the latter being a networking-format change.

## Findings

### TS-1 — A timestamp rejection would instantly ban an honest peer (High)

`p2p.rs` maps `P2pError::Chain(_) → Misbehavior::InvalidBlock`, weighted **100**,
against `DEFAULT_BAN_THRESHOLD = 100`. A single chain-validation failure
therefore bans the peer immediately.

Any future-drift rule is **observer-dependent near the boundary**: two honest
nodes with slightly different clocks disagree about the same block. Under the
current scoring, the node that considers it too-far-future would ban the honest
peer that relayed it, on the first occurrence.

This is a **non-consensus** defect and is fixable without a fork, but it must be
fixed *before or with* any timestamp rule. The correct treatment is Bitcoin's:
a too-far-future block is **"not yet valid"** — neither accepted nor counted as
misbehavior — and is retried later, not rejected permanently.

### TS-2 — A median lower bound excludes slow-clocked miners silently

Measured, not assumed. See [Timestamp-Launch-Simulation.md](Timestamp-Launch-Simulation.md).

### TS-3 — Transaction timestamps are unvalidated and inside the signature (Low)

`Tx::timestamp` is unconstrained. It cannot affect difficulty, supply, or
balances — the nonce prevents replay and the fee ordering is policy only — so
the practical exposure is limited to txid grinding and mempool-ordering nudging.

It is recorded because **fixing it later is more expensive than fixing the block
timestamp**: the field is inside `signable_bytes`, so any rule touching it
interacts with G-04 (signature domain separation). Both should be decided in the
same change, before genesis, or explicitly left alone forever.

### TS-4 — `now_unix_seconds()` panics on a pre-1970 clock (Low)

`types.rs::now_unix_seconds` uses `.expect("system clock is set before 1970")`.
It is currently called only on mining and transaction-creation paths. If a
future-drift rule made **validation** call it, a node with a grossly
misconfigured clock would panic instead of failing gracefully. Any implementing
phase must use a non-panicking clock read on validation paths.
