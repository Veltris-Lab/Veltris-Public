# Veltris public testnet — quick start

> **Status: not live yet.** The public testnet (`veltris-public-testnet-1`) is
> locked until its genesis, ports and seed nodes are published. Until the launch
> announcement, `--network veltris-public-testnet-1` is refused with a message
> saying so. Everything below is the exact procedure for launch day; the same
> commands without `--network` already work on the private testnet.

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

Stop the node first (Ctrl-C), then:

```bash
./veltris-node status --dir my-node
```

```
height     1234
wallet     500000000000 confirmed / 250000000000 available (stardust)
```

Amounts are in **stardust**: 1 VLTR = 100,000,000 stardust. Newly mined coins
become **available** after 100 more blocks have been mined on top of them.
`./veltris-node address --dir my-node` prints your address again (node stopped).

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
| `network ... cannot be run yet` | The public testnet has not launched; wait for the announcement. |
| `no peers and no seeds are configured` | This build has no published seeds for your network. Install the release from the launch announcement; its seeds are used automatically, even for a folder created earlier. |
| height stays at 0 | Your node cannot reach the seeds: check your internet connection and firewall for outbound connections. |
| `status` or `address` fails while the node runs | Stop the node first; these commands open the wallet, which the running node holds. |
| `available` is lower than `confirmed` | Recently mined coins are waiting for 100 blocks to mature. |
