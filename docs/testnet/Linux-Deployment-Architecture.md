# Linux deployment architecture

**Phase 127, milestone 3A. SPECIFICATION ONLY.**

> ## Validation status: EXECUTED (M3B, Debian 13)
>
> **Written in M3A as a specification; executed in M3B** on a Debian 13 host
> (kernel 6.12, systemd 257, nftables 1.1.3). The four scripts it called for were
> written in M3B B2 and every capability below was run — the evidence, the
> scenario behind each claim, and the defects execution found are in
> [M3B-Linux-Validation-Report.md](../release/M3B-Linux-Validation-Report.md).
>
> The design text is kept as written, so the reasoning stays visible. Where
> execution corrected it, the correction is stated beside it. What execution did
> **not** cover: traffic from a second host (the firewall and reachability are
> M4's), and packaged distribution.

## 1. The Windows model is not the obvious one

A parity exercise that assumes Windows uses Windows Services will produce the
wrong Linux design. It does not.

`deploy/testnet/windows/service-node.ps1` manages a **Scheduled Task**
(`Get-ScheduledTask`, triggers `AtStartup` / `AtLogOn`), not a service. That was
a reasonable choice — a scheduled task needs no service wrapper for a
console-mode binary — but it means the Windows and Linux supervision models
differ in kind, not only in syntax.

| concern | Windows (actual) | Linux (specified) |
|---|---|---|
| supervision | Scheduled Task, trigger `AtStartup` | systemd unit, `WantedBy=multi-user.target` |
| restart on failure | task retry settings | `Restart=on-failure`, `RestartSec` |
| identity | the invoking user | dedicated unprivileged `veltris` user |
| log destination | file under the data directory | journald only (PE-4) |
| stop semantics | `Stop-NodeProcess` by data directory | `SIGTERM`, then `TimeoutStopSec`, then `SIGKILL` |
| firewall | `firewall-node.ps1` (audit + apply) | nftables ruleset |

**Consequence for parity:** the two paths are not line-for-line translations,
so parity is defined by **capability**, not by script name. §2 is the contract.

---

## 2. Capability parity matrix

The authoritative statement of what Linux must be able to do. The last column
was M3A's status, before any execution; it now records what M3B ran.

| # | capability | Windows | Linux today | M3 status |
|---|---|---|---|---|
| C-1 | install binaries and config to a fixed layout | `install-node.ps1` | `install-node.sh` | **validated** — scenarios 18, 19; every deployment scenario's setup |
| C-2 | idempotent re-install, config backed up never overwritten | `install-node.ps1` (D-1 fix) | `install-node.sh` | **validated** — scenario 18: four back-to-back runs, three distinct backups (D-1 equivalence, after F-B3-1) |
| C-3 | read-only deployment verification | `verify-deployment.ps1` | `verify-deployment.sh` | **validated** — the harness's health gate; unprivileged use corrected (F-B3-15) |
| C-4 | supervision: install / uninstall / start / stop / status | `service-node.ps1` | `service-node.sh` (written in M3B) | **validated** — scenario 20, every systemd scenario, L1–L6, L3 |
| C-5 | upgrade with health gate and rollback | `upgrade-node.ps1` | `upgrade-node.sh` (written in M3B) | **validated** — scenarios 22–24 and M3.3: two upgrades, two rollbacks |
| C-6 | genesis-mismatch refusal before stopping the node | `upgrade-node.ps1` | `upgrade-node.sh` | **validated** — scenario 23: refused, unit still running as the same pid |
| C-7 | rollback preserving operator edits | `upgrade-node.ps1` | `upgrade-node.sh` | **validated** — scenario 24, and M3.3's rollback across the `deny_unknown_fields` hazard |
| C-8 | firewall apply and read-only audit | `firewall-node.ps1` | `firewall-node.sh` (written in M3B) + `veltris-nftables.conf` | **validated on one host** — audit in scenario 21; allow, `nft -f`, remove in F-B3-12. Traffic from another host: M4 |
| C-9 | log rotation | data-directory log capping | `veltris-node.logrotate` | **validated** — journald in L5; real rotation in F-B3-10, which requires an appending writer |
| C-10 | faucet supervision | — | `veltris-faucet.service` | **validated** — F-B3-11: full sandbox, `/health` ok, clean stop |
| C-11 | scenario validation harness | `scripts/validate-deployment.ps1`, 24 runtime scenarios | `scripts/validate-deployment.sh` (written in M3B) | **validated** — 33 scenarios plus L3, all passed |

**At M3A: five gaps, three of which blocked contracted metrics.** C-5, C-6 and
C-7 were one missing script between them. All five were closed in M3B.

**Non-parity accepted deliberately:** none. Every capability above is required.
If M3B finds one that cannot sensibly exist on Linux, that becomes a stated and
justified exception, not a silent omission.

---

## 3. Linux deployment architecture — executed in M3B

### 3.1 Identity and filesystem layout

Specified to follow the FHS rather than mirror the Windows layout, because an
operator's expectations come from their platform.

| path | contents | owner | mode |
|---|---|---|---|
| `/usr/local/bin/veltris-node` | node binary | `root:root` | 0755 |
| `/usr/local/bin/veltris-ops`, `veltris-faucet` | operator tools | `root:root` | 0755 |
| `/var/lib/veltris/` | data directory: chain, wallet, index, lock, configuration | `veltris:veltris` | 0700 |
| `/var/lib/veltris/node.toml` | configuration | `veltris:veltris` | 0640 intended; see below |
| `/var/lib/veltris/node.toml.*.bak` | configuration backups (C-2) | `veltris:veltris` | 0640 |

**Corrected at M3B (PE-1, PE-4; decided in
[Linux-Execution-Decisions.md](Linux-Execution-Decisions.md)).** The original
table placed configuration at `/etc/veltris/node.toml`, but `veltris-node` has
no `--config` flag: it reads `node.toml` from the directory named by `--dir`.
Configuration lives in the data directory, behind its 0700 mode; `--config` is
deferred until packaged distribution gives `/etc` a purpose. The original table
also listed `/var/log/veltris/`. The node writes only to stdout and stderr, and
the unit sends both to the journal, so nothing ever wrote there: **journald is
the log** (`journalctl -u veltris-node`), and `veltris-node.logrotate` is only
for an operator-built redirect.

**Observed in M3B:** the directory is 0700 and the wallet 0600, as intended
(L2). `node.toml` is *not* forced to 0640: `init` creates it under the caller's
umask (0664 was seen), and the 0700 directory is what protects it. Nothing
depends on the file's own mode while the directory's is right.

A dedicated **unprivileged `veltris` system user**, no login shell, no home
directory beyond the data directory. The node never runs as root: it binds
28444/28445, both above 1024, so no privileged binding is required.

`/var/lib/veltris` at **0700** matters more than it looks — the wallet file
lives there, and the data-directory single-writer lock depends on the directory
being writable by exactly one identity.

### 3.2 Supervision

`veltris-node.service`, installed and managed by `service-node.sh`. The
specification it had to meet — every point checked in M3B:

- `Type=simple`, `User=veltris`, `Group=veltris`;
- `Restart=on-failure` with a `RestartSec` backoff — **not** `Restart=always`,
  which would mask a node that refuses to start on a bad config and retry it
  forever;
- `TimeoutStopSec` long enough for a clean shutdown to flush and release the
  data-directory lock, then SIGKILL;
- hardening directives (`ProtectSystem`, `PrivateTmp`, `NoNewPrivileges`) as far
  as they do not interfere with the data directory;
- `ExecStart` naming the data directory explicitly with `--dir /var/lib/veltris`
  rather than relying on a working-directory default; `node.toml` is read from
  there (PE-1).

**The stop path is the one to get right.** An abrupt kill must leave a
recoverable directory (storage v2 handles this), but a *clean* stop must release
the lock, or the next start fails with `LockContention` and the operator is sent
to a message that historically gave misleading advice about restoring the wallet.

### 3.3 Firewall

The port matrix is fixed by [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) §10.5
and is not restated here. `veltris-nftables.conf` holds the rules;
`firewall-node.sh` (C-8, written in M3B) applies, audits, and removes them.

The audit half must be **read-only and repeatable** — that is a Windows scenario
and it must survive translation, because an operator checking their firewall
should never risk changing it.

### 3.4 Upgrade and rollback — the largest gap at M3A

Specification for `upgrade-node.sh` (written in M3B B2, executed in B3),
derived from the capabilities `upgrade-node.ps1` provides:

1. resolve the installed binary and read its version and network identity;
2. **refuse on genesis mismatch before stopping anything** (C-6). Stopping a
   healthy node and only then discovering the new binary serves a different
   network is the worst available ordering;
3. back up binaries and configuration into a timestamped directory, using the
   collision-proof naming that Phase 126 D-1 established — same-second
   re-invocation must not overwrite a prior backup;
4. stop via systemd, with a bounded wait;
5. install, start, and **wait for health** before declaring success;
6. on failure, roll back — **preserving operator edits to configuration rather
   than restoring the shipped default over them** (C-7);
7. upgrading to the version already installed does nothing and says so.

Step 7 and the D-1 backup behaviour are both scenarios in the Windows harness.
They are not optional niceties; they are the two that a careless implementation
gets wrong.

### 3.5 The rollback path, matched to Windows step for step

`upgrade-node.ps1 -Rollback` is final as of Phase 127 M3R, and `upgrade-node.sh`
implements the same sequence so that the two platforms' runbooks describe one
procedure rather than two. The order below **is** the Windows order, verified
against the script rather than paraphrased:

| | step | why it is where it is |
|---|---|---|
| 1 | refuse if there is no backup to restore | nothing destructive has happened yet |
| 2 | read the saved binary's version, and report it | the operator is told what they are going back to before it happens |
| 3 | **stop the node** | via systemd on Linux, the scheduled task plus a process sweep on Windows |
| 4 | **confirm it is stopped, and abort if it is not** | the whole of step 6 is unsafe otherwise. Windows aborts with `aborting rollback: a veltris-node process is still running`; Linux must abort on the equivalent |
| 5 | restore the binary; restore `node.toml`, keeping the live one beside itself as a timestamped `.bak` | `deny_unknown_fields` means the older binary refuses a newer config, so both move together — and operator edits are never discarded silently |
| 6 | **remove the lock artifacts** — `wallet.vwlt.lock`, `.lock`, `.frozen-lock` | a pre-M3R binary treats the file's existence as contention, so a rollback across M3R will not start otherwise. Safe **only** between steps 4 and 7 |
| 7 | start, then wait for health, and say plainly if it did not become healthy | a rollback that leaves a dead node must not report success |

**Step 4 gates step 6, and this is the part to implement carefully.** The
Windows helper refuses to run at all unless it is passed a confirmed-stopped
flag; the shell equivalent must be equally unwilling, because removing a lock
file under a live node lets a second process create and lock a fresh one,
producing two writers on one directory with no error from either. That is worse
than the failed rollback it would be avoiding.

**The `deny_unknown_fields` hazard applies here too.** A rollback that restores
an older binary without restoring its matching `node.toml` produces a node that
refuses to start, with a serde error naming only the fields of the section the
unknown key landed in. The Linux upgrade script must restore both together, and
M3.3 requires a rollback that exercises exactly this.

---

## 4. Required artifacts

| artifact | status | purpose |
|---|---|---|
| `deploy/testnet/linux/install-node.sh` | validated in M3B | C-1, C-2 |
| `deploy/testnet/linux/verify-deployment.sh` | validated in M3B | C-3 |
| `deploy/testnet/linux/veltris-node.service` | validated in M3B | C-4 |
| `deploy/testnet/linux/veltris-faucet.service` | validated in M3B | C-10 |
| `deploy/testnet/linux/veltris-nftables.conf` | validated in M3B | C-8 |
| `deploy/testnet/linux/veltris-node.logrotate` | validated in M3B | C-9 |
| `deploy/testnet/linux/service-node.sh` | written in M3B B2, validated in B3 | C-4 |
| `deploy/testnet/linux/upgrade-node.sh` | written in M3B B2, validated in B3 | C-5, C-6, C-7 |
| `deploy/testnet/linux/firewall-node.sh` | written in M3B B2, validated in B3 | C-8 |
| `scripts/validate-deployment.sh` | written in M3B B2, validated in B3 | C-11 |

**Why the four missing scripts were not written in M3A** (kept for the record;
all four were written in M3B. Running them found defects in `service-node.sh`,
and in two of the Phase 126 scripts, `install-node.sh` and
`verify-deployment.sh`; `upgrade-node.sh` and `firewall-node.sh` needed none). They cannot be executed,
and a shell script that has never run is not a deliverable — it is a draft with
an unearned appearance of completeness. The repository already carries two
unvalidated Linux scripts from Phase 126; adding four more would enlarge the
surface M3B must validate without reducing its work, and experience says
untested scripts are substantially rewritten on first execution. Their
**behavioural contracts** are specified above, which is the part that survives.

---

## 5. Related

- [Linux-Validation-Design.md](Linux-Validation-Design.md) — the harness and scenario catalogue that proves the above
- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — §10.5 port and firewall matrix
- [Deployment-Guide.md](Deployment-Guide.md) — the validated Windows path this mirrors
- [../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) — M3 metrics and external resource 1
