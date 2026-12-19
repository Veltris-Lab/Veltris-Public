# Deploying a Veltris node

**Phase 126, milestone 4.** Putting a node on a host, keeping it there, and
changing its version without losing it.

This is the operational half. [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md)
says what the network is made of and who has to trust whom;
[Infrastructure-Requirements.md](Infrastructure-Requirements.md) says what a host
needs and what the security assumptions are.

Artifacts referenced throughout live in [`deploy/testnet/`](../../deploy/testnet/).

---

## 0. Which platform is real

| | |
|---|---|
| **Windows** | Everything below was **run**. |
| **Linux** | Everything below was **run** on Debian 13 (systemd 257, nftables 1.1.3) in Phase 127 M3B, by [`scripts/validate-deployment.sh`](../../scripts/validate-deployment.sh) and the M3B closeout — see [M3B-Linux-Validation-Report.md](../release/M3B-Linux-Validation-Report.md). One host: nothing here shows traffic arriving from another machine. |

This distinction is repeated wherever it matters rather than stated once and
forgotten. A deployment guide that quietly implies both platforms were tested is
worse than one that has no Linux section at all.

Two Windows steps need Administrator and could not be exercised in that
validation either: registering a **boot-triggered** scheduled task, and applying firewall
rules. Both are called out where they appear.

---

## 1. What you are installing

One binary, one configuration file, one data directory. That is the whole model.

| | |
|---|---|
| `veltris-node` | the node: validates, stores, serves peers, optionally mines |
| `node.toml` | every bound it enforces; nothing is hidden |
| the data directory | chain, wallet, explorer index, and the single-writer lock |

Two more binaries deploy the same way when you need them: `veltris-faucet`
([Faucet-Operations.md](Faucet-Operations.md)) and `veltris-ops`, which is a
validation tool rather than a service.

**Ports.** 28444 (blocks) and 28445 (relay) are the public pair. 28446 is the
read-only operator surface and stays on loopback. 28450 is the faucet's front
door and belongs behind a reverse proxy. The reasoning is in the architecture
document; the firewall artifacts enforce it.

---

## 2. Install

### Windows

```powershell
cd deploy\testnet\windows
.\install-node.ps1 -Dir C:\veltris\node -WalletEncryption none -Peers "203.0.113.4:28444","203.0.113.5:28444"
```

`-WalletEncryption` is required for a new installation, as on Linux; `none` is a
plaintext wallet, and there is no default.

Profiles: `-ConfigProfile community` (the default), `seed`, or `miner`. The
parameter is `-ConfigProfile` and not `-Profile` because `$Profile` is a
PowerShell automatic variable.

The script creates the directory, runs `veltris-node init` (which generates the
wallet and key), applies the profile with `data_dir` rewritten for this host,
and then runs `veltris-node check`. **It fails if the result is not a
configuration the node would accept**, because an install that leaves a broken
`node.toml` behind has not installed anything.

Re-running it is safe. It re-applies the profile and re-validates, backs up a
`node.toml` it is about to replace, and never touches the chain or the wallet.

### Linux

```bash
sudo ./deploy/testnet/linux/install-node.sh \
    --binary ./veltris-node \
    --wallet-encryption none \
    --peers 203.0.113.4,203.0.113.5
```

`--wallet-encryption` is required for a new installation, and there is no
default: `none` is a plaintext wallet. `passphrase` (an encrypted wallet) is supported by the Linux installer when run at a terminal: `veltris-node` prompts for the new passphrase itself, and the installer prints how to store it as an encrypted systemd credential `veltris-wallet-passphrase` (host key), which the unit imports at start with `ImportCredential=`, before the service is started. See [Node-Operator-Guide.md](Node-Operator-Guide.md) §3.1 for what importing does and does not cover. The Windows installer refuses it (OPEN-6). On an existing installation
it may be left out; installing never changes an existing wallet policy.

Peers are **bare IPv4 addresses**, exactly as the published seed list gives them
([Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) §1.2). A bare address
is dialled on both transports — blocks at 28444 and transaction relay at 28445.
Two forms look close and are not:

- `203.0.113.4:28444` pins the **block** port. The node synchronizes blocks
  through it and **never relays a transaction** to or from it; `check` warns.
  Use a pinned form only together with `relay_peers` naming the relay address.
- `seed-a.example.org` is refused: the node accepts IP addresses only.

Creates a `veltris` system account, `/var/lib/veltris` at mode 0700, installs to
`/usr/local/bin`, applies the profile (`--profile community`, the default, `seed`,
or `miner`), and validates. Same shape, same refusal on a bad configuration.

The directory is 0700 and the wallet inside it 0600, owned by `veltris`: the
wallet is not encrypted at rest, so those two modes are all that protect it. A
consequence worth knowing before it surprises you: **your own account cannot
look inside**, so anything that reads the directory — `verify-deployment.sh`
included — runs as root.

Re-running it is safe, and was run four times back to back: each re-install of
an existing directory leaves its own uniquely named `node.toml.<time>.bak`, even
within the same second, and the wallet, chain, ownership and modes are untouched.

### At least two peers, from two operators

A node with one peer is trusting that peer for its entire view of the chain.
There is no software fix for that; only the configuration can help. `check` and
`verify-deployment` both warn when the list is empty, and neither can tell
whether the peers you did name are independent — only you know that.

---

## 3. Run it unattended

### Windows: a scheduled task, not a service

`veltris-node` is a console application. A Windows service has to speak the
Service Control Manager protocol, and a program that does not is killed after
about thirty seconds with *"the service did not respond to the start request"*.
The usual answer is a wrapper — NSSM, WinSW, srvany — and this project does not
ship one: adding a third-party binary to a deployment is a supply-chain decision
that belongs to the operator.

A scheduled task with a startup trigger and a restart policy gives what a node
needs, using only what Windows already has.

```powershell
.\service-node.ps1 -Action Install -Dir C:\veltris\node    # Administrator
.\service-node.ps1 -Action Status
.\service-node.ps1 -Action Stop
.\service-node.ps1 -Action Uninstall
```

`-Trigger AtStartup` (the default) starts the node at boot with nobody logged
on, and **needs Administrator**. `-Trigger AtLogOn` registers under your own
account with no elevation — right for a workstation, and useless for a server,
because a rebooted host with nobody logged on runs no node. The script says
which one you got.

Three things worth knowing, each of which was found by running this rather than
by reading it:

- **The task state is not the node's health.** A task can read `Running` over a
  node that cannot reach a peer. Ask the node.
- **`-Action Stop` is abrupt.** Neither stopping the task nor killing the
  process delivers Ctrl-C, so the clean-shutdown path does not run. That is safe
  — storage v2 is crash-consistent and recovers a torn tail on the next open —
  but the explorer index is rebuilt on the next start, which costs time. For a
  genuinely clean stop, run the node in the foreground and press Ctrl-C.
- **Stopping the task alone does not stop the node.** The task's process is
  `cmd.exe`, so `Stop-ScheduledTask` orphans `veltris-node.exe` with the data
  directory still locked. The script now kills the node process for that
  directory too, and reports how many it found.

### Linux: systemd

```bash
sudo ./deploy/testnet/linux/service-node.sh install     # writes, reloads and enables the unit
sudo ./deploy/testnet/linux/service-node.sh start
./deploy/testnet/linux/service-node.sh status
sudo ./deploy/testnet/linux/service-node.sh stop        # clean: SIGINT, then waits for it
sudo ./deploy/testnet/linux/service-node.sh uninstall   # the unit only; the data directory stays
sudo journalctl -u veltris-node -f
```

`install` renders [`veltris-node.service`](../../deploy/testnet/linux/veltris-node.service),
reloads systemd, and enables the unit; it does not restart a running node.
Running it twice leaves one unit, and `uninstall` twice is not an error. The
journal is the log (see §7); reading it needs root or the `adm` group.

What was established by running it, not by reading it:

- **It runs as `veltris`, never as root** — the main process, checked by uid.
- **It comes back after a reboot by itself**, healthy, at the height it had.
- **A clean stop releases the data-directory lock**, so the next start does not
  fail with a lock contention that looks like a damaged wallet.
- **`Restart=on-failure` does not hide a bad configuration.** A node refusing
  its `node.toml` was restarted ten times and then held down by the start limit
  (10 in 300 s) rather than looping forever; fixed, it started healthy.
- **SIGTERM is a clean shutdown**, the same as SIGINT (Phase 127 M3R). The unit
  still sets `KillSignal=SIGINT`, which is simply the signal the node was first
  built to handle.

**Unit state is not node health.** `status` says so and points at
`verify-deployment.sh`, which asks the node.

---

## 4. Firewall

**Windows, Administrator:**

```powershell
.\firewall-node.ps1 -Action Audit     # read-only, no elevation
.\firewall-node.ps1 -Action Allow -WhatIf
.\firewall-node.ps1 -Action Allow
```

**Linux, root** (on Linux even reading the rules needs `CAP_NET_ADMIN` — a
platform difference from the Windows audit):

```bash
sudo ./deploy/testnet/linux/firewall-node.sh audit        # read-only, repeatable
sudo ./deploy/testnet/linux/firewall-node.sh allow        # preview: changes nothing
sudo ./deploy/testnet/linux/firewall-node.sh allow --yes
sudo ./deploy/testnet/linux/firewall-node.sh remove
```

Read [`veltris-nftables.conf`](../../deploy/testnet/linux/veltris-nftables.conf)
first. Its input policy is `drop`, so it owns the host's inbound traffic even
though it lives in a table of its own. `allow` refuses outright if `sshd` listens
on a port the ruleset would drop, lists every other listening port it would cut
off, and checks afterwards that every other table is unchanged. `remove` deletes
the `inet veltris` table and nothing else. Loading it directly with
`sudo nft -f deploy/testnet/linux/veltris-nftables.conf` does the same thing
without those checks.

The rules are **not persistent**: they do not survive a reboot or a reload of the
host's own nftables configuration, and `audit` says so. Making them persistent
is left to the operator.

Both open 28444 and 28445 and **deliberately leave 28446 shut**. The operator
surface is read-only — no wallet, no keys, no control — so exposing it is not a
compromise. It is still a mistake: it publishes this node's chain state to
anyone who asks and adds one more thing to point a flood at. Scrape it through a
tunnel:

```bash
ssh -L 28446:127.0.0.1:28446 node.example
```

`-Action Audit` reports any rule that opens 28446, whoever created it.

A firewall rule is not reachability. `bind_address` must also be `0.0.0.0`, and
anything upstream — router, cloud security group — has to agree. Prove it from
another host.

---

## 5. Verify

```powershell
.\verify-deployment.ps1 -Dir C:\veltris\node
```

```bash
sudo ./verify-deployment.sh --dir /var/lib/veltris
```

**On Linux, run it as root.** The data directory is 0700, so an unprivileged run
cannot see inside it; it says exactly that and fails, rather than reporting a
healthy node's files as missing.

Named checks, each `PASS`, `WARN`, or `FAIL`; exit 1 if anything failed. It never
writes to the data directory and never takes its lock, so it is safe against a
running node and against a stopped one. `-Json` emits one object for a harness.

What it asks:

| check | why it is there |
|---|---|
| binary, network | the right version of the wrong network is a real mistake |
| data directory, `node.toml`, `wallet.vwlt` | files that must exist |
| chain storage, free space | a full disk is the most boring way to lose a node |
| configuration | delegated to `veltris-node check` — the same loader the node uses |
| peers | no peers and no seeds means this node synchronizes with nobody |
| liveness | `/health`, when the operator surface is on |
| chain state | height, tip, peers, connections, mempool |
| **running version** | see below |

The last one is the reason build identity was added in this milestone. It
compares the version the **running process** reports against the binary on disk,
and fails when they differ:

```
FAIL running version   the running node is 0.1.37 but the binary on disk is
                       0.1.38 -- it was replaced without a restart
```

Replacing a file and restarting nothing is the most common way an upgrade
silently does not happen, and before this milestone nothing could detect it.

---

## 6. Upgrade

```powershell
.\upgrade-node.ps1 -Dir C:\veltris\node -NewBinary C:\downloads\veltris-node.exe -WhatIf
.\upgrade-node.ps1 -Dir C:\veltris\node -NewBinary C:\downloads\veltris-node.exe
```

The order matters more than any individual step:

1. **Interrogate the new binary first** — while the old node is still up and
   nothing is at risk. A binary that will not run, or that serves a different
   genesis, is refused here. A genesis change is a different network, not an
   upgrade; swapping the binary would orphan this node from its own chain.
2. **Back up the binary and `node.toml`** — before anything is stopped.
3. Stop, swap, start.
4. **Verify that the running node reports the new version.** Not that the file
   changed. That the process says so.
5. **On failure, roll back automatically**, then verify the old version is
   healthy — and say so loudly if it is not, because that is no longer an
   upgrade problem.

The chain is never touched. Storage v2 is forward-compatible within this
network, and a rollback restores a binary, never data.

Manually:

```powershell
.\upgrade-node.ps1 -Dir C:\veltris\node -Rollback
```

restores the most recent backup, restarts, and verifies.

**Measured, on Windows, with two real builds:**

| | |
|---|---|
| upgrade 0.1.37 → 0.1.38 | `/status` reported `"version":"0.1.38"`, height and tip unchanged |
| rollback 0.1.38 → 0.1.37 | `/status` reported `"version":"0.1.37"`, height and tip unchanged |
| binary swapped, node not restarted | `verify-deployment` returned `FAIL running version` and exit 1 |

**Linux**, the same sequence step for step:

```bash
sudo ./deploy/testnet/linux/upgrade-node.sh --new-binary ./veltris-node
sudo ./deploy/testnet/linux/upgrade-node.sh --rollback
```

Backups go under `/var/backups/veltris/<unit>/<time>/`, the binary and
`node.toml` together.

**Measured, on Debian 13 (systemd 257), with two real builds:**

| | |
|---|---|
| upgrade 0.1.37 → 0.1.38, twice | the running node reported 0.1.38 each time |
| rollback 0.1.38 → 0.1.37, twice | the running node reported 0.1.37 each time |
| the second rollback, across the hazard below | the 0.1.37 binary alone refused the 0.1.38 `node.toml`, naming the field; the rollback restored both and the node ran |
| upgrade to the version already installed | a no-op: no backup, no stop, the same main pid |
| a binary serving a different genesis | refused before anything stopped: the unit still running as the same pid, the binary untouched, no backup |
| rollback after an operator edit | binary and `node.toml` restored together, the edit kept as a `.bak`, the wallet untouched |

---

## 6.1 What repeating a procedure does, and what it preserves

Every script here is safe to run twice. That is a property worth stating rather
than hoping for, because the moment an operator most wants to re-run something
is the moment they are least sure what the last run did.

**Verified by [`scripts/validate-deployment.ps1`](../../scripts/validate-deployment.ps1)
on Windows and [`scripts/validate-deployment.sh`](../../scripts/validate-deployment.sh)
on Linux, each of which runs the real scripts against a real node.** The table
names the Windows scripts; on Linux, `install-node.sh` ran four times with three
distinct backups, `service-node.sh install` twice left one unit and `uninstall`
twice none, `stop` on an idle unit was not an error, two `firewall-node.sh
audit` runs were byte-identical and left the ruleset unchanged, and an upgrade
to the installed version did nothing.

| repeated | result |
|---|---|
| `install-node.ps1` ×3 | one `node.toml`, byte-identical after each run. One `.bak` per re-run of an *existing* install; a fresh install makes none, because the file it would preserve is the default the node just generated |
| `service-node.ps1 -Action Install` ×2 | **one** task. `Register-ScheduledTask -Force` replaces rather than duplicating |
| `service-node.ps1 -Action Uninstall` ×2 | the second reports "no such task" and exits 0 |
| `service-node.ps1 -Action Stop` on an idle node | not an error |
| `firewall-node.ps1 -Action Audit` ×2 | byte-identical output. It reads and never writes, which is why it needs no elevation |
| `upgrade-node.ps1` to the version already installed | "Already at X. Nothing to do." No backup, no stop, no restart |

### What survives

| | |
|---|---|
| re-install | the **wallet is never regenerated** — same file, same payout address — and the chain is untouched. A re-install that rotated a key would be the most expensive thing this tooling could do |
| uninstall | removes the scheduled task and **nothing else**. The data directory, wallet, and chain remain. Deleting them is a separate decision and the script says so |
| upgrade | replaces the binary. `node.toml`, `wallet.vwlt`, `chain/`, and `explorer.vexi` are untouched; height and tip are unchanged across the swap |
| rollback | restores the binary **and** `node.toml` — see below — and touches neither wallet nor chain |

### Why rollback restores the configuration too

`NodeConfig` is `#[serde(deny_unknown_fields)]`. A newer binary writes fields an
older one has never heard of, so rolling back the **binary alone** leaves a node
that refuses to start, complaining about a field the operator never typed. The
configuration has to go back with it.

That creates one hazard, and it is handled: an edit made *after* the upgrade
would be overwritten by the restore. So rollback copies the current `node.toml`
to a timestamped `.bak` first. **Nothing an operator wrote is discarded** — worst
case it is beside the file, one rename away.

### Rolling back below the wallet-encryption release

Rollback restores a binary and `node.toml`; it never touches `wallet.vwlt`.
A binary from before wallet encryption (M-13), given an **encrypted** wallet,
refuses it — `Encrypted` — without writing it, so the node does not start.
Its message ("the wallet in this data directory could not be opened
(Store(Encrypted))…") cannot be changed after the fact.

To roll back below that release with an encrypted wallet, **first**, with the
current binary and the node stopped, record the opt-out and decrypt
deliberately:

1. set `[wallet] encryption = "none"` in `node.toml`;
2. run `veltris-node wallet decrypt --dir <DIR> --write-plaintext`
   ([Node-Operator-Guide.md](Node-Operator-Guide.md) §6.2) — the wallet's keys
   are then plaintext again, and an encrypted backup is kept;
3. then roll back.

Or keep the newer binary. Restoring a plaintext migration backup also works,
and is itself a return to plaintext keys. Neither the upgrade nor the rollback
script ever decrypts, encrypts or rewrites a wallet.

### One refusal that happens before anything stops

`upgrade-node.ps1` asks the new binary what it is *before* stopping the node. A
binary serving a different genesis is refused there:

```
the new binary serves a different genesis.
  installed: genesis 00613eb9...c7df
  new:       genesis 00000000...0000
That is a different network, not an upgrade. Stopping.
```

The running node is never touched, and the installed binary is still in place.
That ordering is the difference between a refused upgrade and a stopped node
with an orphaned chain.

---

## 7. Logging

`log_level` in `node.toml`, one of `error`, `warn`, `info`, `debug`. **It was
dead configuration until this milestone** — validated on load, then read by
nothing, so an operator who set `error` still got a heartbeat every thirty
seconds. It now governs what `start` writes.

| level | what a healthy node writes |
|---|---|
| `error` | **nothing at all.** Mining and startup are silent; only a failure speaks |
| `warn` | advisories and degradations, on stderr |
| `info` | the default: startup, sync advances, blocks, a heartbeat every 30s, shutdown |
| `debug` | that, plus a per-round trace, rate-limited to one line a second |

Measured on one mining node, per run: **error 0, warn 0, info 28** lines to
stdout.

Only `start` is gated. `check`, `status`, `genesis`, `address`, and `version`
print what they were asked for whatever the level — they are questions with
answers, not a running node's log.

**Warnings and errors go to stderr**, so a service manager or a `2>` redirection
can separate a problem from the chatter without parsing it.

The `debug` trace exists because at `info` a synchronization round that found
nothing looks exactly like a round that never happened:

```
2026-07-29 17:08:50Z  debug   round   delivered 0 not_found 0 height 9 relayed 0
```

"Peers answer but deliver nothing", "peers deliver but the chain does not
advance", and "peers do not have what we asked for" are three different faults,
and this line tells them apart. It needs at least one peer configured — with
none, the node skips synchronization entirely and there is nothing to trace.

Output is UTF-8. Windows rotation is not automatic: the task appends to one
file. Rotate it, or set `log_level = "warn"`, which makes a healthy node nearly
silent while leaving every problem visible. On Linux the journal handles it; the
shipped `logrotate` file is only for a deployment that redirects to a file, and
it uses `copytruncate` because the node holds its output stream open and has no
reopen signal. **That redirect must append** — systemd's
`StandardOutput=append:`, or `>>`. With a plain `>` the node keeps writing at its
old offset after each truncation, and the log fills with NUL bytes up to that
point; rotation was run both ways on Debian 13 to establish it.

---

## 8. Recovery

Every case below was exercised on Windows by
[`scripts/validate-deployment.ps1`](../../scripts/validate-deployment.ps1), and
the first three again on Linux by
[`scripts/validate-deployment.sh`](../../scripts/validate-deployment.sh): a
restart through systemd resumed at height 2 and advanced to 46; the index,
deleted at height 2, was rebuilt with the chain untouched; a `SIGKILL` at height
5 left a directory that reopened and extended to 6.

| situation | what happens | verified |
|---|---|---|
| ordinary restart | the chain is replayed and verified on open; the wallet re-derives from the chain; the index loads from disk | resumed at height 2, advanced to 3 |
| `explorer.vexi` deleted or corrupt | rebuilt automatically. It is a cache and never authoritative — the cost is time | deleted at height 3, rebuilt, chain untouched |
| abrupt kill, no Ctrl-C | storage v2 recovers a torn tail on the next open | killed at height 3, reopened and extended to 4 |
| chain corruption beyond that | resynchronize from peers: stop, delete the `chain` directory, start | not exercised — it is a full resync |
| `node.toml` unreadable | the node refuses to start and names the field | six error cases, each naming its field |

**The wallet is the one thing that cannot be rebuilt.** `wallet.vwlt` holds keys
and nothing else — balances and history are always re-derived from the chain, so
a stale wallet file cannot contradict consensus. It is not encrypted at rest.
Back it up; the chain will come back from the network and the wallet will not.

---

## 9. When it will not start

| symptom | cause |
|---|---|
| `` `field` is `x`, but it must be … `` | exactly what it says. Every configuration refusal names its field |
| a message about the data directory lock | another node has this directory. Only one process may hold it |
| `Address already in use` | something else is on 28444/28445/28446 |
| starts, then `synchronization is failing` | peers unreachable: firewall, wrong port, or a peer that is down |
| runs, height never moves, no errors | it has no peers. `check` says so as an advisory |
| Windows task `Ready`, `LastTaskResult 1`, empty log | the task's command is broken. See `deploy/testnet/README.md` — this exact failure shipped once and is fixed |

Two commands answer most of it:

```bash
veltris-node check --dir <dir>       # what is wrong with the configuration
curl -s localhost:28446/status       # what the running node thinks
```

---

## 10. Related

- [Runbooks.md](Runbooks.md) — what to do when an install, upgrade, or rollback goes wrong
- [Troubleshooting.md](Troubleshooting.md) — the exact messages, and what each one means
- [CLI-Reference.md](CLI-Reference.md) — every command and flag, generated from the binaries
- [Testnet-Release-Notes.md](../release/Testnet-Release-Notes.md) — what this build is, and what it is not
- [Infrastructure-Requirements.md](Infrastructure-Requirements.md) — sizing, security assumptions, routine operations
- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — components, trust boundaries, failure domains
- [Faucet-Operations.md](Faucet-Operations.md) — the faucet, which is a node with a hot key
- [Node-Operator-Guide.md](Node-Operator-Guide.md) — running one node, day to day
- [Operational-Validation.md](Operational-Validation.md) — what `veltris-ops` measures
