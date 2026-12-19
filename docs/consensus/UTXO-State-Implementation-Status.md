# UTXO State Implementation Status — Phase 103

Implements the **deterministic UTXO state transition** and the **non-signature**
portions of transaction/block validation from
[`Economic-Consensus-v1.md`](Economic-Consensus-v1.md) §7, in
[`src/utxo.rs`](../../src/utxo.rs). It consumes the Phase-102 block-body types
([`src/block_body.rs`](../../src/block_body.rs)) **without changing their
serialization**. A block accepted here is **not** fully consensus-valid — see
[deferred rules](#explicitly-deferred-not-validated-here).

## State model

- `OutPoint { txid[32], index u32 }` — ordered deterministically by `(txid,
  index)` (`txid` compares lexicographically).
- `Utxo { amount, output_type, pkh, height_created, is_coinbase }` — carries the
  `height_created`/`is_coinbase` metadata the deferred coinbase-maturity rule
  needs.
- `UtxoSet` — a `BTreeMap<OutPoint, Utxo>`, so iteration, the state commitment,
  and undo are **independent of hash-map randomization**. Methods: `new`,
  `from_entries`, `len`, `is_empty`, `contains`, `get`, `insert`, `remove`,
  `iter` (ascending), `total_value` (u128), `commitment`.
- **Diagnostic state commitment** — `BLAKE3("Veltris/utxo-commitment/1" ‖ len ‖
  sorted entries)`. Deterministic, domain-separated, **not consensus**, and
  **never placed in the frozen header**.

## Implemented validation (in spec order)

`apply_block(parent, body, height) -> ApplyOutcome`:

1. **E2 coinbase** — `tx[0]` must be a coinbase; no other transaction may be;
   `coinbase_height() == height`.
2. Precompute every block-created outpoint → its transaction index (for
   forward-reference classification).
3. Per transaction, in block order, against a **clone** of `parent`:
   - non-coinbase: transaction-local **duplicate-input** rejection; **locktime**
     (E5.6, §4.5 — enforced only if `locktime > 0` **and** some input is
     non-final); per-input resolve/spend (**E5.1** exists/unspent, **E5.2** no
     double-spend, **forward-reference** rejected) with **checked** input sum;
   - **amount range** `[MIN_OUTPUT_STARDUST=1, MAX_SUPPLY_STARDUST]` on every
     output (E5.7, §8 dust), **checked** output sum;
   - non-coinbase: `Σout ≤ Σin` (**E5.8**) and `fee = Σin − Σout` accumulated with
     checked arithmetic (E7);
   - create outputs (**E5.9** / coinbase outputs) as coins with `height_created =
     height`, `is_coinbase` set; reject **overwrite** of an existing outpoint
     (BIP30-style) and **duplicate created outpoint**.
4. Build **undo** and return `{ child, undo, total_fees, created, spent,
   unverified_inputs, level }`.

`level` is always `ValidationLevel::NonSignatureStateTransition`, and
`unverified_inputs` counts every input whose signature was **not** checked — so a
caller cannot mistake this for full validity.

### Topological ordering

Same-block spends are permitted (spec §6): an output created by an earlier
transaction is spendable by a later one (it is in the working set immediately
after creation). A **forward reference** (spending an outpoint created by a
later-indexed transaction, or by the same transaction) is rejected
(`ForwardReference`); cycles are impossible because they require a forward
reference.

## Atomicity

`apply_block` validates and mutates a **clone** of the parent; on any error the
original `parent` is untouched (no partial mutation, no best-effort rollback).
Correctness is favored over optimization, as the spec permits. A dedicated test
asserts a failing block leaves `parent.commitment()` unchanged.

## Undo model & disconnect

`BlockUndo { height, remove: Vec<OutPoint>, restore: Vec<(OutPoint, Utxo)> }` is
the **net** effect:

- `remove` = the net-new outpoints the block created **and that survived** to the
  child (creation order);
- `restore` = the **parent** coins the block consumed (consumption order);
- a coin **created and spent within the same block** is net-neutral and appears in
  neither.

`disconnect_block(child, undo) -> parent` removes each `remove` outpoint (must
exist) and reinserts each `restore` coin (must not already exist), else
`StateUndoMismatch` — undo is **not trusted blindly**. `disconnect(apply(parent,
body).child, undo)` returns **exactly** `parent` (verified by entry equality,
state commitment, total value, and count).

## Fee calculation

`fee = Σ(resolved input amounts) − Σ(output amounts)` per non-coinbase
transaction, `≥ 0` (else `OutputsExceedInputs`), summed with checked arithmetic
into `total_fees`. The coinbase collects fees economically, but the **reward
ceiling is not enforced here** (deferred).

## Error model (typed, no panics)

`EmptyBlock`, `CoinbaseNotFirst`, `MultipleCoinbase`, `CoinbaseHeightMismatch`,
`DuplicateInput`, `MissingUtxo`, `AlreadySpent`, `ForwardReference`,
`AmountOutOfRange`, `InputSumOverflow`, `OutputSumOverflow`, `FeeOverflow`,
`OutputsExceedInputs`, `LocktimeNotMet`, `OverwriteExistingUtxo`,
`DuplicateCreatedOutpoint`, `StateUndoMismatch`.

## Explicitly deferred (NOT validated here)

- **Ed25519 signature verification** and the **sighash** (§3, §4.4) — Phase 104.
- **Pubkey-hash ownership** `BLAKE3(pubkey) == pkh` (E5.4) — Phase 104.
- **Coinbase maturity spending** (E5.3) — the `is_coinbase`/`height_created`
  metadata is **stored now**; the spend-time check is a later phase (per the phase
  brief's data-model note).
- **Coinbase reward ceiling** `Σcoinbase ≤ subsidy + fees` (E6) and the **issuance
  cap** (E8) — need the subsidy schedule wiring; a later phase.
- **Header↔body Merkle check** (E4) — belongs to the block-connection layer that
  combines the frozen header pipeline with this engine.
- **Persistence, chain-reorg integration, mempool, wallet, RPC, body networking.**

### Sequence reconciliation

Per §4.5 the `sequence` field is **reserved** and has **no consensus meaning in v1
other than gating absolute-locktime finality** (relative locktime is deferred).
There is therefore **no standalone "invalid sequence" rule**; the sequence
semantics implemented and tested here are exactly the locktime-finality
interaction (all-final ⇒ locktime ignored; a non-final input ⇒ locktime enforced).

## How Phase 104 (signatures) attaches

Phase 104 adds, inside the per-input step (between E5.2 resolution and E5.9
apply), **without changing serialization or UTXO semantics**:

1. compute the §4.4 sighash for the input from the transaction + the resolved
   `Utxo` (the spent amount/`pkh` are already available at that point);
2. check `BLAKE3("Veltris/pkh/1" ‖ input.pubkey) == coin.pkh` (E5.4);
3. `Ed25519.verify_strict(sighash, input.signature, input.pubkey)` (E5.5);
4. on success, decrement `unverified_inputs` accounting and raise `level` to a
   full-validation variant.

The UTXO transition, undo, fees, ordering, and commitments are unaffected; only
the accept/reject decision gains the signature gate. Coinbase maturity (E5.3) and
the reward ceiling (E6) attach similarly, reusing the stored metadata and a
subsidy function.

## Golden vectors (locked in `src/utxo.rs` tests)

Fixture: parent = one 1000-Stardust coin at `(0x22×32, 0)`; block = `[coinbase(h=1,
10_000_000_000), spend(0x22×32:0 → 900 to 0x55×32)]` at height 1; fee = **100**.

| Value | Hex |
|---|---|
| parent `commitment` | `6380a05908358a7a6ea31c1216c50a25f363beabe641a7e8aa8a871e54153421` |
| child `commitment` | `6831bbcb6b9732116b04fbe509fecff09277eff49441545a075f5f978aea2949` |
| undo `commitment` | `b87eca095d3d4e5e028eb12446513e784d620979961212bd1e506ff9b8d1ef25` |

OutPoint ordering is `(txid lexicographic, then index)` — golden-tested.
