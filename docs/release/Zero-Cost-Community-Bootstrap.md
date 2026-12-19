# Zero-cost community bootstrap for the public testnet

**Owner decision, 2026-10-21.** Veltris launches with **$0 recurring
infrastructure spend by the founder**, a pseudonymous founder identity, no
premine or founder-controlled distribution, permissionless CPU/GPU mining, and
community-operated nodes. This document replaces every founder-funded seed
assumption in the launch plan.

Consensus and supply rules are untouched by anything here.

## 1. What the code already does, and what it does not

Established by reading the shipped path, not assumed:

| Capability | State | Evidence |
|---|---|---|
| A node dials out to peers | yes | `NodeConfig::all_peers` merges compiled profile seeds, config `seeds`, config `peers` |
| A node behind NAT can **publish transactions** | yes | C-1a / P2P-1, `src/econ_node/push.rs` |
| A node behind NAT can **publish mined blocks** | yes | C-1a / P2P-2, `src/econ_node/sync.rs:417` |
| Operators can add peers **without a new binary** | yes | `seeds` and `peers` keys in `node.toml` feed `all_peers` |
| Automatic peer discovery (`VDP1`) | **no** -- optional, post-launch (M9) | milestone map |
| Public-testnet profile currently usable | **no** -- `seeds: None`, launch locked | `src/econ_node/public_testnet.rs:67`, `profile.rs:178` |

**The one hard requirement.** Veltris has no discovery protocol at launch, so a
new node can only join by dialling an address it was given. The network
therefore needs **at least one reachable node** -- a host that accepts inbound
connections on the public-testnet port. Everything else can be outbound-only.

This is a fact about the protocol, not a budget line. It does not require the
founder to pay for anything; it requires **one volunteer** who already has a
dialable address.

## 2. Bootstrapping is not security

Two things are routinely conflated and must not be here:

- **Bootstrap** is how a new node *finds* the network. It is a convenience
  layer: a list of addresses. Whoever provides it has no special power -- they
  cannot mint, censor a valid chain, or alter consensus. A wrong or hostile
  seed costs a node a connection attempt, because every block it receives is
  validated locally against the same rules.
- **Consensus security** comes from proof of work across independently operated
  miners. It does not come from seeds, and it does not improve by adding seeds.

So a thin bootstrap layer is not a weak network. A network with one reachable
node and ten independent miners is bootstrap-fragile and consensus-healthy; the
reverse is also possible. Announcements must not blur this.

## 3. Options evaluated

| Option | Cost to founder | Viability | Assessment |
|---|---|---|---|
| **A. Volunteer-run reachable nodes** | $0 | needs >= 1 verified volunteer | **Recommended.** Matches the founding principles exactly |
| **B. Community seed list in the repository** | $0 | works today via `node.toml` | **Recommended, alongside A.** Seeds become data a volunteer can PR, not infrastructure |
| **C. Outbound-only participation for everyone else** | $0 | already supported (C-1a) | **Recommended.** Most participants need no public IP and no port forwarding |
| D. Founder home node with port forwarding | $0 cash | -- | **Rejected.** Exposes home IP and defeats pseudonymity; explicitly out of bounds |
| E. Free-tier cloud run by the founder | $0 until it is not | -- | **Rejected.** Requires founder identity and a payment card on file; recurring-cost risk |
| F. Tor / NAT traversal in the node | $0 | needs new networking code | **Deferred.** The real long-term answer, but it is a code change, not a launch step |
| G. Delay launch until discovery exists (M9 `VDP1`) | $0 | -- | **Deferred.** M9 is explicitly post-launch |

Recommended combination: **A + B + C**.

## 4. The design

**Layer 1 -- reachable volunteers (the rendezvous).** One or more volunteers who
already have a host that accepts inbound connections run a full node with the
public-testnet port open. They are listed by address in the repository. No
founder-operated host exists at any point.

**Layer 2 -- the published seed list, as data.** A plain file in the repository
records the current volunteer addresses. Operators paste them into `node.toml`:

```toml
seeds = ["203.0.113.10:29444", "198.51.100.7:29444"]
```

`all_peers()` merges these with any compiled-in seeds, so the list can change
**without a new binary and without a new release** -- a volunteer joining or
leaving is a pull request, not a fork and not a rebuild.

**Layer 3 -- outbound-only participants.** Everyone else runs with no inbound
reachability at all: no port forwarding, no public IP, no router change. They
dial the layer-1 nodes, sync, mine, and publish their transactions and blocks
outbound over the connection they opened. This is the default and expected mode.

**Why this is credible rather than a workaround.** Layer 3 is not a degraded
mode -- it is what the C-1a work made possible, and it is how most participants
in any permissionless network behave. The resilience of the network comes from
layer 3 being numerous, not from layer 1 being large.

## 5. Honest limits

- **Until one reachable volunteer is verified, there is no network.** Not "a
  small network" -- none. A set of outbound-only nodes cannot find one another.
- **A single layer-1 node is a single point of bootstrap failure.** If it goes
  down, new nodes cannot join until the list is updated; peers that already
  know each other keep running. Two or three independent volunteers on
  different providers remove this.
- **No volunteers are assumed to exist.** None have been verified at the time of
  writing. The launch plan must treat recruiting and verifying the first
  volunteer as an explicit precondition with no default owner.
- **Seeds are trust-on-first-use for liveness, not for consensus.** A hostile
  seed can refuse to serve or serve a stale tip; it cannot make a node accept an
  invalid chain.

## 6. Launch-plan amendments required

The current plan (`Public-Testnet-Readiness-Checklist.md`, section C and the
2026-10-30/31 schedule) assumes three founder-provisioned seed hosts. Replace:

| # | Current | Amended |
|---|---|---|
| **C1** | "Three seed hosts provisioned (static IPv4, 2 vCPU / 2 GB / 20 GB)" -- founder-funded | **>= 1 verified volunteer-operated reachable node**, ideally >= 2 on different providers. Founder provisions nothing |
| **C2** | "Seeds in sync and stable before listing" | Unchanged in substance; applies to volunteer nodes |
| **C4** | "Linux validation of the bundle on a real host (a seed host will do)" | A volunteer host, **or** a local Debian 13 VM. Does not require a paid host |
| **B3** | "Seed addresses (three static IPv4) and their operators" | Volunteer addresses, published as a seed-list file; compiled seeds set from the verified volunteers at the launch commit |
| Schedule, Oct 20 | "Three seed hosts provisioned; addresses sent" | **Volunteer recruitment and verification** -- no date can be set until at least one volunteer is identified |

**Consequence, stated plainly:** the 2026-10-30/31 target was built on buying
hosts on demand. Volunteer recruitment has no purchasable lead time, so the date
is no longer predictable from the plan alone. It becomes "N days after the first
verified volunteer", not a fixed date.

## 7. Minimum verified conditions for a permissionless launch

Launch is credible when **all** of these hold, and not before:

1. **>= 1 volunteer-operated reachable node**, verified by an independent party
   connecting to it from outside its own network.
2. **Published seed list** containing only verified addresses.
3. **Genesis ceremony completed** with a witness and >= 1 independent verifier
   (B4, separate approval).
4. **Launch lock lifted** in one reviewed commit together with the genesis and
   seed values (B5, separate approval).
5. **Release artifacts published and verifiable** with the production signing
   key (A-3 ceremony, separate approval) -- or, if signing is not yet done,
   published with checksums and an explicit statement that signatures are
   pending. Never a claim of signing that has not happened.
6. **An outside participant joins using only the quick start**, with no private
   assistance.
7. **Honest status text**: the announcement states the number of reachable nodes
   and that bootstrap is volunteer-operated. No implication of
   company-operated infrastructure.

Items 1, 2 and 6 are the ones this design changes. Items 3, 4 and 5 remain owner
decisions and are unaffected by the zero-cost model.
