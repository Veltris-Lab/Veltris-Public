# Economic Block Validation Status — Phase 105

> **Superseded in part (later change):** this Phase 105 record describes the 42 M
> cap in force at the time. The later 40M exact-emission consensus change set the
> cap to 40,000,000 VLTR (`4_000_000_000_000_000` Stardust) and made
> `block_subsidy(h)` `0` for every `h > FINAL_SUBSIDY_HEIGHT` (940,000), so the
> subsidy now sums to the cap exactly. The validation pipeline itself is unchanged.

Completes the economic consensus engine in
[`src/econ_block.rs`](../../src/econ_block.rs): a pure, deterministic function
that decides whether an economic block (`height h ≥ 1`) is **fully consensus
valid** or **rejected**, using only the frozen rules of
[`Economic-Consensus-v1.md`](Economic-Consensus-v1.md) (§5, §6, §7.2, §13). It
orchestrates the earlier phases and **changes none of them** — not the frozen
header, block/transaction serialization, `txid`/`wtxid`, the Merkle algorithm, the
UTXO semantics, or the authorization pipeline.

`validate_economic_block(parent, header, body, chain_id, cumulative_issuance_before)
-> Result<EconBlockOutcome, EconBlockError>`.

## Implemented rules

| Rule | Spec | Where |
|---|---|---|
| Genesis is bodyless (`h == 0` rejected) | §0, §5 | guard |
| Canonical body decode + duplicate-`txid` reject | E1, E3 | `BlockBody::deserialize` round-trip |
| Body size `≤ MAX_BLOCK_BODY_BYTES` | E1, §11 | size check |
| **Header ↔ body Merkle** `header.merkle_root == body.merkle_root()` | E4 | direct compare |
| UTXO transition + Ed25519 authorization | E2, E3, E5.1/2/4/5/6/7/8/9 | `utxo::apply_block_authorized` |
| **Coinbase maturity** `h ≥ height_created + 100` | E5.3, §6.1 | `check_coinbase_maturity` |
| **Subsidy schedule / halving** | §0, §6.1 | `block_subsidy` |
| Fee aggregation (checked) | E7 | (from the transition) |
| **Coinbase reward ceiling** `Σcoinbase ≤ subsidy + fees` | E6, §13.1 | ceiling compare |
| Money conservation (`Σin ≥ Σout` per ordinary tx) | E5.8, §13.1 | (in the transition) |
| **Issuance / supply cap** `cumulative ≤ 42 M` | E7, E8, §13.2 | i128-checked accounting |
| Checked arithmetic everywhere | E7 | `checked_add`/i128 |

## Validation pipeline (deterministic, fail-closed, in order)

1. **height ≥ 1** (genesis has no body);
2. **E1/E3** canonical body: `BlockBody::deserialize(body.serialize()) == body`, and size ≤ 1 MB;
3. **E4** `header.merkle_root == BlockBody::merkle_root()`;
4. **E2, E3, E5.1/2/4/5/6/7/8/9** `apply_block_authorized` — coinbase placement/height, double-spend, locktime, amount range, `Σin ≥ Σout`, output creation, pubkey-hash ownership, strict Ed25519 signatures, fee aggregation;
5. **E5.3** coinbase maturity for every spent coinbase output;
6. **E6** coinbase reward ceiling `Σcoinbase ≤ subsidy(h) + total_fees`;
7. **E7/E8/§13** issuance = `Σcoinbase − total_fees`; cumulative capped at 42 M.

**Atomic:** the transition runs on a clone, so any rejection leaves `parent`
untouched (a test asserts `parent.commitment()` is unchanged on rejection).
**Deterministic/replayable:** identical inputs ⇒ identical `EconBlockOutcome` (a
test asserts equality across two runs).

## Reward logic

`block_subsidy(height)` (integer-only, no floating point, one value per height):
`block_subsidy(0) = 0`; for `h ≥ 1`, `era = (h − 1) / 210_000`, subsidy =
`10_000_000_000 >> era` Stardust (`0` once `era ≥ 64`). Reuses the **frozen**
constants `INITIAL_BLOCK_REWARD_STARDUST` and `HALVING_INTERVAL_BLOCKS`, and a test
asserts byte-for-byte equality with `crate::types::block_reward_stardust` across a
range of heights. The coinbase may claim **at most** `subsidy + fees`; claiming
**less** is valid (§6.1) and permanently forgoes the remainder — there is
therefore **no "insufficient reward" rejection**.

## Issuance logic (spec reconciliation)

§8 is explicit: *"issuance counts subsidy only, never fees."* The **net new coins**
per block is `Σcoinbase − total_fees` — the subsidy actually claimed (`≤
block_subsidy(h)` by E6) — because fee-paying transactions destroy `total_fees` of
circulating value that the coinbase re-creates. Cumulative issuance is the running
sum of this quantity (i128 arithmetic to tolerate a fee-burning block), capped at
`MAX_SUPPLY_STARDUST`. This is the only reading consistent with the 42 M cap
(the schedule emits exactly 42 M of subsidy; counting recirculated fees as issuance
would spuriously breach the cap), so §7.2 E8's shorter phrasing (`I += Σ coinbase
outputs`) is read in that light. Documented here rather than silently
reinterpreted — the enforced consensus outcome is unambiguous.

## Error model (typed, differentiated, never collapsed)

`GenesisHasNoBody`, `NonCanonicalBody`, `BodyTooLarge`, **`InvalidMerkleRoot`**,
`State(UtxoError)` (money-creation etc.), `Authorization { tx_index, input_index,
source: AuthError }`, **`PrematureCoinbaseSpend`**, `CoinbaseSumOverflow`,
`RewardCeilingOverflow`, **`ExcessiveReward`** (subsidy/fee/halving over-claims all
land here), `IssuanceOverflow`, **`SupplyExceeded`**, `ArithmeticOverflow`. State
and authorization sources are preserved (delegated to the earlier phases), never
flattened into a generic error.

## Tests (23 in `src/econ_block.rs`)

**Subsidy:** schedule matches the frozen constants; identical to
`block_reward_stardust` across heights; total scheduled issuance ≤ cap. **Positive:**
valid genesis reward, valid halving boundary, valid fee inclusion, valid under-claim,
valid mature coinbase spend, deterministic replay. **Negative:** bad Merkle,
excessive reward, incorrect halving (→ excessive), fee over-claim (→ excessive),
premature coinbase spend, maturity off-by-one boundary, reward-ceiling overflow,
supply-cap exceeded, money creation (→ `State`), bad signature (→ `Authorization`),
genesis-with-body. **Regression:** the validator's child/undo/fees equal
`apply_block_authorized`'s (UTXO + authorization unchanged); the P102 golden body
Merkle root is unchanged; parent untouched on rejection.

## Consensus invariants enforced

1. Money conservation — `Σcoinbase ≤ subsidy + fees`; `Σin ≥ Σout` per ordinary tx.
2. Supply cap — cumulative issuance ≤ `MAX_SUPPLY_STARDUST`, ever.
3. No premine — genesis (h 0) rejected as bodyless; issuance begins at the h 1 coinbase.
4. Header commitment — `header.merkle_root == merkle_root(body)`.
5. Coinbase maturity — no coinbase output spent before `+100` blocks.
6. Deterministic validation & replay — identical block ⇒ identical outcome.
7. No overflow / bounded amounts — checked arithmetic throughout; fail closed.

## Remaining deferred work (out of scope for this phase)

- **Persistent UTXO/undo database** and on-disk layout.
- **Chain-reorg integration** (connect/disconnect across a fork using the undo
  data — the primitives exist in [`crate::utxo`]; the reorg driver is a later phase).
- **Mempool**, **wallet**, **RPC**, **body networking / `getdata`**, explorer, and
  mining-pool integration.
- **Public economic testnet** launch and **mainnet parameters** (still `Unset`).

The frozen header §17 pipeline (PoW/ASERT/MTP/linkage) is assumed to have already
accepted the header upstream; this module is the economic half of block validation.
