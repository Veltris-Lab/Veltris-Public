# Regression results for the audit candidate

**Read §1 before any number in this file.** The commit the regression ran on and
the commit frozen as the audit candidate are not the same commit, and we are not
going to blur them.

---

## 1. Which commit was tested

| | |
|---|---|
| **Full regression executed on** | `8b7de6a` — *"fix(harness): account for the comparator I imported without recording it"* |
| **Audit candidate frozen at** | `c94809c` — *"fix(harness): the default I wrote pointed nowhere, and I overstated the fix"* |
| **Difference between them** | three files, 35 insertions, 5 deletions |

```
$ git diff --stat 8b7de6a..c94809c
 harness/CHANGES-SINCE-IMPORT.md         | 32 ++++++++++++++++++++++++++++++--
 harness/MANIFEST.current.sha256         |  4 ++--
 harness/tests/build-provenance.test.mjs |  4 +++-

$ git diff --name-only 8b7de6a..c94809c -- src tests Cargo.toml Cargo.lock \
      build.rs rust-toolchain.toml scripts | wc -l
0
```

**No full Cargo regression has been run on `c94809c` itself.** What carries, and
why:

* The Rust library and integration suites compile and run `src/`, `tests/`,
  `Cargo.toml`, `Cargo.lock`, `build.rs` and `rust-toolchain.toml`. `c94809c`
  changes **none** of them, as the second command above shows. The 2,128 + 92
  results therefore describe the same compiled code.
* The one file `c94809c` changes that is *executed* by anything is
  `harness/tests/build-provenance.test.mjs`, which the Rust regression does not
  run. It was re-run directly at `c94809c`: **50 passed, 0 failed, node exit 0**,
  §4 below.
* `tests/harness_guard.rs`, which reads the harness tree including the changed
  files, was re-run at `c94809c`: **10 passed, 0 failed**.
* `cargo fmt --all --check` is clean at `c94809c`.

That is the honest position: the heavy suite belongs to `8b7de6a`, the two
suites that could be affected by the delta were re-run at `c94809c`, and we are
not claiming a green full regression on `c94809c`.

---

## 2. The accepted run — both halves, exit codes from the process

```
lib   exit=0
tests exit=0
```

Exit statuses were read from the process itself. We say this explicitly because
an earlier report of ours quoted an exit code taken through a `tail | sed`
pipeline, which reported `sed`'s status rather than the program's.

### Library

```
test result: ok. 2128 passed; 0 failed; 4 ignored; 0 measured;
             0 filtered out; finished in 1153.70s
```

Zero `FAILED` lines, zero `error` lines, zero failing tests.

### Integration

| | |
|---|---|
| result lines | 92 |
| `ok` | **92** |
| `FAILED` | 0 |
| error lines | 0 |
| assertions passed | **2,623** |
| ignored | 18 |
| targets reporting zero tests | 27 |

**All 92 targets executed.** This matters because Cargo stops at the first
failing target: the previous run reached only 62 of 92, leaving 30 never
executed. A "92" here is a count of targets that ran, not of targets that exist.

The 27 zero-test targets decompose exactly, with nothing left over:

| | |
|---|---|
| 11 | binary targets with no `#[test]` |
| 11 | `#![cfg(cuda)]` |
| 5 | `#![cfg(unix)]` — **contain no tests at all on Windows**, register §4 |

---

## 3. sd616 — the disposition of the one intermittent

`econ_node::send::tests::sd616_a_consumer_never_sees_an_entry_before_it_is_verified`
**passed** in the accepted run. In the immediately preceding run it **failed**,
on identical source.

It did not fail on the property it checks. It failed on its own vacuity guard at
`src/econ_node/send_tests.rs:1554` — the location the compiler itself reported,
`panicked at src\econ_node\send_tests.rs:1554:5` — whose message is:

> THE WATCHER NEVER READ THE ENTRY AT ALL, so it could not have caught a bad one
> either. A test that cannot observe the thing it is checking is not evidence.

The shape: a watcher thread polls `fs::read` in a `yield_now()` loop; the test
publishes 32,768 bytes, sleeps **60 ms**, stops the watcher, and requires
`sightings > 0`. Under load the watcher misses the whole window.

| run | sd616 |
|---|---|
| gate 5 | ok |
| gate 6 | ok |
| gate 7 | ok |
| gate 8 | ok |
| **gate 9** | **FAILED** |
| gate 10 (accepted) | ok |

The only run that failed is the one during which we were executing concurrent
`cargo build --release` and `cargo test --bin package` against the same
workspace. The corroborating measurement is the clock: **1647.14 s contended
versus 1153.70 s uncontended**, −30% on identical source.

**Disposition: a load-sensitive test, not a product defect.** We are keeping the
test as written. A guard that refuses to report an unearned pass is the
behaviour we want, and this is the second time this year a timing assumption in
a test — not in the product — has produced an intermittent.

---

## 4. The suites that police this package

| suite | where it ran | result |
|---|---|---|
| `tests/harness_guard.rs` | inside the full run, and again at `c94809c` | **10 passed / 0 failed** (0.62 s) |
| `src/package.rs` unit tests | inside the full run | **15 passed / 0 failed** (0.38 s) |
| `harness/tests/build-provenance.test.mjs` | **standalone `node`, not part of the 92** | **50 passed / 0 failed, node exit 0** |

The third row needs its correction stated. The Rust regression does **not**
execute the `.mjs` provenance suite: `tests/harness_guard.rs` references that
file only at line 185, as text, for the host-path scan. And the 50/50 we first
reported was obtained with three environment variables we had set and had not
declared as a precondition; run with no overrides the suite gave **1 PASS, 1
FAIL, 49 unexecuted, node exit 1**, because the default signed-release path
resolved inside the repository where the input is not. The default was corrected
in `c94809c` and the suite now gives 50/50 with **no environment setup**. The
50 passing controls and their negative-control evidence are preserved.

---

## 5. Other acceptance checks at the frozen commit

* `cargo fmt --all --check` — **clean**.
* The twelve protected consensus modules — `git diff --stat 58353ac..HEAD`
  **empty**; `git log --format=%H 3bba3eb..HEAD` over those twelve paths prints
  exactly `58353ac90bf86421f4d145a6068756bb40aba542`, the single reviewed H-3
  exception of 2026-10-02.
* Feature configuration — `default = []`; `experimental-ap1` is excluded three
  ways and `ap1-client.exe` does not appear in the release build output.
* Working tree — 0 modified files; 4 untracked, all approved
  (`cuda/device_check.cu`, `cuda/seed_hash_check.cu`, and the two 2026-10-14
  rehearsal directories under `docs/launch/`).

## 6. The gate across the cycle — every step an addition

| point | library | integration assertions |
|---|---|---|
| recorded baseline | 2,068 | — |
| + 26 `econ_rpc` transport | 2,094 | — |
| + 5 `Sid::from_sid_string` | 2,099 | 2,572 |
| + 19 observer, + 9 economic faucet | 2,127 | 2,600 |
| + 12 legacy faucet (bin target) | 2,127 | 2,612 |
| + 1 `econ_rpc` rate-limit socket test | 2,128 | 2,613 |
| + 10 integration assertions (accepted run) | **2,128** | **2,623** |

**2,068 is a strict subset of 2,128.** No test was removed or renamed at any
point in this cycle.

## 7. Earlier runs, preserved

`docs/release/evidence/regression-2026-12-16-final.md` records the run on
`b5b8c60` (2,128 / 0 / 4; 92 targets; 2,613 assertions) and
`regression-2026-12-15-*.md` record the two before it. The failing run on
`c4e245f` — library exit 101 with the sd616 failure, integration exit 101 with
three failing harness-guard tests and only 62 of 92 targets reached — is
described in [`00-Audit-Candidate.md`](00-Audit-Candidate.md) §6 and its logs are
retained. **We did not delete a failing run to make this package look better.**
