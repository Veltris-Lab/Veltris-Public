# Public-testnet configurations — DRAFT

## Joining

`node.community.toml` is what somebody **joining** the public testnet runs: the
community role on `veltris-public-testnet-1`. It exists because every profile
`install-node` selects by name — community, seed, miner — names
`veltris-private-testnet-1`, from before the public testnet became this build's
default network, so a participant following the documented install had no
configuration for the network the build actually runs. Applied explicitly; no
named profile was changed.

```
# Linux
./install-node.sh --binary ./veltris-node --wallet-encryption none \
    --network veltris-public-testnet-1 \
    --config ./deploy/public-testnet/node.community.toml

# Windows
.\install-node.ps1 -Dir C:\veltris\node -WalletEncryption none `
    -Config .\deploy\public-testnet\node.community.toml
```

**Its `peers` list is empty, and a node installed from it will not synchronize
with anyone.** That is the accurate state, not an omission — see below.

## Running a seed

`seed-1.toml`, `seed-2.toml` and `seed-3.toml` are the configurations for the
three public-testnet seed nodes. They are **drafts**:

- the ports (29444 / 29445 / 29446) were approved on 2026-10-14;
- the peer addresses are reserved documentation IPs (192.0.2.11, 198.51.100.12,
  203.0.113.13) that reach nobody and must be replaced with the real seeds.

Each file is `deploy/testnet/config/node.seed.toml` with only the network, the
ports and the seed mesh changed. Deployment steps and hosting requirements:
[docs/release/Public-Testnet-Seed-Deployment.md](../../docs/release/Public-Testnet-Seed-Deployment.md).

## What is not in place

**There is no published, authenticated bootstrap address.** The seed files carry
documentation IPs, `DEFAULT_SEEDS` is empty by design, and the authenticated
address list is mainnet criterion M-23, which is not satisfied. An empty seed
list is not working participant connectivity; a node installed from any file
here follows nothing until a reachable seed is published.

## A correction to this file

Until 2027-01-02 this README also said:

> `veltris-node` refuses `veltris-public-testnet-1` until the launch lock is
> lifted, so none of this can be activated by accident.

**That is no longer true, and the drafts above rested on it.**
`public_testnet::LAUNCH_LOCKED` is `false` in this build, so
`veltris-public-testnet-1` is a network the node will initialize and run. Both
hosted bundle jobs in run 53202499827 confirmed it: `init --network
veltris-public-testnet-1` succeeded on Linux and on Windows, and the Linux job
installed `seed-1.toml` and started the node under systemd.

What still cannot happen by accident is a **mainnet** launch:
`mainnet_launchable` is `false` and `--network mainnet` is refused. The public
testnet is a different gate, and it is open. Treat the documentation addresses
in the seed files as the only thing standing between these drafts and a running
network, because they are.
