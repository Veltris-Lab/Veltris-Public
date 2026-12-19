# Durable Commit Model

What "committed" means in Veltris, and exactly which state must stay invisible
until durable persistence has succeeded. Produced by Phase 82A Task 1.

> **The invariant, in one line:**
> **A persistence failure leaves zero observable state change.**

## Definition of committed

A block is **committed** when, and only when, the storage backend has durably
accepted it:

| Backend | Commit point |
|---|---|
| Storage v1 | `chain.json` has been written with the block included |
| Storage v2 | the record is appended to `blocks.dat` **and** `commit_tip` has replaced `metadata.json` |

Before that instant the block is a *candidate*. A candidate has been fully
validated — it is a consensus-valid object — but it is not part of this node's
chain and no observer may see any trace of it.

`index.json` is deliberately **not** part of the commit point. It is a derived
cache: `Chain::load_on_network` re-validates every block and rebuilds the index
on every load (`src/chain.rs`), so a stale or missing `index.json` costs
startup time and nothing else. It is refreshed after a commit succeeds, and a
failure to refresh it is reported but does not undo the commit.

## State that must remain invisible until commit

Everything below lives behind the commit boundary. If a persist fails, every
one of these must read exactly as it did before the attempt.

| State | Where it lives | Observable through |
|---|---|---|
| Chain height | `Chain::blocks` (tip) | `height()`, RPC `/status`, explorer, `Tip` P2P message |
| Tip hash | `Chain::blocks` (last) | `tip()`, `/status`, block templates, mining |
| Active block set | `Chain::blocks` | `blocks()`, `blocks_from()`, `block_by_hash()`, `has_block()` |
| Cumulative work | derived from `Chain::blocks` | `total_work()`, fork choice, `Tip` message |
| Balances | `ChainIndex::balances` | `balance()`, RPC, explorer, wallet, faucet |
| Nonces | `ChainIndex::nonces` | transaction validation, mempool admission |
| Total supply | `ChainIndex::total_supply` | `total_supply()`, supply-cap enforcement |
| Transaction index | `ChainIndex::tx_index` | `tx_location()`, SPV proofs, explorer search |
| Address history | `ChainIndex::address_txs` | address pages, first-seen/last-activity |
| Index tip marker | `ChainIndex::tip_height/tip_hash` | index consistency checks |
| Side-block pool | `Chain::side_blocks` | `block_known()`, `trace_branch()`, reorg eligibility |
| Best chain selection | `Chain::blocks` after reorg | fork choice, every query above |

Because balances, nonces and the transaction index are all folded in by a single
`ChainIndex::apply_block` call, and the active chain is a single
`Vec<Block>::push`, the entire visible surface moves together. That is what
makes a strict ordering sufficient: there is exactly one moment at which a block
becomes visible, and it is now placed after durability rather than before it.

## Ordering rule

```
validate  →  persist (durable)  →  mutate in-memory  →  refresh derived cache
                  │
                  └── on failure: return/halt, having changed nothing
```

Three call sites implement this, and each is marked in the source with a
`DURABLE COMMIT BOUNDARY` comment:

| Path | Function | Commit call |
|---|---|---|
| Extend the tip | `Chain::commit_extend` | `persist_new_tip` |
| Store a side block | `Chain::submit_inner` | `persist_side` before `side_blocks.insert` |
| Reorg to a heavier branch | `Chain::reorg_to` | `persist_reorged_chain` before the swap |

The candidate is never pushed onto `self.blocks` in order to be written: v1
serializes the active chain plus the borrowed candidate, and v2 appends the
record and only then moves the tip marker.

## Why not snapshot-and-rollback

The alternative was to mutate first and restore on failure. It was rejected:
rolling back `ChainIndex` requires either cloning it (balances, nonces, the
transaction index and address history for the entire chain — unbounded cost on
every block) or hand-writing an inverse of `apply_block`, which is a second
implementation of consensus-visible accounting that can silently drift from the
forward one.

Ordering needs neither. There is nothing to roll back, so "rollback determinism"
is satisfied trivially rather than by construction.

## `fatal_persist`

Under the Phase 57 policy (`Chain::set_persist_fatal`, enabled by the node at
`src/node.rs`), a durable-write failure halts the process with `exit(70)`. The
guard now runs **before** any mutation, so the halt happens with the in-memory
chain still identical to disk. On restart the node loads the last committed tip.

## v2 after a failed tip commit — closed by Phase 82B

> **Corrected.** Phase 82A originally recorded this as an accepted asymmetry.
> It was a real gap, and Phase 82B closed it. The text below describes the
> current behavior.

If a v2 append succeeds but `commit_tip` then fails, the record is on disk while
`metadata.json` still names the old tip. Phase 82A guaranteed only that the
*running* node showed nothing; a restart could still adopt the block, because
recovery admitted every well-formed record into fork choice. That made
"submission failed" and "block active after restart" both true.

Phase 82B makes the commit marker authoritative for *what is committed*:
`metadata.json`'s `blocks_dat_verified_len` is the length `blocks.dat` had at the
last successful commit, and records beyond it are an uncommitted tail that is
logged and truncated on open. A block is now active after restart only if its
commit completed. See
[Storage-V2-Atomic-Recovery.md](Storage-V2-Atomic-Recovery.md).

Storage v1 never had an equivalent case — a failed write leaves nothing behind.
