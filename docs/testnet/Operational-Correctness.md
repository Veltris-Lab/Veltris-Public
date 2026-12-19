# Operational correctness

**Phase 123.** Three defects that Phase 122's tooling found in the Phase-121
node, what caused each one, what changed, and what the change is worth in
measured numbers.

This is a correctness phase. Nothing in consensus, serialization, validation,
wallet semantics, the RPC protocol, explorer indexing, the pool protocol, the
genesis, or the network identifiers was touched. What changed is **when a lock is
held**, **which address a transport dials**, and **what a shutdown waits for**.

- The findings, as originally recorded: [Operational-Validation.md §8](Operational-Validation.md)
- The tooling that produces every number here: `veltris-ops`
- Deployment guidance: [Private-Testnet-Deployment.md](Private-Testnet-Deployment.md)

---

## 1. Summary

| finding | severity | before | after |
|---|---|---|---|
| **F-1** synchronization held the chain lock across network I/O | high | 3-node mesh: 2 loop iterations in 400 s, followers stuck at height 0, **never converged** | 3-node mesh converges in **1.4 s**, 5-node mesh in **2.2 s** |
| **F-2** one peer list served both transports | medium | 6 malformed frames in 21 connections; **one ban of a well-behaved peer** | **0 malformed frames, 0 bans** across a mixed-transport fleet |
| **F-3** shutdown requested a stop and returned | low | workers could still hold the chain — and the data directory — after `shutdown` returned; the harness needed a retry loop to reopen | bounded, measured, and the directory reopens **first try**; the retry loop is gone |

Every number on this page came from a run on this machine, recorded in §6.

---

## 2. F-1 — no network I/O under the chain lock

### Root cause

A node serves peers from the same `Mutex<EconomicChain>` it advances. The
listener answers a request through `body_net::ChainSource::with_chain`, which
takes that lock. `Node::sync_once` took the same lock **once, for the whole
round**, and did every connect, write, and blocking read inside it:

```text
  lock ──► connect ──► write ──► read (up to io_timeout) ──► apply ──► unlock
                       └──────── the listener needs this lock ────────┘
```

One node pulling from another therefore could not answer *anybody* for the
duration. When two nodes pulled from each other at the same moment, each held the
lock the other needed, and neither could answer until its socket read timed out —
`NetLimits::io_timeout`, 30 seconds, per attempt, per peer.

In a **star** the seed never pulls from anyone, so it can always answer and the
fleet moves. In a **mesh** every node does it every iteration, and the fleet
stops. Phase 121's deployment note called this "a long catch-up briefly stalls
serving". The measured consequence was that pull-based synchronization stopped
progressing at all.

### The fix

A new module, `src/econ_node/sync.rs`, restructures the round so that the lock is
taken only for work that touches the chain:

```text
  lock ─► read locator ─► unlock
                           connect, write, read          (no lock held)
                                               lock ─► apply ─► unlock
```

- **Headers.** Compute the locator under the lock; release; request and read;
  re-take the lock only to feed each header to `EconomicChain::add_header`.
- **Bodies.** Plan requests under the lock (`BodyDownloader::plan_for_peer`);
  release; fetch; re-take the lock for each `deliver` into `add_body`. The
  response-to-request binding (`header_pow_hash`) is pure computation and stays
  outside.
- **Transactions.** The same shape for the mempool lock, which the relay listener
  needs for exactly the same reason. `Mempool::admit`, through
  `TxRelayState::deliver`, remains the sole authority on admission.

What is deliberately unchanged: the protocol, the frames, the bounds, the peer
order, and the entry points. Every header still enters through `add_header` and
every body through the Phase-110 downloader into `add_body`. This is a change to
*when the lock is held*, and to nothing else.

### Why it is not just asserted

`sync::LockStats` measures every hold — count, total, and **maximum** — because
the maximum is the whole question. A round that does I/O under the lock shows a
hold on the order of a socket timeout; a round that keeps the discipline shows one
on the order of a chain operation. `Node::sync_lock_stats()` and
`Node::relay_lock_stats()` expose it, and a test asserts on it.

---

## 3. F-2 — separate peer state per transport

### Root cause

A node speaks two protocols on two ports: headers and block bodies on
`p2p_port`, transaction relay on `relay_port`. They have different frame magics.
A listener that receives the other family's frame reads a bad magic and —
correctly — scores the sender for a malformed packet.

Both transports shared one `peers` list, and told the ports apart only by
appending the node's *own* default port to an entry that had none. That works for
a peer publishing a bare host and breaks for everything else: an entry that pins
a port pins the **block** port, and the relay transport dialled it anyway.

A local fleet reproduces it in minutes, because every node has its own
OS-assigned pair of ports. Measured: **6 malformed frames in 21 connections, and
one temporary ban of a peer that had done nothing wrong.**

### The fix

`node.toml` gains a second list, and the resolution rule becomes explicit:

```toml
peers       = ["10.0.0.7:39333"]   # block/header transport
relay_peers = ["10.0.0.7:39334"]   # transaction relay
```

`NodeConfig::peers_for(Transport)` resolves them:

| transport | source |
|---|---|
| `Blocks` | every peer; a bare host gets `p2p_port` |
| `Relay` | `relay_peers` when set; otherwise the **bare-host** entries of `peers` with `relay_port` appended |

**An address is only dialled on a transport when its port is known to belong to
that transport.** An entry that pins a port and has no `relay_peers` counterpart
is not relayed to — it is reported by `NodeConfig::unroutable_relay_peers()`, so
the omission is visible rather than silent. Peer ids are per-transport, so the
body downloader and the relay manager score peers independently.

`relay_peers` is `#[serde(default)]`: a `node.toml` written before this phase
loads unchanged and behaves exactly as it did, because its bare-host entries
resolve the same way they always have.

The two harness workarounds this defect forced — `cluster::Cluster::aim` and
`process::aim`, which re-pointed the single list before every call — are deleted.

---

## 4. F-3 — bounded shutdown

### Root cause

Phase 119's `ShutdownCoordinator` documents the order *stop → close_all →
wait_drained → join*, and both services follow it. `Node::shutdown` did not: it
called `request_stop()` on every hardening context — which only sets a flag, and a
worker parked in a blocking `read` does not look at flags — and then shut the
services down one at a time. The first service's workers were still draining
while the second was only being asked to stop.

Worse than the latency: a serving handler holds an `Arc` of the chain while it
answers, and the data directory's single-writer lock lives inside that chain. A
`shutdown` that returned before the last handler exited left the directory
**still locked**, which is why the Phase-122 harness needed a retry loop to
reopen a node it had just stopped.

### The fix

`Node::shutdown_reported()` — with `Node::shutdown()` kept as the unchanged
one-line API — does this, in this order:

1. `request_stop()` **and `close_all()`** on every hardening context, for every
   listener at once, so every blocked read returns immediately instead of waiting
   out its 30-second timeout;
2. join the accept threads;
3. **wait, bounded, for `Arc::strong_count(chain) == 1`** — the exact condition
   "every handler has exited", not an approximation of it;
4. persist the index and the wallet with nothing else running.

The bound is `SHUTDOWN_DEADLINE`, five seconds. It is deliberately *not*
`io_timeout`: after `close_all` nothing should be waiting on a socket at all, so
reaching the deadline is itself a finding, and `ShutdownReport::chain_released`
reports it as `false` rather than hanging the caller.

`ShutdownReport` carries what happened: listeners stopped, sockets force-closed,
whether the chain was released, whether the index and wallet were saved, and how
long it took.

---

## 5. Validation

Every scenario that exposed a defect was re-run, plus the full standard pass.

### Automated

| what | where | in the battery? |
|---|---|---|
| chain stays lockable while syncing from a stalled peer | `econ_node::tests::synchronization_never_holds_the_chain_lock_across_network_io` | yes |
| two nodes syncing from each other both progress | `…::two_nodes_synchronizing_from_each_other_both_progress` | yes |
| each transport dials only its own port (4 cases, incl. a pre-Phase-123 `node.toml`) | `…::each_transport_dials_only_its_own_port` and neighbours | yes |
| mixed-transport fleet relays with 0 malformed frames and 0 bans | `…::a_mixed_transport_fleet_relays_without_a_single_malformed_frame` | yes |
| shutdown is bounded, releases the directory, reopens first try | `…::shutdown_is_bounded_and_releases_the_data_directory` | yes |
| shutdown stays bounded with a peer mid-request | `…::shutdown_stays_bounded_with_a_peer_mid_request` | yes |
| standard pass (startup · mining · sync · relay · restart · reconnect · reorg · verification · clean shutdown) at 2, 3, 5 nodes | `econ_ops::tests`, `tests/operational_validation.rs` | yes |
| non-mining 3-process **mesh** fleet starts, reports, stops cleanly | `tests/operational_validation.rs` | yes |
| mining 3-process **star** fleet converges | `…::a_mining_process_fleet_converges_on_one_tip` | `#[ignore]`d — mines real blocks |
| mining 3-process **mesh** fleet converges | `…::a_three_node_mesh_converges_without_starvation` | `#[ignore]`d |
| mining 5-process **mesh** fleet converges | `…::a_five_node_mesh_converges_without_starvation` | `#[ignore]`d |

The mining process tests are `#[ignore]`d for CPU cost, not for doubt:
debug-profile VeltrisHash is seconds per block and `cargo test` runs suites in
parallel. They are run explicitly; §6 records the result.

### By hand

```bash
veltris-ops cluster --processes --nodes 3          # mesh, the F-1 shape
veltris-ops cluster --processes --nodes 5
veltris-ops cluster --processes --nodes 3 --star
veltris-ops cluster --nodes all                    # in-process 2, 3, 5
veltris-ops faults
veltris-ops bench --iterations 20 --blocks 20
veltris-ops soak --nodes 5 --secs 900
```

Wallet, explorer, RPC, and pool are covered by the standard pass and by their own
suites; none of their code was touched, and none of their tests changed.

---

## 6. Measurements

`cargo build --release`, Windows 11, one desktop machine. **Recorded for
comparison, not as a target.**

### Mesh convergence — the headline

Three and five independent `veltris-ops node` processes, node 0 mining 3 blocks
and then going quiet, 150-second ceiling:

| topology | Phase 122 | Phase 123 |
|---|---|---|
| 3-node mesh | **never converged** — 2 loop iterations in 400 s, followers at height 0 | **converged in 1.4 s** |
| 5-node mesh | **never converged** — four of five children never wrote a status file | **converged in 2.2 s** |
| 3-node star | converged in 10.2 s | converged in 0.3 s |

The Phase-122 mesh rows are not slow numbers; they are non-results. The runs
ended at the ceiling with the fleet still disagreeing.

### Benchmarks

`veltris-ops bench --iterations 20 --blocks 20`. The first six are the Phase-122
set, repeated to show the fix cost nothing; the last three are new, and exist
because F-3 made them meaningful — a shutdown that did not wait was not a
latency, and a restart that needed a retry loop was not a measurement.

| measurement | min | median | p95 | max | unit | Phase 122 median |
|---|---|---|---|---|---|---|
| block template | 23 µs | 23 µs | 29 µs | 44 µs | one template | 28 µs |
| wallet rescan | 17 µs | 18 µs | 19 µs | 31 µs | full chain | 17 µs |
| explorer rebuild | 119 µs | 119 µs | 128 µs | 135 µs | full chain | 123 µs |
| block propagation | 43.4 ms | 50.7 ms | 63.5 ms | 64.5 ms | one hop, loopback | 56.2 ms |
| synchronization | 418 ms | 453 ms | 491 ms | 500 ms | cold catch-up, 20 blocks | 451 ms |
| rpc request latency | 2.87 ms | 3.48 ms | 4.57 ms | 5.45 ms | one HTTP round trip | 2.72 ms |
| **shutdown latency** | 29.5 ms | 51.4 ms | 67.5 ms | 74.9 ms | stop, close, drain, save | *not measurable* |
| **node restart** | 44.0 ms | 46.2 ms | 65.6 ms | 67.8 ms | stop then reopen | *not measurable* |
| **peer recovery** | 44.8 ms | 51.2 ms | 62.5 ms | 62.6 ms | reconnect to caught up | *not measured* |

The first six are unchanged within the run-to-run spread of one desktop machine.
That is the point of repeating them: the lock discipline is a reordering, not an
extra cost, and it did not slow the paths that were already fast. RPC is ~0.8 ms
slower at the median and has nothing to do with this phase — it shares a machine
with whatever else is running.

Every one of the 20 shutdown samples released the chain within its bound.

### Soak

`veltris-ops soak --nodes 5 --secs 900` — the same shape as the Phase-122 run, so
the two are comparable.

| | Phase 122 | Phase 123 |
|---|---|---|
| ran | 900 s | 901 s |
| blocks mined | 525 | 672 |
| transactions confirmed | 522 | 666 |
| transactions relayed | 2 094 | 2 674 |
| clean restarts | 14 | 29 |
| verification passes | 29 | 85 |
| **verification failures** | **0** | **0** |
| converged at the end | yes | yes (all five at height 672) |
| synchronization | *not reported per round* | 3 360 rounds, mean 163.2 ms, slowest 302.2 ms |
| shutdown latency | *not measurable* | 29 stops, mean 37.0 ms, max 66.8 ms |
| memory | 30.2 MB at the end | 36.5 MB now, 36.6 MB peak |

**RESULT: PASS**, no failures.

Two honest caveats about that table:

- **The throughput columns are not a controlled experiment.** Two runs, on two
  days, on a desktop that was doing other things. The fleet did roughly a third
  more work per unit time — consistent with rounds no longer stalling on a lock,
  and *not* evidence of a speed-up in anything that was measured properly. The
  benchmarks above are the controlled comparison, and they are flat.
- **The memory column is not a regression.** Phase 122 established that memory
  here tracks chain size at roughly 8 KB per block per node; 36.5 MB at height
  672 against 30.2 MB at height 525 is 43 KB per block across five nodes, which
  is the same figure. The bounded-block experiment in
  [Operational-Validation.md §6.1](Operational-Validation.md) is what separates
  growth from a leak, and it was not re-run this phase.

### Faults

`veltris-ops faults` — 6 of 6 recovered, as in Phase 122. One line changed, and
it is the F-2 line:

| scenario | Phase 122 | Phase 123 |
|---|---|---|
| repeated-reconnect | 5 cycles, **6 malformed frames in 21 connections, 1 ban** | 5 cycles, **15 connections accepted, 0 malformed, 0 bans** |

The other five (unexpected termination, interrupted synchronization, peer
disconnect, configuration error, corrupted index) pass exactly as before.

---

## 7. Remaining risks

1. **Single host.** Every number here is loopback. Real latency, loss, and
   reordering are untested; the multi-host plan in
   [Operational-Validation.md §10](Operational-Validation.md) is unchanged and
   still unexecuted.
2. **Synchronization is still one round at a time.** Peers are contacted in
   order, and a slow peer still delays the peers after it in that round — it just
   no longer blocks the *listener* while doing so. Concurrent per-peer
   synchronization is a design change, not a correctness fix, and was not
   attempted.
3. **A pinned block port with a non-default relay port needs `relay_peers`.**
   The node reports such entries as unroutable rather than guessing. That is the
   correct behaviour and it is also a configuration burden; peer exchange that
   carries both endpoints would remove it.
4. **`SHUTDOWN_DEADLINE` is a bound, not a guarantee.** A worker wedged somewhere
   other than a socket is reported (`chain_released: false`), not resolved. It
   was never observed in this phase's runs.
5. **The O(n²) template-selection path** from the Phase-120 audit is untouched.
   Performance work is a separate phase.
6. **Duration.** The longest run here is 15 minutes. Nothing on this page speaks
   to 24 hours.

---

## 8. Related

- [Operational-Validation.md](Operational-Validation.md) — the tooling, and the
  findings as first recorded
- [Private-Testnet-Deployment.md](Private-Testnet-Deployment.md) — running the
  network; limitations 6 and 7 are now closed
- `src/econ_node/sync.rs` — the lock discipline, with the reasoning in its module
  documentation
