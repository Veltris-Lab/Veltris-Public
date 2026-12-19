# Linux execution checklist

**Phase 127. Follow top to bottom on a fresh Debian 13 VM. No decisions are
required during execution.**

> Every decision this run depends on is already made and recorded elsewhere:
> distro and version in [Linux-Execution-Decisions.md](Linux-Execution-Decisions.md),
> capability contracts in [Linux-Deployment-Architecture.md](Linux-Deployment-Architecture.md),
> scenarios in [Linux-Validation-Design.md](Linux-Validation-Design.md), the
> lock design in [../release/Lock-Remediation-Plan.md](../release/Lock-Remediation-Plan.md).
> **Do not re-open any of them here.** If execution contradicts one, that is a
> finding: stop at it, fix it, validate the fix, and continue.
>
> **Order is fixed:** part A finishes and closes M3R, part B is M3B, and M3B
> does not start until M3R is closed. M4 follows M3B.
>
> Each step gives the **command**, the **expected** result, the **pass/fail**
> rule, and the **evidence** to capture. A step whose result cannot be observed
> is a **failure**, never a skip.

---

## Before A0 — bootstrap

Run once on the fresh VM, before anything else. It installs the packages and
the pinned toolchain, then reports readiness against what A0 checks. It
executes no checklist step and asserts no A0–A8 result.

<!-- label: command -->
```bash
./scripts/bootstrap-debian13.sh --repo "$PWD"
```

It ends with `READY` or names what is missing. **Take the VM snapshot after it
finishes and before A1 installs anything** — A6, A7 and B5 restore it.

## Conventions

`$DIR` is the node data directory, `$REPO` the checkout. Capture everything
into one directory per run:

<!-- label: command -->
```bash
export RUN=~/m3r-run-$(date -u +%Y%m%dT%H%M%SZ)
mkdir -p "$RUN"
```

Append to `$RUN/log.txt` as you go. Every step below that says *capture* means
write it there under the step's identifier.

**Two commands recur, so they are defined once.** The lock artifacts:

<!-- label: command -->
```bash
find "$DIR" -name '.frozen-lock' -o -name '.lock' -o -name 'wallet.vwlt.lock'
```

And the node's own view of itself:

<!-- label: command -->
```bash
veltris-node status --dir "$DIR"
```

---

# Part A — M3R Linux validation

## A0. Host

| | |
|---|---|
| **command** | `cat /etc/os-release; uname -r; systemctl --version \| head -1; nft --version; timedatectl` |
| **expected** | Debian 13; systemd present; nftables present; clock synchronised |
| **pass** | all five report, and `timedatectl` says `System clock synchronized: yes` |
| **fail** | a missing init system or firewall backend — stop, this is not the decided platform |
| **evidence** | full output, verbatim, into `$RUN/A0.txt`. **M3.2 requires distro and version in the report** |

Then take the baseline snapshot and name it. Steps A6, A7 and B5 restore it.

## A1. Toolchain and build

| | |
|---|---|
| **command** | `sudo apt-get update && sudo apt-get install -y build-essential curl git` then `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \| sh -s -- -y` |
| **expected** | rustup installs; `rust-toolchain.toml` pins 1.97.0 on first cargo invocation |
| **pass** | `cargo --version` reports **1.97.0** |
| **fail** | any other version — the pin exists so two builds of one commit use one compiler |
| **evidence** | `cargo --version`, `rustc --version` |

| | |
|---|---|
| **command** | `cd $REPO && cargo build --release` |
| **expected** | builds; the only warnings are the pre-existing dead-code ones in `faucet`, `net-sim`, `soak` |
| **pass** | `Finished \`release\`` and **no error** |
| **fail** | **any compile error in `src/proc_lock.rs` is the finding this whole part exists to catch.** Stop, fix, re-run from here |
| **evidence** | the tail of the build, and every warning naming `proc_lock.rs` |

> **This is the highest-risk step in the run.** The `#[cfg(unix)]` path has been
> type-checked by cross-target `cargo check` but has **never been compiled with
> a linker, and never executed**. Expect a defect here rather than being
> surprised by one.

## A2. Unit tests, Unix side

| | |
|---|---|
| **command** | `cargo test --release --lib proc_lock -- --nocapture` |
| **expected** | 10 tests, all pass |
| **pass** | `10 passed; 0 failed` |
| **fail** | any failure — note **which guarantee** by test name; they are named for G-1 to G-7 |
| **evidence** | the full test list with names |

One assertion inside them is Unix-only and is the reason `flock` was chosen
over `fcntl`: `contention_reports_what_it_can_about_the_holder` requires the
holder's pid to be **readable** on Unix, because `flock` does not prevent
opening the file. On Windows it is `None`. **This is a deliberate documented
difference, not a discrepancy.**

## A3. Integration tests — real processes

| | |
|---|---|
| **command** | `cargo test --release --test process_lock_lifetime -- --nocapture` |
| **expected** | 5 tests, all pass |
| **pass** | `5 passed; 0 failed` |
| **fail** | see the mapping below and stop at the first |
| **evidence** | full output |

| test | proves | on Linux this is |
|---|---|---|
| `a_second_process_cannot_acquire_a_live_lock` | cross-process exclusion | goal 2, contention |
| `a_forcibly_terminated_owner_leaves_no_permanent_blockage` | **the defect** | goal 2, **SIGKILL** — `Child::kill` is SIGKILL here, `TerminateProcess` on Windows |
| `a_child_does_not_inherit_its_parents_lock` | descriptor not inherited | goal 2, inheritance — **the `O_CLOEXEC` assumption, tested rather than trusted** |
| `a_lock_file_left_by_a_killed_process_does_not_block_a_later_start` | residue is inert | goal 3 |
| `helper_dispatch` | the harness itself | — |

**Reviewed for platform assumptions and found clean:** no `cfg` gates, no
`.exe`, no path separators, no shell invocation. `std::env::temp_dir()` resolves
to `/tmp`, and `Child::kill()` is the only call whose meaning changes — from
`TerminateProcess` to `SIGKILL`, which is the stronger test.

## A4. Signals, by hand

The suite covers SIGKILL. These three are the ones only a person can send.

**A4.1 SIGINT — the handler that always existed.**

| | |
|---|---|
| **command** | start a node, note its pid, `kill -INT <pid>` |
| **expected** | the node logs `stopped cleanly`, and exits 0 |
| **pass** | `stopped cleanly` in the journal **and** the lock is immediately re-acquirable |
| **fail** | a kill without a clean shutdown line |
| **evidence** | journal excerpt containing `stopped   N listener(s)` and `stopped cleanly` |

**A4.2 SIGTERM — what PE-3 fixed, and untestable on Windows.**

| | |
|---|---|
| **command** | start a node, `kill -TERM <pid>` |
| **expected** | **identical to A4.1** — the `termination` feature makes SIGTERM take the SIGINT path |
| **pass** | the same `stopped cleanly` sequence |
| **fail** | the process dies with no shutdown line. That means the feature is not active, and it is a **stop** |
| **evidence** | journal excerpt, beside A4.1's for comparison |

> The `ctrlc` `termination` feature is `#[cfg(feature)]` in the crate's **unix**
> module and appears nowhere in its Windows module. So A4.2 has **no Windows
> counterpart at all** — this step is the first and only evidence that PE-3 is
> fixed.

**A4.3 SIGKILL by hand, and the residue.**

| | |
|---|---|
| **command** | `kill -9 <pid>`, then `find` the lock artifacts, then start again |
| **expected** | files still present, containing the dead pid; the node starts anyway |
| **pass** | start succeeds with **no file removed by hand** |
| **fail** | any refusal mentioning a lock |
| **evidence** | the `find` output and `cat` of each lock file **before** the restart, and the successful start after |

## A5. Legacy sentinels

| | |
|---|---|
| **command** | with the node stopped, write a dead pid into each lock artifact, then start |
| **expected** | starts |
| **pass** | starts, and rewrites the files with its own pid |
| **fail** | any refusal |
| **evidence** | `cat` of each file before and after |

| | |
|---|---|
| **command** | repeat with the pid of a **live, unrelated** process — `echo $$ > "$DIR/wallet.vwlt.lock"` |
| **expected** | starts |
| **pass** | starts. A liveness *heuristic* would refuse here; a kernel lock does not care |
| **fail** | a refusal means something is reading the pid as a gate |
| **evidence** | the planted value, and the successful start |

## A6. systemd — the failure cascade

This is the step that justifies L-17. Restore the snapshot first.

| | |
|---|---|
| **command** | install the unit, `systemctl enable --now veltris-node`, confirm healthy, then `kill -9` the main pid |
| **expected** | systemd restarts it and it becomes healthy again |
| **pass** | **no operator action, no file deleted**; `systemctl is-active` reports `active`; `StartLimitBurst` **not** tripped |
| **fail** | `activating (auto-restart)` looping, or `failed` — the pre-fix behaviour, and a stop |
| **evidence** | `systemctl status` before and after, `journalctl -u veltris-node` across the restart, and elapsed time from kill to healthy (**recorded, not asserted**) |

Repeat three times in succession and confirm nothing accumulates.

| | |
|---|---|
| **command** | reset the VM without shutting down — the power-loss equivalent |
| **expected** | on boot, the unit starts and reaches health |
| **pass** | healthy after boot with no intervention |
| **fail** | any lock-related refusal |
| **evidence** | `journalctl -b` from the boot |

## A7. Upgrade and rollback across M3R

Restore the snapshot. This produces the evidence R-1 to R-4 of the remediation
plan were written for, and it is the **control** for the whole part: it must
first be shown that the old behaviour was broken.

| | |
|---|---|
| **command** | install a **pre-M3R** binary, start, `kill -9`, then start that same old binary again |
| **expected** | **it fails** |
| **pass** | it refuses, naming a lock file or contention. If it starts, the defect never existed as described and the milestone's premise is wrong — **stop** |
| **fail** | a clean start |
| **evidence** | the exact error text |

| | |
|---|---|
| **command** | leaving the residue untouched, install the **M3R** binary and start |
| **expected** | starts |
| **pass** | starts with no cleanup step of any kind |
| **fail** | any refusal |
| **evidence** | the start log, plus `find` showing the files were still there |

| | |
|---|---|
| **command** | now roll back: stop, confirm stopped, restore the pre-M3R binary **without** removing the lock artifacts |
| **expected** | **it fails** — the documented hazard, reproduced deliberately |
| **pass** | it refuses. This is what the runbook step exists for |
| **fail** | a clean start would mean the hazard is not real and the runbook should say so instead |
| **evidence** | the error, and the runbook section it corresponds to |

| | |
|---|---|
| **command** | remove the lock artifacts, start the old binary again |
| **expected** | starts |
| **pass** | starts |
| **evidence** | the removal, then the start |

Then execute M3.3's two upgrades and two rollbacks, **one of which must also
exercise the `deny_unknown_fields` config-restore hazard** in the same run.

## A8. Close M3R

| | |
|---|---|
| **command** | `cargo test --release` (whole suite), `./target/release/attack-sim --scenario all --seed 7`, `pwsh scripts/verify-docs.ps1` if available, or `scripts/verify-docs.sh` (written in M3B; the same checks, no PowerShell) |
| **pass** | library suite `0 failed`; attack-sim all-zero columns; L-16 empty |
| **known** | the `stress` bin carries **LR-1**, a load-sensitive flake reproduced on the unmodified baseline. It is not a regression and not a gate. The `net-sim` target carries **LR-2**, which on the M3R validation host failed about 3 runs in 10 (`net_sim.rs:1902`, `:2013`, `:2054`, one node left behind) on both sides of the M3R changes. It is likewise not a regression and not a gate: the gate is the library suite's `0 failed` |
| **evidence** | each summary block |

Then, and only then: mark M3R complete in the plan, record the commit, and note
any Windows/Linux behavioural difference found. **If any difference was found,
Linux is the source of truth** — update the documentation to match what Linux
does, rather than the reverse.

---

# Part B — M3B

**Do not start until M3R is closed.** Several scenarios below assert behaviour
M3R changes.

## B1. Apply the decided corrections

**Done:** `a42eff1` (PE-2), `18a91df` (PE-1, PE-4), `14da129` (F-A6-1).

Already decided; carry them out, do not re-litigate.

| | change | where |
|---|---|---|
| PE-1 | the config lives at `$DIR/node.toml`. Correct the architecture's layout table; `veltris-node` has **no** `--config` flag | architecture §3.1 |
| PE-2 | `install-node.sh:79` — **0700**, not 0750 | `install-node.sh` |
| PE-4 | remove `/var/log/veltris` from the layout; journald is the log | architecture §3.1 |

## B2. Write the four scripts

**Done:** `f1ea43a` (`service-node.sh`), `7713bd5` (`upgrade-node.sh`),
`1955c9c` (`firewall-node.sh`), `b3459a3` (`validate-deployment.sh`).

In this order, because the harness validates the other three and writing it
first invites tests shaped to what was built:

1. `service-node.sh` — C-4, against architecture §3.2
2. `upgrade-node.sh` — C-5/C-6/C-7, against architecture §3.4 **and §3.5**, which
   is the Windows rollback sequence step for step, including the
   confirmed-stopped gate before lock removal
3. `firewall-node.sh` — C-8, audit half **read-only and repeatable**
4. `scripts/validate-deployment.sh` — C-11, per validation-design §2:
   everything to stdout so a redirect captures the record; a scenario that
   could not run is a **failure**; `mktemp -d` per run; no performance
   thresholds

## B3. Execute

**Done:** run 3, 33 of 33, and L3 across a real reboot. Launch the harness
detached — `sudo systemd-run --collect -p StandardInput=null` with its output
redirected — not from an interactive terminal: two terminal-launched runs were
ended by a signal part-way through (F-B3-4).

| | |
|---|---|
| **pass** | **24 executed cases**, not 19 source blocks — six of them are the parameterised bad-port cases |
| **plus** | the six Linux-specific scenarios in validation-design §3.1 |
| **evidence** | the harness report, redirected to a file, complete |

## B4. Triage

**Done:** F-B3-1 to F-B3-16 — see the defect register in
[M3B-Linux-Validation-Report.md](../release/M3B-Linux-Validation-Report.md).

Every defect gets an identifier and is either fixed and revalidated or accepted
with reasoning. **Undocumented defects: 0.** A defect in Rust rather than in a
script is a protected-component question — **stop and ask**.

## B5. Documentation, verify-docs, report

**Done:** the report above; `scripts/verify-docs.sh`.

Write the Linux sections from the transcript, not from the design. Extend
`verify-docs` to cover Linux blocks (M3.6) and add any new operator document to
its list. Report against M3.1 to M3.6 individually, naming distro and version,
with **scenarios passed on Windows evidence, simulation or reasoning: 0**.

---

## Known platform differences, so they are not mistaken for defects

| | Windows | Linux | why |
|---|---|---|---|
| contention reports the holder's pid | `None` | the pid | the Windows exclusive handle blocks even reading the file; `flock` does not |
| `Child::kill()` | `TerminateProcess` | `SIGKILL` | same intent, stronger test on Linux |
| SIGTERM handling | not applicable | the SIGINT path | `ctrlc`'s `termination` feature is Unix-only |
| the `.lock` mechanism | `FILE_SHARE_NONE` | `flock(LOCK_EX\|LOCK_NB)` | both kernel-managed, both released on any process death |
| stopping a node | scheduled task plus process sweep | `systemctl stop` | supervision models differ in kind, not only syntax |

Anything **not** on this list that differs between the platforms is a finding.

## Linux-only code paths that have never executed

Found by sweeping `src/` and `tests/` for platform-conditional code. Each
activates for the first time on this run, so each is a candidate for the first
defect. Watch them in the step named beside it.

| | path | what it does on Linux | watch at |
|---|---|---|---|
| 1 | `src/proc_lock.rs`, `#[cfg(unix)]` | `flock(LOCK_EX\|LOCK_NB)` — the subject of M3R | A1, A2, A3 |
| 2 | `src/econ_ops/resources.rs`, `#[cfg(all(target_os = "linux", …))]` | reads `/proc/<pid>/statm` and `/proc/<pid>/stat` for RSS and CPU. Windows uses a different arm entirely | A8, and any `veltris-ops metrics` |
| 3 | `src/econ_wallet_store.rs` `restrict_permissions` | `chmod 0600` on the wallet file. **There is no Windows equivalent, so this has never run** | A5, and B3's wallet-permissions scenario |
| 4 | `src/storage_v2.rs` `sync_dir` | a real `File::open(dir).sync_all()`. On Windows it is a **no-op**, so directory-fsync failures cannot have been seen before | A8, and any storage scenario |

**Item 3 interacts with PE-2.** The directory becomes 0700 and the wallet file
becomes 0600 — both first-time behaviour. If the wallet-permissions scenario
fails, check which of the two is wrong before assuming either.

**Item 4 is the one that could fail on an unusual filesystem.** Opening a
directory to `sync_all` is legal on ext4 and not universally so. If storage
operations error on Linux where they never did on Windows, look here first.

### One capability that silently degrades

`src/soak.rs` samples RSS, handles, threads and CPU through a single
**PowerShell** call, guarded by `cfg!(windows)`. On Linux it returns an empty
map — by design, and the soak still runs.

**The trap is in the reporting, not the sampling.** The soak summary prints
`rss leaks: 0` and `handle leaks: 0` regardless, so on Linux those two lines are
**vacuous rather than reassuring**. Do not quote them as evidence of anything,
here or in M6's 24-hour soak. `veltris-ops` has a working Linux arm (item 2
above) and is the instrument to use instead.

This is recorded, not fixed: changing it is outside M3R and outside M3B.

## Related

- [Linux-Execution-Decisions.md](Linux-Execution-Decisions.md) — the decisions this executes
- [Linux-Deployment-Architecture.md](Linux-Deployment-Architecture.md) — capability contracts, and §3.5 the rollback sequence
- [Linux-Validation-Design.md](Linux-Validation-Design.md) — the 24-scenario catalogue
- [../release/Lock-Remediation-Plan.md](../release/Lock-Remediation-Plan.md) — the lock design and its guarantees
- [Runbooks.md](Runbooks.md) — R4, the rollback procedure this validates
- [../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) — M3R and M3B metrics, L-17, R-20
