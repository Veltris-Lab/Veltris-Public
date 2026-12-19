# Difficulty Inventory

Every code path that encodes, compares, calculates, retargets, or displays
difficulty. Produced by Phase 84 Task 1, traced from source.

Mathematics and safety analysis: [Current-Difficulty-Mathematics.md](Current-Difficulty-Mathematics.md).

## The field

`Block::difficulty: u32`, serialized by `serde_json` as a plain JSON number. It
is a **count of required leading zero hex digits**, not a compact target, not a
bit count, and not a numeric threshold.

It is committed to the proof of work under both algorithms — SHA-256 via the
`compute_hash` preimage, VeltrisHash via the `prev_commit` folding — so it
cannot be altered after mining without invalidating the block.

## Consensus-critical paths

| # | File | Function | In → Out | Meaning | Notes |
|---|---|---|---|---|---|
| 1 | `src/types.rs` | `hash_meets_difficulty(hash, d)` | `(&str, u32) → bool` | `H` has ≥ `d` leading `'0'` hex chars | The only PoW acceptance test. String prefix, no numeric target |
| 2 | `src/types.rs` | `block_work(d)` | `u32 → u128` | `16^d`, saturating | Per-block chain work |
| 3 | `src/types.rs` | `adjust_difficulty(cur, avg, target)` | `(u32,u64,u64) → u32` | ±1 step, clamped `[1,12]` | The whole retarget step |
| 4 | `src/types.rs` | `Block::validate_with_pow` | `→ Result` | `hash == pow_hash(algo)` **and** `hash_meets_difficulty(hash, self.difficulty)` | Genesis additionally bound-checks `d ∈ [1,12]` |
| 5 | `src/types.rs` | `Block::mine_with_timestamp_pow` | grind loop | Nonce search until #1 holds | Production of work |
| 6 | `src/chain.rs` | `Chain::next_difficulty()` | `→ u32` | Window boundary → `adjust_difficulty`, else carry | Reads two timestamps |
| 7 | `src/chain.rs` | `Chain::validate_next_block` step 3 | `→ Result` | `block.difficulty == next_difficulty()` exactly | Blocks any malformed value |
| 8 | `src/chain.rs` | `Chain::total_work()` | `→ u128` | `Σ block_work` | Fork choice input |
| 9 | `src/chain.rs` | `Chain::submit_inner` / `reorg_to` | work compare | `prefix + branch > total_work` | Strictly-greater wins |
| 10 | `src/storage_v2.rs` | `structural_work`, `candidate_tips` | `→ u128` | Same `block_work` sum over stored branches | Restart-time fork choice |
| 11 | `src/network.rs` | `target_block_time_secs()`, `difficulty_window()` | `const fn` | Per-network retarget parameters | Compile-time only |
| 12 | `src/network.rs` | `*_GENESIS_DIFFICULTY` | consts | Genesis starting difficulty | Devnet 2, Beta 2, Testnet 3, Mainnet 3 |

## Constants

| Constant | Value | File |
|---|---|---|
| `MIN_DIFFICULTY` | 1 | `types.rs` |
| `MAX_DIFFICULTY` | 12 | `types.rs` |
| `TARGET_BLOCK_TIME_SECS` (testnet/mainnet) | 150 | `types.rs` |
| `DIFFICULTY_WINDOW` (testnet/mainnet) | 100 | `types.rs` |
| `DEVNET_TARGET_BLOCK_TIME_SECS` / `_WINDOW` | 15 / 20 | `network.rs` |
| `BETA_TARGET_BLOCK_TIME_SECS` / `_WINDOW` | 30 / 20 | `network.rs` |

## Non-consensus consumers (display and tooling)

These read difficulty but cannot affect acceptance. All inherit the "leading
hex zeros" meaning, so a representation change would require updating each.

| File | Use |
|---|---|
| `src/rpc.rs` | `/status`, block JSON, mining template `target_prefix` |
| `src/explorer.rs` | block pages, chain summary |
| `src/miner.rs`, `miner_cli.rs`, `pool.rs` | template difficulty, share targets |
| `src/gpu_miner.rs` | `target_zeros` passed to the CUDA kernel |
| `src/node.rs`, `devnet.rs` | operator logging |
| `src/attack_sim.rs`, `bench.rs`, `soak.rs`, `net_sim.rs` | harness parameters |

**`target_prefix` in the mining template is a literal string of `'0'` characters**
(`"00"`, `"000"`, …). Any move away from hex-digit counting changes the external
miner and pool protocol surface, not just consensus.

## Assumptions baked in

1. **Difficulty is a hex-digit count.** Asserted structurally by #1 and by
   `target_prefix` being a `'0'`-string. Twelve levels total, 16× apart.
2. **Work is exactly `16^d`.** Consistent with #1 (see the mathematics doc).
3. **Timestamps are meaningful.** Assumed by #6 — and **not enforced anywhere**.
   See finding T-1.
4. **`MAX_DIFFICULTY` stays small.** `total_work` uses a plain `u128` sum rather
   than a saturating one; safety rests on the 12-level bound.
5. **One retarget step per window.** `adjust_difficulty` moves ±1 regardless of
   how far `avg` is from target, so recovery from a large hashrate change takes
   many windows.
