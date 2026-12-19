# Seed hosts — what to arrange, and the deployment checklist

The public testnet needs **three seed nodes**: always-on servers whose IPv4
addresses are built into the release, so a new node can join without anyone
typing an address. This page says exactly what to rent, what to send back, and
how each seed is brought up and accepted.

## 1. What to arrange (owner)

**Three Linux servers (VPS or dedicated), each with:**

| | Requirement |
|---|---|
| OS | Debian 13 (validated for the deploy scripts) or Debian 12 / Ubuntu 24.04 |
| CPU / RAM | 2 vCPU, 4 GB RAM (a node validates each block with a 16 MiB hash) |
| Disk | 40 GB SSD |
| Address | **A static public IPv4**, not shared/CGNAT. IPv6 is optional |
| Traffic | Unmetered, or at least 1 TB/month |
| Inbound | TCP **29444** and **29445** from anywhere; SSH only from your own address |
| Never open | TCP **29446** (the read-only operator surface) |
| Access | SSH key login for whoever operates it; no password login |

**Spread them out:** at least **two different providers** and **two different
regions**, and ideally a second operator for at least one host. The point of
three is that any one can fail (provider outage, operator unavailable) and new
nodes still join.

**Cost (rough market estimate, not a quote):** servers of this size commonly
cost around 5–20 USD per month each, so on the order of 15–60 USD per month for
all three. Prices vary by provider and region.

**Send back for each host:** its IPv4 address, provider and region, OS version,
and who operates it. Nothing else is needed — no passwords, keys or access for
anyone else.

## 2. Bringing up one seed

On each host, with the release bundle for Linux unpacked (`<bundle>`):

```bash
cd <bundle>
sha256sum -c SHA256SUMS.txt                                   # verify the download
sudo ./deploy/testnet/linux/install-node.sh --binary ./veltris-node --wallet-encryption none \
     --network veltris-public-testnet-1 --config ./deploy/public-testnet/seed-1.toml
sudo ./deploy/testnet/linux/firewall-node.sh allow --network veltris-public-testnet-1          # preview
sudo ./deploy/testnet/linux/firewall-node.sh allow --network veltris-public-testnet-1 --yes    # apply
sudo install -m 0644 deploy/testnet/linux/veltris-node.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now veltris-node
./deploy/testnet/linux/verify-deployment.sh --dir /var/lib/veltris
```

Use `seed-2.toml` / `seed-3.toml` on the other hosts, with their `peers` set to
the other two seeds' real addresses. One network per host: the firewall rules
for the public and private testnets share one nftables table.

The `--network` / `--config` options of `install-node.sh` and `--network` of
`firewall-node.sh` are new and **have not yet been run on Linux**. Run them on
the first host with the validation checklist below before the other two.

## 3. Acceptance — before a seed's address goes into the release

| # | Check | How |
|---|---|---|
| 1 | Installer, firewall and service steps succeeded without manual edits | the commands above exit 0 |
| 2 | `verify-deployment.sh` passes | its summary |
| 3 | Ports 29444/29445 reachable **from outside** the provider | `nc -vz <ip> 29444` and `29445` from another network |
| 4 | Port 29446 **not** reachable from outside | the same command fails |
| 5 | `firewall-node.sh audit --network veltris-public-testnet-1` reports 29446 closed | its output |
| 6 | The three seeds see each other and agree on height and tip | `veltris-node status` on each |
| 7 | Stable for 24 hours at the tip, no restarts | `journalctl -u veltris-node` |
| 8 | Survives a reboot and comes back by itself | `sudo reboot`, then check 6 |

Checks 6–8 need the genesis (after the ceremony); checks 1–5 can be done as soon
as the hosts exist, with the network refusing to start until launch.

## 4. Running them

- Upgrades within 24 hours of a release.
- A seed down more than 72 hours is removed from the next release's list.
- Watch: disk space, `systemctl status veltris-node`, and that the height keeps
  moving.
