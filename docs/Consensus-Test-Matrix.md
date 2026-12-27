# Consensus Test Matrix

Every consensus rule mapped to the tests that lock it. Companion to
[Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md) for the shipping chain, and [Consensus-Surface.md](Consensus-Surface.md) for the retired prototype.

**Coverage classes** — a rule is only **Locked** when a test asserts *that rule
specifically*. Proximity to a tested function is not coverage.

| Class | Meaning |
|---|---|
| **Locked** | An explicit regression test asserts this rule |
| **Indirect** | Exercised as a side effect of a broader test; a change could slip through |
| **Gap** | No test |
| **Ambiguous** | The rule is undefined/unspecified — needs a decision before it can be tested |
| **Deferred** | Known, intentionally not addressed in this phase |
| **N/A** | The concept does not exist in Veltris |

New tests added in Phase 77 live in `tests/consensus_lockdown.rs` and are marked
**NEW**.

---

## Matrix

| ID | Consensus rule | Positive | Negative | Boundary | Determinism | Status | Test file / name |
|---|---|---|---|---|---|---|---|
| C-01 | Block hash correctness | ✅ | ✅ | — | ✅ | Locked | `types.rs::mined_block_is_valid`, `bad_hash_rejected`; `properties.rs::tx_id_and_block_hash_are_deterministic` |
| C-02 | PoW meets difficulty | ✅ | ✅ | ✅ | — | Locked | `types.rs::mining_respects_difficulty`, `bad_pow_rejected` |
| C-03 | PoW algorithm per network (testnet SHA-256; legacy mainnet fails closed; frozen mainnet VeltrisHash) | ✅ | ✅ | — | ✅ | Locked | `types.rs::devnet_mines_and_validates_veltrishash_blocks`, `wrong_pow_algorithm_rejected`, `testnet_still_uses_legacy_sha256`; `pow_consistency.rs::legacy_pow_selection_is_unchanged`, `legacy_mainnet_pow_selection_fails_closed`; `network.rs::mainnet_pow_algorithm_fails_closed`; `block_validation.rs::pipeline_hash_agrees_with_genesis_builder` (mainnet magic + frozen VeltrisHash params); `econ_node::tests::the_mainnet_profile_carries_the_frozen_mainnet_values`; `properties.rs::veltrishash_cpu_is_deterministic` |
| C-04 | Difficulty committed to hash | — | ✅ | — | — | Locked | `types.rs::tampering_with_difficulty_breaks_the_hash` |
| C-05 | Work = 16^difficulty | ✅ | — | ✅ | — | Locked | `chain.rs::block_work_scales_with_difficulty` |
| C-06 | Height = tip + 1 | ✅ | ✅ | — | — | Locked | `chain.rs::reject_wrong_height` |
| C-07 | prev_hash = tip hash | ✅ | ✅ | — | — | Locked | `chain.rs::reject_wrong_prev_hash` |
| C-08 | Expected difficulty enforced | ✅ | ✅ | — | — | Locked | `chain.rs::reject_wrong_difficulty`, `v2_load_rejects_wrong_difficulty` |
| C-09 | Difficulty retarget direction | ✅ | — | ✅ | — | Locked | `chain.rs::difficulty_increases_when_blocks_are_too_fast`, `..._too_slow` |
| C-10 | Retarget window per network | ✅ | — | ✅ | — | Locked | `chain.rs::devnet_difficulty_adjusts_on_its_own_window` |
| C-11 | Difficulty clamped to [MIN,MAX] | — | — | ✅ | — | Locked | `types.rs::difficulty_never_below_min_or_above_max` |
| C-12 | **Timestamp bounds** (shipped economic stack: strictly above MTP; future drift deferred) | ✅ | ✅ | ✅ | — | Locked | `tests/timestamp_consensus.rs::published_timestamp_validation_vectors`, `r1_strict_greater_than_mtp`, `future_drift_is_deferred_not_invalid`; `block_validation.rs::timestamp_at_or_below_mtp_is_rejected`. Recorded 2026-10-02; this row previously read "No rule exists", which predated the rule (Mainnet-Criteria M-02). The legacy chain does not enforce it |
| C-13 | Genesis shape (no premine) | ✅ | — | — | — | Locked | `types.rs::genesis_is_valid_at_the_networks_difficulty`; `chain.rs::genesis_chain_valid_at_devnet_difficulty` |
| C-14 | Genesis differs per network | ✅ | ✅ | — | — | Locked | `types.rs::genesis_hash_differs_per_network`; `tests/cross_network.rs` |
| C-15 | Coinbase required | — | ✅ | — | — | **Locked NEW** | `consensus_lockdown.rs::non_genesis_block_without_a_coinbase_is_rejected`; `types.rs::missing_coinbase_rejected` |
| C-16 | Coinbase must be first | — | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::coinbase_must_be_the_first_transaction_in_the_block` |
| C-17 | Exactly one coinbase | — | ✅ | — | — | Locked | `types.rs::second_coinbase_rejected` |
| C-18 | Coinbase = subsidy + fees | ✅ | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::coinbase_paying_one_stardust_over_subsidy_plus_fees_is_rejected`; `types.rs::coinbase_must_include_fees`, `wrong_coinbase_amount_rejected` |
| C-19 | Coinbase fee = 0, nonce = height | — | ✅ | — | — | **Locked NEW** | `consensus_lockdown.rs::coinbase_with_a_fee_or_wrong_nonce_is_rejected` |
| C-20 | **Own-block coinbase unspendable** | — | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::own_block_coinbase_output_is_not_spendable_in_the_same_block` |
| C-21 | Coinbase maturity depth | — | — | — | — | **N/A** | No maturity rule beyond C-20 exists |
| C-22 | Subsidy halving schedule (incl. subsidy `0` after height 940,000) | ✅ | — | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::block_reward_halving_boundaries_are_pinned` |
| C-23 | Terminal emission equals the cap exactly | ✅ | — | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::total_emission_equals_the_supply_cap_exactly`; `econ_block.rs::total_scheduled_issuance_is_exactly_the_cap`; `miner.rs::reward_becomes_zero_at_cap` |
| C-24 | Supply cap enforced | — | ✅ | ✅ | — | Locked | `chain.rs::total_supply_never_exceeds_cap`, `v2_load_rejects_over_cap_issuance`; `properties.rs::balance_conservation_and_supply_cap` |
| C-25 | Fee sum / overflow | ✅ | ✅ | ✅ | — | Locked | `types.rs::coinbase_must_include_fees`, `total_cost_checks_overflow` |
| C-26 | Zero fee allowed | ✅ | — | ✅ | — | Locked | `types.rs::zero_fee_is_allowed` |
| C-27 | Amount + fee overflow | — | ✅ | ✅ | — | Locked | `types.rs::total_cost_checks_overflow` |
| C-28 | Tx id derivation | ✅ | — | — | ✅ | Locked | `types.rs::tx_id_is_sha256_of_signable_bytes_and_deterministic`, `signing_does_not_change_the_id` |
| C-29 | Signature verification | ✅ | ✅ | — | — | Locked | `types.rs::sign_and_verify_valid_tx`, `reject_missing_signature` |
| C-30 | Signed-field tampering | — | ✅ | — | — | Locked | `types.rs::reject_tampered_amount`, `reject_wrong_from_address`; `chain.rs::v2_load_rejects_bad_signature` |
| C-31 | Signature domain separation | — | — | — | — | **Deferred** | No chain-id separator (**L-2**); adding one is a hard fork |
| C-32 | Amount > 0 | — | ✅ | ✅ | — | Locked | `types.rs::reject_zero_amount` |
| C-33 | Recipient address validity | — | ✅ | — | — | Locked | `types.rs::reject_invalid_to_address` |
| C-34 | Nonce exactly sequential | ✅ | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::a_nonce_gap_is_rejected`; `chain.rs::reject_replayed_tx_in_later_block`, `v2_load_rejects_bad_nonce` |
| C-35 | Balance sufficiency | ✅ | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::spending_exactly_the_entire_balance_is_accepted`; `chain.rs::reject_overspend` |
| C-36 | Duplicate tx id in block | — | ✅ | — | — | Locked | `chain.rs::reject_duplicate_tx` |
| C-37 | Duplicate inputs | — | — | — | — | **N/A** | Account model — no UTXO inputs exist |
| C-38 | In-block ordering / dependencies | ✅ | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::funds_received_earlier_in_the_same_block_are_spendable`, `same_block_dependent_transactions_in_reverse_order_are_rejected` |
| C-39 | **Block size limit** (shipped economic stack: canonical serialized body ≤ `MAX_BLOCK_BODY_BYTES` = 1,000,000 bytes; no consensus transaction-count rule) | ✅ | ✅ | ✅ | — | Locked | `econ_block.rs::g02_c39_body_of_exactly_max_block_body_bytes_is_valid`, `g02_c39_body_one_output_over_max_block_body_bytes_is_rejected`; `block_body.rs::rejects_oversized_body_before_parsing`, `max_size_boundary_is_accepted_structurally`. Recorded 2026-10-02; this row previously read "No consensus rule exists", which predated the rule (Mainnet-Criteria M-01). In the legacy chain the consensus rule is unscheduled; only a non-consensus operational size cap applies |
| C-40 | **Transaction-count limit** | — | — | — | — | **N/A (policy)** | `DEFAULT_MAX_BLOCK_TXS` is a miner template limit, not validation — see F-1 |
| C-41 | Compact/nBits target encoding | — | — | — | — | **N/A** | Difficulty is a leading-zero-hex count, not a compact target |
| C-42 | Merkle root + proofs | ✅ | ✅ | ✅ | ✅ | Locked | `types.rs::merkle_*`; `properties.rs::merkle_proofs_verify_and_reject_tampering` |
| C-43 | Consensus serialization round-trip | ✅ | — | — | ✅ | Locked | `properties.rs::serde_round_trips_tx_block_header_proof` |
| C-44 | Malformed payloads fail safely | — | ✅ | ✅ | — | **Locked NEW** | `consensus_lockdown.rs::malformed_consensus_payloads_fail_safely`; `fuzz` targets |
| C-45 | Unknown/extra fields ignored | — | — | — | — | **Gap (documented)** | No `deny_unknown_fields`; see F-3 |
| C-46 | Cross-network isolation | ✅ | ✅ | — | — | Locked | `tests/cross_network.rs` |
| C-47 | Fork choice — greater work wins | ✅ | ✅ | — | — | Locked | `chain.rs::accept_higher_work_fork_and_reorg`, `reject_lower_work_fork` |
| C-48 | Fork choice — equal-work tie | — | — | ✅ | — | **Indirect** | Strictly-greater work required ⇒ ties keep the incumbent (first-seen). Covered by `reject_lower_work_fork`; node-local and self-resolving on the next block |
| C-49 | Reorg state correctness | ✅ | — | — | ✅ | Locked | `chain.rs::reorg_updates_indexes`, `balances_correct_after_reorg`; `properties.rs::reorg_index_equals_full_rebuild` |
| C-50 | Orphan handling | ✅ | — | — | — | Locked | `chain.rs::orphan_block_accepted_when_parent_arrives` |
| C-51 | Validation determinism | ✅ | ✅ | — | ✅ | **Locked NEW** | `consensus_lockdown.rs::repeated_validation_of_the_same_block_is_deterministic` |
| C-52 | Storage replay = live state | ✅ | — | — | ✅ | **Locked NEW** | `consensus_lockdown.rs::storage_replay_reproduces_identical_consensus_state`; `chain.rs::index_reload_persistence`, `v2_append_restart_round_trip` |
| C-53 | Cold-load re-validation | — | ✅ | — | — | Locked | `chain.rs::v2_load_rejects_*` family (5 tests) |
| C-54 | Index rebuild equivalence | ✅ | — | — | ✅ | Locked | `chain.rs::rebuild_index_matches_incremental_and_recovers` |
| C-55 | Mempool vs block admission | — | — | — | — | **Indirect (policy)** | Mempool is stricter (min relay fee, caps); not consensus |

## Summary

| Class | Count |
|---|---|
| Locked (explicit) | 46 (C-12 and C-39 added 2026-10-02) |
| Indirect | 3 (C-48, C-55, and supply accounting) |
| Gap (documented) | 1 (C-45) |
| Ambiguous — needs a decision | 0 (C-12 and C-39 were both decided and locked; see their rows) |
| N/A | 4 (C-21, C-37, C-40, C-41) |
| Deferred | 1 (C-31) |

**Added in Phase 77: 14 tests**, locking 11 previously unlocked or only-indirect
rules — most importantly **C-20 (own-block coinbase spend)**, **C-16 (coinbase
position)**, **C-38 (in-block ordering)**, **C-22/C-23 (emission schedule)**,
**C-51 (determinism)**, and **C-52 (replay equality)**.
