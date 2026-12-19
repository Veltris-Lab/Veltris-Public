# Deterministic Block Templates & Miner Integration — Phase 114

Candidate-block construction in [`src/block_template.rs`](../../src/block_template.rs),
joining the Phase-112 [`econ_mempool::Mempool`](../../src/econ_mempool.rs) to the
Phase-108 [`econ_chain::EconomicChain`](../../src/econ_chain.rs) so mining produces
**full blocks instead of empty ones**. **Candidate construction only — no consensus
rule is defined, changed, or duplicated.** A template is a proposal; it is accepted or
rejected exclusively by [`econ_block::validate_economic_block`](../../src/econ_block.rs)
through `EconomicChain::connect_block`, the same path a block from the network takes.

Untouched by this phase: the canonical 92-byte header, PoW, ASERT, serialization,
`txid`/`wtxid`, Merkle, authorization, UTXO semantics, subsidy, issuance, economic
validation, reorganization, body networking, transaction networking, `econ_mempool`
admission rules, the body store, and the economic store.

## Architecture

```text
EconomicChain (active economic tip, UTXO set, issuance)
        │                                   Mempool (admitted txs + cached fees)
        └───────────────┬───────────────────────────┘
                        ▼
              BlockTemplateBuilder::build       ← TemplateConfig (policy bounds)
                        ▼
                  BlockTemplate  ── stats ──►  TemplateStats
                        │  binding ─────────►  TemplateBinding (staleness key)
                        ▼
                 MiningTemplate  ──────────►  grind()  (unchanged PoW primitives)
                        ▼ assemble(nonce)
                    MinedBlock
                        ▼ submit_template_if_current
        EconomicChain::connect_block  →  economic validation  →  Extended / Reorganized
                        ▼
                 resync_mempool  (new tip / disconnect / reorganization)
```

Every economic quantity is **reused, never re-implemented**: the subsidy schedule is
`econ_block::block_subsidy`; fees are the values `apply_block_authorized` already
computed at admission; selection is the mempool's own `block_template`; serialization
and the Merkle commitment are `block_body`; the target, timestamp policy, and
proof-of-work hash are the frozen `asert`, `frozen_runtime::candidate_timestamp`,
`compact_target`, and `block_validation::header_pow_hash`.

## Template builder

`BlockTemplateBuilder::build(chain, mempool, now)` extends the **active economic tip**
(never the header tip, whose state may not yet be applied) and is a pure function of
`(tip, mempool contents, config, now)`:

1. **Chain agreement** — the mempool must be validating against the chain's economic
   height, else `ChainMismatch` (its cached fees would describe another state).
2. **Header fields** — height `tip + 1`; MTP over the ancestors up to the parent;
   timestamp `max(now, parent + 1, MTP + 1)` (frozen policy, never rolled back);
   `nBits` from `asert_next_target` + `encode_compact_target`.
3. **Selection** — see below.
4. **Coinbase** — see below.
5. **Self-check** — `validate_template` runs before the template can reach a miner.

`TemplateConfig` carries the payout `pkh`/output type, the coinbase tag, the byte,
weight, and transaction-count bounds, `claim_fees`, and `allow_empty`. Policy bounds
are always intersected with the consensus bound `MAX_BLOCK_BODY_BYTES`, so a template
can never exceed a consensus limit however it is configured.

## Transaction selection

The mempool already produces the deterministic, dependency-respecting, fee-rate
ordered candidate list (ties broken by `txid`, parents always before children). The
template **truncates that order at the first transaction that does not fit** its
budget — truncating a dependency-ordered list at a prefix can never break a dependency.

Budget: `min(max_block_bytes, max_block_weight, MAX_BLOCK_BODY_BYTES)` minus the
4-byte `tx_count` prefix and the coinbase. Because inputs (136 B) and outputs (41 B)
are fixed width, the coinbase's size does not depend on the amount claimed, so the
budget is reserved before the fees are known — no circularity. Weight is the serialized
size (Veltris has no witness discount); it is a second, independently configurable
bound over the same quantity, never a laxer one. `TemplateStats::truncated` records
whether a bound stopped selection early.

## Coinbase construction

`Transaction::new_coinbase(height, tag, [payout])` with
`amount = block_subsidy(height) + fees` (or just the subsidy when `claim_fees` is
false — forgoing fees burns them, which E6 allows). After the subsidy ends, a block
with no fees gets a coinbase with no outputs (Economic-Consensus-v1, "Empty Coinbase
When Nothing Can Be Claimed"), and a block with fees under `claim_fees = false` is
refused with `TemplateError::ForgoneReward`, since its coinbase could claim nothing. The claim is clamped
to the remaining supply headroom; the frozen schedule can never mint past the cap, but
claiming *less* than the E6 ceiling is always valid, so the builder honours the cap
defensively rather than proposing a block consensus would reject. The coinbase is
always transaction 0 and binds its height in `coinbase_data`.

## Fee accounting

Fees are never recomputed: each selected transaction contributes the fee its mempool
entry already holds (`Σinputs − Σoutputs`, computed by the frozen validator at
admission), summed with checked arithmetic (`FeeOverflow`). `TemplateStats` reports
`total_fees`, `subsidy`, and `coinbase_amount`, and `validate_template` re-derives the
coinbase sum from the body and rejects any claim above `subsidy + fees`. Tests assert
the template's accounting equals what `validate_economic_block` independently reports.

## Miner integration

A miner consumes a `MiningTemplate` — height, parent, Merkle root, timestamp, `nBits`,
target, network magic, PoW parameters — and **nothing about how the transactions were
selected**. `grind(mt, start_nonce, max_hashes, stop)` searches nonces with the
unchanged `header_pow_hash` + `hash_meets_target`, observing cancellation *between*
nonces so nothing partial is ever produced (`Found` / `Exhausted` / `Interrupted`).
`BlockTemplate::assemble(nonce)` turns an accepted nonce into a `MinedBlock` — and
returns `None` for a nonce that misses the target, so a miner (or a pool submission)
cannot smuggle in a bad share. `submit_mined` hands the block to
`EconomicChain::connect_block`; acceptance remains entirely the chain's decision.
`mine_next_block` is the end-to-end convenience: build → grind → staleness check →
submit → resynchronize the mempool.

## Template invalidation

Every template carries a `TemplateBinding`: the parent hash, the parent height, and a
fingerprint of the mempool (`blake3` over the confirmed height and the sorted admitted
`txid`s). `BlockTemplate::is_stale(chain, mempool)` is true whenever the tip moved —
new block, disconnect, reorganization — or the mempool changed at all.
`submit_template_if_current` refuses a stale candidate with `TemplateError::Stale`
instead of connecting it, so **a stale template is never mined further and never
submitted**; the caller rebuilds.

## Chain events

`resync_mempool(chain, mempool, confirmed, restored)` re-points the mempool at the
chain's current active economic state after **any** event, delegating to the mempool's
own deterministic `update_chain`:

- **new tip** — the confirmed `txid`s are dropped, the rest re-validated;
- **disconnect** — the block's transactions are handed back and reconsidered;
- **reorganization** — newly-confirmed dropped and disconnected ones restored in one
  step;
- **empty mempool** — a coinbase-only template, still fully valid;
- **large mempool** — selection truncates at the configured bounds.

Regeneration is deterministic: two nodes that reach the same tip by different paths
(mining vs. receiving, or across a reorganization) build identical templates.

## Limits

Serialized size, weight, and transaction count (coinbase included) are all enforced,
each clamped to `MAX_BLOCK_BODY_BYTES`; the coinbase is always first; dependency order
is preserved and re-checked. A configuration with no room for the coinbase fails with
`ResourceLimit` rather than producing an invalid candidate.

## Error model (`TemplateError`, all distinct)

`EmptyMempool` · `Stale { expected_parent, actual_parent }` ·
`ResourceLimit { what, got, max }` · `DependencyViolation { tx_index, missing_parent }`
· `FeeOverflow` · `Serialization` · `CoinbaseConstruction` ·
`ChainMismatch { chain_height, mempool_height }` · `TargetUnencodable`. End-to-end
mining adds `MineError::{Template, Chain, Exhausted, Interrupted}`.

## Tests (32)

**Positive** — empty template; single transaction; large mempool fully selected;
dependency chain ordered parents-first (admitted in reverse); maximum block size,
maximum block weight, and maximum transaction count each truncating deterministically
(and the truncated block still validating through consensus); coinbase reward matching
the frozen schedule; forgoing fees; fee accounting matching the mempool and consensus;
regeneration after a tip change; mempool-change staleness; a three-block mined chain
with replay verification; disconnect restoring a transaction into the next template;
reorganization rebuilding the template on the new tip.

**Negative** — dependency violation; oversized template; invalid fee accounting (both
over-claim and mis-stated stats); resource exhaustion (no room for the coinbase by
count, bytes, or weight); a stale template refused at submission with the chain left
unmoved; empty-mempool policy; chain mismatch; a nonce that misses the target
assembling nothing, plus grind exhaustion and cancellation.

**Property** — identical chain + mempool ⇒ identical template; ordering independent of
arrival order; the template validates through economic consensus; regeneration
converges across two nodes that reached the same tip differently.

**Miner regression** — a mined template is accepted unchanged: only the nonce differs,
`ConnectOutcome::Extended`, and fees, issuance, UTXO commitment, and a full replay from
genesis all match what `validate_economic_block` independently predicted.

**Regression** — consensus constants unchanged; serialization unchanged (body,
transactions, and header all round-trip); building a template mutates neither the
mempool nor the relay inventory nor the chain; economic validation identical for a
template-built and a hand-assembled body.

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings) ·
`cargo test` / `cargo test --release` green (the unrelated legacy `stress` flake, if it
fires, passes on isolated retry) · `cargo build --release` clean · `git diff --check`
clean.

## Known limitations

- Selection is **prefix truncation**, not bin-packing: once a transaction does not fit,
  selection stops rather than searching for a smaller one that would. Deterministic and
  dependency-safe, but not fee-optimal at a full block.
- Weight is defined as the serialized size. Veltris has no witness discount, so the two
  bounds coincide; a future witness-discounted weight would be a consensus change and is
  out of scope.
- Templates are built on the **active economic tip**. When the header tip runs ahead
  (bodies still missing), mining extends the economic tip and the candidate is a side
  branch until the gap is filled.
- The grinder is single-threaded and synchronous; multi-threaded and GPU mining against
  a `MiningTemplate` are not wired here.
- No template cache or long-poll: `is_stale` reports invalidation, and the caller
  rebuilds.

## Remaining work (deferred, not begun)

Wallet, JSON-RPC, explorer, mining pools, the public economic testnet, and mainnet
launch. Mainnet placeholders remain `Unset`.
