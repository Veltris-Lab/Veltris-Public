# Static bootstrap policy

**Phase 127, milestone 1. Frozen.**

How a stranger joins the Veltris public testnet when the network has no peer
discovery, what has to be true for that to be good enough to launch on, and what
happens when a seed — or the person running it — goes away.

Peer discovery is designed but deliberately not built before launch
([Peer-Discovery-Design.md](Peer-Discovery-Design.md), deferred to Phase 127
M9). A testnet exists to produce evidence, and static seeds produce it just as
well as discovery would. This document is what stands in for discovery until
then, and it is written to be executed rather than admired: every procedure is a
numbered sequence that works without reading anything else.

---

## 0. What "bootstrap" actually is here

`seeds` is a configuration field, and `NodeConfig::all_peers()` does exactly one
thing with it: merges its entries ahead of `peers` into a single de-duplicated
list. There is no address gossip, no message carrying an address, and no
persistence of learned peers. A node knows on restart exactly what its
configuration file says and nothing more.

**So bootstrap means: the operator was given addresses, and typed them in.**
That is the whole mechanism, and this policy does not pretend otherwise.

Two consequences an operator must understand before joining:

- a node whose seeds are all down has **no way to find the network**, and will
  sit there indefinitely without an error that says so;
- the seed list is distributed the same way the binaries are, and inherits the
  same trust assumptions. Whoever can change the published list can decide which
  network a newcomer joins.

---

## 1. The seed list

### 1.1 Shape

Three seeds (N = 3), tolerating one simultaneous loss (K = 1). The reasoning is
in [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) §10.

### 1.2 Format — bare IPv4 addresses, and why that is not cosmetic

The published list gives **bare IPv4 addresses with no port**:

<!-- label: config -->
```toml
network = "veltris-private-testnet-1"
seeds = [
  "203.0.113.4",
  "203.0.113.5",
  "198.51.100.7",
]
```

**Addresses, not hostnames.** The node that ships accepts only IP addresses in
`seeds`, `peers`, and `relay_peers`: every entry must parse as an IP address, with
the node's own default port appended when it has none. A hostname is refused when
the configuration is loaded, so a list of names cannot be used by anyone:

<!-- label: output -->
```
error: `seeds` contains `seed-a.example.org`, which is not an address. Use `host:port` (for example `203.0.113.4:28444`), or a bare host to accept this node's own default ports.
```

That is also the decision, not only the constraint (Phase 127 M4 preparation,
G5). A name is resolved by whoever controls the domain and whoever answers the
resolver, so a list of names makes every newcomer's bootstrap depend on them — a
single point of trust and of failure that a network meant to outlive any one
person should not carry. Publishing addresses keeps bootstrap dependent on the
list alone. Name support in the node is recorded as a possible future change,
not a launch dependency.

**The trade-off.** A hostname can be repointed at a replacement seed, and every
node configured with the name follows it. An address cannot be repointed that
way. A node already configured with a retired seed's address does not follow the
replacement: its operator must fetch the updated published list and apply it.
P-1 publishes the update, P-3 replaces a seed, P-5 covers takeover (including
reusing an address that is still held), and §4 sets the delisting deadline.

**No port.** Pinning a port changes which transports a seed serves.
`peers_for()` resolves the two transports differently:

| written as | dialled for blocks | dialled for relay |
|---|---|---|
| `203.0.113.4` | yes, at `p2p_port` | yes, at `relay_port` |
| `203.0.113.4:28444` | yes, at 28444 | **no** |

When `relay_peers` is empty, `peers_for(Transport::Relay)` takes `all_peers()`
and **filters out every entry that pins a port**, because an entry pinning a
port pins the *block* port and dialling relay there would send relay frames to a
block-body listener — a bad frame magic, a malformed-packet offence against a
well-behaved peer, and eventually a ban. That is Phase 123's finding F-2, and
the port filter is the fix.

The node says so at startup rather than leaving it to be discovered:

<!-- emits: pin a block port and are not dialled for relay -->
<!-- label: output -->
```
warning   3 peer(s) pin a block port and are not dialled for relay; name their
          relay address with --relay-peer if they run one
```

An operator who copies a port-pinned list will synchronise blocks perfectly and
quietly never relay a transaction. **A published list that pins ports is a
defect in the list**, not in the operator who pasted it.

**"Default ports" means the joining node's own.** A bare entry is completed with
the *joining* node's `p2p_port` and `relay_port`. The list therefore assumes the
default ports (28444 and 28445) on both sides — every listed seed runs them, and
a joiner that has changed its own ports must not use bare entries.

If a seed ever runs on non-default ports, the list must name both transports
explicitly:

<!-- label: config -->
```toml
seeds = ["203.0.113.4:29444"]
relay_peers = ["203.0.113.4:29445"]
```

**IPv6.** This build does not accept a bare IPv6 address: it reads any entry
containing `:` as already carrying a port. A seed reachable only over IPv6 is
therefore listed in the explicit form — `"[2001:db8::4]:28444"` in `seeds` and
`"[2001:db8::4]:28445"` in `relay_peers` — so that relay is not lost. How the node
parses bare IPv6 is recorded as a follow-up, not changed here.

`veltris-node check` is the authority on every one of these rules: a list that
it reports as anything but valid, without the pinned-port warning, is not ready
to publish (P-1).

### 1.3 What each published entry carries

| field | why |
|---|---|
| IPv4 address | the address itself — bare, so both transports find it (§1.2) |
| operator | who to contact, and who is accountable under §4 |
| block and relay ports, if not default | so §1.2 can be satisfied correctly |
| last verified (UTC date) | a reader can see how stale the list is without asking |

### 1.4 Where it is published

**OPEN — the location is decided, but it does not exist yet.** The project
owner decided on 2026-09-29 (plan §10, resource 6) that the list will be
published in the project's sanitized public GitHub repository, created from the
clean snapshot of `docs/release/Public-Snapshot.md`. The
private development repository stays private and never serves the list. The
public repository does not exist yet, so no URL is named here and nothing is
published. Naming a URL that nobody serves would be worse than leaving it open.
M1.5 in the plan stays open until the list is published there and conditions 1–5
below hold.

What the location must satisfy is fixed now, so that naming it later is a
fill-in rather than a design question:

1. retrievable by a party with **no prior contact** with the project, without an
   account, an invitation, or a request;
2. served over a transport that authenticates the origin;
3. carries a visible last-updated timestamp;
4. changeable by the seed-list maintainer within the timescales §4 requires;
5. covered by the artifact-authentication method M2 selects, so a reader can
   tell a genuine list from a substituted one.

Until 1–5 hold, gate L-4 cannot pass, because "the published seed list" is not
yet a thing that exists.

---

## 2. Sufficiency conditions

These four conditions are what make launching without discovery defensible.
Each is a test with a pass rule, and each is evaluated on real hosts at M4 — not
here, and not on loopback.

| id | condition | pass rule | evaluated by |
|---|---|---|---|
| **SB-1** | A node configured with only the published seed list reaches the tip from a cold start | 10 trials from a host never previously in the fleet, 10 successes | M4.5, by `clean-join --seed-list` ([Multi-Host-Validation.md](Multi-Host-Validation.md) §5.3) |
| **SB-2** | SB-1 remains true with any one seed stopped | run once per seed: 3 runs, 3 passes | M4.4 |
| **SB-3** | A replaced seed is reachable by new joiners soon after the list is updated | a joiner fetching the list after publication reaches the tip using the replacement **within 60 minutes** of publication | M4.8 |
| **SB-4** | The list is retrievable by a party with no prior contact | the third party of gate L-12 fetches it unaided | M1.5 (location), M7.1 (run) |

**If any of SB-1 to SB-4 fails at M4, the correct response is to fix the
topology or the policy — not to reopen peer discovery.** Discovery is a
different capability with a different justification (D-1), and reaching for it
because static bootstrap was configured badly would be treating a documentation
failure as an engineering one.

---

## 3. Procedures

Five procedures. Each is self-contained: an operator executing one should not
need to read another document, or another section of this one.

### P-1 — Publish or update the seed list

1. Confirm each seed to be listed answers its operator surface and reports the
   expected genesis and a current height.
2. Confirm every entry is a **bare IPv4 address**, or that both `seeds` and
   `relay_peers` are named explicitly (§1.2). Then prove it with the node itself:
   put exactly the list into a scratch `node.toml` and run `veltris-node check`.
   It must report the file valid and must **not** print the pinned-port warning.
3. Set the last-verified date to today, UTC.
4. Publish to the location fixed by §1.4, preserving the previous version.
5. Authenticate the published list by the method M2 selects.
6. Record the change: what changed, why, who approved it, and the UTC time.
7. Within 60 minutes, run the join canary (§5) against the **new** list from a
   clean environment. Publishing a list nobody has joined with is publishing an
   assumption.

### P-2 — Join the network

For a new operator. This is the path gate L-12 measures, so it is written for
somebody who has never spoken to us.

1. Obtain the release artifacts and **verify them** by the published method.
2. Initialise a data directory.
3. Fetch the published seed list (§1.4) and paste its `seeds` entries into
   `node.toml`, unchanged. Do not add ports.
4. Confirm `network` matches the value in the published list. A mismatched
   network is refused at startup, which is the intended behaviour and not a bug.
5. Start the node.
6. Confirm the startup log reports a non-zero peer count **for both blocks and
   relay**. If relay is zero and blocks is not, re-read §1.2 — the list has
   ports in it.
7. Confirm height advances and the genesis hash matches the published value.
8. If height does not advance within the interval named in the operator guide,
   go to [Troubleshooting.md](Troubleshooting.md); do not add more seeds
   speculatively.

### P-3 — Replace a seed

Planned replacement: a seed is being retired, rehomed, or handed over.

1. Confirm the **other two** seeds are healthy first. Replacing a seed while
   another is down spends the K = 1 tolerance the network has, and there is no
   second unit of it.
2. Deploy the replacement and let it synchronise to the tip fully before it is
   listed. A seed that is still syncing is worse than no seed: it answers, and
   answers with a short chain.
3. Verify the replacement over the operator surface: genesis matches, height is
   current, ports reachable from outside its own host.
4. Update the published list by P-1, adding the replacement and removing the
   retiring seed **in one publication**, never as two.
5. Run the join canary (§5) against the new list.
6. Leave the retiring seed running for **7 days** after delisting, if it is
   still under the operator's control. Nodes that already have its address
   configured keep working, and nothing forces them to re-read a list they joined
   with weeks ago. The list names addresses, so the replacement's **new** address
   reaches existing nodes only when their operators update `seeds` from the
   republished list — announce it (§6) and say so.
7. Record the replacement, including which independence properties (§10 of the
   architecture) the new host does and does not satisfy — a replacement that
   quietly lands at the same provider as another seed has changed the topology's
   failure model without changing its diagram.

### P-4 — Seed outage response

Unplanned: a listed seed stops answering.

1. Confirm the outage from a second vantage point before acting. One failed
   probe is a network path, not an outage.
2. Confirm the remaining two seeds are healthy. If a second seed is also down,
   the network is at K = 0 and **new joiners cannot join at all**: treat it as
   an incident, notify per §6, and prioritise restoring any one seed over
   diagnosing the first.
3. Contact the seed operator. Start the §4 clock.
4. If the seed returns within the §4 window, verify it (P-3 step 3) and record
   the outage. No list change.
5. If it does not, delist it by P-1 and open a replacement under P-3. **Do not
   leave a dead address on the published list past the §4 deadline**, whatever
   the reason for the outage.
6. Record the outage: duration, cause if known, and whether the join canary
   detected it before a human did. A canary that never catches anything first is
   a canary nobody should trust.

### P-5 — Seed-operator takeover

For when a seed's **operator** — not the seed — becomes unavailable. This is
risk R-19, and it is the failure this policy is most likely to actually meet.

1. Declare takeover. The authority is the abort decision-maker named in the
   architecture §10.4, or their delegate. Takeover is declared when an operator
   has missed the §4 check-in cadence and has not responded to direct contact.
2. Establish what is actually held. A seed needs: host access, control of its
   listed IP address (the hosting account the address belongs to), and the
   node's data directory. **Any of the three may be missing**, and which are
   missing determines the route:
   - all three available: adopt the host in place, then verify by P-3 step 3;
   - host lost, address held (it can be reassigned to a new host in the same
     account): deploy a replacement host on that address, verify. Existing nodes
     keep working without a list change;
   - address lost: it cannot be recovered. Treat as P-3 with a **new** address,
     republish the list by P-1, and accept that nodes configured with the old
     address lose that seed until their operators update from the republished
     list.
3. Rotate any credential the departed operator held, whether or not there is any
   reason to think it was misused. An operator who has disappeared cannot
   confirm they still control their laptop.
4. Complete the change through P-1, recording that it was a takeover rather than
   a routine replacement.
5. Review whether the topology still satisfies the independence targets. A
   takeover usually moves a seed to whoever is left, which is precisely how a
   three-operator network quietly becomes a one-operator network.

**The route matters more than the procedure.** The recoverable cases are the
ones where the address is held; the unrecoverable case is losing it. That is
worth knowing before an operator is chosen, not after they vanish, and it is why
§4 requires control of each seed's address to be recorded per seed.

---

## 4. Liveness, staleness, and the deadline

**Check-in cadence: every 7 days.** Each seed operator confirms their seed is
running and that they still hold host access and control of its listed
address. A missed check-in is not an outage, but two consecutive missed
check-ins start P-5.

**Named monitor.** One person is accountable for noticing. By default this is
the abort decision-maker (architecture §10.4); it may be delegated in writing,
and delegation without a name is not delegation. The monitor owns the join
canary (§5) and the check-in ledger.

**Non-responsive, defined by instrument.** A seed is non-responsive when it
fails the multi-host probe on **three consecutive checks at least one hour
apart**. One failure is a network path; three across three hours is the seed.

**Maximum time a non-responsive seed may remain on the published list: 72
hours** from the first confirmed failure.

The number follows from K = 1. With three seeds the network tolerates exactly
one loss, so a dead seed does not break anything — it spends the entire
tolerance, and the next failure is unsurvivable for new joiners. Seventy-two
hours gives an operator a weekend to respond while bounding how long the network
runs with no margin. Shorter would churn the list over transient outages;
longer would mean a stranger's first experience of Veltris is a dead address,
for days, with nobody having decided that.

**The deadline is on delisting, not on repair.** Removing a dead seed is always
allowed and always safe. Waiting for a repair that might arrive is what the 72
hours are for; letting the repair keep the entry alive past them is not.

---

## 5. The join canary

The monitoring that proves an operator can still join, rather than assuming it.

**What it does.** From an environment with no prior state, using **only** the
published list, with one seed deliberately stopped — rotating which one — start
a node and measure whether it reaches the tip, and how long it took.

**Cadence: daily.** Rotating seeds means each seed's absence is exercised at
least every three days.

**What it records.** Success or failure; time to tip; which seed was stopped;
the peer counts for blocks and relay separately. Relay is recorded separately
because §1.2's failure mode is *invisible* to a block-only check: a
port-pinned list synchronises perfectly and never relays.

**Why it exists.** SB-1 and SB-2 are tested once, at M4, on the topology as it
was that day. The canary is what keeps them true afterwards — through a seed
replacement, a firewall change, an address change, or a list update that was
published without step 7. Every one of those has broken joining on somebody's
network without breaking anything a running node would notice.

**A canary failure is an incident**, not a metric that dipped. It means new
operators cannot join right now.

---

## 6. Communicating an outage

Distinct from the technical procedures above, and deliberately so: the technical
response and the announcement have different audiences, different timescales,
and different failure modes.

| condition | who is told | when |
|---|---|---|
| one seed down, K = 1 spent, joining still works | seed operators and the monitor | at confirmation |
| two seeds down, new joiners cannot join | all operators, publicly | within 1 hour of confirmation |
| seed list changed | all operators, publicly | with the publication (P-1 step 6) |
| seed-operator takeover | all operators, publicly | when the takeover completes |

Announcements state what is affected, what is not, and what an operator should
do — including "nothing". The channel is named alongside the publication
location (§1.4), and is the same channel, because an operator who can reach the
seed list should not need a second account to find out it changed.

---

## 7. What this policy does not provide, and when to revisit

- **No path back in when all seeds are down.** With every seed unreachable, a
  new node cannot join and a returning node cannot rejoin. This is the single
  structural weakness of static bootstrap, and no procedure here removes it —
  only discovery does. It is the exact condition D-1 measures.
- **No automatic growth.** Every new seed is a human decision and a publication.
  Acceptable at testnet scale; not acceptable indefinitely.
- **No protection against a substituted list.** Mitigated by §1.4 conditions 2
  and 5, not eliminated. Whoever controls the publication channel controls which
  network newcomers join.

**Revisit when** any of these holds: the join canary fails for reasons the
procedures here cannot fix; seed count needs to grow faster than P-1 can be
executed; or the network reaches a size where manual seed curation is the
binding constraint on participation. Revisiting means evaluating M9 against
D-1 to D-7 — not adopting discovery because the list became tedious.

---

## 8. Related

- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — the launch topology, independence targets, operator roles, and abort authority this policy refers to
- [Peer-Discovery-Design.md](Peer-Discovery-Design.md) — what replaces this, and why it waits
- [Multi-Host-Validation.md](Multi-Host-Validation.md) — the harness that evaluates SB-1 to SB-4
- [Node-Operator-Guide.md](Node-Operator-Guide.md) — running the node P-2 starts
- [Troubleshooting.md](Troubleshooting.md) — where P-2 step 8 sends an operator
- [Runbooks.md](Runbooks.md) — incident procedures this policy plugs into
- [../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) — the contract these conditions serve
