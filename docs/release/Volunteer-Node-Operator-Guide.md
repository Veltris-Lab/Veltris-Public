# Volunteer node operator guide -- Veltris public testnet

For people who want to run a Veltris node, hold a wallet, and mine. Nothing
here costs money, and nothing here asks you to trust the author: every command
is one you run, and every block your node accepts it validated itself.

Testnet coins have **no value** and are not exchangeable for anything. Nobody
should ever ask you to buy them.

## 0. Two ways to take part

| | **Participant** (most people) | **Reachable node** (a few people) |
|---|---|---|
| Public IP needed | no | yes |
| Router change needed | no | yes, one port |
| Can sync, mine, spend | yes | yes |
| Helps others find the network | no | **yes** |

Start as a participant. Only become a reachable node if you already have a host
with a public address -- a VPS you already pay for, a university or workplace
machine you are **authorised** to use this way, or a home connection where you
accept the exposure. Do not buy anything to do this, and do not open a home
port unless you understand what you are exposing.

## 1. Get the software

Download the release bundle and verify it before running it:

```
sha256sum -c SHA256SUMS
```

Every file must say `OK`. If a signature file is published, verify that too --
see `Verifying-Downloads.md`. If signatures are not yet published, the release
notes will say so plainly; checksums alone protect against corruption, not
against a substituted download.

## 2. Create your node and wallet

```
./veltris-node init --dir my-node --network veltris-public-testnet-1
```

This creates the data directory, a configuration file, and a wallet
(`wallet.vwlt`), and prints your payout address, which starts with `pvltr1`.

**Back up `my-node/wallet.vwlt` now.** It holds the keys to any coins you mine.
Copy it somewhere off this machine. Nobody can recover it for you, and no
support channel will ever ask you to send it -- anyone who does is stealing.

Check the configuration before starting:

```
./veltris-node check --dir my-node
```

## 3. Tell your node where the network is

Veltris has no automatic peer discovery yet, so your node needs at least one
address to dial. Take the current list from the repository seed list and put it
in `my-node/node.toml`:

```toml
seeds = ["203.0.113.10:29444"]
```

You can list several. They are starting points only: once connected, your node
validates everything itself, so a stale or hostile entry costs you a failed
connection and nothing more.

## 4. Run and mine

```
./veltris-node start --dir my-node --mine
```

Your node connects out, downloads the chain, and mines with your CPU. Without
`--mine` it runs as a plain node. You do **not** need a public IP, a forwarded
port, or a static address: your node opens the connections, and it publishes
your transactions and any block you mine back over those same connections.

Check on it from another terminal, with the node running:

```
./veltris-node status --dir my-node
```

Amounts are in **stardust**: 1 VLTR = 100,000,000 stardust. Newly mined coins
become spendable after 100 further blocks.

## 5. Spending

```
./veltris-node send --dir my-node --to pvltr1... --amount 1.5
```

Stop the node before running `address` or `status` if it complains: those
commands open the wallet, and the running node holds it.

## 6. Running a reachable node (optional, and only if it is yours to do)

A reachable node is how new participants find the network. You need a host that
accepts inbound TCP on the public-testnet port.

1. Open the port in the host firewall. On Debian with the shipped config:
   `sudo nft -f veltris-nftables-public.conf` -- read it first.
2. If the host is behind a router you control, forward that port. **Only do
   this on a connection you are willing to expose.** It publishes your IP
   address to everyone who uses the list.
3. Start the node normally. Confirm from **outside** your own network that the
   port answers -- ask another volunteer to connect, not just yourself.
4. Submit your address to the seed list by pull request, with a note of who
   operates it and roughly where it is hosted.

You can stop at any time. Tell the list so your address is removed; a dead seed
wastes other people's connection attempts.

## 7. What you are and are not taking on

- You are **not** a validator in a permissioned sense. There is no stake, no
  registration, no reward for running a seed. Mining pays; seeding does not.
- Being on the seed list gives you **no power** over consensus. You cannot
  censor a valid chain or mint anything.
- Your node validates independently. If a peer sends an invalid block, your
  node rejects it regardless of who the peer is.
- Keep the software updated. A testnet is where bugs are expected to surface.

## 8. Security basics

- Back up `wallet.vwlt`; it is the only copy of your keys.
- Never paste a wallet file, a private key or a passphrase into a chat, an
  issue, or a web page. No maintainer will ever ask.
- Run the node under an ordinary user account, not root.
- Testnet coins are worthless by design. Treat any offer to buy them as fraud.

## 9. Getting help

Report problems through the repository issue template. Include
`./veltris-node version` and the output of `./veltris-node check --dir my-node`.
Never include your wallet file or any key material.
