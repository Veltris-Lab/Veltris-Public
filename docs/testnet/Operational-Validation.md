# Operational Validation (Phase 122)

Tooling for driving the private economic testnet under realistic conditions, and
an honest record of what it has actually been run against.

Phase 121 built a node that works. This phase builds the instruments that say
*how well*, and then reports what they measured — including the things they
measured that nobody wanted to hear.

**Everything here is infrastructure.** No consensus rule, protocol behaviour,
wallet semantic, or validation rule was changed. The one defect this phase found
in the node ([F-1](#f-1)) is **reported, not fixed**, because fixing it is a
change to node concurrency and belongs to a phase that is allowed to make one.

---

## 1. The tools

One binary, `veltris-ops`, over one library module, `econ_ops`.

| command | what it does |
|---|---|
| `veltris-ops cluster` | launch a local cluster and run the standard validation pass |
| `veltris-ops soak` | drive a cluster under load, verifying as it goes |
| `veltris-ops bench` | run the repeatable benchmarks |
| `veltris-ops faults` | inject every failure and report what recovered |
| `veltris-ops metrics` | print one resource sample, and say where it came from |
| `veltris-ops node` | run one node as a worker process (spawned by `cluster --processes`) |

```
                   ┌──────────────┐
                   │   cluster    │  N nodes, own directories, own ports
                   └──────┬───────┘
          ┌───────────────┼───────────────┬───────────────┐
          ▼               ▼               ▼               ▼
     ┌────────┐     ┌──────────┐    ┌──────────┐    ┌──────────┐
     │ checks │     │   soak   │    │  bench   │    │  faults  │
     └────────┘     └────┬─────┘    └──────────┘    └──────────┘
                         │
             ┌───────────┴───────────┐
             ▼                       ▼
       ┌──────────┐            ┌──────────┐
       │ metrics  │            │   logs   │
       └────┬─────┘            └──────────┘
            ▼
      ┌───────────┐
      │ resources │  memory + CPU, or an honest "unavailable"
      └───────────┘

       process ── the same fleet as real child processes
```

### The rules it is built to keep

1. **A measurement that could not be taken is absent, not zero.** Memory and CPU
   print `n/a` where they cannot be read, and the CSV leaves the field empty.
2. **A check that could not run is a failure, not a skip.**
3. **Nothing asserts a performance threshold.** Benchmarks record; they do not
   judge. A benchmark that can fail a build gets its threshold widened until it
   means nothing.
4. **What was run is recorded separately from what is supported** — §7.

---

## 2. Local clusters

### In-process

```bash
veltris-ops cluster --nodes 3
```

```bash
veltris-ops cluster --nodes all      # runs 2, 3, and 5
```

Each node gets its **own data directory** (`<root>/node-<i>`) and its own pinned
pair of ports. Ports are reserved up front rather than left to the OS at bind
time, because a restarted node has to come back on the address its peers already
have.

The standard pass exercises, in order: startup · mining · synchronization ·
transaction relay · restart · reconnect · reorganization · verification · clean
shutdown. Every step reports a verdict and a sentence of evidence.

### Real processes

```bash
veltris-ops cluster --processes --nodes 3 --blocks 3
```

Separate `veltris-ops node` children, each holding its own data directory's
writer lock. A parent cannot open a directory a child holds, so each child
publishes three small files of its own:

| file | written by | meaning |
|---|---|---|
| `ops-ready` | child, once | listeners bound; the addresses are in it |
| `ops-status` | child, periodically | `height`, `tip`, `peers`, `mined`, `connections` |
| `ops-stop` | **parent** | please shut down cleanly |
| `ops.log` | child | its own stdout and stderr |

`ops-stop` is the clean-shutdown channel because it behaves identically on every
platform; delivering a console interrupt to one specific child on Windows is an
exercise in process groups, and the node's own Ctrl-C path is already covered by
`veltris-node`.

**Topology matters here, and not for cosmetic reasons** — see [F-1](#f-1). When
this document was written the default was a star (followers point at a seed),
because a mesh could not make progress. Phase 123 fixed that, and **the default
is now a full mesh**; `--star` opts back into the simpler shape. See
[Operational-Correctness.md](Operational-Correctness.md).

---

## 3. Soak tests

```bash
veltris-ops soak --nodes 3 --secs 600 --restart-secs 60 --csv run.csv --log run.log
```

| option | default | meaning |
|---|---|---|
| `--nodes N` | 3 | fleet size |
| `--secs N` | 60 | how long to run |
| `--no-mine` / `--no-tx` | both on | drop mining / transaction generation |
| `--verify-secs N` | 10 | verify every node this often |
| `--restart-secs N` | 30 | restart a node this often (`0` never) |
| `--sample-secs N` | 5 | sample memory and CPU this often |
| `--max-blocks N` | 0 | stop mining after N blocks |
| `--csv` / `--log` | — | write metrics rows / the log to a file |

Ctrl-C ends a soak at the end of its current iteration, so it still shuts the
fleet down cleanly and still writes its report.

### What makes a soak fail

Exactly three things, all recorded rather than inferred:

1. a **verification** failed — a chain did not replay from genesis, or an
   explorer index did not match the chain it describes;
2. the fleet did **not reconverge** by the end;
3. a step returned an error the harness could not continue past.

Slowness is not a failure, and neither is a mining round that found no nonce.
Those are reported as observations.

### Duration

`--secs` is honoured, not approximated. A 24-hour soak is the same code as the
four-second one used in tests. What has actually been *run* is §7.

---

## 4. Benchmarks

```bash
veltris-ops bench --iterations 20 --blocks 20 --csv bench.csv
```

Nine measurements, each on its own fixture so one never warms another. Phase 123
added the last three, which measure the paths it changed.

A second, separate set answers a different question — how these costs *grow*:

```bash
veltris-ops bench --scaling --iterations 20
```

That one sweeps mempool size and chain height rather than sampling one fixture,
and is what Phase 124's optimization work was measured against. See
[Performance-Optimization.md](../performance/Performance-Optimization.md).

### Measured

`cargo build --release`, Windows 11, one desktop machine, 20 samples each,
fixtures at height 20. **Recorded for comparison, not as a target.**

| measurement | min | median | p95 | max | unit |
|---|---|---|---|---|---|
| block template | 22 µs | 22 µs | 26 µs | 41 µs | one template |
| wallet rescan | 16 µs | 17 µs | 18 µs | 25 µs | full chain |
| explorer rebuild | 51 µs | 52 µs | 173 µs | 187 µs | full chain |
| block propagation | 43.5 ms | 54.8 ms | 63.2 ms | 64.7 ms | one hop, loopback |
| synchronization | 424 ms | 440 ms | 461 ms | 474 ms | cold catch-up, 20 blocks |
| rpc request latency | 2.44 ms | 3.25 ms | 5.34 ms | 6.76 ms | one HTTP round trip |
| shutdown latency | 31.6 ms | 54.8 ms | 73.5 ms | 73.7 ms | stop, close, drain, save |
| node restart | 43.6 ms | 46.3 ms | 51.7 ms | 68.5 ms | stop then reopen |
| peer recovery | 43.6 ms | 52.4 ms | 61.7 ms | 62.1 ms | reconnect to caught up |

Re-measured in Phase 125. **Explorer rebuild halved** against the figure this
table carried before (123 µs → 52 µs); that is Phase 124's cumulative-work fix
showing up at the only scale this fixture reaches. The rest moved within noise.

### How to read them

- **They are relative costs on one machine**, not a specification.
- The chain fixtures are 20 blocks, so the template, rescan, and rebuild figures
  do not extrapolate. Use `--scaling` for that question, not multiplication.
- **Propagation is measured across loopback with no delay and no loss**, and the
  harness polls immediately rather than waiting for a node's own loop interval.
  It measures the implementation, not a network.
- **The RPC rate limiter is widened for this benchmark.** How fast a server
  answers and whether it throttles are different questions; the throttle has its
  own tests in `net_hardening`.
- These are wall-clock costs on an idle machine. They say nothing about what a
  node does to its peers while it is busy — that is a lock-holding question, and
  it is measured separately in
  [Mining-Concurrency.md](Mining-Concurrency.md).

---

## 5. Failure injection

```bash
veltris-ops faults
veltris-ops faults --only corrupted-index
```

Six reusable faults. "Recovered" does not mean "did not crash" — every one ends
by re-checking the same invariants the soak uses, plus whatever it put at risk.

| fault | what it does | what must hold |
|---|---|---|
| `unexpected-termination` | drop a node with no shutdown: nothing unsaved is saved | chain and index come back identical |
| `interrupted-synchronization` | take a peer away part-way through a catch-up | the follower is consistent at its partial height, and finishes when the peer returns |
| `peer-disconnect` | kill one node for good | the survivor keeps mining and stays consistent |
| `repeated-reconnect` | drop and restore a peer list five times | it closes the gap every time, and earns no bans |
| `configuration-error` | seven unusable configurations | each refused **by name, before anything opens**; a valid one still accepted |
| `corrupted-index` | garbage, truncation, an empty file, and deletion | all four rebuild to the same commitment |

### Result

Release build, all six:

```
  [PASS] unexpected-termination           394ms  chain and index came back identical at height 3
  [PASS] interrupted-synchronization    21820ms  held consistently at 3 while the peer was gone, then finished at 6
  [PASS] peer-disconnect                18897ms  the survivor kept mining to height 4 against a dead peer
  [PASS] repeated-reconnect              1217ms  5 cycles, caught up to 5 each time, no bans
  [PASS] configuration-error                0ms  7 bad configurations refused before anything opened
  [PASS] corrupted-index                  710ms  4 damaged index shapes rebuilt identically at height 4

6 of 6 recovered
```

The two twenty-second scenarios are waiting out socket timeouts against a peer
that is deliberately gone. That is the cost of [F-1](#f-1) showing up in a
smaller way.

Real process termination — an actual `TerminateProcess` — is not in this list,
because it needs a real process. It is
`killing_a_worker_loses_nothing_that_was_durable` in
`tests/operational_validation.rs`.

---

## 6. Metrics

```bash
veltris-ops metrics
```

Collected over a run: uptime · blocks mined · transactions submitted, confirmed,
relayed · peer count · restart count · crash count · disconnect and reconnect
counts · synchronization rounds, mean and worst · verification passes and
failures · memory · CPU.

Memory and CPU come from the operating system, with no new dependency:

| platform | memory | CPU |
|---|---|---|
| Windows | `K32GetProcessMemoryInfo` (kernel32, Win7+) | `GetProcessTimes` |
| Linux | `/proc/self/statm` | `/proc/self/stat` |
| anything else | unavailable | unavailable |

Where unavailable, every report prints `n/a` and every CSV field is empty. There
is no zero standing in for a measurement that was never taken.

> `metrics::process_rss_bytes` — the legacy Prometheus path — still returns 0 on
> Windows, and this phase left it exactly as it was. `econ_ops::resources` is new
> code for new tooling.

### 6.1 Memory: growth is not a leak, and it took an experiment to say so

The 15-minute five-node soak used **8.5 MB at 15 s and 30.2 MB at 901 s**. That
is not flat, and an earlier draft of this document called it flat. It is not.

But the fleet mined **525 blocks** over that run, all five chains, indexes,
wallets, and UTXO sets live in one process, and memory tracked the block count
almost exactly:

```
  15s   8.5 MB   12 blocks        489s  21.3 MB  289 blocks
 169s  13.7 MB  116 blocks        666s  24.1 MB  380 blocks
 333s  18.1 MB  198 blocks        901s  30.2 MB  525 blocks
```

Growing with the chain and leaking look identical on that graph. The way to tell
them apart is to stop the chain and keep the process running, which is what
`--max-blocks` is for. Five nodes, 420 seconds, a **60-block ceiling**:

```
  17s   8.1 MB    8 blocks     ← mining
 117s  11.3 MB   59 blocks     ← mining
 132s  11.2 MB   60 blocks     ← ceiling reached, mining stops
 241s  11.6 MB   60 blocks
 333s  11.5 MB   60 blocks
 420s  11.6 MB   60 blocks     ← 288 s later, same memory
```

**For 288 seconds after the chain stopped growing, memory did not** — it sat
between 11.2 and 11.9 MB, oscillating rather than climbing, while the fleet went
on syncing, relaying, verifying, and restarting nodes.

What this establishes: the growth in the long soak is **chain-resident state**,
not an accumulating leak, over these durations. What it does not establish:
anything about a 24-hour run, or about disk. Roughly **42 KB of process memory
per block across five nodes** — about 8 KB per block per node — is the number to
compare a longer run against.

The soak reports this itself: when a ceiling stops mining, the observation says
how long the chain was static afterwards, so any run with `--max-blocks` is a
leak test rather than a growth curve.

---

## 7. What was actually run

The distinction this section exists for: **a framework that can run for 24 hours
has not run for 24 hours.**

### Completed locally

| exercise | result |
|---|---|
| Standard validation pass, **2 / 3 / 5 nodes**, in-process | PASS, all 9 checks, all three sizes (release and debug) |
| **3-node process fleet**, star, mining 3 blocks | PASS — converged and exited 0 in **10.2 s** |
| **2-node process fleet**, real `kill`, restart, reconverge | PASS |
| Failure injection, all six | 6 of 6 recovered |
| Benchmarks, 6 measurements × 20 samples | recorded, §4 |
| **Soak: 3 nodes, 120 s**, restart every 20 s, verify every 10 s | PASS — 276 blocks, 276 transactions submitted / 274 confirmed / 550 relayed, 5 clean restarts, 12 verification passes, **0 failures**, 39.7 % of one core |
| **Soak: 5 nodes, 900 s**, restart every 60 s, verify every 30 s | PASS — 525 blocks, 525 submitted / 522 confirmed / 2 094 relayed, 14 clean restarts, 29 verification passes, **0 failures**, 49.5 % of one core |
| **Soak: 5 nodes, 420 s, 60-block ceiling** — the memory experiment | PASS — see §6.1 |
| Unit battery, `econ_ops` | 20 tests |
| Integration battery, `tests/operational_validation.rs` | 4 tests + 2 run explicitly |

### Ready for multi-host execution

Nothing in the tooling assumes loopback except the addresses it generates. These
need a second machine and have **not** been run:

- a fleet across two or more hosts, with real network latency and loss;
- the per-address connection cap under a genuine mix of addresses (a local fleet
  shares `127.0.0.1`, so the cluster widens that one cap — see §8);
- propagation timing that is not loopback;
- a mesh topology at all, once [F-1](#f-1) is fixed.

### Requires long-duration validation

- **24-hour and 72-hour soaks.** Supported by `--secs`; the longest actually run
  is **15 minutes**. See §6.1 for what that does and does not establish about
  memory.
- Sustained mining over a difficulty retarget window, so ASERT is exercised
  against real block times rather than the synthetic 600-second spacing the
  harness uses.
- Disk growth over days.

---

## 8. Findings

> **All three were fixed in Phase 123.** They are kept here verbatim, with the
> measurements that produced them, because the record of what was wrong is worth
> more than a tidy page. The fixes, the root causes, and the before/after
> numbers are in [Operational-Correctness.md](Operational-Correctness.md).

### F-1 {#f-1}

**Status: fixed in Phase 123.**

**`Node::sync_once` holds the chain lock while waiting on peers, so nodes that
synchronize from each other simultaneously deadlock until their sockets time
out.** Severity: high for any meshed deployment.

`Node::sync_once` takes the chain lock and keeps it for the whole round —
including the seconds it spends waiting for a peer's answer. A node's listener
answers a peer by taking that same lock. So when A and B synchronize from each
other at the same moment, each holds the lock the other needs, and neither can
answer until its read times out (30 s by default, per attempt, per peer).

Measured, three independent processes, mining enabled:

| topology | result |
|---|---|
| **mesh** | **2 loop iterations in 400 s**; the two followers never left height 0 |
| **star** | converged at height 3 and exited cleanly in **10.2 s** |

Reproduce (against a Phase-122 build; on a current build the mesh converges):

```bash
veltris-ops cluster --processes --nodes 3 --secs 300
```

Notes:

- This is a **node defect, not a harness one**. The harness's only involvement is
  that it was the first thing to run three nodes concurrently.
- The in-process cluster does **not** hit it, because that harness drives one
  node's `sync_once` at a time and the calls never overlap. It took real,
  concurrently-running processes to expose it — which is the entire argument for
  keeping both cluster kinds.
- Phase 121's deployment document already noted that "syncing holds the chain
  lock, so a long catch-up briefly stalls serving". The measured consequence is
  worse than *briefly stalls*: in a symmetric fleet, pull-based synchronization
  stops making progress.
- A fix belongs in the node: pull headers and bodies without holding the write
  lock, and take it only to apply what arrived. That is a concurrency change, so
  this phase reports it and does not attempt it. **Phase 123 did exactly that**
  — `econ_node::sync`.

### F-2

**Status: fixed in Phase 123** (`NodeConfig::relay_peers` and
`NodeConfig::peers_for`).

**A node's single peer list is shared by both transports, so a fleet whose
members have differing ports cannot express itself without cross-talk.**
Severity: medium.

`Node` has one `peers` list, used by both the header/body transport and the
transaction-relay transport, and tells them apart only by appending its *own*
default port to an entry that has none. A local fleet cannot use that: every node
has a different OS-assigned pair of ports, so entries must carry ports
explicitly — and then both transports dial every entry.

Listing both address sets at once, which is what a first attempt does, makes the
relay transport send relay frames to a block-body listener. The listener reads
the frame magic, finds it wrong, and — correctly — scores the sender for a
malformed packet. Measured: **6 malformed frames in 21 connections, and one
temporary ban of a peer that had done nothing wrong.** It also stalls, for the
same timeout reason as F-1.

The harness worked around it by aiming the peer list at one transport immediately
before each call. A real fix is a peer model that can carry both endpoints —
which is what Phase 123 built, and the workaround is gone.

### F-3

**Status: fixed in Phase 123** (`Node::shutdown_reported`).

**`Node::shutdown` requests a stop but never force-closes registered sockets.**
Severity: low.

Phase 119's `ShutdownCoordinator` documents the order *stop → close_all →
wait_drained → join*. `Node::shutdown` calls `request_stop()` and then shuts down
the services; it never calls `close_all()`. A worker blocked in a read therefore
waits out its I/O timeout instead of being closed under it. Observed as slow
stops in a fleet where peers hold connections open; not observed to lose data,
and every clean-shutdown check in this phase still passed.

### Non-findings, recorded so they are not re-investigated

- **The per-address connection cap is widened for local clusters** (64 instead of
  8). Every node in a local fleet shares `127.0.0.1`, so that cap would be
  counting co-location rather than abuse. Everything else — the global cap, the
  accept throttle, the request rate limit, the timeouts, the ban threshold — is
  exactly what an operator gets from a generated `node.toml`. The per-address cap
  itself is tested in `net_hardening`, which reaches it on purpose.
- **Debug-profile mining is slow**, seconds per block, because VeltrisHash is
  memory-hard and the build is unoptimized. The two mining process tests are
  `#[ignore]`d for this reason and run explicitly, exactly as
  `frozen_net_multiprocess` does.

---

## 9. Limitations of this tooling

1. **Single host.** Every measurement is loopback. Propagation and
   synchronization figures do not include a network.
2. **Trivial difficulty.** Nothing here says anything about proof-of-work
   security or real block times.
3. **The in-process cluster serializes.** It drives one node at a time, which is
   what makes it deterministic — and what made it blind to F-1.
4. **Benchmarks are single-machine, single-run.** No variance analysis across
   machines, no CI baseline to regress against.
5. **Windows-validated only.** The Linux resource path is written and compiles
   under `cfg`, but has not been executed here.
6. **The soak's transaction generation is bounded by the faucet.** Payments are
   skipped when confirmed change runs out, and the report counts how often.
7. **No fault injection at the disk layer.** Torn writes and full disks are
   covered by the Phase-57 storage suite, not repeated here.

---

## 10. Multi-host validation plan

Not run. Recorded so it can be.

1. **Two hosts, one seed.** Host A runs a seed and a miner; host B runs a
   follower. Confirm convergence, then measure propagation over the real link
   and compare against §4's loopback figures.
2. **Five hosts, star.** One seed, four followers, each on its own machine.
   Bounded mining, then convergence and full replay on every host.
3. **Mesh, after F-1 is fixed.** The same five hosts, fully meshed. This is the
   acceptance test for the fix.
4. **The per-address cap, honestly.** With nodes on distinct addresses, restore
   `max_connections_per_ip` to its default and confirm normal operation never
   reaches it.
5. **24-hour soak on the multi-host fleet**, with `--csv` sampling throughout;
   compare the memory series against the 15-minute local one, and run a
   long `--max-blocks` leg so §6.1's leak test covers a full day rather than
   five minutes.
6. **Network impairment.** Latency, jitter, and loss between hosts, to find where
   the poll-based propagation loop stops keeping up.

Prerequisite for all of it: a second machine, and `bind_address` widened past
loopback — which, per Phase 121's security posture, means a private network or a
tunnel, because there is no transport security and no RPC authentication.

---

## 11. Related

- `docs/testnet/Private-Testnet-Deployment.md` — the network, its genesis, and
  how to run a node.
- `docs/release/Private-Testnet-Readiness.md` — the Phase-120 go/no-go.
- `docs/Benchmarks.md` — the legacy stack's benchmarks, unrelated to these.
