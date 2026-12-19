# Pre-Genesis Implementation Plans

Concrete plans for each recommended decision. **These are plans, not
implementations. No production code has been written.** Each plan executes only on
explicit approval of the corresponding decision.

Ordering follows [Consensus-Decision-Dependencies.md](Consensus-Decision-Dependencies.md).

---

## Plan 1 — Fork-activation mechanism

**Decision:** [Fork-Activation-Design.md](Fork-Activation-Design.md) — fixed
activation height, per network.

| | |
|---|---|
| **Files likely to change** | `src/network.rs` (or new `src/rules.rs`): `enum Rule`, per-network activation table, `pub fn rule_active(network, rule, height) -> bool`. `src/rpc.rs`: report the active rule set in `/health` (non-consensus). |
| **Production functions affected** | None initially — the mechanism is inert until a rule uses it. Call sites appear only when a gated rule ships. |
| **Tests required first** | `rule_active` truth table per network; height-0 rules active at genesis; a rule with height H inactive at H−1 and active at H; unknown-rule behavior. |
| **Tests required after** | A "mine across the activation height" integration test: mine to H−1 under the old rule, cross H, assert the new rule; then **resync from genesis and assert the identical chain** (protects Phase 77 replay equality). |
| **Compatibility impact** | **None while no rule is gated.** Introducing the mechanism alone changes no accept/reject decision. |
| **Migration impact** | None. |
| **Rollback plan** | Revert the commit; nothing on disk or on the wire changes. |
| **Risk** | **Low** — the mechanism is additive and inert until used. |
| **Fresh beta genesis required?** | **No.** |
| **Wallet regeneration required?** | **No.** |
| **Beta chain data invalidated?** | **No.** |

> This is the **safest plan in this document** and the one that unblocks the others.
> It can proceed with the least risk.

## Plan 2 — Mainnet PoW = VeltrisHash

**Decision:** [Mainnet-PoW-Decision.md](Mainnet-PoW-Decision.md) — Option B.

| | |
|---|---|
| **Files likely to change** | `src/network.rs`: move `Network::Mainnet` out of the `Sha256` arm in `pow_algorithm()`; add `MAINNET_VELTRISHASH_SCRATCHPAD_BYTES` / `_ITERATIONS`. Possibly `genesis_difficulty()` (see Plan 6). `docs/Networks.md`, `docs/Consensus.md`, `README.md`. |
| **Production functions affected** | `Network::pow_algorithm` only. Everything else reads through it — **no validation, mining, or serialization code changes**. |
| **Tests required first** | **CUDA-vs-CPU parity executed on real CUDA hardware** (blocked today — see [PoW-Verification-Report.md](PoW-Verification-Report.md)); determinism on a second platform (Linux minimum); frozen vectors **at the chosen mainnet parameters**; a validation-cost benchmark at those parameters. |
| **Tests required after** | Split `network.rs::mainnet_and_testnet_consensus_parameters_unchanged` (testnet stays SHA-256, mainnet asserts VeltrisHash + exact params); update `types.rs::testnet_and_mainnet_still_use_legacy_sha256`; assert mainnet genesis validates under the new algorithm. |
| **Compatibility impact** | **None to any existing network.** Devnet, beta, testnet are untouched. Mainnet has never run. |
| **Migration impact** | None — no mainnet data exists. |
| **Rollback plan** | Revert the constant. Safe **only while mainnet has not launched**. |
| **Risk** | **Low technically** (one constant), **high in consequence** — it is irreversible after genesis. |
| **Fresh beta genesis required?** | **No.** |
| **Wallet regeneration required?** | **No.** |
| **Beta chain data invalidated?** | **No.** |

**Blocking prerequisite:** the two unresolved verification gaps (CUDA execution,
non-x86-64 determinism) must be closed first. **Do not adopt on inspection alone.**

## Plan 3 — Mainnet PoW parameters

| | |
|---|---|
| **Files likely to change** | `src/network.rs` (new constants); `src/veltrishash.rs` **tests only** (new frozen vectors); `docs/VeltrisHash.md`. |
| **Production functions affected** | None — parameters are inputs to the existing function. |
| **Tests required first** | Benchmark verification cost and memory footprint at candidate sizes; confirm the GPU miner's VRAM sizing handles the choice. |
| **Tests required after** | **New frozen vectors at the mainnet parameters** (the existing 12 cover devnet-class sizes); `hardware_scratchpad_sizes_all_run` extended. |
| **Compatibility impact** | None (mainnet only). |
| **Risk** | **Medium** — a too-large scratchpad makes validation expensive for every node (a DoS consideration); too small weakens ASIC resistance. This is a genuine engineering tradeoff, not a formality. |
| **Beta data invalidated?** | **No.** |

## Plan 4 — Signature domain separation (Option C)

**Decision:** [Signature-Domain-Separation.md](Signature-Domain-Separation.md).

| | |
|---|---|
| **Files likely to change** | `src/types.rs`: `Tx::signable_bytes` (add `VLTR\|v1\|tx\|{chain_id}` prefix) — this requires the network to be available at signing/verification time, which is the **main structural question** (currently `signable_bytes` takes no network argument). Callers: `Tx::sign`, `Tx::verify`, `chain.rs` validation, `mempool.rs`, `rpc.rs`, `wallet_gen`, `faucet`, `pool`. |
| **Production functions affected** | `signable_bytes`, `sign`, `verify`, and every caller — **the widest blast radius of any plan here**. |
| **Tests required first** | A test asserting the delimiter is unambiguous (addresses/numerics cannot contain `\|`); a cross-network replay test proving a tx signed for network A **fails** verification on network B. |
| **Tests required after** | Update every signing/verification test; re-verify `tx_id_is_sha256_of_signable_bytes_and_deterministic` (the **tx id changes** because it hashes the same preimage); cross-network replay rejection; `tests/cross_network.rs` extended. |
| **Compatibility impact** | **Breaking.** Every existing signature becomes invalid. **Transaction ids change**, so any stored txid reference becomes stale. |
| **Migration impact** | **Beta and testnet must be reset from a fresh genesis.** Wallets are *not* migrated — they keep working; their history does not. |
| **Rollback plan** | Revert **before** any chain you intend to keep is generated. After that, rollback is another reset. |
| **Risk** | **High** — widest code impact, and it invalidates existing chain data. |
| **Fresh beta genesis required?** | **YES.** |
| **Wallet regeneration required?** | **No** — keys and addresses are unchanged; only signatures over new transactions differ. |
| **Beta chain data invalidated?** | **YES — this is a Phase 80 stop condition and requires explicit approval.** |

**Sequencing note:** because this forces a chain reset, it must be decided **before**
a public testnet that outside developers depend on — otherwise their network is
reset too.

## Plan 5 — Transaction-count limit

| | |
|---|---|
| **Files likely to change** | `src/types.rs::validate_with_pow` (or `chain.rs::validate_next_block`) — add a count check gated by `rule_active`; `src/network.rs` (the limit constant + activation height); `src/miner.rs` (align `DEFAULT_MAX_BLOCK_TXS`). |
| **Production functions affected** | Block validation — **this changes accept/reject behavior**, hence the activation gate. |
| **Tests required first** | Plan 1 must land (the gate must exist). |
| **Tests required after** | Consensus-matrix item **C-39**: at-limit accepted, over-limit rejected, and (below the activation height) over-limit still accepted. |
| **Compatibility impact** | Restricting — **soft-fork-shaped**: old nodes accept blocks new nodes reject, so miner-majority adoption suffices. |
| **Migration impact** | None if the mainnet activation height is 0 and testnet uses a rehearsal height. |
| **Rollback plan** | Move or remove the activation height in a release **before** the height is reached. |
| **Risk** | **Medium** — the limit *value* is a judgement call requiring the Plan 3 verification-cost data. |
| **Beta chain data invalidated?** | **No**, provided the activation height is set ahead of the current beta tip. |

**Companion (non-consensus, do regardless):** align `MAX_RECORD_BYTES` (32 MiB)
with `MAX_MESSAGE_BYTES` (64 MiB) in `src/storage_v2.rs`. This removes the v1/v2
storability divergence, needs no fork, and **should proceed independently of the
consensus decision**. Risk: Low. Beta data: unaffected.

## Plan 6 — Timestamp rule (median-time-past, past-only)

| | |
|---|---|
| **Files likely to change** | `src/chain.rs::validate_next_block` (an MTP check gated by `rule_active`); `src/network.rs` (activation height); `docs/Consensus.md`. |
| **Production functions affected** | Block validation — changes accept/reject behavior. |
| **Tests required first** | Plan 1. |
| **Tests required after** | Consensus-matrix item **C-12**: a block at/below MTP rejected, above accepted, boundary exact; **plus an explicit assertion that validation still reads no wall clock** (the property that must not be lost). |
| **Compatibility impact** | Restricting; soft-fork-shaped. |
| **Risk** | **Medium** — a badly specified rule could reintroduce clock dependence or reject honest blocks. |
| **Beta chain data invalidated?** | **No**, if activated above the current tip — **but existing beta blocks must be checked** against the proposed rule before choosing a height, since historical blocks have unvalidated timestamps. |

**Follow-on:** re-run the retarget modelling (G-07) **after** this lands; earlier
conclusions assume unbounded timestamps.

## Plan 7 — Initial difficulty recalculation

| | |
|---|---|
| **Files likely to change** | `src/network.rs::genesis_difficulty()` for mainnet. |
| **Tests required first** | Measured hash rate at the chosen mainnet parameters on reference hardware. |
| **Tests required after** | Update `mainnet_and_testnet_consensus_parameters_unchanged` (which currently asserts difficulty 3 for both). |
| **Risk** | **Medium** — too high stalls the chain at launch; too low produces a burst of trivial blocks. |
| **Beta data invalidated?** | No. |

> **Do not skip this.** Difficulty 3 was calibrated for SHA-256. Carrying it over to
> VeltrisHash unexamined would be an accident.

## Plan 8 — Protocol version negotiation

| | |
|---|---|
| **Files likely to change** | `src/network.rs` (`MIN_SUPPORTED_PROTOCOL` / `MAX_SUPPORTED_PROTOCOL`); `src/p2p.rs` handshake. |
| **Production functions affected** | Handshake only — **no consensus impact**. |
| **Tests required after** | Peers within the supported range connect; outside the range are refused; the negotiated version is reported. |
| **Compatibility impact** | Introducing it needs **one** synchronized upgrade; afterwards rolling upgrades work. |
| **Risk** | **Low.** |
| **Beta data invalidated?** | **No.** |
| **Status** | **Implemented.** `MIN_SUPPORTED_PROTOCOL` / `MAX_SUPPORTED_PROTOCOL` in `src/network.rs`; range negotiation in the `src/p2p.rs` handshake; `PROTOCOL_VERSION = 2` is the one synchronized upgrade. Code tests cover the current range, overlap and highest-common selection, no overlap, malformed ranges, network/genesis mismatch, and refusal of pre-negotiation identities; the negotiated version is logged. **Outstanding:** no mixed-version rolling upgrade has been rehearsed on testnet (M-05). |

---

## Risk and blast-radius summary

| Plan | Risk | Beta reset? | Wallet regen? | Changes accept/reject? | Approval needed |
|---|---|---|---|---|---|
| 1 — Fork activation | **Low** | No | No | No (inert) | Yes |
| 2 — Mainnet PoW | Low (code) / High (consequence) | No | No | Mainnet only (no chain yet) | Yes + verification gaps closed |
| 3 — PoW parameters | Medium | No | No | Mainnet only | Yes |
| **4 — Domain separation** | **High** | **YES** | No | **Yes (all networks)** | **Yes — stop condition** |
| 5 — Tx-count limit | Medium | No | No | Yes (gated) | Yes |
| 6 — Timestamp rule | Medium | No | No | Yes (gated) | Yes |
| 7 — Initial difficulty | Medium | No | No | Mainnet only | Yes |
| 8 — Version negotiation | Low | No | No | No | Yes |
| **Cap alignment (non-consensus)** | **Low** | No | No | **No** | Lightweight |

## Recommended execution order

1. **Plan 1** (fork activation) — lowest risk, unblocks 5 and 6.
2. **Cap alignment** — non-consensus, removes a live divergence, no approval friction.
3. **Plan 8** (version negotiation) — low risk, before outside operators arrive.
4. **Close the PoW verification gaps** (CUDA + second platform) — prerequisite for 2.
5. **Plan 2 + 3 + 7** (PoW, parameters, difficulty) — decide and land together; they are one coupled decision.
6. **Plan 4** (domain separation) — **highest blast radius; requires a beta reset. Do it before any long-lived public testnet.**
7. **Plans 5 and 6** (tx-count, timestamps) — ship through the Plan 1 mechanism.

## Standing constraint

**None of these plans may be executed on the basis of this document.** Each
requires explicit approval of its decision, and Plan 4 additionally invalidates
existing beta chain data — a Phase 80 stop condition.
