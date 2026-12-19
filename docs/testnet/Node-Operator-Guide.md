# Node operator guide

**Phase 125.** Everything needed to install, run, maintain, and troubleshoot a
Veltris testnet node. It assumes you have never seen Veltris before.

Every command here was run against the build this document ships with, and every
sample output is real. If your output differs from what is shown, that is worth
investigating rather than ignoring.

- New to the network entirely? Start with
  [Public-Testnet-Guide.md](Public-Testnet-Guide.md).
- Building from source? [Reproducible-Builds.md](../release/Reproducible-Builds.md).

---

## 1. What you are running

Three binaries:

| binary | what it is |
|---|---|
| `veltris-node` | the node: serves peers, synchronizes, optionally mines, holds a wallet |
| `veltris-ops` | the operational tooling: local clusters, soak tests, benchmarks, fault injection |
| `veltris-faucet` | a node that hands out test coins — [Faucet-Operations.md](Faucet-Operations.md) |

Each answers `version`, which is the first question of an upgrade and the last
of a rollback.

A node keeps everything in **one data directory**. Nothing lives outside it, and
nothing is written to a system-wide location:

```
veltris-testnet/
  node.toml          your configuration
  wallet.vwlt        your keys              <-- back this up
  wallet.vwlt.lock   single-writer lock     <-- not data; do not back up
  chain/             blocks and headers
  explorer.vexi      the index (a cache; safe to delete)
```

The two lock files -- `wallet.vwlt.lock` and `chain/<network>/.frozen-lock` --
are **permanent fixtures, not transient markers**. The lock itself is held by the
operating system on the open handle, so it is released the moment the process
ends, however it ends; the files stay behind and mean nothing on their own.
Leave them alone, and leave them out of backups: restoring one changes nothing,
and deleting one under a running node is the one thing that can produce two
writers on a single directory. See [Troubleshooting.md](Troubleshooting.md) §1.4.

---

## 2. Installation

### From a release bundle

1. Unpack it.
2. Verify the checksums against `SHA256SUMS.txt`:

   ```bash
   sha256sum -c SHA256SUMS.txt
   ```

3. Put the `.exe` files somewhere on your `PATH`, or run them by path.

There is no installer and no registry key: deleting the directory uninstalls it.

**Running one unattended is a separate, deliberate step.** Phase 126 added
scripted install, service registration, firewall rules, health checks, and an
upgrade with an automatic rollback — see
[Deployment-Guide.md](Deployment-Guide.md) and
[`deploy/testnet/`](../../deploy/testnet/). This guide covers running a node by
hand, which is still the right way to meet one.

### From source

```bash
./scripts/build-release.sh          # Linux
./scripts/build-release.ps1         # Windows
```

Requires the toolchain in `rust-toolchain.toml` (rustup installs it), and on
Windows the MSVC Build Tools. The binaries land in `target/release/`, with
`SHA256SUMS.txt`; the script refuses binaries that name the machine or account
that built them ([Reproducible-Builds.md](../release/Reproducible-Builds.md)).

---

## 3. First startup

### 3.1 Create the data directory

```bash
veltris-node init --dir ./my-node --wallet-encryption none
```

```
initialized ./my-node
network        veltris-private-testnet-1
wallet         encryption none
payout address tvltr1qrdwkqtry7ej78unkjpmmk5adkyasfcxncn2q8402k3v0luegwu4hketf4qs
config         ./my-node\node.toml

Next: veltris-node start --dir ./my-node
```

This creates `node.toml`, creates a wallet with one fresh key, and points mining
at that key. It is **safe to re-run** — a second run reports what is already
there and changes nothing.

`--wallet-encryption` is required for a new directory, and there is no default:
`none` is a plaintext wallet, recorded in `node.toml` as `[wallet] encryption =
"none"`. `passphrase` (an encrypted wallet) records `encryption = "passphrase"`
and creates the wallet encrypted from the start — no plaintext wallet is ever
written first. `start`, `status` and `address` never create a directory; only
`init` does.

**The passphrase.** Commands that open an encrypted wallet — `init`, `start`,
`status`, `address` — take it from exactly one source:

1. `--passphrase-fd <N>`: read from inherited descriptor `N` (`0` = stdin) to
   end of file, e.g. from a password manager's output. One trailing line
   ending (`\n` or `\r\n`) is removed; nothing else is.
2. The systemd credential `veltris-wallet-passphrase`, when
   `$CREDENTIALS_DIRECTORY` is set (the shipped unit has
   `ImportCredential=veltris-wallet-passphrase`). If the variable is set and the
   credential is missing, the command is refused; a service is never prompted.
   Giving both this and `--passphrase-fd` is refused.
3. Otherwise, a prompt with echo off, only when stdin is a terminal. A new
   passphrase is asked for twice.

With none of these, the command is refused at once. A passphrase is never taken
as an argument, from an environment variable, or from `node.toml`, and is never
logged. A new passphrase is 12 to 1,024 bytes; unlocking accepts 1 to 1,024.
Longer input is refused, never cut. A wrong passphrase and a modified wallet file
are refused alike, and nothing is changed. A passphrase supplied for a plaintext
wallet is refused rather than ignored. `check`, `send` and `genesis` never need
one. Use a long, unique, generated passphrase, kept apart from wallet backups:
there is no recovery without it. Windows has no passphrase source yet (OPEN-6).

**Storing it for the service.** The unit's `ImportCredential=` line only
*imports* the credential at start, from systemd's credential stores into
`$CREDENTIALS_DIRECTORY` (a path, not the passphrase). Importing is not
encryption: the credential is encrypted at rest only if you stored it that way.
Store it encrypted with the host key, typed at a no-echo prompt:

```bash
sudo install -d -m 0700 /etc/credstore.encrypted
systemd-ask-password -n "Wallet passphrase:" | sudo systemd-creds encrypt \
    --with-key=host --name=veltris-wallet-passphrase \
    - /etc/credstore.encrypted/veltris-wallet-passphrase
```

`--with-key=host` matters: the default also binds to a TPM2 where one exists,
and TPM2-sealed credentials are not a validated path with this unit. A root-only
plain file in `/etc/credstore/` is imported too, but is not encrypted at rest.
Either way, root on the host can read the passphrase; what this protects is
`wallet.vwlt` and every copy taken off the host.

### 3.2 Check what you have before starting anything

```bash
veltris-node check --dir ./my-node
```

```
config    ./my-node\node.toml
network   veltris-private-testnet-1
listeners blocks + relay on 127.0.0.1
peers     0 for blocks, 0 for relay
mining    off
hardening enabled

warning   bind_address is loopback, so no other host can reach this node. Set it
          to 0.0.0.0 (and open the ports) to accept peers.
warning   no peers and no seeds are configured, so this node will not
          synchronize with anyone. Add at least one under `peers`.

node.toml is valid. 2 warning(s) above - none of them stops a node.
```

`check` opens nothing, binds nothing, and touches no wallet. Run it after every
edit, and before every maintenance window.

Those two warnings are correct for a fresh install: out of the box a node talks
to nobody. §4 fixes both.

### 3.3 Start it

```bash
veltris-node start --dir ./my-node
```

```
veltris-node - veltris-private-testnet-1
genesis   00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df
chain     height 0 tip 00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df
index     height 0
wallet    0 confirmed / 0 available (stardust)
listening 0.0.0.0:28444
listening 0.0.0.0:28445
peers     1 for blocks, 1 for relay
hardening enabled
mining    off
(press Ctrl-C to stop)
2026-07-29 01:30:48Z  sync    height 652 (+652)
2026-07-29 01:30:49Z  status  height 652  peers 1  connections 0  mempool 0  mined 0
```

The banner answers "did it keep my chain?" before anything else happens. Then:

| line | when |
|---|---|
| `sync` | the chain advanced, with how far and whether it reorganized |
| `mined` | this node found a block |
| `status` | heartbeat: 5 s after start, then every 30 s |
| `warn` | synchronization has failed three rounds running (said once, not per round) |
| `error` | mining stopped |

Stop with **Ctrl-C**. Shutdown is bounded and says what it did:

```
stopping...
stopped   2 listener(s), 0 socket(s) closed, 34ms
stopped cleanly
```

---

## 4. Configuration

`node.toml` is the whole of it. There is no hidden tuning and no environment
variable that changes behaviour.

### The two fields that matter first

```toml
# Who can reach you. 127.0.0.1 accepts nobody from the network.
[services]
bind_address = "0.0.0.0"

# Who you talk to. Without at least one, you synchronize with nobody.
peers = ["203.0.113.4"]
```

A peer entry is either a **bare host** (`203.0.113.4`), which means "this node's
own default ports", or an explicit **`host:port`**. The two forms are not
interchangeable — see §4.3.

### 4.1 Every field

| field | default | meaning |
|---|---|---|
| `network` | `veltris-private-testnet-1` | which network this directory belongs to. Changing it is refused; start a new directory instead. |
| `data_dir` | the directory you passed | where everything lives |
| `peers` | `[]` | block/header peers |
| `relay_peers` | `[]` | transaction-relay peers, when they differ from `peers` (§4.3) |
| `seeds` | `[]` | peers contacted first on startup |
| `log_level` | `info` | `error`, `warn`, `info`, or `debug` |
| `services.p2p_enabled` | `true` | serve headers and block bodies |
| `services.p2p_port` | `28444` | port for that |
| `services.relay_enabled` | `true` | serve transaction relay |
| `services.relay_port` | `28445` | port for that |
| `services.bind_address` | `127.0.0.1` | which interface to listen on |
| `services.explorer_enabled` | `true` | maintain the index |
| `services.observe_enabled` | `false` | serve the read-only operator surface (§5.1) |
| `services.observe_port` | `28446` | port for that |
| `services.observe_bind` | `127.0.0.1` | which interface it listens on — **separate from `bind_address` on purpose** |
| `mining.enabled` | `false` | mine while running |
| `mining.payout_address` | your first key | where the coinbase pays |
| `mining.max_hashes_per_round` | `200000` | nonces per round before checking for new work |
| `mining.coinbase_tag` | `veltris-node/1` | up to 24 bytes stamped into blocks you mine |
| `hardening.enabled` | `true` | connection bounds. Off means *widened*, never removed. |
| `hardening.max_connections` | `128` | simultaneous inbound, per listener |
| `hardening.max_connections_per_ip` | `8` | simultaneous inbound, per address |
| `hardening.accept_burst` / `accepts_per_sec` | `64` / `32` | accept throttle |
| `hardening.request_burst` / `requests_per_sec` | `240` / `60` | per-address request rate |
| `hardening.idle_timeout_secs` | `300` | how long a connection may be silent |
| `hardening.handshake_timeout_secs` | `30` | how long a handshake may take |
| `hardening.ban_threshold` | `100` | misbehaviour score that earns a temporary ban |
| `hardening.ban_duration_secs` | `600` | how long that ban lasts |
| `hardening.max_tracked_peers` | `1024` | peers kept for scoring |

### 4.2 Configuration errors are explicit

Every mistake below is caught **at load**, before anything opens:

| what you did | what you get |
|---|---|
| misspelled a key | ``unknown field `p2pport`, expected one of `p2p_enabled`, `p2p_port`, …`` |
| deleted a key | ``missing field `log_level` `` |
| `bind_address = "not an address"` | ``bind_address` is `not an address`, but it must be an IP address this host owns — `127.0.0.1` for local only, `0.0.0.0` to accept peers from the network`` |
| `log_level = "chatty"` | ``log_level` is `chatty`, but it must be one of `error`, `warn`, `info`, `debug`` |
| a peer that is not an address | ``peers` contains `not a host:::`, which is not an address. Use `host:port` …`` |
| a `coinbase_tag` over 24 bytes | ``coinbase_tag` … must be at most 24 bytes`` (refused, not silently truncated) |
| a config for another network | names both networks and tells you to start a new directory |

### 4.3 Two transports, two lists

A node speaks two protocols on two ports: blocks on `p2p_port`, transaction
relay on `relay_port`. **An address is only dialled on a transport when its port
is known to belong to that transport.**

- A bare IPv4 address in `peers` reaches both, on this node's own default
  ports. This is the ordinary case, and the form the published seed list uses.
- Entries are IP addresses. A hostname is refused when the configuration loads.
  A bare IPv6 address is refused too (anything containing `:` is read as already
  carrying a port): write `"[2001:db8::4]:28444"` and name its relay address in
  `relay_peers`.
- An entry that pins a port pins the **block** port. It is not dialled for
  relay, because sending relay frames to a block listener is a protocol error
  that gets you scored as misbehaving.
- If such a peer also runs relay on a non-default port, name it in
  `relay_peers`.

`check` tells you when this applies:

```
warning   1 peer entry/entries pin a port, so they are dialled for blocks but
          not for transaction relay. Add their relay address under `relay_peers`.
```

### 4.4 Upgrading a configuration

Configurations from earlier builds load unchanged: fields added later have
defaults. Unknown fields are *refused*, so if you downgrade a node after adding
a newer field, remove that field first.

---

## 5. Mining

```bash
veltris-node start --dir ./my-node --mine
```

or set `mining.enabled = true`. Coinbase output goes to `mining.payout_address`;
`veltris-node address --dir ./my-node` prints this node's own.

Coinbase outputs are **not spendable immediately** — they mature after the
coinbase maturity window. A freshly mined balance shows as confirmed but not
available; that is correct, not a bug.

A mining node serves its peers normally. That was not true before Phase 125: a
mining round used to hold the chain lock for its whole duration, grind included,
so a follower pointed at a continuously mining node synchronized **0 blocks in
32 seconds**. The grind now happens with the lock released, and the same test
gives a follower that catches up immediately and then keeps pace. See
[Mining-Concurrency.md](Mining-Concurrency.md).

---

## 5.1 Watching a node — the operator surface

Off by default. Turn it on when something will actually read it:

```toml
[services]
observe_enabled = true
observe_port = 28446
observe_bind = "127.0.0.1"
```

Three read-only endpoints:

| | |
|---|---|
| `GET /health` | `200` with `{"status":"ok"}` while the node can be read; **`503`** when it cannot. This is the one to point a watchdog at. |
| `GET /status` | height, tip, issuance, mempool size, configured peers, live peer connections, uptime, bound listener addresses |
| `GET /metrics` | the same numbers in Prometheus text format, with `HELP` and `TYPE` on every series |

```bash
curl -s http://127.0.0.1:28446/status
curl -s http://127.0.0.1:28446/metrics
```

**It is read-only, and structurally so.** There is no endpoint that spends,
signs, imports a key, or stops the node — not disabled, *absent*. The surface
cannot reach the wallet at all, so it does not report your balance either; that
is deliberate, and it is why this is safer to expose than a JSON-RPC port would
be. Your balance and address come from `veltris-node status` and
`veltris-node address`, which ask the running node through its data directory
(local only, as the account that runs it).

**`observe_bind` is separate from `bind_address` on purpose.** Setting
`bind_address = "0.0.0.0"` to accept peers must not also publish your monitoring
to the same audience. If you need to scrape a remote node, prefer an SSH tunnel:

```bash
ssh -N -L 28446:127.0.0.1:28446 operator@your-node
```

`check` warns if you bind it somewhere other than loopback. That is a warning,
not a refusal — a private monitoring interface is a legitimate choice.

---

## 6. Wallet and backup

The wallet is `wallet.vwlt` inside the data directory. It holds your keys.

**Back it up.** Copy the file somewhere safe:

```bash
cp ./my-node/wallet.vwlt ./backups/wallet-$(date +%F).vwlt
```

- Back up **after** creating the directory and **after** adding any key.
- The wallet's *state* (balances, history) is never stored — it is re-derived
  from the chain on every start, so a stale copy cannot contradict consensus.
  Only the keys matter.
- The chain and the index are **not** worth backing up: the chain re-downloads
  and the index rebuilds.
- Restore by putting the file back in the data directory before starting.
- For an **encrypted** wallet the copy is encrypted too, and opens only with
  the same passphrase.

### 6.1 Encrypting an existing plaintext wallet

Nothing encrypts a wallet automatically. With the node **stopped**, run, as
the account that owns the data directory:

```bash
sudo -u veltris veltris-node wallet encrypt --dir /var/lib/veltris
```

1. It explains, and then writes, a **plaintext backup** of the wallet first —
   `wallet.vwlt.plaintext-backup-<UTC time>` beside the wallet, or a new path
   you give with `--plaintext-backup PATH` (for example on removable media).
   At a terminal you must type `write plaintext backup` to continue; without a
   terminal, pass `--acknowledge-plaintext-backup`.
2. It asks for the new passphrase twice (12 to 1,024 bytes), or takes it from
   `--passphrase-fd` or the systemd credential.
3. It encrypts the wallet, checks the result before and after putting it in
   place, and sets `[wallet] encryption = "passphrase"` in `node.toml` —
   changing only that value, so your comments and layout stay.

Then store the passphrase for the service (§3.1) and start the node.

**The backup is the risk you are accepting.** It holds every key unencrypted,
exactly as sensitive as the wallet was. Veltris never deletes it and cannot
securely erase it: deleting a file does not remove copies on SSDs, journaling
or copy-on-write filesystems, snapshots or backups. Every earlier copy of the
plaintext wallet stays plaintext. Move the backup offline or destroy it under
your own policy. If plaintext keys may already have been exposed, encrypting
does not help: create new keys and move the funds. `verify-deployment.sh`
warns while a plaintext backup is in the data directory.

**If it is interrupted** after the wallet was encrypted but before `node.toml`
was updated, the node refuses to start. Run `wallet encrypt` again: it unlocks
the wallet with the new passphrase and finishes, without another backup. If it
reports that the encrypted wallet did **not** verify, do not delete the
backup; restoring it (as `wallet.vwlt`, with `encryption = "none"`) is the
manual emergency path, and it means plaintext keys again.

Windows has no passphrase source yet (OPEN-6), so `wallet encrypt` and
`wallet decrypt` are refused there.

### 6.2 Turning an encrypted wallet back into plaintext

This is deliberate and two-step, and nothing does it for you. With the node
**stopped**:

1. Record the decision: set `[wallet] encryption = "none"` in `node.toml`
   yourself. The node now refuses to start (the wallet is still encrypted).
2. Run, as the account that owns the data directory:

   ```bash
   sudo -u veltris veltris-node wallet decrypt --dir /var/lib/veltris --write-plaintext
   ```

   `--write-plaintext` is required every time; at a terminal you also type
   `write plaintext wallet`. It asks for the wallet's current passphrase (or
   takes it from `--passphrase-fd` or the systemd credential).

It first keeps the encrypted wallet, unchanged, as
`wallet.vwlt.encrypted-backup-<UTC time>` (it still opens with the same
passphrase), then writes `wallet.vwlt` as plaintext, checking it before and
after putting it in place. `node.toml` is not touched.

**What you are accepting:** `wallet.vwlt` then holds every private key
unencrypted, and anyone who obtains it may be able to spend your funds. Its
0600 permissions are access control, not encryption. Encrypted copies made
earlier stay encrypted, but snapshots and backups taken from now on may contain
the plaintext keys, and Veltris cannot securely erase any copy. If the command
is killed while writing, a private plaintext temp (`wallet.vwlt.tmp`) may be
left until the next save removes it. If it reports that the final check
failed, nothing is restored automatically: recover from the encrypted backup.

To roll back to a binary from before wallet encryption, run `wallet decrypt`
with the current binary first (or restore a plaintext backup); an older binary
refuses an encrypted wallet.

---

## 7. Logging

Output goes to stdout and stderr. Redirect it if you want a file:

```bash
veltris-node start --dir ./my-node > node.log 2>&1
```

`log_level` accepts `error`, `warn`, `info`, `debug`. Timestamps are UTC.

Log lines never contain private keys, and never contain a filesystem path.

---

## 8. Shutdown

**Ctrl-C.** The node stops its listeners, waits (bounded, 5 s) for in-flight
requests to finish, persists the index and the wallet, and releases the data
directory. It reports what it did.

If it reports `warning   a worker still held the chain at the deadline`, the
data directory may not be free yet — wait a moment before restarting.

Killing the process instead loses nothing that was already durable: the chain is
written as it goes, and the index rebuilds. You lose only the index's progress.

---

## 9. Upgrades

1. Stop the node (Ctrl-C, wait for `stopped cleanly`).
2. Back up `wallet.vwlt`.
3. Replace the binaries.
4. `veltris-node check --dir ./my-node` — catches a configuration the new build
   will not accept, before you start it.
5. Start it.

The data directory carries over. If a release requires a fresh directory, its
notes will say so explicitly.

---

## 10. Troubleshooting

| symptom | cause and fix |
|---|---|
| `could not bind p2p listener` | another process holds the port, or `bind_address` is not an address this host owns. Check with `netstat -ano \| findstr 28444`. |
| `the chain in this data directory could not be opened` | another node is already running on it. One process per data directory. |
| Node starts, nothing happens | no peers. `check` says so. |
| `synchronization is failing` | the peer is unreachable — down, firewalled, or bound to loopback. Confirm with `telnet <host> 28444`. A peer that is mining is *not* a cause; see §5. |
| Follower never advances | its peer is unreachable. Check the firewall, the port, and that the peer's `bind_address` is not loopback. |
| Transactions never relay | your peer entries pin block ports. Add `relay_peers` (§4.3). |
| `no node.toml in …` | run `init` first. |
| Index looks wrong | stop, delete `explorer.vexi`, start. It rebuilds. |
| Wallet balance is 0 after mining | coinbase maturity (§5). |
| Peer bans you | your node sent malformed frames — usually the transport mix-up in §4.3. |

### Getting diagnostics

```bash
veltris-node status --dir ./my-node    # state and wallet balance; asks the node if it runs
veltris-node check  --dir ./my-node    # configuration, without opening anything
veltris-ops metrics                    # what this host can measure, and how
```

---

## 11. Related

- [CLI-Reference.md](CLI-Reference.md) — every command and flag, generated from the binaries
- [Troubleshooting.md](Troubleshooting.md) — symptoms, exact messages, and what each one means
- [Runbooks.md](Runbooks.md) — procedures for when something is already wrong
- [Public-Testnet-Guide.md](Public-Testnet-Guide.md) — joining, and what this network is
- [Public-Testnet-Architecture.md](Public-Testnet-Architecture.md) — how a full deployment fits together
- [Operational-Correctness.md](Operational-Correctness.md) — the defects fixed in Phase 123
- [Operational-Validation.md](Operational-Validation.md) — `veltris-ops` in detail
- [Reproducible-Builds.md](../release/Reproducible-Builds.md) — building it yourself
