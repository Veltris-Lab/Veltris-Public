# Proof-of-Work Inventory

Every code path that hashes, mines, verifies work, or selects an algorithm.
Produced by Phase 83 Task 1, traced from source.

> **Headline: there is exactly one consensus hash dispatch.** Every
> consensus-relevant path reaches `Block::pow_hash(algo)`. No second
> implementation of the block preimage exists in the node.

## Algorithm selection

| Location | Function | Selectable | Consensus-critical |
|---|---|---|---|
| `src/network.rs` | `Network::pow_algorithm()` | **Compile-time** — a `const fn` `match` on the network | **Yes** |
| `src/network.rs` | `impl Default for PowAlgorithm` → `Sha256` | — | No — **never used for network selection** (verified: no call sites) |

Current mapping, read from code:

| Network | Algorithm | Parameters |
|---|---|---|
| Devnet | VeltrisHash | 8 KiB scratchpad, 16 iterations |
| Beta | VeltrisHash | 64 KiB scratchpad, 32 iterations |
| Testnet | **SHA-256** | — |
| **Mainnet** | **SHA-256** | — |

Selection is **not runtime-configurable**. There is no flag, config key or
environment variable that changes a network's PoW; it follows from the network
identity alone. That is the strongest possible form of this property.

## Consensus hash paths

| # | File | Function | Called by | Consensus-critical |
|---|---|---|---|---|
| 1 | `src/types.rs` | **`Block::pow_hash(algo)`** | mining, validation, everything below | **Yes — the single dispatch** |
| 2 | `src/types.rs` | `Block::compute_hash()` | `pow_hash` (SHA-256 arm) | **Yes** |
| 3 | `src/types.rs` | `Block::veltrishash_input(magic)` | `pow_hash` (VeltrisHash arm) | **Yes** — private |
| 4 | `src/veltrishash.rs` | `veltris_hash(input, params)` | `pow_hash` | **Yes** |
| 5 | `src/types.rs` | `Block::merkle_root()` / `merkle_root_of` | `compute_hash`, `veltrishash_input` | **Yes** |
| 6 | `src/types.rs` | `Tx::id()` (SHA-256 of `signable_bytes`) | Merkle root | **Yes** |
| 7 | `src/types.rs` | `hash_meets_difficulty` | mining and validation | **Yes** |
| 8 | `src/types.rs` | `Block::validate_with_pow(algo)` | `Chain::validate_next_block` | **Yes** |
| 9 | `src/types.rs` | `Block::mine_with_timestamp_pow` | all miners | No (production of work, not acceptance) |
| 10 | `src/chain.rs` | `adjust_difficulty`, `block_work` | fork choice, validation | **Yes** |

Both algorithms are checked against the **same** difficulty rule
(`hash_meets_difficulty` — leading zero hex digits) and the same work function
(`block_work = 16^difficulty`). There is no algorithm-specific difficulty maths.

## Non-consensus hash users

| File | Use | Consensus-critical |
|---|---|---|
| `src/wallet.rs` | address = SHA-256(pubkey) | No (identity, not PoW) |
| `src/storage_v2.rs` | CRC-32C record integrity | No |
| `src/veltrishash_cli.rs` | vectors, benchmark, self-test | No |
| `src/fuzz.rs` | fuzz targets over the hasher | No |
| `src/miner.rs`, `miner_cli.rs`, `pool.rs`, `node.rs`, `devnet.rs` | call `mine_with_pow` / template building | No — all route to #1 |

## The one duplicated derivation

`src/gpu_miner.rs` (`build_job`) **reimplements** the VeltrisHash input
derivation rather than calling `Block::veltrishash_input`, which is private:

```rust
let prev_commit = sha256_32(format!("{}|{}", previous_hash, difficulty).as_bytes());
let merkle_hex  = merkle_root_of(&txs.iter().map(|t| t.id()).collect::<Vec<_>>());
match hex::decode(&merkle_hex) { Ok(b) if b.len() == 32 => copy, _ => sha256_32(...) }
```

This is textually identical to the node's derivation, and **it is pinned by a
test** — `gpu_miner::tests::job_matches_block_pow_hash`, whose own comment reads
"Guards against drift from `Block::veltrishash_input`". It builds a job and a
`Block` from the same template and asserts the digests match.

Severity: **Low**, on the strength of that tripwire. It is still a second copy of
a consensus-critical serialization, so the recommended cleanup is to make the
derivation public (or move it to a shared helper) and have the GPU miner call it.
That is a refactor, deliberately **not** done in this audit phase.

## Defence in depth: GPU results are re-verified on the node's own path

`gpu_miner::verify_and_build` rebuilds the `Block` and recomputes
`block.pow_hash(template.pow_algorithm)` — the node's consensus function — and
compares it to the GPU digest before submitting. A mismatch is counted as a
`cpu_verification_failures` and the share is dropped.

**A GPU/CPU divergence therefore cannot produce an accepted block.** It degrades
to lost work and a visible counter, not a bad block.
