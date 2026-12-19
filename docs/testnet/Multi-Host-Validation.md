# Multi-host validation

**Phase 126, milestone 5.** `veltris-ops multihost` drives a fleet described by
an inventory and records what happened, in a form a person can read and a script
can diff.

---

## 0. What has actually been run

**One machine.** Every result below came from `127.0.0.1` — three real nodes for
the passing run in §7, and for the failure run in §8 two endpoints that were not
nodes at all (§9 says exactly what they were). That is the hardware this phase
had. The harness is written for a fleet spread across hosts and has never met one.

That is not a footnote here — it is a field. `all_loopback` is in the JSON, and
this sentence is in every text report:

```
scope   3 host(s), 3 controllable, all on this machine (127.0.0.1)
        — nothing here crossed a network
```

So a rehearsal cannot be mistaken later for a distributed result. When real hosts
exist, the same command produces the same report with that clause absent, and the
difference is the evidence.

**Where a node is, is decided from its `p2p` address** — where its peers dial it,
the path that convergence and propagation actually travel — and not from the URL
the harness reads it through (schema 2, Phase 127 M4 preparation). Surfaces stay
on loopback and are read through SSH tunnels, so under schema 1 a fleet spread
across the internet was reported as `all_loopback: true`. A real run now says:

<!-- label: illustrative -->
```
scope   3 host(s), 3 controllable; p2p on 3 distinct address(es) (0 loopback, 0 unresolved);
        3 operator surface(s) read through local tunnels
```

It says "distinct addresses", never "machines" or "providers": two hosts on one
IP are one machine and the report says so, and provider or region independence
(M4.2) needs evidence — ASNs, measured RTT — that this harness does not have. A
name that does not resolve within `probe_secs` is `unresolved` and `0.0.0.0` is
`unusable`; neither is ever counted as crossing a network. A host with no `p2p`
is judged from its surface, with a warning that a surface may be a tunnel.

**What a single-host run does and does not establish.** It exercises every
scenario, the metric pipeline, the process control, and the report formats. It
says nothing about latency, packet loss, NAT, clock skew between machines, or
firewall behaviour — the things that only appear when there is a network in
between.

---

## 1. How it reaches a node

Through the read-only operator surface milestone 2 built: `/health`, `/status`,
`/metrics` over HTTP. That is the whole mechanism, and it settles several things
at once.

| | |
|---|---|
| **One host and twenty are the same code** | a local node and a node across a tunnel differ only in the URL |
| **No protocol change** | nothing here speaks the p2p transports. A node scores an unknown frame magic as malformed and eventually bans the sender, so a harness that invented a probe message would get itself banned |
| **It cannot break anything** | the surface has no wallet and no controls, so pointing this at a live fleet is safe by construction rather than by care |

**The surface must be on.** A host with `observe_enabled = false` cannot be
measured at all, and the harness reports it as unreachable — which is true, and
not the reason anyone would guess. Turn it on before blaming the network.

---

## 2. Unreachable, unhealthy, up

Three states, because the node has three. Every reading carries one of them, in
JSON, in CSV, and in the text table.

| state | means | where to look |
|---|---|---|
| `up` | answered, and the answer was a node status | nowhere |
| `unhealthy` | **answered, and is not fit to be read** | the node, and its data directory |
| `unreachable` | **nothing answered at all** | the network, the firewall, or whether the process is running |

The middle row is the one that has to exist. A node whose state lock is poisoned
answers its operator surface with `503 {"status":"unavailable"}`: the port is
open, the process is alive, the TCP connection succeeds, and there is nothing to
read. Calling that "unreachable" would send an operator to inspect a firewall for
a fault entirely inside the node — the most expensive kind of wrong answer a
monitoring tool can give. Two other answers land in `unhealthy` for the same
reason: an HTTP code that is not 200, and a 200 whose body is not a node status
(a wrong port, a proxy's own page). The error field says which.

So `reachability` and `health` are **separate scenarios**. A host that answers
and reports itself unavailable **passes reachability and fails health**, and
reachability's own sentence still names the count so it can never be read as
"everything is fine":

```
[FAIL] reachability   1 of 2 host(s) answered, slowest probe 2012 ms;
                      1 of those answers was unhealthy — see the health scenario
```

One request, not two. `/health` and `/status` are answered from the same reading
inside the node, so `/status` already carries the health signal — and deriving
both from one response means they describe one moment rather than two.

### It changes behaviour, not just wording

Two places where treating the states as one would have caused a real fault:

- **`--start-local` skips any host that *answered*,** healthy or not. An
  unhealthy node is a live process still holding its data-directory lock;
  starting a second one on top of it would fail on the lock and be reported as a
  startup failure, burying the actual finding.
- **`restart-recovery` waits for a host to become *readable*,** because answering
  is not recovering. A node that answers `503` while restarting is recorded in a
  warning and the wait continues; if the deadline passes, the report says
  "answered but was never fit to read" rather than "did not answer".

## 3. Two kinds of host

The difference decides what can be measured, so it is visible in every record.

| | started by the harness | attached to |
|---|---|---|
| how | the inventory gives it a `dir`, and you pass `--start-local` | anything else — remote, or a node somebody else launched |
| can be read | yes | yes |
| can be restarted | yes | **no** |
| memory and CPU | **yes** | **no — reported as `null`, never `0`** |

That last row is the rule the whole module is built on: **a measurement that
could not be taken is absent, not zero.** A report claiming 0 MB for a node it
could not see would be lying in the direction that flatters it. In CSV the cell
is empty so a spreadsheet cannot average it; in JSON it is `null`; in the text
table it is `n/a`.

The two scenarios that need process control are reported as **skipped, with the
reason**, when no host offers it — not passed, and not failed.

### 3.1 Remote control: SSH and systemd (Phase 127 M4 preparation)

A node on another machine runs under systemd, and the harness cannot hold it as
a child. So a host can instead carry a `control` block, and `restart-recovery`
and `peer-loss-and-catch-up` then stop and start it through SSH:

<!-- label: config -->
```toml
[[host]]
name    = "seed-1"
role    = "seed"
observe = "http://127.0.0.1:38446"      # an SSH tunnel to the seed's loopback surface
p2p     = "seed-1.example.org:28444"

[host.control]
ssh  = "admin@seed-1.example.org"      # [login@]host
unit = "veltris-node"                  # the default
port = 22                              # optional
```

That is the whole of what an inventory can say. The harness builds the command
itself, as an argument vector with no shell on this side:

<!-- label: illustrative -->
```
ssh -o BatchMode=yes -o ConnectTimeout=10 [-p PORT] admin@seed-1.example.org sudo -n systemctl stop veltris-node
```

and the same with `start`. What that design rules out, deliberately:

| | |
|---|---|
| **No program can be named in an inventory** | only `ssh`, `unit` and `port` exist; a `stop` or `start` command list is an unknown key and the file is refused |
| **No option or shell word can be smuggled in** | `ssh` is `[login@]host` of `[A-Za-z0-9_.-]` / `[A-Za-z0-9.:-]` and may not start with `-` (the way a destination becomes `-oProxyCommand=…`); `unit` is `[A-Za-z0-9@._-]`, not starting with `-`. `ssh` hands the remote words to the remote shell as one string, and those character sets are what keep that string `sudo -n systemctl <verb> <unit>` |
| **Nothing can stop to ask for a password** | `BatchMode=yes` and `sudo -n`: a missing key or sudo rule fails at once, in ssh's or sudo's own words, instead of hanging the run |
| **A host is one or the other** | `dir` and `control` together are refused |

**It is opt-in, every time.** Without `--allow-control` no remote command is run:
the two scenarios report `skipped`, naming the flag, and the harness is as
read-only as it always was. Before any scenario runs it prints which hosts it may
stop, so the operator reads it while Ctrl-C is still an option.

**What the harness does with that permission:**

- **Every command has a deadline**, `deadlines.control_secs` (default 60). A
  command that overruns is killed with everything it started — its whole process
  group — and reported as timed out.
- **A stop is confirmed, not assumed.** After the stop command exits 0, the
  harness waits for the host's operator surface to stop answering. A command that
  succeeds over a node that is still serving is a **failure**: every later
  measurement would be of a fleet that never lost the node.
- **What it stops, it starts again.** Each scenario ends by starting any host it
  left stopped, and records that it had to; the harness does the same when it
  exits. It never starts a remote host it did not stop.
- **A rejoin must include the node that left.** `peer-loss-and-catch-up` counts
  the fleet as re-agreed only once the returned host is readable and agrees.
  (Before this, agreement among the hosts that happened to answer could be
  declared the moment the start command returned — `systemctl start` returns
  before the node binds a port — so a rejoin was "proved" by the hosts that never
  left. The remote-control test found it.)
- **Every action is evidence.** Each stop and start is recorded in the scenario's
  `actions`, in the text report and the JSON: the exact command, how it ended,
  and how long it took.
- **A tunnelled surface no longer misreports the scope.** Reading every seed
  through `127.0.0.1:NNNN` is what this section recommends; where each node is,
  is judged from its `p2p` address (§0).
- **`--target <name>`** chooses the host the two scenarios act on, so each seed
  can be lost in turn (M4.4) and each host restarted (M4.7). A target that cannot
  be stopped and started is refused up front rather than quietly skipped.

**On each seed**, the SSH user needs exactly two commands, without a password,
and nothing else:

<!-- label: config -->
```
admin ALL=(root) NOPASSWD: /usr/bin/systemctl start veltris-node, /usr/bin/systemctl stop veltris-node
```

**Resources stay unmeasured.** A remote host's memory and CPU are still `null`:
controlling a process and observing it are different capabilities, and the
harness has only the first.

**Verified** by `tests/multihost_remote_control.rs`, which drives two real
`veltris-node` processes — a miner, and a follower the harness can reach only
through stop and start commands that behave as systemd does — through both
scenarios, and by unit tests for parsing, every refusal, the exact argv, the
opt-in, the deadline, failed commands, restore, and targets. Not yet run against
SSH to a real host: that is M4.

---

## 4. Running it

```bash
# A one-host inventory that is known to parse, as a starting point.
veltris-ops multihost --generate-inventory --inventory fleet.toml --dir ./node

# Read-only: attach to whatever is running and measure it.
veltris-ops multihost --inventory fleet.toml

# Also start any host with a `dir` that is not answering, and stop it afterwards.
veltris-ops multihost --inventory fleet.toml --start-local

# Let the lifecycle scenarios stop and start hosts with `control` (§3.1), one at a time.
veltris-ops multihost --inventory fleet.toml --allow-control --target seed-2 \
    --scenario restart-recovery --scenario peer-loss-and-catch-up --json seed-2.json

# One scenario, and machine-readable output.
veltris-ops multihost --inventory fleet.toml --scenario convergence \
    --json run.json --csv run.csv
```

Exit code 0 when nothing failed, 2 when something did — so a scheduled run can
be alerted on without parsing anything.

A worked example inventory, with a remote seed behind a tunnel and a local
miner, is at
[`deploy/testnet/config/fleet.example.toml`](../../deploy/testnet/config/fleet.example.toml).

**Nothing the harness starts outlives it.** The fleet handle stops its children
on the way out, including on a failed run, so the next run does not fail on a
data-directory lock held by the last one.

---

## 5. The scenarios

Cheap read-only checks first, so an unreachable fleet fails in a second instead
of after two minutes of waiting for a convergence that was never coming.

| scenario | passes when | notes |
|---|---|---|
| `reachability` | every host answers `/status` **at all** | records the slowest probe. An unhealthy answer is still an answer — see §2 |
| `health` | every host that answered is **fit to be read** | fails naming each unhealthy host and the node's own reason. Hosts that never answered are reachability's finding and are not counted twice |
| `identity` | every host reports the inventory's network, and one genesis | **two genesis hashes is a hard failure** — those hosts are not one network and never will be |
| `build-uniformity` | at least one host answers | a mixed fleet is a **warning**, not a failure: that is what a rolling upgrade looks like. Reportable only because milestone 4 made the running build visible |
| `peer-topology` | no host has zero peers | one peer is a warning — that node trusts one source for its whole view of the chain |
| `convergence` | every host agrees on one height **and tip** | judged on tip, not height: two hosts at the same height on different branches are a fork, and comparing heights alone would call it a success |
| `chain-progress` | the height advances while watched | **skipped** when no host has role `miner`: nothing was going to produce a block |
| `restart-recovery` | a started host comes back **with its chain** | a node that answers at height 0 after a restart has lost its chain, which is worse than not coming back |
| `peer-loss-and-catch-up` | the survivors keep serving, the node rejoins, the fleet re-agrees | prefers to remove a **non-miner**, so the survivors keep mining and the catch-up is real |

### 5.1 `tx-relay`: a real transaction, seen where relay carried it (opt-in)

Proves that one transaction, created once on one node, reached the others through
the relay protocol — and proves it from the nodes themselves. It is **not in the
default set**: a run includes it only when named, `--scenario tx-relay`, because
it spends one testnet faucet payout.

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario tx-relay --json relay.json
```

**What it needs.** A host with `role = "faucet"`, its front door in `faucet =
"http://host:port"`, and its `relay` address; and, on every other host to be
checked, a `relay` address. The relay port (28445) is public by the port matrix,
so it is asked directly; the faucet can be reached through a tunnel.

**What it does, in order:**

1. Reads the faucet's `/status`. Not `paying`, or in `dry_run`: **skipped**,
   quoting the faucet.
2. Sends **one** `POST /request` to that faucet — the only transaction this
   harness ever causes. The recipient is an unspendable P2PKH address derived
   from the run's id (no key exists for it, and no wallet anywhere is touched),
   and the request carries a `request_id`, so a retry is the same payout. A
   refusal (cooldown, limits, disabled, unavailable) is **skipped**, quoting the
   faucet; an answer that is not a faucet reply, or none, **fails**.
3. Asks the **origin's** relay listener for the granted txid until it serves it.
   A faucet grant its own node never held **fails** — that is a faucet or
   admission problem, not relay, and is said so.
4. Asks **each other host's** relay listener, on a fresh connection every half
   second, for a window of `deadlines.relay_secs` (default 60) that **starts once
   the origin is confirmed** — the origin gets one such window, and the receivers
   another, so a slow origin cannot use up the receivers' time. Each receiver's
   time is still reported from the grant.

**How "it held it" is established.** Each ask is the relay protocol's own
`RequestTx`, the request any peer sends before pulling a transaction; the node
answers read-only, from its own mempool. A receiver counts only when it serves
bytes that deserialize, whose txid **recomputed from those bytes** is the
faucet's, and that are **byte-for-byte the origin's**. Anything else is recorded:
`not-found`, `mismatch` (with "same txid, different bytes" when that is what it
was), or `unreachable` — which is not the same as `not-found`.

**Why it cannot be faked by the harness.** It submits to exactly one place, the
origin's faucet. The only frame it ever sends a relay listener is `RequestTx`.
Since Phase 127 C-1a a node *can* offer a transaction to a peer — an
`Announcement`, then the `Transaction` if the peer asks for it — but the harness
sends neither, and a `RequestTx` only asks, so asking cannot deliver one. It
copies no files, uses no data directory, and changes no node's state.

**Mempool, not chain.** The proof is mempool-level. A transaction reaching a
node inside a block proves block propagation, not transaction relay, so the chain
is never counted. If a block carries the transaction first, it leaves the
mempools before it can be seen there: that receiver fails, and the record notes
that its chain advanced. Run it with nothing mining.

**Pass** only when the origin held it and every receiver served it. The record
carries a `relay` block in JSON — txid, origin, the faucet's answer, the
recipient, and per receiver whether it was observed, when, after how many asks,
its last answer, the method, and its G2 address class — and the sentence says how
many receivers were on a non-loopback p2p address other than the origin's. A
pass among loopback nodes therefore says, in its own words, that it proved
nothing about a network.

**A pinned-port seed list fails this, correctly.** A peer entry with a port is
dialled for blocks and not for relay, so seeds configured that way never pull the
transaction and are reported `not-found`.

**Verified** by `tests/multihost_tx_relay.rs`: a real faucet and real nodes. The
follower that pulls from the faucet's relay listener serves the transaction from
its own mempool, and the scenario passes; a follower with no relay path answers
`not-found` for the whole window, and the scenario fails and names it.

### 5.2 `clean-join`: a node from nothing, through one peer (opt-in)

Proves that a node starting with **no chain state** reaches the established chain
through **one configured peer**, using the node's own, unchanged synchronization
(headers over VFP1, bodies over VBP1, pulled only from peers the node dials).
Not in the default set: it starts a node, so it runs only when named.

<!-- label: config -->
```toml
[join]
peer       = "seed-1"      # the inventory host whose `p2p` is the clean node's only peer
min_height = 1             # the default; the established chain must be at least this far past genesis
# root     = "/var/tmp"    # where its new directory goes; the system temp directory otherwise
```

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario clean-join --json join.json
```

**Harness-started — the authoritative proof.** The harness, on the machine it
runs on:

1. reads the join peer; below `min_height` (a network at genesis) is **skipped**,
   never passed, because agreeing with nothing proves nothing;
2. creates a **new, uniquely named** directory — and refuses one that already
   exists, since a directory that held anything cannot prove a clean start — and
   runs `veltris-node init` in it;
3. writes the node's configuration with **exactly one peer** (the join peer's
   `p2p`) and **`seeds = []`**, reads it back into the evidence, and fails if it
   is anything else. The node has no peer discovery and dials only what it is
   configured with, so that one address is the only way in;
4. starts it, and records the node's own first line about its chain — `chain
   height 0 tip <genesis>`, printed before any synchronization — and its own
   `peers_configured`, which must be 1;
5. reads it and every established node every second, keeping each established
   (height, tip) seen, until the clean node reports a (height, tip) that an
   established node reported at that same height, at or above the height the
   join peer had when it started (`deadlines.join_secs`, default 300).

The established nodes are **only read**: never stopped, restarted, reconfigured,
or copied from. Their uptime and height are recorded before and after, and an
uptime that went back (a restart) or a height that went down is a **failure**.

**Pass** only when all of that holds. **Fail** on: the clean node never leaving
genesis (its one peer gave it nothing), reaching a height with a tip no
established node reported there (another chain), a wrong network or genesis, a
starting line other than height 0 at genesis, a configuration that is not
isolated, it exiting, or an established node restarting or rewinding. The same
height with a different tip is never a pass.

**The directory is kept** after the run, with the node's log (`harness.log`) and
configuration, as evidence; its path is in the report.

**The node only accepts IP-address peers.** `veltris-node` refuses a hostname in
`peers` or `seeds` (`node.toml` validation), so a join peer whose `p2p` is a name
is **skipped** with that reason rather than quietly resolved. The published seed
list uses IP addresses for the same reason
([Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) §1.2).

**Observed joiners — secondary.** A host with `role = "joiner"`, started by
someone else, is read alongside and reported under `observed`, with what it can
and cannot show: this harness did not create its directory, so an empty start is
never established for it, and one first seen above genesis is marked as not a
clean start. Observed joiners alone never pass `clean-join`; without `[join]` the
scenario is skipped and reports them as secondary evidence only.

**What a pass establishes about the network.** Exactly what the addresses show,
and no more. On loopback: clean synchronization mechanics only — the report says
it does not prove synchronization across a network. With a private or public join
peer, the report gives the G2 class and says, in the same words for both, that
the classification alone does not establish a separate machine, an independent
operator, community participation, or the internet.

**Verified** by `tests/multihost_clean_join.rs`: an established node with a fixed
chain of five blocks; a clean node through it passes at height 5 on the same tip;
a clean node whose one peer is a dead port stays at genesis and fails; an
established node at genesis is skipped, and nothing is created for it.

### 5.3 `clean-join --seed-list`: a node from nothing, through the published list (G6)

One peer is not what a new operator is given. They are given the **published
seed list**, and [Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) SB-1 —
evaluated at M4.5 — asks whether a node configured with only that list reaches
the tip. `--seed-list` makes the harness-started clean node exactly that node:

<!-- label: command -->
```bash
veltris-ops multihost --inventory fleet.toml --scenario clean-join \
    --seed-list published-seeds.toml --json join.json
```

The file is the list as downloaded — verify it by the published method first;
the harness reads it and records its SHA-256, and fetches nothing:

<!-- label: config -->
```toml
network = "veltris-private-testnet-1"
seeds = ["203.0.113.4", "198.51.100.7", "192.0.2.20"]
```

Only `network`, `seeds` and `relay_peers` are read; anything else the published
file carries (§1.3's per-entry details) is covered by its hash, not interpreted.

Before anything runs, the list must be for the inventory's network, name at least
one seed, name only established hosts of the inventory (by their `p2p` IP — the
clean node is judged against them), and include `[join].peer`, which in this mode
is only the host whose height H0 the clean node must reach: it is never given to
the clean node as a peer.

**What changes from §5.2, and nothing else does:**

1. The clean node's `node.toml` gets the list's `seeds` and `relay_peers`
   **verbatim**, **no `peers`**, and the **default ports** (28444, 28445) — a
   bare entry is completed with the joiner's own ports, so any other port would
   dial the seeds where nothing listens. It listens on `--join-bind` (default
   `127.0.0.2`), so a node already on `127.0.0.1` does not collide; its dials are
   not bound to that address. The file is read back, and anything else **fails**.
2. **The node judges its own configuration.** `veltris-node check` runs on the
   clean node's directory before it starts: it must say valid, must **not** print
   the pinned-port warning, and must count at least one relay peer. Its output is
   kept as evidence.
3. **The node says what it dialled.** Its startup line `peers N for blocks, M for
   relay` must equal what `check` counted, and `peers_configured` must equal the
   list's distinct entries.
4. **Blocks are half a bootstrap.** Once it agrees with the chain, and while it is
   still running, the `tx-relay` proof (§5.1) runs with the clean node as one more
   receiver: one faucet payout, and the clean node must serve that exact
   transaction, which it can only have pulled through the relay peers the list
   gave it. The inventory therefore needs a `faucet` host, and nothing may be
   mining (§5.1). No faucet, or a faucet that will not pay: **skipped**, never
   passed. Relay not served: **fail**.
5. Each entry's G2 class is recorded, and the sentence says how many are public,
   private, and loopback — so M4.9 is read from the report.

The evidence is the `join.seed_list` block — path, SHA-256, network, entries
verbatim with their host and class, bind address, `check` output, and both peer
counts — alongside §5.2's evidence and a `relay` block. One run is one trial; the
directory is kept, and a new one is made for the next.

**Verified** by `tests/multihost_seed_list_join.rs`, loopback only: three seeds at
the default ports, one of them a faucet. A bare list passes — 3 for blocks, 3 for
relay, the clean node serves the transaction; the same seeds with `:28444` fail on
the node's own pinned-port warning before anything starts and before any payout;
and pinned seeds with `relay_peers` on dead ports pass `check` and synchronize
blocks, then fail because the clean node never serves the transaction.

### Two measurement details that were wrong first

Both were found by reading the numbers rather than the code, and both made the
system look better than it was.

**Recovery time now includes the restart.** The clock started after the child was
known to be alive, which excluded the wait that proves it survived and reported a
recovery faster than an operator experiences. It starts when the restart is
requested.

**Peer loss now waits for the survivors to get ahead.** Removing a node from an
idle fleet and putting it back measures a rejoin, not a catch-up — it passed in
0.0s having proved nothing. The scenario now waits (bounded) for the survivors to
pass the departed node's height, and **records in a warning which of the two it
measured**:

```
warning  the survivors reached height 2 while follower-1 was away (it left at 1),
         so the catch-up below is a real one
```

or, when the fleet's only miner is the host being removed:

```
warning  the survivors did not advance past height 1 in 61s, so this measures a
         rejoin rather than a catch-up — expected when the miner is the host
         being removed
```

---

## 6. What every scenario records

Per scenario: outcome, one sentence of evidence, duration, synchronization time,
the agreed height and tip, warnings, errors, and — JSON and text only — the stops
and starts it performed (`actions`, §3.1). Per host, per scenario:

```
host  role  state  probe_ms  version  network  genesis  height  tip
issuance  mempool_txs  peers_configured  connections  uptime_secs
rss_bytes  cpu_micros  error
```

`state` is `up`, `unhealthy`, or `unreachable` — a value, not something to be
inferred from which fields came back null. `error` carries the reason whenever the
state is not `up`, and is ASCII so a spreadsheet opening the CSV cannot mangle it.

In JSON each reading also carries `p2p_listen`: where the node says its p2p
listener is bound, from its own `/status`. A node that listens only on loopback
while the inventory places its peers elsewhere cannot be reached by them, and the
run's scope says so in a warning — a "distributed" result that one node never
took part in.

Per run, in JSON, `scope`: one record per host — `basis` (`p2p` or `observe`),
the `address` as written, what it `resolved` to, its `class` (`loopback`,
`private`, `public`, `unusable`, `unresolved`), and whether its surface was
`observe_tunnelled` — and the counts the scope line is built from.

**`connections` is not a topology signal.** Propagation is pull-based over
short-lived connections, so zero is the normal reading between rounds and does
not mean a node is isolated. `peers_configured` is what answers "does this node
know anybody" — which is why `peer-topology` uses it.

### Machine-readable, and stable

`--json` writes the whole run; `--csv` writes one row per host per scenario, flat
and wide, with a fixed column order. The JSON carries `schema`, currently `2`,
bumped when a field changes meaning or disappears and never when one is added — so
a comparison across releases can tell whether two reports are commensurable
without anyone reading a changelog. **2** changed the basis of `all_loopback`
from the surface URL to the `p2p` address; the CSV's columns did not change.

---

## 7. Measured on this machine

Three nodes on `127.0.0.1` — one miner, two followers, fully meshed, started by
the harness. Debug build.

```
[PASS] reachability             3 of 3 host(s) answered, slowest probe 5 ms
[PASS] health                   3 of 3 host(s) that answered are healthy
[PASS] identity                 3 host(s) on `veltris-private-testnet-1`,
                                genesis 00613eb91ddcd943
[PASS] build-uniformity         every host runs 0.1.37
[PASS] peer-topology            3 host(s) with peers, 0 isolated, 0 with only one
[PASS] convergence              3 host(s) agree at height 0, tip 00613eb91ddcd943
                                after 0.0s
[PASS] chain-progress           height 0 -> 1 in 18.2s with 1 miner(s)
[PASS] restart-recovery         miner-1 answered again in 0.4s at height 1 (was 1),
                                tip 003f18832ab2b113
[PASS] peer-loss-and-catch-up   2 survivor(s) kept serving without follower-1;
                                it rejoined and the fleet agreed at height 2 in 1.5s
       warning  the survivors reached height 2 while follower-1 was away (it left
                at 1), so the catch-up below is a real one

host              role      state        height  tip               conns  mem      cpu
miner-1           miner     up                2  0094129b7de6499c      0  10.1 MB  18.22s
follower-1        follower  up                2  0094129b7de6499c      0  10.0 MB  0.22s
follower-2        follower  up                2  0094129b7de6499c      0  9.7 MB   2.08s

9 scenario(s): 9 passed, 0 failed, 0 skipped
```

Memory is present because the harness started these three. Point the same
inventory at a remote host and those columns read `n/a`.

Block intervals here mean nothing: difficulty on this network is deliberately
trivial, so `chain-progress` measuring 18.2s once and 4.2s another time is noise,
not a trend. The miner's CPU figure tracks that interval for the same reason.

---

## 8. Failures, for comparison

Two hosts, two different faults, in one run: one answering `503
{"status":"unavailable"}`, and one on a port with nothing behind it.

```
[FAIL] reachability   1 of 2 host(s) answered, slowest probe 2012 ms;
                      1 of those answers was unhealthy — see the health scenario
       error    silent did not answer: connect to 127.0.0.1:9: connection timed out
[FAIL] health         0 of 1 host(s) that answered are healthy
       warning  1 host(s) did not answer and so have no health to report — that is
                the reachability scenario's finding
       error    answers-503 answered but is not fit to read: the node reports
                itself unavailable: it is running and answering, and its state
                could not be read
[FAIL] identity       no host returned a readable status, so identity could not
                      be compared
[FAIL] convergence    no host returned a readable tip in 5s, so convergence could
                      not be judged
[SKIP] restart-recovery   no host in this inventory was started by this harness...

host              role      state        height  tip  conns  mem   cpu
answers-503       seed      unhealthy         -  -        -  n/a   n/a
silent            follower  unreachable       -  -        -  n/a   n/a

9 scenario(s): 0 passed, 7 failed, 2 skipped
```

Four things worth noticing. The two faults are **named differently** and land in
different scenarios. Neither is counted twice — the silent host is a warning under
`health`, not a second error. The downstream scenarios say "no host returned a
**readable** status", because one host did answer and saying "no host answered"
there would be false. And there are no heights, no zeros standing in for readings
nobody took, and the operating system's own reason rather than a paraphrase.

---

## 9. What this does not do

- **No network is crossed.** §0.
- **No remote *starting* of a fleet, and no remote agent.** The harness starts
  nodes only on the machine it runs on. A remote host can be stopped and started
  through SSH and systemd (§3.1), with `--allow-control` — nothing more is run
  there, and without that flag nothing at all.
- **No fault injection between hosts.** Latency, loss, and partition are not
  simulated. `net-sim` does that for the legacy stack; nothing equivalent exists
  for this one.
- **No thresholds.** Following the rule the ops module has kept since Phase 122:
  it records, it does not judge. A convergence of 30 s is reported, not failed.
- **The unhealthy state was not produced by a genuinely broken node.** A node
  cannot be asked to poison its own state lock on demand, so both the unit test
  and the run in §8 were fed the node's own `503 {"status":"unavailable"}` by a
  stand-in listener, over a real socket, through the harness's real HTTP path.
  That establishes the harness's classification and reporting; that a poisoned
  node actually produces that response is `econ_node`'s own test, not this one's.
- **No long run.** The scenarios take minutes. Soak is `veltris-ops soak`.

---

## 10. Related

- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — what the fleet is made of
- [Deployment-Guide.md](Deployment-Guide.md) — getting nodes onto hosts in the first place
- [Infrastructure-Requirements.md](Infrastructure-Requirements.md) — sizing and the metrics worth alerting on
- [Operational-Validation.md](Operational-Validation.md) — the single-host validation that came before this
- [Peer-Discovery-Design.md](Peer-Discovery-Design.md) — why bootstrap is still an operator typing addresses
