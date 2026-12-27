# Consensus Constants

Every constant that can change whether two nodes agree. Values are recorded **as
they are today**; this is an inventory, not a proposal. Constants are **not**
consolidated or refactored in this phase.

Companion: [Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md) (shipping; [Consensus-Surface.md](Consensus-Surface.md) is the retired prototype) ·
[Consensus-Test-Matrix.md](Consensus-Test-Matrix.md)

---

## Global consensus constants (`src/types.rs`, `src/lib.rs`)

| Symbol | Value | Source | Purpose | Pinned by | Hard fork |
|---|---|---|---|---|---|
| `STARDUST_PER_VLTR` | `100_000_000` | `lib.rs:78` | Denomination (1 VLTR = 1e8 Stardust) | `parse_vltr`/`format_vltr` tests; emission test | **Yes** |
| `MAX_SUPPLY_VLTR` | `40_000_000` | `lib.rs:81` | Supply cap in VLTR | `total_emission_equals_the_supply_cap_exactly` | **Yes** |
| `MAX_SUPPLY_STARDUST` | `4_000_000_000_000_000` | `lib.rs:84` | Supply cap: enforced as a **ceiling** in validation, and reached **exactly** by the subsidy schedule at `FINAL_SUBSIDY_HEIGHT` | `total_supply_never_exceeds_cap`, emission test | **Yes** |
| `INITIAL_BLOCK_REWARD_VLTR` | `100` | `types.rs:56` | Era-0 subsidy | `block_reward_halving_boundaries_are_pinned` | **Yes** |
| `INITIAL_BLOCK_REWARD_STARDUST` | `10_000_000_000` | `types.rs:59` | Era-0 subsidy in Stardust | same | **Yes** |
| `HALVING_INTERVAL_BLOCKS` | `210_000` | `types.rs:62` | Blocks per emission era | same | **Yes** |
| `FINAL_SUBSIDY_HEIGHT` | `940_000` | `types.rs` | Last height that earns a subsidy (6.25 VLTR, in era 4); every later height earns 0, so heights 1..=940,000 emit exactly `MAX_SUPPLY_STARDUST` | `total_emission_equals_the_supply_cap_exactly`, `block_reward_halving_boundaries_are_pinned` | **Yes** |
| `GENESIS_DIFFICULTY` | `3` | `types.rs:41` | Default/legacy genesis difficulty (testnet/mainnet) | `genesis_is_valid_at_the_networks_difficulty` | **Yes** |
| `MIN_DIFFICULTY` | `1` | `types.rs:44` | Retarget lower clamp | `difficulty_never_below_min_or_above_max` | **Yes** |
| `MAX_DIFFICULTY` | `12` | `types.rs:47` | Retarget upper clamp | same | **Yes** |
| `TARGET_BLOCK_TIME_SECS` | `150` | `types.rs:50` | Default target spacing (testnet/mainnet) | `difficulty_adjustment_follows_block_times` | **Yes** |
| `DIFFICULTY_WINDOW` | `100` | `types.rs:53` | Default retarget window | `difficulty_*` tests | **Yes** |
| `COINBASE_FROM` | `"COINBASE"` | `types.rs:65` | Sentinel sender marking a coinbase | coinbase tests | **Yes** |
| `GENESIS_PREV_HASH` | `"GENESIS"` | `types.rs:68` | Genesis linkage sentinel | genesis tests | **Yes** |
| `GENESIS_TIMESTAMP` | `1_735_689_600` | `types.rs:73` | Fixed genesis timestamp (deterministic genesis) | `genesis_hash_differs_per_network` | **Yes** |
| `SIGNATURE_LENGTH` | `64` | `types.rs:38` | Ed25519 signature length | `reject_missing_signature` family | **Yes** |

## Per-network constants (`src/network.rs`)

| Symbol | Value | Purpose | Hard fork |
|---|---|---|---|
| `PROTOCOL_VERSION` | `2` | Preferred P2P handshake version. v2 is the first to carry a supported range and is the one synchronized D-16 cutover: v1 identities are refused | Yes (transport) |
| `MIN_SUPPORTED_PROTOCOL` | `2` (`= PROTOCOL_VERSION`) | Oldest P2P version this build speaks; peers connect only if supported ranges overlap | Transport, if narrowed |
| `MAX_SUPPORTED_PROTOCOL` | `2` (`= PROTOCOL_VERSION`) | Newest P2P version this build speaks; the highest common version is used | No — widening permits rolling upgrades |
| `DEVNET_GENESIS_DIFFICULTY` | `2` | devnet genesis difficulty | Yes (devnet) |
| `DEVNET_TARGET_BLOCK_TIME_SECS` | `15` | devnet spacing | Yes (devnet) |
| `DEVNET_DIFFICULTY_WINDOW` | `20` | devnet retarget window | Yes (devnet) |
| `DEVNET_VELTRISHASH_SCRATCHPAD_BYTES` | `8 * 1024` | devnet PoW memory | Yes (devnet) |
| `DEVNET_VELTRISHASH_ITERATIONS` | `16` | devnet PoW iterations | Yes (devnet) |
| `BETA_GENESIS_DIFFICULTY` | `2` | beta genesis difficulty | Yes (beta) |
| `BETA_TARGET_BLOCK_TIME_SECS` | `30` | beta spacing | Yes (beta) |
| `BETA_DIFFICULTY_WINDOW` | `20` | beta retarget window | Yes (beta) |
| `BETA_VELTRISHASH_SCRATCHPAD_BYTES` | `64 * 1024` | beta PoW memory | Yes (beta) |
| `BETA_VELTRISHASH_ITERATIONS` | `32` | beta PoW iterations | Yes (beta) |

Network identity (chain id, magic, genesis hash, ports) per network is tabulated
in [Networks.md](Networks.md) and pinned by `tests/cross_network.rs`.

| Network | Chain id | Magic | PoW | Genesis difficulty |
|---|---|---|---|---|
| devnet | `veltris-devnet` | `0x564C5444` | VeltrisHash (8 KiB / 16) | 2 |
| beta | `veltris-beta` | `0x564C5442` | VeltrisHash (64 KiB / 32) | 2 |
| testnet | `veltris-testnet` | `0x564C5454` | SHA-256 | 3 |
| mainnet | `veltris-mainnet` | `0x564C544D` | SHA-256 | 3 (**not launched**) |

## Non-consensus limits (policy / transport / storage)

These are **not** consensus rules. A node using different values still agrees on
the same chain — but see finding **F-1** for the interaction risk.

| Symbol | Value | Source | Kind | Hard fork |
|---|---|---|---|---|
| `DEFAULT_MAX_BLOCK_TXS` | `1_000` | `miner.rs:17` | **Miner template limit** — how many txs *this* node puts in a block. Not validated | No |
| `MAX_RECORD_BYTES` | `32 MiB` | `storage_v2.rs:38` | Storage record cap | No |
| `MAX_MESSAGE_BYTES` | `64 MiB` | `p2p.rs:357` | P2P line cap | No |
| `ORPHAN_POOL_LIMIT` | `256` | `chain.rs:93` | Orphan retention | No |
| `DEFAULT_MAX_MEMPOOL_TXS` | `10_000` | `mempool.rs:75` | Mempool capacity | No |
| `DEFAULT_MAX_MEMPOOL_PER_ADDRESS` | `100` | `mempool.rs:78` | Per-sender mempool cap | No |
| `DEFAULT_MIN_RELAY_FEE` | `100` | `mempool.rs:81` | **Relay policy only** — a zero-fee tx is still consensus-valid in a block | No |
| `STORAGE_FORMAT_VERSION` | `2` | `storage_v2.rs` | On-disk record version | No (local) |
| `DEFAULT_MAX_INBOUND` / `_PER_IP` | `128` / `8` | `p2p.rs` | Connection caps | No |

## Duplicated / overlapping definitions

Checked for conflicting definitions of the same concept. Findings:

1. **Difficulty and spacing exist twice** — generic (`GENESIS_DIFFICULTY`,
   `TARGET_BLOCK_TIME_SECS`, `DIFFICULTY_WINDOW` in `types.rs`) and per-network
   (`DEVNET_*`, `BETA_*` in `network.rs`). They do **not** conflict: the
   per-network accessors (`Network::genesis_difficulty()`,
   `target_block_time_secs()`, `difficulty_window()`) are the authority used by
   `Chain::next_difficulty`, and the `types.rs` values serve testnet/mainnet.
   **Risk:** a maintainer editing the `types.rs` constant may believe they changed
   all networks. *Not consolidated in this phase (out of scope).*
2. **Supply cap expressed twice** (`MAX_SUPPLY_VLTR` and `MAX_SUPPLY_STARDUST`) —
   derived, not conflicting (`STARDUST` = `VLTR * STARDUST_PER_VLTR`).
3. **Reward expressed twice** (`INITIAL_BLOCK_REWARD_VLTR` / `_STARDUST`) —
   derived, not conflicting.
4. **No conflicting definitions found** for genesis sentinels, magic values, or
   protocol version. `MIN_SUPPORTED_PROTOCOL` and `MAX_SUPPORTED_PROTOCOL` are
   derived from `PROTOCOL_VERSION`, not typed a second time.

## Constants with no test pinning them

- `GENESIS_TIMESTAMP` is pinned only indirectly (through genesis hash equality).
  Adequate: changing it changes the genesis hash, which fails load.
- The `era >= 64` guard in `block_reward_stardust` is **unreachable in practice**:
  every height past `FINAL_SUBSIDY_HEIGHT` (940,000, in era 4) already returns 0.
  Harmless defensive code; noted so it is not mistaken for the emission
  terminator, which is `FINAL_SUBSIDY_HEIGHT`.
