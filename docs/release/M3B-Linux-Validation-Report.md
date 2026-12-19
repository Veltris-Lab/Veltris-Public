# M3B — Linux deployment validation report

**Phase 127, milestone 3B. Executed 2026-09-26/27 on Debian 13. Status: complete,
accepted by the project owner on 2026-09-27** ([Phase-127-Plan.md](Phase-127-Plan.md) §12).

Reported against M3.1–M3.6 ([Phase-127-Plan.md](Phase-127-Plan.md) §4, M3)
individually. Every result below comes from execution on the host named here.
**Scenarios passed on Windows evidence, on simulation, or on reasoning about the
code: 0.**

The evidence is a run directory on the validation host, and is **not in the
repository**. Each claim names the file it comes from.

---

## 1. Host, toolchain, binaries

| | |
|---|---|
| host | a Debian 13 VM, hostname withheld (snapshot taken before execution) |
| distribution | Debian GNU/Linux 13 (trixie) |
| kernel | 6.12.107+deb13-amd64 |
| init | systemd 257 (257.13-1~deb13u1) |
| firewall | nftables 1.1.3; no firewalld |
| logrotate | 3.22.0 |
| shell | bash 5.2.37 |
| toolchain | rustc 1.97.0, building on the host |
| binaries under test | `veltris-node` 0.1.37 `fcb1ba5c…3c9`, `veltris-ops` 0.1.37 `72b369ce…18d`, `veltris-faucet` 0.1.37 `0972d8f4…f57`, built at `419b7ed`. No Rust, Cargo or `build.rs` file changed between `419b7ed` and the end of M3B, so these are the binaries of every later commit too |
| upgrade target | `veltris-node` 0.1.38 `6d0a094a…6d1`: `git archive 419b7ed` with `Cargo.toml` at 0.1.38, never committed. Same genesis as 0.1.37 |

Source: `env.txt`, and each report's header.

The host runs its own node, `veltris-node.service` (binary `b17cf899…9011`, a
0.1.37 build from before this milestone). **The harness never touched it**: it
used its own unit, user, directories and ports (`veltris-vd`, `veltris-vdr`,
384xx), and compared the host node before and after every run. Two changes to
that node were made deliberately, by the operator, before the runs: its unit was
reinstalled from the repository with `service-node.sh install` (bringing it
F-A6-1's start-limit fix, without restarting it), and its data directory was set
to 0700 (PE-2). Source: `env.txt`, steps 5a and 5b.

---

## 2. Results against M3.1–M3.6

| | criterion | result |
|---|---|---|
| **M3.1** | at least 24 scenarios (Windows parity), covering all ten areas | **Met.** 33 scenarios per run — the 24 parity cases, L1, L2, L4, L5, L6 and the four M3.3 cases — plus L3, run across a real reboot. Mapping in §4 |
| **M3.2** | pass rate N/N on a real Linux host; distro and version in the report | **Met.** Run 3: 33 of 33. L3: 1 of 1. Run 4, after the B5 fixes: 33 of 33. Debian 13, kernel 6.12.107, systemd 257, in every report header. Runs 1 and 2, which did not finish, are in §3 |
| **M3.3** | at least 2 upgrades and 2 rollbacks, one across the `deny_unknown_fields` hazard | **Met.** Run 3: 0.1.37 → 0.1.38 twice, 0.1.38 → 0.1.37 twice, each confirmed from what the *running* node reported; the second rollback across the hazard. §5 |
| **M3.4** | every defect identified, and fixed and revalidated or accepted with reasoning; undocumented defects 0 | **Met, with one follow-up.** F-B3-1 to F-B3-16 in §6: twelve fixed and revalidated, one accepted with reasoning (F-B3-4), two run to a pass (F-B3-11, F-B3-12), one recorded as a follow-up by the project owner's decision (F-B3-13, Rust) |
| **M3.5** | scenarios passed on Windows evidence, simulation or reasoning: 0 | **Met: 0.** What was not executed is listed in §8, as not executed |
| **M3.6** | every Linux command in the operator documents executed at least once; `verify-docs` covers Linux blocks, and passes | **Met.** `scripts/verify-docs.sh` — the six checks of `verify-docs.ps1` plus the Linux scripts' own options — **PASS**: 75 binary invocations, 21 configuration keys, 15 quoted messages, 245 relative links, 13 Linux script invocations. Every Linux command line in the operator documents is in the ledger in §7 with where it ran |

---

## 3. Runs

| run | started (UTC) | launched | result | source |
|---|---|---|---|---|
| 1 | 2026-09-27 01:10:50 | `sudo`, from a terminal | **did not finish.** 25 passed, 3 failed (scenarios 18 and 12, L5), then ended by a signal after 74 s, during L4; L4 and M3.3 never ran | `report.txt` |
| 2 | 01:58:00 | `sudo`, from a terminal | **did not finish.** 19 passed, 0 failed, then ended by a signal after 22 s, during scenario 12 | `report-run2.txt` |
| 3 | 02:25:19 | `sudo systemd-run --collect -p StandardInput=null` | **33 of 33** in about two minutes; stderr empty | `report-run3.txt` |
| L3 | 02:51:02 prepare, 03:09:52 after reboot | `systemd-run` | **1 of 1.** New boot id; `veltris-vdr` came back by itself, as `veltris-vdr`, healthy at height 3 (was 3). An earlier `--after-reboot`, at 02:53:22, was run before the reboot and correctly refused: the boot id had not changed | `report-l3.txt`, `pre-reboot.txt` |
| F-B3-10 | 04:12:04 | unprivileged | real rotation of a running node's log: see §6 | `fb3-10/` |
| F-B3-11 | 04:20:25 | `systemd-run` | **PASS** | `fb3-11/` |
| F-B3-12 | 04:20:39 | `systemd-run` | **PASS** | `fb3-12/` |
| 4 | 04:46:34 | `systemd-run` | **33 of 33**, stderr empty. Its header reads `364956f… (working tree modified)` — correct, written by root with no `SUDO_UID` (F-B3-6). Run by `b5/root-run.sh`, which also ran the documented `sudo verify-deployment.sh` (13 checks, 0 failed) and `sudo journalctl -f` against the host node, read-only, and found the host node unchanged before and after | `b5/report-run4.txt` |

Run 3 ran at commit `5c1b570` with a clean tree (`pre-reboot.txt`). **Its report
header does not say so**: it shows an empty commit and "working tree modified",
which is F-B3-6, not the state of the tree. L3 ran at the same commit.

Run 4 ran on the working tree of the B5 commit — `HEAD` `364956f` plus the diff
recorded in `b5/run4-tree.diff` — so what it validated is exactly what was
committed.

---

## 4. The scenarios

Run 3, and again in run 4. Parity numbering is
[Linux-Validation-Design.md](../testnet/Linux-Validation-Design.md) §3.

| # | scenario | run 3 |
|---|---|---|
| 1 | every binary reports a version | all three report 0.1.37 |
| 2 | the node names its network alongside its version | version, network, and genesis in one answer |
| 3–7 | refused by name: foreign network, unusable bind, unknown log level, unparseable peer, oversized tag | `check` and `start` both refuse each, naming it |
| 8 | refused by name: two listeners on one port | `observe_port` colliding with `p2p_port` is named |
| 9 | a valid configuration is accepted with its advisories | valid, and the advisories are still reported |
| 10 | starts, mines, and stops cleanly | clean shutdown via `--blocks` and via **SIGTERM**; both lock files free afterwards |
| 11 | the operator surface answers while it runs | health, status and metrics agree the build is 0.1.37 |
| 12 | a restart resumes the same chain | through systemd: stopped at 2, restarted, resumed at 2, advanced to 46 |
| 13 | a lost explorer index is rebuilt | deleted and rebuilt at height 2, chain untouched |
| 14 | an abrupt kill leaves a recoverable directory | SIGKILL at 5, reopened and extended to 6 |
| 15 | `log_level` changes what a running node writes | error 0, warn 0, info 28, debug 28 lines |
| 16 | debug adds the per-round trace, and info does not | 1 trace line at debug, none in 4 s at info |
| 17 | warnings go to stderr, not stdout | advisories on stderr only |
| 18 | install is idempotent and never overwrites a backup | 4 back-to-back runs, 3 distinct backups, both prior configurations readable |
| 19 | install preserves the wallet and the chain (+ owner, modes) | untouched across a re-install at height 2 |
| 20 | service install and uninstall are idempotent | 2 installs → 1 unit; 2 uninstalls → none; data directory intact |
| 21 | firewall audit is read-only and repeatable | identical across two runs, ruleset unchanged, reports on 28446 |
| 22 | upgrading to the version already installed does nothing | a no-op: no backup, no stop, same main pid |
| 23 | a genesis mismatch is refused before anything is stopped | refused; unit still running as the same pid, binary untouched, no backup |
| 24 | rollback keeps operator edits and restores `node.toml` with the binary | both restored together, the edit kept as `.bak`, wallet untouched |
| L1 | the node runs as its service user, never as root | main process uid 996, `veltris-vd` |
| L2 | the data directory is 0700 and the wallet 0600 | `veltris-vd:veltris-vd 700`, wallet `600` |
| L3 | the unit survives a host reboot | see §3 |
| L4 | `Restart=on-failure` does not mask a bad configuration | 10 restarts, then the start limit (burst 10) held it down; healthy once fixed |
| L5 | output reaches journald; the logrotate file parses | node output in the journal; the shipped file parses as installed (root, 0644). Real rotation: F-B3-10 |
| L6 | a clean stop releases the data-directory lock | clean stop confirmed, both lock files free, restart healthy with no contention |

All ten areas of M3's coverage list are there: install (18, 19), start (10, 11),
clean shutdown (10, L6), abrupt shutdown (14), persistence across restart (12,
L3), upgrade and rollback (22–24, M3.3), operator endpoints (11), bundle
behaviour (1, 2, 20, 21), and documentation accuracy (M3.6, §7).

---

## 5. M3.3 — upgrade and rollback

Run 3, `M3.3 upgrade and rollback`:

| | result |
|---|---|
| upgrade 1 | 0.1.37 → 0.1.38; the running node reports 0.1.38; backup `/var/backups/veltris/veltris-vd/20260927T022706.016764905Z` |
| rollback 1 | 0.1.38 → 0.1.37; the running node reports 0.1.37 |
| upgrade 2 | 0.1.37 → 0.1.38; the running node reports 0.1.38; backup `…/20260927T022715.826337337Z` |
| rollback 2, across the hazard | the 0.1.37 binary alone refuses the 0.1.38 `node.toml`, naming `m3_hazard_probe`; the rollback restored binary and `node.toml` together; running 0.1.37 |

The hazard is the one in Phase-127-Plan §9: `NodeConfig` is
`deny_unknown_fields`, so a rollback of the binary alone leaves a node that will
not start. The negative control — the old binary refusing the new configuration
by name — ran in the same scenario, from a copy the service user can reach
(F-B3-9).

---

## 6. Defects (M3.4)

Each was found by execution. None is in Rust, consensus, the network protocol,
the wallet, storage or cryptography, except F-B3-13, which is the reason it is a
follow-up rather than a fix.

| id | found by | what | kind | resolution | revalidated by |
|---|---|---|---|---|---|
| F-B3-1 | run 1, scenario 18 | install backups taken within the same second shared a name, so one overwrote the other (Windows D-1 parity); a fresh install made a pointless backup | **product** | fixed, `9884f23` | run 3 #18: 4 runs, 3 distinct backups |
| F-B3-2 | run 1, scenario 12 | the harness read the journal once for the resume banner, before journald had it | harness | fixed, `a8d0536` | run 3 #12 |
| F-B3-3 | run 1, L5 | L5 parsed a group-writable working copy of the logrotate file, which logrotate rightly refuses | harness | fixed, `a2551d7` | run 3 L5 |
| F-B3-4 | runs 1 and 2 | both runs were ended by a signal part-way through — 74 s and 22 s in — leaving state behind; L4 and M3.3 never ran | run | **accepted with reasoning:** nothing the harness or the product did ended them. Both stopped inside `sudo` with nothing on stderr and no summary, and every exit path of the harness writes one; the kernel's OOM killer did not fire, the terminal and its shell stayed alive, and the lifetimes differ, so it was not a timeout. The signal's source was not identified. Launched detached, the same code passed 33 of 33, and L3. **The harness must be launched with `systemd-run`, not from a terminal**, and the execution package says so | run 3, L3 |
| F-B3-5 | run 1, L4 | L4 did not recognise the start limit as systemd 257 reports it, and gave it too little budget | harness | fixed, `5c1b570` | run 3 L4 |
| F-B3-6 | run 3's header | under `systemd-run`, root has no `SUDO_UID`, git refuses the user-owned repository, and the header printed an empty commit and "working tree modified" | harness | fixed, `364956f` | run 4's header (§3) |
| F-B3-7 | run 1, L5 and L6 | `grep -q` closing the pipe early could kill `journalctl` with SIGPIPE and turn a match into a failure | harness | fixed, `66633f2` | run 3 L5, L6 |
| F-B3-8 | step 5a (`env.txt`) | `service-node.sh install` exited 1 after succeeding: its EXIT trap referred to a local that no longer existed (`tmp: unbound variable`) | **product** | fixed, `affea91` | run 3 #20 and every systemd scenario; L3 |
| F-B3-9 | before run 1 | the hazard negative control ran from a path the service user could not reach | harness | fixed, `419b7ed` | run 3, rollback 2 |
| F-B3-10 | the design's L5 | real rotation of a running node's log had never been run. Run (as the operator would, with the shipped file, only its path changed): with an **appending** writer, two rotations lost nothing, same pid, no NUL bytes; with a **truncating** `>` redirect, the live log filled with NUL bytes up to the pre-truncation size (18 056 of them), and the next rotation copied them on | **documentation** | fixed: the logrotate file and the Deployment Guide now require an appending writer; the file also says its `create` line is inert under `copytruncate` | `fb3-10/report.txt` |
| F-B3-11 | C-10 | the faucet unit had never been executed | — | **run, PASS:** every sandbox directive as shipped; `systemd-analyze verify` clean; active as `veltris-fb3f`, 0 restarts; `/health` ok; exposure 1.5 "OK"; SIGINT → "stopped cleanly", `Result=success` | `fb3-11/report.txt` |
| F-B3-12 | C-8 | applying the nftables ruleset had never been executed | — | **run, PASS:** `firewall-node.sh allow` (preview changes nothing), `allow --yes`, re-load, `audit` (28444, 28445, 22 open; 28446 not), `remove` twice; then the documented `nft -f` twice and `remove`; the ruleset byte-identical to before after each. **Limits:** the host had no other nftables tables, so "every other table unchanged" compared nothing; and no packet came from another host | `fb3-12/report.txt` |
| F-B3-13 | F-B3-10's run | `veltris-node version` panics on a closed stdout ("failed printing to stdout: Broken pipe", exit 101): every time behind `\| true`, about 1 in 300 behind `\| head -n1` | **product, Rust** | **follow-up** by the project owner's decision — not fixed in M3B unless it affects a validation scenario. Where it did, the script was fixed instead (F-B3-14). The panic itself is unchanged | — |
| F-B3-14 | F-B3-13's impact check | `install-node.sh` read the version through `\| head -n1` under `set -euo pipefail`, so F-B3-13 aborted **1.9 %** of installs (19 of 1000), part-way through. Every harness run makes several installs | **product** | fixed: read to the end with `sed -n 1p` (0 of 1000) | run 4 |
| F-B3-15 | M3.6, running `verify-deployment.sh` as the Deployment Guide showed it | unprivileged, against the 0700 data directory, it reported a healthy node's `node.toml` and `wallet.vwlt` as "missing -- run install-node.sh", and the operator surface as "off" | **product** | fixed: an unreadable directory is one FAIL naming its mode and owner and the `sudo` form, and liveness says why it was not checked; the guide and `service-node.sh`'s hint now say `sudo` | `b5/doc-commands-unprivileged.txt`, run 4 |
| F-B3-16 | F-B3-11 | the faucet unit's install comment said `chmod 0400` for the key; `Faucet-Operations.md` says `chmod 600` | documentation | fixed: the unit comment says 0600, as run | — |

**Observation, not an M3B defect.** Asking `veltris-node address` about a data
directory a running faucet holds refuses with "the wallet in this data directory
could not be opened (LockContention). Restore wallet.vwlt from a backup if it is
damaged." The advice is wrong for that cause; [Runbooks.md](../testnet/Runbooks.md)
already warns operators not to follow it. It is Rust, and M3R's territory.
Source: `b5/faucet-killswitch.txt`.

**Carried from M3R, not M3B's.** F-A6-1 (the unit's `StartLimit*` keys in the
wrong section) was handed to M3B B1 and fixed in `14da129`; the reinstall in step
5a moved the host node's effective start-limit window from 10 s to 5 min
(`env.txt`), and L4 exercised it. F-A0-1, F-A7-2, F-A7-3 and F-A8-4 remain open
as recorded in Phase-127-Plan §12; their evidence directory is no longer on the
validation host.

---

## 7. M3.6 — every Linux command in the operator documents

`scripts/verify-docs.sh --list-linux` prints every Linux command line in the
operator documents — fenced, and inline in prose. Each is below with where it
ran. "Scratch" means the same script and action with the harness's own unit,
user and directory in place of the defaults: the host's own node was never
stopped, upgraded or reinstalled to prove a document.

| document:line | command | where it ran |
|---|---|---|
| Deployment-Guide.md:78 | `sudo ./deploy/testnet/linux/install-node.sh --binary … --peers …` | runs 3 and 4, scenario 18 (`--peers`, four times) and every deployment scenario's setup — scratch `--user`, `--dir`, `--install-path` |
| Deployment-Guide.md:151 | `sudo ./deploy/testnet/linux/service-node.sh install` | exactly, on the host's own node (`env.txt`, step 5a); scenario 20 twice, scratch |
| Deployment-Guide.md:152 | `… service-node.sh start` | every systemd scenario, scratch |
| Deployment-Guide.md:153 | `./deploy/testnet/linux/service-node.sh status` | exactly, unprivileged, on the host's own node (`b5/doc-commands-unprivileged.txt`) |
| Deployment-Guide.md:154 | `sudo … service-node.sh stop` | scenarios 12, 20, L6, scratch — including on an idle unit |
| Deployment-Guide.md:155 | `sudo … service-node.sh uninstall` | scenario 20 twice, scratch |
| Deployment-Guide.md:156 | `sudo journalctl -u veltris-node -f` | exactly, root batch, host node (`b5/root-run.txt`) |
| Deployment-Guide.md:196–199 | `sudo … firewall-node.sh audit`, `allow`, `allow --yes`, `remove` | exactly, F-B3-12 (`fb3-12/report.txt`); `audit` also in scenario 21 |
| Deployment-Guide.md:208 | `sudo nft -f deploy/testnet/linux/veltris-nftables.conf` | exactly, F-B3-12, twice |
| Deployment-Guide.md:240 | `sudo ./verify-deployment.sh --dir /var/lib/veltris` | exactly, root batch, host node: 13 checks, 0 failed. Unprivileged, the F-B3-15 before and after (`b5/doc-commands-unprivileged.txt`) |
| Deployment-Guide.md:321 | `sudo … upgrade-node.sh --new-binary ./veltris-node` | scenarios 22, 23 and M3.3 upgrades 1 and 2, scratch |
| Deployment-Guide.md:322 | `sudo … upgrade-node.sh --rollback` | scenario 24 and M3.3 rollbacks 1 and 2, scratch |
| Deployment-Guide.md:351 | `service-node.sh install` (prose) | as line 151 |
| Faucet-Operations.md:55 | `chmod 600 ./faucet/faucet.key` | exactly, on a scratch faucet (`b5/faucet-killswitch.txt`) |
| Faucet-Operations.md:282 | `touch …/faucet.disabled` | on a scratch faucet's directory: payouts refused with 503, `/health` unavailable; removing the file resumed them |
| Runbooks.md:205 | `systemctl stop veltris-node` | by `service-node.sh stop`, which runs it, against the scratch unit. Not against the host's own node |
| Runbooks.md:206 | `systemctl is-active veltris-node` | exactly, host node: `active` (`b5/doc-commands-unprivileged.txt`) |
| Linux-Deployment-Architecture.md:57 | `nft -f` (prose) | F-B3-12 |
| Linux-Deployment-Architecture.md:94 | `journalctl -u veltris-node` (prose) | root batch, host node; and by the harness for its own unit |
| Linux-Deployment-Architecture.md:123 | `--dir /var/lib/veltris` (prose) | the host node's unit and every command above |
| Linux-Validation-Design.md:37 | `validate-deployment.sh > report.txt` (prose) | runs 1–4 |
| Linux-Execution-Package.md:31, 73, 85, 206–220, 354, 368 | bootstrap, host facts, `apt-get`, the A6 `systemctl`/`journalctl` checks, `chmod 0600` (prose) | Part A, M3R's execution on this host, as recorded in Phase-127-Plan §12; that run's evidence directory is no longer on the host |
| Linux-Execution-Package.md:316 | `sudo systemd-run --collect -p StandardInput=null` (prose) | runs 3 and 4, L3, F-B3-11, F-B3-12 |

**`verify-docs.sh`.** Written for M3.6 because this host has no PowerShell. It
reads its document lists out of `verify-docs.ps1` rather than copying them, runs
the same six checks with the same rules, and adds a seventh: every action and
option passed to a Linux deployment script in a fenced block must be one that
script's own argument parser accepts. Proved before use: on the repository it
reproduced `CLI-Reference.md` byte for byte; on a scratch copy, each of nine
injected faults — a bad flag, subcommand, configuration key, quoted message,
unlabelled block, dead link, script option, script action, and a document-list
mismatch — failed by itself, under its own check name. `verify-docs.ps1` does
not have the seventh check: adding it is a PowerShell change that cannot be run
here, so it waits for the Windows battery required by the M3R.9 acceptance.

---

## 8. What was not executed

Stated so that none of it is read as covered.

- **Traffic from another host.** One host: the firewall's rules were loaded and
  removed, not tested against packets from elsewhere. That, and reachability, are
  M4's.
- **Other distributions.** Debian 13 only.
- **The host's own node was never stopped, upgraded or reinstalled** to prove a
  command; those actions ran against the harness's scratch unit (§7).
- **Windows.** Nothing here is Windows evidence, and no Windows file changed
  except by reference.
- **Docker**, and **publishing Linux release artifacts.** Neither is part of
  M3B; the Scorecard keeps both as named residuals.

Readiness item R-7 ([Linux-Validation-Design.md](../testnet/Linux-Validation-Design.md) §4),
"this document and the architecture reviewed and approved", was satisfied by
the project owner's review and approval at acceptance.

---

## 9. Evidence index

In the run directory on the validation host:

| file | what |
|---|---|
| `env.txt` | host, toolchain, binaries, the host node before and after steps 5a/5b, the note on F-B3-8 |
| `report.txt`, `report-run2.txt` | runs 1 and 2, as far as they got |
| `journal-veltris-vd-run1.txt` | run 1's journal, for F-B3-2 |
| `report-run3.txt`, `unit-run3-states.txt` | run 3 |
| `report-l3.txt`, `pre-reboot.txt` | L3, and the host's state before the reboot |
| `fb3-10/` | rotation: `run.sh`, `report.txt`, `NOTES.txt`, the logs; `attempt1-*` is a void first attempt (logrotate is in `/usr/sbin`, off an unprivileged `PATH`) |
| `fb3-11/`, `fb3-12/` | the faucet unit and nftables runs, with their scripts |
| `fb3-baseline.txt` | the host node, recorded after F-B3-11/12 |
| `b5/` | the unprivileged documented commands, the faucet kill switch, the root batch (`root-run.sh`, `root-run.txt`), run 4, and `run4-tree.diff` |
| `stderr*.txt` | every run's stderr |

---

## Related

- [Phase-127-Plan.md](Phase-127-Plan.md) — M3's metrics, and the amendment recording this
- [Linux-Validation-Design.md](../testnet/Linux-Validation-Design.md) — the scenario catalogue
- [Linux-Deployment-Architecture.md](../testnet/Linux-Deployment-Architecture.md) — the capability matrix these results close
- [Linux-Execution-Package.md](../testnet/Linux-Execution-Package.md) — the checklist that was followed
- [Deployment-Guide.md](../testnet/Deployment-Guide.md) — the Linux procedure, rewritten from these runs
