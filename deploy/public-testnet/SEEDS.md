# Public-testnet seed list

The addresses a new node dials to find the network. Veltris has no automatic
peer discovery at launch, so this list is the only way in.

**Status: no verified volunteer nodes yet.** The table below is empty, and that
is accurate rather than pending-looking. Until it has at least one entry, the
public testnet cannot be joined by anyone.

## Verified reachable nodes

| Address | Operator (handle) | Hosting | Verified by | Date |
|---|---|---|---|---|
| *(none yet)* | | | | |

## Using this list

Put the addresses into your `node.toml`:

```toml
seeds = ["203.0.113.10:29444"]
```

`NodeConfig::all_peers` merges these with any seeds compiled into the binary,
so this file can change **without a new release**. Pull the latest list when a
node cannot connect.

These are starting points, not authorities. Your node validates every block it
receives against the same consensus rules regardless of which peer sent it. A
stale or hostile entry costs you a failed connection attempt and nothing more --
it cannot make your node accept an invalid chain, and it cannot censor a valid
one.

## Adding your node

Open a pull request adding one row. Before you do:

1. Your host must accept **inbound** TCP on the public-testnet port. A node
   behind NAT with no forwarded port still works fine as a participant -- it
   just cannot serve as a seed.
2. Someone other than you must confirm they can connect **from outside your
   network**. Self-testing from the same LAN proves nothing.
3. Record who verified it and when.

Do not buy hosting to do this. Use a host you already have and are authorised
to use this way. If you are considering forwarding a port on a home connection,
understand first that this publishes your home IP address to everyone who reads
this file.

## Removing your node

Open a pull request deleting your row, or ask anyone to. Leaving a dead address
in the list wastes other people's connection attempts, which is the only real
harm a seed entry can do.

## What operating a seed does and does not mean

- It does **not** give you consensus power. You cannot mint, reorder, or censor.
- It is **not** rewarded. Mining pays; seeding does not.
- It is **not** a commitment. Stop whenever you like; just say so.
- It **does** publish your address, and it **does** mean strangers connect to
  your machine. Decide accordingly.
