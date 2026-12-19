# Veltris Frozen-Header P2P Protocol — v1 (Phase 99c)

**Status: additive, in-process only.** This protocol synchronizes generic
frozen-consensus header chains (`src/frozen_chain.rs`, Phase 99a) and is exercised
by a deterministic in-process simulation. **It is not connected to public sockets,
the legacy `p2p.rs`, or the live node.** It carries **headers only** — there is no
block-body or transaction propagation yet (a later rung).

Reference implementation: `src/frozen_p2p.rs`.

---

## 1. Protocol identity

Two peers may synchronize only when they present an **identical** identity. Network
magic alone is never sufficient.

| Field | Value (frozen testnet) | Purpose |
|---|---|---|
| `protocol_version` | `1` | wire/protocol compatibility |
| `protocol_id` | `veltris-frozen-headers/1` | separates this protocol from the legacy p2p / unknown protocols |
| `network_magic` | `0x564C5454` (VLTT) | network separation (testnet vs mainnet) |
| `genesis_hash` | `0006e0b3…` (Phase 98) | chain separation (same magic, different genesis) |
| `header_len` | `92` | header-encoding compatibility |

`compatible_with` returns the **first** mismatching field as a typed
`IdentityMismatch` (`ProtocolVersion`, `ProtocolId`, `NetworkMagic`, `GenesisHash`,
`HeaderLen`). A peer is rejected for: mainnet vs testnet (magic), frozen testnet vs
legacy testnet (protocol id), same magic + different genesis (genesis hash),
incompatible protocol version, incompatible header encoding (header len), or an
unknown consensus identifier (protocol id).

---

## 2. Message framing

Every message is a single framed, CRC-protected byte string. **The wire contract is
this explicit byte layout — never a Rust/`bincode` struct layout.** All integers are
little-endian.

```text
frame:
  0..4    frame magic  "VFP1"
  4..5    message type (u8)
  5..9    payload length (u32)
  9..9+L  payload (L bytes)
  9+L..   CRC-32C (u32) over bytes [4 .. 9+L)  (type + length + payload)
```

Bounds (decode rejects violations):

| Bound | Value |
|---|---|
| `MAX_MESSAGE_SIZE` | 4 MiB |
| `MAX_HEADERS_PER_MSG` | 2000 |
| `MAX_LOCATOR_ENTRIES` | 64 |
| `MAX_REJECT_REASON_LEN` | 256 |
| `MAX_PROTOCOL_ID_LEN` | 64 |

Decode rejects, with typed `WireError`: bad frame magic, truncation, trailing
bytes, CRC mismatch, oversized frame, unknown message type, too many headers/
locators, oversized protocol id / reason, a non-canonical header, **byte-identical
duplicate headers**, and **headers not strictly ascending by height** (a cheap
non-contiguity guard; cryptographic linkage is enforced later by `FrozenChain`).

---

## 3. Message formats (payloads)

| Type | Tag | Payload |
|---|---|---|
| `Hello` | 1 | `protocol_version` u32, `id_len` u16, `protocol_id` bytes, `network_magic` u32, `genesis_hash` 32, `header_len` u32 |
| `Tip` | 2 | `height` u64, `hash` 32 |
| `GetHeaders` | 3 | `max` u32, `locator_count` u32, `locator_count × hash(32)` |
| `Headers` | 4 | `count` u32, `count × header(92)` |
| `Reject` | 5 | `code` u8, `reason_len` u16, `reason` bytes |

Header payloads use the exact canonical **92-byte** serialization
(`CanonicalHeader::serialize`).

---

## 4. Handshake

1. Requester → `Hello(local identity)`.
2. Responder → `Hello(its identity)`.
3. Requester checks `compatible_with`; on mismatch the session ends with
   `Rejected(IncompatibleIdentity(field))`.

A node always advertises the identity of **its own chain**; identity is not a
free parameter.

---

## 5. Synchronization flow (header-first)

1. **Handshake** (§4).
2. **Tip comparison:** requester → `Tip(local tip)`, responder → `Tip(its tip)`.
   The remote tip is an **untrusted hint**; if it equals the local tip, done
   (`Synced`).
3. **Request loop:** requester sends `GetHeaders{ max = batch, locator }`. The
   locator is the requester's block hashes, dense near the tip then exponentially
   spaced back to (and including) the genesis (bounded by `max_locator`).
4. **Response:** the responder finds the **highest locator hash it knows** (the
   common ancestor) and returns up to `max` contiguous headers after it. No known
   locator hash → `Reject(UnknownChain)`. (Compatible peers always share the
   genesis, so a common ancestor always exists.)
5. **Anchor + validate:** the requester checks the first returned header extends its
   tip (`prev_hash == local tip`), then appends each header via
   **`FrozenChain::append_at`** — the frozen §17 pipeline decides PoW, ASERT, MTP,
   ancestry, and recomputes chain work.
6. **Advance / continue:** a full batch triggers another request; a short or empty
   batch means the remote had nothing more → `Synced`.

Requests and responses are anchored to known chain state. A remote's claimed height
or work is never trusted; **locally recomputed chain work is authoritative.**

---

## 6. Validation boundary

The protocol never re-implements consensus. Every received header is accepted
**only** through `FrozenChain::append`/`append_at`. The p2p layer performs cheap
structural checks (framing, bounds, canonical-header parse, ascending heights,
anchor-to-tip) but delegates all consensus decisions to the frozen pipeline.

---

## 7. Fork / reorg limitation

`FrozenChain` is append-only and tracks one accepted chain. This phase synchronizes
**only** when the remote extends a locally-known header. If a returned batch builds
on a block the requester knows but which is **not** its tip, the session returns
`SyncOutcome::ForkDeferred` — a competing fork is **classified, never adopted**. A
local tip is never replaced on the basis of remote height or claimed work. **Reorg
handling is deliberately deferred to a later phase.**

---

## 8. Peer rejection / misbehaviour matrix

All faults are typed (`Rejection`), never silent:

| Condition | Result |
|---|---|
| Incompatible identity (version/id/magic/genesis/header-len) | `IncompatibleIdentity(field)` |
| Malformed / oversized / truncated / trailing / bad-CRC frame | `MalformedFrame(WireError)` |
| Unknown message type | `MalformedFrame(UnknownMessageType)` |
| Unexpected / unsolicited message | `UnexpectedMessage` / `UnsolicitedResponse` |
| Invalid PoW / difficulty / timestamp / header shape | `InvalidPow` / `InvalidDifficulty` / `InvalidTimestamp` / `InvalidHeader` |
| Non-contiguous or unanchored batch | `NonContiguousResponse` |
| Duplicate headers in a response | `MalformedFrame(DuplicateHeaders)` |
| Locator shares no ancestor | `RequestOutsideKnownChain` |
| Competing fork | `ForkDeferred` (classified, not a rejection) |
| Request budget exceeded | `ExcessiveRequests` |
| Remote explicit reject | `RemoteReject(code)` |

### Resource bounds (deterministic, per session)

`Limits { batch, max_locator, max_requests }` plus the hard protocol caps (§2).
There are no unbounded queues or allocations: header/locator counts are capped
before allocation, batches are bounded, and the request loop terminates at
`max_requests`.

---

## 9. Separation

- **From the legacy P2P (`p2p.rs`):** a different frame magic (`VFP1`), a different
  protocol id, and a distinct module. A legacy peer fails identity on `protocol_id`.
- **From future block-body / transaction propagation:** this protocol carries
  headers only. Block bodies and transactions are out of scope until a frozen
  block-body/tx model is designed (a later rung).
- **From sockets and the live node:** P99c is in-process simulation only; it opens
  no sockets and is not wired into `node.rs`.

---

## 10. Persistence boundary

The protocol core writes no files. At the simulation boundary a synchronized chain
may be persisted and reloaded through `frozen_store` (Phase 99b) to demonstrate
restart-and-resume; protocol, chain validation, and storage remain separate
concerns.
