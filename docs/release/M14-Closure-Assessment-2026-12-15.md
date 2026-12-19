# M-14: what this cycle actually changed, and what it did not

**M-14 was already recorded as met before this cycle began**, and the honest
assessment has to start there rather than claim a closure.

## What the record says

`docs/Mainnet-Criteria.md:184` — *"M-14 status: met (owner scope decision,
2026-10-02)"*. The reasoning: M-14's reference to `POST /wallet/send` names a
concrete unauthenticated spending interface that the replacement architecture does
not ship, and **"the absence of any network-accessible wallet-spending RPC meets
M-14's security objective"**, with the local `veltris-node send` queue — whose
trust boundary is OS filesystem access control — accepted as equivalent to the
Unix-socket authorization the criterion names.

So M-14 is met **by absence**. This cycle did not close it, because it was not
open.

## What this cycle did change: the condition that status rests on

"Met by absence" is true only while the absence holds. Before this cycle it was
**one `bind()` call away from being false**: anyone wiring `econ_rpc` into a
shipped binary would have exposed 36 methods — `sendtoaddress`, `sendmany`,
`importprivkey`, `dumpprivkey`, `stop` among them — with no authentication at all,
and M-14 would have silently become untrue with no test failing.

That is no longer possible. `RpcServer::bind` now routes through `bind_full` with
`credential: None`, and `token_configured` is a **separate field** from
`authenticated`, so no credential configured means every wallet, admin and unknown
method is **refused** rather than open. A future integrator gets a read-only
service by default and must deliberately pass a credential to get anything more.

**The status changes in kind, not in value:** from *met because the interface does
not ship* to *met because the interface, if it ever ships, fails closed.* The
second does not depend on nobody touching it.

## A hole in the "absence" reasoning, found while checking it

The record's claim is that no shipped binary exposes an `econ_rpc` listener. That
is **not quite right**, and it is worth recording precisely:

* `src/econ_ops_cli.rs` is a shipped `[[bin]]`.
* It dispatches `"bench" => run_bench(&o)` (`econ_ops_cli.rs:306`).
* `bench_rpc_latency` (`src/econ_ops/bench.rs:440`) calls
  `RpcServer::bind_hardened(node, "127.0.0.1:0", 2, hardening)` at line 496.

So `veltris-econ-ops bench` **does** bind an `econ_rpc` listener from a shipped
binary. Three qualifications matter, and none of them is "the record was wrong":

1. It binds **loopback only**, on an **OS-chosen ephemeral port**, for the
   duration of one benchmark. That is not "network-accessible", so the scope
   decision's conclusion survives.
2. But the **dispatcher served all 36 methods regardless of what the benchmark
   posted.** The bench itself calls only `getblockcount`, `getchaininfo` and
   `getmempoolinfo`. Any local process that found the port could have called
   `sendtoaddress`. The protection was the port's obscurity and its lifetime —
   mitigation by duration, not by design.
3. **After this cycle that listener is read-only**, because `bind_hardened` also
   fails closed. The three methods the benchmark calls are all `Chain` class and
   stay open, so the benchmark is unaffected — verified, not assumed.

This is recorded here rather than as an edit to `Mainnet-Criteria.md`: the met
status is an owner decision and not mine to amend. What is offered is the fact
that the reasoning had a reachable counterexample, and that the counterexample is
now harmless.

## What M-14's five stated requirements look like now

| | requirement | state |
|---|---|---|
| 1 | Per-method authorization, especially for spending | **closed** — 18 of 36 methods gated; `importprivkey` refused in every configuration |
| 2 | Fail closed when credentials or permissions are absent | **closed** — structural, via a separate `token_configured` field |
| 3 | Bounded HTTP read deadlines beyond byte limits | **closed** — absolute deadline re-armed before every read, which bounds a single blocking read |
| 4 | Reject slow/incomplete/malicious requests without exhausting workers | **closed** — bounded head, bounded body, no allocation sized by a declared length, no cleanup read, bounded occupancy |
| 5 | Removing either protection fails the intended tests | **closed** — demonstrated five times over, below |

### The controls, run rather than asserted

| control | effect |
|---|---|
| read deadline removed | 2 tests fail **and 3 hang past 60 s, killing the process** — the original defect, reproduced |
| body cap removed | 2 fail, including the live 1.5 GB declaration; finishes in 10 s rather than hanging, which shows the two protections are independent |
| occupancy bound removed | 2 fail |
| head cap removed | 1 fails |
| authorization gate neutralised | **the same 10 of 14 socket tests** as before the transport change — authorization is unchanged and still load-bearing |

## What is still not closed

* **A general HTTP server this is not**, and does not try to be. Chunked
  encoding, keep-alive, pipelining, obs-fold, `Expect: 100-continue`, upgrade,
  compression and trailers are refused rather than handled. If a future
  integrator needs any of them, the answer is a vetted crate, not an extension
  here.
* **A dispatch that hangs cannot be interrupted.** The total budget is checked
  before dispatch starts, because work already begun cannot be cancelled without a
  cancellation mechanism this service does not have. A method that blocks for ever
  still holds its worker — bounded now by occupancy rather than by time.
* **The other `tiny_http` users are untouched** and still carry both defects:
  `src/econ_faucet/server.rs`, `src/econ_node/observe.rs`, `src/explorer.rs`,
  `src/faucet.rs`, `src/pool.rs`, `src/rpc.rs`, `src/gpu_miner.rs`. This was scoped
  to `econ_rpc` deliberately. **The observer surface is the one to look at next**,
  because unlike `econ_rpc` it *is* bound by a shipped node.
