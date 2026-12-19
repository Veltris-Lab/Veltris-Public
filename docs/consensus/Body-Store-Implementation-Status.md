# Persistent Block Body Store — Phase 109

A durable, crash-safe store for canonical block bodies in
[`src/body_store.rs`](../../src/body_store.rs), plus its integration into the Phase-108
active-chain coordinator ([`src/econ_chain.rs`](../../src/econ_chain.rs)).
**Storage only — no consensus rule changes.** The frozen header, serialization,
`txid`/`wtxid`, the Merkle algorithm, authorization, the UTXO semantics,
subsidy/issuance, economic validation, and reorganization are all untouched; the
store only persists and returns already-validated block bodies.

## Objective

After a restart the pipeline `header → body → economic replay` must work **without
requiring bodies to be re-supplied**. Phase 108 held bodies in memory only; this phase
makes them durable, and wires that durability into the coordinator so restart, replay,
and interrupted-reorg resume all proceed from on-disk state alone.

## Identity

A body is keyed **only** by its header's proof-of-work hash
([`block_validation::header_pow_hash`]) — the same block identity the rest of the node
uses. No second identifier is introduced. Because the header commits the canonical body
through its Merkle root, **at most one canonical body can exist for a given header**;
`store_body` enforces `body.merkle_root() == header.merkle_root` before persisting.

## On-disk format (little-endian; append-only log)

```text
file header (12 bytes, written once):
  0..4    file magic "VBSS"
  4..8    format version (= 1)
  8..12   header CRC-32C over bytes [0, 8)
then a sequence of records, each:
  0..4    record magic "VBRC"
  4..36   key = header_pow_hash (32 bytes)
  36..40  payload length (u32) = 92 (header) + body length
  40..N   canonical 92-byte header ‖ serialized BlockBody
  N..N+4  record CRC-32C over bytes [record_start, end of payload)
```

The record stores the full 92-byte header alongside the body so the store is
**self-verifying**: `verify_store` recomputes both the header→body Merkle binding and
the `header_pow_hash` identity from each record with no external input. Encoding is
deterministic. CRC-32C (Castagnoli) matches the [`frozen_store`]/[`econ_store`]
convention (known vector `crc32c("123456789") == 0xE3069283`).

## Public API (`BodyStore`)

| Method | Behavior |
|---|---|
| `create` / `open` / `open_or_create` | Initialize / recover / either, via `BodyStoreConfig { path, network_magic, pow_params }`. |
| `store_body(header, body) → HeaderId` | Verify round-trip + Merkle, key by `header_pow_hash`, **append** durably. |
| `load_body(key) → StoredBody` | Read + fully re-verify one record (`{ hash, header, body }`). |
| `remove_body(key)` | Compact the log (atomic whole-file rewrite), dropping that key. |
| `has_body(key) → bool` | Membership. |
| `body_hash_index() → Vec<HeaderId>` | All keys, sorted (deterministic). |
| `verify_store() → usize` | Deep integrity pass over the whole file; returns the live body count. |

## Validation before persistence

`store_body` rejects a body unless (1) it survives a `serialize`→`deserialize`
round-trip to an identical `BlockBody`, and (2) its Merkle root equals the header's
`merkle_root`. A second body for an existing key is a `DuplicateBody`.

## Atomicity & crash recovery

- **Append** (`store_body`): a fully-formed, CRC-guarded record is written at the
  logical end and `fsync`ed. A crash mid-append leaves an incomplete final record — a
  *torn tail* — that fails its CRC and is **dropped on the next open**; earlier records
  are never touched.
- **Compact** (`remove_body`): the whole log is rewritten to a sibling `*.tmp`,
  `fsync`ed, and atomically `rename`d over the target (then the directory is `fsync`ed)
  — the same strategy as [`frozen_store`]/[`econ_store`].
- **Open**: the file header (magic/version/CRC) is validated; a bad magic, unsupported
  version, or too-short file is **rejected** with a typed error (the loader never
  repairs earlier data); a torn tail is truncated away and the index rebuilt.

## Error model (`BodyStoreError`, all distinct)

`MissingBody` · `DuplicateBody` · `CrcMismatch { offset }` · `UnsupportedVersion(u32)`
· `Truncated` · `MerkleMismatch { key, header_root, body_root }` · `BadFileMagic` /
`BadRecordMagic { offset }` / `Corruption(String)` (storage corruption) ·
`HeaderMissing` (a record too short to hold a header) · `BadBody(BodyError)` · `Io`.

## Coordinator integration (`econ_chain.rs`)

The coordinator opens a `BodyStore` (`bodies.vbss`) beside the header and economic
stores and now:

- **Persists a body as it becomes economically active** — in `apply_extend` the body is
  made durable **before** the economic commit, and every block of a winning branch is
  persisted **before** a reorg switches economics. Persistence therefore always covers
  the economic height. (Header-only and lighter side-branch blocks are *not* persisted —
  they carry no active economic state.)
- **Reattaches bodies on open** — graph nodes for committed headers are populated from
  the body store, and a reconciling `try_advance` resumes any economics whose body was
  persisted but whose commit did not complete before a crash. This is done from on-disk
  bodies alone; nothing is re-supplied.

The commit order (header → economics → meta binding) and every Phase-108 invariant
(economics never ahead of headers, atomic per-store commits, meta linkage) are
unchanged. Body persistence is independent and additive.

## Restart behavior — the Phase-108 limitation is removed

- **Clean restart**: every active-chain body reloads; `verify_replay()` (a full
  genesis→tip replay) now succeeds **without** re-supplying bodies.
- **Interrupted commit (body durable, economics not)**: on reopen the persisted body is
  reattached and economics auto-resumes to it.
- **Interrupted / completed reorg**: the winning branch's bodies are persisted before
  the switch, so after a restart the reorganized chain is replayable and any pending
  extension resumes — all without external body input.

## Tests

- **`body_store` (20)** — store/load; many bodies + sorted index; restart reload;
  append-after-restart; `open_or_create`; remove-and-compact + restart; remove-absent →
  `MissingBody`; torn-tail recovery; bad file magic; unsupported version; truncated file
  header; corrupt-header-CRC; record-CRC caught by `verify_store`; `HeaderMissing` on a
  short payload; wrong-header → `MerkleMismatch`; duplicate → `DuplicateBody`;
  load-missing → `MissingBody`; multi-transaction body; serialization-unchanged
  regression; CRC-32C vector.
- **`econ_chain` (+4, 26 total)** — restart reloads bodies and `verify_replay` succeeds
  **without re-supply**; body-persisted-but-economics-lagging resumes on restart; reorg
  is replayable after restart without re-supply; applied bodies are persisted while
  header-only blocks are not. All 22 Phase-108 tests continue to pass unchanged.

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings; only the
pre-existing faucet/net-sim/soak/consensus_spec_vectors warnings remain) ·
`cargo test` and `cargo test --release` green (the unrelated legacy `stress`
concurrent-tx flake passes on isolated retry) · `cargo build --release` clean ·
`git diff --check` clean.

## Explicitly out of scope (not begun)

Public P2P block-body networking, mempool, wallet, user-facing RPC, explorer,
mining-pool integration, public economic testnet, and mainnet parameters. Mainnet
placeholders remain `Unset`.
