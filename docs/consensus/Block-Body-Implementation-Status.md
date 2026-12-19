# Block-Body Implementation Status — Phase 102

Implements the **serialization layer** of
[`Economic-Consensus-v1.md`](Economic-Consensus-v1.md) in
[`src/block_body.rs`](../../src/block_body.rs). **Serialization and commitments
only** — no economic validation exists yet.

## Implemented (Phase 102)

| Item | Spec | Notes |
|---|---|---|
| `TxInput` / `TxOutput` / `Transaction` / `BlockBody` | §4, §6 | fixed-width, LE, one canonical encoding |
| `Transaction::new_coinbase` + `is_coinbase` / `coinbase_height` | §6.1 | **structural** coinbase (null prevout, height in `coinbase_data[0..8]`); no subsidy/fees |
| Transaction serialization (`serialize`) | §4.1 | 136-byte inputs, 41-byte outputs, no varints |
| Id-serialization (`id_serialization`, signatures zeroed) | §4.3 | preimage for `txid` |
| `txid` = `BLAKE3("Veltris/txid/1" ‖ id-ser)` | §4.3 | signature-independent (malleability-free reference) |
| `wtxid` = `BLAKE3("Veltris/wtxid/1" ‖ full-ser)` | §4.3 | commits signatures |
| Merkle root over `wtxid`s | §5 | domain-separated leaf/node, odd-node **promotion** (no duplication), empty ⇒ zero, single ⇒ leaf |
| Block-body serialization | §6 | `tx_count u32 ‖ tx..` |
| Deterministic decoding + structural rejection | §2, §4.1, §6 | rejects wrong length/version, zero counts, unknown `output_type`, trailing bytes, oversized body, **duplicate `txid`** |
| Empty-block (coinbase-only) behavior | §6 | minimal body is `tx_count = 1` |
| Golden reference vectors | — | byte-format + all commitments locked in tests |

Header integration: the frozen 92-byte header is **unchanged**;
`BlockBody::merkle_root()` produces the value that populates `header.merkle_root`
for a block at height ≥ 1. Genesis (height 0) keeps `merkle_root = 0`
(`GENESIS_MERKLE_ROOT`).

## Explicitly stubbed (NOT in Phase 102)

Structural correctness only; every economic rule is deferred and **not** enforced:

- **UTXO set** (creation/spend/lookup/persistence/pruning) — spec §7.
- **Signature verification** (Ed25519 `verify_strict`, sighash) — spec §3, §4.4.
- **Coinbase position / height-binding / maturity / reward ≤ subsidy+fees** — spec §6.1.
- **Fees, subsidy, issuance cap, money conservation** — spec §6, §8, §13.
- **Amount range / dust (`≥ MIN_OUTPUT_STARDUST`)** — spec §8 (kept out of the
  decoder because it is an economic rule, not an encoding rule).
- **Transaction ordering (topological, coinbase-first)** — spec §6.
- **Locktime / sequence enforcement** — spec §4.5.
- **Reorg / UTXO rewind / fork choice at the economic layer** — spec §12.
- **Body P2P (`getdata`/relay), mempool, wallet, RPC, mining rewards** — later phases.

## How later phases connect

1. **UTXO + transaction validation** consumes `Transaction`/`BlockBody` and adds
   spec §7 (pipeline E1–E8): outpoint lookup, `pkh` match, `verify_strict` over the
   §4.4 sighash, fee/subsidy/conservation, coinbase maturity — as a pure
   `(parent UTXO set, BlockBody) → child set` function, reusing these commitments
   (`txid` for references, `wtxid`/`merkle_root` for the header check).
2. **Body transport** adds a header-to-body message on the frozen P2P (`frozen_p2p`)
   so a synced header's committed body can be fetched and verified against
   `header.merkle_root` via `BlockBody::merkle_root()`.
3. **Mining/runtime** builds a coinbase (`Transaction::new_coinbase`) + selected
   transactions into a `BlockBody`, sets `header.merkle_root = body.merkle_root()`,
   and mines the header through the unchanged frozen pipeline.

None of these later phases change the byte format or commitments frozen here.

## Reference vectors

Canonical fixtures (see `src/block_body.rs` tests):

- **Coinbase** — `new_coinbase(height = 1, tag = 0×24, outputs = [{amount:
  10_000_000_000, type: 0, pkh: 0x11×32}])`.
- **Payment** — `version 1`, one input `{prev_txid: 0x22×32, prev_index: 0,
  pubkey: 0x33×32, signature: 0x44×64, sequence: 0xFFFFFFFF}`, one output
  `{amount: 5_000_000_000, type: 0, pkh: 0x55×32}`, `locktime 0`.
- **Body** — `[coinbase, payment]`.

| Value | Hex |
|---|---|
| coinbase `serialize()` | `01000000010000000000000000000000000000000000000000000000000000000000000000000000ffffffff010000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000ffffffff0100000000e40b54020000000011111111111111111111111111111111111111111111111111111111111111110000000000000000` |
| coinbase `txid` | `88aa218a61b4ecbfe33f656f0bdadec50f7becf40876c38aab4b66a4cbb93660` |
| coinbase `wtxid` | `e2820e0c4a603d0eea782ecad6bf67ee4d55336d97be9e042512248fffc86cf7` |
| payment `serialize()` | `0100000001000000222222222222222222222222222222222222222222222222222222222222222200000000333333333333333333333333333333333333333333333333333333333333333344444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444444ffffffff0100000000f2052a010000000055555555555555555555555555555555555555555555555555555555555555550000000000000000` |
| payment `txid` | `78283bceeb22b0fafd4013399ff4685e85815f151273076249483781b26892c1` |
| payment `wtxid` | `a52fc5dc85ffc27c9d75b989366748366edb62eeea952a81c956db8426bf052b` |
| body `merkle_root` | `3258066711fd1dee39e6fbf5e5c494e4d17b5228c06d4b1c925683330bbe75fd` |

An independent implementation MUST reproduce every value byte-for-byte.
