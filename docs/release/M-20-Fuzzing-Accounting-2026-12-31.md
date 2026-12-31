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
