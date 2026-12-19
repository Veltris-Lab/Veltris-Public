# Transaction Relay Network — Phase 113

Deterministic transaction relay over the existing networking stack, in
[`src/tx_p2p.rs`](../../src/tx_p2p.rs) (protocol + relay manager) and
[`src/tx_net.rs`](../../src/tx_net.rs) (real-socket transport). **Networking only — no
consensus change.** Every received transaction is submitted to the Phase-112
[`econ_mempool::Mempool`](../../src/econ_mempool.rs) for admission; the relay layer
**never validates independently beyond that admission**. It touches no consensus,
serialization, `txid`/`wtxid`, authorization, UTXO/subsidy/issuance, economic
validation, reorg, body-networking, body-store, or `econ_mempool` validation source.

## Architecture

The wire layer mirrors the frozen/body protocols exactly in style — an explicit
framing (`magic "VTP1" ‖ tag ‖ len ‖ payload ‖ CRC-32C`), a pure
`respond`/`respond_bytes` responder, and a synchronous request→response transport —
reusing `frozen_net`'s [`NetLimits`](../../src/frozen_net.rs) (timeouts, connection caps,
per-frame/per-connection bounds). Transaction frames carry their own magic (`VTP1`),
distinct from header (`VFP1`) and body (`VBP1`) frames.

- **Protocol / manager** (`tx_p2p`): messages, the `TxSource` server view (implemented
  by `Mempool`), the pure `respond`, and the `TxRelayState` manager (dedup, in-flight
  bounds, timeouts, retries, reject/confirmed caches).
- **Transport** (`tx_net`): `TxRelayService` serves relay-eligible transactions from a
  shared `Arc<Mutex<Mempool>>` (read-only while serving); `relay_from_peers` pulls a
  peer's advertised transactions and submits each to `Mempool::admit`.

## Relay protocol (messages)

`InventoryTx(Vec<Txid>)` (advertise / answer), `RequestTx(Vec<Txid>)` (bounded pull),
`Transaction(bytes)` (deliver one serialized transaction, ≤ `MAX_TX_WIRE_BYTES`),
`TransactionNotFound(Vec<Txid>)`, `RejectTransaction { code, reason }`,
`Announcement(Txid)`. All frames are bounded and decode is panic-free; the transaction
identity is the `txid`.

## Message flow

```text
peer announces (InventoryTx / Announcement)
  → receiver lacks it? (dedup: not in mempool, not confirmed, not downloading, not rejected)
  → RequestTx(txid)
  → Transaction(bytes)  (or TransactionNotFound / RejectTransaction)
  → verify the response's txid matches the request
  → Mempool::admit
  → accepted ⇒ eligible to announce to remaining peers (transitive pull propagates it)
```

Rejected transactions are cached and **never re-requested or re-announced**; only
transactions admitted into the mempool are relayed. The socket client checks that a
delivered transaction's `txid` matches the request (`RequestMismatch` otherwise), so
late/duplicate/wrong responses never corrupt state.

## Deduplication

`TxRelayState::requestable` yields a transaction id only when it is **not** in the
mempool, **not** a mempool orphan, **not** in-flight, **not** recently rejected, and
**not** recently confirmed. A `note_confirmed` call (fed the block's confirmed `txid`s)
suppresses re-requesting confirmed transactions. The reject and confirmed caches are
bounded (with tick expiry), and availability tracking is bounded, so announcement storms
cannot grow state without limit.

## Relay policy & announcement policy

Only transactions accepted into `econ_mempool` are relayed. Duplicates, orphans (until
promoted), double-spends, economically-invalid, and below-policy transactions are never
relayed; a rejection is cached so it is not retried. An accepted admission reports the
transaction id **plus any orphans it promoted** — those newly-eligible ids become
relayable, so a chain of dependent transactions propagates once the parent lands.

## Orphans

Orphans are handled entirely by the Phase-112 mempool: a delivered transaction with
missing parents is buffered there (not relayed). When a parent arrives and the mempool
promotes the orphan, the relay manager surfaces it in the accepted set and it becomes
relay-eligible.

## Reorg / disconnect

The mempool's `on_block_disconnected` / `on_reorg` restore transactions that are again
valid; those re-enter the relay-eligible inventory (`pending_relay`) and are pulled by
peers normally. Convergence is inherited from the mempool: two event paths to the same
active-chain state yield the same relayable set.

## Request lifecycle & timeouts

`plan_for_peer` registers each request in-flight with a deadline on a logical clock;
`on_tick` expires overdue requests (marking that peer failed for the id, so a retry uses
another peer). Over sockets the deadline is the socket `io_timeout` (a `Timeout`); a
mid-frame close is `Disconnected`/`PartialFrame`. On any peer error the connection closes
and that peer's in-flight requests are released (`on_disconnect`) — never stranded. A
malformed delivery marks the peer failed for that id (retry elsewhere).

## Limits

Inventory size (`max_advertised` ≤ `MAX_TXIDS_PER_MSG`), per-peer requests
(`max_requests_per_peer`), global outstanding (`max_inflight`), transaction size
(`MAX_TX_WIRE_BYTES` ≤ 1 MiB; frame ≤ 4 MiB, bounded before allocation), connection cap
and per-connection frame rate (`NetLimits`), orphan bounds (mempool), reject/confirmed
cache size, and request timeouts.

## Integration with `econ_mempool`

The relay layer is a thin wrapper over the mempool: `TxSource` reads
`pending_relay`/`get`; `deliver` calls `admit` and classifies its result
(Accepted/Orphan/Duplicate/Rejected) — it adds **no** validation. The mempool remains
in-memory only, so a restart begins empty (relay state is in-memory too).

## Error model (`TxRelayError`, all distinct)

Protocol/admission (`tx_p2p`): `MissingTransaction` · `MalformedPayload` · `Oversized` ·
`PolicyRejection` · `AdmissionRejection`. Transport (`tx_net`): `UnsupportedCapability` ·
`MalformedFrame` · `OversizedFrame` · `PartialFrame` · `Timeout` · `Disconnected` ·
`RequestMismatch` · `DuplicateResponse` · `MissingTransaction` · `PolicyRejection` ·
`AdmissionRejection` · `ShutdownCancelled` · `ConnectionLimit` · `Connect` · `Io`.

## Tests (33: 18 `tx_p2p` + 15 `tx_net`)

`tx_p2p` — wire round-trip + bounds; `respond`; deliver accept/reject-caches/orphan;
dedup (known/rejected/confirmed); timeout→retry; disconnect frees in-flight; single-peer
relay; **multi-peer propagation reaches all** (4-node gossip); duplicate suppression;
orphan-relayed-only-after-parent; relay-after-disconnect; restart-empty-mempool;
property (arrival-order independent, reorg convergence); regression (relay == direct
admission, serialization unchanged). `tx_net` — single-peer over TCP; events; **multi-hop
A→B→C propagation**; duplicate no-op; relay-after-disconnect; graceful shutdown; survive
malformed/oversized; wrong-txid → `RequestMismatch`; bad-authorization rejected+cached;
not-found; stalled-timeout; disconnect-mid; connection-cap; property (socket == in-process);
regression (serialization + mempool preserved).

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings) ·
`cargo test` / `cargo test --release` green (the unrelated legacy `stress` flake, if it
fires, passes on isolated retry) · `cargo build --release` clean · `git diff --check`
clean.

## Known limitations

- The client is synchronous (one blocking connection per peer, sequential peers per
  round) — the `frozen_net`/`body_net` model. Propagation is pull-based (transitive), not
  push-gossip; there is no async concurrent scheduler.
- Relay runs as its own tx-family server/port; a single combined dispatcher serving
  header + body + tx families on one port is future work (each family already has a
  distinct frame magic).
- Announcement is modelled as inventory advertisement (bounded flat list); explicit
  push-`Announcement` flooding and a fee-filter/bloom relay policy are deferred.

## Remaining work (deferred, not begun)

Wallet, user-facing RPC, explorer, mining-pool integration, public economic testnet, and
mainnet launch. Mainnet placeholders remain `Unset`.
