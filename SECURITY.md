# Security Policy

Veltris is **experimental, pre-release software**. There is no mainnet. The
public testnet launched, is currently **suspended**, and its recovered chain has
been verified but not restarted — see
[KNOWN-LIMITATIONS.md](KNOWN-LIMITATIONS.md#restoration-status-2026-12-20).
There has been **no independent external security audit**, and the restoration
work is not one: it is the same operator measuring their own system.
This document says how to report a vulnerability, what to expect, and — because
a reporting channel that does not exist is worse than none — exactly which
channel exists today.

**Review is wanted, and the most useful place to start** is the storage and
wallet code paths: a defect was found there on 2026-12-20 in which corruption of
a committed block body was mistaken for an interrupted write and the file was
truncated, destroying data silently. It is corrected and has regression
controls, but it had passed every test for 28 development cycles because the one
test that covered it asserted a hand-built object instead of the production
path. Tests that avoid the real entry point are exactly what an outside reader
notices and the author does not.

## Status of the reporting channel

| | |
|---|---|
| **Now** | The repository is **public** and **GitHub private vulnerability reporting is enabled** on it: that is the channel to use. It has not yet carried a real report end to end, so treat the response times below as untested. The project publishes no security e-mail address. |
| **Next** | This line is updated again once a report has been received and acknowledged end to end, which is the project's own gate for calling the channel proven (Phase 127 gate L-13). Until then the channel exists but is unexercised. |

This section is updated in the same change that enables the channel. If you
are reading a copy in which it still says "Now: private", treat private
reporting as **not yet available** and use the fallback below.

## How to report a vulnerability

**Do not put vulnerability details in a public issue, discussion, pull request,
or commit.**

1. **In the public repository, when available:** open the repository's
   **Security** tab and choose **Report a vulnerability**. The report is visible
   only to the maintainers, and the discussion, fix and advisory happen in a
   private GitHub security advisory. This costs nothing and needs no e-mail.
2. **If that button is not there:** private reporting is not enabled yet. Open
   a public issue titled **"Security contact request"** that contains **no
   details** — not the component, not the symptom. A maintainer will open a
   draft GitHub security advisory and invite you to it, which gives both sides a
   private channel.

The project deliberately has **no security e-mail address**: it would need a
domain or a personal mailbox, and the project runs neither. Do not trust an
address claiming to be one unless this file names it.

### What to include

- A clear description of the issue and its impact.
- Steps to reproduce (a minimal proof of concept if possible).
- The component: `veltris-node`, `veltris-faucet`, `veltris-ops`, a P2P
  protocol, storage, the wallet, consensus, the release scripts, or a prototype
  binary.
- The version (`veltris-node version`) and, if you built it, the source
  fingerprint (`scripts/source-identity.sh`).
- Your environment: OS, network, how you built or obtained the binary.

### What to **never** include

- Private keys, wallet files (`wallet.vwlt`, `wallet.json`), or any real secret.
- Real credentials, or anyone else's data.
- The IP addresses of other people's nodes.

## Severity definitions

Guidelines, not a formal SLA:

| Severity | Definition (examples) |
|---|---|
| **Critical** | Consensus break, coin inflation beyond the schedule, forging a valid PoW or signature, remote code execution, or theft of funds from a correctly operated node. |
| **High** | Remotely crashing or partitioning a node, persistent chain divergence, storage corruption or data loss, or bypassing block or transaction validation. |
| **Medium** | Locally exploitable denial of service, resource exhaustion under realistic load, or a mempool or relay policy bypass with limited impact. |
| **Low** | Issues requiring unusual local access or misconfiguration, leaks of non-sensitive information, or hardening gaps with no direct exploit. |
| **Informational** | Best-practice, defense-in-depth, or documentation issues with no security impact. |

A release artifact that contains a path, user name, host name or other
identifying detail of the machine that built it is in scope, at **Low** or
above: the release scripts exist to prevent exactly that
([Reproducible-Builds](docs/release/Reproducible-Builds.md) §3.2).

Already-known items are in [SECURITY-AUDIT.md](SECURITY-AUDIT.md),
[docs/Known-Issues.md](docs/Known-Issues.md) and
[KNOWN-LIMITATIONS.md](KNOWN-LIMITATIONS.md); please check them first.

## Disclosure

Please allow a reasonable opportunity to investigate and fix an issue before
public disclosure; the timeline is agreed with you in the advisory. A
consensus-affecting fix is disclosed together with a coordinated release (see
[GOVERNANCE.md](GOVERNANCE.md)). Reporters are credited in the advisory under
whatever name they choose, or not at all.

## Response expectations

This is a volunteer project run under pseudonyms, with no paid staff and no
SLA. Best effort: acknowledgement within a few days, then triage, then a fix as
fast as severity and maintainer time allow.

## Supported versions

| Version | Supported |
|---|---|
| The current `main` branch | ✅ security fixes |
| Any published release | none published yet |
| The prototype stack (`node`, `miner`, `gpu-miner`, `pool`, `veltris` launcher; `v0.1.37-beta-rcN`) | ⚠️ best effort only; not the network being prepared |

There is no mainnet and therefore no mainnet version to support.

## Scope and disclaimers

- Veltris is provided **as is**, with **no warranty** and **no guarantee of
  security**. See [KNOWN-LIMITATIONS.md](KNOWN-LIMITATIONS.md).
- There has been **no independent external security audit**. Do not represent
  the software as audited.
- Testnet VLTR has **no monetary value**; there is no promise of value and no
  financial guarantee of any kind.
- Operators are responsible for their own backups and operational security.
- `veltris-node`'s operator surface (`/health`, `/status`, `/metrics`) is
  read-only, off by default, and binds loopback when enabled. Every P2P protocol
  is plaintext. Expose nothing you have not read
  [Public-Testnet-Architecture](docs/testnet/Public-Testnet-Architecture.md) §10.5
  about.
