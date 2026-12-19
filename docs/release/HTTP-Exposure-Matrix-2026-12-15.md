# HTTP services: exposure, defects, and what was corrected

Every row established by reading the bind site and the default, not by inference
from a name.

## The matrix

| service | in a shipped exe | listener on by default | bind address | untrusted clients can reach | reads bodies | stalled connection can cost a worker | corrected |
|---|---|---|---|---|---|---|---|
| **node observer** (`econ_node/observe.rs`) | yes | **no** (`observe_enabled: false`) | `127.0.0.1`, operator-settable | **yes, when enabled and exposed** | no (`route` ignores bodies) | **was yes** | **YES** |
| **economic faucet** (`econ_faucet/server.rs`) | yes (`veltris-faucet`) | yes, when the subcommand runs | `127.0.0.1`, operator-settable, **CLI warns when wider** | **yes, when exposed** | yes (`POST /request`) | **was yes** | **YES** |
| **legacy faucet** (`faucet.rs`) | yes (`faucet`) | yes, when run | `127.0.0.1:8790`, `--listen` settable | yes, when exposed | yes | yes | no — see below |
| **explorer** (`explorer.rs:40`) | yes | yes, when run | **literal `("127.0.0.1", port)`** | **no** | no | yes | no — unreachable |
| **pool** (`pool.rs:425`) | yes (`pool`) | yes, when run | **literal `("127.0.0.1", port)`** | **no** | yes | yes | no — unreachable |
| **legacy RPC** (`rpc.rs:189`) | yes | yes, when run | **literal `("127.0.0.1", port)`** | **no** | yes | yes | no — unreachable |
| **GPU miner** | **no HTTP server at all** | — | — | — | — | — | nothing to correct |

### Notes that the table cannot carry

**The GPU miner has no server.** Its only `Server::http` is at `gpu_miner.rs:1763`,
inside `mod tests {` which opens at line 1386. In production it is an HTTP
*client*. An earlier reading of mine that implied otherwise was wrong.

**Explorer, pool and legacy RPC cannot be exposed.** All three pass
`("127.0.0.1", port)` as a literal; there is no configuration path to another
address. Two say so in their own module docs — `explorer.rs:5` and `rpc.rs:3` both
describe themselves as local-only with no auth. Their defects are reachable only
by a process that already has the operator's filesystem access, which is not a
network-reachable defect and is outside this directive's scope.

**The legacy faucet is not corrected.** It is exposable and has the defects, but
`src/package.rs:30-41` ships it in the distribution `BINARIES` list alongside the
pre-economic stack, and its protocol and tests differ from the economic faucet's.
The directive is explicit that implementations should not be blindly replaced in
services whose requirements differ, so it is reported rather than changed. **It
remains an open, reachable defect** and is on the critical path below.

## The defect mechanism, corrected from my own earlier account

I previously described this as stalled connections exhausting a service's workers.
That was wrong in a way that mattered, and the correction makes the problem worse
rather than smaller:

* `Server::recv` (`tiny_http/src/lib.rs:380`) does not parse — it pops from a
  queue. Parsing happens on an internal `TaskPool` (`lib.rs:323`).
* `task_pool.rs:67-77` — *"If no thread is available, spawns a new one"*;
  `if waiting_tasks == 0 { add_thread(code) }`, **with no upper bound**.
* So **the worker count is irrelevant**, and the stall happens **before any of our
  code runs**. The rate limiter, the counters and `note_dropped_request` all sit
  after `recv()`. **The attack is invisible to the service's own instrumentation.**
* `request.rs:188-215` chooses the body reader from `content_length` **with no
  reference to the method**, and buffers `<= 1024` eagerly in a
  `while offset != content_length` loop with **no timeout**.
* `equal_reader.rs:70` allocates `vec![0; remaining_to_read]` **inside `Drop`**.

Two consequences worth stating plainly. A `GET`-only handler that never reads a
body is the **worst case** for the `Drop` allocation, not a mitigated one. And a
service that answers a rejected request without reading its body — which is the
correct thing to do — is precisely the one that pays the full declared length on
cleanup.

## What the corrections do

Both corrected services now own their socket. `Bounds` carries a method set and a
`require_content_length` flag so one transport can serve a POST-only JSON-RPC
service and a GET/HEAD-only observer without either accepting the other's verbs.

* **Observer** — `Bounds::observer()` sets **`max_body: 0`**. One byte is as
  refused as one and a half gigabytes, so there is **no size at which this surface
  reads a body** and therefore none at which it can be charged for one. `HEAD`
  announces the real `Content-Length` and sends no body, matching what tiny_http
  did for itself (`request.rs:449`, `response.rs:431`).
* **Economic faucet** — the cap is unchanged at `MAX_BODY_BYTES`; what changed is
  that an over-cap body is refused **before it is read**. And the rate limit now
  runs **after the head and before the body**, via `read_request_gated`.

### The ordering mistake, recorded because it was nearly shipped

The first faucet `serve_connection` put the rate limit *after* `read_request`. A
refused caller that declared a large body then still cost a full read deadline —
ten seconds of a worker, per connection, for a caller already decided against. A
test measured it: **"a refused caller cost 10.0171593s"**. Reading first and asking
afterwards is not a weaker fix, it is most of the defect kept.

## What the mutation controls established

| control | neutralized | result |
|---|---|---|
| A | observer `max_body: 0` → `usize::MAX` | **4 failed**, including both measured defects — and it *failed* rather than hung, because the read deadline independently caught it |
| B | observer method set gains `POST` | **1 failed** — only the profile assertion, because `route` independently refuses POST. Real defence in depth; the transport check's value is refusing the verb before any body handling, not the status code |
| C | `arm_read` deadline → `Ok(())` | **3 failed** in 10.6 s, no hang — unlike `econ_rpc`, where the same control hung three tests, because `max_body: 0` means no body read to hang in |
| D | occupancy `if now >= max` | **2 failed** in the transport suite — **and 0 in the observer suite, which exposed a real gap** (below) |
| E | `HEAD` body suppression | **1 failed** |
| F | faucet gate's `Err(429)` | **2 failed** — the new cost test **and the pre-existing attribution test**, the better signal of the two |

### The gap control D found

With the occupancy bound neutralized, **all 18 observer tests still passed**. They
were measuring the *read deadline*, which cuts a stalled connection fast enough
that a good client is served either way. The deadline bounds how **long** a
connection is held; nothing bounded how **many**.

The added test does — and establishes something worth saying plainly:
`accept_loop` serves each connection **inline on the accepting worker**, so at
`max_live: 4` against 2 workers **the permit never binds** and neutralizing it
changes nothing. At 1 it binds, and the control reports *"2 connections were served
at once against a bound of 1"*.

**So in the shipped configuration — `max_live: 32` against `DEFAULT_WORKERS: 2` —
concurrency is bounded at 2 by the workers, and the permit is a backstop for when
that count is raised.** Both bounds are real. The requirement is met. But it is met
by the worker count, not by the permit, and a report that said "bounded concurrent
connections" without saying which would be hiding the load-bearing part.

## Preserved

`route`, `Reply`, `Observation`, `SyncCounters`, `ObserveHandle` and the
`bind_hardened` signatures are untouched. The 7 existing observer tests and all 39
pre-existing faucet tests pass unchanged.
