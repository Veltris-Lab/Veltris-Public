<h1 align="center">Veltris (VLTR)</h1>

<p align="center">
  <b>A proof-of-work cryptocurrency built from scratch in Rust.</b><br>
  <i>No premine, no privileged keys, every coin mined.</i>
</p>

<p align="center">
  <img alt="status: pre-release" src="https://img.shields.io/badge/status-pre--release-orange">
  <img alt="public testnet: not running" src="https://img.shields.io/badge/public%20testnet-not%20running-lightgrey">
  <img alt="mainnet: not launched" src="https://img.shields.io/badge/mainnet-not%20launched-lightgrey">
  <img alt="external audit: none" src="https://img.shields.io/badge/external%20audit-none-lightgrey">
  <img alt="license: MIT" src="https://img.shields.io/badge/license-MIT-green">
</p>

> ⚠️ **Read this first.** Veltris is **experimental, pre-release software**.
>
> - **The public testnet, `veltris-public-testnet-1`, launched and is not
>   running.** It ran from 2026-11-04 and stopped on 2026-12-05. Its **last
>   recorded height was 1** — one block, mined by the founder and disclosed as
>   such. **Its current state is unverified:** the project's bootstrap was shut
>   down, and the published onion service does not respond, so nobody can
>   presently confirm the chain's height from outside. No seed list for it is
>   published here, so the node refuses that network. The operational record and
>   the founder-mining disclosure are in
>   [docs/public/prepared-2026-12-15/](docs/public/prepared-2026-12-15/).
> - **There is no mainnet**, and running the public testnet is not a claim that
>   the mainnet criteria are met ([Mainnet-Criteria](docs/Mainnet-Criteria.md)).
> - **Testnet VLTR is test currency.** It does not carry over to any future
>   mainnet, and a test network can be reset. Do not buy, sell, or trade it.
> - **There has been no independent external security audit.** Reviews so far
>   are the project's own ([SECURITY-AUDIT.md](SECURITY-AUDIT.md)).
>
> See [KNOWN-LIMITATIONS.md](KNOWN-LIMITATIONS.md).

---

## Volunteer security review — open now

**This repository is source published for independent review, not a release.**
Experienced reviewers are invited to examine four areas:

- **Consensus and chain selection** — block and header validation, difficulty, reorganisation, fork choice
- **Persistent storage and recovery** — on-disk formats, atomicity, crash and power-loss behaviour, repair
- **Cryptography, proof-of-work and wallet protection** — the custom PoW, signing and sighash, key handling, wallet encryption at rest
- **Peer-to-peer networking and protocol handling** — framing, parsing, resource limits, peer and message handling

Start with the **[reviewer onboarding package](docs/review/Reviewer-Onboarding.md)**
and the **[community review programme](docs/review/Community-Review-Program.md)**:
they set out the review tracks, how to record scope and findings, the severity
method adopted before any finding was received, and the conflict-of-interest
declaration.

**Report anything security-relevant privately** through this repository's
private vulnerability reporting — see **[SECURITY.md](SECURITY.md)**. Please do
not open a public issue for a security problem.

**Nothing is offered in exchange.** No payment, no bug bounty, no tokens, no
allocation, and no promise of any. Reviewers are credited by name if they wish.

How this snapshot was produced, what the screens do and do not prove, and the
open test failures: **[PUBLICATION.md](PUBLICATION.md)**.

---
## Start here

| | |
|---|---|
| **[Mine VLTR](docs/testnet/Mine-VLTR.md)** | get and verify Veltris, create an encrypted wallet, mine, check your balance, send |
| **[Run a node](docs/testnet/Node-Operator-Guide.md)** | configuration, logging, upgrades; as a service: [Deployment-Guide](docs/testnet/Deployment-Guide.md) |
| **[Keep your wallet safe](docs/testnet/Mine-VLTR.md#5-back-up-the-wallet)** | back up `wallet.vwlt`; never share it or the passphrase |
| **[Verify a release](#verifying-a-release)** | check the signature and checksums before you run anything |
| **[Build from source](#build-from-source)** | the same binaries, from this source tree |
| **[Report a security problem](SECURITY.md)** | privately — never in a public issue |

## What is Veltris?

Veltris is a from-scratch proof-of-work cryptocurrency written in Rust. Its
native coin is **VLTR**. The chain, the peer-to-peer protocols, the UTXO
transaction model, storage, the wallet, and the proof-of-work function —
**VeltrisHash**, a memory-hard, integer-only hash — are implemented directly in
this repository, not forked from another chain.

| | |
|---|---|
| **Coin** | VLTR · 1 VLTR = 100,000,000 stardust |
| **Maximum supply** | **40,000,000 VLTR**, all of it mined. 100 VLTR per block, halving every 210,000 blocks; the block subsidy ends after height 940,000, when issuance reaches the cap exactly. Fees continue |
| **Consensus** | Proof of work (VeltrisHash) with ASERT difficulty adjustment, 150-second target — [Economic-Consensus-v1](docs/consensus/Economic-Consensus-v1.md) |
| **Premine** | **None.** The public testnet and mainnet genesis blocks mint nothing |
| **Founder / developer allocation** | **None.** No founder reward, no developer fee, no faucet allocation, no privileged key, no admin key |
| **License** | MIT |

## Principles

These are architectural requirements, not aspirations:

- **Fair launch.** No premine, no founder or developer allocation, no
  developer fee, and no conversion or airdrop of test coins to mainnet. See
  [Fair-Launch-Policy](docs/Fair-Launch-Policy.md).
- **No backdoors.** The code contains no privileged key, account or server with
  power over balances, consensus or the chain. Consensus changes follow the
  public process in [GOVERNANCE.md](GOVERNANCE.md).
- **Community-operated infrastructure.** Seed nodes, explorers and pools are run
  by independent operators. The project itself funds **no recurring
  infrastructure** — no servers, domains or paid services — and runs no
  permanent service that the network depends on.
- **Open source, community owned.** Everything needed to build, verify and run
  Veltris is in this repository.
- **Honest status.** Limitations are written down. Nothing here is represented
  as audited, production-ready or mainnet-ready.

## Current status

**Updated 2026-12-31.**

The public testnet `veltris-public-testnet-1` **exists**. Its genesis ceremony
was held, it produced its first block, and that history is preserved:

| | |
| --- | --- |
| network | `veltris-public-testnet-1` |
| genesis | `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab` |
| height reached | 1 |
| issuance | 100 VLTR |
| genesis allocation | **none** |

**It is not currently running, no independent miner ever joined it, and its
intended operating period was never completed.** Restoring that same network is
prepared and awaiting authorization
([procedure](docs/release/Public-Testnet-Activation-Procedure-2026-12-31.md)).
No second public testnet will be created: starting a fresh one would erase the
only real operating record this project has.

**What exists and has been exercised:**

- **A node** (`veltris-node`) that synchronizes, relays transactions and blocks,
  mines on the CPU (one core), and holds a wallet. It publishes its own
  transactions and blocks over the connections it opens, which is what a node
  behind NAT needs; this is tested locally, **not yet across real NAT routers**.
- **A wallet inside the node**, **encrypted at rest** with a passphrase when you
  choose it. `veltris-node address` prints the payout address and
  `veltris-node status` the balance. **`send` is refused on the public testnet**
  — see below.
- **A Windows participant package**, built and run end to end on 2026-12-31:
  setup, wallet creation, environment check, start, CPU mining, status, the
  read-only status surface, wallet backup, and recovery after an unclean stop.
  **It is not signed.** It ships `SHA256SUMS.txt.UNSIGNED` and says so.
- **Deployment** as a service with install, upgrade and rollback scripts,
  validated on **Debian 13**
  ([M3B report](docs/release/M3B-Linux-Validation-Report.md)).
- **Privacy-safe, reproducible release builds** with a checksum manifest and
  minisign signing tooling ([Reproducible-Builds](docs/release/Reproducible-Builds.md),
  [Release-Authentication](docs/release/Release-Authentication.md)).
- **A faucet** (`veltris-faucet`) and **operator tooling** (`veltris-ops`).

**What does not exist yet, or has not been shown:**

- **Spending.** Participant transaction signing is not accepted, so the node
  refuses to sign on the public testnet. You can mine, receive, read balances
  and follow the chain. [SIGNING-TRUST.md](docs/SIGNING-TRUST.md) explains why
  and exactly what would change it. **This is deliberate, not a missing
  setting.**
- A published seed list. The release carries none, so a node cannot find a peer
  on its own yet.
- Validation across separate hosts, real NAT routers and the open internet.
- A **signed** release, or any release-signing key.
- GPU or pool mining for `veltris-node` — see [Mining](#mining).
- A macOS release.
- **An independent external security audit.** None has taken place. Internal and
  AI-assisted review is not an audit and is not presented as one.
- Any mainnet. `mainnet_launchable` is **false**, and the requirements that keep
  it false are listed in [Mainnet-Criteria](docs/Mainnet-Criteria.md).

### Decentralization, stated plainly

When the testnet is restored it will start with **one bootstrap node, run by the
project.** If it is down, the network is down. That is what a founder-operated
start means, and it is not decentralization. The governance amendment of
2026-12-31 moved the operator-count, independent-infrastructure and
sustained-operation requirements to later milestones **and marked none of them
satisfied**; see
[Launch-Governance-Amendment-2026-12-31.md](docs/release/Launch-Governance-Amendment-2026-12-31.md),
which records each amendment's accepted risk and the evidence still required.

---

## Taking part

Nothing here asks for money and nothing here is promised in return. Test coins
have no value, there is no sale, no allocation, no airdrop and no donation
request. There is no reward for volunteering.

**To mine**, once the testnet is restored and a bootstrap address is published:
download the package for your system, run `veltris setup`, then `veltris doctor`,
back up your wallet, get a peer address, and start with mining on. The whole
path is in [START-HERE.md](START-HERE.md); it needs no Rust, no compiler, no
VirtualBox and no Git. **Do not mine before you have a peer** — a node with
nobody to talk to builds a private chain that is discarded the moment it
connects.

**To run a node without mining**, see [Run-a-Node](docs/Run-a-Node.md).

**To review the code**, [the volunteer security review](#volunteer-security-review--open-now)
is open and is the one thing this project most needs and least has. The
limitations of what has been reviewed are stated in
[KNOWN-LIMITATIONS.md](KNOWN-LIMITATIONS.md) and
[SECURITY-AUDIT.md](SECURITY-AUDIT.md).

**To report a vulnerability**, follow [SECURITY.md](SECURITY.md). Please do not
open a public issue for a security problem.

---

## Mining

`veltris-node` mines on the CPU, one core, when started with `--mine` — **the
only mining path for this release.** [Mine VLTR](docs/testnet/Mine-VLTR.md)
walks through it, and the packaged launcher does it for you.

The node counts the nonces it tries and reports the running total as
`hashes_attempted` on its read-only status page (`/status`, bound to this
computer only). **It does not report a hashrate**; divide by `uptime_secs` if
you want one. That page carries network and chain telemetry only — no address,
no balance, no key.

The repository also contains a CUDA implementation of VeltrisHash and external
`miner`, `gpu-miner` and `pool` programs. **Those belong to the earlier
prototype stack** ([below](#the-earlier-prototype-stack)) and speak an API that
`veltris-node` does not serve: **there is no GPU or pool mining**, and a modern
CPU is faster than a GPU on this proof of work anyway.

---

## Build from source

Needs [Rust via rustup](https://rustup.rs). The compiler version is pinned in
[`rust-toolchain.toml`](rust-toolchain.toml) and installed automatically on the
first build; dependencies are pinned by the committed `Cargo.lock`.

```bash
./scripts/build-release.sh
```

It builds `veltris-node`, `veltris-ops` and `veltris-faucet` into
`target/release/`, writes `SHA256SUMS.txt`, and refuses the result if a binary
contains a path or name of the building machine. `scripts/package-testnet.sh`
then assembles the Linux release bundle from those binaries. No git history is
needed: a build records a fingerprint of the source it came from
(`scripts/source-identity.sh`), and packaging refuses binaries built from other
source. What the reproducibility claim does and does not cover:
[Reproducible-Builds](docs/release/Reproducible-Builds.md).

Running the tests:

```bash
cargo test --locked
```

## Verifying a release

No release has been published yet. A release is an archive, its checksum
manifest `SHA256SUMS.txt`, and a minisign signature `SHA256SUMS.txt.minisig`
over the manifest. Verify both before running anything:

```bash
minisign -V -P <published public key> -m SHA256SUMS.txt
sha256sum -c SHA256SUMS.txt
```

A checksum alone proves the download is intact, not who produced it. A release
carrying `SHA256SUMS.txt.UNSIGNED` is not authenticated. **No signing key has
been created yet.** You can also rebuild from source and compare checksums
([Reproducible-Builds](docs/release/Reproducible-Builds.md) §6). Full
procedure: [Release-Authentication](docs/release/Release-Authentication.md).

## Run a node

[Mine VLTR](docs/testnet/Mine-VLTR.md) is the short path. The rest:

- [Public-Testnet-Guide](docs/testnet/Public-Testnet-Guide.md) — what the network is and is not
- [Node-Operator-Guide](docs/testnet/Node-Operator-Guide.md) — install, run, maintain
- [Deployment-Guide](docs/testnet/Deployment-Guide.md) — run it as a service; upgrade and roll back
- [CLI-Reference](docs/testnet/CLI-Reference.md) — every command, generated from `--help`
- [Troubleshooting](docs/testnet/Troubleshooting.md) · [Runbooks](docs/testnet/Runbooks.md)
- [Static-Bootstrap-Policy](docs/testnet/Static-Bootstrap-Policy.md) — how community-run seeds are listed and replaced

---

## The earlier prototype stack

The repository still contains the project's earlier prototype: the `veltris`
launcher, `node`, `miner`, `gpu-miner`, `pool`, `faucet`, `wallet_gen`,
`devnet` and several simulation harnesses. It runs **different, incompatible
networks** (`devnet`, an invitation-only `beta`, and a SHA-256 `testnet`),
reached a private beta release candidate (`v0.1.37-beta-rc3`, a tag in the
private development history), and is kept for
research and test harnesses. Its append-only Storage v2 engine passed a 72-hour
certification soak
([report](docs/release/Storage-v2-72h-Certification-2026-09-22.md)); that
certification is of the prototype's storage, not of `veltris-node`. **It is not the network being prepared for public
testing.** Most pages directly under `docs/` (outside `docs/testnet/`,
`docs/release/` and `docs/consensus/`) describe that stack; the
[documentation index](docs/README.md) says which is which.

## Repository layout

```
src/            library crate and binaries (econ_node*, econ_ops*, econ_faucet*: the current stack)
docs/testnet/   operator documentation for the current node
docs/release/   release, build, reproducibility, and phase records
docs/consensus/ consensus specification and implementation status
deploy/testnet/ service, install, upgrade and firewall files (Linux and Windows)
scripts/        release build, privacy check, documentation check, public snapshot
tests/, fuzz/   integration tests and fuzzing
```

### Which binaries are supported, and which are retired

**`cargo build` produces more binaries than the release contains.** The release
bundle ships four; the source tree builds those four plus a number of retired
prototype programs that predate the current economic stack. **They are not
interchangeable, they share no chain state, and only the first group is
supported.**

| Binary | Status |
| --- | --- |
| `veltris` | **Supported.** The launcher |
| `veltris-node` | **Supported.** The economic node — this is the testnet client |
| `veltris-faucet` | **Supported** |
| `veltris-ops` | **Supported** |
| `node`, `pool`, `miner`, `devnet`, `wallet_gen`, `stress`, and the other `src/*.rs` binaries | **RETIRED PROTOTYPE. Not supported, not in the release bundle, and not for use against any Veltris network** |

The retired programs are kept because open review findings are written against
them and their evidence must be preserved. They are **local-development
artefacts**:

* They use a **separate legacy wallet format** — a JSON file — which is not the
  supported encrypted wallet and is not protected by the wallet security
  boundary.
* `node --explorer-port <port>` starts a legacy HTML explorer that serves an
  **unauthenticated local wallet-spending form**, signing with that legacy
  wallet. It binds loopback and has no authentication of any kind. **It must not
  be used as a wallet service and must not be exposed outside the machine it
  runs on.**
* They cannot reach the economic wallet, the economic chain, or the Veltris
  public testnet: no code path exists from the prototype stack to any of them.

**`node` prints a notice to standard error on startup saying all of this.** The
other retired binaries do not yet print one — do not treat the absence of a
notice as a sign that a program is supported. **If you built from source and are
not sure which program to run, run `veltris-node`.**

## Documentation

Start at the **[documentation index](docs/README.md)**.

**About commit hashes and tags in the documents.** The public source is a clean
snapshot of the project, published without its development history. Historical
records cite commits and tags (`aeb6204`, `v0.1.37-beta-rc1`, …) from that
private history; they identify what was tested at the time and are **not
expected to exist** in a public clone.

## Contributing

Contributions are welcome — code, documentation, testing, and operating nodes.
Read [CONTRIBUTING.md](CONTRIBUTING.md) and the
[Code of Conduct](CODE_OF_CONDUCT.md). Consensus, proof of work, supply,
serialization, wallet format and the P2P protocols change only through
[GOVERNANCE.md](GOVERNANCE.md).

## Security

**Do not report vulnerabilities in public issues.** [SECURITY.md](SECURITY.md)
describes the private reporting path — including, honestly, its current state.
Never share or commit a wallet file or private key.

## Support

See [SUPPORT.md](SUPPORT.md).

## License

MIT — see [LICENSE](LICENSE).
