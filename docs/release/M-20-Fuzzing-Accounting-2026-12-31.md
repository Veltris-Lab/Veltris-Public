# M-20 — how much of the CPU-week is already satisfied

**Answer: none of it. Zero, not "partially".** Written 2026-12-31, from the
workflow configuration and a measured local run, not from an estimate.

## What the criterion asks for

[Mainnet-Criteria.md](../Mainnet-Criteria.md) M-20:

> `cargo-fuzz` runs continuously against the 14 targets; findings are triaged; a
> published run of ≥1 CPU-week is clean

Three separate requirements: coverage-guided `cargo-fuzz`, continuously, and one
published clean run of ≥1 CPU-week. 1 CPU-week is **604,800 CPU-seconds**.

The "14 targets" is stale. There are now **23**: `fuzz-smoke --target m20` is
the fourteen the criterion names, and `shipped` is the nine `veltris-node`
targets added beside them. The criterion has never been renumbered; the extra
nine are covered by the same accounting below.

## What exists, and what it is worth against that

**`fuzz-smoke` — a deterministic sweep, and it is not `cargo-fuzz`.**
`ci.yml` runs `./target/release/fuzz-smoke` as a MANDATORY step of the
`simulations` job, on every push. Measured here on 2026-12-31:

```
===== fuzz-smoke PASS =====
  targets:     23
  executions:  11766
  failures:    0
elapsed: 14.97 s
```

Default is 500 iterations per target with a fixed seed. It is a reproducible
smoke sweep over pre-chosen input shapes — valuable, and it is what catches a
panic on a malformed frame before it ships. It is **not coverage-guided**, it
does not accumulate a corpus, and it does not grow its reach the longer it runs.
By the criterion's own words it is not the thing being asked for, so it
contributes **0 CPU-seconds** toward the CPU-week.

Even if it were counted generously at ~15 CPU-seconds a run, 604,800 seconds
would need about **40,000 CI runs**. The repository has not had 40,000 pushes.

**`nightly-libfuzzer` — the real thing, and it had never run.**
`fuzz.yml` carries a `nightly-libfuzzer` job that installs `cargo-fuzz` and
fuzzes each target for 180 s. Its schedule is **commented out**, so it only ever
ran on `workflow_dispatch` — and the whole **`fuzz` workflow was
`disabled_manually`**, so it could not be dispatched either. `gh run list
--workflow fuzz.yml` returned nothing at all. Not one `cargo-fuzz` execution has
ever happened in this repository's CI.

That is the actual reason M-20 sits at zero. It was not a shortfall of machine
time. The workflow was switched off.

## What was done about it today

The workflow is **enabled** (2026-12-31) and dispatched once, as a probe:
**run `52980429838`**, 23 targets × 180 s. Its job is to retire one unknown that
no amount of planning retires — **whether this crate builds under nightly with
libFuzzer's sanitizer at all.** Nothing has ever tried. If it does not build,
every plan below is void and the first real task is the build, not the fuzzing.

The probe is about 69 minutes of fuzzing. That is 0.68% of a CPU-week and is not
presented as progress toward it.

### What the probe found

**It builds.** `cargo-fuzz` compiled this crate under nightly with libFuzzer's
sanitizer and fuzzed at ~29,000 executions a second. The unknown is retired, and
retired positively: the CPU-week plan below is reachable.

**And it found a crash on its thirteenth target, `rpc_route`, at execution
59,217:**

```
thread '<unnamed>' panicked at src/fuzz.rs:256:9:
RPC output leaked the node private key
```

**The output did contain the key, and it was not a disclosure.** The fixture
wallet is `Wallet::generate()`, so its key is new in every process and cannot
have come from a corpus — the only way it reaches an input is that something read
it out of a comparison, and that something was the assertion itself. An
instrumented `contains` feeds its operand into libFuzzer's dictionary, and the
log shows the 64-hex token arriving as `DE: "b60dc834…"` shortly before the
panic. The downloaded crash input carries that same string verbatim. Its first
byte selects `POST /mining/submit`, whose body is parsed as a `Block`, and the
route answers:

```
{"error":"invalid block JSON: invalid type: string \"b60dc834…\",
 expected u64 at line 1 column 67"}
```

`serde_json` quotes the offending value. **The fuzzer put the key in and got it
back.** Reproduced and asserted in `tests/rpc_route_echo_triage.rs`.

The assertion now tests the property it was always meant to test, through one
shared predicate: `fuzz::key_disclosed` is true when the output contains the key
**and the request did not**. A real disclosure still fails it, and a negative
control asserts both directions. `explorer_decode` carried the identical
assertion and had the identical defect waiting; it is corrected the same way.

Two things are recorded rather than fixed. The prototype RPC reflects arbitrary
request content in its JSON error bodies — reachable only from `attack-sim`,
`bench` and the fuzz module, and from **none of the four shipped participant
binaries**, so it is not a participant exposure and the prototype is frozen. And
ten of the 23 targets were never reached, because the job stops at the first
crash.

**None of this advances M-20.** The first cargo-fuzz run this project has ever
had spent 69 minutes and found a defect in the instrument that was watching.
That is still worth having: the instrument would have failed the same way on
every subsequent run, including a 168-hour one.

### The correction verified, and one number worth knowing before committing a week

Run `52987973688`, at `fb636e6`: **all 23 targets, 181 seconds each, clean.**
Twenty-three `Done` lines, no crash, no artifact. **119,716,363 executions** for
4,163 CPU-seconds — 0.69% of a CPU-week, which is what the probe was budgeted
for and all it is claimed to be.

What the per-target rates show is worth recording before 168 CPU-hours are
committed, because equal time does not buy equal coverage:

| target | executions in 181 s | rate |
| --- | --- | --- |
| `merkle_proof` | 12,322,545 | ~68,000/s |
| `pool_share` | 11,287,223 | ~62,000/s |
| `explorer_decode` | 294,393 | ~1,600/s |
| **`index_recovery`** | **1,330** | **~7/s** |

`index_recovery` is roughly ten thousand times slower per execution than the
fastest target — it does filesystem work per input, so a 3 h 40 m shard buys it
about 92,000 executions where `merkle_proof` would get nine hundred million. That
is not a defect and the plan is not being redesigned around it. It is a limit on
what a uniform CPU-week actually buys, and stating it now is better than
discovering it in the receipt.

## The bounded plan for the CPU-week, on free hosted infrastructure

This repository is public, so GitHub-hosted standard runners cost nothing. The
binding limits are the **6-hour job cap** and the free plan's concurrent-job
allowance.

| | |
| --- | --- |
| shape | matrix of 23 targets × 2 shards = 46 jobs |
| per job | `-max_total_time=13200` (3 h 40 m), inside the 6 h cap with room for the `cargo-fuzz` install |
| total | 46 × 13,200 = **607,200 CPU-seconds ≥ 604,800** |
| wall time | ~8–11 hours in two or three waves, depending on the concurrency allowance; more waves changes the wall time and not the total |
| supervision | **none.** It is dispatched and it reports. No owner involvement at any point |
| cost | nothing |

Each job uploads its corpus and any crash artifact, and the run publishes a
receipt naming the commit, the per-target seconds, and the total. "Published" in
the criterion means exactly that receipt being readable by someone who was not
here.

**Order: the probe first, the CPU-week second.** Committing 168 CPU-hours to a
toolchain that may not compile is how a week of machine time becomes a week of
nothing.

## What a clean CPU-week would and would not establish

It would satisfy M-20 as written, and nothing else. It is not a security audit,
it does not touch **M-11**, and it is not evidence about consensus, the wallet
or the network. A crash found during it is a finding to triage — which is also
part of the criterion — and not a failure of the plan. It is the plan working.
