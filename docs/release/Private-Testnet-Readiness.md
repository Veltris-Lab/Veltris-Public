# Private Testnet Readiness — Phase 120

**Verdict: GO for a closed private economic testnet. NO-GO for a public testnet
or mainnet.**

This is an engineering validation phase, not a feature phase. No blockchain
behaviour was added or changed. What follows is what was audited, what was
proved, what was found, and what an operator must know before running the network.

**Audited at:** `db75bed` (Phase 119) → this commit.

---

## 1. Architecture

Veltris carries **two independent stacks** in one repository:

| stack | modules | status |
|-------|---------|--------|
| **economic (frozen)** | `frozen_*`, `econ_*`, `block_*`, `utxo`, `authorization`, `asert`, `net_hardening`, `tx_*`, `body_*` | the subject of this validation |
| **legacy (account/nonce)** | `chain`, `mempool`, `wallet`, `rpc`, `explorer`, `pool`, `p2p`, `miner`, `node` | present, incompatible, **not** part of the testnet |

The two are not interoperable and never share a code path. Every `econ_*` name
exists because a legacy module already owns the plain name. **The private testnet
runs the economic stack only.**

### The economic stack

```text
                     EconomicChain  (the only source of truth)
         ┌───────────────┬──────────┴───────┬───────────────┐
         ▼               ▼                  ▼               ▼
      Wallet         Explorer            Mempool          JSON-RPC
    (rescan /       (rebuild /         (update_chain)     (wrapper)
  sync_from_state)   sync_to_chain)          │
         │               │                   ▼
         │               │          BlockTemplateBuilder
         │               │                   ▼
         │               │              Mining pool ── net_hardening
         └───────────────┴───────────────────┴─── all derived, all rebuildable
```

**Every box below the chain is a derived view.** None of them is authoritative,
and each can be deleted and reproduced from the chain alone. That single property
is what this phase set out to verify, and it is verified in code:

- `Wallet::verify_against_chain` — the wallet's cached coins equal the chain's;
- `econ_explorer::rebuild::verify_against_chain` — the index's tip, live outputs,
  and issuance equal the chain's;
- `EconomicChain::verify_replay` — the persisted economic state equals a full
  replay from genesis;
- the mempool re-validates every retained transaction on any chain event;
- JSON-RPC holds no state of its own at all.

---

## 2. Validated subsystems

Each row was exercised by the Phase-120 cross-system suite
(`tests/private_testnet_readiness.rs`, 29 tests) on top of the subsystem suites.

| subsystem | validated | result |
|-----------|-----------|--------|
| **Consensus** | deterministic progression across two independent nodes; **5 restart cycles** reproducing tip, UTXO commitment and index commitment exactly; reorganization convergence surviving a restart; an over-claiming coinbase leaving tip, commitment and body count untouched | pass |
| **Wallet** | 3 open/derive/close cycles landing on identical balances; rescan vs incremental vs `sync_from_chain_state` agreement; disconnect→reconnect exactness; reorg re-derivation; coinbase maturity refusing to select an immature coin | pass |
| **Explorer** | **3 independent rebuilds at every height** equal to the incrementally maintained index; reorg convergence; save → chain restart → reload identical; statistics equal to the chain (supply, UTXO count and value, block count) and address balances summing to the live value | pass |
| **JSON-RPC** | identical answers across two nodes over the same directory; **320 concurrent calls across 8 threads** all answered, state unmoved; 14 hostile inputs (empty, truncated JSON, wrong version, unknown method, bad params, a 100 KB body) never panicking and never moving the node; 3 shutdown cycles with a live client | pass |
| **Mining pool** | **3 accounting restart cycles** with no double credit and a byte-exact ledger round-trip; stale and duplicate shares refused with the chain unmoved; **3 concurrent miners on one generation producing exactly one block**; payout identity in the coinbase and in the rebuilt index; 3 shutdown cycles with live clients | pass |
| **Networking** | 80 connect/drop cycles across 4 threads leaving the listener serving; 5 classes of hostile traffic (garbage, HTTP, impossible length, truncated frame) with the server still answering a well-formed ping afterwards; connection caps holding exactly under a 20-connection flood | pass |
| **Storage** | **every truncation prefix** of the explorer index, the pool ledger and the wallet file rejected (three stores, byte by byte); foreign network, foreign chain id and bumped version refused; single-writer directory lock enforced and released on drop | pass |
| **Cross-system** | after a pool-mined block: body carries the queued payment, mempool resynchronized, wallet agrees with a freshly derived wallet, explorer agrees with the chain, RPC reports the same height and issuance after a restart; a stale index is caught and corrected; a 6-round mixed session with a restart and an 8-block reorganization staying consistent throughout | pass |

---

## 3. Findings

### 3.1 No correctness defect was found

Nothing was fixed in this phase because nothing needed fixing. That is the
headline result, and it is worth being precise about what it does and does not
mean: it means the paths exercised here are consistent; it does not mean the
system is bug-free.

### 3.2 Lock ordering and deadlock risk — clean

Every mutex in the economic stack is a **leaf**: no code path holds one guard
while acquiring another. Verified by inspection of every `.lock()` site in
`econ_pool/server.rs`, `econ_rpc/{server,methods}.rs`, `tx_net.rs`, `body_net.rs`,
`frozen_net.rs`, and `net_hardening/mod.rs`.

Three specific properties matter and all hold:

1. `Hardening::admit` releases the gate lock **before** constructing the
   `ConnectionGuard`, whose `Drop` re-acquires it — the obvious self-deadlock is
   avoided by construction.
2. The pool's session tick takes the pool lock, collects what it needs, **drops
   it, and only then writes to the socket** — a slow client cannot stall every
   other session.
3. `PoolServer::stop` joins workers **without** holding either `conns` or
   `workers`, so a worker blocked trying to register cannot deadlock shutdown.

The legacy stack takes several locks, but in a consistent
`chain → mempool → peers` order at every site; no inversion was found there
either. It is nonetheless out of scope for the testnet.

### 3.3 Performance — three real bottlenecks, none a correctness issue

These are reported, **not fixed**: fixing them would modify frozen template and
index behaviour, which this phase is forbidden to do, and none of them threatens a
closed testnet.

| # | where | issue | scale at which it bites |
|---|-------|-------|-------------------------|
| P-1 | `Mempool::block_template` | **O(n²)** selection — an outer loop rescans every entry to pick the next best — plus a clone of every selected transaction | a mempool in the thousands; a template is rebuilt on *every* mempool change |
| P-2 | `block_template::BlockTemplateBuilder::build` | calls `tx.serialize()` per candidate purely to measure size, although `MempoolEntry.size` already holds exactly that number | same path as P-1; roughly doubles its constant factor |
| P-3 | `econ_explorer::rebuild::cumulative_work` | O(height) per call, so a full rebuild is **O(height²)** in work computation | a chain in the tens of thousands of blocks |

**Recommended fixes** (a later phase): P-1 keep a fee-rate-ordered ready set
instead of rescanning, and hand out `&Transaction` until the body is assembled;
P-2 use the size the mempool already computed; P-3 carry a running work total
through the rebuild.

A fourth, smaller one: `Pool::broadcast_jobs` calls `next_job` per subscribed
session and each call re-runs job expiry, making a generation change
O(sessions × jobs). At the configured bounds (256 sessions × 4096 jobs) that is
noticeable; at private-testnet scale it is not.

### 3.4 Code duplication — one real instance

`frozen_net`, `body_net`, and `tx_net` carry three near-identical accept loops
(~40 lines each), and Phase 119 added the same hardening block to all three. They
should share one `hardened_accept_loop` helper. Deferred deliberately: extracting
it now would rewrite three transports whose behaviour this phase is meant to be
holding still.

Test fixtures (`tmpdir`, `spec`, `pkh_of`) are duplicated across suites. That is
intentional — a shared test harness would couple the suites to each other.

### 3.5 API consistency — one asymmetry worth knowing

`Wallet::connect_block(height, hash, body)` and
`Wallet::disconnect_block(body, parent_height, parent_hash)` take their arguments
in different orders and describe different blocks (the block being connected vs
the parent being returned to). Both are correct and documented; the asymmetry is
an ergonomic trap for a caller. Not changed — it is public API, and changing it is
a breaking change with no correctness benefit.

### 3.6 Restart, shutdown, persistence — clean

No restart, shutdown, or persistence bug was found. Notably:

- pool job ids restart from 1 with an empty table, which is exactly what makes a
  pre-restart share unreplayable;
- the wallet stores **no state**, only keys, so a stale wallet file cannot
  contradict the chain;
- the explorer index is a cache: losing it costs a rebuild and nothing else;
- every store verifies its integrity digest **before** interpreting any field.

---

## 4. Remaining risks

| risk | severity for a **private** testnet | mitigation |
|------|-----------------------------------|------------|
| **No TLS anywhere; no RPC authentication** | high if exposed, low if not | bind RPC to loopback; run the pool on a private network or behind a tunnel. Non-negotiable. |
| **Hardening is opt-in and unwired** | medium | no binary constructs a `Hardening` yet, so a service started today has its old caps only. Wire it, or accept the pre-Phase-119 exposure. |
| **Mainnet parameters are placeholders** | none (correct) | 6 × `Placeholder::Unset` in `src/genesis.rs`. A private testnet must use its own genesis. |
| **Template/index performance (§3.3)** | low | keep the testnet mempool small; do not treat throughput numbers from this build as representative. |
| **Legacy stack still present** | low | it does not share state with the economic stack; do not start its binaries. |
| **Windows-validated only** | medium | every path is portable `std`, but Linux has not been exercised here. Validate on the target OS before the first multi-host run. |
| **The legacy `stress` flake** | none | a legacy-stack test, two known manifestations (loopback timeout, account/nonce race), passes in isolation every time. It does not touch the economic stack. |
| **No multi-host run yet** | medium | everything here is single-host loopback. The first testnet action should be a two-host header+body+relay sync. |

---

## 5. Known limitations

Carried forward from the phases that introduced them, all still true:

- **wallet** — no HD derivation or seed phrases; no encryption at rest; `lock()`
  is advisory; a rescan needs every body (a pruned node must use
  `sync_from_chain_state`, which gives balances but not history);
- **explorer** — in-memory index, whole-file persistence, only P2PKH-Ed25519
  attributes to an address, no mempool indexing;
- **pool** — fixed share difficulty (no vardiff), one thread per session, jobs
  are per-session, no payout engine and no payout transaction of any kind;
- **RPC** — no auth, no TLS, no rate limiting unless hardened, no long-poll
  `getblocktemplate`, HTTP only;
- **networking** — synchronous clients (one blocking connection per peer,
  sequential rounds), pull-based propagation, separate listeners per family;
- **hardening** — per-address rather than per-subnet, one mutex in the gate,
  reputation not shared between listeners.

---

## 6. Go / No-Go

### GO — closed private economic testnet

Conditions:

1. run the **economic stack only**;
2. **loopback or private network only** — no public interface, no TLS, no RPC
   auth;
3. use a **purpose-generated genesis**; mainnet placeholders stay `Unset`;
4. small participant set and small mempools;
5. validate on the target OS first if it is not Windows;
6. do a two-host sync as the first exercise.

The justification: consensus, storage, and every derived view have been shown to
be deterministic, restart-safe, reorg-convergent, and mutually consistent, with
bounded resources and clean shutdown. The unresolved items are performance
characteristics and deployment-surface gaps, both acceptable in a closed setting.

### NO-GO — public testnet, mainnet

Blocking, in order:

1. **no transport security and no RPC authentication** — a public RPC endpoint
   exposes the wallet;
2. **hardening not wired into any binary** — the protections exist but nothing
   turns them on;
3. **§3.3 performance** — an open mempool makes the O(n²) template path a denial
   of service;
4. **no multi-host or sustained soak** on the economic stack;
5. **no independent review** of the economic consensus rules;
6. mainnet parameters, launch policy, and a payout engine do not exist.

---

## 7. Recommended next phases

1. wire `net_hardening` into the node binaries with a configuration surface;
2. RPC authentication and TLS (or a documented tunnel-only deployment);
3. the §3.3 performance fixes, with benchmarks;
4. a multi-host private testnet exercise, then a sustained soak;
5. extract the shared accept loop (§3.4);
6. an independent review of the economic consensus rules before anything public.
