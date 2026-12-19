# Deterministic Explorer Backend — Phase 117

The indexing engine and read model over the canonical chain, in
[`src/econ_explorer/`](../../src/econ_explorer):
[`block_index.rs`](../../src/econ_explorer/block_index.rs),
[`tx_index.rs`](../../src/econ_explorer/tx_index.rs),
[`address_index.rs`](../../src/econ_explorer/address_index.rs),
[`utxo_index.rs`](../../src/econ_explorer/utxo_index.rs),
[`stats.rs`](../../src/econ_explorer/stats.rs),
[`rebuild.rs`](../../src/econ_explorer/rebuild.rs),
[`store.rs`](../../src/econ_explorer/store.rs) (persistence — an addition to the
suggested layout), and `tests.rs`.

**The explorer is not consensus and is never the source of truth.** Everything
here is derived from [`EconomicChain`](../../src/econ_chain.rs) and can be deleted
and rebuilt byte-for-byte at any moment. It is named `econ_explorer` because
[`src/explorer.rs`](../../src/explorer.rs) is the **legacy** account/nonce HTML
explorer, which this phase does not touch.

## Architecture

```text
EconomicChain (authoritative)
       │  headers · bodies · the active UTXO set · cumulative issuance
       ▼
   Explorer ──┬─ block_index    height ⇄ hash, latest, ranges
              ├─ tx_index       txid → block, height, size, fee, counts
              ├─ address_index  pkh → received/spent/totals/history
              └─ utxo_index     outpoint → live|spent, creation, spend, maturity
       ▼
   stats + typed Rust queries          (no REST, no HTML, no frontend)
```

Data flows one way. Every entry point takes `&EconomicChain`, so the type system
enforces that indexing cannot mutate the chain; a regression test additionally
asserts the tip, UTXO commitment, wallet balance, and mempool stats are unchanged
after a full rebuild and verification pass.

## Index design

- **Block index** — height, hash, parent, timestamp, `nBits`, cumulative work, tx
  count, serialized size, plus the block's fee total and coinbase value. Lookup by
  height, by hash, `latest(n)`, `range(from, to)`, `tip()`, `largest()`.
  `difficulty()` is computed on demand as `pow_limit / target` and is a **display**
  value — consensus compares the digest against `target` and nothing else.
- **Transaction index** — `txid` → block hash, height, position, coinbase flag,
  size, fee, input/output counts, output value; plus a per-block listing in block
  order and `confirmations(tip)`.
- **Address index** — keyed by the consensus `pkh`. Received and spent outpoints,
  `total_received`, `total_sent`, derived `balance()`, `unspent()`, and the set of
  transactions that touched the address. **Ownership is never inferred**: an output
  is attributed to exactly the `pkh` it locks to, with no clustering and no change
  detection.
- **Output index** — every output the chain ever created, live or spent, with
  amount, type, `pkh`, creation height, coinbase flag, spend height, and spending
  `txid`. `is_mature_at()` uses the frozen `COINBASE_MATURITY`. The live subset is
  exactly the chain's UTXO set, which is what verification proves.

Every collection is a `BTreeMap`/`BTreeSet` keyed by a canonical identity, so
iteration, encoding, and query answers are deterministic.
[`Explorer::commitment`] is a BLAKE3 over the canonical encoding of the whole
index: **identical chains produce identical commitments.**

## Rebuild algorithm

```text
rebuild_from_chain(chain, genesis_utxos):
    discard everything
    index the genesis header (bodyless)
    seed the genesis allocation      ← empty on mainnet: no premine
    for height in 1..=economic_tip:
        body = chain.body_by_hash(hash)   or MissingBody{height, hash}
        connect_block(header, hash, body, cumulative_work(chain, height))
```

`cumulative_work` sums the frozen `chain_work::block_work`/`add_work` over the
canonical headers — reuse of the chain's own accounting, not a second
implementation. It is recomputed rather than read back because the chain exposes
cumulative work only at its tip, while a rebuild must reproduce the value each
block carried when it *was* the tip.

Three entry points:

- **`connect_block` / `disconnect_block`** — incremental, driven by chain events.
  A disconnect reverses a block *exactly*: outputs removed, spends restored,
  transactions dropped, address totals unwound, and addresses with no history
  pruned, so the index returns to a byte-identical state (asserted by commitment).
- **`update_to_chain`** — extend when the index is still a prefix of the active
  branch; otherwise refuse with a typed `RebuildRequired` (`Empty`,
  `GenesisMismatch`, `TipNotOnChain`, `IndexAheadOfChain`) rather than answering
  from stale data.
- **`sync_to_chain`** — extend if possible, rebuild if not. This is the
  convergence path after a reorganization.

**`verify_against_chain`** proves the index agrees with the chain: same tip, the
same live outputs entry by entry, and the same cumulative issuance. Cached index
data is never trusted over chain data — this is how that is checked rather than
assumed.

## Persistence

One file (`VEXI`, version 1) holding the whole index: magic, version, network,
pow limit, genesis, tip, issuance, byte total, then the four indexes and a
trailing BLAKE3 **verified before any field is interpreted**. Writes are atomic
(temp + `fsync` + rename + directory `fsync`). It is a cache, not a ledger: losing
it costs a rebuild and nothing more. `delete()` treats "already absent" as success.

## Query APIs

Rust only, as specified: `block_at`, `block`, `blocks().{by_height, by_hash,
latest, range, tip, largest, iter}`, `transaction`, `confirmations`,
`transactions().{get, in_block, iter, total_fees}`, `address`, `address_of`,
`address_utxos`, `addresses().{get, keys, iter}`, `output`,
`outputs().{get, is_live, live, iter, live_value, immature_value, live_count,
spent_count}`, `render_address`, `stats`, `commitment`. **No REST surface, no
HTML, no frontend** — those are explicitly out of scope.

## Statistics

`height` · `chain_work` · `nbits` · `difficulty` (display) · `block_count` ·
`transaction_count` · `total_block_bytes` · `average_block_size` ·
`largest_block_size`/`largest_block_height` · `total_fees` · `total_supply`
(Σ coinbase − Σ fees over indexed blocks, i.e. coins ever issued) · `utxo_value`
(coins that exist now) · `immature_supply` (live coinbase output not yet mature at
`tip + 1`) · `circulating_supply` (`utxo_value − immature_supply`) · `utxo_count` ·
`spent_output_count` · `address_count` · `mempool_size` (supplied by the caller;
the mempool is read-only to the explorer and is never persisted here).

Tests assert `total_supply` equals the chain's `cumulative_issuance`, `utxo_count`
equals the chain's UTXO count, `utxo_value` equals the chain's total value, and
the sum of every address balance equals the live value.

## Chain-event handling

| event | what the index does |
|---|---|
| block connect | `connect_block` — spends marked, outputs created, addresses credited/debited, transaction and block records written, issuance and byte totals advanced |
| block disconnect | `disconnect_block` — the exact inverse, in reverse order |
| reorganization | `sync_to_chain` — extend if the index is still a prefix, else rebuild from the authoritative chain |
| wallet activity | nothing: the wallet is a separate read model; both derive from the same chain |
| mempool changes | read-only, statistics only (`mempool_size` is passed in) |

## Tests (26)

**Positive** — block lookup by height and hash with latest/ranges; transaction
lookup with fees, coinbase flag, and growing confirmations; address history
(received, spent, totals, balance, transactions, UTXO list) with an unseen address
absent; output lookup live and spent with maturity; statistics against the chain;
incremental indexing equal to a full rebuild; `update_to_chain` extending; restart
(save → load → identical, and still extendable); delete → rebuild reproducing the
same commitment; exact disconnect; reorganization convergence.

**Negative** — missing block by height and by hash, missing transaction; corrupt
index (flipped payload, flipped digest, bad magic, **every truncation prefix**);
unsupported version; four `RebuildRequired` reasons; a rebuild over a genuinely
pruned `bodies.vbss`; an input with no known output refused rather than guessed;
verification catching a tampered tip, a missing output, and a wrong issuance.

**Property** — identical chains (one mining, one receiving) produce identical
indexes, commitments, and statistics; lookups and statistics deterministic with
ordered iteration; rebuild equals incremental **at every height**; a stored index
round-trips canonically at every height.

**Regression** — indexing never touches the chain, wallet, or mempool (and the
chain's own replay still verifies); index totals match the canonical chain block
by block and transaction by transaction; consensus and format constants unchanged;
the index is derived, never authoritative (a tampered index is caught by
verification and corrected by a rebuild).

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings) ·
`cargo test` / `cargo test --release` green (the unrelated legacy `stress` flake,
if it fires, passes on isolated retry) · `cargo build --release` clean ·
`git diff --check` clean.

## Known limitations

- **The index is in memory, and persistence rewrites the whole file.** Fine for a
  test or a young chain; a production explorer wants an embedded key-value store
  with incremental writes. The format is versioned so that can replace it.
- **`cumulative_work` is O(height)** per call, so a rebuild is O(height²) in work
  computation. Correct and deterministic, not optimal; a running total would fix it.
- **A rebuild needs every body**, so a pruned node cannot rebuild (it gets a typed
  `MissingBody`). Live outputs can still be verified against the chain's UTXO set.
- **`total_supply` counts what coinbases actually claimed**, so a miner who forgoes
  fees reduces it — that is the accurate figure, not the schedule's.
- **Only P2PKH-Ed25519 outputs attribute to an address.** Any future output type is
  counted in the block and transaction indexes but attributed to no address until
  this layer learns it.
- **No mempool indexing.** Mempool state is read-only and enters only as a count.

## Remaining work (deferred, not begun)

A frontend, a REST API, HTML, a GUI, a mobile wallet, mining pools, the public
economic testnet, and mainnet launch. Mainnet placeholders remain `Unset`.
