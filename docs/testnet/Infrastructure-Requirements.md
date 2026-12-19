# Infrastructure requirements and security assumptions

**Phase 126, milestone 4.** What a host needs, what it is trusted with, and what
somebody has to do every week.

[Deployment-Guide.md](Deployment-Guide.md) is the procedure. This is the part you
read before buying anything or before deciding what the network is allowed to
cost you if it goes wrong.

---

## 1. Measured, not guessed

Everything in this section was measured on the machine this milestone was built
on — Windows 11, the Phase 126 M4 build of `veltris-node`, **debug** profile,
`veltris-private-testnet-1`. Debug rather than release, so these are pessimistic
on CPU and roughly right on storage: the on-disk figures are a property of the
format rather than of the optimiser.

### Storage

Mined to height 200 with empty blocks (coinbase only):

| | at height 200 | per block |
|---|---|---|
| `chain/` | 119,277 bytes | **≈ 596 bytes** |
| `explorer.vexi` | 89,792 bytes | ≈ 449 bytes |
| whole data directory | ≈ 209 KB | ≈ 1.05 KB |

**These are empty blocks.** A block carrying transactions is larger by roughly
the size of those transactions, so this is a floor and not a forecast. Take it as
the fixed overhead per block, and add your own traffic.

At a nominal 60-second block interval, 596 bytes of block plus 449 of index is
about **0.9 MB a month** of unavoidable growth, before any transactions. Storage
is not what will constrain this network.

The index is a rebuildable cache. If disk becomes tight, deleting
`explorer.vexi` frees its share immediately and costs a rebuild on next start.

### Memory

An idle node following the chain at height 200, operator surface on:

| | |
|---|---|
| working set | 10.2 MB |
| private bytes | 2.6 MB |
| threads | 14 |
| handles | 121 |

The systemd unit sets `MemoryMax=2G`, which is not a prediction — it is a blast
radius. A node that leaks gets restarted rather than taking the host with it.

### CPU

A follower is nearly idle: it wakes, polls its peers, sleeps 500 ms. A **mining**
node is a different machine entirely — the built-in miner is single-threaded and
will hold one core at 100% indefinitely. Size a miner by the core you are giving
it, not by these numbers.

### Recommended per role

Deliberately modest, because the measurements are modest.

| role | cores | RAM | disk | notes |
|---|---|---|---|---|
| community node | 1 | 512 MB | 5 GB | comfortably more than measured |
| seed node | 2 | 1 GB | 10 GB | the second core is for serving peers, not for the node |
| mining node | 2+ | 1 GB | 10 GB | one core is consumed by mining and is not available for anything else |
| faucet host | 2 | 1 GB | 10 GB | a node plus an HTTP front door plus a reverse proxy |

Network: any commodity connection. Propagation is pull-based, one poll interval
per hop; bandwidth is not the constraint, and reachability is.

---

## 2. What a host is trusted with

### The wallet is a plaintext key file

`wallet.vwlt` holds keys and nothing else — balances and history are always
re-derived from the chain, so a stale wallet cannot contradict consensus. It is
**not encrypted at rest**. The directory permissions are the whole protection:
0700 on Linux, and the equivalent ACL on Windows.

It is also the only thing in the data directory that cannot be rebuilt. The
chain comes back from the network; the wallet does not.

### The faucet key is worse, on purpose

A faucet is by construction an online key that gives coins to strangers, and on
a public network it will eventually be drained. The limits bound the rate and the
total; they do not change the ending. Its directory is 0700 and its key file
0400. See [Faucet-Operations.md](Faucet-Operations.md).

### There is no transport security anywhere

Every protocol is plaintext: the two p2p transports, the operator surface, and
the faucet's front door. There is no TLS and no authentication.

That is survivable for what this network is, because of what the protocols carry:

- **the p2p transports carry consensus data, which is self-authenticating.** A
  tampered block fails validation. An observer learns which addresses connect to
  which — not what keys anybody holds.
- **the operator surface is read-only and lives on loopback.** No wallet, no
  keys, no control, no shutdown.
- **the faucet's front door is meant to be behind a reverse proxy**, which is
  where TLS belongs.

For anything public, put the private traffic on a private network — WireGuard, a
VPC — and terminate TLS at a proxy.

### The node does not serve administrative RPC at all

Not disabled by a flag that could be flipped. **Absent.** `econ_rpc` — which
contains `sendtoaddress`, `importprivkey`, and `stop`, with no authentication —
is not part of `veltris-node`, and no node configuration can enable it. The only
shipped binary that uses it is `veltris-ops`, through `bench`: for one
measurement it binds `econ_rpc` to `127.0.0.1` on an ephemeral port, over a
throwaway benchmark chain and a freshly generated wallet, and shuts it down. It is
not an operator wallet RPC and cannot be configured as one. (Corrected 2026-10-02;
this paragraph previously said `econ_rpc` had no binary behind it.) See §4.1 of
[Public-Testnet-Architecture.md](Public-Testnet-Architecture.md).

Spending from a node's wallet is local only: `veltris-node send` queues a request
in the data directory and the running node signs it. That makes the data
directory the trust boundary, as the next paragraph says.

### The threat this posture does not address

An attacker with **filesystem access to the data directory** has the wallet.
Nothing in the software prevents that; host security does. Treat the data
directory the way you would treat a private key file, because that is what is in
it.

---

## 3. Prerequisites

| | |
|---|---|
| clock | **NTP, synchronized.** A node whose clock is far off may reject blocks its peers accept, or produce blocks they reject. Windows: `w32tm /query /status`. Linux: `timedatectl` |
| a dedicated account | a system account with no shell and no login. Never root, never Administrator |
| outbound TCP | to peers on 28444 and 28445. Propagation is pull-based, so a node that cannot make outbound connections cannot follow the chain at all |
| inbound TCP | only if others should connect to you. Required for a seed, optional for everyone else |
| a stable address | for a seed only, and only because other people will type it into their configuration |

No database, no runtime, no service dependencies. The binary is statically linked
against everything it needs.

---

## 4. Routine operations

### Backup

| what | how often | why |
|---|---|---|
| `wallet.vwlt` | after `init`, then whenever keys change | **the only irreplaceable file** |
| `node.toml` | after every change | cheap to recreate, annoying to recreate correctly |
| `chain/` | never | it comes back from the network |
| `explorer.vexi` | never | a cache; it rebuilds |
| `faucet-ledger.json` | daily on a faucet host | it holds the budgets and the audit trail |

Back the wallet up **with the node stopped**, or accept that you may catch a
write in progress. It is a small file and a stopped node is a few seconds.

### Monitoring

Scrape `/metrics` through a tunnel. The series that answer real questions:

| metric | what it tells you |
|---|---|
| `veltris_build_info{version=…}` | which build. Group a fleet by it to see a partial upgrade |
| `veltris_chain_height` | **flat across a fleet while one node lags is the alert that matters** |
| `veltris_peer_connections_active` | zero on a seed means nobody is reaching it |
| `veltris_mempool_transactions` | growing without bound means transactions are not being mined |
| `veltris_uptime_seconds` | resetting means something is restarting it |
| `veltris_observe_sample_microseconds` | the cost of scraping. A monitoring endpoint that is itself expensive is a problem |

Alert on **divergence**, not on absolute values: a testnet's height is
meaningless on its own, and two nodes disagreeing is not.

And keep two failure modes apart, because they lead to different places: a scrape
that **times out or is refused** is a network, a firewall, or a dead process; a
scrape that **answers `503 {"status":"unavailable"}`** is a live node serving
requests that cannot read its own state. `veltris-ops multihost` reports those as
`unreachable` and `unhealthy` respectively, and a dashboard should too.

### Upgrades

Never the whole fleet at once. Upgrade one node, verify it reports the new
version and keeps up, then continue. `veltris_build_info` makes a fleet halfway
through an upgrade visible, which is the point of having it.

### Weekly

- `verify-deployment` on every host — it is quick and it catches the boring
  failures first
- free space
- clock sync
- `veltris_faucet_expired_total` on a faucet host: any increase is a payout
  somebody never received

---

## 5. Capacity and the shape of failure

Every failure in this architecture is an availability problem confined to one
host. Nothing here can cause a chain split, because nothing here is
consensus-critical: every component is either a node or an observer of one.

| bound | default | what happens at the limit |
|---|---|---|
| inbound connections per listener | 128 | further connections refused; existing ones unaffected |
| inbound connections per address | 8 | one host cannot monopolise a listener |
| accepts per second | 32, burst 64 | the accept loop throttles |
| requests per second per address | 60, burst 240 | requests dropped, and the peer scored |
| misbehaviour score before a ban | 100 | temporary ban, 600 s |

`hardening.enabled = false` does not remove these — it widens them to a
permissive-but-still-bounded profile. An operator turning the switch off gets
"fewer limits", never "no limits". That is deliberate.

**How many nodes has this been run with?** Two, three, and five, all converging,
all on one host. Multi-host operation has never been executed — see §6.

---

## 6. What is not established

Stated plainly, because an infrastructure document that implies more assurance
than exists is worse than a short one.

- **No multi-host validation has been *executed*.** Milestone 5 built the harness
  — see [Multi-Host-Validation.md](Multi-Host-Validation.md) — and ran it against
  three nodes on one machine. Sizing, propagation, latency, and firewall
  behaviour across real hosts remain untested, and the harness says so in every
  report it writes. It does distinguish a host it could not reach from one that
  answered and was not fit to read, which is the distinction that decides whether
  an operator looks at the network or at the node.
- **Linux is validated on Debian 13 only, and on one host.** The systemd,
  logrotate, and nftables artifacts were executed in Phase 127 M3B (systemd 257,
  nftables 1.1.3) — see [M3B-Linux-Validation-Report.md](../release/M3B-Linux-Validation-Report.md).
  Other distributions are untested, and no rule was tested against traffic from
  another machine.
- **No peer discovery.** Bootstrap means an operator was given addresses and
  typed them in. A node whose peers are all down has no way to find the network.
  See [Peer-Discovery-Design.md](Peer-Discovery-Design.md).
- **No high availability.** A node is one process on one host. No failover, no
  load balancing.
- **Storage figures are from empty blocks**, and from a chain 200 blocks long.
  They are a floor.
- **No long-run soak of this stack.** The Phase 58 soak covered the legacy stack.

---

## 7. Related

- [Deployment-Guide.md](Deployment-Guide.md) — install, service, firewall, verify, upgrade, recover
- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — components, trust boundaries, failure domains
- [Faucet-Operations.md](Faucet-Operations.md) — the hot key, and how it is bounded
- [Runbooks.md](Runbooks.md) — incident procedures
- [Troubleshooting.md](Troubleshooting.md) — symptoms and the exact messages
- [Operational-Validation.md](Operational-Validation.md) — the measurements `veltris-ops` produces
- [Operational-Correctness.md](Operational-Correctness.md) — the lock discipline underneath all of it
