# Peer discovery — design

**Phase 126, milestone 1. Specification only; nothing here is implemented.**

Phase 126 deliberately does not change the p2p protocol, and discovery cannot be
added without changing it. This document exists so that Phase 127 starts from a
design and a threat model rather than a blank file.

Every claim about current behaviour below was read out of the code, and the
constraint in §3 is the one that decides the whole design.

---

> ## Phase 127, milestone 1 annotation — deferred, and not a launch dependency
>
> **Discovery is deferred to Phase 127 M9: optional, post-launch, and off the
> critical path.** The initial public testnet launches on
> [Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) instead.
>
> The reasoning is not that this design is wrong — §3's conclusion was confirmed
> against the code again at Phase 127 M0 and stands. It is that a testnet exists
> to produce evidence, and static seeds produce that evidence just as well.
> Building a new transport, an address manager, and an eclipse-resistance
> argument *before* the network that would test them puts the hardest new code
> on the path to launch for no evidentiary gain.
>
> Three things changed for this document as a result:
>
> **1. §7's milestone numbering is superseded.** It proposes "Phase 127
> milestones 1–6", which now collide with the approved Phase 127 contract, where
> M1 is this architecture freeze and M9 is discovery. Read §7 as the *internal
> sequence within M9*, not as Phase 127 milestones. Its ordering argument — the
> adversarial work before the convenience work — is unaffected and still right.
>
> **2. Acceptance is now predetermined.** §8 and §9 leave the standard to be
> settled later. It is settled: criteria **D-1 to D-7** in
> [../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) §4 fix what
> discovery must demonstrate *before* any of it is implemented, so it is judged
> against a standard set in advance rather than an impression formed afterwards.
> D-1 is the load-bearing one: with every published seed stopped and a persisted
> address table, a discovery node reaches tip in ≥90% of ≥20 trials while a
> static node reaches it in 0%. That is the only condition where static
> bootstrap fails by construction, so it is the only place discovery can show a
> real benefit.
>
> **3. The eclipse claim is weakened to what can be measured.** §5 and §8 read
> as though bucketing *establishes* eclipse resistance. D-4 replaces that: the
> adversary model is written first — how many distinct source identities, in
> what network positions, observing what — and the result is reported as **the
> measured fraction of the table the adversary holds**, not as a resistance
> property. An unqualified "provably resistant" claim is not available, and this
> document should not be read as making one.
>
> **Port 28448 (§4.1) is not in the launch firewall matrix.** The launch matrix
> is [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) §10.5, and
> discovery has no port open at launch. When M9 runs, D-6 requires that a node
> with discovery disabled passes the full harness scenario set unchanged — so
> the port stays shut until an operator opens it deliberately.
>
> Everything below is the Phase 126 design, unchanged.

---

## 1. What exists today

`seeds` is a configuration field. It does exactly one thing: its entries are
merged ahead of `peers` into a single de-duplicated list by
`NodeConfig::all_peers()`. That is the entire mechanism.

- no address gossip, and no message that carries an address;
- no persistence of learned peers — a node knows on restart exactly what its
  configuration file says, and nothing more;
- `DEFAULT_SEEDS` is empty, so out of the box a node talks to nobody;
- growth is a human typing addresses into TOML.

This is adequate for a private testnet among people who know each other. It does
not survive contact with strangers: a node whose configured peers are all down
has no path back into the network, and every new operator needs a human to hand
them an address.

---

## 2. Requirements and non-goals

**Requirements.**

| | |
|---|---|
| R1 | A node with only seed addresses reaches a healthy, diverse peer set without further configuration. |
| R2 | A node that has run before rejoins **without** contacting a seed, so seeds are not a permanent dependency. |
| R3 | An adversary who can supply addresses cannot cheaply determine a victim's entire peer set (eclipse resistance). |
| R4 | Address data is bounded on disk and in memory, and hostile peers cannot make it grow without limit. |
| R5 | Deployment is incremental — the network must not need a synchronized restart. |

**Non-goals.** NAT traversal and hole punching; onion/I2P transports; DHT-style
routing; encrypted or authenticated transport; reputation shared *between* nodes
(scoring stays local, as it is today).

---

## 3. The constraint that decides the design

> **Note (Phase 127 C-1a, 2026-09-27).** This section rules out a *new* message
> tag inside an existing family. Outbound transaction and block publishing did
> not need one: they reuse messages every node already decodes (`VTP1`
> `Announcement`/`Transaction`; `VBP1` `BodyAnnouncement`/`BlockBody`), and an
> older server answers them with an unscored `Reject { Unexpected }`. Discovery still needs something no family carries —
> addresses — so the conclusion below stands.

Three facts from the current code, in order of consequence:

**3.1 An unknown frame magic is a malformed frame.** `read_dispatch_frame`
accepts `VFP1` and `VBP1` and returns `MalformedFrame(BadFrameMagic)` for
anything else. Malformed frames feed misbehaviour scoring, which bans. So a new
node that greets an old node with a discovery frame **gets itself banned** —
precisely the failure class Phase 123 fixed as F-2, where relay frames sent to a
block listener produced bans.

**3.2 There is no capability negotiation.** The `Hello` handshake carries a
`FrozenIdentity`, and `compatible_with` requires **exact equality** of
`protocol_version`, `protocol_id`, `network_magic`, `genesis_hash`, and
`header_len`. There is no flags field and no room for "I also speak discovery".

**3.3 Therefore bumping `protocol_version` partitions the network.** Old and new
nodes would refuse each other outright — not degrade, refuse. On a testnet that
is a coordinated flag day; on a live network it is a split.

Together these rule out the two obvious approaches. A new message tag inside an
existing family cannot be used, because a node cannot discover that its peer
supports it without a capability field, and adding one changes the identity
encoding, which changes the version, which partitions. That is circular.

**What remains, and what this design adopts: discovery is its own transport on
its own port, with its own frame magic.**

This is backward compatible by construction and needs no version bump:

- an old node never listens on the discovery port, so nobody ever sends it an
  unknown magic, so nobody is banned;
- a new node that fails to connect there learns the peer is old, and falls back
  to its static seed list;
- it follows the pattern the codebase already has. Blocks and relay are already
  separate transports on separate ports with separate magics, and `Transport`
  already enumerates them. Discovery becomes the third arm of an existing shape
  rather than a new concept.

The cost is a third port to open and document, and a third listener to harden.
That is a good trade against a network split.

---

## 4. Proposed architecture

### 4.1 Transport

| | |
|---|---|
| port | 28448 (28446 and 28447 are already reserved for RPC and pool) |
| magic | `VDP1` |
| messages | `GetAddr`, `Addr(Vec<AddrRecord>)`, `Reject` |
| framing | reuse the existing length-prefixed, CRC-checked frame; reuse `net_hardening` bounds |

An `AddrRecord` is deliberately small and self-describing:

```text
  ip          16 bytes   IPv6, with IPv4 mapped
  p2p_port     2 bytes
  relay_port   2 bytes
  last_seen    8 bytes   unix seconds, as claimed by the sender
  flags        4 bytes   reserved; must be zero on send, ignored on receive
```

`last_seen` is a **claim**, never evidence. §5 says what it is allowed to
influence.

### 4.2 The address manager

Two tables, following the design Bitcoin arrived at after being eclipsed in
practice:

- **new** — addresses heard about but never successfully connected to;
- **tried** — addresses this node has itself completed a handshake with.

An address is promoted from **new** to **tried** only by a successful connection
made by *this* node. Nothing a peer says can put an address in **tried**. That
single rule is most of the eclipse resistance.

Both tables are bucketed, and the bucket index is derived from the address's
**network group** (IPv4 /16, IPv6 /32) rather than the address itself, salted
with a per-node secret generated at first start:

```text
  bucket = H(secret, group(addr), [source_group for `new`]) mod N
```

Two properties follow. An attacker with a single /16 can only ever occupy a small
number of buckets no matter how many addresses they supply, and because the salt
is per-node they cannot compute in advance which buckets they will land in on any
particular victim.

Sizes (starting points, to be tuned with measurement in Phase 127): 1024 `new`
buckets and 256 `tried` buckets, 64 entries each, evicting the stalest on
collision. That bounds the table at tens of thousands of records and a few MB on
disk — R4 satisfied by construction rather than by a cap that has to be enforced.

### 4.3 Outbound selection

- a target of 8 outbound connections;
- **no more than 2 from any one network group**, which is the property that makes
  eclipse expensive rather than merely unlikely;
- draw mostly from **tried**, with a minority from **new** so the network can
  actually grow;
- keep 2 **anchor** connections — peers that were healthy at last shutdown,
  reconnected first on start. This is R2: a returning node does not depend on
  seeds.

### 4.4 Persistence

`peers.vpd` in the data directory, written like every other file this node
writes: temp file, fsync, atomic rename. It is a **cache** — deleting it costs a
bootstrap, nothing more. It must never be confused with the chain, and like the
index it is rebuildable from the network.

---

## 5. Security model

| threat | mitigation | residual |
|---|---|---|
| **Eclipse** — victim's peers all belong to the attacker | group-diversity cap on outbound; per-node bucket salt; anchors; `tried` only via own connections | an attacker with many *distinct* /16s still improves their odds; this raises cost, it does not eliminate the attack |
| **Address poisoning** — flooding junk to evict good addresses | bucketing by source group; unsolicited `Addr` rate-limited; junk lands in `new` and never displaces `tried` | `new` can be polluted; the cost is slower bootstrap, not isolation |
| **Amplification** — using `GetAddr` to reflect traffic | responses capped (≤1000 records) and rate-limited per connection; response is smaller than a connection setup | minor |
| **Harvesting** — building a map of the network | unavoidable for any gossip design; `last_seen` fuzzed, and a node never advertises a peer that has not been seen recently | accepted: a public network's addresses are public |
| **Timestamp gaming** — claiming freshness to win selection | `last_seen` from a peer only *orders* candidates; it never promotes to `tried` and never overrides this node's own observation | minor |
| **Partition via selective service** | orthogonal to discovery; diversity limits how effective it is | see the architecture document |

**What this does not defend against.** An adversary who controls the network path
(BGP, a hostile ISP, a captive router) does not need discovery to eclipse a node.
Discovery hardening is worth doing and is not a substitute for peer plurality
across administrative domains.

---

## 6. Migration strategy

Because discovery is a separate listener, migration is a rollout rather than a
flag day.

**Stage 1 — ship it disabled.** The listener exists; `discovery_enabled = false`.
Behaviour is byte-for-byte what it is today. This lets the code reach operators
before it is relied on.

**Stage 2 — seeds enable it.** Seed operators turn it on. Seeds now answer
`GetAddr`. Nodes still use static lists; nothing depends on discovery yet.

**Stage 3 — clients enable it.** Ordinary nodes turn it on, keeping their static
seeds as the fallback they already are. A node now bootstraps from seeds and then
diversifies away from them. **The static path is never removed** — it is the
recovery mechanism when discovery misbehaves, and it costs nothing to keep.

**Stage 4 — default on**, once measurement shows peer sets are diverse and stable.

At no stage do old and new nodes refuse each other, because at no stage does
`protocol_version` change. Rollback at any stage is a configuration flag.

---

## 7. Phase 127 implementation plan

| | milestone | exit |
|---|---|---|
| 1 | `AddrRecord`, encode/decode, frame magic, wire vectors | round-trip and malformed-input tests; fuzz target |
| 2 | Address manager — buckets, promotion, eviction, salt | property tests: bounded size; `tried` unreachable by gossip alone |
| 3 | Transport — listener, client, hardening, rate limits | attack-sim scenarios: flood, amplification, slow-loris |
| 4 | Selection policy and anchors | simulated eclipse: an attacker with *k* groups cannot exceed the diversity cap |
| 5 | Persistence, config, `check` advisories, CLI | restart keeps peers; corrupt file degrades to bootstrap |
| 6 | Docs, migration runbook, staged-rollout guide | operator can enable and roll back |

**Deliberately sequenced so the adversarial work (4) happens before the
convenience work (5).** The eclipse-resistance property is the whole point; if it
does not hold, the rest should not be built.

---

## 8. How the security property gets tested

The claim "an attacker cannot cheaply eclipse a node" is testable, and Phase 127
should treat it the way Phase 124 treated selection order — as a property with a
reference model, not a vibe.

- **Simulation**: instantiate an address manager, feed it *n* honest addresses
  across *g* groups and *m* attacker addresses across 1–4 groups, run selection
  10⁴ times, and assert the attacker's share of the chosen set never exceeds the
  diversity cap. Sweep *m* to five orders of magnitude above *n*.
- **Determinism**: the same salt and the same inputs must produce the same
  buckets, so the property is reproducible rather than luck.
- **Live**: an attack-sim scenario that floods a real listener and asserts the
  victim's outbound set stays diverse and its table stays bounded.

---

## 9. Open questions for Phase 127

1. **Does discovery need its own `Hello`?** Reusing `FrozenIdentity` gets chain
   separation for free, but couples the discovery transport to the frozen
   identity encoding. A minimal discovery-specific identity may age better.
2. **Should `AddrRecord` carry the discovery port**, so a node can advertise a
   peer that runs discovery on a non-default port? Probably yes; it costs 2 bytes
   and avoids the port-pinning confusion that produced F-2.
3. **Bucket counts and the outbound target** are stated above as starting points.
   They should be chosen by measurement, not inherited.
4. **Should seeds be marked as such in the table**, so a node can prefer to move
   off them once it has alternatives?

---

## 10. Related

- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — where discovery sits, and what seeds do today
- [Operational-Correctness.md](Operational-Correctness.md) — F-2, the transport-confusion ban this design is shaped to avoid
- [Public-Testnet-Guide.md](Public-Testnet-Guide.md) — discovery's absence as a launch blocker
