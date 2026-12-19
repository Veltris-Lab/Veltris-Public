# Genesis-Time Decision Register

Every open governance item classified by **when it must be decided**. The
organizing question is not "how important is this?" but "**does the cost of
deciding it change once mainnet genesis exists?**"

Classes: **MUST decide before genesis** · **STRONGLY RECOMMENDED before genesis** ·
**Can safely defer** · **Operational only** · **Not applicable**

Decision owner: **project maintainer** for all items (single-maintainer project),
via the [GOVERNANCE.md](../GOVERNANCE.md) process. "Deadline" is expressed relative
to the two gates that exist — public testnet and mainnet genesis — because no
calendar dates are committed.

---

## MUST decide before genesis

Changing these after genesis requires a hard fork that invalidates existing work.

| Item | Current behavior (verified) | Cost to change **before** genesis | Cost to change **after** genesis | Hard fork? | Recommendation | Deadline |
|---|---|---|---|---|---|---|
| **Mainnet PoW** | ~~SHA-256 (`network.rs:233`)~~ *Superseded:* the legacy SHA-256 mainnet selection is retired and fails closed; mainnet uses **VeltrisHash** on the frozen economic consensus path | **Trivial** — one constant + 2 tests | **Flag-day fork; every miner's hardware/software invalidated** | Yes | **DECIDED (G-01): VeltrisHash** ([G-01-PoW-Decision.md](G-01-PoW-Decision.md); analysis in [Mainnet-PoW-Decision.md](Mainnet-PoW-Decision.md)). M-03 still needs a live multi-node testnet running this exact configuration for ≥ 30 consecutive days | Decided; M-03 validation before mainnet genesis |
| **Mainnet PoW parameters** (scratchpad, iterations) | ~~Undefined — no mainnet VeltrisHash params exist~~ *Superseded:* frozen at a 16 MiB scratchpad and 2^19 iterations (`genesis.rs::mainnet_pow_params`); genesis `nBits = 0x1F080000` (target 2^243) | **Trivial** — pick constants, freeze vectors | Fork; re-tunes all mining | Yes | **DECIDED** with G-01 | Decided |
| **Signature domain separation** | `from\|to\|amount\|fee\|nonce\|timestamp` — no chain id | **Free for mainnet**; beta reset required | **Invalidates every signature ever produced** | Yes | **Option C** — versioned domain prefix ([Signature-Domain-Separation.md](Signature-Domain-Separation.md)) | Before mainnet genesis |
| **Genesis timestamp** | Mainnet `1_750_000_000` = **2025-06-15, already in the past** — a placeholder | Trivial | Impossible — defines the chain | Yes (new chain) | Set deliberately at launch; do not ship the placeholder | At genesis |
| **Genesis message/content** | Genesis is **empty** (no transactions, no embedded message) | Trivial | Impossible | Yes (new chain) | Keep empty (no premine); decide whether a commemorative message is wanted — note it would change the genesis hash | At genesis |
| **Chain identifiers** | `veltris-mainnet`, magic `0x564C544D` | Trivial | Network split | Yes | Keep as-is (distinct and tested) | At genesis |
| **Address encoding** | Hex `SHA-256(pubkey)`, network-independent | Moderate (wallet + tooling) | **Invalidates every address** | Yes | Keep as-is, **but note** network-independence is what enables the replay exposure; a network-tagged address format is the alternative to domain separation | Before mainnet genesis |
| **Maximum supply** | 40,000,000 VLTR; terminal emission exactly 4,000,000,000,000,000 Stardust (the cap), reached at height 940,000 | Trivial | **Most contentious possible fork** | Yes | Keep. Locked by test | Settled |
| **Reward schedule** | 100 VLTR, halving every 210,000 blocks; last subsidy at height 940,000 (6.25 VLTR), 0 afterwards | Trivial | Extremely contentious | Yes | Keep. Locked by test | Settled |
| **Fork activation mechanism** | **None exists** | **Low** — a table + pure function | The first fork must itself be a flag-day | Yes (it is a consensus feature) | **Fixed activation height** ([Fork-Activation-Design.md](Fork-Activation-Design.md)) | Before public testnet (to rehearse) |

## STRONGLY RECOMMENDED before genesis

Deferrable in principle, but far cheaper now and each is a known open risk.

| Item | Current behavior | Before genesis | After genesis | Hard fork? | Recommendation | Deadline |
|---|---|---|---|---|---|---|
| **Transaction-count rule** | **No consensus limit**; `DEFAULT_MAX_BLOCK_TXS=1000` is miner-template only | Low — a bound + tests | Fork; risks invalidating historical blocks | Yes | Adopt a tx-count limit (Phase 79 D-02 Option B) | Before public testnet |
| **Block-size rule** | **No consensus limit**; incidental caps 64 MiB (P2P) / 32 MiB (storage v2) | Low–moderate (needs a canonical size definition) | Fork | Yes | Decide together with tx-count; **at minimum align the storage/transport caps (non-consensus, do regardless)** | Before public testnet |
| **Timestamp bounds** | **No validation at all** | Low | Fork | Yes | Median-time-past monotonicity, past-only (Phase 79 D-03 Option A) — preserves the clock-free validation property | Before mainnet genesis |
| **Initial difficulty** | ~~Mainnet 3 (= `GENESIS_DIFFICULTY`)~~ *Superseded:* the frozen VeltrisHash mainnet path uses genesis `nBits = 0x1F080000` (target 2^243); the SHA-256-era difficulty 3 no longer applies to mainnet | Trivial | Fork | Yes | Decided with G-01. (Originally: re-evaluate against the chosen PoW, since difficulty 3 was set for SHA-256) | Decided |
| **Block interval** | Mainnet 150 s | Trivial | Fork | Yes | Confirm 150 s is intended for mainnet (beta uses 30 s, devnet 15 s) | Before mainnet genesis |
| **Retarget parameters** | ±1 per window, window 100, clamp `[1,12]` | Trivial | Fork | Yes | **Model first** — the ±1 response may be too slow and `MAX_DIFFICULTY=12` may be a reachable ceiling (Phase 79 G-07) | Before mainnet genesis |
| **Coinbase maturity** | Exactly one block (coinbase excluded from its own block's validation overlay) | Trivial | Fork | Yes | Decide whether a deeper maturity (e.g. 100 blocks) is wanted; the current rule is implicit and now test-locked | Before mainnet genesis |
| **Protocol version policy** | `PROTOCOL_VERSION = 2`; supported range `MIN_SUPPORTED_PROTOCOL..=MAX_SUPPORTED_PROTOCOL` (currently `2..=2`) negotiated at handshake, highest common version wins; v1 identities refused | Done — v2 was the one flag-day | None to widen the range; narrowing it partitions old peers | Protocol-level | **Implemented** (Phase 79 D-16 Option B). Still to do: demonstrate a rolling upgrade on testnet (M-05) | Before public testnet |

## Can safely defer

Changeable later at ordinary cost.

| Item | Current behavior | Why deferrable | Recommendation |
|---|---|---|---|
| **Fee rules** | Flat sender-declared fee; zero allowed at consensus; min-relay-fee is **mempool policy only** | Relay policy is node-local and needs no fork | Keep. Revisit only if a fee market becomes meaningful (which requires a block-size limit first) |
| **Reorg depth / finality** | Unbounded; strictly-greater work to reorg | Adding limits later is a fork, but the need depends on real hashpower | Defer until launch hashpower is observable |
| **Soft-fork mechanism** | None | Follows the hard-fork mechanism | Decide alongside, implement later |
| **Orphan handling** | Pool capped at 256 | Node-local, no fork | Keep; add an orphan/reorg metric |

## Operational only

No consensus impact; execution rather than decision.

| Item | Current | Required for |
|---|---|---|
| **Storage defaults** | **v2 default; >=100k-block migration/rollback certification passed; 72-hour certification soak passed in Round 2 (72.05 h)** | Complete; G-12 / M-18 closed. See [certification report](release/Storage-v2-72h-Certification-2026-09-22.md) |
| **Seed policy** | Placeholder configs since P49; no real hosts | ≥3 independent seeds + DNS before public testnet |
| Monitoring deployment | Docs only, nothing deployed | Public testnet |
| Faucet CAPTCHA | Abstracted, not wired | Public faucet |
| Connection rate limiting | Concurrency capped, rate not | Public seeds (firewall interim) |
| Platform coverage | Windows-only validated | Public testnet |

## Not applicable

| Item | Why |
|---|---|
| Compact/nBits target encoding | Difficulty is a leading-zero-hex count, not a compact target |
| Duplicate-input rules | Account model — no UTXO inputs exist |
| Premine / founder allocation | Genesis is empty by design; [Fair-Launch-Policy](Fair-Launch-Policy.md) forbids it |
| Beta→mainnet coin conversion | Explicitly forbidden by the fair-launch policy |

---

## Summary

| Class | Count |
|---|---|
| **MUST decide before genesis** | **10** |
| **Strongly recommended before genesis** | **8** |
| Can safely defer | 4 |
| Operational only | 6 |
| Not applicable | 4 |

### The genuinely cheap-now/expensive-later set

These five cost close to nothing today and are among the most expensive changes
possible after genesis:

1. **Mainnet PoW algorithm** — one constant. *(Since decided: VeltrisHash, G-01.)*
2. **Mainnet PoW parameters** — constants plus frozen vectors. *(Since decided:
   16 MiB scratchpad, 2^19 iterations.)*
3. **Signature domain separation** — a preimage string (plus a beta reset).
4. **Genesis timestamp** — currently a stale placeholder.
5. **Fork-activation mechanism** — a table and a pure function, and it unblocks
   everything else.

### Two items that are quietly coupled

- **Initial difficulty (3)** was chosen for SHA-256. If mainnet adopts VeltrisHash,
  difficulty 3 is almost certainly wrong — a VeltrisHash hash is orders of
  magnitude more expensive than a SHA-256 hash, so the same leading-zero
  requirement represents a completely different amount of work. **Deciding the PoW
  forces re-deciding the initial difficulty.** *(Superseded: mainnet adopted
  VeltrisHash under G-01, with genesis `nBits = 0x1F080000` (target 2^243), which
  resolved this coupling.)*
- **Address encoding** is network-independent, which is *why* cross-network replay
  is possible. Domain separation and network-tagged addresses are two solutions to
  the same problem; choosing one should be explicit rather than accidental.

