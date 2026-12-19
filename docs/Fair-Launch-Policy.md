# Veltris Fair-Launch Policy

_Status: pre-launch. This policy governs the private beta and the eventual
public mainnet launch of Veltris (VLTR). It is a commitment to a fair launch
with no premine and no privileged access._

## Summary

Veltris will launch publicly from a **fresh genesis block** that everyone
receives at the same time, under the same rules, with the same binaries. There
is **no premine**, **no founder allocation** (unless one is separately and
publicly disclosed before launch — see below), and **no privileged mining
key**. The private beta is a test-only rehearsal; nothing mined in the beta
carries any value or balance into mainnet.

## Private beta coins are test-only

- Coins mined on the private **`beta`** network are **test-only**. They exist
  solely to exercise mining, wallets, sync, and storage.
- **Beta balances will not become public-mainnet balances.** There is no
  conversion, airdrop, snapshot, or credit from beta to mainnet.
- The beta network is cryptographically isolated: it has its own network magic,
  chain id, genesis block, and ports. Beta chain data **cannot be loaded** as
  testnet or mainnet data — the node rejects a genesis mismatch on load. This is
  enforced in code and covered by automated tests
  (`tests/cross_network.rs`).

## What the public mainnet launch guarantees

1. **Fresh genesis.** Public mainnet will start from a brand-new genesis block,
   distinct from devnet, beta, and public testnet. No prior chain is imported.
2. **No premine.** The genesis block contains **no transactions** and allocates
   **no coins** to anyone. All supply is created by public proof-of-work after
   launch. (The genesis block carries no coinbase payout; see
   `Block::genesis_for` and `docs/Consensus.md`.)
3. **No hidden allocation.** No address is funded at or before launch. If a
   founder/treasury allocation is ever adopted, it will be **separately and
   publicly disclosed in this document with exact amounts and addresses before
   launch** — never hidden, never retroactive. _As of this policy, there is no
   founder allocation._
4. **No privileged miner.** There is no special mining key, no reserved
   difficulty, no backdoor that lets any party mine faster or produce blocks
   others cannot. Consensus rules are identical for everyone.
5. **Equal binaries and rules.** At launch, everyone receives the **same public
   binaries** and the **same mining rules**. No tester keeps an early-mining
   advantage on mainnet.
6. **Announced in advance.** The public release time and the mainnet genesis
   details (timestamp, genesis hash, network magic, ports, consensus
   parameters) will be **announced before launch** so miners start together.

## What beta testers do and do not receive

| | Private beta | Public mainnet |
|---|---|---|
| Coins mined | test-only, non-transferable to mainnet | real, earned by public PoW after launch |
| Early access to binaries | yes (to test) | everyone gets the same binaries at launch |
| Permanent mainnet coins from beta | **no** | earned only by public mining |
| Special consensus privileges | **none** | **none** |

Participating in the beta earns **recognition and gratitude**, not coins.

## No backdoors

The beta introduces **no secret consensus rules and no privileged keys**. The
beta network differs from mainnet only in its public identity parameters
(magic, chain id, genesis, ports) and its tuned difficulty/PoW parameters for a
small tester fleet — all of which are visible in `src/network.rs` and the
package `manifest.json`. There is nothing hidden in a beta binary that would
advantage its holder on mainnet.

## Changes to this policy

Any change that would affect fairness (introducing an allocation, changing
launch mechanics) will be published here **before** it takes effect, with a
dated entry below.

- _(no changes yet)_
