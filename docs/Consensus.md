# Consensus

Veltris is a proof-of-work chain with cumulative-work fork choice. This page
describes the rules **as implemented**. Consensus rules are frozen and change only
through the [governance process](../GOVERNANCE.md).

> **Which path this page describes.** Two chains are described below, and the
> node ships one of them. **The shipping node runs the frozen economic
> consensus path** — a **UTXO** chain validated by `src/block_validation.rs`,
> `src/econ_block.rs` and `src/utxo.rs`, and that is the path
> [Consensus-Surface-Shipping](Consensus-Surface-Shipping.md) describes rule by
> rule, with per-rule test citations in its §9. Sections headed "Legacy chain"
> describe the **retired prototype**, which is an account-balance chain and is
> not what a participant runs. The M-09 reconciliation of 2026-12-28 corrected
> six statements on this page that described the prototype as though it were the
> shipping chain; where the two differ, the shipping surface governs.

## Proof of Work
- **Algorithm.** **The shipping economic path uses VeltrisHash on every
  network, the public testnet included.** `block_validation::header_pow_hash`
  takes `VeltrisHashParams`, seeds BLAKE3 over the network magic and the
  serialized header, and hashes with VeltrisHash; there is no SHA-256 branch in
  it. An earlier version of this bullet said "testnet runs the legacy SHA-256
  hash", which was true of the retired prototype and is false of the chain a
  participant validates — the same stale claim that `veltrishash --benchmark`
  still prints. Only the **legacy prototype** ran SHA-256 on testnet.
  **Mainnet uses VeltrisHash** on the frozen economic consensus
  path — 16 MiB scratchpad, 2^19 iterations, genesis `nBits = 0x1F080000`
  (target 2^243) — as decided by G-01; see
  [Economic-Consensus-v1](consensus/Economic-Consensus-v1.md). The legacy mainnet
  PoW selection in this node fails closed and is not the mainnet path. Query the
  live algorithm and parameters at `GET /health` (`pow_algorithm`, `pow_params`).
  See [VeltrisHash](VeltrisHash.md).
- A block is valid only if its hash meets the difficulty target.

## Difficulty

### Frozen economic consensus (the mainnet path)
Normative source: [Veltris-Consensus-Spec-v1.1](Veltris-Consensus-Spec-v1.1.md)
§5–§10 and §13–§16.
- **Target encoding:** a canonical compact `nBits` word — 8-bit exponent `e`,
  24-bit mantissa `m`, `target = m << 8·(e − 3)`, with no sign bit. Only the
  canonical form (`2^16 ≤ m < 2^24`) is valid, so every canonically
  representable target has exactly one encoding; a non-canonical or out-of-range `nBits` is rejected, never
  normalised (`src/compact_target.rs`).
- **Proof-of-work comparison:** the 32-byte VeltrisHash digest is read as a
  **big-endian** unsigned 256-bit integer, and the block is valid only if
  `be256(H) ≤ target` — a numeric, inclusive comparison (`src/pow_compare.rs`).
- **Retarget:** **ASERT on every block** from height 1, anchored at genesis, with
  `TARGET_SPACING = 150` seconds and `HALF_LIFE = 3600` seconds. Its time inputs
  are median-time-past values, not raw timestamps. A block's `nBits` must equal
  the canonical encoding of the ASERT result exactly. There is no retarget
  window, no warm-up and no minimum-difficulty rule (`src/asert.rs`).
- **Limits:** `POW_LIMIT` equals the genesis target, **2^243**
  (`nBits = 0x1F080000`). **No block may be easier than the genesis target.**
  Computed targets are clamped to `[MIN_TARGET, POW_LIMIT]`, with
  `MIN_TARGET = 2^16`.
- **Chain work:** the frozen chain-work rules apply. Per-block work is
  `W(target) = floor(2^256 / (target + 1))`, and cumulative work is summed with
  **saturating** 256-bit addition (`src/chain_work.rs`). Fork choice compares
  cumulative work.

### Legacy chain (devnet, beta and testnet in this node)
These rules are **not** the mainnet rules. Difficulty is a count of leading zero
hex digits in the block hash, block work is `16^difficulty`, and difficulty
retargets on a fixed schedule (the network's `difficulty_window` blocks, aiming
at its `target_block_time_secs`). Query current values at `GET /health`.

## Timestamps (G-03)
These rules are enforced by the frozen economic header-validation pipeline
(`src/block_validation.rs`, `src/types.rs`; spec §2–§4). The genesis block is
exempt.
- **Median time past (MTP):** the lower median of the timestamps of the last up
  to **11** ancestors, parent included (fewer below height 11). The candidate's
  own timestamp is never part of its MTP.
- **Lower bound (objective):** every non-genesis block's timestamp must be
  **strictly greater** than MTP. A timestamp **equal** to MTP is invalid. A block
  that fails this is permanently invalid, because MTP never decreases along a
  chain.
- **Future drift (local):** a timestamp may be at most `now + 1800` seconds, where
  `now` is the validator's own clock (saturating addition). **Exactly
  `now + 1800` is allowed.** A timestamp greater than that is **deferred** as too
  far in the future. It is *not* consensus-invalid and not peer misbehaviour; the
  specification requires the block to be retained, with bounded memory, and
  re-evaluated as local time advances.
- **No clock in objective validation:** the validator receives `now` as an
  explicit input and reads no clock itself. Re-validating historical blocks
  supplies no clock, which disables the future-drift check, so the verdict
  depends only on chain data. Veltris has no network-adjusted time.

In the legacy chain the same timestamp functions are wired through the
activation framework (`Rule::TimestampBounds`), which is currently unscheduled on
every network, so legacy devnet, beta and testnet do not enforce them.

## Supply & rewards
- **Max supply:** 40,000,000 VLTR (4,000,000,000,000,000 Stardust), **no premine**.
- 1 VLTR = 100,000,000 Stardust.
- Block reward starts at 100 VLTR and halves every 210,000 blocks; genesis mints
  nothing. The last subsidy is at height 940,000 (6.25 VLTR); from height 940,001
  the subsidy is 0, and scheduled issuance equals the cap exactly. Miners still
  earn transaction fees. A block that would push issuance past the cap is
  rejected.
- **Querying it.** The shipping operator surface serves `/health`, `/status`
  and `/metrics` only (`src/econ_node/observe.rs`), read-only and off by
  default. `GET /supply` and `GET /network` were named here and **are not
  served**; they belonged to the retired prototype.

## Blocks & transactions
- Each non-genesis block's first transaction is a coinbase claiming **at most**
  the height's subsidy + fees; every other transaction must verify (Ed25519) and
  be non-coinbase. The rule is a **ceiling, not an equality**:
  `econ_block.rs` rejects only `coinbase_amount > subsidy + fees`, so a miner may
  forgo fees and claim less (`forgoing_fees_is_valid_and_reduces_the_claim`). An
  earlier version of this bullet said "paying exactly", which would make a
  valid block invalid. A coinbase with **no** outputs is valid only where there
  is nothing to claim — after height 940,000 in a block with no fees.
- Blocks commit a **Merkle root over wtxids, not txids**
  (`block_body::merkle_root_of_wtxids`). That distinction is load-bearing: the
  odd-node rule promotes the last node unchanged rather than duplicating it, and
  together with duplicate rejection that is what defeats CVE-2012-2459. An
  earlier version of this bullet said "a Merkle root of their transactions",
  which reads as txids.
- **No SPV proof endpoint ships.** `GET /tx_proof/<txid>` was named here and is
  not served; see the operator surface above.
- Transaction serialization and the block hash are frozen consensus inputs.

## Block validation (on accept and on every restart)
A block/chain is validated for: correct height and linkage (prev hash), the
expected difficulty, intrinsic validity (hash, PoW, coinbase, signatures), no
duplicate tx ids, the supply cap, and — **in the shipping chain, a correct UTXO
state transition**: every input must name an unspent output of the parent set,
no outpoint may be spent twice in a block, no transaction may reference a later
one, and outputs may not exceed inputs (`src/utxo.rs`, surface §4 and §7). The
full chain is re-validated when loaded from disk.

An earlier version of this paragraph said "correct per-account nonces and
balances". **There are no per-account nonces in the shipping chain** — the
string does not occur in `utxo.rs` or `econ_block.rs` — and replay protection
comes from spending an outpoint once plus the chain-id in the signature hash,
not from a sequence number. Account nonces and balances are the **retired
prototype's** model: `next_nonce` is defined in `src/mempool.rs` and reached
only through `src/node.rs` and `src/rpc.rs`, the prototype's stack, and
`src/block_body.rs` — the economic transaction format — has no nonce field at
all. A tool that reads a `next_nonce` over RPC is talking to the prototype, not
to the chain a participant validates.

## Fork choice & reorgs
- The active chain is the valid chain with the greatest **cumulative work**.
- Side branches are tracked; a heavier valid branch triggers a reorg. Storage v2
  persists side branches and reconstructs the active tip by fork choice.
- Operators/exchanges should require a confirmation depth before treating a
  deposit as final (see [Exchange-Integration-Guide](Exchange-Integration-Guide.md)).

## Network identity
Each network fixes a `chain_id`, `network_magic`, and genesis. A node refuses a
data directory or peer from a different network. See [Networks](Networks.md).
