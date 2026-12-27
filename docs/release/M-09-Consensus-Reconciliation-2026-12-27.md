# M-09 — consensus rules documented: the reconciliation

**Criterion.** "Consensus rules documented." Acceptance condition as recorded:
*every rule in the surface documented, none implicit*; outstanding work:
*re-reconcile the documented surface against actual enforcement at current
HEAD.* Status before this pass: **NOT VERIFIED**, on the evidence line
"documents exist".

Source read at `ddc72bf` on `launcher/economic-stack`. Test execution evidence
from the preserved hosted run **52024427030**, both platforms.

---

## 1. The governing finding

**`docs/Consensus-Surface.md` described the retired prototype, not the chain
the node runs** — and did so without saying which path it was describing.

| Question | Evidence |
| --- | --- |
| What validates a block on the shipping path? | `econ_chain.rs:987` calls `block_validation::validate_header` (imported at `econ_chain.rs:71`); the body and state go through `econ_block::validate_economic_block` → `utxo::apply_block_authorized` |
| What did the surface document? | `types.rs::hash_meets_difficulty`, `types.rs::validate_with_pow`, `chain.rs::validate_next_block`, `chain.rs::next_difficulty`, `network.rs::Network::pow_algorithm`, `miner.rs`, `mempool.rs` |
| Same path? | **No.** Different modules, enforcing different rules |

This is **not a consensus defect**. Every discrepancy below is between a
document and the code, never between two pieces of code. No consensus value was
changed, and none was changed to match a document.

## 2. Every divergence found, by section

**§1 Block identity and proof of work**

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| PoW threshold | `difficulty` **leading `'0'` hex characters** — "string prefix test, **not a numeric target**" | `pow_compare::hash_meets_target`: the hash read as a **number** against a target decoded from **nBits** |
| PoW algorithm selection | per-network: devnet VeltrisHash, testnet legacy SHA-256, `Network::Mainnet` fails closed | VeltrisHash over the **frozen header-only preimage** (Phase 91B), magic mixed into the seed |
| Header serialization | height/prev/timestamp/**difficulty**/nonce/tx_root | the frozen header preimage carries **nBits**, not a `difficulty` integer |

**§2 Chain linkage and progression**

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| Difficulty retarget | retarget **only** on a window boundary, **±1 step**, clamped to `[MIN_DIFFICULTY, MAX_DIFFICULTY]` | **ASERT** (`asert::asert_next_target`), absolutely scheduled from the genesis anchor, evaluated **every block**, re-encoded through `compact_target::encode_compact_target` |
| nBits canonical form and bounds | **absent from the document** | step 5: `compact_target::decode_compact_target` rejects a non-canonical encoding even when it denotes a legal target |
| Timestamp validation | "**None.** No bounds on `timestamp` at all", filed as a deliberate **Gap — N/A to test** | **R1**: must exceed `median_time_past` of the ancestor window. **R2**: `MAX_FUTURE_DRIFT_SECS` above the validator clock |
| Deferred vs rejected | **absent from the document** | `ValidationOutcome::Deferred`, a third outcome. Only R2 produces it, and only when a clock is supplied; historical replay passes `now = None` so a replayed chain always reaches the same verdict |

The timestamp row was wrong **twice**: `src/chain.rs:1083` — the module the
surface *was* documenting — contains `check_timestamp_r1`, returning
`ChainError::TimestampTooOld` when `block.timestamp <= mtp`. The row described
neither path.

**§3 Genesis** — **accurate.** Genesis mints nothing; `block_reward_stardust(0)`
returns 0; the static export agrees (issuance arrives at height 1).

**§4 Coinbase**

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| **Coinbase maturity** | "**No further maturity rule.** Spendable from the next block onward", filed as "N/A (no rule to test)" | **`econ_block::COINBASE_MATURITY = 100`.** A coinbase output is not spendable until `height + 100` |
| Coinbase required / first / unique / height | attributed to `types.rs::validate_with_pow` | `utxo.rs`: `CoinbaseNotFirst`, `MultipleCoinbase { index }`, `CoinbaseHeightMismatch { expected, got }` |

The maturity row is the one with the most direct consequence for a
participant: told that coinbase is spendable from the next block, they would
have a transaction rejected for 100 blocks and no documentation explaining why.

**§5 Emission, supply and fees** — **accurate**, and the strongest section of
the old document. Verified by independent computation: 21,000,000 + 10,500,000
+ 5,250,000 + 2,625,000 + 625,000 = **40,000,000 VLTR**, reached exactly because
`FINAL_SUBSIDY_HEIGHT = 940,000` ends the schedule inside era 4. Every halving
to era 4 is an exact shift, so there is no truncation residue. An infinite
series from the same figures would give 42,000,000.

**§6 Transactions — the most serious section**

The surface described an **account/balance** chain. The shipping chain is a
**UTXO** chain (`src/econ_address.rs:1` — "the frozen UTXO chain";
`src/utxo.rs`, 1,616 lines).

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| **Duplicate inputs** | "**N/A** — Veltris is account/balance based, not UTXO; **there are no inputs**" | `DuplicateInput { op }`, `MissingUtxo { op }`, `AlreadySpent { op }` — double-spend rejection is the chain's central state rule |
| Nonce sequencing | per-sender nonce must be exactly the expected next value | **no per-sender nonce exists**; ordering is constrained by `ForwardReference` instead |
| Balance sufficiency | `balance >= amount + fee` | `OutputsExceedInputs { sum_in, sum_out }` — `Σout` may not exceed `Σin` |
| **Signature domain separation** | "**No chain-id/network separator** in `signable_bytes` (pre-existing finding **L-2**)", filed as **Gap (deferred)** | **closed**: `authorization.rs:190` — `h.update(&chain_id.to_le_bytes()); // REPLAY PROTECTION across networks` |
| Transaction id | SHA-256 over `signable_bytes` | `txid` **and `wtxid`**; the surface does not mention a witness id |

Also enforced and entirely absent from the document: `AmountOutOfRange`,
`InputSumOverflow`, `OutputSumOverflow`, `FeeOverflow`, `LocktimeNotMet`,
`OverwriteExistingUtxo`, `DuplicateCreatedOutpoint`, `StateUndoMismatch`, and
the two authorization errors `NonSignatureStateTransition` and
`FullTransactionAuthorization`.

**L-2's disposition is now split.** It is closed against the shipping chain and
remains open against the prototype's `types.rs::signable_bytes`. Recording it as
one open gap understated the shipping chain's protection — a reviewer reading
the old surface would conclude cross-network replay was unprotected when it is
not.

**§7 Block-level limits**

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| **Block size limit** | "**None at consensus level.** No byte-size cap", filed as "**N/A to test — see finding F-1**" | **`MAX_BLOCK_BODY_BYTES = 1_000_000`** (`block_body.rs:30`), enforced at `econ_block.rs:230` as spec E1 §11, and **tested on both sides of the boundary**: `g02_c39_body_of_exactly_max_block_body_bytes_is_valid`, `g02_c39_body_one_output_over_max_block_body_bytes_is_rejected` |

`block_template.rs:85` calls it "the consensus limit" in as many words. **F-1 is
not open against the shipping chain.** This is the second security finding the
old document carried as an open gap that the shipping code had already closed.

**§8 Serialization and network identity**

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| Consensus serialization | **JSON** via `serde` derives | a **frozen canonical binary** encoding (`block_body.rs`), with `BlockBody::parse` enforcing canonical form and size |
| Unknown/extra fields | unknown fields **ignored** on deserialize (finding **F-3**) | not applicable to the binary body encoding; a non-canonical encoding is refused rather than tolerated |
| Merkle root | duplicate-last-node binary tree over **tx ids** | `merkle_root_of_wtxids` — over **wtxids**, with the odd-node rule and duplicate rejection together **defeating CVE-2012-2459** (`block_body.rs:416`) |

**§9 State application and replay**

| Row | Surface said | Shipping enforces |
| --- | --- | --- |
| Apply order | `chain.rs::IndexState::apply_block` over `block.txs` | `utxo::apply_block_authorized`, pure over `(parent UTXO set, header, body, chain_id, cumulative issuance)` |
| **Undo data** | **absent from the document** | `utxo::BlockUndo` — every applied block yields undo data that must reconstruct the parent set exactly, or `StateUndoMismatch` |
| Supply accounting | validate `checked_add` vs apply `saturating_add` | the economic path's checked sums are rejections, not saturations |

## 3. The old document's Coverage column — audited mechanically

The column was the part most likely to be false, because a renamed or deleted
test leaves a citation that still reads convincingly. Both halves were checked:

* **49** distinct test names are cited across the document.
* **49 of 49 exist** in `src/` or `tests/` — checked against all 5,707 function
  names in the tree, not by eye.
* **49 of 49 executed and passed on *both* Windows and Linux** in run
  52024427030.

So the Coverage column is not stale.

**And each cited test has now been read.** Existence and a green result were
never what the criterion asks about; what each test *asserts* is. All 49 were
located and their assertions examined on 2026-12-27:

* **45 of 49 demonstrate their row directly**, and nearly all of them by
  asserting the specific error variant rather than merely that something
  failed — `BlockError::HashMismatch` for a tampered hash, `MissingCoinbase`
  for a missing one, `TxError::FromAddressMismatch` for a forged sender,
  `ChainError::NonceMismatch` for a nonce gap. An assertion that names the
  variant cannot be satisfied by an unrelated failure, which is the failure
  mode that makes a green suite misleading.
* **2 assert nothing of their own.** `v2_load_rejects_wrong_difficulty` and
  `v2_load_rejects_over_cap_issuance` are four-line bodies that hand a forged
  block to the shared helper `v2_forged_fallback`, and the helper carries the
  assertion: a reopened chain rejects the forged record and keeps the real
  tip. They are covered. A mechanical scan of the test body reports them as
  having no assertions at all, which is why this pass had to follow the calls
  instead of counting lines.
* **2 citations do not demonstrate the rule they are attached to:**
  * **"Genesis mints nothing"** cites
    `block_reward_halving_boundaries_are_pinned`, which asserts
    `block_reward_stardust(0) == 0` — a property of the emission *function* at
    height 0, not of the genesis *block*. The rule is in fact demonstrated,
    by `genesis_is_valid_at_the_networks_difficulty`, which asserts
    `genesis.txs.is_empty()` with the message "genesis must carry no premine".
    The rule holds; the citation is wrong.
  * **"Coinbase recipient"** cites the `wrong_coinbase_amount_rejected`
    family, which asserts `InvalidCoinbase` for a wrong **amount**. That test
    would pass whether or not recipient validation existed, so it does not
    demonstrate this row. The column already labels it *Indirect*, which was
    honest; measured against the criterion the row is **not covered**.

So: no citation is stale, two are mis-attached, and one rule of the retired
surface has no test that demonstrates it. All three findings concern the
retired document. None of them touches the shipping chain.

## 4. The correction made

Per instruction, the documentation was corrected to describe the actual
implementation, with the two paths separated explicitly:

* **`docs/Consensus-Surface-Shipping.md`** — new, and authoritative. The header
  pipeline in its spec §17 order; nBits, VeltrisHash, ASERT, MTP and the
  future-drift deferral; the three-way validation outcome; the canonical body
  encoding and the 1,000,000-byte limit; the UTXO rule set with every error
  variant; Ed25519 authorization with the chain id in the sighash; the coinbase
  rules including maturity 100; the emission schedule with the 940,000 cutoff
  and the arithmetic that makes the cap exact; state application with undo data
  and cumulative-work fork choice.
* **`docs/Consensus-Surface.md`** — retitled "the RETIRED PROTOTYPE", with a
  banner naming the shipping path, listing the seven places where reading it as
  the shipping chain gets the rules wrong, and pointing here.

**40,000,000 VLTR and the final subsidised block at 940,000 are unchanged**, as
are the emission schedule and every consensus value. The code was right; the
document was wrong.

## 5. Disposition

**M-09 remains NOT VERIFIED.**

The reconciliation is substantially done and the documentation is corrected, but
the criterion's bar is *every rule in the surface documented, none implicit*,
and three things stand between here and that:

1. **The new document's own coverage column does not exist.** Its §8 says so.
   Rules are named and sourced; per-rule regression citations are not. The
   method for producing them honestly is now established and exercised — read
   each test, follow its helpers, and check that the assertion names the rule
   — and applying it to the shipping surface is the remaining work. Two
   mis-attached citations in 49 is the rate to expect when a column is written
   from intent rather than from reading, which is why the new document has no
   column until the reading is done.
2. **Reorganization handling, economic mempool policy and the economic P2P
   surface** are listed as not yet enumerated rule by rule.
3. **No independent reader has checked either document against the code.** AI-
   assisted internal review is not independent acceptance (M-11).

Items 1 and 2 need nobody but time. Item 3 needs a reviewer, and is the same
constraint that blocks M-22 and M-23.

## 6. The two coverage gaps, closed (2026-12-27)

**"Genesis mints nothing" -- the correct evidence attached.** The rule was never
in doubt and nothing about it changed; its citation was. The row now cites three
tests, because the property has three parts: the emission function returns 0 at
height 0 (`block_reward_halving_boundaries_are_pinned`, the test that had been
cited alone), the genesis block carries no transactions at all
(`genesis_is_valid_at_the_networks_difficulty`, which asserts
`genesis.txs.is_empty()` with the message "genesis must carry no premine"), and
the mainnet ceremony profile allocates nothing
(`econ_node::ceremony::b1_mainnet_genesis_allocation_is_empty`). No transactions
means no coinbase and no outputs, so genesis creates nothing spendable and issues
nothing. The *Genesis shape* row above already recorded "no transactions (no
premine)" against the same test; the two rows now point at each other.

**"Coinbase recipient" -- the rule established first, then covered.** The shipping
implementation enforces **no recipient rule**. `coinbase_output_sum`
(`econ_block.rs:306`) sums `out.amount` and reads no recipient field, and nothing
else in `validate_economic_block` looks at one: the constraint is
`sum(coinbase) <= subsidy + fees`, a cap on the amount. That is correct for proof
of work -- a miner chooses their own payout address -- so the documentation was
wrong, not the code, and **no consensus restriction was introduced to make the
old sentence true**.

The rule that does exist had no control, so one was added:
`econ_block::tests::m09_the_coinbase_recipient_is_unconstrained_and_only_the_amount_is_capped`.
Positive: six distinct recipients, and a coinbase split across two different
recipients, are all accepted with an identical economic outcome. Negative: one
stardust over the ceiling is refused -- `ExcessiveReward { claimed, subsidy,
fees, ceiling }` -- for each of those same recipients, so the cap is demonstrated
to be on the amount and not on identity. The negative half is also what makes the
positive half mean anything: a validator that accepted everything would fail it.

It is written so that **introducing a recipient restriction would fail this
test.** A documentation correction must not be able to smuggle in a consensus
rule, and a future change that wants one will have to say so here, in the open.

Executed on this machine: `cargo test --lib m09_the_coinbase_recipient` returned
`test result: ok. 1 passed; 0 failed` (2137 filtered out). Hosted execution on
both platforms comes with the authoritative acceptance.

**M-09's remaining condition.** With both gaps closed and the retired-prototype
links corrected, what is left is the hosted run: the 49 cited tests are reviewed,
and the two corrected rows now carry controls, but the corrected tree has not yet
been through a complete Windows and Linux acceptance. M-09 is **not finalized**
until it has, and this document does not finalize it.