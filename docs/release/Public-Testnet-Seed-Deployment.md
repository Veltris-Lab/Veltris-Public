# Public-testnet seed nodes — deployment and hosting requirements

> **Draft.** The ports (29444 / 29445 / 29446) were approved on 2026-10-14; the
> seed addresses are not yet known. The three configurations in
> [`deploy/public-testnet/`](../../deploy/public-testnet/) carry the approved ports
> and placeholder addresses, and the node refuses `veltris-public-testnet-1`
> while the launch lock holds.

## What a seed is

A seed is an ordinary `veltris-node` whose IPv4 address is compiled into the
public-testnet profile. A new node copies the seed list into its `node.toml` at
`init`, then connects to every seed. There is no peer exchange in the current
protocol: **nodes learn peers only from the seed list and their own `peers`**,
so the seeds are the network's front door and its only one.

Seeds hold no special key and have no authority over consensus. A seed that
lies can only fail to serve; every block it sends is validated by the joiner.

## Topology

- **Three seeds**, run by at least two different people, in at least two
  different providers/regions, so one outage or one operator cannot take the
  front door away (Static-Bootstrap-Policy §1.1: three seeds, tolerate one loss).
- The seeds list each other under `peers` (a full mesh), so none is isolated.
- Seeds do **not** mine. Mining is left to participants and to one separate
  bootstrap miner until the network has independent miners.

## Hosting requirements (per seed)

| | Requirement |
|---|---|
| Server | Linux x86-64 VPS or bare metal; Debian 12+ / Ubuntu 22.04+ (the deploy scripts target systemd) |
| CPU / RAM | 2 vCPU, 2 GB RAM (4 GB recommended) |
| Disk | 20 GB SSD; chain growth on the testnet is small, the margin is for logs |
| Network | A **static public IPv4** (no CGNAT, no dynamic DNS — the list is IP literals); ≥ 10 Mbit/s symmetric; unmetered or ≥ 1 TB/month |
| Inbound ports | p2p and relay (29444/tcp and 29445/tcp) open to the world |
| Never public | observe port (29446) — loopback only, scraped through a tunnel |
| Availability target | ≥ 99% per month; a seed down more than 72 h is delisted (Static-Bootstrap-Policy) |
| Clock | NTP enabled (block timestamps are validated against median time) |
| Operator | Someone reachable who can restart the node and apply upgrades within 24 h |

## Deploying one seed (Linux)

**With the installer** (its `--network` and `--config` options are new and have
**not yet been run on Linux** — validate them on the first seed host):

```bash
sudo ./deploy/testnet/linux/install-node.sh --binary ./veltris-node --wallet-encryption none \
     --network veltris-public-testnet-1 --config ./deploy/public-testnet/seed-1.toml
sudo ./deploy/testnet/linux/firewall-node.sh allow --network veltris-public-testnet-1 --yes
```

Without `--network` the installer creates a *private*-testnet wallet, which a
public-testnet `node.toml` then refuses, and the firewall script opens the
private testnet's ports. The full sequence, with acceptance checks, is in
[Seed-Host-Checklist.md](Seed-Host-Checklist.md).

**By hand**, the equivalent steps:

```bash
# 1. a service account and data directory
sudo useradd --system --home /var/lib/veltris --create-home --shell /usr/sbin/nologin veltris
sudo install -m 0755 ./veltris-node /usr/local/bin/veltris-node

# 2. initialize FOR THE PUBLIC TESTNET (the wallet records its network)
sudo -u veltris veltris-node init --dir /var/lib/veltris --network veltris-public-testnet-1 --wallet-encryption none

# 3. replace node.toml with this seed's configuration (seed-2 / seed-3 on the others)
sudo cp deploy/public-testnet/seed-1.toml /var/lib/veltris/node.toml
sudo sed -i 's|REPLACED_AT_INSTALL|/var/lib/veltris|' /var/lib/veltris/node.toml
sudo chown veltris: /var/lib/veltris/node.toml
sudo -u veltris veltris-node check --dir /var/lib/veltris

# 4. open ONLY the p2p and relay ports (the published ones), e.g. with ufw:
sudo ufw allow 29444/tcp && sudo ufw allow 29445/tcp

# 5. run it under systemd; the shipped unit already uses these paths and user
sudo cp deploy/testnet/linux/veltris-node.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now veltris-node
```

Then confirm, from a machine outside the provider's network, that both ports
accept TCP connections, that the observe port does **not**, and that the
seed's height matches the other seeds.

## Before a seed is listed

1. It has synchronized the full chain and stays at the tip for 24 h.
2. Its two ports are reachable from outside; the observe port is not.
3. The other two seeds list it under `peers`, and it lists them.
4. Its operator has confirmed the 99% / 72 h commitment.

Only then does its IPv4 address go into `seeds` in
`src/econ_node/public_testnet.rs` — a protected change, made in a reviewed
commit together with the launch.

## What is still open (needs a decision)

| Item | Decision needed | Proposal |
|---|---|---|
| Ports | — | Approved 2026-10-14: 29444 / 29445 / 29446 |
| Seed hosts | Three static IPv4 addresses, operators | — |
| Seed list publication | Where the current list is published for nodes initialized before a rotation | the GitHub release notes, plus `docs/testnet/Static-Bootstrap-Policy.md` |
| Rotation | — | Done: `start` merges the seeds compiled into the running release, so a release with a new list reaches existing nodes |
