# Veltris Frozen-Header Socket Transport — v1 (Phase 99d2)

**Status: real TCP transport for the frozen runtime.** This layer lets multiple
independent [`frozen_runtime`](../../src/frozen_runtime.rs) processes synchronize
over real `TcpStream`s. It is **transport only**: it moves the *existing*
frozen-header protocol frames and adds nothing to consensus, framing, or the
synchronization algorithm.

Implementation: [`src/frozen_net.rs`](../../src/frozen_net.rs), wired to the
`veltris-frozen-node` binary's `serve` and `connect` subcommands.

---

## 1. Architecture

The socket layer is a thin adapter around components that already existed and are
**reused unchanged**:

| Concern | Owner (unchanged) |
|---|---|
| Consensus / header validation | `frozen_chain::FrozenChain::append_at` (frozen §17) |
| Persistence | `frozen_store` (atomic, replay-on-load) |
| Wire frames (encode/decode, CRC, bounds) | `frozen_p2p::{encode_message, decode_message}` |
| Handshake identity | `frozen_p2p::FrozenIdentity` |
| Request responder (pure) | `frozen_p2p::respond_bytes` |
| Header-first sync state machine | `frozen_p2p::sync` |
| Runtime (lock + chain + store) | `frozen_runtime::FrozenRuntime` |

`frozen_net` contributes **only** the socket plumbing: connect, listen, per-frame
stream read/write, timeouts, and per-connection bounds. No consensus or protocol
logic is duplicated, and **networking never bypasses `append_at`** — every
received header is validated by the frozen pipeline before it is accepted.

```
 client process                         server process
 ┌───────────────────────┐              ┌────────────────────────┐
 │ FrozenRuntime (lock)  │              │ FrozenRuntime (lock)   │
 │  chain_mut()          │              │  chain().clone() ──┐   │
 │   │                   │   TCP        │                    ▼   │
 │ frozen_p2p::sync ──── rpc_once ──────►  handle_conn ── respond_bytes
 │   │  append_at (§17)  │  (frames)    │   (pure)           │   │
 │ frozen_store::save    │◄─────────────┘  frozen headers ───┘   │
 └───────────────────────┘              └────────────────────────┘
```

## 2. Transport design

- **Framing is reused, not redesigned.** Each `frozen_p2p` frame is already
  self-delimiting: `magic(4) ‖ tag(1) ‖ payload_len(4, LE) ‖ payload ‖ CRC32C(4)`.
  A stream reader reads the 9-byte prefix, learns the exact frame length from the
  frame's **own** length field via the additive helper
  `frozen_p2p::frame_total_len` (which also enforces the `MAX_MESSAGE_SIZE`
  bound), then reads the remainder. The assembled bytes are handed to the
  existing `decode_message` for full structural validation. No second framing
  layer, no new encoding.
- **Bounded before allocation.** An oversized declared length is rejected
  (`NetError::OversizedFrame`) *before* any large buffer is allocated.
- **Lockstep request/response.** One persistent TCP connection carries a whole
  sync session; `rpc_once` writes one request frame and reads exactly one
  response frame, matching `sync`'s sequential transport contract. No pipelining.

## 3. Handshake

The handshake is `frozen_p2p`'s, driven over the socket by `sync`:

1. client → `Hello(client_identity)`; server → `Hello(server_identity)`.
2. client checks `FrozenIdentity::compatible_with`, which requires **all** of:
   protocol version, protocol id, network magic, genesis hash, header length.
3. Any mismatch ends the session immediately with
   `SyncOutcome::Rejected(IncompatibleIdentity(_))` — **before** any tip or header
   request. Identity enforcement is the requester's (as in Phase 99c); the server
   answers honestly and an incompatible peer disengages at step 2.

## 4. Synchronization

After a compatible handshake, `sync` (unchanged) runs: compare tips (remote tip
is an untrusted hint), then request headers with a block locator, appending each
returned header through `FrozenChain::append_at`. Locally recomputed chain work
is authoritative; a remote's claimed height/work is never trusted. On completion
the `connect_and_sync_runtime` helper persists any advance through
`frozen_store::save`. A remote chain that builds on a known ancestor other than
the local tip is classified `ForkDeferred` (no reorg in this phase).

## 5. Connection state machine

**Client** (`connect_and_sync`):

```
connect_timeout ──► handshake ──► tip compare ──► [equal] ─────────► Synced
      │                 │              │
   Connect(err)   Rejected(id)    request headers ──► append_at each
                                       │                    │
                                  ForkDeferred        Rejected(pow/asert/ts/…)
                                       │
                                  short batch ─────────────► Synced
```
A socket failure at any step (timeout, disconnect, oversized/garbled frame) is a
typed `NetError` and is kept **distinct** from a peer-misbehaviour
`SyncOutcome::Rejected`.

**Server** (`FrozenServer`): a non-blocking accept loop spawns one handler thread
per connection. Each handler restores blocking mode, applies read/write timeouts,
then loops: `read_frame → respond_bytes → write_frame`. It closes the connection
on disconnect, idle timeout, oversized/garbled framing, or after
`max_frames_per_conn`. It never panics and keeps accepting.

## 6. Socket lifecycle

- **Listen:** `FrozenServer::bind[_with_identity]` binds a `TcpListener` (ephemeral
  `:0` supported), serves a fixed `Arc<FrozenChain>` snapshot.
- **Connect:** `TcpStream::connect_timeout`, `set_read_timeout`/`set_write_timeout`,
  `set_nodelay`.
- **Graceful disconnect:** the client `shutdown(Both)` after the session; the
  server handler observes EOF and exits; `active_connections()` drains to zero.
- **Shutdown:** `FrozenServer::shutdown()` (and `Drop`) signal the accept loop and
  join the accept thread; handler threads self-terminate within `io_timeout`.

## 7. Timeouts and limits (`NetLimits`)

| Field | Default | Purpose |
|---|---|---|
| `connect_timeout` | 5 s | outbound connect cap |
| `io_timeout` | 30 s | per read/write idle cap |
| `max_frame_bytes` | `MAX_MESSAGE_SIZE` (4 MiB) | single-frame cap |
| `max_connections` | 64 | concurrent inbound connections |
| `max_frames_per_conn` | 100000 | frames per connection before close |

Sync-level bounds (batch size, locator entries, request budget) remain in
`frozen_p2p::Limits`.

## 8. CLI

```text
veltris-frozen-node serve   --network frozen-testnet --data-dir <dir> --listen <addr> [--mine <n>] [--serve-secs <n>]
veltris-frozen-node connect --network frozen-testnet --data-dir <dir> --peer <addr>
```

- `serve` optionally mines a bounded `--mine <n>` blocks, then serves the snapshot
  and prints machine-readable `LISTENING <addr>` and `TIP genesis=… tip=… height=…`
  lines. It holds the runtime's single-writer lock and stops on Ctrl-C or after
  `--serve-secs` (default 120, a safety cap so a stranded server never runs
  forever).
- `connect` opens the runtime, synchronizes from `--peer`, persists, and prints a
  `SYNC outcome=… height=… tip=… work=…` line.

## 9. Current limitations

- **Server serves a fixed snapshot** for a session; concurrent mine-while-serving
  in one process is not wired here.
- **No peer discovery, UPnP, or NAT traversal.** Peers are given explicitly by
  address.
- **No reorg.** Competing forks are deferred, never adopted.
- **Headers only.** No block-body/transaction/mempool protocol (a later, separate
  design).
- **No TLS / peer authentication** beyond the frozen identity handshake; intended
  for a controlled frozen-testnet, not an adversarial public deployment.
- **Public testnet is not launched** by this phase.
