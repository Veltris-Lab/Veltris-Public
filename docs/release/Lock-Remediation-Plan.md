# Process-lock remediation — implementation plan

**Phase 127. PE-5 and PE-3. PLAN ONLY — no code written.**

> Approved as a public-testnet launch blocker. PE-5 (the Unix lock is a sentinel
> file with no liveness check) and PE-3 (SIGTERM is not handled on Unix) are
> remediated together, because fixing PE-3 alone makes the graceful path clean
> while SIGKILL still blocks the next start — a partial fix that reads as a
> complete one.
>
> **Milestone placement.** This is not M3B work; M3B is deployment validation.
> Proposed as **M3C — process-lock remediation**, sequenced after M3B and before
> M4, and requiring a Phase-127 plan amendment. If the fix lands *before* M3B
> execution begins, M3B validates it rather than documenting around it, which is
> the better outcome — a Linux host is exactly where it can be proved.
>
> **L-16 is unaffected.** None of the four lock sites is among the twelve
> protected consensus and wire-protocol modules. `frozen_runtime.rs` is adjacent
> in name only.

---

## 1. Every lock implementation and acquisition site

### 1.1 Implementations — four copies of one design

| | type | file | lock path | Unix `remove_on_drop` |
|---|---|---|---|---|
| L-A | `FrozenDirLock` | `src/frozen_runtime.rs:191` | `<dir>/.frozen-lock` | **true** |
| L-B | `DirLock` | `src/storage_v2.rs:298` | `<dir>/.lock` | **true** |
| L-C | `WalletLock` | `src/econ_wallet_store.rs:411` | `<wallet>.lock` | **true** |
| L-D | `StoreLock` | `src/econ_pool/store.rs:377` | `<store>.lock` | **true** |

All four are the same code: Windows opens with `share_mode(0)` for a mandatory
handle lock and never removes the file; Unix uses `create_new` and removes the
file in `Drop`. The comments say so — L-C's doc comment reads "Mirrors
`FrozenDirLock` — no new lock design" — but the sharing is by copy, not by
abstraction, which is why the same defect exists four times.

**L-D is never acquired outside tests.** `StoreLock::acquire` has no production
call site; the only callers are `src/econ_pool/tests.rs`. It is fixed anyway,
for consistency and because leaving one copy of a corrected design behind is how
the next person reintroduces it.

### 1.2 Acquisition sites

| | site | lock | what it guards | reached by |
|---|---|---|---|---|
| A-1 | `src/econ_chain.rs:413` | L-A | the economic chain directory | **`veltris-node`, `veltris-faucet`, `veltris-ops`** — the deployed path |
| A-2 | `src/frozen_runtime.rs:384` | L-A | a frozen-runtime directory | `veltris-frozen-node`, `frozen-soak` |
| A-3 | `src/chain.rs:533` | L-B | the legacy chain data directory | legacy node stack, `soak` |
| A-4 | `src/econ_wallet.rs:628` | L-C | one wallet file | wallet open, everywhere |
| A-5 | `src/soak.rs:2188` | L-B | **a probe, not a guard** | `soak` fault `SecondWriterLock` |
| A-6 | `src/soak.rs:2467` | L-B | **a probe, not a guard** | `soak` zombie check after shutdown |
| A-7 | `src/storage_v2.rs:1335`–`1344` | L-B | unit test | test only |
| A-8 | `src/econ_wallet_store_tests.rs:345` | L-C | unit test | test only |
| A-9 | `src/econ_pool/tests.rs:1850`–`1857` | L-D | unit test | test only |

**A-5 and A-6 are behavioural dependencies and need naming before anything
changes**, because they use lock acquisition as an oracle rather than to take a
lock:

- **A-5** acquires against a node that is *alive* and requires failure. Under
  `flock` this still fails, because the live process holds the lock. **Semantics
  preserved.**
- **A-6** acquires against every data directory *after* shutdown and requires
  success, treating failure as a surviving zombie. Under `flock` a dead process's
  lock is already released, so this succeeds. **Semantics preserved, and
  strictly more accurate** — today a node killed abruptly leaves a file and A-6
  reports a zombie that does not exist.

Both improve. Neither needs rewriting. That is worth verifying rather than
assuming, and §9 gives it a test.

---

## 2. The proposed abstraction

**One new module, `src/proc_lock.rs`, holding the only lock implementation in
the tree.** The four existing types become thin wrappers that keep their own
names, paths and error types and delegate the mechanism.

### 2.1 The contract

`ProcessLock::acquire(path) -> Result<ProcessLock, LockError>` with these
guarantees, stated as the contract the tests enforce:

| | guarantee |
|---|---|
| G-1 | While a `ProcessLock` is alive, **no other open file description may hold it** — in this process or any other |
| G-2 | The lock is released when the holding process **exits by any means**, including SIGKILL, and including a host that loses power |
| G-3 | The **existence of the lock file means nothing.** A leftover file from any prior release, or from this one, never blocks acquisition |
| G-4 | The lock file is **never removed** while the mechanism may be in use — no `remove_on_drop` on any platform |
| G-5 | Acquisition is **non-blocking**: contention returns immediately, never waits |
| G-6 | The lock is **not inherited by spawned children**, so a child outliving its parent does not hold the parent's lock. On Unix a child shares the parent's lock descriptions between `fork` and `exec`, so dropping a `ProcessLock` releases it explicitly rather than relying on close (F-A8-1, below) |
| G-7 | On contention the error carries the **owning PID when it can be read**, as diagnosis only — the OS lock is authoritative, the PID is a hint |

**G-4 is the one that looks like a regression and is not.** Deleting the lock
file races: process X unlinks while process Y has the same path open, Y then
locks a now-unlinked inode, and Z creates a fresh file and locks that. Two
holders, two inodes, one directory. Under a real OS lock the file is only ever a
handle to lock — never a signal — so it stays.

**G-6 needs verification, not assumption.** Rust's std opens files with
`O_CLOEXEC` on Unix, so a lock fd should not survive into an `exec`'d child.
`veltris-ops cluster --processes` and the soak harnesses both spawn node
children, so a mistake here would produce a lock held by a child nobody
associates with it. §9 tests it explicitly.

**What Linux showed (F-A8-1, M3R validation A8, 2026-09-26).** `O_CLOEXEC` is
correct but incomplete. `fork` (and `posix_spawn`) duplicates every descriptor
into the child, and `O_CLOEXEC` closes those copies only at `exec`. For that
window the child holds the parent's open file descriptions, and a `flock` lives
on the description, not on the descriptor -- so closing the parent's descriptor
did not release the lock while a sibling thread was spawning. A thread that
dropped a lock and re-acquired it at that moment was refused, with the error
naming its **own** pid. In `tests/storage_v2_atomic_recovery` this failed 17 of
200 parallel runs, across 8 tests; 0 of 200 single-threaded, and 0 of 300 with
the one spawning test skipped. Windows is not exposed to it, by construction
rather than by observation: std handles are not inherited there.

The fix (`b218957`): `Drop` for `ProcessLock` calls `flock(fd, LOCK_UN)` before
the file closes, which releases the lock on the shared description, forked
copies included. On Windows the same call is a no-op, because share-mode
exclusion ends at close and no inherited copy exists. The file is still never
removed (G-4). Afterwards: 0 of 500 parallel runs failed. The regression test is
`proc_lock::tests::dropping_the_lock_releases_it_while_an_inherited_copy_is_open`
(U-11), Unix-only. I-4 is unaffected -- a child that has `exec`'d holds nothing --
but it never covered the pre-`exec` window, which is where the defect was.

### 2.2 Why `flock(2)` and not `fcntl(F_SETLK)`

Both are kernel-managed and both satisfy G-2. `flock` is correct for this use
and `fcntl` is subtly wrong for it:

- **POSIX record locks are per-process.** Two open file descriptions in the same
  process do not conflict under `fcntl`. The existing test at
  `storage_v2.rs:1335` acquires twice in one process and requires the second to
  fail — under `fcntl` it would **pass silently**, and so would a real
  double-open bug. `flock` conflicts between distinct open file descriptions
  even within one process, which is the semantics the tests already assume.
- **`fcntl` locks are released when the process closes *any* fd to the file** —
  the classic footgun, and this codebase reads and writes files in the locked
  directory constantly.
- `fcntl`'s one advantage is NFS. A chain store on NFS is already a bad idea for
  an append-only log with `fsync` ordering requirements, and §3 of
  Infrastructure-Requirements does not contemplate one.

**Recommendation: `flock` with `LOCK_EX | LOCK_NB`.** Record the NFS limitation
in the operator documentation rather than designing for it.

### 2.3 Shape

```
src/proc_lock.rs
    pub struct ProcessLock        // holds File + PathBuf
    pub enum LockError            // Contention { path, holder: Option<u32> }, Io
    impl ProcessLock
        pub fn acquire(path: &Path) -> Result<ProcessLock, LockError>
        pub fn path(&self) -> &Path
    // no Drop that removes anything; the File's own Drop closes the
    // descriptor, which is what releases the lock
```

<!-- label: illustrative -->

The four call sites keep their public types and error enums, so **no caller
outside the lock modules changes**. `ChainIntegrationError::LockContention`,
`WalletStoreError::LockContention`, `PoolError::LockContention` and
`RuntimeError::Lock` all stay exactly as they are.

---

## 3. Windows behaviour, before and after

**Before.** `OpenOptions` with `share_mode(0)` — `FILE_SHARE_NONE` — so no other
handle may open the file while this one is held. The OS releases the handle on
process termination however it terminates. The PID is written into the file.
`remove_on_drop` is already `false`, and the comment at `storage_v2.rs:324`
explains why: a leftover file is harmless because locking is by handle, not by
existence.

**After: behaviourally identical.** The same `share_mode(0)` open, the same
non-removal, the same PID write. What changes is that the code lives in
`proc_lock.rs` instead of in four places.

**This is the point of the design.** Windows already has the semantics G-1 to
G-5 describe; the remediation is making Unix match Windows, not inventing
something new for both. The Windows risk in this change is therefore
refactoring risk only, which the existing tests already cover.

One nuance to preserve exactly: the Windows open uses `.create(true)`, **not**
`.create_new(true)`. The Unix path must move to `.create(true)` as well — that is
precisely what makes G-3 true and what makes legacy files a non-issue (§5).

---

## 4. Linux behaviour with kernel-managed locking

**After the change**, acquisition is: open the path with
`read(true).write(true).create(true)`, then `flock(fd, LOCK_EX | LOCK_NB)`.

| event | before | after |
|---|---|---|
| clean shutdown (SIGINT via `systemctl stop`) | `Drop` unlinks the file; next start fine | fd closed, kernel releases; next start fine |
| **SIGTERM from outside systemd** | process dies, **file remains**, next start refused | kernel releases; **next start succeeds** |
| **SIGKILL, OOM killer** | process dies, **file remains**, next start refused | kernel releases; **next start succeeds** |
| **power loss, hypervisor reset** | **file remains**, next start refused | nothing was ever persisted; **next start succeeds** |
| second live process | refused — correct, for the wrong reason | refused by the kernel — correct |
| stale file from any prior run | **refused** | ignored; the file is opened and locked |

The failure that motivated this disappears: `Restart=on-failure` no longer
retries into a permanent refusal, `StartLimitBurst` is no longer tripped by it,
and a seed host no longer stays down after a power cut until a human deletes a
file.

**The error message must change with the mechanism.** Today's text — "another
frozen node may be running; remove it if you are sure no node is using this
directory" — becomes actively wrong under `flock`: removing the file does not
help and invites the G-4 race. The replacement states the fact and, where the
PID is readable, names it. **`verify-docs` enforces this**: it checks 14 quoted
messages in the documentation against `src/`, so an error-string change that
does not update `Troubleshooting.md` fails the build. That is a feature here,
not an obstacle.

---

## 5. Legacy `.frozen-lock` files from older releases

**No migration step, no cleanup command, no operator action.** The fix makes
legacy files inert by construction:

- old releases left `.frozen-lock`, `.lock`, `wallet.vwlt.lock` behind on any
  abrupt exit, containing a PID;
- the new implementation opens with `create(true)`, which **opens an existing
  file** rather than failing on it, and then takes a kernel lock on the
  descriptor;
- a file left by a dead process carries no lock, so the `flock` succeeds
  immediately.

The stale file is read for its PID only, to enrich a contention message, and a
PID that no longer exists simply yields no hint. **Nothing about the file's
existence gates anything.**

Two consequences to write down:

1. **Existing installations need no preparation before upgrading.** A host
   currently wedged by a stale lock is *unwedged* by installing the new binary.
2. **The lock files become permanent fixtures** of a data directory rather than
   transient. Backup and packaging guidance should exclude them — they are
   process state, not data — and `Node-Operator-Guide.md`'s data-directory
   listing already names `wallet.vwlt.lock`, which stays accurate.

---

## 6. Upgrade and rollback compatibility

**Upgrade (old → new): safe, and it repairs.** The new binary tolerates whatever
the old one left. No ordering requirement, no config change, no data format
change. Nothing in the on-disk chain, wallet or index format is touched by this
work.

**Rollback (new → old): a real hazard, and the reason this section exists.**

The new implementation never removes the lock file, so after running the new
binary a lock file is **always present**. An older binary uses `create_new` and
treats presence as contention — so **a rollback to any pre-fix release fails to
start**. Observed on Linux (M3R validation A7): the message names no node and no
process -- it says the wallet could not be opened (`LockContention`) and advises
restoring `wallet.vwlt` from a backup, which is the wrong remedy here.

This is the same shape as the known `deny_unknown_fields` config hazard: a
rollback that restores the binary without also restoring what the binary
expects. Mitigations, in order of preference:

| | mitigation | where |
|---|---|---|
| R-1 | **`upgrade-node.sh`'s rollback path deletes the lock files** after stopping the node and before starting the older binary | M3B writes this script; the requirement is added to its C-7 contract now |
| R-2 | The Windows `upgrade-node.ps1` rollback path gains the same step | this milestone |
| R-3 | Documented in the release notes and the rollback runbook as a manual step for anyone rolling back by hand | this milestone |
| R-4 | **M3.3 already requires a rollback exercising the config hazard.** Extend it to exercise the lock hazard in the same run | M3B |

**Deleting a lock file is safe in exactly this situation and nowhere else**: the
node is stopped, which is a precondition of rollback. The G-4 warning against
removal applies to a *running* system. The runbook must say which case it is.

**Rollback across the PE-3 change is unremarkable** — enabling a Cargo feature
changes no on-disk state.

---

## 7. Files expected to change

| file | change | risk |
|---|---|---|
| `src/proc_lock.rs` | **new** — the only lock implementation | the whole change |
| `src/lib.rs` | module declaration | none |
| `src/frozen_runtime.rs` | L-A delegates; `remove_on_drop` gone; message rewritten | **A-1 is the deployed node** |
| `src/storage_v2.rs` | L-B delegates; message rewritten; in-process double-acquire test kept | A-3, A-5, A-6 |
| `src/econ_wallet_store.rs` | L-C delegates | A-4, every wallet open |
| `src/econ_pool/store.rs` | L-D delegates | test-only today |
| `Cargo.toml` | `libc` under `[target.'cfg(unix)'.dependencies]`; `ctrlc` gains `termination` | §8 |
| `src/storage_v2.rs` tests | add G-2, G-3, G-6 cases | — |
| `src/econ_wallet_store_tests.rs` | add legacy-stale-file case | — |
| `src/econ_pool/tests.rs` | add legacy-stale-file case | — |
| `docs/testnet/Troubleshooting.md` | §1.4 rewritten; the quoted messages must match `src/` or `verify-docs` fails | gated |
| `docs/testnet/Runbooks.md` | rollback runbook gains the lock-file step | — |
| `docs/testnet/Node-Operator-Guide.md` | lock files are permanent; exclude from backups | — |
| `docs/testnet/Linux-Deployment-Architecture.md` | §3.2's stop-path discussion updated | — |
| `docs/testnet/Linux-Execution-Decisions.md` | PE-3 and PE-5 marked resolved, with the commit | — |
| `docs/testnet/Linux-Execution-Package.md` | §2 and the scenario list updated | — |
| `docs/release/Phase-127-Plan.md` | M3C added; PE-5 entered in the risk register; amendment row | — |
| `deploy/testnet/windows/upgrade-node.ps1` | rollback deletes lock files (R-2) | validated on Windows |

**Not changed:** every consensus and wire-protocol module; every on-disk format;
every public error type; `deploy/testnet/linux/*` (M3B owns those, and R-1 is
recorded as a requirement against the script M3B writes).

---

## 8. Cargo and dependency changes

**Two lines. One of them adds no new dependency at all.**

| | change | justification |
|---|---|---|
| C-1 | `[target.'cfg(unix)'.dependencies] libc = "0.2"` | **`libc` 0.2.186 is already in `Cargo.lock`**, pulled in transitively. Promoting it to a direct, unix-gated dependency adds **zero new supply-chain surface** and does not touch Windows builds at all |
| C-2 | `ctrlc = { version = "3", features = ["termination"] }` | PE-3. Adds SIGTERM and SIGHUP to the existing SIGINT handler at every call site |

**The alternative to C-1 is a hand-written `extern "C"` declaration** for
`flock`, avoiding the direct dependency. Given that the crate is already
compiled into every build, that trades a real, audited signature for a
hand-maintained one and buys nothing. **Recommendation: take the dependency.**

**C-2's blast radius is the thing to watch.** `ctrlc::set_handler` has
**sixteen call sites** — the node, faucet, pool, both miners, `veltris-ops`,
the launcher, `devnet`, and the `soak`, `net-sim` and `frozen-soak` harnesses.
For the daemons, handling SIGTERM is the intent. For the harnesses it changes
how they respond to being killed by their own supervisors, and **the soak
harness deliberately kills child processes as fault injection**. §9 covers it;
this is why C-2 is not a one-line commit.

`Cargo.lock` will change. No version bumps to any existing dependency.

---

## 9. Test plan

### 9.1 Unit — `proc_lock` itself, both platforms

| | test | proves |
|---|---|---|
| U-1 | second acquire on a live lock fails, **same process, different open** | G-1, and the `flock`-over-`fcntl` choice |
| U-2 | acquire, drop, re-acquire succeeds | release on normal drop |
| U-3 | acquire over a **pre-existing file containing a stale PID** succeeds | G-3, §5 |
| U-4 | acquire over a pre-existing file containing **garbage, and an empty file** | G-3 against real-world residue |
| U-5 | the lock file **still exists after drop** | G-4 |
| U-6 | contention error carries the holder PID when readable, and is still an error when not | G-7 |
| U-7 | acquire in a directory that does not exist yet | preserves current `create_dir_all` behaviour |
| U-11 | drop, then re-acquire, while a duplicated descriptor (the copy `fork` makes) is still open, Unix only | G-6's pre-`exec` window, F-A8-1 |

### 9.2 Unit — the four wrappers

| | test | proves |
|---|---|---|
| U-8 | one existing contention test per wrapper still passes unchanged | no caller-visible change |
| U-9 | each wrapper maps contention to **its own** error variant | `LockContention` unchanged for callers |
| U-10 | a legacy stale file at each of the four lock paths does not block | §5 at every site |

### 9.3 Integration — real processes, Unix only

The claims that matter cannot be tested in-process.

| | test | proves |
|---|---|---|
| I-1 | child holds the lock; parent's acquire fails while it lives | G-1 across processes |
| I-2 | **child is `SIGKILL`ed; parent's acquire then succeeds** | **G-2 — the defect** |
| I-3 | child is `SIGTERM`ed; parent's acquire then succeeds | G-2 plus PE-3 |
| I-4 | a process takes the lock and `exec`s a child, then exits; the lock is **free** | **G-6, the `O_CLOEXEC` assumption** |
| I-5 | a `.frozen-lock` written by hand with a live unrelated PID does not block | G-3 against the worst legacy case |

### 9.4 Regression — the harnesses that use locks as oracles

| | test | proves |
|---|---|---|
| R-5 | `soak` fault `SecondWriterLock` (A-5) still refuses on a live node | the probe's meaning survives |
| R-6 | `soak`'s post-shutdown zombie check (A-6) reports no false zombie after an abrupt kill | the improvement is real |
| R-7 | full `soak` run with C-2 applied — its child-killing fault injection still behaves | **the PE-3 blast radius** |
| R-8 | `net-sim` and `frozen-soak` runs with C-2 applied | ditto |

### 9.5 Platform batteries

- **Windows**: full library suite, `attack-sim --scenario all`, `soak`,
  `net-sim`, `verify-docs`, plus `upgrade-node.ps1` rollback exercising R-2.
  Expectation: **behaviourally identical to before**, since §3 changes nothing
  on Windows. Any Windows difference is a refactoring defect and a stop.
- **Linux**: the same suite on the M3B host, plus §10.

---

## 10. Live validation plan

Executed on the real Linux host under systemd, as an operator would. Each item
is the proof the user named.

### 10.1 A second process cannot acquire a live lock

1. Start the node under systemd; confirm it is running and answering `/health`.
2. As `veltris`, run a second `veltris-node start` against the same `--dir`.
3. **Required:** it exits with `LockContention`, names the directory, and the
   first node is **still healthy** — a failed second start must not disturb the
   first.
4. Repeat against the wallet path directly, to cover L-C as well as L-A.

### 10.2 Abrupt termination leaves no permanent startup blockage

1. Note the main PID from `systemctl show`.
2. `kill -9` it — SIGKILL, uncatchable, the case no signal handling can fix.
3. Confirm the lock file **is still present** on disk. Its presence is expected
   and is no longer meaningful; this step exists so the report distinguishes
   "the file is gone" from "the file no longer matters".
4. Start the node again. **Required:** it starts, with no file removed by hand.
5. Repeat for SIGTERM, which additionally exercises PE-3: with C-2 applied the
   node should shut down **cleanly** rather than dying where it stands, and the
   journal should show the ordinary "stopped cleanly" sequence.
6. Repeat once by resetting the whole VM without a shutdown, for the power-loss
   case that no in-process mechanism can cover.

### 10.3 Automatic restart succeeds without manual intervention

This is the case that motivated the whole item.

1. With the unit enabled and `Restart=on-failure` active, `kill -9` the node.
2. **Required, without any operator action:** systemd restarts it, the restart
   **acquires the lock**, the node reaches health, and `systemctl status` shows
   it active rather than failed.
3. Confirm `StartLimitBurst` was **not** tripped — the pre-fix behaviour is ten
   failures in five minutes ending in a failed unit, so this is the
   before-and-after that proves the fix.
4. Repeat three times in succession to confirm no accumulation across restarts.
5. Record the elapsed time from kill to healthy. Recorded, not asserted.

### 10.4 Stale lock files from pre-fix versions are handled safely

1. Install a **pre-fix** binary, start it, `kill -9` it, and confirm it exhibits
   the defect: the next start of that same old binary **fails**. This is the
   control, and without it the fix is untested rather than proved.
2. Leaving the stale files exactly as they are, install the **new** binary.
3. **Required:** it starts, with no cleanup step of any kind.
4. Construct the adversarial case by hand: a lock file whose contents are the
   PID of a live, unrelated process. **Required:** it still starts.
5. Then the rollback direction, per §6: stop the node, install the pre-fix
   binary **without** removing the lock files, and confirm it **fails** — the
   documented hazard, reproduced deliberately. Then remove the lock files, start
   again, and confirm it succeeds. **This is the evidence R-1 and R-3 exist to
   act on**, and it belongs in the same run as M3.3's config-restore rollback.

### 10.5 What gets recorded

Distro and version, kernel, binary versions on both sides of each transition,
and for every step the exact command, the observed result and the journal
excerpt. Timings recorded, never asserted — consistent with the M5.4 rule that
stage-1 numbers are observations.

---

## 11. Risks

| | risk | mitigation |
|---|---|---|
| K-1 | The refactor breaks Windows, where nothing was wrong | §3 keeps the Windows path byte-for-byte in behaviour; the full Windows battery is a gate, and any difference stops the milestone |
| K-2 | C-2 changes harness behaviour in a way the suites do not catch | R-7 and R-8 run the harnesses whose fault injection kills children, which is where it would show |
| K-3 | `O_CLOEXEC` is not what I believe it to be | I-4 tests it directly rather than trusting the assumption. **Occurred, and resolved:** `O_CLOEXEC` held, but left the `fork`-to-`exec` window open (F-A8-1, §2.1); fixed by explicit release on drop, `b218957`, covered by U-11 |
| K-4 | Rollback breakage reaches an operator before the documentation does | R-1 to R-4, and 10.4 step 5 reproduces it deliberately so the runbook is written from an observation |
| K-5 | A fifth copy of the lock design exists somewhere I did not find | §1 was built from an exhaustive search for `remove_on_drop` and for each type name; the module boundary makes a sixth copy harder to add than to reuse |

---

## 12. Sequencing and estimate

| | step | gate |
|---|---|---|
| 1 | `proc_lock.rs` with its unit tests, both platforms | U-1 to U-7 green |
| 2 | The four wrappers delegate; error messages and their documentation updated together | U-8 to U-10, `verify-docs` |
| 3 | C-2, then the harness regression runs | R-5 to R-8 |
| 4 | Integration tests with real processes | I-1 to I-5 on Linux |
| 5 | Windows battery | identical to baseline |
| 6 | Linux live validation §10 | needs the M3B host |
| 7 | Documentation, amendment, report, commit | `verify-docs`, L-16 empty |

**2–3 sessions**, of which step 6 requires the Linux host and the rest does not.

**Steps 1 to 5 are executable on Windows today** and would leave only the live
validation waiting on R-1. That is worth weighing: it would land most of a
launch blocker without a Linux host, and the Windows battery is the gate that
catches a bad refactor. **Steps 1–5 do not require R-1; only step 6 does.**

---

## 13. Related

- [../testnet/Linux-Execution-Decisions.md](../testnet/Linux-Execution-Decisions.md) — PE-3 and PE-5 as decided
- [../testnet/Linux-Execution-Package.md](../testnet/Linux-Execution-Package.md) — the M3B package this sequences against
- [../testnet/Troubleshooting.md](../testnet/Troubleshooting.md) — §1.4, whose advice this change invalidates
- [Phase-127-Plan.md](Phase-127-Plan.md) — L-16, the milestone sequence, and the risk register PE-5 enters
