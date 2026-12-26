# Veltris public testnet — quick start

> **Status: the public testnet runs, and nobody is there to connect to yet.**
> `veltris-public-testnet-1` has a fixed genesis and is what this build uses
> when you do not pass `--network`. It is not refused.
>
> What is missing is other people. The release carries **no seed list**
> (`public_testnet::DEFAULT_SEEDS` is deliberately empty), so a node you start
> has nobody to synchronize with until somebody gives you a peer address. That
> is requirement M-23, and it needs operators rather than code.
>
> This paragraph used to say the opposite — "not live yet", "locked until its
> genesis … is published", "`--network veltris-public-testnet-1` is refused
> with a message saying so". None of that has been true since the genesis
> ceremony: `init --network veltris-public-testnet-1` succeeds. The refusal it
> described belongs to **mainnet**, which is a different thing and is still
> refused.

Testnet VLTR has **no value**. The testnet may be reset. Never use a key or
wallet from the testnet anywhere else, and never send real money to anyone who
asks for it "for the testnet".

## 1. What you need

| | Minimum |
|---|---|
| OS | Windows 10/11 (x86-64) or Linux x86-64 (Debian 12+/Ubuntu 22.04+ tested) |
| CPU / RAM | 2 cores, 2 GB RAM |
| Disk | 2 GB free |
| Network | Outbound internet. Accepting inbound connections is optional. |

No GPU, no account, no registration.

## 2. Download and verify

From the repository's **Releases** page, download the file for your system and
its checksum file:

- Windows: `veltris-testnet-windows-x86_64.zip` and `.zip.sha256`
- Linux: `veltris-testnet-linux-x86_64.tar.gz` and `.tar.gz.sha256`

Check that the download is exactly what was published before running it — see
[Verifying-Downloads.md](Verifying-Downloads.md). If the checksums do not match,
**do not run the files**; download again or report it.

Unpack it:

```powershell
# Windows (PowerShell)
Expand-Archive .\veltris-testnet-windows-x86_64.zip -DestinationPath .
cd .\veltris-testnet-windows-x86_64
```

```bash
# Linux
tar -xzf veltris-testnet-linux-x86_64.tar.gz
cd veltris-testnet-linux-x86_64
```

The examples below use `./veltris-node`; on Windows type `.\veltris-node.exe`.

### The short way: `veltris`

The bundle also contains `veltris`, a front end that runs `veltris-node` for
you and explains each step as it goes. If you would rather not assemble the
commands below by hand:

```bash
./veltris setup      # folder, config and encrypted wallet, with the reasons
./veltris doctor     # checks your environment and says what is wrong
./veltris start      # runs the node (add --mine to mine)
./veltris status     # what it is doing
./veltris backup     # how to back the wallet up, and how to check the copy
```

It holds no wallet and no key of its own: the passphrase goes straight to
`veltris-node`, which asks for it itself. Everything it does, you can also do
with the `veltris-node` commands below — it is a convenience, not a separate
program with its own state. The rest of this page uses `veltris-node` directly,
because that is what you will want when something needs investigating.

## 3. Create your node and wallet

```bash
./veltris-node init --dir my-node --network veltris-public-testnet-1 --wallet-encryption passphrase
```

`--wallet-encryption` is required and has no default. `passphrase` (recommended)
asks you for a new passphrase twice and stores the wallet encrypted; the node
asks for it again whenever it opens the wallet. `none` stores it unencrypted,
protected only by the folder's permissions.

This creates the folder `my-node` with the node's configuration (`node.toml`)
and a wallet (`wallet.vwlt`), and prints your payout address, which starts with
`pvltr1`. The published seed nodes are written into `node.toml` for you — you do
not need to type any IP address.

**Back up `my-node/wallet.vwlt`.** It holds the keys to the coins you mine. Keep
it private; nobody, including the Veltris developers, will ever ask for it.

Check the configuration:

```bash
./veltris-node check --dir my-node
```

`node.toml is valid` means you are ready. Warnings are explained in the output.

## 4. Run the node and mine

```bash
./veltris-node start --dir my-node --mine
```

The node connects to the seeds, downloads the chain, and mines with your CPU.
Leave it running; stop it with **Ctrl-C** (it shuts down cleanly).
Without `--mine` it runs as a plain node.

**Optional — help the network by accepting connections.** By default your node
only connects out, which is enough to take part. To let others connect to you,
set `bind_address = "0.0.0.0"` under `[services]` in `my-node/node.toml` and
allow the node's two ports through your firewall/router (the ports are listed in
the launch announcement and in `node.toml`).

## 5. Check your balance

You do not need to stop the node. `status` asks the running node if there is
one and reads the files if there is not, and an encrypted wallet needs no
passphrase for it:

```bash
./veltris-node status --dir my-node
```

```
height     1234
wallet     500000000000 confirmed / 250000000000 available (stardust)
```

Amounts are in **stardust**: 1 VLTR = 100,000,000 stardust. Newly mined coins
become **available** after 100 more blocks have been mined on top of them.
`./veltris-node address --dir my-node` prints your address again, running or
not. (This page used to say both commands needed the node stopped. They do
not: measured against a running node, both answer with exit 0.)

### Showing the chain to other people

```bash
./veltris-node export-static --dir my-node --out site
```

writes `site/index.html` and `site/chain.json` — the height, the tip, what has
been issued, and the most recent blocks. Put those two files on any static host
and anyone can read them. They contain **no wallet, no address, no peer list,
no port and no path from your computer**, the page runs no scripts and fetches
nothing, and both say plainly that they are a snapshot and when it was taken.
Your machine is never reachable from the published page. Re-run it to refresh.

## 6. Send testnet VLTR

`send` talks to your **running** node, so start it in one terminal and send from
another:

```bash
./veltris-node send --dir my-node --to pvltr1... --amount 1.5
```

The default fee is the network minimum. The node prints the transaction id once
it has accepted the payment.

## 7. Report a problem

- **Bugs, crashes, sync or mining problems:** open an issue with the
  *Testnet node problem* template. Include the output of
  `./veltris-node version` and `./veltris-node check --dir my-node`.
  Never paste `wallet.vwlt` or any key.
- **Security vulnerabilities:** do **not** open a public issue. Follow
  [SECURITY.md](../../SECURITY.md).

## 8. Common problems

| You see | What it means |
|---|---|
| `network ... cannot be run yet` | You asked for **mainnet**, which has no published genesis. The public testnet is not refused. |
| `no peers and no seeds are configured` | Correct and expected: this release carries no seed list at all, for any network. Somebody has to give you a peer address, and then `peers = ["ADDRESS:PORT"]` in `node.toml`. No future release "turns seeds on" for a folder you already made. |
| height stays at 0 | With no peer configured there is nothing to synchronize from, so this is the same condition as the row above. With a peer configured, check outbound connectivity to its address and port. |
| `status` or `address` while the node runs | Both work while the node runs — they ask the running node, and an encrypted wallet needs no passphrase for them. You do **not** need to stop your node. |
| `available` is lower than `confirmed` | Recently mined coins are waiting for 100 blocks to mature. |
