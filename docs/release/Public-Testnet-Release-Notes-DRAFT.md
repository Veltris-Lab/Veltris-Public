# Veltris public testnet — release notes (DRAFT)

> **Draft for the first public-testnet release.** Values in ⟨angle brackets⟩
> are fixed at launch (genesis ceremony, seed hosts, approved ports) and must be
> filled in before publishing. Nothing here is live until the launch
> announcement.

> ⚠️ Experimental **testnet** software. Testnet VLTR has **no value** and the
> network may be reset. **Mainnet is not launched.** No independent external
> security audit has been completed. Verify checksums before running.

## The network

| | |
|---|---|
| Network id | `veltris-public-testnet-1` |
| Addresses | start with `pvltr1` (testnet-only; refused on every other network) |
| Genesis hash | ⟨published at the genesis ceremony⟩ |
| Ports | p2p 29444 · relay 29445 (observe 29446, local only) |
| Seed nodes | ⟨three IPv4 addresses⟩ — compiled into this release, no typing needed |
| Proof of work | VeltrisHash, 16 MiB / 524,288 iterations — the same as mainnet |
| Supply rule | 40,000,000 VLTR maximum, enforced by consensus; no premine on this network |

## Get started

1. Download the archive for your system and its `.sha256` file.
2. Verify it: [Verifying-Downloads.md](Verifying-Downloads.md).
3. Follow [Public-Testnet-Quickstart.md](Public-Testnet-Quickstart.md):
   `init` → `check` → `start --mine` → `status` → `send`.

| File | SHA-256 |
|---|---|
| `veltris-testnet-windows-x86_64.zip` | ⟨sha256⟩ |
| `veltris-testnet-linux-x86_64.tar.gz` | ⟨sha256⟩ |

## Known limitations

**Network**
- No peer discovery: nodes connect only to the published seeds and to peers you
  add. The seed list comes from the release itself, so upgrading the release is
  how a node learns about new seeds.
- Peer addresses must be IP literals; hostnames are not accepted.
- Peers are contacted one at a time each round; an unreachable peer slows the
  round by up to 5 s.
- All peer-to-peer traffic is plaintext.
- A node pointed at the wrong network gets no explicit "wrong network" error; it
  simply never syncs.

**Wallet**
- The wallet is a file inside the node folder (`wallet.vwlt`) and is **not
  encrypted**. Anyone who can read it can spend its coins.
- No HD / seed-phrase backup: back up the file itself.
- `status` and `address` need the node stopped; `send` needs it running.
- Balances are printed in stardust (1 VLTR = 100,000,000 stardust).

**Mining**
- Built-in CPU mining only. The GPU miner and pool software are not part of this
  release.
- Newly mined coins mature after 100 blocks.

**Release**
- Binaries are not code-signed: Windows SmartScreen may warn on first run.
- Builds are reproducible, but independent reproduction by a second builder is
  ⟨done / not yet done⟩ for this release.
- Linux is supported on x86-64 only; there is no macOS build.

## Reporting

- Problems: open an issue with the **Testnet node problem** template.
- Security vulnerabilities: privately, as described in `SECURITY.md` — never in a
  public issue.
