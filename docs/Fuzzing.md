# Veltris — Fuzzing, Property Testing & Parser Hardening

Veltris mutates untrusted inputs to show it does not panic, hang, accept invalid
state, leak secrets, or diverge. Fuzzing is not yet *continuous*: that, with a
published clean run of ≥ 1 CPU-week, is Mainnet-Criteria M-20, which is not met.
There are two ways to run the **same** target bodies (`veltris::fuzz::*`):

- **Windows / any-stable-Rust / CI:** the `fuzz-smoke` binary (deterministic,
  seeded mutation). No nightly, no sanitizers.
- **Linux / macOS (deep):** `cargo fuzz` (libFuzzer) using the targets in
  `fuzz/fuzz_targets/`.

Both drive identical logic, so a bug found either way reproduces in the other.

---

## Targets

There are 23 targets in two sets. They are kept apart on purpose: the first set
is the one M-20 names, and the second does not change that.

| set | targets | `fuzz-smoke` selector | code |
|---|---|---|---|
| **M-20 set** (prototype stack) | 14 | `--target m20` | `veltris::fuzz::targets()` |
| **shipped-stack hardening** (`veltris-node`) | 9 | `--target shipped` | `veltris::fuzz::shipped::targets()` |
| both | 23 | `--target all` (the default) | `veltris::fuzz::all_targets()` |

### The M-20 set (14, prototype stack)

`tx_json`, `tx_verify`, `block_json`, `block_validate`, `merkle_proof`,
`p2p_message`, `rpc_route`, `explorer_decode`, `wallet_json`, `chain_json`,
`index_recovery`, `pool_share`, `mining_template`, `veltrishash_input`.

These are "the 14 targets" of Mainnet-Criteria M-20, unchanged; a unit test
(`m20_registry_is_unchanged`) pins the set and its order. They exercise the
earlier prototype stack (JSON transactions and blocks, the legacy P2P and RPC,
the legacy wallet), not `veltris-node`.

Each asserts: **no panic**, **no unbounded allocation**, **deterministic output
for identical input** (pure targets are double-run), **no invalid tx/block
accepted**, **no supply-cap bypass**, **no nonce replay**, **no cross-network
acceptance**, **no private-key leak**, and **parser failure leaves state
unchanged**.

### Shipped-stack hardening (9, `veltris-node`)

Added in commit `e034002`, beside the M-20 set and not in place of any of it.
They cover what `veltris-node` reads from peers and from its data directory:

| target | input | production entry points |
|---|---|---|
| `vfp1_frame` | header-protocol frame | `frozen_p2p::{frame_total_len, decode_message, respond_bytes}` |
| `vbp1_frame` | block-body-protocol frame | `body_p2p::{frame_total_len, decode_message, respond_bytes}`, then header and body decoding of a delivery |
| `vtp1_frame` | transaction-relay frame | `tx_p2p::{frame_total_len, decode_message, respond_bytes}`, then transaction decoding of a delivery |
| `econ_tx` | relayed transaction bytes | `Transaction::deserialize`, then `Mempool::admit` |
| `econ_body` | delivered block-body bytes | `BlockBody::deserialize`, then `validate_economic_block` |
| `vwlt_wallet` | `wallet.vwlt` | `WalletDocument::decode` |
| `send_request` | `send/` request and journal files | `send::parse_request`, the journal parse, `Address::decode`, `parse_amount`, `parse_fee` |
| `node_toml` | `node.toml` | `NodeConfig::from_toml` |
| `seed_list` | `seeds` / `peers` / `relay_peers` entries | `NodeConfig::validate`, `NodeConfig::peers_for` |

Frames end in a CRC-32C and wallet files in a BLAKE3 integrity hash, so the
frame and wallet targets read a leading **mode byte**: even, the bytes go to the
decoder as they are; odd, the harness computes the checksum the way any peer or
file writer can, and the decoder still verifies it.

Each asserts no panic, and that an accepted input re-encodes to exactly the
bytes it came from; size bounds hold; a responder answers with a frame its own
decoder accepts; an admitted transaction or accepted block verifies
independently (signatures, fees, coinbase ceiling, issuance) and its undo record
restores the parent; a configuration that validates can be dialled; and no
wallet secret reaches `Debug` output. The module documentation in
`src/fuzz/shipped.rs` lists what each target does not cover.

**Status:** these targets have had only short runs (a deterministic `fuzz-smoke`
sweep and about 60 s of `cargo fuzz` each). That is hardening, not M-20
evidence. M-20 is unchanged and still refers to the 14 targets above.

## Windows / CI: `fuzz-smoke`

```
# build once
cargo build --release --bin fuzz-smoke

# run every target, all 23 (seed corpus + N seeded mutations each)
target/release/fuzz-smoke --target all --seed 1 --iterations 2000

# only the M-20 set, or only the shipped-stack set
target/release/fuzz-smoke --target m20
target/release/fuzz-smoke --target shipped

# one target, harder
target/release/fuzz-smoke --target tx_verify --seed 42 --iterations 200000

# regenerate the seed corpus under fuzz/corpus/<target>/ (takes --target too)
target/release/fuzz-smoke --write-corpus

# reproduce a saved crash (also printed automatically on failure)
target/release/fuzz-smoke --target <name> --input fuzz/artifacts/<file>
```

On any failure `fuzz-smoke` saves the crashing input to `fuzz/artifacts/`,
prints the violation, and prints a reproduction command; it exits non-zero.

A short deterministic sweep also runs under `cargo test`
(`veltris::fuzz::tests::smoke_all_targets_clean` for the M-20 set,
`veltris::fuzz::shipped::tests::smoke_all_shipped_targets_clean` for the
shipped-stack set), so plain `cargo test` includes a fuzz smoke on every
platform.

## Linux / macOS: `cargo fuzz` (libFuzzer)

```
# one-time
rustup toolchain install nightly
cargo install cargo-fuzz

# list + run (uses fuzz/corpus/<target>/ as the seed corpus)
cargo +nightly fuzz list
cargo +nightly fuzz run tx_verify -- -max_total_time=60
cargo +nightly fuzz run vtp1_frame -- -max_total_time=60

# reproduce a crash libFuzzer wrote to fuzz/artifacts/<target>/
cargo +nightly fuzz run tx_verify fuzz/artifacts/tx_verify/<crash>
```

The `fuzz/` crate is **not** part of the root build (the root has no
`[workspace]`); it links the parent `veltris` lib and wraps each
`veltris::fuzz::*` body as a libFuzzer binary.

> libFuzzer is unavailable on Windows — use `fuzz-smoke` there. The `fuzz/`
> targets are kept ready for Linux CI / nightly runs.

## Property tests

`tests/properties.rs` (run by `cargo test`) checks: serialize→deserialize round
trips; tx-id and block-hash determinism; Merkle proof verification (and
tamper-rejection); **balance conservation** (Σ balances = total supply);
**supply monotonicity + cap**; mempool nonce ordering; **reorg index == full
rebuild**; **header-first sync == full-block sync**; and VeltrisHash CPU
determinism. CUDA==CPU is covered by the gpu-miner test
`cuda_backend_matches_cpu_and_frozen`.

## Resource limits (parser hardening)

This table and the two paragraphs after it describe the **prototype stack**.
The shipped stack's bounds live in its own modules: a 4 MiB frame
(`MAX_MESSAGE_SIZE`) in each of VFP1, VBP1 and VTP1; a 1,000,000-byte block body
(`MAX_BLOCK_BODY_BYTES`, a consensus rule of the economic stack — Mainnet-Criteria
M-01); an 8 MiB wallet file (`MAX_WALLET_FILE_BYTES` in `econ_wallet_store`); and
a 4 KiB `send/` request (`MAX_REQUEST_BYTES`).

| Input | Limit | Where |
|---|---|---|
| P2P message | 64 MiB (`MAX_MESSAGE_BYTES`) | `p2p::read_line_capped` (Phase 51) |
| HTTP request body | 16 MiB (`MAX_HTTP_BODY_BYTES`) | `rpc::read_body_capped` — used by rpc, explorer, faucet, pool (Phase 52) |
| Wallet file | 64 KiB (`MAX_WALLET_FILE_BYTES`) | `Wallet::load_from_file` (Phase 52) |
| Served block batch | 500 blocks (`MAX_SERVED_BATCH`) | `p2p` |
| Block tx count (mined) | 1000 (`DEFAULT_MAX_BLOCK_TXS`) | miner |

`chain.json` / `index.json` are **operator-local trusted data**, not network
inputs, and `chain.json` legitimately grows with the chain — so they are not
size-capped (a cap would bound chain length, which is consensus-adjacent). A
corrupt index is rebuilt; a corrupt chain fails to load cleanly.

**No resource limit added here changes consensus.** A per-block *serialized-size
or tx-count consensus rule* would change consensus (it would make some otherwise
valid blocks invalid) and is therefore **not** applied — flagged as a future
coordinated-upgrade item.

## Corpus & artifacts

- `fuzz/corpus/<target>/` — seed inputs. For the M-20 set: valid txs, invalid
  signatures, valid blocks, invalid-PoW blocks, malformed JSON, oversized
  payloads, valid and forged Merkle proofs, cross-network identities, and
  corrupt wallet/chain/index examples. For the shipped-stack set, each target's
  own seeds: every message type of each protocol in both modes, a signed spend
  and a coinbase, two valid block bodies, a synthetic wallet file (dummy key
  only), a request and a journal, two configurations, and seed entries
  (documentation-range addresses only). Regenerate with
  `fuzz-smoke --write-corpus`.
- `fuzz/artifacts/` — minimized crashing inputs (one per bug) with a matching
  regression test. Empty as of Phase 52.

## CI

`.github/workflows/fuzz.yml` runs a short deterministic `fuzz-smoke` sweep
(`--target all`, so both sets) on every push. A longer nightly libFuzzer run on Linux is documented in that file's
commented `nightly` job.
