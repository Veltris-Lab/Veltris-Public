# Runbooks

**Phase 126, milestone 6.** What to do, in order, when something is wrong. One
runbook per incident, each ending in a check that says whether it worked.

[Troubleshooting.md](Troubleshooting.md) diagnoses. This page acts. If you do not
yet know which of the two states you are in -- not running, or running and
unreadable -- start there.

Block labels are the same as that page: `command`, `output`, `config`,
`illustrative`. **A block labelled `illustrative` was never executed here** --
it names a remote host or another operator's address, and the shape is the
guidance, not the values.

---

## How these are meant to be used

Each runbook has the same four parts, because at 3 a.m. structure is worth more
than prose:

1. **Symptom** -- what you saw.
2. **Decide** -- the one question that picks the branch.
3. **Do** -- numbered steps.
4. **Verify** -- the command that proves it is fixed. **A runbook that ends
   without a check has not finished.**

Nothing here needs a maintainer's permission. Every command reads, restarts, or
restores; none of them changes consensus, and none can spend.

---

## R1 -- A node is down

**Symptom.** No process, or the service stopped, or every probe times out.

**Decide.** Did it exit with a message, or vanish?

**Do.**

1. Look for the process before assuming anything:

<!-- label: command -->
```powershell
Get-Process veltris-node -ErrorAction SilentlyContinue | Select-Object Id, StartTime
```

2. Ask the configuration whether it can start at all. This is free and catches
   the majority of failures to start:

<!-- label: command -->
```bash
veltris-node check --dir ./veltris-testnet
```

3. If `check` passes, start it in the foreground once and read what it says.
   Backgrounding a failing node hides the reason:

<!-- label: command -->
```bash
veltris-node start --dir ./veltris-testnet
```

4. If it exits with `LockContention`, a node is **already running** -- you are
   not down. See [Troubleshooting.md](Troubleshooting.md) §1.4 and stop.

**Verify.**

<!-- label: command -->
```bash
curl http://127.0.0.1:28446/health
```

---

## R2 -- A node answers, but reports itself unavailable

**Symptom.** `/health` returns `503`; the harness records the host as
`unhealthy` rather than `unreachable`.

**Decide.** Is it one node or all of them? One node is this runbook. All of them
at once is not a node problem -- look at what changed on the host.

**Do.**

1. Confirm the classification rather than assuming it. `unhealthy` and
   `unreachable` send you to different places:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario reachability --scenario health
```

2. Capture the log tail before restarting -- **restarting destroys the evidence
   of what poisoned the lock.**

3. Restart the node.

4. If it comes back healthy, raise `log_level` and wait for it to recur:

<!-- label: config -->
```toml
log_level = "debug"
```

**Verify.** The health scenario passes, and the node reports a height that is
not zero:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario health
```

---

## R3 -- The fleet does not agree

**Symptom.** `convergence` fails, or two hosts report different tips.

**Decide.** Same genesis, or different?

**Do.**

1. Ask which it is. The harness separates these two cases because only one of
   them is survivable:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario identity --scenario convergence --json split.json
```

2. **Different genesis hashes: stop.** Those hosts are not one network and no
   operational action will make them one. Somebody is running a different build
   or a different network. Nothing below applies.

3. Same genesis, different tips: this is a fork, and forks resolve themselves as
   the heavier chain arrives. Give it time and re-run `convergence`.

4. If one host stays behind while the others move, treat it as an isolated node:
   check its peers, its clock, and its reachability from the others.

<!-- label: command -->
```bash
veltris-node check --dir ./veltris-testnet
```

**Verify.**

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario convergence
```

---

## R4 -- An upgrade went wrong

**Symptom.** The node will not start after an upgrade, or starts and reports the
wrong version.

**Decide.** Did the upgrade script run to completion?

**Do.**

1. Ask the running node what it is, rather than trusting the file you copied:

<!-- label: command -->
```bash
veltris-node version
```

2. The upgrade script verifies the **running** version and rolls back by itself
   when that check fails. If it did roll back, you are already on the previous
   binary -- confirm with the command above rather than assuming.

3. If you are rolling back by hand, restore **the binary and `node.toml`
   together.** A configuration written by a newer build can contain a key the
   older build refuses outright -- `deny_unknown_fields`, see
   [Troubleshooting.md](Troubleshooting.md) §1.1. The script keeps a timestamped
   `.bak` of the live configuration for this reason.

4. **Rolling back to a release older than Phase 127 also requires removing the
   lock artifacts** -- `wallet.vwlt.lock` and `chain/<network>/.frozen-lock`.
   Those releases treated the mere existence of a lock file as evidence that
   another node was running, and refuse to start while one is present; current
   releases open and lock the file instead, so it is always there. The failure
   does not look like a lock problem. Observed on Linux with a pre-Phase-127
   binary, during M3R validation:

<!-- emits: Restore wallet.vwlt from a backup if it is damaged. -->
<!-- label: output -->
```
error: the wallet in this data directory could not be opened (LockContention). Restore wallet.vwlt from a backup if it is damaged.
```

   **Do not restore the wallet.** Nothing is wrong with it: the refusal comes
   from the leftover `wallet.vwlt.lock`. The message names no node and no
   process. Remove the lock artifacts as below.

   **The order is not optional. Stop the node, confirm it is stopped, and only
   then remove the files:**

<!-- label: command -->
```bash
systemctl stop veltris-node
systemctl is-active veltris-node
```

   `is-active` must report `inactive` before anything is deleted. Removing a
   lock file under a live node is worse than the failed rollback it would be
   avoiding: the running node keeps its lock on the now-unlinked file, a second
   process creates a fresh one and locks that, and the directory ends up with
   two writers and no error from either.

   **The full order, which is what the upgrade script performs:** stop; confirm
   stopped, and abort if it is not; restore the binary; restore `node.toml`,
   keeping the live one beside itself as a `.bak`; remove the lock artifacts;
   start. What matters is that removal happens **after the node is confirmed
   stopped and before it is started again** — everything between those two
   points is safe, and nothing outside them is.

5. Never upgrade a whole fleet at once. `veltris_build_info` makes a half-upgraded
   fleet visible, which is the point of having it.

**Verify.** The node runs, reports the expected version, and keeps up:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario build-uniformity --scenario convergence
```

A mixed fleet is reported as a **warning**, not a failure: that is what a rolling
upgrade looks like from outside.

---

## R5 -- The disk is full

**Symptom.** Writes fail; the node stops or refuses to persist.

**Decide.** Is it the chain, the index, or something else on the volume?

**Do.**

1. Measure before deleting anything:

<!-- label: command -->
```powershell
Get-ChildItem -Path .\veltris-testnet -Recurse -File | Measure-Object -Property Length -Sum
```

2. **`explorer.vexi` is a rebuildable cache.** Deleting it frees its share
   immediately and costs a rebuild on next start. It is the only file in the
   directory that is safe to delete.

3. `chain/` is not deletable in place -- it comes back from the network, but only
   by resynchronizing from peers.

4. **`wallet.vwlt` is never deletable.** It is the one file that cannot be
   rebuilt from anything.

Sizing that informs this decision is in
[Infrastructure-Requirements.md](Infrastructure-Requirements.md) §1: roughly a
kilobyte per block for chain plus index, measured on empty blocks.

**Verify.**

<!-- label: command -->
```bash
veltris-node start --dir ./veltris-testnet
```

---

## R6 -- The index is damaged

**Symptom.** The node reports that the explorer index could not be built.

**Do.** Delete `explorer.vexi` and start the node. It rebuilds from the chain,
which is authoritative; the index never is. `veltris-ops faults` exercises this
path directly and reports four damaged index shapes rebuilding identically.

**Verify.** The node starts, and its height matches its peers.

---

## R7 -- The faucet is drained or refusing

**Symptom.** Requests are refused; the budget is exhausted.

**Decide.** Refusing (a limit did its job) or broken (it cannot serve at all)?

**Do.**

1. Ask it:

<!-- label: command -->
```bash
veltris-faucet check --dir ./veltris-faucet
```

2. A drained faucet is **not an incident.** A faucet is by construction an online
   key that gives coins to strangers; on a public network it will be drained
   eventually. The limits bound the rate and the total, not the ending. Refill
   it, or do not.

3. Treat a drained faucet as a security incident only if the drain outran the
   limits -- that would mean the limits are not doing what they claim.

**Verify.**

<!-- label: command -->
```bash
veltris-faucet check --dir ./veltris-faucet
```

---

## R8 -- Suspected data loss

**Symptom.** A node came back at a lower height than it had, or the wallet looks
wrong.

**Do.**

1. **A node that answers at height 0 after a restart has lost its chain**, which
   is worse than one that did not come back. The harness treats it that way too:
   `restart-recovery` fails rather than passes when the chain does not return.

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario restart-recovery
```

2. Balances and history are **always re-derived from the chain**, so a stale
   wallet cannot contradict consensus. If balances look wrong but the chain is
   intact, the chain is right.

3. Restore `wallet.vwlt` from backup only if the file itself is damaged -- and
   remember that `LockContention` is not damage
   ([Troubleshooting.md](Troubleshooting.md) §1.4).

**Verify.** Height and tip agree with the rest of the fleet:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario convergence
```

---

## R9 -- Standing up a new host

Not an incident, but the procedure most often done under time pressure.

<!-- label: command -->
```bash
veltris-node init --dir ./veltris-testnet --wallet-encryption none
veltris-node check --dir ./veltris-testnet
veltris-node start --dir ./veltris-testnet
```

The peers have to come from somewhere, and that somewhere is another operator:

<!-- label: illustrative -->
```toml
peers = ["203.0.113.4", "203.0.113.5"]
```

Those addresses are documentation ranges. **Two or more peers, not one:** a node
with a single peer trusts that peer for its entire view of the chain, and the
software cannot fix that -- only the configuration can.

Full procedure, including running it as a service and opening the firewall, is in
[Deployment-Guide.md](Deployment-Guide.md).

---

## What has no runbook, on purpose

- **Consensus disagreement between builds.** There is no operational recovery;
  it is a code problem.
- **A drained faucet as an emergency.** §R7.
- **Peer discovery failure.** There is no discovery to fail. If every configured
  peer is down, a node has no way to find the network, and someone has to hand
  out addresses again.
- **Remote restart.** The tooling starts and stops nodes on the machine it runs
  on. Restarting a host elsewhere needs a remote agent, and none exists.

---

## Related

- [Troubleshooting.md](Troubleshooting.md) -- diagnosis, and the exact messages
- [CLI-Reference.md](CLI-Reference.md) -- generated from the binaries
- [Deployment-Guide.md](Deployment-Guide.md) -- install, service, firewall, upgrade, rollback
- [Multi-Host-Validation.md](Multi-Host-Validation.md) -- the harness these runbooks lean on
- [Infrastructure-Requirements.md](Infrastructure-Requirements.md) -- sizing, backup, monitoring
- [Faucet-Operations.md](Faucet-Operations.md) -- the hot key and its bounds
