# Private Beta — Security & Access

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Security model for the invitation-only Veltris beta: what is and isn't secret,
how access is controlled without any protocol backdoor, and how to respond to
leaks. See also [Security-Model.md](Security-Model.md) and
[Threat-Model.md](Threat-Model.md) for the protocol-level model.

---

## What is NOT secret (and why a leak is survivable)

Beta binaries contain **no consensus backdoor, no privileged mining key, and no
shared wallet key**. The beta network differs from mainnet only in public
identity parameters (magic, chain id, genesis, ports) and tuned PoW/difficulty
parameters — all visible in `src/network.rs` and the package `manifest.json`.

Therefore a leaked binary or leaked seed list **cannot** give anyone a mainnet
advantage or compromise another tester's wallet. The fair-launch guarantees hold
regardless ([Fair-Launch-Policy.md](Fair-Launch-Policy.md)).

## What IS controlled

- **Who can reach the network** — controlled by the **private seed endpoints**,
  distributed out of band. This is the access-control boundary.
- **Each participant's wallet key** — generated and held locally by that
  participant; never shared, never distributed.

## Distributing seeds out of band

Send the seed `host:port` list and the expected beta `genesis_hash` through a
channel **separate** from the binaries (e.g. a private message, not the same
download link). Testers confirm identity with `node status` / `GET /health`
before mining. Never commit a filled-in seed list — `BETA-SEEDS.toml` and
`beta-seed*-data/` are git-ignored.

## Access rotation / revocation (operational, no backdoor)

To revoke a tester or rotate access **without** adding any protocol privilege:

1. Stand up seed nodes on **new** public `host:port` endpoints.
2. Distribute the new seed list to the **remaining** testers only.
3. Retire the old seed endpoints (stop them / close their firewall).

Nodes still using the old list can no longer discover peers. Because beta coins
are test-only, there is nothing to claw back. For a complete break, combine with
a full beta reset (new beta genesis) — see [Private-Beta.md](Private-Beta.md) §7.

## Leaked package / seed response procedure

1. **Assess:** confirm what leaked (binaries, seed list, or both). Neither
   contains secrets, so there is no key compromise.
2. **Rotate seeds** (above) so the leaked seed list stops working.
3. **Notify** current testers via the private channel; reissue the seed list.
4. **Optional hard reset:** if the leak is broad, roll a fresh beta genesis via
   `deploy/beta-reset.ps1` and redistribute a new beta package.
5. **Record** the incident in the final beta report (no personal data).

## Wallet-key hygiene (testers)

- Generate your own wallet with `wallet_gen`; back it up privately.
- **Never** share your private key or `beta-wallet.json` — no one in the beta
  will ever ask. Anyone requesting it is not acting for the beta.
- Never paste a wallet file or key into a bug report, log, or screenshot.

## Boundaries recap

- RPC and explorer bind to `127.0.0.1`; never expose them publicly (use SSH
  tunnels). Only the P2P port is public. See
  [Beta-Seed-Deployment.md](Beta-Seed-Deployment.md).
- The GitHub repository stays **private** for the entire beta.
- No mainnet launch, no public testnet launch, and no beta-balance import into
  any future public network.
