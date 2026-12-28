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
| Empty block | `utxo.rs` `EmptyBlock` | a block with no transactions is rejected, at both apply sites | Yes | Locked (`m09_an_empty_body_is_rejected_by_both_apply_paths`) -- **this row said Locked while nothing asserted it until 2026-12-28; see ?9** | Yes |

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
| Every input authorized | `BlockAuthError::Authorization { tx_index, input_index, source }` | every non-coinbase input must carry a valid signature, and the failure names which input of which transaction failed and how | Yes | Yes |
| No unauthorized state change | `ValidationLevel::FullTransactionAuthorization` with `unverified_inputs == 0` | `apply_block` alone reports `NonSignatureStateTransition` and leaves `unverified_inputs` at the number of spent inputs; only `apply_block_authorized` drives it to `0`. A caller cannot mistake one for the other | Yes | Yes |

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
| Fees after the subsidy | derived | miners still earn fees after height 940,000 | Yes | Locked (`after_the_subsidy_a_fee_less_block_takes_an_empty_coinbase_and_mints_nothing`, `after_the_subsidy_a_block_with_fees_must_claim_with_an_output`) | Yes |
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
* ~~**Per-rule test citations.**~~ **Done — see §9.** Every rule in §1, §2, §4,
  §5 and §7 now names at least one test that asserts it, each verified to exist
  and to have run. The audit also corrected two citations in §4; see §9.

Nothing in this document changes consensus code, and no consensus value here
was chosen to match a document. Where the code and the old document disagreed,
the code is what shipped and the document was wrong.

## 9. Per-rule test coverage (audited 2026-12-28)

What this section is: for every rule in §1, §2, §4, §5 and §7, the test(s) that
actually assert it. It closes the gap §8 used to record.

**How it was produced, so the method can be checked.** Each rule's error variant
or source symbol was matched across `src/` and `tests/`, and every hit was
attributed to the nearest enclosing function carrying `#[test]`. So a rule's
count is the number of test functions that mention its machinery — not a claim
that each asserts the rule as its subject. Counts are a floor, and a large count
usually means the symbol is also used in fixtures.

**Execution environment.** Every test below lives in the library crate, not
behind `#[cfg(unix)]`, `#[cfg(windows)]` or `#[cfg(cuda)]`, so all of them run
on both platforms. The run of record is `52222698311`, where the library binary
reported **2,568 passed / 0 failed on ubuntu-latest** and **2,655 passed / 0
failed on windows-latest**. No rule below rests on a test that ran on one
platform only, and none rests on a CUDA or otherwise unexecuted test.

| § | Rule | Tests | Named asserting test(s) |
|---|---|---|---|
| 1.1 | Height | 1 | `coinbase_not_first_and_multiple_and_wrong_height` |
| 1.2 | Linkage | 92 | `a_genesis_with_invalid_pow_is_rejected`, `a_heavier_chain_reorganization_converges` |
| 1.3 | Timestamp R1 (MTP) | 21 | `c1_mtp_lower_bound_and_asert_nbits_are_still_enforced_on_admission` |
| 1.4 | Timestamp R2 (drift) | 15 | `c1_main_chain_header_at_the_drift_limit_is_accepted_and_one_second_past_is_deferred`, `c1_side_branch_header_at_the_drift_limit_is_accepted_and_one_second_past_is_deferred`, `c1_a_persisted_header_is_replayed_without_the_clock` |
| 1.5 | nBits canonical | 40 | `canonical_encoding_is_injective`, `canonical_round_trips_match_reference` |
| 1.6 | nBits expected (ASERT) | 16 | `asert_adjustment_is_enforced`, `anchor_reproduces_anchor_target_on_schedule`, `clamps_at_min_target` |
| 1.7 | Header hash | 29 | `a_private_testnet_genesis_is_not_a_public_testnet_block` |
| 1.8 | Proof of work | 26 | `a_hash_above_the_target_is_rejected_even_when_it_is_the_true_hash` |
| 1.post | Chain work | 13 | `checked_block_work_enforces_domain`, `cumulative_exact_maximum_boundary`, `cumulative_associative_without_overflow` |
| 2 | Target / threshold / hash / ASERT | — | the same tests as 1.5–1.8; §2 restates §1 in PoW terms and adds no rule |
| 4 | Double spend within a block | 1 | `duplicate_input_in_one_transaction` |
| 4 | Spending what does not exist | 1 | `missing_input` |
| 4 | Double spend across blocks | 1 | `duplicate_spend_across_transactions` |
| 4 | In-block ordering | 1 | `forward_reference_is_rejected` |
| 4 | Amount range | 3 | `output_sum_overflow_and_amount_above_max`, `zero_value_output_is_dust_rejected` |
| 4 | Money creation | 4 | `outputs_greater_than_inputs`, `money_creation_in_ordinary_tx_is_a_state_error` |
| 4 | Arithmetic safety | 2 | `input_sum_overflow`, `invalid_fee_accounting_is_rejected` |
| 4 | Locktime | 1 | `unsatisfied_locktime_with_nonfinal_sequence` |
| 4 | Outpoint uniqueness | 1 | `overwrite_existing_utxo` |
| 4 | Undo consistency | 1 | `malformed_undo_and_wrong_state_are_rejected` |
| 4a | Scheme (Ed25519 / P2PKH) | — | `authorized_pubkey_hash_mismatch_is_classified_not_collapsed` |
| 4a | Replay across networks | — | `authorized_wrong_chain_id_is_rejected_as_replay` |
| 4a | Sighash commitment | — | `signatures_do_not_change_txid_but_change_wtxid` |
| 4a | Every input authorized | — | `authorized_bad_signature_is_rejected_atomically` |
| 4a | No unauthorized state change | — | `authorized_state_error_stays_a_state_error` |
| 5 | Coinbase required and first | 1 | `coinbase_not_first_and_multiple_and_wrong_height` |
| 5 | Exactly one | 1 | `coinbase_not_first_and_multiple_and_wrong_height` |
| 5 | Height commitment | 1 | `coinbase_not_first_and_multiple_and_wrong_height` |
| 5 | Coinbase maturity | 7 | `coinbase_maturity_is_enforced_by_the_frozen_rule`, `a_mature_coinbase_can_be_spent` |
| 5 | Coinbase recipient — **unconstrained** | 1 | `m09_the_coinbase_recipient_is_unconstrained_and_only_the_amount_is_capped` |
| 7 | Transition function | — | `authorized_valid_block_accepts_and_matches_the_unsigned_transition` |
| 7 | Undo data | 1 | `failure_leaves_parent_unchanged`, `a_disconnected_block_is_reversed_exactly` |
| 7 | Validate before apply | — | `an_invalid_block_and_a_stale_template_are_distinguished` |
| 7 | Startup replay | — | `a_disconnect_and_reconnect_restores_the_exact_balance` |
| 7 | Fork choice | 148 | `a_heavier_chain_reorganization_converges`, `a_heavier_competing_branch_pushed_by_an_outbound_node_reorganizes_the_network` |

### Two citations this audit corrected

§4's Authorization table named `BlockAuthError::FullTransactionAuthorization`
and `BlockAuthError::NonSignatureStateTransition`. **Neither is a variant of
that enum.** `BlockAuthError` has exactly two: `State(UtxoError)` and
`Authorization { tx_index, input_index, source }`. The two names belong to
`ValidationLevel`, a report of which level of validation was performed, not an
error raised on rejection.

Both rules are enforced and asserted — `authorized_bad_signature_is_rejected_atomically`
and `authorized_state_error_stays_a_state_error` — so the defect was in the
citation, not in the chain. **The document was corrected; no code was changed**,
which is the rule this document exists to apply in the other direction too.

It is also the kind of error worth naming rather than quietly fixing: a reader
checking authorization by searching for the cited variant would have found
nothing and could reasonably have concluded the rule was unimplemented.

### What the audit does not claim

* **Four rules rest on one test function.** Height, coinbase-required-and-first,
  exactly-one-coinbase and height-commitment are all asserted by
  `coinbase_not_first_and_multiple_and_wrong_height`. It does assert all four,
  but one function is a single point of failure for four consensus rules, and a
  future edit that narrows it would silently uncover three others.
* **A count is not a depth.** Nine more rules are asserted by exactly one test
  each. Each was confirmed to assert its rule as its subject; none has a second,
  independent test.
* **Coverage is not correctness.** These tests pass against the shipping
  implementation. That the implementation is the one the network should run is
  not established by any of them, and no claim of independent review is made
  here — see M-11.

### §3 and §6, audited 2026-12-28 — and §9 above had not covered them

The first pass of this audit covered §1, §2, §4, §5 and §7 and **said it had
covered the document**. It had not: §3 (the body) and §6 (emission, supply and
fees) were never in it, and the summary that followed was therefore an overclaim
of the same kind as the two citations it corrected. Both sections are audited
here, and every name below was resolved to a `fn` definition with a file and
line before being written down.

| Rule (§3) | Asserting test | Where |
|---|---|---|
| Body size limit, `MAX_BLOCK_BODY_BYTES` | `g02_c39_body_of_exactly_max_block_body_bytes_is_valid`, `g02_c39_body_one_output_over_max_block_body_bytes_is_rejected` | `econ_block.rs:941`, `:965` |
| — the same limit, before parsing | `rejects_oversized_body_before_parsing`, `max_size_boundary_is_accepted_structurally` | `block_body.rs:757`, `:768` |
| Canonical serialization | `reference_vectors_are_stable`; `a_non_canonical_transaction_encoding_is_refused_before_admission_and_scored` | `block_body.rs:801`; `tx_net_tests.rs:780` |
| Transaction version `TX_VERSION` | `rejects_bad_version_and_zero_counts_and_unknown_output_type` | `block_body.rs:715` |
| Output type `OUTPUT_TYPE_P2PKH_ED25519` | the same test, plus `regression_consensus_and_serialization_are_unchanged` | `block_body.rs:715`; `econ_wallet_tests.rs:1277` |
| `SEQUENCE_FINAL` | `golden_authorization_vectors` — **indirect**: the value is pinned inside a frozen signature vector, not asserted on its own | `authorization.rs:777` |
| Merkle root over **wtxids**, CVE-2012-2459 | `merkle_odd_promotes_last_unchanged_not_duplicated`, `merkle_single_is_the_leaf_hash`, `merkle_empty_is_zero`, `merkle_is_deterministic` | `block_body.rs:631`, `:624`, `:619`, `:656` |
| Empty block rejected | `m09_an_empty_body_is_rejected_by_both_apply_paths` | `utxo.rs:1636` — **added by this audit; see below** |

| Rule (§6) | Asserting test | Where |
|---|---|---|
| Subsidy schedule | `coinbase_reward_follows_the_frozen_schedule`, `subsidy_schedule_matches_frozen_constants` | `block_template_tests.rs:425`, `econ_block.rs:444` |
| Final subsidised block, 940,000 | `final_block_reaches_the_cap_exactly_and_not_one_stardust_more` | `econ_block.rs:743` |
| Maximum supply, 40,000,000 VLTR | `supply_constants_are_consistent`, `total_emission_equals_the_supply_cap_exactly` | `lib.rs:137`, `tests/consensus_lockdown.rs:298` |
| Fees after the subsidy | `after_the_subsidy_a_fee_less_block_takes_an_empty_coinbase_and_mints_nothing`, `after_the_subsidy_a_block_with_fees_must_claim_with_an_output` | `econ_block.rs:1096`, `:1144` |
| Fee definition, Σin − Σout | `multiple_inputs_and_outputs_fee_is_correct`, `fee_mismatch_over_claim_is_rejected_as_excessive` | `utxo.rs:934`, `econ_block.rs:643` |

**Execution environments.** All but one are library-crate tests behind no `cfg`
gate, so they ran on both platforms. The exception is
`total_emission_equals_the_supply_cap_exactly`, which is an integration binary
(`tests/consensus_lockdown.rs`); it executed and passed on **both** —
`build & test (ubuntu-latest)` and `build & test (windows-latest)` of run
`52297328183` each show `test total_emission_equals_the_supply_cap_exactly
... ok`.

### What this extension found

* **One rule was documented as Locked and asserted by nothing.** "A block with
  no transactions is rejected" is enforced at two sites — `apply_block` and
  `apply_block_authorized` each return `EmptyBlock` from their own
  `txs.is_empty()` guard — and no test in the tree passed an empty body to
  either. The nearby "empty coinbase" tests are a different rule: a coinbase
  with no *outputs*, not a body with no *transactions*, and the names are close
  enough to be mistaken for coverage by anyone scanning. `m09_an_empty_body_is_
  rejected_by_both_apply_paths` now covers both sites and pins that the
  authorized path reports it as `BlockAuthError::State` rather than an
  authorization failure. It was verified as a control: with the guard in
  `apply_block` disabled it fails, and with it restored it passes.
* **One coverage label was too modest.** "Fees after the subsidy" was marked
  **Indirect**. It has two direct tests, named above. The label is corrected to
  Locked in §6.
* **One is genuinely indirect and now says so.** `SEQUENCE_FINAL` is pinned only
  inside a frozen authorization vector. That is real coverage of the value and
  not an assertion of the rule; it is recorded as indirect rather than promoted.

### What this extension still does not claim

Coverage is not correctness; none of it is independent review (M-11); and the
**enforced → documented** direction remains unaudited — no systematic
enumeration of what `block_validation.rs`, `econ_chain.rs` and `econ_block.rs`
enforce has been subtracted from this document, so there may be further implicit
rules. The empty-block gap was found by auditing this document's own claims, not
by that enumeration, which is the direction that would find a rule nobody wrote
down at all.
