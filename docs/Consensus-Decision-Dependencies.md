# Consensus Decision Dependencies

Which decisions must be made before which others, and why. Deciding out of order
causes rework — in several cases, rework that is only discoverable after the
downstream work is done.

---

## Dependency graph

```mermaid
graph TD
  FORK["<b>1. Fork-activation mechanism</b><br/>(no dependencies)"]
  POW["<b>2. Mainnet PoW algorithm</b>"]
  PARAMS["3. Mainnet PoW parameters<br/>(scratchpad, iterations)"]
  DIFF["4. Initial difficulty"]
  RETARGET["5. Retarget response + ceiling"]
  MINERS["6. Miner binaries / pool support"]
  SIG["<b>7. Signature domain separation</b>"]
  WALLET["8. Wallet signing path"]
  BETARESET["9. Beta genesis reset"]
  TXLIMIT["<b>10. Tx-count / block-size rule</b>"]
  CAPS["11. Storage + P2P cap alignment"]
  TEMPLATE["12. Miner template limit"]
  TIME["<b>13. Timestamp rule</b>"]
  VALID["14. Validation path"]
  GENESIS["<b>15. Mainnet genesis</b>"]

  FORK --> TXLIMIT
  FORK --> TIME
  FORK --> GENESIS

  POW --> PARAMS
  PARAMS --> DIFF
  PARAMS --> MINERS
  DIFF --> RETARGET
  POW --> MINERS
  POW --> GENESIS

  SIG --> WALLET
  SIG --> BETARESET
  WALLET --> GENESIS

  TXLIMIT --> CAPS
  TXLIMIT --> TEMPLATE
  TXLIMIT --> GENESIS

  TIME --> VALID
  TIME --> RETARGET
  VALID --> GENESIS
  RETARGET --> GENESIS
```

## Chains explained

### PoW → parameters → difficulty → miners → genesis

**The most under-appreciated chain in the project.**

`PoW algorithm` → `PoW parameters` → `initial difficulty` → `miner binaries` →
`pool support` → `genesis`

- Choosing **VeltrisHash** forces choosing **mainnet parameters** (scratchpad size,
  iterations). Devnet uses 8 KiB/16, beta 64 KiB/32, the reference spec 16 MiB —
  mainnet has **no defined parameters at all**.
- Parameters then force **re-deciding initial difficulty**. Mainnet's difficulty 3
  was chosen for SHA-256. A VeltrisHash hash at mainnet parameters is orders of
  magnitude more expensive, so "3 leading zeros" represents a completely different
  amount of work. **Keeping difficulty 3 with VeltrisHash would be an accident, not
  a decision.**
- Parameters also determine **verification cost**, which feeds the DoS budget and
  therefore interacts with the block-size decision.
- Miner binaries follow: `gpu-miner` is **VeltrisHash-only** and refuses SHA-256
  templates, so **SHA-256 mainnet could not be GPU-mined with the shipped miner**.
  The PoW choice silently decides which of the shipped miners work on mainnet.

### Domain separation → wallet signing → beta reset

`Signature domain separation` → `wallet signing path` → `transaction validation` →
`beta genesis reset`

- Changing the signable preimage changes **what wallets sign** — key material and
  the wallet **file format are unchanged**, but the signing input is not.
- Every previously signed transaction becomes unverifiable, so **stored beta chain
  data fails revalidation on load** and beta must be reset from a fresh genesis.
- Therefore: **decide this before generating any long-lived chain you intend to
  keep.** Deciding it after a public testnet has run means resetting that too.

### Block-size rule → caps → template limit

`Tx-count / block-size rule` → `storage + P2P cap alignment` → `miner template limit`

- A consensus limit must be **≤ the transport cap (64 MiB)** and **≤ the storage
  record cap (32 MiB)**, otherwise a valid block can be unstorable — the v1/v2
  divergence found in Phase 77/78.
- The miner template limit (`DEFAULT_MAX_BLOCK_TXS = 1000`) should then be set at
  or below the consensus limit, so honest miners never build invalid blocks.
- **The non-consensus cap alignment can and should proceed independently** — it
  removes the v1/v2 divergence without waiting for the consensus decision.

### Timestamp rule → validation → difficulty behavior

`Timestamp rule` → `validation path` → `difficulty retarget behavior`

- Timestamps feed the retarget (`tip.timestamp − window_start.timestamp`), so
  bounding them changes how gameable difficulty is.
- **Consequence for modelling:** the retarget-response study (G-07) should be run
  *after* the timestamp rule is chosen, or its conclusions will be based on
  unbounded timestamps.
- A future-drift bound would reintroduce **clock dependence** into validation,
  which currently does not exist — a property worth protecting deliberately.

### Fork activation → everything downstream

`Fork activation` → `all future consensus upgrades`

- Without it, every rule change is an unrehearsed flag-day.
- **With all mainnet rules at height 0**, the mechanism costs nothing at genesis and
  is available the first time something must change.
- It should be **rehearsed on testnet at a real non-zero height** before mainnet
  relies on it.

## Recommended decision order

Ordered so that no decision has to be revisited because of an earlier one.

| # | Decision | Depends on | Why here |
|---|---|---|---|
| **1** | **Fork-activation mechanism** | — | No dependencies; unblocks everything; rehearsable on testnet now |
| **2** | **Mainnet PoW algorithm** | — | Independent, and it gates parameters, difficulty and miner support |
| **3** | **Mainnet PoW parameters** | 2 | Forced by 2; needs benchmarking |
| **4** | **Signature domain separation** | — | Independent of PoW, but must precede any chain you intend to keep |
| **5** | **Tx-count / block-size rule** | 1 (to ship it), 3 (verification cost) | Needs the fork mechanism and the DoS budget from parameters |
| **6** | **Timestamp rule** | 1 | Needs the fork mechanism; must precede retarget modelling |
| **7** | **Initial difficulty** | 3 | Meaningless before parameters are known |
| **8** | **Retarget response + ceiling** | 6, 7 | Modelling is only valid once timestamps are bounded and difficulty is calibrated |
| **9** | **Coinbase maturity** | 1 | Independent rule; ship via the mechanism |
| **10** | **Protocol version negotiation** | — | Transport-level; independent, do before public testnet |

**Parallelizable:** 1, 2, and 4 have no dependencies on each other and can be
decided simultaneously. **They are also the three with the steepest
cost-after-genesis curve**, which makes them the natural first batch.

**Independent of all of the above (do now regardless):**
- Align `MAX_RECORD_BYTES` with `MAX_MESSAGE_BYTES` (non-consensus).
- Complete the required storage-v2 certification soak; v2 is already the default (non-consensus).
- Provision real seed hosts and monitoring (operational).

## Rework risks from deciding out of order

| If you decide… | …before | The rework is |
|---|---|---|
| Initial difficulty | PoW parameters | Difficulty must be recalculated from scratch — the number is meaningless without the hash cost |
| Retarget response | Timestamp rule | The model assumed unbounded timestamps; conclusions may not hold |
| Block-size limit | PoW parameters | The DoS budget depends on per-hash verification cost |
| Any consensus rule | Fork mechanism | The rule ships as a flag-day instead of an activation |
| **Anything requiring a chain reset** | Running a long-lived public testnet | **You reset the public testnet too** |

That last row is the one most likely to bite: **signature domain separation
requires a chain reset.** Deciding it *after* opening a public testnet means
resetting a network that outside developers are using.

## Decision status

**No decisions have been made and no code has been changed.** This document orders
the work; it does not authorize it.
