# G-01 — Proof-of-Work Decision Record (BINDING)

**Status: DECIDED — FROZEN.** Recorded Phase 86A. This closes governance item
G-01, the single most important pre-genesis consensus decision.

This is a decision record, not a redesign. The analysis that led here is in
[VeltrisHash-Go-NoGo.md](VeltrisHash-Go-NoGo.md) (Phase 83),
[Mainnet-PoW-Decision.md](Mainnet-PoW-Decision.md), and the governance entry
[Protocol-Governance.md](Protocol-Governance.md) §G-01. Those documents are
retained unchanged as the record of how the decision was reached.

## The decision

1. **Veltris mainnet proof-of-work is VeltrisHash.** This is binding and frozen.
2. **SHA-256 is not valid for Veltris mainnet consensus.** A mainnet block whose
   proof of work is SHA-256 is invalid by definition.
3. **VeltrisHash is consensus-critical from genesis.** The genesis block and
   every block after it are mined and verified under VeltrisHash. There is no
   pre-VeltrisHash phase of the mainnet chain.
4. **No premine.** The genesis block carries no transactions; no coins exist
   before the first mined block. This is unchanged and reaffirmed here.
5. **No privileged mining path.** There is no key, address, flag, or build that
   can mine on easier terms than any other participant.
6. **No developer-only consensus override.** No party can accept a block that
   fails VeltrisHash, relax difficulty, or bypass validation. Consensus is a
   pure function of `(network, rule, height)` and the block itself.
7. **GPU-produced work must remain CPU-verifiable.** Any block found by a CUDA
   (or other accelerator) miner must verify identically under the canonical CPU
   VeltrisHash implementation. GPU/CPU digest parity is a release invariant, not
   an optimisation detail — it is already exercised by
   `pow_consistency` and the CUDA parity tests.
8. **Historical SHA-256 material is reference-only.** SHA-256 code, benchmarks,
   or analysis may remain in the tree **only** where it is clearly marked
   non-mainnet or reference-only. SHA-256 remains a legitimate **devnet/testnet
   convenience and a benchmarking baseline**; it is never a mainnet consensus
   option.

## Genesis proof-of-work target

With G-01 frozen to VeltrisHash, the genesis compact target is the VeltrisHash
candidate reconfirmed in Phase 86:

| Field | Value |
|---|---|
| `nBits` | **`0x1F080000`** |
| Decoded target | **`2^243`** |
| Per-block work `W = 2^256/(target+1)` | **`2^13`** (8,192 expected hashes) |
| `POW_LIMIT` | `2^243` (spec §15: equals the genesis target) |
| Canonical? | Yes — mantissa `0x080000` is in `[2^16, 2^24)`; exponent 31 |

Reconfirmed mechanically in Phase 86; see
[Consensus-Package-Recommendation.md](Consensus-Package-Recommendation.md) and
`tests/difficulty_simulation.rs::candidate_genesis_nbits_decode_correctly`.
Expected initial block production at this target, from the measured VeltrisHash
32-MiB rates (25.08 H/s per CPU core; 69 H/s per RTX 4060): ~2.2 CPU cores, or
under one such GPU, land the chain near the 150-second target interval. The
genesis target is deliberately biased *easier* than a realistic launch so the
chain never stalls at start (see
[Difficulty-Parameter-Search.md](Difficulty-Parameter-Search.md)).

## What is NOT changed by this record

Stated plainly so the record does not overclaim:

- **At the time of this record, the code still configured mainnet as SHA-256.**
  `Network::Mainnet` returned SHA-256, pinned by
  `pow_consistency::mainnet_pow_selection_is_unchanged`.
  Changing that configuration is **genesis/activation work** (a later
  implementation phase), deliberately out of scope for this checkpoint. This
  record makes the governance decision binding; it does **not** flip the code
  default. The gap is flagged here, not hidden — when mainnet PoW is activated,
  that test and the `Network::Mainnet` PoW selection change together.
  *Follow-up (after this record):* the legacy `Network::Mainnet` PoW selection
  was retired rather than flipped — it now fails closed, pinned by
  `pow_consistency::legacy_mainnet_pow_selection_fails_closed` — and mainnet
  consensus lives only on the frozen economic path (`veltris-node`, network
  `veltris-mainnet`), which uses VeltrisHash.
- **The genesis timestamp is still unset**, and the genesis block is not
  generated, mined, or finalised. Those are explicitly deferred.
- **VeltrisHash activation on mainnet remains gated** by the remaining pre-genesis
  work (difficulty representation/ASERT implementation, then genesis). This
  record removes the *algorithm* question from that gate; it does not remove the
  gate.

## Consequences for the consensus specification

`Veltris-Consensus-Spec-v1.1` §7 (target comparison) and §15 (genesis) are now
fully determined at the algorithm level:

- **The digest in §7 is the VeltrisHash digest** — a 32-byte value compared
  big-endian against the target. This resolves the previously
  algorithm-dependent input to §7 and to implementation step 3 (target
  comparison).
- **The E-2 overflow path is now the live path.** Phase 84D established that the
  ASERT product-overflow substitution is unreachable at SHA-256's `2^232` target
  but **reachable at the VeltrisHash `2^243` target** (threshold ~`2^239`).
  v1.1's mandatory ≥512-bit wide arithmetic handles it; the implementation of
  ASERT (a later phase) must exercise the reachable path.

## Downstream status changes (recorded in the affected documents)

| Document | Change |
|---|---|
| [Protocol-Governance.md](Protocol-Governance.md) §G-01 | marked **DECIDED (VeltrisHash)** |
| [Genesis-Consensus-Freeze.md](Genesis-Consensus-Freeze.md) | G-01 **OPEN → DECIDED**; genesis target no longer "blocked on G-01" |
| [Consensus-Readiness-Review.md](Consensus-Readiness-Review.md) | pacing-item banner: G-01 resolved |
| [Consensus-Implementation-Risk-Register.md](Consensus-Implementation-Risk-Register.md) | R-5 no longer "blocked on G-01"; the digest is defined |
| [Consensus-Implementation-Plan.md](Consensus-Implementation-Plan.md) | the G-01 gate on steps 3/5/6 is discharged |
| [Veltris-Consensus-Spec-v1.1.md](Veltris-Consensus-Spec-v1.1.md) §15 | genesis algorithm marked VeltrisHash; `nBits = 0x1F080000` |
