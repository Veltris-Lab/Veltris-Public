# Public testnet guide

What the Veltris public testnet is, what it is not, and — stated first, because
it changes what you should do with it — where it stands.

To start mining, follow [Mine VLTR](Mine-VLTR.md). This page is the background.

---

## 0. Read this before anything else

`veltris-node` knows three networks:

| network | what it is | state |
|---|---|---|
| `veltris-public-testnet-1` | the **public test network** for community CPU mining | **the node's default network, and its genesis is fixed.** `init` writes it unless you name another. What is still missing is the part no software can supply: a published, authenticated seed list and independent operators to run it (M-22, M-23). Until those exist a node started on it has nobody to talk to — see §3 |
| `veltris-private-testnet-1` | a closed test fixture used to develop and validate the software | runs today; not for the public (§10) |
| `veltris-mainnet` | mainnet | **not launched**; its genesis is unset and the mainnet criteria are not met |

The public testnet is a **fair launch**: no premine, no faucet allocation, no
creator or developer allocation, no privileged key. Its coins are test coins:
they do not carry over to any future mainnet, and a test network can be reset.
Do not buy, sell, or trade anything on it.

Running it is **not** a claim that the mainnet criteria are met
([Mainnet-Criteria](../Mainnet-Criteria.md) lists them, mostly unmet).

---

## 1. Requirements

| | |
|---|---|
| OS | **Linux x86_64.** Deployment is validated on Debian 13 ([M3B](../release/M3B-Linux-Validation-Report.md)); other distributions have not been tried. Windows and macOS are not part of this release |
| CPU | any x86_64. The built-in miner uses one core |
| RAM | about 100 MB for a node |
| Disk | a few hundred MB. Blocks are appended; the index is a rebuildable cache |
| Network | outbound TCP to ports 29444 and 29445. Inbound is needed only to serve other nodes (§4) |

---

## 2. Install and verify

Take a release, verify its signature and checksums, and unpack it — or build it
yourself and compare. Step by step: [Mine VLTR §1–2](Mine-VLTR.md#1-get-veltris).
What the signature does and does not prove:
[Release-Authentication](../release/Release-Authentication.md).

---

## 3. Join

```bash
veltris-node init  --dir ~/veltris --network veltris-public-testnet-1 --wallet-encryption passphrase
veltris-node check --dir ~/veltris
veltris-node start --dir ~/veltris --mine
```

**The release carries no seed list, and this page said it did.**
`public_testnet::DEFAULT_SEEDS` is `Some(&[])` — deliberately empty, because a
seed list is published only once there are independent operators to list
(M-23). So `init` writes an empty `seeds`, and a node started with the commands
above prints, on stderr:

```
warning   no peers and no seeds are configured, so this node will not
          synchronize with anyone. Add at least one under `peers`.
```

That warning is correct and the node is working. Until a seed list exists,
**somebody has to hand you a peer address** and you add it under `peers` in
`node.toml`. There is no automatic peer discovery yet
([Peer-Discovery-Design](Peer-Discovery-Design.md)).

How seeds are chosen, listed and replaced:
[Static-Bootstrap-Policy](Static-Bootstrap-Policy.md). There is no automatic
peer discovery yet ([Peer-Discovery-Design](Peer-Discovery-Design.md)); you may
add peers you trust under `peers` in `node.toml`.

Full detail, with real output at every step:
[Node-Operator-Guide](Node-Operator-Guide.md).

---

## 4. Serving other nodes (optional)

A node behind a home router mines and synchronizes over the connections it
opens. To also accept connections — which helps the network — make it reachable:

```toml
[services]
bind_address = "0.0.0.0"       # 127.0.0.1 means nobody can reach you
```

and open TCP 29444 (blocks) and 29445 (transaction relay) inbound on your
firewall. `check` reports what it sees.

---

## 5. Mining

`veltris-node start --mine` mines on one CPU core into this node's wallet;
`veltris-node address` prints the address it pays. A block reward matures after
100 blocks: until then it shows as confirmed but not available. While the node
runs, `veltris-node status` shows the balance ([Mine VLTR §8–9](Mine-VLTR.md#8-your-address-and-balance-while-it-runs)).

Difficulty is real: the network starts at about one block per 150 seconds for a
few cores and adjusts every block (ASERT). There is no supported GPU or pool
miner for `veltris-node` in this release.

---

## 6. Wallets

Your keys are `wallet.vwlt` in the data directory, encrypted with your
passphrase when you choose `--wallet-encryption passphrase` (recommended).
**Back the file up** and keep the passphrase apart from it: balances are rebuilt
from the chain, so the keys and the passphrase are the only things that cannot
be recovered. There is no HD derivation and no hardware-wallet support.

---

## 7. Troubleshooting

The full guide is [Troubleshooting](Troubleshooting.md). The ones you are most
likely to hit:

| symptom | fix |
|---|---|
| `network ... cannot be run yet` | you asked for **mainnet**; the public testnet is not refused (§0) |
| `warn    synchronization is failing` | no peer answered: check the outbound connection |
| `could not bind p2p listener` | port in use, or `bind_address` is not yours |
| `the chain … could not be opened` | another node already has this directory |

---

## 8. FAQ

**Is there a faucet?**
No. The public testnet has no faucet allocation: coins come from mining. A
`veltris-faucet` program exists for whoever wants to run one with mined coins.

**Can I mine with a GPU, or in a pool?**
Not in this release. A CUDA implementation of VeltrisHash exists in the source
tree for the earlier prototype stack; it is not wired to `veltris-node`.

**How do I get peers?**
From the seed list the release carries (§3). If every seed is unreachable, ask
on the project's public channels for addresses of nodes that serve others.

**Is there a block explorer?**
Each node keeps its own index. There is no hosted explorer.

### 8.1 What multi-host testing has and has not happened

| | |
|---|---|
| **Tested** | two nodes on **one host** bound to `0.0.0.0` and connecting over the host's own LAN address, not loopback — so the non-loopback bind path, the firewall path, and cross-interface synchronization are exercised |
| **Tested** | the `veltris-ops multihost` harness against real `veltris-node` and `veltris-faucet` processes on **one machine**, over loopback: remote stop and start, transaction relay, clean join, and cold join from a published-format seed list ([Multi-Host-Validation](Multi-Host-Validation.md)). Mechanism evidence only, as its reports say |
| **Platforms** | Debian 13 is validated ([M3B](../release/M3B-Linux-Validation-Report.md), one host) |
| **Not tested yet** | two or more **separate physical hosts** run by independent operators; any WAN link, open-internet path, NAT traversal, or real network latency and loss. Virtual machines, processes or namespaces on one physical host are not separate hosts |

Everything that claims multi-host behaviour is inference from single-host
testing until the launch rehearsal across independent hosts has run.

---

## 9. Known limitations

1. **The genesis and the seed list do not exist yet** (§0).
2. **No automatic peer discovery.** Nodes know the seeds and the peers they are
   given ([Peer-Discovery-Design](Peer-Discovery-Design.md)).
3. **Mining is single-threaded**, and only the built-in CPU miner works.
4. **No validation across separate hosts yet** (§8.1).
5. **Wallet:** one key per wallet, no HD derivation.
6. **Synchronization contacts peers one at a time**; a slow peer delays the ones
   after it in that round.
7. **No hosted explorer, no public RPC endpoint, no monitoring service.**

The complete list: [KNOWN-LIMITATIONS](../../KNOWN-LIMITATIONS.md).

---

## 10. The private testnet

`veltris-private-testnet-1` is the network the software was developed and
validated on. Its genesis carries an 8,000 VLTR allocation whose **key is
published in the source**, its difficulty is trivial, and it has no seeds — fine
for a fixture among people who know each other, disqualifying for a public
network, and the reason the public testnet is a new network rather than this one
opened up. Until the public testnet launches, `init` without `--network` still
chooses it.

---

## 11. Related

- [Mine VLTR](Mine-VLTR.md) — the step-by-step path
- [Node-Operator-Guide](Node-Operator-Guide.md) — install, run, back up, upgrade, diagnose
- [Deployment-Guide](Deployment-Guide.md) — run it as a service
- [CLI-Reference](CLI-Reference.md) — every command and flag, generated from the binaries
- [Troubleshooting](Troubleshooting.md) · [Runbooks](Runbooks.md)
- [Static-Bootstrap-Policy](Static-Bootstrap-Policy.md) — how community-run seeds are listed and replaced
- [Release-Authentication](../release/Release-Authentication.md) · [Reproducible-Builds](../release/Reproducible-Builds.md) — verifying what you run
