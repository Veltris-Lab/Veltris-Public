# Troubleshooting

**Phase 126, milestone 6.** Symptoms an operator actually sees, what each one
means, and what to do about it.

Every message quoted here is marked `<!-- emits: ... -->` in the source of this
file, and [`scripts/verify-docs.ps1`](../../scripts/verify-docs.ps1) fails the
build if the string cannot be found in `src/`. So nothing below is a message the
software used to print, or might print, or that somebody remembered printing.

Every fenced block carries a label:

| label | means |
|---|---|
| `command` | something to type; checked against the binaries' own `--help` |
| `output` | a transcript of a real run on the machine this milestone was built on |
| `config` | a fragment of `node.toml` or `faucet.toml`; keys checked against the generated template |
| `illustrative` | a shape to copy, with values that were never run here (a remote address, another operator's host) |

---

## 0. Two questions, in this order

Almost every incident resolves once you know which of these is false:

1. **Is the process running?** `veltris-node start` either holds the terminal or
   it exited with a reason.
2. **Can you read it?** A running node with `observe_enabled = true` answers
   `/status`. A node that answers `503` is running and cannot read its own state,
   which is a different problem from one that does not answer at all -- see
   [Multi-Host-Validation.md](Multi-Host-Validation.md) §2.

Confusing those two costs the most time, so the tooling keeps them apart and so
should you.

---

## 1. It will not start

`check` answers every question in this section without starting anything. Run it
first, always:

<!-- label: command -->
```bash
veltris-node check --dir ./veltris-testnet
```

A healthy directory looks like this. **The warnings are not failures** -- the
last line says so explicitly:

<!-- label: output -->
```
config    ...\node\node.toml
network   veltris-private-testnet-1
listeners blocks + relay on 127.0.0.1
peers     0 for blocks, 0 for relay
mining    off
observe   off
hardening enabled

warning   bind_address is loopback, so no other host can reach this node. Set it to 0.0.0.0 (and open the ports) to accept peers.
warning   no peers and no seeds are configured, so this node will not synchronize with anyone. Add at least one under `peers`.

node.toml is valid. 2 warning(s) above -- none of them stops a node.
```

### 1.1 An unknown key in `node.toml`

<!-- emits: node.toml is not valid for this build: -->
<!-- label: output -->
```
error: node.toml is not valid for this build:
TOML parse error at line 39, column 1
   |
39 | not_a_real_key = 1
   | ^^^^^^^^^^^^^^
unknown field `not_a_real_key`, expected one of `enabled`, `max_connections`, ...
```

`NodeConfig` is `deny_unknown_fields`: a key it does not recognise is refused
rather than ignored, because a silently ignored setting is a node that is not
configured the way its operator believes.

**The list of expected fields is the list for the section the key landed in**,
not for the whole file. The example above sits after `[hardening]`, so serde
offers the hardening keys. If the suggestion looks unrelated to what you were
editing, check which section your line is actually inside.

This is also why **a rollback must restore `node.toml` alongside the binary**: a
file written by a newer build can contain a key an older build refuses. The
upgrade script does this for you and keeps a timestamped `.bak` -- see
[Deployment-Guide.md](Deployment-Guide.md) §6.

### 1.2 A value that is wrong rather than unknown

<!-- emits: bind_address must not be empty -->
<!-- label: output -->
```
error: bind_address must not be empty
```

<!-- emits: one of `error`, `warn`, `info`, `debug` -->
<!-- label: output -->
```
error: `log_level` is `verbose`, but it must be one of `error`, `warn`, `info`, `debug`
```

<!-- label: output -->
```
error: `peers` contains `not a host:::`, which is not an address. Use `host:port` (for example `203.0.113.4:28444`), or a bare host to accept this node's own default ports.
```

Each of these names the field, what it is, and what it must be. That is the
whole diagnostic contract: if a message ever fails to tell you those three
things, that is worth a bug report on its own.

<!-- emits: max_hashes_per_round must be at least 1 -->
Other values checked the same way include `max_hashes_per_round must be at least
1`, and the hardening bounds, which are refused as a group when they cannot be
satisfied together.

<!-- emits: the hardening bounds are unusable -->
<!-- label: output -->
```
error: the hardening bounds are unusable: <what is inconsistent>
```

### 1.3 The port is taken

<!-- emits: The port is most likely already in use, or -->
<!-- label: output -->
```
error: could not bind p2p listener. The port is most likely already in use, or bind_address is not an address this host owns.
```

Two causes, in order of likelihood: another node is already running (see §1.4),
or `bind_address` names an address this machine does not have. `check` catches
the second before anything opens a socket.

### 1.4 Something already owns the data directory

A second process that needs the wallet of a live data directory reports:

<!-- emits: is in use by another Veltris process -->
<!-- label: output -->
```
error: the wallet in this data directory is in use by another Veltris process — usually this directory's node, which is running. Nothing is wrong with the wallet: do not restore it or delete its lock file. Ask the running node instead (`veltris-node status` and `veltris-node address` do, as the account that runs it), or stop that process first.
```

It means **another process holds the single-writer lock** -- almost always the
node you are already running. The wallet is fine. `status` and `address` do not
hit this any more: when the node is running they ask it (§3.1). Releases before
the public mining release printed `could not be opened (LockContention).
Restore wallet.vwlt from a backup if it is damaged.` for the same situation; the
advice to restore was wrong for it then too. That advice is still printed for a
wallet file that is actually damaged, and only then.

**The lock file is not the lock, and deleting it is not the fix.** Since Phase
127 the lock is held by the operating system -- an exclusive handle on Windows,
`flock(2)` on Unix -- so it is released when the owning process ends, however it
ends. `wallet.vwlt.lock` and `chain/<network>/.frozen-lock` are therefore
**permanent** parts of a data directory, present whether or not anything is
running. Their existence says nothing.

Two things follow. A leftover lock file after a crash, a kill or a power cut is
**not** the reason a node will not start; look for a node that is genuinely
still running. And deleting one while a node *is* running is actively harmful:
a second process can then create a fresh file and lock that instead, leaving two
writers on one directory and no error from either. The single exception is a
rollback to a release older than Phase 127, which is covered in
[Runbooks.md](Runbooks.md).

Check for the running node before touching any file:

<!-- label: command -->
```powershell
Get-Process veltris-node -ErrorAction SilentlyContinue | Select-Object Id, StartTime
```

The chain and index report the same contention in their own words:

<!-- emits: If another node is already running on it, stop that one first. -->
<!-- label: output -->
```
error: the chain in this data directory could not be opened (LockContention). If another node is already running on it, stop that one first.
```

---

## 2. It runs, but nothing happens

### 2.1 No peers

A node with no peers is not broken; it has nobody to talk to. `check` warns
about exactly this, and it is the single most common cause of "my node is stuck
at height 0". There is **no peer discovery** -- an operator typed the addresses
in, or there are none. See [Peer-Discovery-Design.md](Peer-Discovery-Design.md).

<!-- label: config -->
```toml
peers = ["203.0.113.4", "203.0.113.5"]
```

### 2.2 Bound to loopback

`bind_address = "127.0.0.1"` accepts nobody from the network. This is the
default, deliberately: a node is private until its operator decides otherwise.
To be reachable, set `0.0.0.0` **and** open the ports on the firewall. One
without the other looks identical from outside.

### 2.3 Mining produces nothing

Difficulty on this network is deliberately trivial, so a miner that produces no
blocks is usually not mining at all. `check` prints `mining off` or `mining on`;
believe it over the configuration you think you wrote.

---

## 3. Reading a running node

### 3.1 `veltris-node status` and `address` on a running node

The running node is the only process that holds the wallet and the chain -- one
writer, always. So `status` and `address`, run against a directory whose node is
running, do not open anything: they leave a request in the data directory's
`query/` directory and the node answers it within a few seconds, with the same
lines as for a stopped node, the wallet balance included. No passphrase is read
(a `--passphrase-fd` given anyway is ignored, and says so). Run them as the
account that runs the node, as for `send`.

If nothing answers within 30 seconds, the lock is held by something that is not
answering: a node still starting, or a `wallet encrypt`/`wallet decrypt` in
progress. The message says so; nothing is wrong with the wallet.

For a monitoring system, read a running node over the operator surface instead
(it carries no wallet data):

<!-- label: config -->
```toml
observe_enabled = true
observe_bind = "127.0.0.1"
observe_port = 28446
```

<!-- label: command -->
```bash
curl http://127.0.0.1:28446/status
curl http://127.0.0.1:28446/health
```

### 3.2 The surface is off

A node with `observe_enabled = false` cannot be read at all, and every tool
reports it as unreachable -- which is true, and not the reason anyone guesses.
`check` prints `observe off` for exactly this reason.

### 3.3 It answers 503

<!-- emits: the node reports itself unavailable: it is running and answering, and its -->
<!-- label: output -->
```
error    seed-1 answered but is not fit to read: the node reports itself unavailable: it is running and answering, and its state could not be read
```

The process is alive and serving; its internal state could not be read. The
usual cause is a lock poisoned by an earlier panic, and the node says so
directly when it can:

<!-- emits: an internal lock was poisoned by an earlier panic; restart the node -->
<!-- label: output -->
```
error: an internal lock was poisoned by an earlier panic; restart the node
```

Restart it. Then find out what panicked -- the log at `info` will show what the
node was doing, and `debug` will show each synchronization round.

---

## 4. The fleet disagrees

Use the harness rather than reading three terminals:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --json run.json
```

| what it reports | what it means |
|---|---|
| different genesis hashes | **not one network, and never will be.** Nothing operational fixes this; the hosts are running different builds or different networks |
| different tips at the same height | a fork. Both may be valid; the heavier chain wins as blocks arrive |
| one host far behind | that host lost its peers, or its clock is wrong |
| `unhealthy` | §3.3 -- the node, not the network |
| `unreachable` | the network, the firewall, or a dead process |

**Clock skew** deserves its own line: a node whose clock is far off may reject
blocks its peers accept. Check it before suspecting anything subtler.

<!-- label: command -->
```powershell
w32tm /query /status
```

---

## 5. The faucet

<!-- emits: could not bind the faucet front door -->
<!-- label: output -->
```
error: could not bind the faucet front door: <reason>
```

The faucet is a full node with an HTTP door, so everything above applies to it
first. Its own failures are almost always the key file or the budget:

<!-- label: command -->
```bash
veltris-faucet check --dir ./veltris-faucet
```

`check` prints whether the key file is `readable` or `MISSING`, and the limits
in force. A drained faucet is not a fault -- see
[Faucet-Operations.md](Faucet-Operations.md).

---

## 6. Before you file a bug

Collect these four things. Every one of them is a command, not a description:

<!-- label: command -->
```bash
veltris-node version
veltris-node check --dir ./veltris-testnet
veltris-ops metrics
```

<!-- emits: set `log_level` before you file a bug report -->
And set `log_level = "debug"` in `node.toml`, reproduce, and attach the log --
the configuration comment says the same thing, at the place you would be
looking.

<!-- label: config -->
```toml
log_level = "debug"
```

What **not** to attach: `wallet.vwlt`. It is the one file in the directory that
cannot be rebuilt, and it is not encrypted at rest.

---

## 7. Related

- [CLI-Reference.md](CLI-Reference.md) -- every command and flag, generated from the binaries
- [Runbooks.md](Runbooks.md) -- procedures for the incidents this page diagnoses
- [Node-Operator-Guide.md](Node-Operator-Guide.md) -- running one node
- [Deployment-Guide.md](Deployment-Guide.md) -- install, service, upgrade, rollback
- [Multi-Host-Validation.md](Multi-Host-Validation.md) -- reachable vs healthy, and fleet checks
- [Infrastructure-Requirements.md](Infrastructure-Requirements.md) -- sizing, and what to alert on
