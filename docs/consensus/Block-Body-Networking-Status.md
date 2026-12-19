# Block Body Networking — Phase 110

The public P2P protocol for **block-body exchange** in
[`src/body_p2p.rs`](../../src/body_p2p.rs). **Networking only — no consensus change.**
Peers advertise, request, transfer, and locally validate block bodies; every accepted
body is handed to [`crate::econ_chain::EconomicChain`], which performs *all* activation
(persistence, economic advancement, and any Phase-107 reorganization). The networking
layer never advances economics itself — it only delivers bodies. The canonical
serialization, `txid`/`wtxid`, Merkle, authorization, UTXO/subsidy/issuance, the
body-store format, the economic-store format, and reorganization are all only *used*,
never modified.

## Framework reuse

The wire layer mirrors the frozen-header protocol ([`frozen_p2p`](../../src/frozen_p2p.rs))
exactly in style — an explicit little-endian framing (`magic "VBP1" ‖ tag ‖ len ‖
payload ‖ CRC-32C`), a pure `respond`/`respond_bytes` responder, and a synchronous
request→response transport (`FnMut(&[u8]) -> Vec<u8>`). The transport layer is **not**
redesigned. CRC-32C is the repo's usual Castagnoli (`crc32c("123456789") == 0xE3069283`).

## Protocol (messages)

| Message | Direction | Purpose |
|---|---|---|
| `InventoryBodies(Vec<hash>)` | both | advertise / answer with the body identities a node can serve |
| `RequestBodies(Vec<hash>)` | client→server | request bodies (bounded by `MAX_HASHES_PER_MSG`) |
| `BlockBody { header[92], body }` | server→client | deliver one body **with its header** (so the receiver binds body↔header↔identity independently) |
| `BodyNotFound(Vec<hash>)` | server→client | the peer does not hold the requested identities |
| `RejectBody { code, reason }` | server→client | `Malformed` (undecodable) or `Unexpected` request |
| `BodyAnnouncement(hash)` | peer→peer | announce a single newly-available body |

All frames are bounded (`MAX_MESSAGE_SIZE = 4 MiB`; a declared body length > 1 MiB is
`BodyTooLarge`); decode enforces every structural bound and never panics. The block
**identity is the header proof-of-work hash** — no second identifier — and the delivered
92-byte header lets the receiver recompute that hash rather than trust a claimed one.

## Message flow

```text
peer announces (InventoryBodies / BodyAnnouncement)
  → receiver knows the header but lacks the body?  (dedup gate)
  → RequestBodies(hash)
  → BlockBody{header, body}   (or BodyNotFound / RejectBody)
  → verify canonical serialization + Merkle root + header→identity binding
  → EconomicChain::add_body   → persist (body store) + activate
                              → heavier complete branch ⇒ automatic Phase-107 reorg
```

## Validation before hand-off

`BodyDownloader::deliver` rejects a body unless: the header bytes are a canonical
92-byte header (`WrongHeader`); the body deserializes (`MalformedPayload`) and
re-serializes byte-identically (canonical, else `WrongHeader`); and the body's Merkle
root equals the header's `merkle_root` (`MerkleMismatch`). Only then is it handed to
`EconomicChain::add_body`, which re-checks the Merkle binding authoritatively, persists
via the Phase-109 body store, and runs the economic pipeline. An economically-invalid
body surfaces as `EconomicallyInvalid` (the header stays valid).

## Deduplication & bounding

A body is requested only when its header is known and its status is `HeaderOnly`
(header known, body absent). A body that is already persisted, in-flight, buffered as an
orphan, or present on a side branch (`BodyAvailable`/`Active`) is **never** re-requested.
`plan_requests` bounds outstanding requests to `max_inflight` and de-duplicates by
identity; duplicate announcements and duplicate arrivals are harmless no-ops.

## Timeouts, retry & disconnect

Each in-flight request carries a deadline on a logical clock. `on_tick(now)` expires
overdue requests (marking the responsible peer *failed* for that identity) so a re-plan
retries against a **different** peer. `on_not_found` frees the slot the same way.
`on_disconnect(peer)` cancels that peer's in-flight requests (making them re-requestable)
and forgets its advertisements. Bounds on in-flight, availability, and the orphan buffer
mean state cannot grow without limit.

## Orphans (body before header)

A body received for a header the coordinator does not yet know is buffered as an
**orphan** (bounded by `max_orphans`; a full buffer yields `MissingHeader`). Once the
header arrives — via the separate header protocol — `retry_orphans` places every
now-placeable orphan.

## Side branches & automatic reorg

Bodies are downloaded and stored for the active chain, side branches, and future heavier
branches alike; storage and validation are unchanged. Economic activation stays entirely
inside `EconomicChain`: delivering the final body that completes a **heavier** branch
triggers an automatic Phase-107 reorganization (the winning branch's bodies are persisted
before the switch, per Phase 109), so the coordinator reorganizes with no external body
input.

## Restart

Outstanding downloads are in-memory only and may be discarded on restart. Persisted
bodies survive in the body store, so a restart resumes normally: the coordinator reloads
its economic tip from persistent state, and a re-sync is a no-op for anything already
held.

## Error model (`BodyNetError`, all distinct)

`MissingHeader` · `MissingBody` · `Timeout` · `Duplicate` · `MalformedPayload(BodyError)`
· `MerkleMismatch { hash, header_root, body_root }` · `WrongHeader` ·
`EconomicallyInvalid` · `Storage(ChainIntegrationError)` · `PeerDisconnected` ·
`Cancelled` · `Wire(WireError)`.

## Integration accessors (additive, read-only)

`EconomicChain` gained: `network_magic`, `pow_params`, `header_by_hash`, `body_by_hash`
(in-memory graph body, else persisted), and `available_body_hashes` (graph ∪ persisted,
sorted). `EconomicChain` implements the `BodyProvider` trait for the server side. No
consensus, storage, or economic logic changed.

## Tests (25 in `src/body_p2p.rs`, over a real block miner)

- **Wire**: round-trip of every message + determinism; malformed frames
  (magic/truncated/trailing/CRC); oversized/unknown-type/too-many-hashes bounds; CRC-32C
  vector.
- **Server**: inventory, request→body, request→not-found, unexpected→reject,
  undecodable→reject.
- **Downloader**: dedup (skip persisted/in-flight/orphan/present); in-flight bound;
  timeout→retry-with-another-peer; peer-disconnect cancels in-flight; not-found frees the
  slot; orphan waits then places; duplicate arrival harmless; deliver rejects
  bad-payload/wrong-Merkle/wrong-header; deliver rejects economically-invalid body.
- **End-to-end**: announce→request→receive→persist→advance; restart keeps persisted
  bodies and re-sync is a no-op; late/out-of-order arrival still advances; multiple peers
  serve bodies; **heavier-branch bodies trigger an automatic reorg**.
- **Property**: each body stored once; every valid body eventually advances when headers
  exist (`n = 1..5`); duplicate announcements harmless; arrival-order independent (same
  UTXO commitment); restart deterministic.
- **Regression**: a networked chain has the identical economic tip (height, UTXO
  commitment, tip hash, issuance) to a directly-connected one; Merkle/serialization
  unchanged; a synced block is `Active`.

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings; only the
pre-existing faucet/net-sim/soak/consensus_spec_vectors warnings remain) · `cargo test`
and `cargo test --release` green (the unrelated legacy `stress` flake passes on isolated
retry) · `cargo build --release` clean · `git diff --check` clean.

## Explicitly out of scope (not begun)

Mempool, wallet, user-facing RPC, explorer, mining-pool integration, public economic
testnet, and mainnet launch. This phase is in-process/deterministic like `frozen_p2p`
(P99c); binding the body protocol onto real sockets (as `frozen_net` did for headers) is
a later rung. Mainnet placeholders remain `Unset`.
