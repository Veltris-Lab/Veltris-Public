# Mine VLTR

The one page a new miner needs: from a Linux x86_64 machine to a node that mines
VLTR into your own encrypted wallet, and pays from it.

---

## What this is, before you start

| | |
|---|---|
| **Network** | `veltris-public-testnet-1`, the public test network for community CPU mining |
| **Platform** | Linux x86_64. This is the initial public release; other platforms are not part of it |
| **Mining** | CPU, built into `veltris-node`. There is no supported GPU or pool miner in this release |
| **Launch** | Fair: **no premine**, **no faucet allocation**, **no creator or developer allocation**, **no privileged wallet or key**. Every coin is mined, under the same rules for everyone ([Fair-Launch-Policy](../Fair-Launch-Policy.md)) |
| **Status** | Experimental, pre-release software, without an independent external audit. This network is **not mainnet**, and running it is not a claim that the mainnet criteria are met. VLTR mined here does not carry over to any future mainnet, and a test network can be reset |

> **Before the launch announcement** this network has no genesis and no seed
> list yet, and `veltris-node` refuses it: `init --network
> veltris-public-testnet-1` says the genesis has not been published by the
> public genesis ceremony. Everything below works from the launch release on.

Requirements: any x86_64 CPU, about 100 MB of memory, a few hundred MB of disk,
and an outbound internet connection. No open ports are needed to mine.

---

## 1. Get Veltris

**From a release** (recommended). Download, into one directory, the release
archive `veltris-testnet-<version>-linux-x86_64.tar.gz`, its `SHA256SUMS.txt`,
and `SHA256SUMS.txt.minisig`, from the project's public repository releases.

**From source.** With [Rust via rustup](https://rustup.rs), in the source tree:

```bash
./scripts/build-release.sh
```

The binaries are written to `target/release/`, with `SHA256SUMS.txt`
([Reproducible-Builds](../release/Reproducible-Builds.md)).

## 2. Verify the release

Check the signature over the checksum file with the project's published public
key, then the archive against the checksum file
([Release-Authentication](../release/Release-Authentication.md)):

```bash
minisign -V -P <published public key> -m SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt
```

Both must succeed. A release that carries `SHA256SUMS.txt.UNSIGNED` instead of
a `.minisig` is **not authenticated**: the checksum proves the download is
intact, not who made it. Then unpack it and check its contents:

```bash
tar -xzf veltris-testnet-<version>-linux-x86_64.tar.gz
cd veltris-testnet-<version>-linux-x86_64
sha256sum -c SHA256SUMS.txt
./veltris-node version
```

Put `veltris-node` on your `PATH` (for example
`sudo install -m 0755 veltris-node /usr/local/bin/`), or run it as
`./veltris-node`. The examples below use `~/veltris` as the data directory.

## 3. Create your encrypted wallet

```bash
veltris-node init --dir ~/veltris --network veltris-public-testnet-1 --wallet-encryption passphrase
```

It asks for a new passphrase twice, without echo. The passphrase is never
written to disk, to the command line or to `node.toml`. Choose a long, unique
one and keep it apart from your wallet backups: **without it the wallet cannot
be opened, and nobody can recover it.**

`init` prints your **payout address** (`tvltr1…`). Mining pays it, and it is the
address you give to anyone who sends you VLTR.

## 4. Record your receiving address

```bash
veltris-node address --dir ~/veltris
```

With the node stopped it asks for the passphrase; with the node running it asks
the node instead (step 8). The address is public: writing it down is safe.

## 5. Back up the wallet

Your keys are in one file, `~/veltris/wallet.vwlt`. Copy it somewhere off this
machine:

```bash
cp ~/veltris/wallet.vwlt /path/to/backup/veltris-wallet-$(date +%F).vwlt
```

- The copy is encrypted and opens only with the same passphrase.
- One backup after `init` is enough: change from your payments comes back to the
  same key. Balances are not stored in the file; they are rebuilt from the chain.
- Do not back up `wallet.vwlt.lock` or the `chain/` directory; neither is data
  you can lose.
- Never send the wallet file or your passphrase to anyone, for any reason.

More: [Node-Operator-Guide §6](Node-Operator-Guide.md#6-wallet-and-backup).

## 6. Start the node and mine

Check the configuration, then start with mining on:

```bash
veltris-node check --dir ~/veltris
veltris-node start --dir ~/veltris --mine
```

`start` asks for the passphrase, opens the wallet, connects to the network's
seed nodes, synchronizes, and mines on one CPU core. Leave it running in that
terminal; the next steps use a second one.

## 7. Check that you are connected

The node's log says so. While it synchronizes you see lines like

```
sync    height 1234 (+50)
```

and every 30 seconds a heartbeat with the height, peers and mined count:

```
status  height 1290  peers 3  connections 0  mempool 0  mined 0
```

A height that keeps rising is a connected node. `warn    synchronization is
failing` means no peer answered: check the machine's outbound connection.
`connections` counts peers that connected **to you**; behind a home router it
stays 0, and that is fine for mining. To also serve other nodes, set
`bind_address = "0.0.0.0"` in `node.toml` and open TCP ports 29444 and 29445
inbound ([Node-Operator-Guide §4](Node-Operator-Guide.md#4-configuration)).

## 8. Your address and balance while it runs

In a second terminal, as the same user:

```bash
veltris-node address --dir ~/veltris
veltris-node status  --dir ~/veltris
```

Neither asks for the passphrase while the node runs: the running node answers.
`status` shows

```
wallet     30000000000 confirmed / 0 available (stardust)
```

Amounts are in stardust: **1 VLTR = 100,000,000 stardust**. Each block you mine
pays 100 VLTR (10,000,000,000 stardust) plus its fees.

## 9. Why your new coins are not spendable yet

A block reward is **confirmed** at once but becomes **available** only after
**100 more blocks** — about four hours at the network's 150-second target. This
coinbase maturity protects everyone from rewards that a chain reorganization
would undo. "Confirmed but not available" is the normal state of fresh
rewards, not a fault.

## 10. Stop, restart, reboot

- **Stop:** press `Ctrl-C` in the node's terminal. It finishes the round, saves,
  and prints `stopped cleanly`.
- **Restart:** run the same `start` command again. It resumes where it stopped.
- **Reboot:** a node started by hand stops with the machine; start it again
  afterwards. Running it as a service that starts by itself, unlocking the
  wallet from a systemd credential, is in
  [Deployment-Guide](Deployment-Guide.md); the service profiles for the public
  network ship with the launch release.

Never delete the data directory's lock files to "fix" a start: if a start says
the directory is in use, a node is already running
([Troubleshooting §1.4](Troubleshooting.md#14-something-already-owns-the-data-directory)).

## 11. Send VLTR

With the node running, from the second terminal:

```bash
veltris-node send --dir ~/veltris --to tvltr1… --amount 1.5
```

The running node signs and submits the payment; the command prints the
transaction id, the fee and your change, and returns once the payment is in the
node's mempool and offered to its peers. It is final once it is mined. The fee
defaults to the network minimum for the transaction's size; `--fee <VLTR>` sets
one explicitly. Only **available** coins can be spent (step 9). Exit status: 0
submitted, 1 refused (the message says why, and nothing was spent), 2 still
queued when `--wait` ran out.

## 12. When something goes wrong

- [Troubleshooting](Troubleshooting.md) — symptoms, causes and fixes.
- [CLI-Reference](CLI-Reference.md) — every command and option.
- [Node-Operator-Guide](Node-Operator-Guide.md) — configuration, logging, upgrades.
- [Public-Testnet-Guide](Public-Testnet-Guide.md) — what this network is and is not.
- [KNOWN-LIMITATIONS](../../KNOWN-LIMITATIONS.md) — what is not done yet.
- **Security problems:** report them privately as described in
  [SECURITY.md](../../SECURITY.md), never in a public issue. Nobody from the
  project will ever ask for your wallet file or passphrase.
