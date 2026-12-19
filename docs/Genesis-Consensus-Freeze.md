# Genesis Consensus Freeze Checklist

Phase 84B Task 7. Every consensus decision that must be settled before mainnet
genesis, with its status.

**Status key:** **DONE** — decided and implemented. **DECIDED** — recommendation
made and accepted, not yet implemented. **OPEN** — not decided. **BLOCKED** —
cannot be decided until a prerequisite resolves. **IMPLEMENTED — validation
pending** — implemented and tested in code; operational validation outstanding.

> **Historical note (Phase 84B).** Phase 84B itself changed no production code;
> every item it marked DECIDED was a *recommendation from a design phase*, not an
> implementation, and not an approval. The status columns below have since been
> maintained against the current repository, so they describe today's state, not
> only what Phase 84B did.

## Blockers

| ID | Decision | Status | Notes |
|---|---|---|---|
| **G-01** | PoW for testnet/mainnet | **DONE** | Decided in Phase 86A — binding record [G-01-PoW-Decision.md](G-01-PoW-Decision.md) — and implemented: the frozen economic mainnet path uses **VeltrisHash** (16 MiB scratchpad, 2^19 iterations) from genesis, with genesis `nBits = 0x1F080000` (2²⁴³). Legacy `Network::Mainnet` PoW fails closed. **Not yet shown operationally:** M-03's live multi-node testnet run of this exact configuration for ≥ 30 consecutive days is outstanding. |
| **G-02** | Block-size / tx-count limit | **DONE** | The frozen economic path limits a block's canonical serialized body to `MAX_BLOCK_BODY_BYTES` = 1,000,000 bytes, rejected as `BodyTooLarge` before any economic processing. C-39 tests show a fully valid body of exactly 1,000,000 bytes accepted and one output over (1,000,041 bytes) rejected as `BodyTooLarge`. `MAX_RECORD_BYTES` (32 MiB) exceeds the limit, satisfying the storage-compatibility clause. (Historically untouched by Phases 82–84B; Phase 82 delivered an *operational* bound only.) |
| **G-03** | Timestamp policy | **DONE** | Package C (decided 84A), implemented: frozen economic block validation directly enforces median time past over the last 11 ancestors, a timestamp strictly greater than MTP, and a +1800-second future-drift limit whose failures are deferred, not invalid. Boundary tests cover equal-to-MTP, exactly at the drift limit, and one second past it. |
| **G-07** | Difficulty representation + retarget | **DONE** | Compact target + ASERT (decided 84B), implemented in the frozen economic path: canonical compact targets, ASERT on every block from height 1 with the genesis anchor, `TARGET_SPACING = 150` s, `HALF_LIFE = 3600` s, `POW_LIMIT = 2^243`, exact expected `nBits`, and U256 chain work. This does not cover any separate operational mainnet soak. Its shock response was validated through the production `asert_next_target` on 2026-10-02 (Mainnet-Criteria M-07). |
| **G-12** | Storage v2 as default + soak | **DONE** | Storage v2 is the default, the >=100k-block v1-to-v2 migration/rollback certification passed, and the required 72-hour certification soak passed in Round 2 after 72.05 h. G-12 / M-18 are complete. |
| **G-14** | Hard-fork activation mechanism | **DONE** | Phase 81 framework implemented; inert, activates nothing. |
| **G-16** | Protocol version negotiation | **IMPLEMENTED — validation pending** | D-16 Option B in the legacy P2P handshake: protocol v2 advertises a supported range (currently `2..=2`); peers connect only when ranges overlap and use the highest common version. v2 is the one synchronized cutover. Covered by code tests. **Not yet shown operationally:** no rolling upgrade across different protocol versions has been demonstrated on testnet (M-05). |
| **G-17** | Chain upgrade policy | **OPEN** | Not addressed in any phase to date. |

## Newly required by the 84A/84B recommendations

These do not exist in the G-register and are created by the recommended design.
**They are not optional if the design is adopted.**

| ID | Decision | Status | Notes |
|---|---|---|---|
| N-1 | Fixed-point `2^x` approximation for ASERT | **DONE** | The exact `poly` constants are frozen in `src/asert.rs` and vector-tested against the spec's §5 vectors, the exact-halving vectors and the published factor table, cross-checked by an independent reference (`tests/asert_reference.rs`). Still the highest-risk code in the package: a one-ulp disagreement is a chain split. |
| N-2 | Compact-target canonicality rule | **DONE** | `2^16 ≤ m < 2^24`, no sign bit (decided 84B); implemented in `src/compact_target.rs` and enforced at validation. |
| N-3 | Mining-template protocol version | **OPEN** | `target_prefix` becomes meaningless. Breaking change for external miners and pools; needs a version bump. |
| N-4 | `total_work` saturating addition | **DONE** | Frozen chain work (`src/chain_work.rs`) accumulates with saturating U256 addition. Originally Phase 84 finding G-07d: a plain `sum()`, safe only via `MAX_DIFFICULTY = 12`. |
| N-5 | ASERT anchor choice | **DONE** | Genesis (decided 84B); the frozen economic path derives the ASERT anchor from the genesis header. Carries a permanent-debt caveat, bounded by bootstrap error. |
| N-6 | Devnet / beta reset | **OPEN** | The retarget change invalidates existing devnet and beta chain data. They must be **reset, not migrated**. |
| N-7 | Timestamp rejection classification | **DONE** | Finding TS-1, resolved with G-03: timestamp handling distinguishes Valid, TooOld and TooFarInFuture, and a too-far-future block is deferred rather than permanently invalid. |

## Non-blocking items

| ID | Decision | Status | Notes |
|---|---|---|---|
| G-04 | Signature domain separation | **DONE** | Transaction authorization binds `chain_id` into the signature hash (`src/authorization.rs`); a signature replayed onto another network is rejected, and tests cover it. This is the shipped economic stack; the project owner approved it as satisfying Mainnet-Criteria M-06 on 2026-10-02. The legacy prototype's `Tx::signable_bytes` still binds no network identifier. |
| G-05 | Orphan handling | **OPEN** | Interacts with G-03: deferred blocks need a bounded holding buffer. |
| G-06 | Reorg policy / finality | **OPEN** | D-06 recommends no limit for testnet; mainnet undecided. |
| G-08 | Replay / startup cost | **OPEN** | Operational. |
| G-09 | Localhost RPC policy | **DONE (shipped stack)** | The shipped `veltris-node` serves no network wallet-spending RPC: its HTTP surface is read-only, and spending goes through a local request queue (`veltris-node send`) whose boundary is OS filesystem access control. The project owner recorded this as satisfying Mainnet-Criteria M-14 on 2026-10-02. **The legacy prototype is unchanged:** its RPC and explorer `POST /wallet/send` remain unauthenticated on `127.0.0.1`. (This row previously read "OPEN — documented; policy not fixed".) |
| G-10 | Faucet CAPTCHA | **OPEN** | N/A for mainnet. |
| G-11 | Connection rate limiting | **DONE** | Implemented (inbound caps, per-IP limits). |
| G-13 | Resource caps | **PARTIAL** | Operational caps aligned in Phase 82. The consensus block-body cap, tracked by G-02, is now DONE at 1,000,000 bytes. Remains PARTIAL while non-G-02 resource-cap work is outstanding. |
| G-15 | Soft-fork policy | **OPEN** | |
| TS-3 | Transaction timestamp policy | **OPEN** | Low severity. **Legacy prototype only:** the legacy `Tx` carries a timestamp inside `signable_bytes`. Economic transactions have no timestamp field (their `locktime` is a block height), so this item does not touch the shipped stack or M-06. (Clarified 2026-10-02; this row previously said only that it entangles with G-04.) |
| TS-4 | Non-panicking clock read | **OPEN** | Trivial, non-consensus. |

## Genesis constants

Every one of these is a one-way decision, unchangeable after genesis.

| Constant | Status | Value |
|---|---|---|
| Genesis timestamp (mainnet) | **OPEN** | Must be chosen at launch |
| Genesis target | **DONE** | `nBits = 0x1F080000` (target 2²⁴³) for VeltrisHash, decided in Phase 86A; see [G-01-PoW-Decision.md](G-01-PoW-Decision.md) |
| Genesis difficulty encoding | **DONE** | Compact target, canonical form |
| Target block interval `T` | **DONE** | 150 s (decided 84B) — Phase 84's proposal to re-derive is withdrawn |
| Half-life `λ` | **DONE** | 24 blocks (3,600 s) (decided 84B) |
| Chain id / network magic | **DONE** | Distinct per network |
| Initial block reward | **DONE** | 100 VLTR |
| Halving interval | **DONE** | 210,000 blocks |
| Supply cap | **DONE** | 40,000,000 VLTR; the subsidy ends after height 940,000, so emission equals the cap exactly (changed from 42,000,000 by the later 40M exact-emission consensus change) |
| Coinbase / premine | **DONE** | No premine; genesis carries no transactions |

## Critical path

```
G-01 (PoW)  ──────────────►  genesis target
                                   │
G-03 (timestamps) ──► G-07 (difficulty) ──► genesis constants ──► MAINNET
                                   │
N-1 (2^x vectors) ─────────────────┘
```

**G-01 was the binding constraint; it was decided in Phase 86A: mainnet PoW is
VeltrisHash, genesis target `0x1F080000` (2²⁴³).** G-01, G-03 and G-07 are now
implemented in the frozen economic consensus path: VeltrisHash from genesis, the
MTP and future-drift timestamp rules, and canonical compact targets with ASERT on
every block. That does not make mainnet launch-ready — the mainnet genesis
timestamp is still open, and the blockers and operational validation listed
below remain.

## Honest summary

| Category | Count |
|---|---|
| Mainnet blockers **DONE** | 5 of 8 (G-01, G-02, G-03, G-07, G-14) |
| Mainnet blockers **DECIDED but unimplemented** | 0 of 8 |
| Mainnet blockers **implemented, operational validation pending** | 1 of 8 (G-16) |
| Mainnet blockers still **OPEN** | 1 of 8 (G-17) |
| New requirements created by this design | 7 (N-1…N-7) |

**Mainnet is not launch-ready.** When this checklist was written, Phases 84, 84A
and 84B had produced recommendations for two of the eight blockers and written no
consensus code, and the design work itself created seven new requirements. Since
then, G-01, G-02, G-03 and G-07 have been implemented in the frozen economic
consensus path, and five of the seven new requirements (N-1, N-2, N-4, N-5, N-7)
are done. What remains: one blocker is still open (G-17); G-16 still needs
its testnet rolling-upgrade demonstration; M-03 still needs a live multi-node
testnet running the exact mainnet PoW configuration for ≥ 30 consecutive days;
N-3 and N-6 are open; and the mainnet genesis timestamp has not been chosen.
