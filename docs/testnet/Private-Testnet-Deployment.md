# Private Economic Testnet — Deployment (Phase 121)

A runnable network. One binary, one configuration file, one data directory per
node.

**This is a testnet.** Its difficulty is deliberately trivial, its genesis
allocates coins to a **published** key, and it has no transport security. It is
for a closed group on a private network. Mainnet is untouched: its six
`Placeholder::Unset` values are still unset, and nothing here feeds them.

---

## 1. The network

| | |
|---|---|
| identifier | `veltris-private-testnet-1` |
| magic | `0x564C5450` (`VLTP`) — distinct from devnet/beta/testnet/mainnet |
| addresses | `tvltr1…` (testnet prefix) |
| proof of work | VeltrisHash, 262 144-byte scratchpad, 4096 iterations |
| pow limit | `2^250` |
| genesis target | `2^248` (≈ 1 hash in 256) |
| genesis timestamp | `1785196800` (2026-07-28T00:00:00Z) |
| genesis nonce | `37` |
| genesis hash | `00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df` |
| p2p (headers + bodies) | 28444 |
| transaction relay | 28445 |
| operator surface (read-only `/health`, `/status`, `/metrics`; off by default) | 28446 |
| mining pool (reserved; no shipped binary serves it) | 28447 |

The magic is mixed into every proof-of-work digest, so a block from another
network fails validation here at the first hash, and vice versa.

```
veltris-node genesis
```
prints all of it, including the allocation.

### Genesis allocation — a faucet, not a premine model

Mainnet has **no premine**: its genesis UTXO set is empty and coins only ever
enter through mining. A private testnet needs spendable coins on day one, or
nothing can be exercised until a coinbase matures 100 blocks later. So this
network allocates:

- **8 outputs × 1000 VLTR = 8000 VLTR**, non-coinbase, so spendable at height 1;
- to a key derived from the **published** seed `veltris/private-testnet-1/faucet`
  (BLAKE3 of that string is the Ed25519 secret);
- at address `tvltr1qqxyxxh42pwmw8mmpat0laslkt0d05vhrdxu42hdra45vtfmvqm0ucsknvnq`.

Anyone on the network can derive that key and spend the allocation. That is the
point. The coins are worthless.

---

## 2. Startup

```bash
# Prepare a data directory: writes node.toml, creates the wallet, generates a key.
# A new directory needs an explicit wallet encryption choice; `none` is plaintext.
veltris-node init --dir node-a --wallet-encryption none

# Run it.
veltris-node start --dir node-a --mine

# Look without running.
veltris-node status --dir node-a
veltris-node address --dir node-a
```

`init` is safe to re-run: it reports what is already there and changes nothing.
`start` prints its listening addresses, then mines and/or syncs until Ctrl-C, at
which point it stops the listeners, persists the explorer index and the wallet,
and releases the data directory. `--blocks N` stops after N blocks, which is what
the tests and a scripted bring-up use.

A restart resumes exactly where it stopped: the chain is replayed and verified on
open, the wallet re-derives its state from the chain, and the index is loaded
from disk (or rebuilt, which costs only time).

---

## 3. Configuration — `node.toml`

Generated on first run with working defaults.

```toml
network = "veltris-private-testnet-1"
data_dir = "node-a"
peers = []
seeds = []
log_level = "info"

[services]
p2p_enabled = true
p2p_port = 28444
relay_enabled = true
relay_port = 28445
bind_address = "127.0.0.1"   # loopback by default — see §7
explorer_enabled = true

[mining]
enabled = false
payout_address = "tvltr1…"    # filled in on first run
max_hashes_per_round = 200000
coinbase_tag = "veltris-node/1"

[hardening]
enabled = true                # see §5
max_connections = 128
max_connections_per_ip = 8
accept_burst = 64
accepts_per_sec = 32
request_burst = 240
requests_per_sec = 60
idle_timeout_secs = 300
handshake_timeout_secs = 30
ban_threshold = 100
ban_duration_secs = 600
max_tracked_peers = 1024
```

The configuration is validated on load: a foreign `network`, colliding ports, or
an impossible bound is refused with a named reason rather than started.

`--peer`, `--mine`, `--no-mine`, and `--no-hardening` override the file for one
run.

---

## 4. Seed nodes and topology

There is no peer discovery. Peers are explicit, which for a private network is a
feature: the participant list is the configuration.

A seed node is an ordinary node whose address other nodes list:

```toml
# on every other node
seeds = ["10.0.0.10:28444"]
peers = ["10.0.0.11:28444", "10.0.0.12:28444"]
```

`seeds` are contacted first, then `peers`; duplicates are collapsed. A node that
lists no peers is a valid isolated miner.

Propagation is **pull-based**: each node periodically asks its peers for headers,
then for the bodies it is missing, then for relayable transactions. Nothing is
pushed. A block therefore reaches the network within one poll interval per hop.

Verified topologies: **2, 3, and 5 nodes**, fully meshed, all converging on the
same tip, issuance, and explorer commitment, each verifying a full replay
afterwards.

---

## 5. Hardening

Every node listener is bound through a **hardened constructor**. There is no code
path in the node that binds a listener with no gate.

`hardening.enabled = false` does not remove the gate — it widens the bounds to a
permissive-but-still-bounded profile (1024 connections, effectively no banning).
That is deliberate: an operator turning the switch off should get "fewer limits",
never "no limits".

What each listener enforces: global and per-address connection caps, an accept
throttle, per-address request rate limiting, handshake and idle deadlines,
temporary bans fed by the malformed/oversized/timeout classifications the
transports already produced, and counters for all of it (`veltris-node status`
reports the live connection count).

---

## 6. Wallet, mining, RPC, explorer, pool

**Wallet.** Created on first run at `<dir>/wallet.vwlt` with one key; that key's
address is the mining payout unless `mining.payout_address` says otherwise. The
file holds **keys only** — balances and history are always re-derived from the
chain, so a stale wallet file cannot contradict consensus. There is no encryption
at rest: protect the directory.

**Mining.** `--mine` runs the built-in CPU miner: build a Phase-114 template from
the mempool, grind `max_hashes_per_round` nonces, submit through the ordinary
connect path. Rewards land in the wallet as coinbase outputs, spendable after 100
blocks.

**Explorer.** Enabled by default; follows every block the node accepts, persists
to `<dir>/explorer.vexi` on shutdown, and rebuilds automatically if the file is
missing, corrupt, or describes another chain. It is a cache and never
authoritative.

**JSON-RPC and the mining pool are not shipped.** No shipped binary —
`veltris-node`, `veltris-ops` or `veltris-faucet` — serves a wallet JSON-RPC or a
mining pool, and there is no RPC or pool role to start. Their libraries exist in
the source tree, but nothing in a release runs them as a service. (Clarified
2026-10-02: Phase 121 described them here as separate roles to be wired into
subcommands later; that never shipped.)

To spend from a node's wallet, use `veltris-node send` while the node runs: it
queues a request in the data directory, and the node — the only process holding
the wallet — signs and submits it. To watch a node, enable the read-only operator
surface (`[services] observe_enabled`, port 28446 by default); it has no wallet
and cannot spend.

---

## 7. Security posture

- **No TLS anywhere.** Every protocol is plaintext.
- **No wallet RPC, and no authentication on any listener.** None of the node's
  listeners can spend: the p2p and relay transports carry consensus data, and the
  operator surface is read-only with no wallet. Spending is local — `veltris-node
  send` — so the protection for the wallet is the data directory's filesystem
  permissions. (Clarified 2026-10-02; this line previously warned that an exposed
  RPC port exposes the wallet, which described a role that never shipped.)
- `bind_address` is `127.0.0.1` by default. Widening it is a deliberate act, and
  should be paired with a private network or a tunnel (WireGuard, SSH).
- The faucet key is public, by design.
- The wallet file is unencrypted.

For a closed group on a private network this is acceptable. For anything public
it is not.

---

## 8. Shutdown and restart

Ctrl-C, or `--blocks N` reaching its count. The order is fixed: stop the
listeners (so nothing new arrives), force-close registered sockets (so no worker
waits out a read timeout), persist the index and the wallet, then release the
data directory when the process exits.

Restart is the same command. Verified across repeated cycles: height, tip, and
explorer commitment all resume identically.

---

## 9. Known limitations

1. **No JSON-RPC and no mining pool** in any shipped binary (§6). Spending is
   local, through `veltris-node send`.
2. **Pull-based propagation, driven by a poll loop.** No push, no gossip; latency
   is one poll interval per hop.
3. **No peer discovery.** The participant list is configuration.
4. **Single-process, single-host validation.** The 2/3/5-node results are
   loopback in one process. A multi-host run is the next exercise.
5. **The miner is single-threaded** and shares the process with everything else.
6. ~~**Syncing holds the chain lock** for the whole round.~~ **Fixed in Phase
   123.** Synchronization now does every network operation with the lock
   released, and a meshed fleet converges — three meshed processes went from *two
   loop iterations in four hundred seconds, never converging* to converging in
   seconds. Any topology is usable; a star is no longer a workaround. See
   `docs/testnet/Operational-Correctness.md`.
7. ~~**One peer list serves both transports.**~~ **Fixed in Phase 123.**
   `node.toml` has a separate `relay_peers` list, and each transport dials only
   ports known to belong to it. A peer entry that pins a port pins the *block*
   port; if such a peer also runs relay on a non-default port, name it in
   `relay_peers` — `veltris-ops` and the node both report entries they could not
   route rather than dialling them anyway.
8. **Trivial difficulty.** Do not read anything about security from block times.
9. **Windows-validated only.**
10. Carried forward: no HD wallet, no wallet encryption, no vardiff in the pool,
    no payout engine, the O(n²) template-selection path from the Phase-120 audit.

---

## 10. Quick two-node bring-up

```bash
veltris-node init --dir a --wallet-encryption none
veltris-node init --dir b --wallet-encryption none

# Edit b/node.toml: p2p_port = 28454, relay_port = 28455, peers = ["127.0.0.1:28444"]

veltris-node start --dir a --mine          # terminal 1
veltris-node start --dir b --no-mine       # terminal 2

veltris-node status --dir b                # follows a's height
```
