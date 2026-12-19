# Public testnet architecture

**Phase 126, milestone 1.** What a Veltris public testnet is made of, who has to
trust whom, and what breaks when each piece fails.

This is a design document. It describes the target architecture and records what
of it exists today, which is less than the diagram suggests. Milestones 2 and 3
build the missing services; nothing here changes consensus.

---

## 0. The gate, stated first

**This build serves `veltris-private-testnet-1`, and no amount of deployment
makes it public.** Phase 125 established why: the faucet key is published in the
source, `DEFAULT_SEEDS` is empty, and the genesis target is 2²⁴⁸ against a 2²⁵⁰
limit. All three are genesis-bound, and a genesis change is a new network.

So this architecture is built and rehearsed against the private network. The
launch itself waits for a separate genesis and network-identity phase. Every
procedure here is written to survive that transition unchanged — the components,
trust boundaries, and runbooks do not depend on which network is underneath.

**Phase 127, milestone 1 update.** That separate phase is now underway, and §10
records what it froze: seed count and tolerance, independence targets, operator
roles and custody, abort authority and how an abort is communicated, the port
and firewall matrix, and the single-operator risk. §1 through §9 remain the
Phase 126 record and are unchanged; §10 is the launch decision layered on top.
The gate above still holds — the genesis is minted at Phase 127 M8, last, and
not before.

---

## 1. Components

| component | what it is | today |
|---|---|---|
| **node** | `veltris-node`: validates, stores, serves headers and bodies, relays transactions, optionally mines | **exists** |
| **seed node** | an ordinary node at a stable address, published so newcomers have somewhere to point | **exists as configuration**, not as software — see §5 |
| **miner** | the node's own built-in miner | **exists** |
| **operator surface** | `/health`, `/status`, `/metrics` over HTTP for liveness and monitoring | **exists** (milestone 2) — off by default, loopback by default, read-only |
| **faucet** | hands out test coins under rate and budget limits | **exists** (milestone 3) — `veltris-faucet`, itself a node; see [Faucet-Operations.md](Faucet-Operations.md) |
| **monitoring** | scrapes `/metrics`, alerts on liveness and divergence | **exists as procedure** (milestone 4) — [Infrastructure-Requirements.md](Infrastructure-Requirements.md) §4; no bespoke software |
| **deployment tooling** | install, service, firewall, verify, upgrade, rollback | **exists** (milestone 4) — [`deploy/testnet/`](../../deploy/testnet/); Windows executed, Linux unvalidated |
| **release distribution** | reproducible builds, checksums, bundle | **exists** (Phase 125) |

Two things a reader coming from other chains will expect and will not find: there
is **no hosted block explorer** and **no peer discovery**. §5 and
[Peer-Discovery-Design.md](Peer-Discovery-Design.md) cover the latter. For the
former, each node maintains its own index and answers queries over RPC; a public
explorer is a service somebody would have to operate, and it is not in this
phase.

---

## 2. Topology

```mermaid
graph TB
    subgraph seeds["seed nodes — stable addresses, published"]
        S1["seed 1<br/>28444 / 28445"]
        S2["seed 2<br/>28444 / 28445"]
        S3["seed 3<br/>28444 / 28445"]
    end

    subgraph community["community nodes — anyone"]
        N1["node<br/>+ miner"]
        N2["node"]
    end

    subgraph services["operator services"]
        F["faucet<br/>(M3)"]
        M["monitoring<br/>(M4)"]
    end

    S1 <--> S2
    S2 <--> S3
    S1 <--> S3
    N1 --> S1
    N1 --> S2
    N2 --> S2
    N2 --> S3
    F -->|"own node, relay"| S1
    M -.->|"scrape /metrics"| S1
    M -.->|"scrape /metrics"| S2
    M -.->|"scrape /metrics"| S3

    classDef svc fill:#2d3748,stroke:#4a5568,color:#e2e8f0
    class F,M svc
```

Solid lines are the p2p transports. Dotted lines are the operator surface, which
never carries consensus data and is never exposed to the public network.

Seeds form a full mesh with each other so no single seed is a cut vertex.
Community nodes are told about two or more seeds so one going down is survivable.

---

## 3. Ports and transports

A node speaks **two separate protocols on two ports**, with separate frame
magics. This is not an implementation detail an operator can ignore — sending
relay frames to a block listener is a protocol error that earns a misbehaviour
score.

| port | protocol | exposure | carries |
|---|---|---|---|
| 28444 | headers + block bodies (`VFP1`/`VBP1`) | **public** | consensus data |
| 28445 | transaction relay (`VTP1`) | **public** | mempool traffic |
| 28446 | operator surface — `/health` `/status` `/metrics` | **off by default; loopback when on** | chain state, read-only |
| — | administrative JSON-RPC | **not served by the node** | would be node control + wallet |
| 28447 | mining pool | **not deployed this phase** | share submission |

---

## 4. Trust boundaries

### 4.1 The RPC surface is a wallet and a kill switch

The method table already implemented in `econ_rpc` includes `sendtoaddress`,
`importprivkey`, `getnewaddress`, `signrawtransaction`, and `stop`. There is **no
authentication layer**.

> Anyone who could reach that method table could spend the node's coins and stop
> the node.

This is the single most important sentence in this document, and milestone 2
resolved it in the strongest available way: **the node does not serve that
method table at all.** `econ_rpc` remains library code with no binary behind it.
Administrative RPC is not disabled by a flag that could be flipped by accident —
it is absent.

What the node *does* serve, when asked, is a separate read-only surface:

- **off by default**; a node nobody monitors carries no extra listener;
- when enabled it binds **loopback by default**, from `observe_bind`, which is
  deliberately a different field from `bind_address` — exposing monitoring and
  exposing the p2p protocol are different decisions and must not ride on one
  setting;
- it reaches the chain and the mempool and **nothing else**. Not the wallet, not
  the block-template builder. That is enforced by what the handle holds, not by
  a check that could be forgotten, so no future endpoint can accidentally reach
  a key that is not there;
- no balance is reported, because a scrape target is the wrong place to publish
  the operator's money;
- `check` warns when it is bound anywhere but loopback, and the guide recommends
  an SSH tunnel for remote scraping.

An authenticated, method-restricted administrative RPC is a legitimate thing to
want. When it is built it gets its own switch, its own bind, and its own
authentication, and it stays off until an operator turns it on deliberately.

### 4.2 What a compromised or hostile seed can do

A seed is an ordinary node whose address happens to be published. It holds no
special key and has no special authority.

| it **can** | it **cannot** |
|---|---|
| refuse to serve, or serve slowly | forge a block, or a transaction signature |
| withhold blocks it knows about | make any node accept an invalid block |
| serve a minority fork it mined itself | change difficulty, subsidy, or any consensus rule |
| eclipse a node that knows **only** that seed | eclipse a node with several independent peers |
| observe which addresses connect to it | learn which keys a peer holds |

The mitigation for every row on the left is **plurality**: more than one seed,
operated by more than one person, and a documented expectation that operators
configure at least two. A node with a single peer is trusting that peer for its
view of the chain — the software cannot fix that, only the configuration can.

### 4.3 The faucet holds a hot key

A faucet is by construction an online key that gives coins to strangers. On a
public testnet it **will** be drained eventually; the design goal is to bound the
rate and the total, not to prevent it.

- the key lives in a **file the operator supplies**, never in the source — the
  current published-in-source key is exactly the defect this replaces;
- a hard total budget, after which it stops and says so;
- per-address and per-IP cooldowns;
- it is an ordinary wallet talking to an ordinary node. It has **no privileged
  path into consensus** and cannot mint.

Draining the faucet is a funding nuisance, not a security incident. Treating it
as a security incident is how testnets end up with KYC.

### 4.4 Nothing in this architecture is consensus-critical

Every component above is either a node (which is consensus-critical, and which
this phase does not modify) or an **observer** of a node. The faucet submits
transactions through the same path as any wallet. Monitoring reads. The explorer
index is a rebuildable cache derived from the chain, never an input to it.

That is a deliberate property: it means a bug in anything Phase 126 builds can
cost availability or coins, but cannot cause a chain split.

---

## 5. Seeds today, and what "bootstrap" actually means

`seeds` is a configuration field, and today it does exactly one thing: entries
are merged ahead of `peers` into a single de-duplicated list (`all_peers()`).
There is no discovery, no address gossip, no persistence of learned peers, and no
`seeds` protocol message.

**So "bootstrap" in this phase means: the operator was given addresses, and typed
them in.** That is the whole mechanism. Phase 126 validates that this works
reliably — a cold node pointed at a published seed list reaches the tip — and
does not pretend it is more than it is.

The consequences an operator should understand:

- a node whose seeds are all down has **no way to find the network**;
- the seed list is distributed the same way the binaries are, and inherits the
  same trust assumptions;
- growth is manual, which is acceptable at testnet scale and is not acceptable
  indefinitely.

[Peer-Discovery-Design.md](Peer-Discovery-Design.md) specifies the replacement,
which Phase 127 defers to M9 — after launch, not before it.

**The policy that stands in for it until then is
[Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md)**: seed-list format and
publication, the five operator procedures, the staleness deadline, and the join
canary that proves an operator can still join rather than assuming it. It also
records a trap worth reading before publishing any list — an entry that pins a
port is dialled for blocks and **not** for relay, so a port-pinned seed list
synchronises perfectly and silently never relays a transaction.

---

## 6. Failure domains

| failure | blast radius | recovery |
|---|---|---|
| one seed down | newcomers configured with ≥2 seeds unaffected; single-seed nodes are isolated | restart; operators publish ≥3 |
| all seeds down | no new nodes can join; existing peers keep running | restore any seed |
| faucet down or drained | nobody gets test coins; chain unaffected | refill or restart; not urgent |
| monitoring down | operators are blind; chain unaffected | restart; alert on the monitor itself |
| a node's index corrupt | that node only; index is a cache | delete `explorer.vexi`, it rebuilds |
| a node's chain corrupt | that node only | storage v2 recovers, or resync from peers |
| operator surface exposed publicly | that node's chain state is public and it is one more thing to flood; **no wallet, no control** | rebind to loopback; `check` warns before it happens |
| clock far off | node may reject or produce blocks peers disagree with | NTP; §M4 makes it a prerequisite |

The pattern worth noticing: every row is an availability problem confined to one
host. That is what a shared-nothing observer architecture buys — and it is why
milestone 2 kept the administrative method table out of the node entirely rather
than shipping it behind a flag.

---

## 7. Known integration debt, found while writing this

`econ_rpc::RpcNode` **owns** its `chain`, `mempool`, `wallet`, and `builder` by
value. `econ_node::Node` owns its own, with the chain behind an
`Arc<Mutex<EconomicChain>>` shared with its listeners. The two were built at
different times against different assumptions, and they cannot simply be
composed: there is no way to hand a running node's state to `RpcNode` as it
stands.

**Resolved in milestone 2, by not composing them.** The read-only surface holds
`Arc` clones of the node's *own* chain and mempool mutexes — the same
allocations — and reaches nothing else. There is one authoritative state and no
second copy to drift, because the observer owns no state at all: it takes a
reading and hands it back.

`RpcNode` is left alone. Restructuring it is the price of serving the
administrative method table from a running node, and that price is only worth
paying alongside the authentication that table needs. Until then it stays
library code.

---

## 8. What this architecture deliberately does not provide

- **peer discovery** — designed, not implemented ([Peer-Discovery-Design.md](Peer-Discovery-Design.md))
- **administrative RPC** — not served by the node; when it exists it needs authentication before it is worth having
- **TLS on the operator surface** — the reason it stays on loopback and is scraped through a tunnel
- **high availability** — no failover, no load balancing; a node is a single process on a single host
- **a hosted explorer or public RPC endpoint**
- **DoS protection at the network edge** — `net_hardening` bounds connections per node; a real deployment still wants a firewall in front
- **key management infrastructure** — wallets are files, and backing them up is the operator's job

---

## 10. Phase 127 M1 — launch freeze

Everything above describes the architecture. This section fixes the decisions
the *launch* depends on, and they are frozen: changing one is an amendment to
[../release/Phase-127-Plan.md](../release/Phase-127-Plan.md), not an edit.

### 10.1 Seed count and tolerance

**N = 3 seeds. K = 1 tolerated simultaneous loss.**

Three is the smallest number where losing one still leaves two independent paths
into the network, which is exactly what the sufficiency conditions test
([Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) §2). Two would mean a
single loss halves the network's entry points and the survivor becomes a cut
vertex. Four would buy K = 2 at a third more hosting, for a network whose
purpose is to produce evidence rather than to be resilient.

**What K = 1 actually means, stated plainly:** with one seed down the network is
at zero margin. New joiners still join, existing nodes are unaffected, and the
*next* seed failure stops new operators from joining at all. That is why the
staleness deadline in the bootstrap policy §4 is on delisting rather than on
repair — the margin has to be restored, not waited for.

### 10.2 Independence targets

| property | requirement | why this level |
|---|---|---|
| **host independence** | **required — all 3** | Separate machines and separate OS instances. Without it the seeds are one host wearing three hats, and the topology diagram is fiction |
| **provider independence** | **required — at least 2 of 3** | The property that actually prevents correlated failure. One provider outage, billing dispute, or account suspension must not remove every entry point at once. Two of three keeps K = 1 meaningful against a provider-level event |
| **geographic distribution** | **recorded, not required** | Buys latency realism, which is useful evidence rather than a launch property. Recorded per seed so M4.2 can state what the topology actually has |

M4.2 requires each property to be marked yes or no **with evidence** —
hostnames, provider names, ASNs, regions, measured RTT. A property that is not
achieved is stated as not achieved. The failure mode this guards against is a
diagram that implies resilience the deployment does not have.

### 10.3 Operator roles and custody

| role | responsibility | custody held |
|---|---|---|
| **seed operator** | keeps one seed running, answers the §4 check-in, verifies after any change | host access, control of that seed's listed IP address, that node's data directory |
| **seed-list maintainer** | executes P-1; the only role that changes the published list | write access to the publication location, and the authentication key covering it |
| **monitor** | notices: runs the join canary, keeps the check-in ledger, starts P-4 and P-5 | read access to every seed's operator surface |
| **faucet operator** | runs the faucet and its kill switch | the faucet's hot key, and the kill switch |
| **abort decision-maker** | decides to abort or roll back; see §10.4 | none technical — the authority is the point |

**Custody is recorded per seed, not assumed.** P-5 turns on exactly which of
host access, the listed address, and the data directory survive an operator's
disappearance, and the recoverable cases are the ones where the address is held.
That has to be known before an operator is chosen. The seed list names IP
addresses, not hostnames ([Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) §1.2),
so no seed depends on anyone's DNS.

Roles may be held by the same person. Where they are, the concentration is
recorded rather than hidden — see §10.6.

### 10.4 Abort authority, and communicating an abort

**The initial abort decision-maker is the project owner.** One named person
decides; the decision is not consensus among operators, because an abort is
most likely to be needed exactly when operators disagree.

The **technical** abort and rollback procedures live in
[../release/Phase-127-Plan.md](../release/Phase-127-Plan.md) §9 and are drilled
at M8.5 and M8.6. What follows is the **communication** process, which is
separate on purpose: the technical response and the announcement have different
audiences, different clocks, and different ways of going wrong. A correct
rollback that nobody was told about still loses the network's operators.

| step | content | timing |
|---|---|---|
| 1 — acknowledge | that something is wrong, what is affected, what is not, and that a decision is pending. **Explicitly not a diagnosis** | within 1 hour of the decision-maker being engaged |
| 2 — decide and state | the decision, the reasoning, and what operators should do — including "nothing" | at the decision |
| 3 — instruct | the exact operator action, if any: stop, roll back, reconfigure, wait | with step 2, never later |
| 4 — close | what happened, what caused it, what changes | within 7 days |

Three rules that make the difference between an announcement and a rumour:

- **Step 1 does not wait for step 2.** Acknowledging without a diagnosis is the
  whole point; operators who hear nothing assume the worst and act on it.
- **A post-genesis abort is announced before it is executed**, not after. It
  ends the network operators are running, and they are entitled to know before
  their node is pointing at something dead.
- **The channel is the one that carries the seed list**
  ([Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) §1.4). An operator
  who can find the seed list must not need a second account to find out the
  network is being abandoned.

### 10.5 Port and firewall matrix

§3 lists what each port carries. This is the firewall decision for each, in both
directions, with no cell left to inference.

| port | inbound | outbound |
|---|---|---|
| **28444** blocks (`VFP1`/`VBP1`) | **open to the internet** on seeds and on any node accepting peers | **allowed** — every node dials peers |
| **28445** relay (`VTP1`) | **open to the internet**, same set as 28444 | **allowed** — required, and independently of 28444 |
| **28446** operator surface | **closed to the internet.** Loopback only; remote scraping goes through an SSH tunnel | **not applicable** — the node never dials it |
| **28447** mining pool | **closed** — not deployed at launch | **closed** |
| **28450** faucet HTTP | **open to the internet on the faucet host only**; closed everywhere else | **not applicable** — the faucet reaches the chain through its own node on 28444/28445 |

Two cells carry most of the risk. **28446 inbound** is the one that turns a node
into a public read-only chain endpoint and one more thing to flood; `check`
warns when it is bound anywhere but loopback, and that warning is not decorative.
**28445 outbound** is the one operators forget, because a node with 28444 open
and 28445 blocked synchronises blocks perfectly and never relays a transaction —
the same silent failure the port-pinned seed list produces, arrived at from the
other direction.

### 10.6 Single-operator risk

Risk R-19 is that a seed operator disappears — loses interest, loses access, or
loses the hardware — and the seed decays while remaining on the published list.
The mitigations are the takeover procedure (bootstrap policy P-5), the 72-hour
staleness deadline, the check-in cadence, and the join canary.

**Those mitigations reduce the risk. They do not remove it, and one topology
defeats them entirely.**

If every seed is operated by the same person, then three hosts at three
providers still share one point of failure — that person. Every procedure in P-5
assumes somebody else is available to declare takeover and to hold the
credentials, and with a single operator there is nobody to declare it and
nothing to take over.

The target is therefore **at least one seed operated by somebody other than the
project owner, whenever practical.**

**If that is not achieved for the initial public testnet, the deployment is
single-operator, and this document says so rather than implying resilience that
does not exist.** M4.2's independence table is where it becomes visible: host
and provider independence can both read "yes" while the network still has one
person holding every credential. Operator plurality is a fourth property, and
the honest report states it separately.

**Superseded in part (2026-09-28, [Phase-127-Plan.md](../release/Phase-127-Plan.md)
§10 sourcing rule).** This section was written when the project owner was
expected to supply the seed hosts. Since that amendment the seed hosts are
supplied by independent operators (resource 2), and the owner's own hardware
never counts toward independence. The target above is therefore met by
construction for seeds. What this section still governs is operator plurality
among those operators: if one operator runs every seed, the deployment is
single-operator and is reported as such. The other roles of §10.3 may still be
held by the owner, with the concentration recorded.

This is also why §4.2 above says the mitigation for a hostile or failed seed is
*plurality* — more than one seed, **operated by more than one person**. That
sentence was written in Phase 126 against an imagined deployment. §10 is where
it either becomes true or is recorded as untrue.

---

## 11. Related

- [Static-Bootstrap-Policy.md](Static-Bootstrap-Policy.md) — how anyone joins without discovery, and the five procedures §10 refers to
- [Deployment-Guide.md](Deployment-Guide.md) — putting these components on hosts and keeping them there
- [Infrastructure-Requirements.md](Infrastructure-Requirements.md) — sizing, security assumptions, routine operations
- [Multi-Host-Validation.md](Multi-Host-Validation.md) — validating a fleet, and what one machine can and cannot prove
- [Faucet-Operations.md](Faucet-Operations.md) — running the faucet, and why it is a node
- [Peer-Discovery-Design.md](Peer-Discovery-Design.md) — the missing piece, specified for Phase 127
- [Node-Operator-Guide.md](Node-Operator-Guide.md) — running one node
- [Public-Testnet-Guide.md](Public-Testnet-Guide.md) — what this network is, and what still blocks a public launch
- [Operational-Correctness.md](Operational-Correctness.md) — the lock discipline the node relies on
- [Mining-Concurrency.md](Mining-Concurrency.md) — why a mining node can serve peers
