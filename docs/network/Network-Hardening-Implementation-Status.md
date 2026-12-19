# Network & Service Hardening — Implementation Status (Phase 119)

**Status:** implemented and tested. Opt-in per listener; nothing is enabled by
default, and no consensus, protocol, or service semantics changed.

> **Note (2026-10-02):** "opt-in" and "nothing enabled by default" describe this
> library as Phase 119 delivered it: each service keeps its unhardened `bind`. The
> shipped `veltris-node` opts every listener in and enables
> hardening by default, so its accept rate limit is on unless an operator widens
> it — see [Mainnet-Criteria](../Mainnet-Criteria.md) M-15.

**Module:** [`src/net_hardening/`](../../src/net_hardening)
**Wired into:** frozen headers, block bodies, transaction relay, JSON-RPC, mining pool.

---

## 1. Architecture

Hardening decides **one thing**: whether a connection or request is allowed to
exist. Everything past that point is the service's own, unchanged, code.

```text
   inbound socket
        │
        ▼
  Hardening::admit  ── shutting down? banned? throttled? capped?
        │  ConnectionGuard (RAII: releases the slot on any exit path)
        ▼
  the service's existing handler   ← untouched
        │
        ▼
  Hardening::note_offence / counters   ← observation only
```

### Additive by construction

Every service keeps its original `bind` **exactly as it was**. Hardening arrives
through a new constructor:

| service | unchanged | hardened |
|---------|-----------|----------|
| frozen headers | `FrozenServer::bind` / `bind_with_identity` | `FrozenServer::bind_hardened` |
| block bodies | `BodyNetService::bind` | `BodyNetService::bind_hardened` |
| transaction relay | `TxRelayService::bind` | `TxRelayService::bind_hardened` |
| JSON-RPC | `RpcServer::bind` | `RpcServer::bind_hardened` |
| mining pool | `PoolServer::bind` | `PoolServer::bind_hardened` |

A service built the old way behaves byte-for-byte as before. That is what makes
the existing suites — body sync 22, relay 15+18, RPC 41, pool 57, frozen headers
22+25 — a **regression proof** rather than a hope: they all still pass unchanged,
against unchanged constructors.

### Layout

| file | contents |
|------|----------|
| `limits.rs` | every bound, in one structure, validated once |
| `buckets.rs` | the deterministic integer token bucket |
| `reputation.rs` | peer scoring and **temporary** bans (nothing persisted) |
| `gate.rs` | the admission decision, its errors, and the RAII guard |
| `counters.rs` | observability |
| `shutdown.rs` | stop → close → drain → join |
| `logging.rs` | structured records that cannot carry a secret |
| `mod.rs` | `Hardening`, `ServiceKind`, snapshots, the shared release helper |

---

## 2. APIs reused

Nothing was re-implemented. The layer is `std` only — no new dependency — and it
reuses the repository's existing conventions rather than inventing new ones:

- the accept-loop, connection-cap, and timeout shape of `frozen_net`/`body_net`/
  `tx_net` (the hardened path slots into the loop these already had);
- `tiny_http::Request::remote_addr` for the RPC peer address;
- the pool's own `RejectReason` vocabulary, so a refused pool connection is
  reported with a stable pool code rather than a new one;
- the `NetLimits` split between socket-level and protocol-level bounds;
- `BTreeMap`/`BTreeSet` keyed by canonical identity for deterministic iteration
  and eviction, as every other deterministic module in the tree does.

---

## 3. Connection limits

Enforced in [`Hardening::admit`], in this order — cheapest and most conclusive
first:

1. **shutting down** — nothing new is admitted, ever;
2. **banned** — a peer serving a temporary ban costs one map lookup;
3. **accept throttle** — a flood is refused before it can consume a slot, so a
   burst cannot evict established peers;
4. **global cap** — the service's total exposure;
5. **per-address cap** — one peer cannot occupy the whole service.

A refused connection **never reaches a thread**: it is closed in the accept loop.

Success returns a `ConnectionGuard`, which *is* the accounting: it holds the
global and per-address slots and releases both on drop. A handler that returns
early, errors, or **panics** cannot leak a slot, and there is no manual decrement
for a caller to forget. (Tested with a deliberately panicking handler.)

| bound | default | testing |
|-------|--------:|--------:|
| max connections | 128 | 8 |
| max connections per address | 8 | 2 |
| accept burst / rate | 64 / 32 per s | 8 / 4 per s |
| handshake timeout | 30 s | 2 s |
| idle timeout | 300 s | 5 s |
| read / write timeout | 30 s | 2 s |

---

## 4. Rate limiting

A deterministic token bucket, per address, for requests; a second one, global,
for accepts.

- **integers only** — the bucket holds *milli-tokens*, so "3 tokens per second"
  over 7 ms is exact rather than rounded away, and no floating point is involved
  anywhere;
- **the clock is an argument**, never read inside — the same `(cost, now_ms)`
  sequence always produces the same accept/reject sequence, on any machine;
- **a backwards clock never mints tokens** (elapsed clamps to zero) while the
  reference still advances, so one glitch cannot strand a bucket;
- a refusal carries a **usable** `retry_after_ms`, rounded up, never zero — a
  client is never invited into a hot retry loop;
- a cost larger than the bucket can ever hold is refused without draining it.

| bound | default | testing |
|-------|--------:|--------:|
| request burst | 240 | 4 |
| requests per second | 60 | 2 |

The per-address bucket table is bounded by `max_tracked_peers` with deterministic
eviction (the least recently active bucket first, ties by address).

---

## 5. Peer scoring

Deliberately simple, and deliberately forgetful.

| offence | points | | offence | points |
|---------|-------:|---|---------|-------:|
| oversized packet | 25 | | rate abuse | 10 |
| malformed packet | 20 | | spam | 10 |
| protocol mismatch | 20 | | timeout | 5 |
| invalid ordering | 15 | | abrupt disconnect | 3 |
| duplicate handshake | 15 | | | |

Structural violations cost more than operational ones, because a timeout is often
the network's fault and a malformed frame never is.

- points **decay** at `score_decay_per_sec`, so a peer that stops misbehaving
  recovers on its own — no operator action, no allowlist;
- crossing `ban_threshold` buys a **temporary** ban and nothing more; the score is
  spent on the ban, so serving it genuinely clears the slate;
- the table is bounded, and eviction **never removes a currently-banned peer while
  an unbanned one is available** — a flood of fresh addresses cannot buy a
  misbehaving peer its way back in;
- **nothing is persisted.** There is no peer database, so a restart forgives
  everyone. That is the intended property: a scoring bug can cost at most one ban
  duration, never a permanent partition of the network.

Offences are fed from classifications the services already produce — the frame
error each transport already distinguishes (oversized / malformed / timeout) and,
for the pool, the reject reason its dispatcher already computed. **No new
classification was invented, and no connection outcome changed**: a connection
that used to end still ends, identically; it is now also scored.

---

## 6. Shutdown

The hard part is not the flag — it is the worker parked in a blocking read that
will not look at the flag until a byte arrives. Waiting on that join is how
servers hang forever. So the order is:

1. set the flag, so nothing new is admitted;
2. **force every registered socket closed**, which makes every blocked read return
   immediately instead of waiting out its timeout;
3. wait, bounded by `drain_deadline`, for the connection gauge to reach zero;
4. join the workers, **recording** — never propagating — a panic.

Step 2 is what makes step 4 safe. A worker wedged somewhere other than a socket is
reported through `JoinReport { joined, panicked, sockets_closed, drained,
elapsed_ms }` rather than hanging the caller silently.

Each hardened service registers its accepted sockets and force-closes them in
`stop()`. Tests assert a hardened service with a client parked mid-read shuts down
in well under its read timeout.

---

## 7. Observability

One counter set per listener, incremented **on the decision path itself**, so a
counter can never disagree with what the gate did:

`active_connections` · `peak_connections` · `accepted_connections` ·
`closed_connections` · `rejected_connections` · `rejected_capacity` ·
`rejected_per_ip` · `rejected_throttled` · `rejected_banned` ·
`rejected_shutdown` · `requests_admitted` · `requests_rate_limited` ·
`dropped_requests` · `queue_rejections` · `malformed_packets` ·
`oversized_packets` · `protocol_mismatches` · `handshake_timeouts` ·
`idle_timeouts` · `peer_timeouts` · `bans_issued` · `active_workers`

`Hardening::snapshot` adds tracked peers, banned peers, distinct connected
addresses, available accept tokens, and the shutdown flag. Gauges use saturating
decrements: a double release can never wrap one to `u64::MAX`.

Everything is **internal** — read through `service.hardening()`. Nothing is
exposed over a socket by this phase.

---

## 8. Resource limits and memory safety

Every structure a remote peer can influence is bounded, with deterministic
eviction:

| structure | bound | eviction |
|-----------|-------|----------|
| per-address connection counts | `max_connections_per_ip`, key removed at zero | n/a |
| request buckets | `max_tracked_peers` | most tokens (least recently active), ties by address |
| reputation records | `max_tracked_peers` | lowest live score, ties by address, **never a banned peer** |
| registered sockets | one per live connection, unregistered on exit | n/a |
| threads | one per admitted connection, bounded by `max_connections` | n/a |
| queues | `allow_queue(depth)` against `max_queue_depth` | caller refuses the push |
| workers | `allow_worker()` against `max_workers` | caller declines to start |
| message buffers | `allow_message(declared)` against `max_message_bytes`, checked **before** allocation | n/a |

There is no unbounded `Vec`, `HashMap`, `BTreeMap`, channel, thread, or task that
remote input can grow.

---

## 9. Malformed input

Each transport already rejected truncated frames, oversized frames, invalid
lengths (bounded before allocation), and protocol mismatches. Phase 119 does not
change any of those decisions — it **classifies** them, counts them, and scores
them. Invalid message ordering and duplicate handshakes are scored from the pool's
existing `NotSubscribed`/`Unauthorized` classifications.

---

## 10. Logging

The safest way to guarantee a log never prints a private key, a credential, or a
path is to make it **structurally impossible**: every field of a `LogEvent` is an
enum, an integer, or an IP address. There is no free-text field, so there is
nothing for a secret to travel in.

```text
service=mining_pool event=connection_rejected peer=10.0.0.7 reason=per_ip_cap value=3
```

`sanitize` exists for the one case structure cannot cover — outside text that must
be echoed. It strips path separators, drive-letter colons, quotes, `=`, `%`,
control characters, and any unbroken token longer than 24 characters (which is
what a key or a token looks like), then truncates to 96 characters.

Admission reasons are fixed `&'static str` labels, so a rejection reported to a
client or a log can never carry peer-supplied text.

---

## 11. Per-service notes

**Frozen headers, block bodies, transaction relay** — the gate runs in the accept
loop, before the service's own connection cap. Frame-error classes are scored.
The protocol, the responder, the download manager, and the sync algorithm are
untouched.

**Mining pool** — the gate runs before the pool's session cap, so a flood or a
banned peer never consumes a session slot. A refused connection is told through
the pool's own `ServerNotice` with a stable existing code. Malformed frames and
server-only messages are scored.

**JSON-RPC** — HTTP is request-scoped rather than session-scoped, so the limit is
applied **per request**. An over-limit request is answered with **HTTP 429 and an
empty body**, and the dispatcher is never entered. It is deliberately *not* a
JSON-RPC error object: inventing one would be a protocol change. Every request
that *is* served takes exactly the path it took before, and returns a byte-
identical answer (asserted by a test that compares two responses and then the
429).

---

## 12. Tests

**39 tests** in `src/net_hardening/tests.rs`.

- **token bucket (4):** burst then throttle; deterministic refill and capacity
  ceiling; a backwards clock minting nothing; a cost beyond capacity refused
  without draining.
- **reputation (5):** offences accumulating into a temporary ban that expires on
  its own; decay letting a peer recover; the table bounded with a banned peer
  surviving an eviction flood and eviction deterministic across runs; nothing
  persisted; penalties ordered by deliberateness.
- **limits (1):** validation naming each nonsense case, and a context refusing to
  be built from invalid limits.
- **the gate (8):** global cap; per-address cap; accept throttle refusing a flood
  and lifting with time; a banned peer refused; a stopping service admitting
  nothing; the guard releasing on drop, on explicit release, and **through a
  panicking handler**; per-address request limiting; queues, workers, and message
  sizes bounded; the bucket table bounded.
- **counters (2):** counters agreeing with the decisions that produced them, a
  double release not wrapping the gauge, and every counter reachable.
- **shutdown (3):** close-drain-join completing well inside the read timeout with
  a worker parked in a blocking read; a panicking worker recorded not propagated;
  an undrained gauge reported rather than hanging.
- **logging (2):** structured rendering for every service and event kind;
  `sanitize` stripping paths, credentials, long tokens, and control characters.
- **determinism (2):** the same decision sequence reproduced exactly (and pinning
  the documented check order); every `AdmitError` carrying a fixed reason and a
  usable retry.
- **service wiring (10):** per-address caps enforced live over TCP on the relay,
  frozen headers, block bodies, and the pool; a pool flood refused and counted;
  malformed pool traffic scored into a ban and then refused at admission; RPC rate
  limiting with a byte-identical answer inside the burst and 429 outside it;
  hardened shutdown with a blocked client; **and two "exactly as before" tests**
  proving the unhardened constructors gained no gate.
- **regression (2):** no protocol or consensus constant changed and serialization
  still round-trips; the shared release helper idempotent.

---

## 13. Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` **14 warnings, the
pre-existing set** (none in `net_hardening`) · debug **1075 lib pass / 0 fail**
plus every integration target · release **1075 lib pass / 0 fail** · release build
clean · `git diff --check` clean.

The release battery's one failure was the **known legacy `stress` flake**,
captured: `only 6/10 wallets reached the required confirmed balance … within 30s`
at `stress.rs:922` — the loopback-timeout manifestation. **Rerun in isolation →
PASS.** Legacy code was not altered.

---

## 14. Known limitations

1. **Opt-in, not default.** Every service still binds unhardened unless a caller
   passes a context. That is what keeps the phase additive, but it also means a
   deployment must choose to harden.
2. **No node-level wiring.** No binary constructs a `Hardening` yet; the
   configuration surface (flags, TOML) is not built.
3. **Per-address, not per-subnet.** A single attacker with many addresses is
   bounded only by the global cap. There is no `/24` grouping and no allowlist.
4. **RPC hardening is per request, not per connection.** HTTP keep-alive means
   connection counts are not meaningful there, so `active_connections` stays zero
   for a hardened RPC server; `requests_admitted` is the useful gauge.
5. **`Hardening::admit` takes one mutex.** Fine to the low thousands of accepts
   per second; a very hot listener would want sharding.
6. **The accept loops still poll** at 20 ms rather than using a readiness API.
7. **Reputation is per service.** Two listeners do not share what they learned
   about a peer.
8. **No TLS anywhere**, and no authentication for RPC. Hardening bounds abuse; it
   does not add confidentiality or identity. RPC must still be bound to loopback.
9. **Handshake and idle deadlines** are enforced by the services that already had
   them (the pool); the frame-driven transports still rely on their socket
   timeouts.
10. **Windows-validated only.** The paths are plain `std::net`, but Linux has not
    been exercised here.

---

## 15. Remaining work

Node-level configuration and wiring, exposing counters through an operator
surface, per-subnet grouping, sharding the gate, RPC authentication and TLS, and
sharing reputation between listeners.

**Not begun:** public testnet, mainnet, GUI, mobile wallet, automatic payouts.
