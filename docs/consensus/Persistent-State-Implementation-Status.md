# Persistent Economic State — Phase 106

Replaces the in-memory economic state with **durable, crash-safe** storage in
[`src/econ_store.rs`](../../src/econ_store.rs). A node now survives shutdown and
restart **without replaying the entire chain**, and the reloaded state is
byte-for-byte equivalent to a full replay.

**Storage only — consensus is byte-for-byte identical to Phase 105.** The frozen
header, serialization, `txid`/`wtxid`, the Merkle algorithm, authorization, the
UTXO semantics, and the subsidy/issuance logic are all untouched (this module only
*reads* them via [`crate::utxo`] and [`crate::econ_block`]).

## Persisted state

An [`EconSnapshot`] holds everything needed to resume:

| Field | Purpose |
|---|---|
| UTXO set | authoritative economic state (`crate::utxo::UtxoSet`) |
| undo window | most-recent [`BlockUndo`]s (verbatim from Phase 103), each annotated with the block's `net_issuance` |
| cumulative issuance | running minted total (`u64` Stardust) |
| validated economic height | the tip height (0 = genesis, no economic blocks) |

Nothing derived/redundant is persisted — no fee cache, no per-height subsidy table,
no work. Coinbase metadata (`is_coinbase`, `height_created`) rides inside each
`Utxo` because the maturity rule needs it; it is part of the UTXO, not redundant.
The undo window is bounded to `MAX_UNDO_RETENTION` (= `MAX_REORG_DEPTH` 1000, spec
§12); the UTXO set stays complete regardless.

## Storage format (little-endian, three CRC-32C-guarded sections)

```text
header (76 bytes):
  0..4    file magic "VESS"
  4..8    format version (= 1)              ← deterministic storage versioning
  8..16   validated economic height (u64)
  16..24  cumulative issuance (u64)
  24..32  UTXO count (u64)
  32..40  undo count (u64)
  40..72  state commitment (BLAKE3-32)      ← consistency marker
  72..76  header CRC-32C over [0,72)
UTXO section:  UTXO_count × 86-byte entry (OutPoint 36 ‖ Utxo 50, sorted) + 4-byte CRC-32C
undo section:  undo_count × variable record (height ‖ removes ‖ restores ‖ net_issuance) + 4-byte CRC-32C
```

The **state commitment** is `BLAKE3("Veltris/econ-state/1" ‖ version ‖ height ‖
issuance ‖ UtxoSet::commitment ‖ undo records)`. It is stored in the header and
**recomputed on load** — a semantic consistency check independent of the CRCs.

## Commit flow

`EconStore::connect(child, undo, net_issuance, new_height, new_cumulative_issuance)`
— exactly the fields [`crate::econ_block::validate_economic_block`] returns:

1. enforce `new_height == height + 1` and `new_cumulative_issuance ≤ MAX_SUPPLY`;
2. build the next snapshot (new UTXO set, push `(undo, net_issuance)`, trim the undo
   window to the retention cap);
3. `save`: encode → write to `*.tmp` → `fsync` → `rename` over the file → `fsync`
   the directory;
4. only then swap the in-memory snapshot.

**The atomic `rename` is the commit.** A crash leaves either the complete previous
file or the complete new one — never an intermediate. A stale `*.tmp` from a crashed
write is never read and is cleared before the next write. If `save` fails, the
in-memory state is left unchanged (the old file is still the committed one).

`EconStore::disconnect()` (reorg primitive) pops the tip undo, restores the parent
UTXO set via the Phase-103 `disconnect_block`, reverses issuance by the block's
`net_issuance`, decrements the height, and commits the same atomic way.
`MissingUndo` if no undo is retained for the tip.

## Recovery flow (startup)

`EconStore::open` → `load` → `decode`, which:

1. checks the file magic (`BadFileMagic`) and format version (`UnsupportedVersion`);
2. verifies the header CRC (`HeaderCrcMismatch`), the UTXO-section CRC
   (`UtxoCrcMismatch`), and the undo-section CRC (`UndoCrcMismatch`);
3. detects truncation / an interrupted commit (`Truncated`) and trailing bytes
   (`TrailingBytes`), bounding every declared count against the remaining bytes
   before allocating;
4. recomputes the state commitment and rejects a mismatch (`ConsistencyFailure`);
5. `verify_consistency` cross-checks invariants (undo count ≤ height ≤ cap, issuance
   ≤ cap, tip undo height == state height).

**The loader never silently repairs.** Any corruption is a typed rejection.

## Deterministic verification (persistence == replay)

`replay_economic_state(genesis_utxos, blocks, chain_id)` re-runs
`validate_economic_block` over a block sequence and returns the authoritative
`ReplayedState` (UTXO set, issuance, height). `verify_replay_equivalence(snapshot,
replayed)` asserts the persisted snapshot matches — differentiating an
`IssuanceMismatch` from a UTXO/height `ConsistencyFailure`. A test confirms the
store's state (before and after restart) equals the replay.

## Error model (typed, differentiated)

`Io`, `BadFileMagic` (corrupted database), `UnsupportedVersion` (version mismatch),
`Truncated` (incomplete commit / truncated database), `TrailingBytes`,
`HeaderCrcMismatch` (corrupted metadata), `UtxoCrcMismatch` (corrupted UTXO),
`UndoCrcMismatch` (corrupted undo), `ConsistencyFailure` (consistency failure),
`IssuanceMismatch` (issuance mismatch), `MissingUndo` (missing undo),
`MissingUtxo` (missing UTXO on undo apply).

## Tests (21 in `src/econ_store.rs`)

**Positive:** encode/decode round-trip + determinism; restart after one block;
restart after many blocks; restart after disconnect; repeated restart; replay
equivalence (incl. after restart); apply → disconnect → restart identity; stale-temp
does not affect the committed state; interrupted commit leaves the old state.
**Negative:** bad magic; version mismatch; truncated database; corrupted metadata
(header CRC); corrupted UTXO (UTXO CRC); corrupted undo (undo CRC); corrupted
commitment (consistency); trailing bytes; disconnect without undo (`MissingUndo`);
issuance mismatch vs replay. **Regression:** the P105 validation and P102 body Merkle
root behave exactly as before; a known CRC-32C vector.

## Deferred work (out of scope for this phase)

- **Incremental/delta persistence.** The store rewrites the whole image per commit
  (simplest provably-atomic model). Delta logs + periodic snapshots are a future
  optimization; the on-disk *format version* is in place for it.
- **Chain-reorg driver** (connect/disconnect orchestration across a fork — the
  `disconnect` primitive exists here; the driver that walks to a common ancestor and
  re-validates the new branch is a later phase).
- **Single-writer directory lock** (the header store already has one via
  `frozen_runtime`; wiring the economic store into that runtime is a later phase).
- **Mempool, wallet, RPC, body networking, explorer, mining-pool integration, and
  the public economic testnet.**
