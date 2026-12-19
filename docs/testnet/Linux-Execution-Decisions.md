# Linux execution decisions

**Phase 127, milestone 3B — decision memorandum. PE-1 to PE-5 DECIDED
2026-08-01; the R-2 platform decision below DECIDED 2026-09-24.**

> **Platform decision (R-2) — DECIDED 2026-09-24.** **Debian 13 is the supported
> Linux validation platform for Phase 127 M3B.** Recorded separately from the
> five PE decisions in this memorandum, which were decided 2026-08-01. The
> execution package, bootstrap procedure, systemd service model (R-3) and
> nftables firewall validation (R-4) are specified against Debian 13,
> consistent with `scripts/bootstrap-debian13.sh` and
> [Linux-Execution-Package.md](Linux-Execution-Package.md).
>
> This satisfies the R-2 prerequisite and fixes the R-3 and R-4 selections. **It
> does not constitute live Linux validation.** R-3 and R-4 were confirmed on the
> host when M3B executed (systemd 257, nftables 1.1.3; see
> [M3B-Linux-Validation-Report.md](../release/M3B-Linux-Validation-Report.md)).

> ## Status
>
> **All five decisions approved as recommended.** PE-1, PE-2 and PE-4 are
> documentation corrections carried out during M3B phase 3. PE-3 and PE-5 are
> Rust changes, bundled into **M3R — process lock and termination remediation**,
> which was inserted into the plan as a mandatory critical-path milestone
> sequenced **M3A → M3R → M3B → M4** and recorded as launch gate **L-17**.
> PE-5 is entered in the risk register as **R-20**.
>
> The sequencing decision was the project owner's, and its reasoning is worth
> keeping attached to the finding: M3B validates Linux deployment, so it should
> validate the corrected locking behaviour rather than document around a known
> defect.

> Four items, PE-1 to PE-4, found by reading the shipped Linux artifacts against
> the M3A specification. Each is an input to writing `upgrade-node.sh`,
> `service-node.sh`, `firewall-node.sh` and `validate-deployment.sh`, so each is
> decided before those are written rather than during.
>
> **PE-3 grew during investigation.** Tracing what actually happens on SIGTERM
> led to the data-directory lock, and the lock has a separate and more serious
> defect that SIGTERM merely exposes. It is recorded below as **PE-5**, because
> it is not the same finding and fixing PE-3 does not fix it.
>
> Nothing here had been executed on Linux when it was written: these were
> conclusions from reading the source and the artifacts. M3B has since executed
> them on Debian 13 — PE-1, PE-2 and PE-4 hold as corrected, and PE-3 and PE-5
> hold as remediated by M3R.

---

## Summary

| | item | Rust change? | domain | recommended decision |
|---|---|---|---|---|
| **PE-1** | config location | **no** | deployment | adopt `--dir`; correct the architecture. `--config` deferred, not adopted |
| **PE-2** | data-directory mode | **no** | deployment, operations | **0700** everywhere |
| **PE-3** | SIGTERM unhandled | **yes**, one Cargo.toml line, wide blast radius | operations | keep the `KillSignal=SIGINT` workaround for M3B; schedule the fix post-M3B **with PE-5** |
| **PE-4** | file logging | **no** | operations | journald is the supported mechanism; file logging documented unsupported |
| **PE-5** | Linux lock is a sentinel file with no liveness check | **yes**, `frozen_runtime.rs` | operations, deployment | **treat as a launch blocker.** Fix before the public testnet; validate in M3B if the fix lands first |

**None of the five touches consensus.** No file in the L-16 protected set is
implicated: PE-3 is `Cargo.toml`, PE-5 is `src/frozen_runtime.rs`, and neither
is on the protected list. PE-5 is *adjacent* to it by name, which is a reason to
review carefully, not a reason to treat it as frozen.

---

## PE-1 — configuration location

**Current implementation.** `EconomicConfig` resolves its path as
`data_dir.join("node.toml")` (`src/econ_node/config.rs:452`). `install-node.sh`
writes `$DATA_DIR/node.toml` and puts timestamped `.bak` files beside it. Both
units run `--dir /var/lib/veltris`. **`veltris-node` accepts `--dir` and has no
`--config` flag** — its seven subcommands and nine options are the whole
interface.

**Original specification.** Architecture §3.1 places configuration at
`/etc/veltris/node.toml`, owned `root:veltris` at 0640, with backups at
`/etc/veltris/*.bak`, separating configuration from state in the FHS manner.

**Consequence of each option.**

| option | consequence |
|---|---|
| **A — adopt `--dir`, correct the architecture** | Zero code. The scripts already do this. Configuration sits inside the data directory at 0700, meaning it is readable only by `veltris` — *stricter* than the 0640 the specification asked for. Cost: config and state are backed up, restored and permissioned as one unit, and an operator coming from other daemons will look in `/etc` first |
| **B — implement `--config` now** | A Rust change to argument parsing, config resolution and every call site that derives the config path from the data directory, plus `check`, `init` and the faucet's own `--dir` symmetry. It would be an M3B blocker that is not currently one, and it would be written before any Linux deployment has run once |
| **C — symlink `/etc/veltris/node.toml` → the data directory** | Looks like the specification and behaves like option A, with a new failure mode nobody has characterised: a backup script that follows the link and one that replaces it produce different results, and `install -m 0640` on a symlink target is a quiet surprise |

**Recommendation: option A.** The binary's interface is the constraint, and the
honest response to a specification that cannot be built is to correct the
specification. A configuration file living beside the data it configures is
defensible on its own terms, and at 0700 it is better protected than the
original design proposed. Option C is the worst of the three: it buys the
appearance of the specification while adding an uncharacterised failure mode to
the exact path C-7 has to get right.

**Migration implications.** None for existing deployments — nothing has ever
been installed to `/etc/veltris`, so there is no layout to migrate *from*.
What changes is documentation. Three consequences to write down rather than
leave implied:

1. **Backup and restore are one operation.** C-2's config backup, C-5's upgrade
   backup and C-7's rollback all operate inside the data directory. That is
   simpler than the split design, and it means a data-directory backup already
   contains the configuration — which the backup guidance should say plainly.
2. **The `deny_unknown_fields` rollback hazard is easier to get right**, because
   the binary and its matching `node.toml` are restored from the same
   timestamped backup directory rather than from two locations that can drift.
   M3.3 still requires exercising it.
3. **`--config` stays on the record as a deferred enhancement**, not a rejected
   one. If a later milestone wants packaged distribution — a `.deb` with a
   conffile — `/etc` becomes genuinely valuable and the change is worth making
   then, with a deprecation path rather than under M3B's schedule.

**Rust changes: none. Domain: deployment.**

**Recommended decision: adopt the `--dir` behaviour as the official architecture.
Record `--config` as deferred, with packaged distribution as the trigger that
would reopen it.**

---

## PE-2 — data-directory mode

**Current implementation.** `install-node.sh:79` creates `/var/lib/veltris` at
**0750**, with a comment explaining that the wallet lives there. The
`veltris-faucet.service` install instructions create
`/var/lib/veltris-faucet` at **0700** and `chmod 0400` the faucet key.

**Original specification.** Architecture §3.1 says **0700**.

**Consequence of each option.**

| option | consequence |
|---|---|
| **0700** | Only `veltris` may traverse the directory. The wallet — a plaintext key file — is unreadable to every other account including members of the `veltris` group, of which there are none. Matches the faucet, matches the specification |
| **0750** | Members of group `veltris` may read the directory. Today that set is empty, so the bit grants nothing and costs nothing — until someone adds a monitoring or backup account to the group, at which point it silently grants that account the wallet |

**Recommendation: 0700 everywhere**, and correct `install-node.sh` to match.

**Operational downside, stated rather than waved away.** There is one, and it is
real: a monitoring agent, a backup job or an operator's own account cannot read
the data directory without `sudo`. Three cases in practice:

- **Backups.** Must run as root or as `veltris`. This is the common case and it
  is normal for a daemon holding secrets; the alternative is a backup account
  that can read a private key.
- **Log inspection.** Unaffected — the logs are in the journal (PE-4), and
  journal access is granted by group membership on `systemd-journal`, not by
  this directory.
- **Ad-hoc `veltris-node status --dir`.** An operator must `sudo -u veltris`.
  Mildly annoying, and it is also the correct behaviour: the read-only operator
  surface on 28446 exists precisely so that status can be read without touching
  the data directory at all.

None of those outweighs a group bit that grants nothing today and grants a
plaintext key the first time somebody adds a member to the group. **0700 is the
mode whose failure mode is inconvenience rather than key disclosure.**

**Rust changes: none. Domain: deployment and operations.**

**Recommended decision: 0700 becomes the documented standard for every Veltris
data directory — node, faucet, and anything later. `install-node.sh` corrected
from 0750 during M3B phase 3.**

---

## PE-3 — SIGTERM is not handled on Linux

### What actually happens today if SIGTERM is delivered

`Cargo.toml:92` declares `ctrlc = "3"` at **default features**. The crate's
`termination` feature — the one that installs the handler for SIGTERM and
SIGHUP as well as SIGINT — is not enabled. `veltris-node`'s run loop registers
its handler at `src/econ_node_cli.rs:342`, and that handler covers **SIGINT
only**.

So on Linux, SIGTERM takes its default disposition: **the process terminates
immediately.** No unwinding, no destructors, no `Drop`. Concretely, none of this
happens:

- `node.shutdown_reported()` — listeners are not stopped and sockets are not
  closed in an orderly way;
- the final `save_index()` — the loop persists the explorer index every 20
  ticks, so up to that much index work is lost and rebuilt on next start;
- **`FrozenDirLock`'s `Drop`**, which on Linux is what removes the lock file.
  That last one is PE-5, and it is the serious part.

### What systemd currently guarantees

The shipped unit sets `KillSignal=SIGINT`, so **for anything systemd stops, the
node receives the signal it actually handles.** `systemctl stop`, `systemctl
restart`, and the shutdown that systemd sequences at reboot all send SIGINT,
the handler runs, the loop exits, and `TimeoutStopSec=90` bounds the wait before
SIGKILL. Within systemd's own lifecycle the workaround is genuinely sound —
this is not a broken unit.

`Restart=on-failure` with `StartLimitBurst=10` over `StartLimitIntervalSec=300`
means a node that cannot start stops trying and stays visibly failed rather than
looping. That interacts badly with PE-5; see below.

### Which real deployment situations are still exposed

Everything that sends SIGTERM from outside systemd's stop path:

| situation | exposure |
|---|---|
| an operator typing `kill <pid>` or `pkill veltris-node` | immediate termination; the documented habit must be `systemctl stop` |
| the kernel OOM killer | sends SIGKILL, which no handler can catch. Unfixable by PE-3, and the unit's `MemoryMax=2G` makes it reachable by design |
| a container runtime stopping the process | `docker stop` sends SIGTERM. The shipped `Dockerfile` predates this analysis and has not been checked against it |
| a process supervisor other than systemd | out of the supported configuration, but operators do this |
| host power loss or hypervisor reset | no signal at all. Unfixable by PE-3 |

**Three of the five are unfixable by the ctrlc feature**, because SIGKILL and
power loss cannot be handled. That is the argument for PE-5 being the more
important item: it is the one that makes the unhandleable cases survivable.

### What would be required to change it

**One line in `Cargo.toml`:** `ctrlc = { version = "3", features =
["termination"] }`. No source change at any call site — the crate installs
handlers for SIGTERM and SIGHUP alongside SIGINT, and existing handlers already
do the right thing when invoked.

**The blast radius is wider than the node**, and this is the reason to schedule
it rather than slip it in. `ctrlc::set_handler` is called at **sixteen sites**
across the binaries — the node, the faucet, the pool, the miners, `veltris-ops`,
the launcher, and the `soak`, `net-sim` and `frozen-soak` harnesses. Enabling
the feature changes SIGTERM behaviour for all of them at once. For the daemons
that is the intent. For the test harnesses it changes how they respond to being
killed by their own supervisors, and at least the soak harness deliberately
kills child processes as a fault injection. That needs a pass and a test run,
not a one-line commit.

**Validation required after the change:** the full library suite, the soak and
net-sim harnesses whose child-process handling is affected, plus a Linux
scenario asserting that `kill` produces the same clean shutdown as
`systemctl stop`.

### M3B workaround or post-M3B improvement

**Recommendation: keep the workaround for M3B; schedule the fix immediately
after, bundled with PE-5.** The reasoning:

- the workaround is **correct within systemd**, which is the supported
  configuration, so M3B can validate the supported path honestly;
- doing it inside M3B means changing Rust and re-validating sixteen call sites
  in the same milestone that is executing on a new platform for the first time,
  which entangles two independent sources of failure;
- **it should not be fixed alone.** PE-3 and PE-5 share one scenario — "the node
  survives being stopped in ways systemd did not sequence" — and fixing PE-3
  without PE-5 makes SIGTERM clean while SIGKILL still bricks the next start.
  That is a partial fix that reads as a complete one.

M3B therefore records the limitation and validates the supported path. The
operator documentation says plainly: **stop this node with `systemctl stop`, not
with `kill`.**

**Rust changes: yes — one Cargo.toml line, with revalidation across sixteen
call sites. Domain: operations.**

**Recommended decision: M3B workaround now, recorded as a stated limitation.
Fix scheduled post-M3B as one unit with PE-5, requiring explicit approval and
its own validation pass.**

---

## PE-4 — logging

**Current implementation.** The node's output is a deliberately minimal
facility — four methods gated by `log_level`, described in
`src/econ_node_cli.rs` as "deliberately not a logging framework". **There is no
log-file configuration key.** `node.toml` has `log_level` and nothing else about
logging; the node writes to stdout and stderr and that is the whole mechanism.
Both units set `StandardOutput=journal`, `StandardError=journal` and a
`SyslogIdentifier`, and both set `ProtectSystem=strict` with `ReadWritePaths`
naming only their own data directory.

**Original specification.** Architecture §3.1 lists `/var/log/veltris/` at 0750
in the filesystem layout, and `veltris-node.logrotate` ships for it.

**Consequence of each option.**

| option | consequence |
|---|---|
| **A — journald is the mechanism; file logging unsupported** | Matches what the binary and the units already do. The journal rotates itself, is rate-limited, and is readable through `journalctl -u veltris-node` with no extra permission grant beyond `systemd-journal` group membership. `/var/log/veltris` disappears from the layout; the logrotate file stays for operators who build their own redirect, clearly labelled as such |
| **B — add `/var/log/veltris` to `ReadWritePaths`** | Widens what a compromised node may write to, in exchange for a capability the journal already provides. And it would not be sufficient on its own: **the node cannot write to a file at all** — it writes to stdout, so a file only appears if a wrapper redirects, which the unit does not do. Option B enables a path nothing uses |
| **C — implement file logging in the node** | A Rust change to add a log-file target, against an explicitly minimal design, to duplicate journald. The logrotate file already documents why this is worse than it sounds: the node holds its stream open and implements no reopen signal, so rotation must use `copytruncate` and **loses writes landing during the copy** |

**Recommendation: option A.** The strongest argument is not a preference between
logging systems: **option B enables a directory nothing writes to.** The node
has no file target, so `/var/log/veltris` is only ever populated by an
operator's own redirect — and an operator building that redirect is already
outside the shipped unit and can grant themselves the path.

Option C's cost is stated in the shipped artifact itself: `copytruncate` loses
writes during the copy, because the node holds its stream and has no SIGHUP
reopen. Journald has neither problem.

**Rust changes: none. Domain: operations.**

**Recommended decision: journald is the supported logging mechanism for Linux
deployments. File logging is documented as unsupported under the shipped
hardened unit, `/var/log/veltris` is removed from the architecture's layout
table, and `veltris-node.logrotate` is retained and clearly labelled as being
for an operator-built redirect only. `log_level` remains the supported control
over volume, and `warn` remains the better answer than rotating harder.**

---

## PE-5 — the Linux data-directory lock has no liveness check

Found while tracing PE-3. **This is a different defect, it is more serious, and
PE-3's fix does not address it.**

**Current implementation.** `veltris-node` opens its chain through
`EconomicChain::open`, which acquires `FrozenDirLock`
(`src/frozen_runtime.rs:199`). The implementation is split by platform, and the
comment states the intent plainly: Windows uses a mandatory handle lock,
"other platforms use a best-effort `create_new` guard."

On Linux the lock is a **sentinel file** — `.frozen-lock` inside the
network-named subdirectory of the data directory — created with `create_new`,
holding the PID as its contents, and removed by `Drop`. When the file already
exists, acquisition fails with `lock file ... already exists (another frozen
node may be running)`.

**The PID is written and never read.** There is no staleness check, no
liveness probe, no ownership test. `storage_v2.rs:335` describes its equivalent
as "a best-effort exclusive-create guard with stale-owner detection"; the code
below that comment implements the guard and not the detection.

**What follows.** Any termination that does not run destructors leaves the file
behind, and **the node then refuses to start** until someone removes it by hand:

- unhandled SIGTERM (PE-3);
- SIGKILL, including the OOM killer that `MemoryMax=2G` makes reachable;
- host power loss, hypervisor reset, or a `systemctl stop` that exceeds
  `TimeoutStopSec=90` and is escalated to SIGKILL.

**It interacts badly with the unit's restart policy.** A node killed abruptly is
a failure, so `Restart=on-failure` fires; every restart hits the stale lock and
fails; ten failures in five minutes trips `StartLimitBurst` and the unit enters
a failed state and stops trying. The result is a seed host that is **down until
an operator logs in and deletes a file** — and the error message names another
node as the likely cause, which points the diagnosis away from the truth.

The same pattern appears at four lock sites — `frozen_runtime.rs`,
`storage_v2.rs`, `econ_wallet_store.rs` and `econ_pool/store.rs` — so a killed
node may leave more than one.

**This was reasonable when it was written and is not reasonable now.** The
comment says the production target is Windows. Phase 127 is deploying to Linux.
The assumption has expired.

**Options.**

| option | consequence |
|---|---|
| **A — `flock(2)` advisory lock on the file** | The kernel releases the lock when the process dies, however it dies. No staleness to detect, because there is no state to go stale. Matches the Windows semantics the design already intends. Requires either `libc`/`rustix` or `std::os::unix` FFI, and a decision about `flock` versus `fcntl` semantics on NFS |
| **B — PID liveness check on the `AlreadyExists` path** | Pure `std`: read the PID, probe it, take the lock over a dead owner. Cheaper than A, and it makes the existing comment true. Weaker: PIDs are reused, and the window is real on a host that has restarted many processes |
| **C — leave it; document the manual recovery** | Zero code. Costs a documented runbook step and an outage per abrupt termination on a host nobody is watching |

**Recommendation: option A, treated as a launch blocker for the public
testnet.** A seed host that stays down after a power cut until a human deletes a
file is not a testnet property anyone should discover in production, and the
public testnet's whole purpose is being available to strangers. Option B is a
genuine improvement and would be acceptable if A proves awkward, but it trades a
correct mechanism for a heuristic when the correct mechanism exists on the
platform. Option C is only defensible if the network is never left unattended,
which is the opposite of the plan.

**Scope note.** `src/frozen_runtime.rs` is **not** in the L-16 protected set —
that set is the twelve consensus and wire-protocol modules, and this file is not
among them. The name is adjacent to the frozen consensus modules, which is a
reason for careful review, not a reason to treat the file as frozen.

**Rust changes: yes — `src/frozen_runtime.rs` at minimum, and the same
treatment for the other three lock sites for consistency. Domain: operations
and deployment; not consensus.**

**Recommended decision: accept PE-5 as a defect and a public-testnet launch
blocker. Fix it post-M3B together with PE-3, as one approved change with its own
validation. If the fix lands before M3B execution begins, M3B validates it
instead of documenting around it — that is the better outcome, because a Linux
host is exactly where it can be tested.**

---

## What changes in the execution package once these are decided

Recorded here so the update is mechanical rather than a fresh judgement:

- **§2** becomes decisions rather than findings, PE-5 added;
- **§1** R-8 and R-9 close on decision rather than staying open, and a new row
  tracks PE-5's fix as scheduled post-M3B work;
- **§6 phase 1** loses its decision steps and phase 3 gains the specific
  corrections: `install-node.sh` to 0700, the architecture's layout table
  corrected for both config location and `/var/log/veltris`;
- **§6 phase 5** gains a scenario asserting the documented stale-lock recovery,
  and — if PE-5 is fixed first — a scenario asserting that an abruptly killed
  node restarts without manual intervention;
- **§7** drops R-8 and R-9 from the blocking list, leaving R-1 and R-2.

---

## Related

- [Linux-Execution-Package.md](Linux-Execution-Package.md) — the execution package these decisions feed
- [Linux-Deployment-Architecture.md](Linux-Deployment-Architecture.md) — the specification PE-1, PE-2 and PE-4 correct
- [Linux-Validation-Design.md](Linux-Validation-Design.md) — the scenario catalogue PE-3 and PE-5 add to
- [../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) — M3 metrics and the L-16 protected-component definition
