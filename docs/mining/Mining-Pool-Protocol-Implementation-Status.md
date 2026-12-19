# Mining Pool Protocol — Implementation Status (Phase 118)

**Status:** implemented, tested, and internal-only. Not deployed, not exposed
through JSON-RPC, and not connected to any payout mechanism.

**Module:** [`src/econ_pool/`](../../src/econ_pool)
**Document version:** 1 — protocol `VPP1` version 1, accounting store `VPAC` version 1.

---

## 1. Architecture

The pool is a **distribution layer**, not consensus. It hands out Phase-114
templates, checks candidate nonces with the frozen proof-of-work hash, and pushes
a winning candidate down the same staleness-checked connection path a locally
mined block takes.

```text
 EconomicChain + Mempool          (authoritative)
         │
         ▼
 BlockTemplateBuilder             (Phase 114 — the only source of jobs)
         │  MiningTemplate ──────────────────────────────┐
         ▼                                               │ frozen
   econ_pool  ── jobs · share targets · partitions       │ header_pow_hash
         │                                               │ hash_meets_target
         ▼                                               │
   remote miners ── nonces ──► share validation ◄────────┘
                                   │
                   network-target solution
                                   ▼
            block_template::submit_template_if_current
                                   ▼
              EconomicChain::connect_block   (sole authority)
```

### Separation from consensus

No file under `src/econ_pool/` defines, relaxes, or duplicates a consensus rule.
The pool cannot make an invalid block valid: it constructs no header field of its
own, computes no target of its own, and has exactly one way to reach the chain —
`submit_template_if_current`, which is the Phase-114 function.

### Layout

| file | contents |
|------|----------|
| `protocol.rs` | framing, the 17 messages, `Credential`, `FrameReader` |
| `session.rs` | sessions, authentication, throttling, per-session bounds |
| `jobs.rs` | jobs, nonce partitioning, the bounded job table, job lifecycle |
| `shares.rs` | the share-validation pipeline and block submission |
| `accounting.rs` | exact integer work accounting and snapshots |
| `store.rs` | restart-safe accounting persistence (`VPAC`) |
| `server.rs` | the TCP listener, session threads, message dispatch |
| `client.rs` | a minimal client and the miner-side job view |
| `errors.rs` | typed errors and the stable client-visible reject codes |
| `mod.rs` | `PoolConfig`, `PoolLimits`, `Pool`, and the query APIs |

Named `econ_pool` because [`src/pool.rs`](../../src/pool.rs) is the **legacy**
account/nonce pool of the incompatible legacy stack, which this phase does not
touch.

---

## 2. Existing APIs reused

Nothing below was re-implemented:

| reused | from |
|--------|------|
| `BlockTemplateBuilder::build` | Phase 114 — the only source of jobs |
| `BlockTemplate::{mining_template, assemble, binding, target}` | Phase 114 |
| `MiningTemplate::pow_hash` → `block_validation::header_pow_hash` | frozen PoW |
| `pow_compare::hash_meets_target` | frozen integer target comparison |
| `chain_work::block_work` / `add_work` | exact share-work values |
| `block_template::mempool_fingerprint`, `TemplateBinding` | staleness key |
| `block_template::submit_template_if_current` | the only block-submission path |
| `EconomicChain::{economic_tip, genesis_hash, connect_block}` | Phase 108 |
| `Mempool` (read-only; resynchronized by the Phase-114 path) | Phase 112 |
| `econ_address::Address::decode` | payout-address validation |
| `header::CanonicalHeader::serialize` | candidate header bytes |
| `frozen_net`/`body_net` transport shape (accept loop, caps, timeouts) | Phase 111 |
| `econ_wallet_store::WalletLock` shape | the accounting directory lock |
| `econ_explorer::store` shape (magic, version, digest, atomic write) | Phase 117 |

**No additive interface was required.** `TemplateConfig` already accepts a
decoded locking identity (`payout_pkh` + `payout_output_type`), so the pool
supplies a payout destination without a wallet and without touching address or
authorization semantics.

---

## 3. Transport

Real TCP. One accept thread; one thread per live session, bounded by
`max_sessions`, so no remote peer can cause unbounded thread creation.

- **frame bound** — 64 KiB, checked from the fixed 12-byte prefix *before* any
  allocation;
- **read timeout** — `poll_interval` (250 ms default). A timeout is not an error:
  `FrameReader` keeps the partial frame and reports idle, so a partial frame is a
  normal state rather than corruption;
- **write timeout** — `io_timeout` (30 s default);
- **handshake bound** — `handshake_timeout` (30 s default);
- **idle bound** — `idle_timeout` (300 s default);
- **rate bound** — `max_requests_per_window` per `rate_window`;
- **connection caps** — global, per address, and per worker;
- **EOF, partial frames, malformed frames, unknown message kinds, and
  unsupported protocol versions** each produce a distinct typed error;
- **shutdown** — the flag is set, every registered socket is force-closed so a
  blocked read returns at once, then the accept thread and every session thread
  are joined.

Each idle tick is where a session flushes server pushes, refreshes jobs, enforces
deadlines, and observes shutdown — which is why one thread per session suffices
and why no unbounded inbound queue exists.

**The Phase-116 JSON-RPC surface is not reachable through this listener.** The
pool speaks one protocol on one port, with six client verbs.

---

## 4. Protocol version and framing

Frame magic `VPP1`, version 1 — distinct from the header (`VFP1`) and body
(`VBP1`) families, so a pool frame can never be mistaken for one.

```text
magic   [4]  "VPP1"
version u16  = 1        (little-endian)
kind    u16             (little-endian)
length  u32             (little-endian, payload bytes)
payload [length]
```

Every integer is little-endian; every hash and target is 32 bytes big-endian (the
orientation consensus uses). There is no optional field, no variable-length
integer, and no map, so encoding is canonical: `decode(encode(m)) == m` for every
message and `encode(decode(b)) == b` for every byte string that decodes.

### This is not Stratum

No Stratum compatibility is claimed, offered, or implied. A partially compatible
dialect would be worse than none, because a miner could connect and then silently
mis-mine. **Future decision:** if Stratum support is ever wanted, it belongs in a
separate adapter that speaks a documented Stratum version completely, translating
into these same internal APIs; the native protocol stays the reference.

---

## 5. Message table

| kind | direction | message | payload |
|-----:|-----------|---------|---------|
| 1 | C→S | `Hello` | `agent` (≤128 B), `capabilities` u32 |
| 2 | C→S | `AuthorizeWorker` | `worker` (≤128 B), `credential` (≤64 B) |
| 3 | C→S | `Subscribe` | — |
| 4 | C→S | `SubmitShare` | `job_id` u64, `partition` u32, `nonce` u64 |
| 5 | C→S | `Ping` | `token` u64 |
| 6 | C→S | `Disconnect` | `reason` (≤128 B) |
| 101 | S→C | `HelloAck` | `server_version` u16, `capabilities` u32, `network` u8, `chain_id` u32, `session_id` u64 |
| 102 | S→C | `AuthorizationResult` | `authorized` bool, `code` u16, `message` |
| 103 | S→C | `SubscriptionResult` | `partition` u32, `partitions` u32, `nonce_start` u64, `nonce_end` u64, `share_target` [32] |
| 104 | S→C | `NewMiningJob` | `job_id`, `generation`, `height`, `prev_hash` [32], `parent_height`, `merkle_root` [32], `timestamp`, `nbits`, `network_target` [32], `share_target` [32], `nonce_start`, `nonce_end`, `created_at`, `clean_jobs` |
| 105 | S→C | `SetShareTarget` | `share_target` [32] |
| 106 | S→C | `ShareAccepted` | `job_id`, `nonce`, `accepted` u64, `work` [32] |
| 107 | S→C | `ShareRejected` | `job_id`, `nonce`, `code` u16, `message` |
| 108 | S→C | `BlockAccepted` | `job_id`, `height`, `hash` [32] |
| 109 | S→C | `BlockRejected` | `job_id`, `code` u16, `message` |
| 110 | S→C | `Pong` | `token` u64 |
| 111 | S→C | `ServerNotice` | `code` u16, `message` |

A server-only kind arriving from a client is a protocol violation and closes the
session. `message` is always the fixed phrase of the stable code — never an
internal error rendering.

---

## 6. Authentication

Two equivalent sources of truth, both compared in constant time:

- **configured credentials** — an explicit per-worker secret;
- **derived tokens** — `BLAKE3-keyed(pool_key, "Veltris/pool-worker-token/1" ‖
  worker)`, so an operator can issue per-worker tokens without storing a table.
  This is a keyed MAC from the same BLAKE3 the rest of the node uses; **no
  password encryption is invented**, and no custom cryptography is introduced.

Rules:

- authorization is required **before** a job is delivered or a share accepted;
- worker names are canonicalized (trim, lowercase, `[a-z0-9._-]`, ≤32 bytes) so
  the same rig always accrues to the same record;
- a failure never distinguishes "unknown worker" from "wrong secret";
- failures are counted per address; at `max_auth_failures` the address is blocked
  for `auth_backoff`, and even a correct credential is refused while blocked;
- **duplicate-session policy:** several sessions may share one worker name — a
  farm has many rigs — up to `max_sessions_per_worker`. Each session gets its own
  partition; accounting aggregates by worker name and counts sessions. Beyond the
  bound, authorization is refused with `DuplicateSession` and the session closes;
- credentials are wrapped in `Credential`: redacted in `Debug`, zeroized on drop,
  never logged, never returned, never persisted.

### TLS — deferred, and what that means

**There is no TLS in this phase.** Credentials therefore cross the wire in the
clear. The protocol is suitable **only for a trusted or private test network, or
behind a secure tunnel (TLS terminator, WireGuard, SSH).** It must not be exposed
on a public interface as it stands.

---

## 7. Job lifecycle and binding

A job is an **immutable** cut of the current template. It carries: job id, session,
generation, template binding, parent hash and height, candidate height, Merkle
root, timestamp, `nBits`, network target, share target, nonce partition, creation
time, and the `MiningTemplate` needed to hash.

A miner cannot choose the parent, the Merkle root, the timestamp, `nBits`, the
transactions, the coinbase, the payout, or the network target. The only
miner-chosen value in the entire protocol is a 64-bit nonce.

### Invalidation

The template is rebuilt when `TemplateBinding` changes — that is, on:

- a new economic tip (a block connected anywhere);
- a mempool change (the fingerprint moves);
- a reorganization (the tip hash changes);

and every outstanding job is explicitly retired on:

- a payout-address change (work already handed out pays the old address);
- a share-target change;
- an operator refresh.

A job whose binding no longer matches current state is **stale**. Stale jobs are
not retired on sight — they stay classifiable, so a late share is reported as
`Stale` rather than as `UnknownJob`. `clean_jobs` is set on a new job when the
*parent* moved, telling miners to abandon outstanding work.

---

## 8. Nonce partitioning

The canonical 92-byte header is **not** extended. There is no extra nonce and no
coinbase mutation. With `count` partitions, partition `i` owns

```text
span  = 2^64 / count           (integer division)
start = i * span
end   = start + span - 1       (the last partition ends at u64::MAX)
```

so the ranges are disjoint and cover the whole nonce space. Two miners on the same
generation receive the *identical* Merkle root and differ only in their range. A
nonce outside the session's range is rejected, so one miner cannot reach into
another's work. Partitions are assigned lowest-free-first (deterministic) and
released when a session closes.

---

## 9. Share-target model

The network target is frozen and comes from the template. The pool may assign an
easier share target, computed with comparisons only — no multiplication, no
division, so overflow is impossible:

1. **safety floor** — never easier than `max_share_target` (a configured floor on
   share difficulty); a configured target easier than this is clamped to it;
2. **never harder than the network** — a share target below the network target
   would make shares rarer than blocks, so it is clamped up.

Rule 2 wins, so an unusually easy network target simply makes every share a block
candidate rather than producing an incoherent target. The share target is explicit
in every `SubscriptionResult` and every `NewMiningJob`.

Difficulty is a **fixed configured share target** in this phase. Variable
difficulty is deferred. Difficulty *ratios* are display-only; validity is always
the frozen integer comparison.

---

## 10. Share validation

Ordered gate, in `shares.rs`:

1. the server is running;
2. the session exists, is authorized, and is subscribed;
3. the echoed partition is the session's own;
4. the job exists **and belongs to that session**;
5. the job has not outlived its lifetime;
6. the job's template still describes the current chain and mempool;
7. the nonce lies inside the session's assigned partition;
8. `(job, nonce)` has not been submitted before — **before** any credit, and
   before the hash is computed, so a replay costs the server nothing;
9. the candidate header is rebuilt from the job and hashed with the **frozen**
   `header_pow_hash`;
10. the digest is compared against the assigned share target with the frozen
    integer comparison;
11. the share is credited its exact integer work;
12. if the digest also meets the **network** target, the block is assembled from
    the same template and submitted.

A miner-supplied hash or target is never accepted, because the protocol has no
field to supply one in. A miner cannot submit a serialized block at all.

### Network block submission

`BlockTemplate::assemble` re-verifies the nonce against the network target, then
`submit_template_if_current` checks staleness once more and calls
`EconomicChain::connect_block`, which resynchronizes the mempool through the
existing API. A stale solution never reaches step 12, so it can never move the
chain. If the chain refuses the block, the **share still counts** — the miner did
the work — and the refusal is recorded as a non-accepted solution.

---

## 11. Duplicate detection

Keyed by `(job id, nonce)` — the partition is implied, because a job belongs to
exactly one session and therefore to exactly one partition. Bounds:

- at most `max_nonces_per_job` nonces remembered per job;
- at the bound, further submissions for that job are a resource limit, not more
  memory;
- retiring a job releases its nonce memory; the job table itself evicts the
  lowest (oldest) id beyond `max_jobs`.

**Restart behaviour:** neither jobs nor nonce memory is persisted, and job ids
restart from 1 with an empty table — so every pre-restart job id is unknown and no
old share can be replayed into a second credit. A rejected nonce is remembered
too, so a losing nonce cannot be resubmitted either.

---

## 12. Accounting model

Exact integers only. A share is credited `W(share_target) = floor(2^256 /
(share_target + 1))` from `chain_work::block_work` — the same function consensus
uses. No floating-point value is ever stored, summed, or compared.

Tracked per worker: accepted, rejected, rejected-by-reason (all 20 classes),
stale, duplicate, blocks found, accumulated work, last share time, first seen,
session count. Pool-wide: submissions, accepted, rejected, stale, duplicate,
blocks found, blocks rejected, total work. Also per-job totals (ephemeral) and a
bounded list of block solutions.

At the worker bound a **new** name is refused rather than evicting an existing
record: dropping a record would silently erase credited work.

`Pool::snapshot` produces a proportional view — per worker, exact work plus a
parts-per-million share computed by integer division only (scale by 2²⁰, divide,
convert). Every snapshot carries the fixed note:

> accounting only: contributed work, not an owed or transmitted payment

**This phase constructs no payout transaction and sends nothing.** The wallet is
not linked into the pool layer at all.

---

## 13. Persistence

`VPAC` version 1, separate from the chain, body, wallet, and explorer stores.

```text
magic[4] "VPAC" ‖ version u32 ‖ network u8 ‖ reserved[3] ‖ chain_id u32
genesis[32] ‖ started u64
totals: submissions ‖ accepted ‖ rejected ‖ stale ‖ duplicate
        ‖ blocks_found ‖ blocks_rejected ‖ work[32]
workers u32, then per worker (ascending by name):
        name ‖ accepted ‖ rejected ‖ by_reason[20] ‖ stale ‖ duplicate
        ‖ blocks_found ‖ work[32] ‖ last_share ‖ first_seen ‖ sessions
blocks  u32, then per solution:
        height ‖ hash[32] ‖ worker ‖ job_id ‖ nonce ‖ found_at ‖ accepted
digest[32] BLAKE3("Veltris/pool-accounting/1" ‖ everything above)
```

- canonical ordering (a `BTreeMap` by worker name), so identical ledgers produce
  identical bytes and identical commitments;
- integrity verified **before** any field is interpreted;
- atomic write: temp + `fsync` + rename + directory `fsync`;
- a directory lock (`.lock`) mirroring the wallet store's;
- distinct errors for corruption, unsupported version, wrong network, wrong
  chain, and lock contention;
- **no credential is stored** — authentication is configuration, not accounting;
- live sessions are not stored: a session is a socket, and after a restart
  sessions come back disconnected and the job table starts empty.

The reject-reason ordering is part of this format and must never be reordered.

---

## 14. Payout identity

Configured as an address string, validated through `econ_address` and required to
match the pool's network. **No private key is required or held** — a payout
address is a locking identity. The template coinbase pays exactly the configured
`pkh` and output type, which the tests confirm on a real mined block. Changing the
address invalidates every active job. The address appears in the safe status
output (it is public by nature).

---

## 15. Resource limits

| bound | default | testing |
|-------|---------|---------|
| frame bytes | 65 536 | — |
| concurrent sessions | 256 | 8 |
| sessions per address | 32 | 4 |
| sessions per worker | 16 | 2 |
| jobs retained | 4 096 | 16 |
| nonces per job | 4 096 | 8 |
| workers tracked | 1 024 | 8 |
| block records | 256 | 8 |
| throttled addresses | 1 024 | 8 |
| auth failures / backoff | 5 / 60 s | 3 / 30 s |
| requests per window | 600 / 60 s | 50 / 10 s |
| worker-name length | 32 | — |
| credential bytes | 64 | — |
| outbound queue | 32 | 4 |
| job lifetime | 600 s | 60 s |
| idle timeout | 300 s | 30 s |
| handshake timeout | 30 s | 5 s |
| I/O timeout | 30 s | 3 s |
| poll interval | 250 ms | 50 ms |

Every structure a remote peer can influence is a `BTreeMap`/`BTreeSet`/`Vec` under
one of these bounds, with deterministic eviction (lowest id, least-recently-seen
address) and deterministic tie-breaking. Over-cap connections are refused in the
accept loop **without spawning a thread**.

---

## 16. Security properties (all covered by tests)

- credentials never appear in `Debug`, in an error, in a client response, or in
  persistence;
- no private wallet material is loaded — the wallet is not a dependency of this
  module;
- a miner cannot control the network target, `nBits`, the parent hash, the Merkle
  root, the timestamp, the transactions, the coinbase, or the payout;
- a miner cannot submit an arbitrary block, and cannot assert a hash or a target;
- malformed, oversized, foreign-magic, wrong-version, and server-only traffic are
  each refused with a stable code, and none panics a worker;
- one client cannot grow server memory without bound;
- shutdown cannot hang on a blocked read or write.

---

## 17. Tests

**57 tests** in `src/econ_pool/tests.rs`.

- **protocol (5):** round-trip and canonical re-encoding of all 17 messages; the
  frame-length bound before allocation (bad magic, bad version, oversized, short
  prefix, truncated payload, trailing bytes, unknown kind); oversized strings and
  credentials; credential redaction and constant-time comparison; the frame
  reader reassembling one-byte-at-a-time input with a bounded buffer.
- **partitioning (1):** disjointness and full coverage at six partition counts,
  membership, and impossible arguments.
- **positive (11):** handshake → authorize → subscribe → job; jobs identical to a
  direct Phase-114 build; two workers sharing a template identity but not a
  partition; a share credited exact integer work; a network solution connecting
  through the existing path; the payout address in the coinbase; the share-target
  rule; job replacement on a new block, on a mempool change, and on a
  reorganization; operator changes invalidating jobs; deterministic status,
  session, job, and snapshot views.
- **negative (11):** unauthorized job and share; bad credentials and the auth
  throttle (including a correct credential refused while blocked); worker-name
  canonicalization and bounds; the duplicate-session policy; unknown vs expired vs
  stale jobs; a stale solution leaving the chain untouched; a duplicate share
  never credited twice; a nonce outside the partition and a nonce below target; no
  way to supply a hash, a target, or a block; invalid and wrong-network payout
  addresses; every remote-driven bound (sessions, per-address, partitions, jobs,
  nonces, rate window, outbound queue, worker table); handshake and idle
  deadlines; a stopping pool refusing everything.
- **store (7):** round trip and canonical encoding; **every truncation prefix**
  rejected; bad magic, unsupported version, a flipped bit anywhere, and trailing
  bytes each distinguished; foreign network and foreign chain refused; exclusive
  lock; no credential in the file; restart keeping totals while forgetting
  sessions and jobs.
- **property (6):** identical state → identical encoding and commitment; session
  ordering not changing aggregate accounting (two pools, opposite order,
  byte-identical ledgers); identical template and nonce → identical proof of work
  (matching the frozen function directly); every accepted share satisfying its
  assigned target while rejections add no work; job invalidation following the
  binding exactly; integer, monotone `share_ppm`.
- **transport (6):** full handshake, share, duplicate, and block over real TCP;
  malformed, oversized, wrong-version, and server-only frames; unauthenticated
  clients; the session cap; shutdown with a blocked client; the handshake
  deadline; a server restart not resurrecting jobs or sessions.
- **integration (3):** a pool-mined block byte-identical to direct Phase-114
  assembly; the explorer indexing a pool-mined block with no special handling; the
  wallet updating through its normal connect path.
- **regression (3):** frozen constants and the stable reject-code table; rejected
  work never touching the chain, the mempool, or the accounting; the dispatcher
  never leaking internal detail to a client.

---

## 18. Known limitations

1. **No TLS.** Credentials cross the wire in the clear; private or tunnelled
   networks only (§6).
2. **Fixed share difficulty.** Variable difficulty ("vardiff") is deferred; it
   would need its own determinism argument and tests.
3. **One thread per session.** Fine to the low hundreds of miners; a large public
   pool wants an event loop.
4. **Jobs are per session.** Simple and safe, but it means `max_jobs` is consumed
   proportionally to session count.
5. **Server pushes ride on the next interaction or the next poll tick.** Job
   delivery latency is bounded by `poll_interval`, not instant.
6. **Accounting is whole-file.** The ledger is rewritten on each save; fine for
   thousands of workers, not for millions.
7. **Per-job totals are ephemeral** — keyed by job id, which is deliberately not
   persisted.
8. **At the worker bound, new names are not tracked** (existing records are never
   evicted). An operator should size `max_workers` above the expected fleet.
9. **The accept loop polls** at 10 ms rather than using a readiness API.
10. **Windows-validated only.** The Linux path is standard `std::net` but has not
    been exercised here.

---

## 19. Deferred payout engine

This phase deliberately stops at **accounting**. A payout engine would consume
`AccountingSnapshot` (exact integer work per worker) and would need, at minimum:
a payout scheme decision (PPLNS, PPS, proportional), a maturity policy tied to
`COINBASE_MATURITY`, a fee policy, a minimum-payment threshold, a wallet with the
pool's spending key, batching, and an audit trail. **None of it exists, and no
transaction is ever constructed or sent by this phase.**

---

## 20. Not begun

Automatic payouts, a pool frontend, a REST API, exposure through JSON-RPC, a GUI
miner, a mobile wallet, a public testnet, and mainnet.
