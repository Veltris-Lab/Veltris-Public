# Real-Socket Block-Body Transport — Phase 111

A real TCP transport that binds the completed Phase-110 block-body protocol
([`body_p2p`](../../src/body_p2p.rs)) to the same socket machinery the frozen header
network uses. **Transport integration only — no consensus change.** It moves the
*existing* body-exchange frames over sockets and adds nothing to consensus, the
canonical serialization, `txid`/`wtxid`, Merkle, authorization, UTXO/subsidy/issuance,
economic validation, reorganization, the body-store or economic-store formats, or the
Phase-110 message encoding. Implemented in [`src/body_net.rs`](../../src/body_net.rs).

## Transport architecture

The wire framing, connection caps, read/write timeouts, and shutdown behavior are
reused from [`frozen_net`](../../src/frozen_net.rs) (via its
[`NetLimits`](../../src/frozen_net.rs)). Bodies are downloaded by driving the Phase-110
[`BodyDownloader`](../../src/body_p2p.rs) over one blocking TCP connection per peer, and
served by a bounded accept-loop responder — the same shapes `frozen_net` uses for
headers. **There is one transport stack, not two.**

- **Client**: `sync_bodies_from_peers(local, peers, cfg, sink)` connects to each peer,
  discovers body capability, requests missing bodies the peer advertised, and delivers
  each through the Phase-110 path. It retries across peers for up to `cfg.max_rounds`.
- **Server**: `BodyNetService::bind(Arc<EconomicChain>, addr, cfg)` — a unified
  responder (below).

## Compatibility with frozen networking & multiplexing

Body frames carry their own frame magic (`VBP1`), distinct from header frames (`VFP1`).
`BodyNetService` serves **both families over one connection**: `handle_conn` peeks a
frame's magic and routes `VFP1` to the frozen responder
([`frozen_p2p::respond_bytes`](../../src/frozen_p2p.rs)) and `VBP1` to the body responder
([`body_p2p::respond`](../../src/body_p2p.rs)). Existing header-network behavior is
therefore **unchanged** (a frozen header client synchronizes headers from the unified
service exactly as before — regression-tested), and header and body traffic share the
same peer relationship without opening duplicate connections.

## Capability negotiation

A client discovers body support by sending an inventory request (a `VBP1` frame): a peer
that answers with `InventoryBodies` is **body-capable** (`PeerBodyCapable` event); a
header-only peer rejects the body-magic frame at the framing layer and closes the
connection, which the client classifies as `UnsupportedCapability` — **benign, not
malicious**. No new negotiation message is introduced; the inventory response *is* the
capability probe. Both protocols are version 1 (`FROZEN_PROTOCOL_VERSION`,
`BODY_PROTOCOL_VERSION`); the frozen identity handshake still governs header
compatibility unchanged.

## Framing & dispatch

Every frame is `magic ‖ tag ‖ len ‖ payload ‖ CRC-32C`. `read_dispatch_frame` reads the
9-byte prefix, determines the family by magic, computes the exact frame length from the
frame's **own** length field (`frame_total_len`), bounds it against
`net.max_frame_bytes` **before** allocating, then reads the remainder. An unknown magic
is a malformed frame. No allocation is ever driven by an unbounded received length.

## Concurrency & limits

All reused/enforced deterministically:

- **per-peer requests**: `cfg.max_requests_per_peer` planned per round;
- **global outstanding**: `download.max_inflight` (Phase-110 downloader);
- **inbound payload size**: `net.max_frame_bytes` (≤ 4 MiB) + the Phase-110 body cap
  (≤ 1 MiB, `BodyTooLarge`);
- **per-connection message rate**: `net.max_frames_per_conn`;
- **concurrent connections**: `net.max_connections` (over-cap connections are refused
  and closed immediately);
- **orphan bodies**: `download.max_orphans`;
- **advertised inventory**: bounded to `cfg.max_advertised` (≤ `MAX_HASHES_PER_MSG`).

## Timeout / retry behavior

The Phase-110 logical request tracking is wired to real time through the socket
timeouts: a stalled peer trips the `io_timeout` (a `Timeout`), a mid-frame close is a
`Disconnected`/`PartialFrame`. On any peer error the connection is closed and that peer's
in-flight requests are released (`on_disconnect`), so a disconnect never strands
in-flight state; the next round re-fetches its inventory and re-plans. A body that fails
validation marks that peer *failed* for the identity (`mark_failed`), so it is retried
from **another** peer, never re-requested from the culprit. A response whose header
identity does not match the requested hash is a `RequestMismatch` (late/duplicate/wrong
responses are rejected without corrupting state). Every accepted body still flows through
`BodyDownloader::deliver → EconomicChain::add_body`, so nothing bypasses validation or
activation.

## Serving path

`body_respond_bounded` serves bodies from the coordinator through the existing
`BodyProvider` interface: an inventory request returns up to `cfg.max_advertised`
available identities; a `RequestBodies` returns the `BlockBody{header, body}` for a held
identity or `BodyNotFound`. **Serving is read-only** — it never recomputes or mutates
economic state.

## Validation path

Before persistence a delivered body is checked (in `BodyDownloader::deliver`) for a
canonical 92-byte header, a canonical body (deserialize + exact re-serialize), and a
Merkle root matching the header; then `EconomicChain::add_body` re-checks the Merkle
binding authoritatively, persists via the Phase-109 body store, and runs the economic
pipeline — including an **automatic Phase-107 reorganization** when a heavier branch's
final body arrives. The socket layer performs an extra request↔response identity check
but never re-implements any consensus rule.

## Startup & shutdown

- **Startup**: open the coordinator (which verifies storage on `open`), then
  `BodyNetService::bind`. Persisted bodies are already loaded (Phase 109), so
  synchronization resumes from persistent state; the service advertises a bounded
  inventory.
- **Shutdown**: `shutdown()` stops the accept loop and joins the accept thread; handler
  threads finish within `io_timeout`; the client is synchronous, so dropping it cancels
  its downloads; the `Arc<EconomicChain>` drop releases the single-writer lock normally.
  Outstanding downloads are not persisted (and need not be).

## Events / observability

Structured, bounded events (no key/wallet data): `PeerBodyCapable`, `InventoryReceived`,
`BodyRequested`, `BodyReceived`, `BodyAccepted`, `BodyRejected`, `BodyNotFound`,
`RequestTimedOut`, `PeerDisconnected`, `EconomicAdvanced`, `ReorganizationTriggered`
(and `RequestRetried`). No user-facing RPC is added.

## Error model (`BodyTransportError`, all distinct)

`UnsupportedCapability` · `MalformedFrame(WireError)` · `OversizedFrame` · `PartialFrame`
· `Timeout` · `Disconnected` · `RequestMismatch` · `DuplicateResponse` · `MissingBody` ·
`MissingHeader` · `ValidationRejected(BodyNetError)` · `Storage` ·
`EconomicActivationFailed` · `ShutdownCancelled` · `ConnectionLimit` · `Connect` · `Io`.

## Tests (22, loopback sockets + a real block miner)

Positive: one-peer sync; events emitted; restart then resync no-op; two peers with retry
(dead + live) converge; heavier branch over TCP → automatic reorg; header-only peer
compatible (benign); unified service still serves header sync; graceful shutdown with and
without an active request. Negative: service survives malformed/oversized frames;
wrong header/body pair → rejected without state change; bad Merkle rejected;
economically-invalid body rejected; peer claims support but refuses all; stalled sender
times out; disconnect mid-session benign; connection-cap enforced. Regression: Phase-110
wire vectors unchanged (`VBP1` magic/tags/round-trip); socket result matches the
in-process Phase-110 sync (same UTXO commitment). Integration: two nodes over loopback —
Node A serves headers+bodies, Node B header-syncs, body-syncs over TCP, restarts and
verifies replay, then A offers a heavier branch and B reorganizes automatically over TCP.
Property: each body persisted once; final state matches direct replay (`n = 1..4`).

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings; only the
pre-existing faucet/net-sim/soak/consensus_spec_vectors warnings) · `cargo test` /
`cargo test --release` green (the unrelated legacy `stress` flake, if it fires, passes on
isolated retry) · `cargo build --release` clean · `git diff --check` clean.

## Known limitations

- The client is synchronous (one blocking connection per peer, sequential peers within a
  round) — the same model as `frozen_net`. A fully asynchronous, concurrent multi-peer
  scheduler is not implemented.
- Header synchronization still runs over the frozen protocol; this phase transports
  **bodies** and multiplexes header serving, but does not merge the two into a single
  combined sync driver.
- Inventory advertising is a bounded flat list (no "inventory since height" paging); fine
  for current chains, paging is deferred.

## Deferred (not begun)

Mempool, wallet, user-facing RPC, explorer, mining-pool integration, public economic
testnet, and mainnet launch. Mainnet placeholders remain `Unset`.
