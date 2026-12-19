# Size Boundary Map

Every size-related limit in Veltris, its exact value, where it is enforced, and
what it protects. Produced by Phase 82 Task 1.

> **Read this first.** Veltris has **no consensus limit on block size or
> transaction count**. Every limit below is transport policy, storage
> capability, RPC policy, or miner-template policy. None of them makes a block
> invalid. A block that exceeds one of these limits is still a consensus-valid
> object; some component merely refuses to relay, store, or serve it. That
> distinction is the whole subject of this document.

## Classification

| Class | Meaning | Changing it is |
|---|---|---|
| **Consensus validity** | Makes a block valid or invalid | A hard fork |
| **Relay policy** | Whether a node will accept/forward a message | Local policy; can partition relay |
| **Storage capability** | Whether a backend can persist an object | Local capability; can partition node classes |
| **RPC policy** | Whether an HTTP request is served | Local policy; no network effect |
| **Miner template** | What a node puts in blocks it mines | Local policy; no validity effect |

## Boundaries

| # | Limit | Value | Source | Object limited | Measured as | At the limit | Above the limit | Attacker controlled | Consensus relevant | State mutated on failure |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | `MAX_MESSAGE_BYTES` | 67,108,864 (64 MiB) | `src/p2p.rs:357` | One newline-delimited P2P message | Encoded bytes on the wire | Accepted | `P2pError::Protocol`, connection dropped, peer scored | Yes | No | No — pre-parse |
| 2 | `MAX_SERVED_BATCH` | 500 | `src/p2p.rs:349` | Blocks/headers served per `GetBlocks`/`GetHeaders` | Item count | Served | Clamped via `limit.min(..)` | Yes (requests `limit`) | No | No |
| 3 | `SYNC_BATCH` | 100 | `src/p2p.rs:44` | Headers requested per sync round | Item count | Requested | N/A (own choice) | No | No | No |
| 4 | `SEEN_INVENTORY_CAP` | 4,096 | `src/p2p.rs:364` | Inventory loop-guard set | Item count | Retained | Oldest evicted | Yes | No | No |
| 5 | **`MAX_RECORD_BYTES`** | **33,554,432 (32 MiB)** | **`src/storage_v2.rs`** | **One framed v2 block record payload** | **Decoded JSON payload bytes** | **Appended** | **`StorageError::Unsupported`** | **Yes** | **No** | **No** (Phase 82A) |
| 5a | **`MAX_OPERATIONAL_BLOCK_BYTES`** | **33,554,432 (32 MiB)** | **`src/chain.rs`** | **Any block this node persists or relays — v1 *and* v2** | **Serialized block bytes** | **Accepted** | **`ChainError::ExceedsOperationalCapacity`** | **Yes** | **No** | **No** |
| 6 | `HEADER_LEN` + trailer | 92 + 8 | `src/storage_v2.rs:42` | v2 record framing overhead | Fixed bytes | N/A | N/A | No | No | No |
| 7 | `IDX_ENTRY_LEN` | 84 | `src/storage_v2.rs:899` | One `blocks.idx` entry | Fixed bytes | N/A | N/A | No | No | No |
| 8 | *(v1 record cap)* | **none of its own** — governed by #5a | `src/chain.rs` | Storage v1 `chain.json` | Whole-file rewrite | N/A | Refused by the shared operational bound | Yes | No | No |
| 9 | `MAX_HTTP_BODY_BYTES` | 16,777,216 (16 MiB) | `src/rpc.rs:94` | One RPC/explorer request body | Encoded bytes | Accepted | HTTP error, body not buffered | Yes | No | No — pre-parse |
| 10 | `ORPHAN_POOL_LIMIT` | 256 | `src/chain.rs:94` | Orphan blocks held | Item count | Retained | Evicted | Yes | No | No |
| 11 | `DEFAULT_MAX_MEMPOOL_TXS` | 10,000 | `src/mempool.rs:75` | Mempool entries | Item count | Accepted | Fee-based eviction | Yes | No | No |
| 12 | `DEFAULT_MAX_MEMPOOL_PER_ADDRESS` | 100 | `src/mempool.rs:78` | Mempool entries per sender | Item count | Accepted | Rejected | Yes | No | No |
| 13 | `DEFAULT_MAX_BLOCK_TXS` | 1,000 | `src/miner.rs:17` | Txs the local miner packs | Item count | Included | Left in mempool | No | **No** | No |
| 14 | `MAX_WALLET_FILE_BYTES` | 65,536 (64 KiB) | `src/wallet.rs:29` | Wallet file on load | File bytes | Loaded | Refused | Local only | No | No |
| 15 | `DEFAULT_MAX_LOG_BYTES` | 10,485,760 (10 MiB) | `src/logging.rs:71` | Log file before rotation | File bytes | Rotated | Rotated | Indirect | No | No |

Connection caps (128 total / 8 per IP) are counts, not sizes, and are covered in
[Resource-Exhaustion-Audit.md](Resource-Exhaustion-Audit.md).

## Derived block geometry

Measured on this build (`tests/cap_mismatch_reproduction.rs`):

| Quantity | Value |
|---|---|
| Empty block (coinbase only), serialized | 414 bytes |
| Marginal cost per signed transfer | ~371 bytes |
| `Message::Block` envelope overhead | 25 bytes |
| `Message::Blocks` envelope overhead (1 block) | 29 bytes |
| Transactions to exceed `MAX_RECORD_BYTES` | ~90,400 |
| Transactions to exceed `MAX_MESSAGE_BYTES` | ~180,900 |
| Default-template block (1,000 txs) | ~372 KiB — **0.9% of the v2 record cap** |

> **Status (Phase 82 complete).** Relationships 1–3 below describe the state
> that Phase 82 *found*. All three are now resolved: v1 and v2 share one
> operational bound, the send path has a byte budget, and no persistence failure
> mutates state. The text is kept because it explains why the limits are shaped
> as they are. See
> [Storage-Transport-Cap-Alignment.md](Storage-Transport-Cap-Alignment.md).

## The three relationships that matter

**1. Transport is exactly twice storage v2.** 64 MiB vs 32 MiB. Blocks between
those two figures — roughly 90,400 to 180,900 transactions — are relayable,
consensus-valid, and persistable by storage v1 but **not** by storage v2. This
is the mismatch Phase 82 was opened to close, and it is real; see
[Cap-Mismatch-Reproduction.md](Cap-Mismatch-Reproduction.md).

**2. Storage v1 has no cap at all.** `chain.json` is rewritten whole on every
persist. Nothing rejects a large block; the bound is available memory and disk.
So v1 and v2 nodes have genuinely different capabilities on the same
consensus-valid chain.

**3. The send path is uncapped.** `send()` (`src/p2p.rs:536`) serializes and
writes whatever it is given; only the *read* path enforces
`MAX_MESSAGE_BYTES`. A node can therefore emit a message its peer cannot read.
With `MAX_SERVED_BATCH = 500`, a `GetBlocks` response exceeds 64 MiB once the
average block passes ~134 KiB (~360 transactions). **This is not reachable
through Veltris's own sync path** — the client is header-first and fetches full
blocks one at a time via `GetBlock`, never sending `GetBlocks` — but the server
still honors `GetBlocks` from any peer that asks. See finding B-2 in the
reproduction report.

## Where failure happens relative to state mutation

This is the part that turns a sizing question into a correctness question.

`Chain::add_block` (`src/chain.rs:1006`) and `Chain::submit_inner`
(`src/chain.rs:1073`) both run in this order:

```
validate_next_block(&block)?     // consensus check
self.index.apply_block(&block);  // <-- state mutation
self.blocks.push(block);         // <-- state mutation
self.persist()?                  // <-- can fail here
```

**RESOLVED by Phase 82A.** The order above was the defect (finding B-1): a
failing persist left the in-memory chain one block ahead of durable storage. The
order is now validate → **persist** → mutate, so every limit in the table fires
before any state change, and the "state mutated on failure" column reads **No**
throughout. See [Durable-Commit-Ordering.md](Durable-Commit-Ordering.md).
