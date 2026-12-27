# Consensus Surface — the shipping economic chain

Every rule that can affect whether two honest nodes accept the same block,
transaction, chain tip, work total, balance, reward, fee, or supply figure, **on
the chain this node actually runs**.

**This is the authoritative surface.** The node's validation path is
`econ_chain.rs` → [`block_validation::validate_header`](../src/block_validation.rs)
for the header and [`econ_block::validate_economic_block`](../src/econ_block.rs)
for the body and state. If this document and
[Consensus-Surface.md](Consensus-Surface.md) disagree, this one describes the
running software; that one describes the **retired prototype**
(`types.rs`, `chain.rs`, `network.rs`, `miner.rs`, `mempool.rs`), whose modules
are still compiled and still tested but are not the economic consensus path.

> The two documents are separate because the two paths enforce **different
> rules** — not different wording for the same rules. A reader who takes the
> prototype surface as a description of this chain will get the proof-of-work
> test, the difficulty rule, the timestamp rules, the transaction model, the
> coinbase maturity and the block-size limit all wrong. The specific
> divergences are itemised in
> [release/M-09-Consensus-Reconciliation-2026-12-27.md](release/M-09-Consensus-Reconciliation-2026-12-27.md).

Chain under description: `veltris-public-testnet-1`, chain id / magic
`0x564C5443`. The frozen spec reference is `Veltris-Consensus-Spec-v1.1`;
section numbers in the Source column are its.

Legend for coverage: **Locked** = an explicit regression test asserts this rule ·
**Indirect** = exercised by a broader test · **Gap** = untested.

---

## 1. The header pipeline (spec §17, validation order)

`block_validation::validate_header` is the single canonical wiring. It consumes
only its explicit inputs — the serialized header, a summary of the parent, the
ancestor timestamps, cumulative parent work, and an **optional** validator clock
— and reads no global, no environment and **no clock of its own**. It is
panic-free for every input, including a byte-for-byte adversarial header.

| # | Rule | Source | Current behavior | Consensus | Hard fork |
|---|---|---|---|---|---|
| 1 | Height | `block_validation.rs` | must be `parent.height + 1` | Yes | Yes |
| 2 | Linkage | `block_validation.rs` | `prev_hash` must equal the parent's hash | Yes | Yes |
| 3 | **Timestamp R1** | `types::median_time_past` (Phase 86B) | must be **strictly greater than** the median time past of the recent ancestor window | Yes | Yes |
| 4 | **Timestamp R2** | `types::MAX_FUTURE_DRIFT_SECS` (Phase 86B) | too far ahead of the validator's clock ⇒ **Deferred, not Rejected** | Yes | Yes |
| 5 | **nBits canonical + bounds** | `compact_target::decode_compact_target` (Phase 87) | the compact target must be canonically encoded and within bounds; a non-canonical encoding is rejected even when it denotes a legal target | Yes | Yes |
| 6 | **nBits expected (ASERT)** | `asert::asert_next_target` + `compact_target::encode_compact_target` (Phase 90/87) | the header's nBits must equal the **ASERT** target for this height, re-encoded compactly — computed **every block** from the genesis anchor, not on a window boundary | Yes | Yes |
| 7 | Header hash | `veltrishash::veltris_hash_from_seed` (Phase 91B) | VeltrisHash over the **frozen header-only preimage** | Yes | Yes |
| 8 | **Proof of work** | `pow_compare::hash_meets_target` (Phase 88) | the hash, read as a **number**, must be `<=` the target decoded from nBits | Yes | Yes |
| post | Chain work | `chain_work::checked_block_work` + `add_work` | cumulative work accumulated per block | Yes | Yes |

Merkle-root and transaction validation (§17.9–§17.10) are deliberately **not**
part of the header pipeline; they belong to the body path in §3 below.

### The three-way outcome

`ValidationOutcome` is `Accepted` | `Rejected` | `Deferred`. **Only Timestamp R2
produces a deferral, and only when a clock is supplied.** Deferral is neither
invalidity nor peer misbehaviour: the caller must retain the block and
re-evaluate as its clock advances. Deterministic re-validation of history
passes `now = None`, which disables R2 entirely, so a replayed chain always
reaches the same verdict. Collapsing `Deferred` into `Rejected` would make a
node's history depend on when it first saw each block.

## 2. Proof of work, in the terms this chain uses

| Rule | Source | Current behavior | Consensus | Hard fork |
|---|---|---|---|---|
| Target representation | `compact_target.rs` | **nBits**, a compact 32-bit encoding of a 256-bit target. Canonicalisation is enforced | Yes | Yes |
| Threshold test | `pow_compare::hash_meets_target` | **numeric comparison** against the target — *not* a count of leading `'0'` characters | Yes | Yes |
| Hash function | `veltrishash.rs` | **VeltrisHash**, memory-hard, mixing the network magic into the seed (domain separation) | Yes | Yes |
| Difficulty rule | `asert.rs` | **ASERT**, an absolutely-scheduled exponential retarget from the genesis anchor, evaluated at every height. No window boundary, no ±1 step, no clamp pair | Yes | Yes |

## 3. The body: structure and limits

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| **Body size limit** | `block_body.rs:30`, enforced `econ_block.rs:230` | **`MAX_BLOCK_BODY_BYTES = 1_000_000`.** A serialized body over this is rejected (spec E1, §11) | Yes | **Locked** — `g02_c39_body_of_exactly_max_block_body_bytes_is_valid` and `g02_c39_body_one_output_over_max_block_body_bytes_is_rejected` assert both sides of the boundary | Yes |
| Canonical serialization | `block_body.rs` | a **frozen canonical binary** encoding, not JSON. `BlockBody::parse` enforces size and canonical form; a non-canonical encoding of the same content is not accepted | Yes | Locked (body parse tests, fuzzed in `fuzz/shipped.rs`) | Yes |
| Transaction version | `block_body.rs:28` | `TX_VERSION = 1` | Yes | Locked | Yes |
| Output type | `block_body.rs:36` | `OUTPUT_TYPE_P2PKH_ED25519 = 0`; 41 bytes per output | Yes | Locked | Yes |
| Sequence | `block_body.rs:34` | `SEQUENCE_FINAL = 0xFFFF_FFFF` | Yes | Locked | Yes |
| **Merkle root** | `block_body::merkle_root_of_wtxids` | binary tree over **wtxids** — not txids. The odd-node rule together with duplicate rejection **defeats CVE-2012-2459** | Yes | Locked | Yes |
| Empty block | `utxo.rs` `EmptyBlock` | a block with no transactions is rejected | Yes | Locked | Yes |

## 4. Transactions: this is a UTXO chain

**Veltris's shipping economic chain spends outputs, not balances.** It has
inputs, outpoints and a UTXO set. Every rule below is enforced by
`utxo::apply_block_authorized`, reached from
`econ_block::validate_economic_block`.

| Rule | Error | Current behavior | Consensus | Hard fork |
|---|---|---|---|---|
| **Double spend within a block** | `DuplicateInput { op }` | two inputs naming the same outpoint ⇒ rejected | Yes | Yes |
| **Spending what does not exist** | `MissingUtxo { op }` | an input naming an unknown outpoint ⇒ rejected | Yes | Yes |
| **Double spend across blocks** | `AlreadySpent { op }` | an input naming an already-spent outpoint ⇒ rejected | Yes | Yes |
| In-block ordering | `ForwardReference` | a transaction may not spend an output created **later** in the same block | Yes | Yes |
| Amount range | `AmountOutOfRange { amount }` | an output amount outside the legal range ⇒ rejected | Yes | Yes |
| **Money creation** | `OutputsExceedInputs { sum_in, sum_out }` | `Σout` may not exceed `Σin`; the difference is the fee | Yes | Yes |
| Arithmetic safety | `InputSumOverflow`, `OutputSumOverflow`, `FeeOverflow` | each sum is checked; overflow is a rejection, never a wrap | Yes | Yes |
| Locktime | `LocktimeNotMet { locktime, height }` | a transaction whose locktime is not met at this height ⇒ rejected | Yes | Yes |
| Outpoint uniqueness | `OverwriteExistingUtxo { op }`, `DuplicateCreatedOutpoint { op }` | a block may not create an outpoint that already exists, nor the same outpoint twice | Yes | Yes |
| Undo consistency | `StateUndoMismatch` | the `BlockUndo` produced must reconstruct the parent set exactly | Yes | Yes |

### Authorization

| Rule | Source | Current behavior | Consensus | Hard fork |
|---|---|---|---|---|
| Scheme | `authorization.rs` | **Ed25519** over the sighash, P2PKH over the public-key hash | Yes | Yes |
| **Replay protection across networks** | `authorization.rs:190` | the **`chain_id` is hashed into the sighash** — `h.update(&chain_id.to_le_bytes())`. A transaction signed for one network cannot be replayed on another | Yes | Yes |
| Sighash commitment | `authorization.rs:171` | binds the chain id, the transaction version, **all** inputs, the spent amount and the spent public-key hash | Yes | Yes |
| Every input authorized | `BlockAuthError::FullTransactionAuthorization` | every non-coinbase input must carry a valid signature | Yes | Yes |
| No unauthorized state change | `BlockAuthError::NonSignatureStateTransition` | a state transition that is not a signature-authorized spend is refused | Yes | Yes |

**Finding L-2 ("no chain-id/network separator") does not apply to this chain.**
It is closed by `authorization.rs:190`. It remains open against the prototype's
`types.rs::signable_bytes`, which is what the prototype surface describes.

## 5. Coinbase

| Rule | Error / source | Current behavior | Consensus | Hard fork |
|---|---|---|---|---|
| Coinbase required and first | `CoinbaseNotFirst` | the first transaction must be the coinbase | Yes | Yes |
| Exactly one | `MultipleCoinbase { index }` | any further coinbase ⇒ rejected | Yes | Yes |
| Height commitment | `CoinbaseHeightMismatch { expected, got }` | the coinbase must commit to this block's height | Yes | Yes |
| **Coinbase maturity** | `econ_block::COINBASE_MATURITY` | **100 blocks.** A coinbase output is not spendable until `height + 100`. Evaluated against the frozen constant wherever spendability is reported | Yes | Yes |

**This chain has a coinbase maturity rule.** The prototype surface records "no
further maturity rule — spendable from the next block onward", which is true of
the prototype and false here. A participant told otherwise would have a
transaction rejected.

## 6. Emission, supply and fees

Unchanged from, and in agreement with, the prototype surface — this is the one
section where the two describe the same thing, because
`types::block_reward_stardust` and `econ_block::block_subsidy` are the same
schedule.

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Subsidy schedule | `econ_block::block_subsidy` | `era = (height-1)/210_000`; reward `INITIAL >> era` for heights `1..=940_000`; `0` at height 0 and above `FINAL_SUBSIDY_HEIGHT` | Yes | Locked (`block_reward_halving_boundaries_are_pinned`) | Yes |
| **Final subsidised block** | `FINAL_SUBSIDY_HEIGHT` | **940,000**, paying 6.25 VLTR | Yes | Locked | Yes |
| **Maximum supply** | `MAX_SUPPLY_VLTR` | **40,000,000 VLTR** = 4,000,000,000,000,000 Stardust. Reached exactly: 21,000,000 + 10,500,000 + 5,250,000 + 2,625,000 + 625,000. Every halving to era 4 is an exact shift, so there is no truncation residue and no partial final subsidy | Yes | Locked (`total_emission_equals_the_supply_cap_exactly`) | Yes |
| Fees after the subsidy | derived | miners still earn fees after height 940,000 | Yes | Indirect | Yes |
| Fee definition | `utxo.rs` | the fee is `Σin − Σout`; it is paid to the miner through the coinbase, not burned | Yes | Locked | Yes |

An infinite halving series from these figures would sum to 42,000,000. **The
940,000 cutoff is what makes the cap 40,000,000**, which is why it is published
in the static export alongside the other two numbers rather than left implicit.

## 7. State application and replay

| Rule | Source | Current behavior | Consensus | Hard fork |
|---|---|---|---|---|
| Transition function | `utxo::apply_block_authorized` | a **pure, deterministic** function of `(parent UTXO set, header, body, chain_id, cumulative issuance)`. No clock, no randomness, no map-iteration order in the decision | Yes | Yes |
| **Undo data** | `utxo::BlockUndo` | every applied block yields undo data sufficient to reconstruct the parent set exactly; `StateUndoMismatch` if it does not | Yes | Yes |
| Validate before apply | `econ_block.rs` | apply never runs on an unvalidated block | Yes | Yes |
| Startup replay | `econ_chain.rs` | the chain is re-validated on load and the indexes rebuilt | Yes | Yes |
| Fork choice | `chain_work` | highest **cumulative work** wins; strictly greater work is required to reorganize, so ties keep the incumbent tip | Yes | Yes |

## 8. What is NOT yet described here

Stated so this document is not read as more complete than it is.

* **Reorganization handling in detail** — the undo path exists and is
  constrained by `StateUndoMismatch`, but the reorg depth limits, orphan
  handling and mempool restoration of the *economic* chain are not enumerated
  rule by rule here.
* **Mempool policy** — `econ_mempool.rs` is stricter than consensus (relay fee,
  weight caps near `MAX_BLOCK_BODY_BYTES - 10_000`). Policy, not consensus, and
  not enumerated.
* **The P2P protocol surface** — `body_p2p.rs`, `tx_p2p.rs`, handshake and
  version negotiation for the economic stack.
* **Per-rule test citations.** §1, §2, §4, §5 and §7 above name sources and
  behaviour but, with the exceptions marked, do not cite a specific regression
  test per row. The prototype surface's 49 citations were verified to exist and
  to have passed on both platforms; **no equivalent audit of this document's
  coverage has been done**, and claiming one would repeat the error this
  document exists to correct.

Nothing in this document changes consensus code, and no consensus value here
was chosen to match a document. Where the code and the old document disagreed,
the code is what shipped and the document was wrong.
