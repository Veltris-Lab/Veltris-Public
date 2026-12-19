# Testnet release notes -- Phase 127 Linux candidate

**Phase 127.** What this build is, what it is not, and what an operator has to
know before running it. This file ships inside the release bundle; it replaces
the Phase 126 notes, whose platform statements no longer hold.

This document describes a build of the **private** testnet. Read §0 before
anything else: no amount of deployment makes this network public.

Block labels: `command` (checked against the binaries), `output` (a real
transcript), `config`, `illustrative` (never executed here).

---

## 0. The gate, stated first

**This build serves `veltris-private-testnet-1`.** Three things are bound to that
genesis and cannot be changed by configuration:

- the faucet key is **published in the source**;
- `DEFAULT_SEEDS` is empty -- there is no peer discovery, and no seeds to find;
- the genesis target is 2^248 against a 2^250 limit, which is deliberately trivial.

A genesis change is a new network, so the public launch waits for a separate
genesis and network-identity phase. Every procedure in this release survives that
transition unchanged, because none of them depends on which network is underneath.

<!-- label: output -->
```
0.1.37
network veltris-private-testnet-1
genesis 00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df
```

The version is unchanged from the Phase 126 build; what identifies this build is
the commit it was built from. That commit, the binary checksums and the archive
checksum are not written here -- a file inside the bundle cannot name the hash of
the bundle. They are produced by the release build itself, in `SHA256SUMS.txt`
and `manifest.json` (§3).

---

## 1. What is in the release

Three binaries, and nothing else that needs installing. No database, no runtime,
no service dependencies.

| binary | what it is |
|---|---|
| `veltris-node` | the node: validates, stores, serves, relays, optionally mines |
| `veltris-ops` | operational validation: clusters, soak, faults, metrics, multi-host |
| `veltris-faucet` | the faucet, which is itself a full node with an HTTP front door |

Built with a **pinned** toolchain -- Rust 1.97.0, from `rust-toolchain.toml`.
Pinned rather than floating because two builds of one commit must use the same
compiler or comparing them proves nothing.

**Platform: Linux x86_64, validated on Debian 13.** The install, service,
firewall, upgrade and rollback procedures passed 33 of 33 scenarios on Debian 13
([M3B-Linux-Validation-Report.md](M3B-Linux-Validation-Report.md)). Other
distributions are untested. **Windows is not part of this release**: its
process-lock and termination behaviour has not been re-validated since the M3R
change, and the Windows bundle stays excluded until the Windows runtime battery
runs ([Phase-127-Plan.md](Phase-127-Plan.md) §12, "M3R.9 acceptance with
rationale").

---

## 2. What changed since the Phase 126 build

**Linux deployment (M3R, M3B).** Process locking is kernel-managed, so a node
that is killed or loses power restarts without anyone deleting a lock file
([Lock-Remediation-Plan.md](Lock-Remediation-Plan.md)). The Linux deployment
artifacts -- systemd units, logrotate, nftables, install, upgrade and rollback --
were executed and validated on Debian 13 (M3B).

**A node behind NAT can publish (P2P-1, P2P-2).** A node used to send its own
transactions and blocks only to peers that dialled it, so a participant nobody
dials could never publish. It now offers its transactions (P2P-1) and the blocks
it mines (P2P-2) over the connections it opens itself. This is tested locally,
**not yet across real NAT routers** (§5).

**Security fixes.** A focused internal review of this stack found two Critical
and seven High findings, and later one further availability finding. All are
fixed, each with regression tests:

| finding | what was wrong, and what changed |
|---|---|
| C-1 | live header admission did not enforce the future-timestamp bound; it now does |
| C-2 | a failed reorganization could leave the chain inconsistent; it now restores the previous state |
| H-1 | reorganization persistence is crash-safe: a restart lands on the old chain or the new one, never between |
| H-2 | chain-state scans that grew quadratically with chain length are now linear |
| H-3 | one transaction with a bad signature could stop a valid sibling with the same `txid` from relaying; rejections are now kept per variant |
| H-4 | a single source could starve other peers of inbound connections; accepts are now rate-limited per source |
| H-5 | outbound peer sessions are bounded in time, with a cooldown after a failed one |
| H-6 | wallet temporary files are created private from the first byte |
| H-7 | side-branch headers and bodies held in memory are bounded |
| M-3 | an inbound connection that sent a byte at a time could hold its slot forever; inbound connections now have absolute deadlines |

This was the project's own review. **It is not an independent external audit**,
and none has taken place.

---

## 3. Verifying what you downloaded

The bundle carries `SHA256SUMS.txt` for every file in it and `manifest.json`,
which names the commit the binaries were built from, whether the tree was clean,
and each binary's checksum. The archive is published with a `.sha256` beside it.
All of them are written by the release scripts at build time, with
`--remap-path-prefix` set so the binaries carry no path of the machine that built
them.

<!-- label: command -->
```bash
sha256sum -c SHA256SUMS.txt
```

**A checksum shows the files are the ones the manifest describes. It is not
authentication**: there is no release-signing key yet. Rebuild from the same
commit with the same toolchain and compare; that is the claim
[Reproducible-Builds.md](Reproducible-Builds.md) makes and the only one it makes.

---

## 4. Installing and upgrading

Full procedures are in
[Deployment-Guide.md](../testnet/Deployment-Guide.md). The things most often got
wrong:

1. **Upgrade one node at a time**, and verify it reports the new version and
   keeps up before continuing.
2. **A rollback restores the binary *and* `node.toml`.** A configuration written
   by a newer build can contain a key an older build refuses outright, because
   `NodeConfig` is `deny_unknown_fields`. This build is such a case: its
   `[hardening]` section has two keys that earlier builds do not know,
   `per_source_accept_burst` and `per_source_accepts_per_sec` (H-4). The upgrade
   script restores both files and keeps a timestamped `.bak`.
3. **Rolling back across M3R needs the lock artifacts removed.** After M3R the
   lock artifacts are permanent, and a pre-M3R binary reads their presence as
   contention and reports a wallet error.
4. **The order is fixed:** stop, confirm stopped, remove lock artifacts, restore
   the binary and its `node.toml` together, start. Remove lock artifacts only
   after the supervisor reports the unit inactive and no process holds the
   directory.
5. **Back up `wallet.vwlt` with the node stopped.** It is the only file in a data
   directory that cannot be rebuilt from the network.

`deploy/testnet/linux/upgrade-node.sh` implements items 2 to 4, and was exercised
on Debian 13 in M3B: two upgrades and two rollbacks, one across the
`deny_unknown_fields` hazard. The deployment procedures are idempotent: running
install, upgrade, rollback or uninstall twice leaves one service, one firewall
rule, and no stale artifacts.

---

## 5. What this release does not include

Stated plainly, because a release note that implies more than exists is worse
than a short one.

- **No public network.** This is testnet work toward a public launch, not that
  launch, and nothing about mainnet. The mainnet bar is
  [Mainnet-Criteria.md](../Mainnet-Criteria.md): 9 of its 31 mandatory criteria
  are met. M-12 is among them -- no Critical or High finding is open -- which is
  an internal measure, not an audit.
- **No independent external security audit.**
- **No published release and no release-signing key.** Authentication waits for
  the key; until then a download can be checked for integrity only (§3).
- **No peer discovery.** Bootstrap means an operator was handed addresses and
  typed them in ([Static-Bootstrap-Policy.md](../testnet/Static-Bootstrap-Policy.md)).
  A node whose configured peers are all down cannot find the network. Designed,
  not built: [Peer-Discovery-Design.md](../testnet/Peer-Discovery-Design.md).
- **No evidence across real NAT routers or the open internet.** The NAT
  publishing paths of §2 are ready in the software; real-NAT and multi-operator
  evidence needs independent operators and has not been collected.
- **No administrative RPC.** Not disabled -- **absent.** There is no network
  interface that spends from a wallet; `veltris-node send` is a local command.
- **No transport security.** Every protocol is plaintext. The operator surface is
  read-only and binds loopback by default; scrape it through a tunnel.
- **No long soak of this stack yet.** The 72-hour Storage v2 certification
  covered the earlier prototype stack and does not stand in for a soak of this
  one. Its separate soak requirement is still open, and so is the publication of
  that earlier report.
- **No Windows build** (§1), and no platform other than Debian 13 validated.
- **No high availability.** A node is one process on one host.

---

## 6. Known issues

**`veltris-node status` requires the node to be stopped.** It opens the data
directory and so takes the same single-writer lock the running node holds.
Against a live node it fails with `LockContention`. Use the operator surface to
read a running node. See [Troubleshooting.md](../testnet/Troubleshooting.md) §3.1.

**A consensus question is open for mainnet.** Once the block subsidy ends
(after height 940,000), a block whose transactions pay no fee has no valid
coinbase under the current rules. It does not affect this testnet, and it is to
be settled before any mainnet genesis; the rules are not changed by this release.

---

## 7. Reporting a problem

Collect the four things in
[Troubleshooting.md](../testnet/Troubleshooting.md) §6 -- version, `check`
output, `metrics`, and a `debug`-level log of the reproduction. Security
problems go through the channel in [SECURITY.md](../../SECURITY.md), not a
public issue.

Do not attach `wallet.vwlt`. It is not encrypted at rest.

---

## 8. Related

- [Public-Testnet-Guide.md](../testnet/Public-Testnet-Guide.md) -- what this network is, and how to join it
- [Deployment-Guide.md](../testnet/Deployment-Guide.md) -- install, service, firewall, upgrade, recovery
- [Runbooks.md](../testnet/Runbooks.md) -- incident procedures
- [Troubleshooting.md](../testnet/Troubleshooting.md) -- symptoms and exact messages
- [CLI-Reference.md](../testnet/CLI-Reference.md) -- generated from the binaries
- [M3B-Linux-Validation-Report.md](M3B-Linux-Validation-Report.md) -- the Debian 13 validation
- [Phase-127-Plan.md](Phase-127-Plan.md) -- the plan toward a public testnet, and its launch gates
- [Phase-126-Exit-Criteria.md](Phase-126-Exit-Criteria.md) -- the previous phase's gates and their readings
- [Reproducible-Builds.md](Reproducible-Builds.md) -- what "reproducible" claims here, and what it does not
- [Infrastructure-Requirements.md](../testnet/Infrastructure-Requirements.md) -- sizing and security assumptions
