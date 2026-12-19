# Network Consensus Configuration (verified from code)

> **G-01 DECIDED (Phase 86A): mainnet proof-of-work is VeltrisHash**
> ([record](G-01-PoW-Decision.md)). SHA-256 is **not** valid for mainnet
> consensus. Mainnet consensus lives only on the frozen economic path
> (`veltris-node`, network id `veltris-mainnet`). The legacy `Network::Mainnet`
> described below keeps only its canonical identity (name, chain id, magic); its
> old launch and consensus accessors were retired and now fail closed.

Every statement here was confirmed by reading the source, not by consulting earlier
documentation. File and line references are given so each claim can be re-checked.

**Verified against:** working tree at HEAD `749859e` plus uncommitted Phases 75–79
(no production code changed since `749859e` except a comment in `src/chain.rs`).
The **mainnet** column, genesis note, and test table were re-verified at HEAD
`ea701b1`, after the legacy mainnet accessors were retired.

---

## Authoritative source

All per-network consensus parameters come from **`src/network.rs`**, via
`impl Network`. There is no runtime override and no config key that can change a
network's PoW algorithm, magic, chain id, or genesis timestamp — they are `const fn`.

## Per-network table (verified)

| Parameter | devnet | beta | testnet | **mainnet** | Source |
|---|---|---|---|---|---|
| **PoW algorithm** | **VeltrisHash** | **VeltrisHash** | **SHA-256** | — | `network.rs:218–235` |
| Algorithm identifier | `veltrishash` | `veltrishash` | `sha256` | — | `network.rs:105–110` |
| Scratchpad bytes | 8,192 | 65,536 | — | — | `network.rs:28,60` |
| Iterations | 16 | 32 | — | — | `network.rs:31,63` |
| Chain id | `veltris-devnet` | `veltris-beta` | `veltris-testnet` | `veltris-mainnet` | `network.rs:153–160` |
| Network magic | `0x564C5444` | `0x564C5442` | `0x564C5454` | `0x564C544D` | `network.rs:163–170` |
| Genesis timestamp | 1735689600 | 1760000000 | 1740000000 | — | `network.rs:174–181` |
| Genesis difficulty | 2 | 2 | 3 | — | `network.rs:239–245` |
| Target block time | 15 s | 30 s | 150 s | — | `network.rs:247+` |
| Difficulty window | 20 | 20 | 100 | — | `network.rs` |
| P2P / RPC / explorer ports | 9333/8645/8650 | 9633/8945/8950 | 9433/8745/8750 | — | `network.rs:184–211` |
| Launchable? | yes | yes | yes | **NO — refused** | `node.rs:1029` |

**Mainnet column:** `—` means the legacy accessor **fails closed** (panics)
instead of returning a value; legacy `Network::Mainnet` keeps only its chain id
and magic. Mainnet's actual consensus parameters are the frozen economic ones in
`genesis.rs` and `econ_node/mainnet.rs` (VeltrisHash, 16 MiB scratchpad, `2^19`
iterations, genesis `nBits` `0x1F080000`). Its genesis timestamp and nonce stay
unset until the public genesis ceremony, and its ports and seeds are not decided.

### Initial target representation

Difficulty is **not** a compact/nBits target. It is a count of required **leading
`'0'` hex characters** in the PoW hash (`types.rs::hash_meets_difficulty`), and
block work is `16^difficulty` (`types.rs::block_work`). "Initial target" therefore
means: devnet/beta require 2 leading zeros, testnet requires 3. (Legacy mainnet
has no difficulty here; see the mainnet column note above.)

### Difficulty adjustment (identical algorithm, per-network parameters)

`chain.rs::next_difficulty` retargets **only** when
`tip.height >= window && tip.height % window == 0`; `types.rs::adjust_difficulty`
then moves ±1 versus the target block time and clamps to
`[MIN_DIFFICULTY=1, MAX_DIFFICULTY=12]`.

## Genesis construction (verified)

`types.rs::Block::genesis_for(network)` builds a deterministic genesis, cached per
network in a `OnceLock`. Validation (`validate_with_pow`, height 0) requires:
`prev_hash == "GENESIS"`, difficulty within `[MIN,MAX]`, and **no transactions**
(no premine). `Chain::load` pins the genesis by **full equality** against
`genesis_for`, so a wrong-genesis data directory is refused. For legacy
`Network::Mainnet`, `genesis_for` fails closed instead
(`types.rs::legacy_mainnet_genesis_fails_closed`).

Each network's genesis differs because the **genesis timestamp** and (for
VeltrisHash networks) the **network magic** feed the hash.

> **Observation — the legacy mainnet genesis timestamp is retired.** The old
> placeholder (`1_750_000_000`, 2025-06-15) no longer exists: the accessor now
> fails closed. Mainnet's genesis timestamp and nonce remain unset until the
> public genesis ceremony (see
> [Genesis-Time-Decisions.md](Genesis-Time-Decisions.md)).

## Signature domain behavior (verified)

`types.rs::Tx::signable_bytes`:

```rust
format!("{}|{}|{}|{}|{}|{}",
        self.from, self.to, self.amount, self.fee, self.nonce, self.timestamp)
```

Signatures bind: **sender, recipient, amount, fee, nonce, timestamp**.
Signatures do **not** bind: **network, chain id, protocol version, transaction
type, or any domain prefix.** Consequences are analyzed in
[Signature-Domain-Separation.md](Signature-Domain-Separation.md).

## Validation path (verified — single implementation)

There is exactly **one** validation path, used by every consumer:

1. `Chain::validate_next_block` → `Block::validate_with_pow(self.network.pow_algorithm())`
2. `Block::validate_with_pow` → `self.pow_hash(algo)` → `types.rs::pow_hash`
3. `pow_hash` dispatches: `Sha256 => compute_hash()`; `Veltrishash{..} => veltris_hash(input, params)`

**The algorithm is always taken from `self.network.pow_algorithm()`** — never from
the block, never from a peer, never from config. A block cannot declare its own
algorithm, so an attacker cannot select a weaker one.

Consumers all funnel through the same path: live block acceptance, `submit_block`,
batch `apply_blocks`, **startup replay** (`load_on_network*` re-validates the whole
chain), and storage v2 cold load.

## Mining backend support (verified)

| Component | Algorithm source | Notes |
|---|---|---|
| `node` internal mining | `chain.network().pow_algorithm()` | Same source as validation |
| `miner` (CPU) | Template from node RPC | Grinds against the node's algorithm |
| `gpu-miner` (CUDA) | **VeltrisHash only** | Refuses SHA-256 templates; CPU-reverifies every candidate before submission (`cpu_reverification_rejects_wrong_gpu_digest`) |
| `pool` | Forwards to node | Node re-validates every share/block |

**Miner/validator agreement is structural**: miners obtain the template from the
node and the node re-validates every submission with its own algorithm. A miner
using the wrong algorithm produces blocks the node rejects — it cannot corrupt the
chain (`types.rs::wrong_pow_algorithm_rejected`).

> **Historical note:** while legacy mainnet was configured for SHA-256, the
> VeltrisHash-only `gpu-miner` could not have mined it with the shipped miner.
> That configuration is retired; mainnet PoW is VeltrisHash (G-01).

## Configuration defaults (verified)

`node.rs` resolves CLI > config > default. `--network`/`network` selects the
profile; **no config key can alter a profile's consensus parameters**. Unknown TOML
keys are rejected. `--network mainnet` is refused before any listener binds
(`node.rs:1029`).

## Test coverage of this configuration (verified present)

| Assertion | Test |
|---|---|
| testnet uses SHA-256; difficulty 3 / 150 s / window 100 | `network.rs::testnet_consensus_parameters_unchanged` |
| testnet still SHA-256 (independent assertion) | `types.rs::testnet_still_uses_legacy_sha256` |
| legacy mainnet keeps only its canonical identity (name, chain id, magic) | `network.rs::legacy_mainnet_keeps_its_canonical_identity` |
| each of the 8 retired legacy mainnet accessors fails closed | `network.rs::mainnet_*_fails_closed` (one test per accessor) |
| legacy mainnet PoW selection fails closed | `tests/pow_consistency.rs::legacy_mainnet_pow_selection_fails_closed` |
| legacy mainnet genesis fails closed | `types.rs::legacy_mainnet_genesis_fails_closed` |
| frozen mainnet profile carries VeltrisHash params (16 MiB, `2^19`), magic, no premine | `econ_node::tests::the_mainnet_profile_carries_the_frozen_mainnet_values` |
| beta is isolated and memory-hard | `network.rs::beta_is_isolated_and_uses_memory_hard_pow` |
| devnet params reduced, magic bound | `network.rs::devnet_consensus_parameters_are_reduced` |
| chain id / magic pairwise distinct (all four); genesis ts / all ports pairwise distinct (devnet, beta, testnet) | `network.rs::networks_have_distinct_identity_fields` |
| devnet genesis valid at its difficulty | `types.rs::genesis_is_valid_at_the_networks_difficulty` |
| genesis hash differs per network (devnet, beta, testnet) | `types.rs::genesis_hash_differs_per_network` |
| wrong algorithm rejected | `types.rs::wrong_pow_algorithm_rejected` |
| devnet mines+validates VeltrisHash | `types.rs::devnet_mines_and_validates_veltrishash_blocks` |
| cross-network isolation | `tests/cross_network.rs` (5 tests) |

**Note for implementers:** the legacy `Network::Mainnet` launch and consensus
accessors fail closed by design, and the `*_fails_closed` tests above are the
tripwire. Mainnet consensus changes belong to the frozen economic path, not to
these accessors.

## Documentation-vs-code check

At the time of this check, Phase 79's statement that mainnet runs SHA-256 (G-01)
was **confirmed correct** at `network.rs:233`. No discrepancy between
documentation and code was found in any parameter checked above.

The code then flagged the situation as provisional — `network.rs:214–216`:
*"testnet and mainnet stay on the legacy SHA-256 hash for now."* *Since then:*
G-01 decided VeltrisHash for mainnet, and the legacy SHA-256 mainnet
configuration was retired (it now fails closed).
