# Consensus Surface — the RETIRED PROTOTYPE

> ## This is not the chain the node runs
>
> This document describes the **retired prototype** path: `types.rs`,
> `chain.rs`, `network.rs`, `miner.rs`, `mempool.rs`. Those modules are still
> compiled and still tested, which is why this document is kept.
>
> The shipping economic chain is validated by `econ_chain.rs` →
> `block_validation::validate_header` and `econ_block::validate_economic_block`,
> and its rules are in
> **[Consensus-Surface-Shipping.md](Consensus-Surface-Shipping.md)** — the
> authoritative surface.
>
> The two paths enforce **different rules**, not different wording for the same
> rules. Taking the tables below as a description of the shipping chain gets
> the proof-of-work test, the difficulty rule, the timestamp rules, the
> transaction model, the coinbase maturity and the block-size limit all wrong.
> In particular, on the shipping chain:
>
> * proof of work is a **numeric nBits target**, not a count of leading `'0'`
>   characters (§1 below);
> * difficulty is **ASERT**, every block, not a ±1 step on a window (§2);
> * timestamps **are** bounded — median-time-past below, future-drift deferral
>   above — where §2 below records no rule at all;
> * the chain is **UTXO-based**: it has inputs and outpoints, and duplicate-input
>   rejection is central, where §6 below records "there are no inputs … N/A";
> * coinbase outputs mature after **100 blocks**, where §4 below records no
>   maturity rule;
> * the body has a **1,000,000-byte consensus limit**, where §7 below records
>   none;
> * finding **L-2 is closed** by a chain id hashed into the sighash, where §6
>   below records it as an open gap.
>
> The full itemisation is in
> [release/M-09-Consensus-Reconciliation-2026-12-27.md](release/M-09-Consensus-Reconciliation-2026-12-27.md).

Every rule that can affect whether two honest nodes accept the same block,
transaction, chain tip, work total, balance, reward, fee, or supply figure, **on
the prototype path**.

This document is a description of that path's protocol contract, not a proposal.
Changing any row marked **Hard fork: Yes** turns previously invalid blocks valid
(or vice versa) and must go through [GOVERNANCE.md](../GOVERNANCE.md).

Companion documents: [Consensus-Test-Matrix.md](Consensus-Test-Matrix.md),
[Consensus-Constants.md](Consensus-Constants.md),
[Consensus-Lockdown-Report.md](Consensus-Lockdown-Report.md).

Legend for coverage: **Locked** = an explicit regression test asserts this rule ·
**Indirect** = exercised by a broader test · **Gap** = untested · **N/A** = the
concept does not exist in Veltris.

---

## 1. Block identity and proof of work

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Block hash correctness | `types.rs::Block::validate_with_pow` | `hash` must equal `pow_hash(algo)`; else `HashMismatch` | Yes | Locked (`bad_hash_rejected`) | Yes |
| PoW threshold | `types.rs::hash_meets_difficulty` | Hash must have `difficulty` **leading `'0'` hex characters** (string prefix test, not a numeric target) | Yes | Locked (`bad_pow_rejected`, `mining_respects_difficulty`) | Yes |
| PoW algorithm selection | `network.rs::Network::pow_algorithm` | devnet/beta = VeltrisHash (magic + scratchpad + iterations); testnet = legacy SHA-256; legacy `Network::Mainnet` **fails closed** (no PoW is selected). Mainnet consensus is the frozen economic path: VeltrisHash with `genesis.rs::mainnet_pow_params` (16 MiB scratchpad, 2^19 iterations) and genesis `nBits = 0x1F080000` (target 2^243), decided by G-01 | Yes | Locked (`wrong_pow_algorithm_rejected`, `devnet_mines_and_validates_veltrishash_blocks`) | Yes |
| Work per block | `types.rs::block_work` | `16^difficulty` as `u128`, saturating | Yes | Locked (`block_work_scales_with_difficulty`) | Yes |
| Difficulty committed to hash | `types.rs::Block::pow_hash` | `difficulty` is part of the hashed content, so it cannot be altered post-mining | Yes | Locked (`tampering_with_difficulty_breaks_the_hash`) | Yes |
| Header serialization | `types.rs::Block::header` | Header carries height/prev/timestamp/difficulty/nonce/tx_root | Yes | Locked (`header_serializes_and_matches_block`) | Yes |

## 2. Chain linkage and progression

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Height progression | `chain.rs::validate_next_block` step 1 | Must be exactly `tip.height + 1`; else `WrongHeight` | Yes | Locked (`reject_wrong_height`) | Yes |
| Previous-hash linkage | `chain.rs::validate_next_block` step 2 | Must equal the tip's hash | Yes | Locked (`reject_wrong_prev_hash`) | Yes |
| Expected difficulty | `chain.rs::validate_next_block` step 3 + `next_difficulty` | Block must carry exactly the chain's expected difficulty | Yes | Locked (`reject_wrong_difficulty`, `v2_load_rejects_wrong_difficulty`) | Yes |
| Difficulty retarget | `chain.rs::next_difficulty`, `types.rs::adjust_difficulty` | Retarget only when `tip.height >= window && tip.height % window == 0`; ±1 step vs target block time; clamped to `[MIN_DIFFICULTY, MAX_DIFFICULTY]` | Yes | Locked (fast/slow/window/clamp tests) | Yes |
| Timestamp validation | — | **None.** No bounds on `timestamp` at all | Yes (by absence) | **Gap — N/A to test** | Yes (adding one) |
| Fork choice | `chain.rs::submit_block`, `total_work` | Highest **cumulative work** wins; strictly greater work required to reorg (ties keep the incumbent tip = first-seen) | Yes | Locked (`reject_lower_work_fork`, `accept_higher_work_fork_and_reorg`) | Yes |
| Reorg state | `chain.rs::reorg_to` | Indexes rebuilt; dropped txs returned to mempool | Yes | Locked (`reorg_updates_indexes`, `balances_correct_after_reorg`) | Yes |
| Orphan handling | `chain.rs` orphan pool (`ORPHAN_POOL_LIMIT`) | Blocks whose parent is unknown are held, applied when the parent arrives | Node-local | Locked (`orphan_block_accepted_when_parent_arrives`) | No |

## 3. Genesis

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Genesis shape | `types.rs::validate_with_pow` (height 0) | `prev_hash == "GENESIS"`, difficulty within `[MIN,MAX]`, **no transactions** (no premine) | Yes | Locked (`genesis_is_valid_at_the_networks_difficulty`) | Yes |
| Per-network genesis | `types.rs::Block::genesis_for` | Distinct genesis per network; pinned by full equality on load | Yes | Locked (`genesis_hash_differs_per_network`) | Yes |
| Genesis mints nothing | `types.rs::block_reward_stardust(0)`, and the genesis block itself (*Genesis shape*, above) | the emission function returns 0 at height 0, **and** the genesis block carries no transactions — so there is no coinbase, no allocation and nothing spendable | Yes | Locked, in three parts: `block_reward_halving_boundaries_are_pinned` (the function at height 0), `genesis_is_valid_at_the_networks_difficulty` (asserts `genesis.txs.is_empty()`, "genesis must carry no premine"), `econ_node::ceremony::b1_mainnet_genesis_allocation_is_empty` (the mainnet profile allocates nothing). M-09 found the first cited here alone: it demonstrates the emission *function*, never the genesis *block* | Yes |

## 4. Coinbase

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Coinbase required | `validate_with_pow` | Non-genesis block must have a first tx that `is_coinbase()`; else `MissingCoinbase` | Yes | **Locked (new)** `non_genesis_block_without_a_coinbase_is_rejected` | Yes |
| Coinbase position | `validate_with_pow` | Must be **first**; a coinbase elsewhere with a non-coinbase first → `MissingCoinbase` | Yes | **Locked (new)** `coinbase_must_be_the_first_transaction_in_the_block` | Yes |
| Exactly one coinbase | `validate_with_pow` loop `.skip(1)` | Any further coinbase → `UnexpectedCoinbase` | Yes | Locked (`second_coinbase_rejected`) | Yes |
| Coinbase amount | `validate_with_pow` | Exactly `block_reward_stardust(height) + total_fees`; overflow → `InvalidCoinbase` | Yes | **Locked (new)** `coinbase_paying_one_stardust_over_subsidy_plus_fees_is_rejected` + `coinbase_must_include_fees` | Yes |
| Coinbase fee | `validate_with_pow` | Must be `0` | Yes | **Locked (new)** `coinbase_with_a_fee_or_wrong_nonce_is_rejected` | Yes |
| Coinbase nonce | `validate_with_pow` | Must equal the block height | Yes | **Locked (new)** same test | Yes |
| Coinbase recipient | **no such rule** | consensus caps the coinbase **amount** (`Σcoinbase ≤ subsidy + fees`) and never constrains who is paid: `econ_block::coinbase_output_sum` reads `out.amount` and no recipient field. A miner choosing their own payout address is the point of proof of work, so this is the correct rule and not a gap | n/a | Locked (`econ_block::m09_the_coinbase_recipient_is_unconstrained_and_only_the_amount_is_capped`): six distinct recipients and a two-recipient split are all accepted with an identical economic outcome, and one stardust over the ceiling is refused for each — so the cap is demonstrated to be on the amount. M-09 found the former entry, "Must be a valid address" cited to `wrong_coinbase_amount_rejected`, to be wrong: that test varies the **amount** and passes whether or not a recipient rule exists | Introducing one would be |
| **Own-block coinbase spend** | `chain.rs::validate_next_block` step 7 | Coinbase is **excluded** from the validation overlay → a later tx in the same block cannot spend it (`Overspend`) | Yes | **Locked (new)** `own_block_coinbase_output_is_not_spendable_in_the_same_block` | Yes |
| Coinbase maturity beyond same-block | — | **No further maturity rule.** Spendable from the next block onward | Yes | N/A (no rule to test) | Yes (adding one) |

## 5. Emission, supply and fees

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Subsidy schedule | `types.rs::block_reward_stardust` (identical: `econ_block.rs::block_subsidy`) | `era = (height-1)/210_000`; reward = `INITIAL >> era` for heights `1..=940_000` (`FINAL_SUBSIDY_HEIGHT`); `0` for height 0 and every height `> 940_000`. Height 940,000 pays 6.25 VLTR | Yes | **Locked (new)** `block_reward_halving_boundaries_are_pinned` | Yes |
| Terminal emission | derived | Heights `1..=940_000` emit exactly **4,000,000,000,000,000 Stardust** = `MAX_SUPPLY_STARDUST` (40,000,000 VLTR). Every halving up to era 4 is an exact shift, so there is no truncation residue and no partial final subsidy. Miners still earn fees after the subsidy ends | Yes | **Locked (new)** `total_emission_equals_the_supply_cap_exactly` | Yes |
| Supply cap enforcement | `chain.rs::validate_next_block` step 6 | `total_supply.checked_add(issuance)` must be `<= MAX_SUPPLY_STARDUST`; else `SupplyCapExceeded` | Yes | Locked (`total_supply_never_exceeds_cap`, `v2_load_rejects_over_cap_issuance`) | Yes |
| Fee sum | `types.rs::Block::total_fees` | `checked_add` fold over non-coinbase fees; overflow → `InvalidCoinbase` | Yes | Indirect (`coinbase_must_include_fees`) | Yes |
| Fee destination | coinbase amount | Fees are paid to the miner via the coinbase; not burned | Yes | Locked (`coinbase_must_include_fees`) | Yes |
| Zero fee allowed | `types.rs` | A zero-fee tx is valid at consensus level (the min-relay-fee is **mempool policy**, not consensus) | Yes | Locked (`zero_fee_is_allowed`) | Yes |
| Amount + fee overflow | `types.rs::Tx::total_cost` | `checked_add`; `None` → `Overspend` | Yes | Locked (`total_cost_checks_overflow`) | Yes |

## 6. Transactions

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Transaction id | `types.rs::Tx::id` | SHA-256 over `signable_bytes()` (`from\|to\|amount\|fee\|nonce\|timestamp`) — **signature not included** | Yes | Locked (`tx_id_is_sha256_...`, `signing_does_not_change_the_id`) | Yes |
| Signature scheme | `types.rs::Tx::verify`, `wallet.rs` | Ed25519 over `signable_bytes()`; address = SHA-256 of the public key | Yes | Locked (`sign_and_verify_valid_tx`, `reject_missing_signature`) | Yes |
| Signed-field tampering | `Tx::verify` | Altering any signed field invalidates the signature | Yes | Locked (`reject_tampered_amount`, `reject_wrong_from_address`) | Yes |
| Signature domain separation | — | **No chain-id/network separator** in `signable_bytes` (pre-existing finding **L-2**) | Yes | Gap (deferred) | Yes (adding one) |
| Amount > 0 | `Tx::verify` | Zero-amount transfers rejected | Yes | Locked (`reject_zero_amount`) | Yes |
| Recipient validity | `Tx::verify` | Recipient must be a valid address | Yes | Locked (`reject_invalid_to_address`) | Yes |
| Nonce sequencing | `chain.rs` step 7 | Per-sender nonce must be **exactly** the expected next value; gaps and replays rejected | Yes | **Locked (new)** `a_nonce_gap_is_rejected` + `reject_replayed_tx_in_later_block` | Yes |
| Balance sufficiency | `chain.rs` step 7 | `balance >= amount + fee`; exact-balance spend allowed | Yes | **Locked (new)** `spending_exactly_the_entire_balance_is_accepted` + `reject_overspend` | Yes |
| Duplicate tx id in block | `chain.rs` step 5 | `HashSet` of ids; duplicate → `DuplicateTxId` | Yes | Locked (`reject_duplicate_tx`) | Yes |
| Duplicate **inputs** | — | **N/A** — Veltris is account/balance based, not UTXO; there are no inputs | — | N/A | — |
| In-block ordering | `chain.rs` step 7 | Transactions apply **in array order**; funds received earlier in the block are spendable later | Yes | **Locked (new)** `funds_received_earlier_in_the_same_block_are_spendable` + reverse-order rejection | Yes |

## 7. Block-level limits

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Block size limit | — | **None at consensus level.** No byte-size cap in `validate_with_pow` or `validate_next_block` | Yes (by absence) | **N/A to test — see finding F-1** | Yes (adding one) |
| Transaction-count limit | `miner.rs::DEFAULT_MAX_BLOCK_TXS` | **Miner template limit only (1,000).** Not a validation rule — a block with more is consensus-valid | No (policy) | N/A to test as consensus | Yes (adding one) |
| Storage record cap | `storage_v2.rs::MAX_RECORD_BYTES` | 32 MiB per record — a **storage** limit, not consensus (see **F-1**) | No | Locked in storage tests | No |
| P2P message cap | `p2p.rs::MAX_MESSAGE_BYTES` | 64 MiB per message — transport limit, not consensus | No | Locked in p2p tests | No |

## 8. Serialization and network identity

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Consensus serialization | `serde` derives on `Block`/`Tx` | JSON; struct field order fixed by declaration ⇒ deterministic | Yes | Locked (`serde_round_trips_tx_block_header_proof`) | Yes |
| Unknown/extra fields | `serde` default | Unknown fields are **ignored** on deserialize (no `deny_unknown_fields`) | Yes | Gap (documented, see F-3) | Yes (tightening) |
| Malformed payloads | `serde_json` | Return `Err`, never panic | Yes | **Locked (new)** `malformed_consensus_payloads_fail_safely` | No |
| Chain id / magic | `network.rs` | Per-network chain id + magic; VeltrisHash mixes magic into the hash (domain separation) | Yes | Locked (`tests/cross_network.rs`) | Yes |
| Protocol version | `network.rs::PROTOCOL_VERSION`, `MIN_SUPPORTED_PROTOCOL`, `MAX_SUPPORTED_PROTOCOL`; `p2p.rs` handshake | `2`, supported range `2..=2`. Chain id, magic and genesis hash must match exactly; each advertised range must have min ≤ max; peers connect only if their ranges overlap, and use the highest common version. Pre-negotiation (v1) identities are refused | Transport | Locked (`p2p.rs` negotiation tests) | Protocol-level for the one v1→v2 cutover; widening the range needs none |
| Merkle root | `types.rs::merkle_root_of` | Duplicate-last-node binary tree over tx ids | Yes | Locked (merkle tests + proofs) | Yes |

## 9. State application and replay

| Rule | Source | Current behavior | Consensus | Coverage | Hard fork |
|---|---|---|---|---|---|
| Apply order | `chain.rs::IndexState::apply_block` | Iterates `block.txs` in array order; credits **every** recipient including coinbase | Yes | **Locked (new)** replay test | Yes |
| Validate vs apply | both | Validate is **stricter** (coinbase excluded); apply never runs on an unvalidated block | Yes | **Locked (new)** own-block coinbase test | Yes |
| Supply accounting | validate `checked_add` vs apply `saturating_add` | Validate rejects overflow; apply saturates. Safe because validate always precedes apply | Yes | Indirect | Yes |
| Startup replay | `chain.rs::load_*` | Full chain re-validated on load; indexes rebuilt | Yes | **Locked (new)** `storage_replay_reproduces_identical_consensus_state` | Yes |
| Determinism of validation | whole path | Pure over (state, block); no map-iteration, time, or randomness in the decision | Yes | **Locked (new)** `repeated_validation_of_the_same_block_is_deterministic` | Yes |
| Mempool vs block admission | `mempool.rs` vs `chain.rs` | Mempool is **stricter** (min relay fee, count caps); block validation ignores those | No (policy) | Indirect | No |
