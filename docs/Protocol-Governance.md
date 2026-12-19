# Protocol Governance Register

Every protocol, consensus, networking, and operational decision that has been
**intentionally deferred**. This is the governance record that should exist before
any public testnet.

**Nothing here is a proposal being adopted.** Each entry states what the code does
today, why, and what it would cost to change now versus later. Decisions are made
through [GOVERNANCE.md](../GOVERNANCE.md), not by this document.

Companions: [Protocol-Decisions.md](Protocol-Decisions.md) (option analysis) ·
[Architecture-Decisions.md](Architecture-Decisions.md) (why the current design) ·
[Technical-Debt.md](Technical-Debt.md) · [Mainnet-Criteria.md](Mainnet-Criteria.md)

Evidence base: Phase 76 [Core-Code-Audit](Core-Code-Audit.md), Phase 77
[Consensus-Lockdown-Report](Consensus-Lockdown-Report.md), Phase 78
[Adversarial-Robustness-Report](Adversarial-Robustness-Report.md).

---

## G-01 — Proof-of-work algorithm for testnet and mainnet

> **DECIDED (Phase 86A): mainnet proof-of-work is VeltrisHash.** SHA-256 is not
> valid for mainnet consensus. Binding record: [G-01-PoW-Decision.md](G-01-PoW-Decision.md).
> The legacy SHA-256 mainnet *code configuration* has since been retired rather
> than flipped: legacy `Network::Mainnet` PoW now fails closed, and mainnet uses
> the frozen economic consensus path (`veltris-node`, network `veltris-mainnet`).

| | |
|---|---|
| **Current behavior** | **devnet and beta run VeltrisHash v1** (memory-hard). **testnet runs SHA-256.** Legacy `Network::Mainnet` has no PoW selection (it fails closed); mainnet PoW is VeltrisHash on the frozen economic consensus path. |
| **Reason it exists** | VeltrisHash was specified (P38), implemented (P39), tuned (P40–41) and switched on for **devnet only** (P42) to avoid changing an already-running testnet's consensus. The legacy `Network::Mainnet` configuration historically inherited the SHA-256 default; that configuration is now retired and fails closed. |
| **Advantages** | Testnet stayed stable; SHA-256 is trivially verifiable; the VeltrisHash switch has been rehearsed on devnet **and** beta, including CUDA parity. |
| **Disadvantages** | *Before the Phase 86A decision:* **the project's headline ASIC-resistance property was not active on the network that matters** — mainnet as then configured would have launched on SHA-256, which is exactly what VeltrisHash exists to avoid. |
| **Risk if unchanged** | **High.** Launching mainnet on SHA-256 forfeits the design goal and invites immediate ASIC/rented-hashpower dominance of a young chain. |
| **Risk if changed later** | Changing PoW on a live chain is the most disruptive hard fork possible — it invalidates all existing mining hardware/software and requires a flag-day. |
| **Hard fork required?** | **Yes** (for testnet; for mainnet it is free **only if decided before genesis**). |
| **Public-testnet blocker?** | Decide explicitly; not strictly blocking. |
| **Mainnet blocker?** | **YES — this is the single most important pre-genesis decision.** |
| **Recommendation** | **Decide before mainnet genesis and set mainnet to VeltrisHash.** Doing it before a chain exists costs nothing; doing it after costs a flag-day fork. Track testnet separately (a testnet PoW switch is a normal coordinated fork). |

## G-02 — Block-size and transaction-count limits

| | |
|---|---|
| **Status** | **DONE for the frozen economic (mainnet) consensus path.** |
| **Current behavior** | **Frozen economic (mainnet) consensus:** a block's canonical serialized body must be ≤ `MAX_BLOCK_BODY_BYTES` = 1,000,000 bytes; `validate_economic_block` rejects a larger body (`BodyTooLarge`) before any economic processing. There is no separate consensus transaction-count limit. **Legacy chain (the historical path):** no consensus block-size limit; `DEFAULT_MAX_BLOCK_TXS` (1,000) is a *miner template* limit only, and the effective ceilings were incidental: `MAX_MESSAGE_BYTES` 64 MiB (P2P) and `MAX_RECORD_BYTES` 32 MiB (storage v2). |
| **Reason it exists** | On the legacy chain a limit was repeatedly deferred because it would invalidate otherwise-valid blocks (flagged as far back as P52 and re-raised as Phase 77 F-1 / Phase 78 AR-2). The frozen economic consensus fixes the limit from genesis, so no historical block can violate it. |
| **Advantages** | Bounds bandwidth, storage and validation cost per block, including signature verifications (every input carries one signature and costs at least 136 bytes). |
| **Disadvantages** | A fixed 1,000,000-byte body caps per-block throughput, and raising it later is a hard fork. The legacy chain's historical risks — DoS amplification, and a block in the ~32–64 MiB window being storable by a v1 node but not a v2 node — do not apply to frozen economic blocks, because the 1,000,000-byte limit is far below `MAX_RECORD_BYTES` (32 MiB). |
| **Risk if unchanged** | **Low** for the frozen economic path; the boundary is test-locked (C-39). |
| **Risk if changed later** | Raising the limit is a hard fork; lowering it is soft-fork-shaped (restricting). |
| **Hard fork required?** | No longer — the limit is part of frozen economic consensus from genesis. |
| **Public-testnet blocker?** | No — resolved. |
| **Mainnet blocker?** | **Resolved (DONE)** — M-01 is met. |
| **Recommendation** | No consensus action outstanding. C-39 tests lock the boundary: a fully valid body of exactly 1,000,000 bytes is accepted by the full economic validator, and 1,000,041 bytes (one 41-byte output over) is rejected as `BodyTooLarge`. Template and mempool transaction-count caps remain policy. See [Protocol-Decisions.md](Protocol-Decisions.md) D-02. |

## G-03 — Block timestamp policy

| | |
|---|---|
| **Current behavior** | **No validation of `Block::timestamp` at all.** Timestamps feed the difficulty retarget via `tip.timestamp.saturating_sub(window_start.timestamp)`. |
| **Reason it exists** | Identified at P51 (P51-02, LOW) and deferred to avoid a pre-launch consensus change; re-confirmed as M-2 and Phase 77 F-2. |
| **Advantages** | No clock-dependence in validation, so validation is a pure function of (state, block) — a genuinely valuable determinism property. |
| **Disadvantages** | A miner can set arbitrary timestamps and steer the retarget. |
| **Risk if unchanged** | **Medium.** Bounded: retarget moves ±1 per window, clamped `[1,12]`; coins, PoW and signatures cannot be forged. |
| **Risk if changed later** | Hard fork. Also risks *reintroducing* clock-dependence into validation if specified carelessly (e.g. "not more than N seconds in the future" makes acceptance depend on the validator's clock). |
| **Hard fork required?** | **Yes.** |
| **Public-testnet blocker?** | Recommended. |
| **Mainnet blocker?** | **YES.** |
| **Recommendation** | Specify a **median-time-past monotonicity rule** (past-only, no wall-clock read) plus, if desired, a separate future-drift limit — accepting that the latter reintroduces clock dependence. See D-03. |

## G-04 — Signature domain separation

| | |
|---|---|
| **Current behavior** | `Tx::signable_bytes` = `from\|to\|amount\|fee\|nonce\|timestamp`. **No chain-id or network identifier.** |
| **Reason it exists** | Original design; identified as **L-2** in the security audit. |
| **Advantages** | Simple, stable, already frozen by tests. |
| **Disadvantages** | A signed transaction is theoretically replayable on another Veltris network where the same address holds funds. |
| **Risk if unchanged** | **Low in practice** — networks have distinct genesis and magic, and `tests/cross_network.rs` proves block/chain isolation. The residual case is a user reusing one key across networks. |
| **Risk if changed later** | **Invalidates every existing signature** — a maximally disruptive hard fork. |
| **Hard fork required?** | **Yes.** |
| **Public-testnet blocker?** | No. |
| **Mainnet blocker?** | **Recommended before mainnet genesis** (free before genesis, expensive after). |
| **Recommendation** | Add a chain-id to the signing preimage **before mainnet genesis**. Like G-01, this is free now and costly later. |

> **Later status (2026-10-02):** "Current behavior" above describes the legacy
> prototype's `Tx::signable_bytes` as it stood when this register was written,
> and it is still true of that stack. The shipped economic stack binds the
> network's `chain_id` into its consensus sighash (`src/authorization.rs`,
> Economic-Consensus-v1 §4.4), which the project owner has approved as satisfying
> [Mainnet-Criteria](Mainnet-Criteria.md) M-06.

## G-05 — Orphan handling

| | |
|---|---|
| **Current behavior** | Blocks with an unknown parent are held in an orphan pool capped at `ORPHAN_POOL_LIMIT` = 256 and applied when the parent arrives. |
| **Reason it exists** | Tolerates out-of-order delivery without unbounded memory. |
| **Advantages** | Bounded; tested (`orphan_block_accepted_when_parent_arrives`). |
| **Disadvantages** | Eviction policy under pressure is not specified in detail; no orphan metric. |
| **Risk if unchanged** | **Low** — node-local behavior, not consensus. |
| **Risk if changed later** | Low — no fork needed. |
| **Hard fork required?** | **No.** |
| **Public-testnet blocker?** | No. |
| **Mainnet blocker?** | No. |
| **Recommendation** | Keep. Add an orphan/reorg **metric** (Phase 76 A-3) for observability. |

## G-06 — Reorganization policy

| | |
|---|---|
| **Current behavior** | Highest **cumulative work** wins; **strictly greater** work is required to reorg, so equal-work ties keep the incumbent tip (first-seen). Indexes rebuilt; dropped txs returned to the mempool. |
| **Reason it exists** | Standard Nakamoto fork choice; first-seen tie-breaking avoids gratuitous churn. |
| **Advantages** | Deterministic per node; self-resolving on the next block; well tested. |
| **Disadvantages** | Tie outcome is node-local (different nodes may have seen different blocks first) — normal for PoW but worth stating. **No maximum reorg depth** is enforced. |
| **Risk if unchanged** | **Low–Medium.** A very deep reorg is theoretically unbounded (no checkpoint/finality rule). |
| **Risk if changed later** | Adding a max-reorg-depth or checkpoint rule is a consensus change. |
| **Hard fork required?** | **No** for the current rule; **Yes** to add reorg-depth limits or checkpoints. |
| **Public-testnet blocker?** | No. |
| **Mainnet blocker?** | Consider — a young low-hashpower chain is reorg-vulnerable. |
| **Recommendation** | Keep fork choice as-is. **Decide separately whether mainnet needs checkpoints/finality** given low early hashpower. See D-06. |

## G-07 — Difficulty adjustment edge cases

| | |
|---|---|
| **Current behavior** | Retarget only when `tip.height >= window && tip.height % window == 0`; ±1 step vs target block time; clamped to `[MIN_DIFFICULTY=1, MAX_DIFFICULTY=12]`. Windows/targets are per-network. |
| **Reason it exists** | Deliberately simple and hard to game beyond ±1 per window. |
| **Advantages** | Extremely predictable; clamped; fully tested including boundaries. |
| **Disadvantages** | **Slow to respond** — a large hashpower influx or exodus takes many windows to correct (±1 per window ≈ ×16 per step). `MAX_DIFFICULTY=12` is a hard ceiling on total network difficulty. |
| **Risk if unchanged** | **Medium for mainnet.** A hashpower spike could stall block production for a long stretch; the `MAX_DIFFICULTY` ceiling could in principle be reached by a large network. |
| **Risk if changed later** | Hard fork. |
| **Hard fork required?** | **Yes.** |
| **Public-testnet blocker?** | Should be modelled before public testnet. |
| **Mainnet blocker?** | **YES — model the response curve before genesis.** |
| **Recommendation** | Simulate hashpower shocks against the ±1/window rule and the difficulty-12 ceiling. If the response is too slow or the ceiling too low for a real network, change it **before** mainnet genesis. See D-07. |

> **Later status (2026-10-02):** the analysis above describes the legacy ladder,
> which is still what the legacy prototype chain runs. The simulation it asked for
> (Phase 84, floating-point models) found the ladder unfit, and it was replaced
> before genesis by integer ASERT in the frozen economic path; there is no
> `MAX_DIFFICULTY` in current consensus. The required shocks were later run through
> the production `asert_next_target`, with its `MIN_TARGET` and `pow_limit` bounds
> analysed, and the project owner recorded [Mainnet-Criteria](Mainnet-Criteria.md)
> M-07 as met.

## G-08 — Replay and startup assumptions

| | |
|---|---|
| **Current behavior** | The full chain is **re-validated on every load**; indexes and metadata are rebuilt from the authoritative store. Phase 77 proves replay reproduces identical tip, work, supply, balances and nonces. |
| **Reason it exists** | Correctness over startup speed; the store is treated as semi-trusted. |
| **Advantages** | Corruption cannot silently enter state; replay equality is test-locked. |
| **Disadvantages** | **O(height) startup.** At large heights this becomes a real cost (already measured: ~6 µs/block). |
| **Risk if unchanged** | **Low now, Medium at scale** — startup time grows linearly forever. |
| **Risk if changed later** | Introducing trusted snapshots/checkpoints weakens the current guarantee; needs care. |
| **Hard fork required?** | **No** (a local optimization). |
| **Public-testnet blocker?** | No. |
| **Mainnet blocker?** | No, but plan it. |
| **Recommendation** | Keep full revalidation. Revisit only when startup time becomes operationally painful, and prefer a *verified* snapshot over a trusted one. |

## G-09 — Localhost RPC / explorer policy

| | |
|---|---|
| **Current behavior** | RPC and explorer bind `127.0.0.1` with **no authentication**. `POST /wallet/send` and the `/wallet` page can spend node funds. |
| **Reason it exists** | Local-operator tooling; authentication was deliberately not built (**L-1**). |
| **Advantages** | Simple; no credential management; safe by default. |
| **Disadvantages** | One misconfiguration (bind address, careless proxy) exposes a **spending endpoint**. |
| **Risk if unchanged** | **Low by default, High if exposed.** Entirely operator-dependent. |
| **Risk if changed later** | None to consensus; adding auth is backward-compatible if opt-in. |
| **Hard fork required?** | **No.** |
| **Public-testnet blocker?** | Not blocking, but the **documentation must be unambiguous**. |
| **Mainnet blocker?** | **Recommended** — add optional auth for the spending endpoints. |
| **Recommendation** | Keep the localhost default. Before mainnet, add **opt-in authentication** (token or unix-socket) for `POST /wallet/send`, and consider splitting read-only endpoints from spending ones. See D-09. |

> **Later status (2026-10-02):** the analysis above describes the legacy
> prototype, and it is still true of that stack: its RPC and explorer bind
> `127.0.0.1` with no authentication, and `POST /wallet/send` can spend the node's
> funds. No authentication was added there. The shipped economic stack took the
> split this entry recommended further: `veltris-node` serves no network
> wallet-spending interface at all — its HTTP surface is read-only and has no
> wallet — and spending goes through a local request queue in the data directory
> (`veltris-node send`), whose authorization boundary is OS filesystem access
> control. The project owner has recorded that architecture as satisfying
> [Mainnet-Criteria](Mainnet-Criteria.md) M-14.

## G-10 — Faucet abuse controls

| | |
|---|---|
| **Current behavior** | Per-address cooldown, per-IP cooldown, max payout, daily UTC budget, rejection counters. A `CaptchaProvider` trait exists but **`NoCaptcha` is the default — CAPTCHA is off** (**L-3**). |
| **Reason it exists** | Controls were built (P50); wiring a provider requires an external service decision. |
| **Advantages** | Layered, bounded spend; no third-party dependency by default. |
| **Disadvantages** | IP cooldowns alone are weak against many source IPs. |
| **Risk if unchanged** | **Medium** for a public faucet — drain and Sybil farming. |
| **Risk if changed later** | None — purely additive. |
| **Hard fork required?** | **No.** |
| **Public-testnet blocker?** | **Yes, if a public faucet is offered.** |
| **Mainnet blocker?** | N/A (no mainnet faucet). |
| **Recommendation** | Wire hCaptcha or Cloudflare Turnstile before any public faucet, and add an edge rate limit at the reverse proxy. |

## G-11 — Network rate limiting

| | |
|---|---|
| **Current behavior** | Inbound **concurrency** capped (128 total / 8 per IP, RAII-released — M-1 fixed). **No connection *rate* limit**; 5 s socket IO timeout. |
| **Reason it exists** | M-1 addressed unbounded concurrency; rate limiting was scoped out. |
| **Advantages** | Bounded memory/threads; per-IP fairness. |
| **Disadvantages** | Sustained connect/disconnect churn burns CPU and sockets without ever exceeding the cap (Phase 78 R-2). |
| **Risk if unchanged** | **Medium for public seeds**, Low for a private beta. |
| **Risk if changed later** | None to consensus. |
| **Hard fork required?** | **No.** |
| **Public-testnet blocker?** | **Recommended** — at minimum via firewall guidance. |
| **Mainnet blocker?** | Recommended. |
| **Recommendation** | Require front-of-node rate limiting for public seed operators; optionally add an in-process accept limiter later. |

## G-12 - Storage size and default-format assumptions

| | |
|---|---|
| **Current behavior** | **Storage v2 (`blocks.dat`) is the default** append-only, crash-safe store. Storage v1 (`chain.json`) remains explicitly selectable for legacy compatibility, migration, and rollback. The >=100k-block v1-to-v2 migration/rollback certification passed, and the required 72-hour certification soak passed in Round 2 after 72.05 h. |
| **Reason it exists** | v2 was built and hardened to replace v1's full-chain rewrite model. Migration, rollback, crash recovery, large-chain certification, and long-duration operational certification are complete. |
| **Advantages** | v2 provides O(1) append behavior, crash-safe recovery, and avoids v1's full `chain.json` rewrite on every accepted block. |
| **Disadvantages** | v2 remains a more complex storage implementation than legacy v1 and still requires normal operational monitoring, but the required certification gate has passed. |
| **Risk if unchanged** | Normal operational storage risk remains, but the specific G-12 / M-18 certification gate is complete. |
| **Risk if changed later** | Low - the format gate and `migrate-storage` with rollback remain available, and v1 can still be selected explicitly. |
| **Hard fork required?** | **No** - storage is node-local. |
| **Public-testnet blocker?** | **No** - the default-format and required certification-soak conditions are complete. |
| **Mainnet blocker?** | **No for G-12 / M-18** - the required storage certification evidence is complete and documented. |
| **Recommendation** | **Keep v2 as the default.** Retain v1 for explicit legacy compatibility, migration, and rollback, and preserve the certification evidence. |

## G-13 — Resource-exhaustion assumptions

| | |
|---|---|
| **Current behavior** | Capped: P2P message 64 MiB, HTTP body 16 MiB, wallet file 64 KiB, served batch 500, mempool 10k/100-per-address + min relay fee, orphans 256, log 10 MiB + 1 rotation, storage record 32 MiB, frozen economic block body 1,000,000 bytes (consensus, G-02). **Uncapped:** signature verifications per block (bounded only indirectly, by the body limit), connection rate (G-11), peer-list growth. |
| **Reason it exists** | Caps were added reactively as audits found gaps (P51, P52, M-1). |
| **Advantages** | Every *identified* unbounded path except the consensus-coupled ones is now capped. |
| **Disadvantages** | The remaining uncapped paths are the ones that need a consensus decision. |
| **Risk if unchanged** | **Low–Medium**; the consensus-coupled part (G-02) is resolved. |
| **Risk if changed later** | Non-consensus caps can be changed freely. |
| **Hard fork required?** | Only for block size / tx count. |
| **Public-testnet blocker?** | No — G-02 is resolved. |
| **Mainnet blocker?** | No — G-02 is resolved. |
| **Recommendation** | G-02 is resolved (1,000,000-byte body limit); add a peer-book cap as routine hardening. |

## G-14 — Hard-fork policy

| | |
|---|---|
| **Current behavior** | **None defined.** `GOVERNANCE.md` describes a change process (spec → review → testnet validation → coordinated release) but there is **no defined activation mechanism** — no height-based activation, no signalling, no versioned rule set. |
| **Reason it exists** | No fork has been needed yet; every change so far predates a persistent public chain. |
| **Advantages** | Nothing premature was built. |
| **Disadvantages** | **Every consensus item in this register (G-01…G-04, G-06, G-07) will need a fork mechanism, and none exists.** Coordinating a fork without one means a flag-day and manual operator action. |
| **Risk if unchanged** | **High.** Without an activation mechanism, any future consensus fix is far more disruptive than it needs to be. |
| **Risk if changed later** | Defining it *after* a chain exists means the first fork must itself be a flag-day. |
| **Hard fork required?** | The mechanism itself is a consensus feature. |
| **Public-testnet blocker?** | **Recommended** — the testnet is the natural place to rehearse a fork. |
| **Mainnet blocker?** | **YES.** |
| **Recommendation** | **Define height-activated consensus rules before mainnet**, and rehearse one real fork on testnet. This is the highest-leverage governance gap in this register. See D-14. |

## G-15 — Soft-fork policy

| | |
|---|---|
| **Current behavior** | **None defined.** No mechanism for tightening rules in a backward-compatible way. |
| **Reason it exists** | Follows from G-14. |
| **Advantages** | — |
| **Disadvantages** | Every rule tightening (e.g. a block-size limit) is currently a hard fork by default, even where a soft fork would do. |
| **Risk if unchanged** | Medium — forces maximal disruption for minimal changes. |
| **Risk if changed later** | Same as G-14. |
| **Hard fork required?** | To introduce the mechanism, yes. |
| **Public-testnet blocker?** | No. |
| **Mainnet blocker?** | Recommended. |
| **Recommendation** | Decide alongside G-14. Note that in Veltris a *restricting* change (like a block-size cap) is soft-fork-shaped: old nodes accept blocks new nodes reject, so miner-majority adoption suffices. |

## G-16 — Protocol versioning

| | |
|---|---|
| **Status** | **Implemented in code (D-16 Option B); operational validation outstanding.** No rolling upgrade has yet been demonstrated on testnet. |
| **Current behavior** | `PROTOCOL_VERSION = 2`. The handshake identity advertises `min_supported_protocol` and `max_supported_protocol` (`MIN_SUPPORTED_PROTOCOL..=MAX_SUPPORTED_PROTOCOL`, currently `2..=2`). Chain id, network magic and genesis hash must match exactly; each range must have min ≤ max; peers connect only if their ranges overlap, and use the **highest common version**. No feature bits. |
| **Reason it exists** | Negotiation is introduced once, while the operator set is small, so later protocol changes need no synchronized restart. |
| **Advantages** | A future release can widen its supported range and upgrade alongside older nodes. Cross-network and genesis isolation are unchanged. |
| **Disadvantages** | Introducing it was itself the one flag-day: v2 nodes refuse v1 (pre-negotiation) identities. With the range at `2..=2` there is no version overlap to exercise yet. |
| **Risk if unchanged** | **Low** at the code level; the rolling-upgrade path is unproven until rehearsed. |
| **Risk if changed later** | Widening the range is an ordinary release. Narrowing it (dropping old versions) partitions the nodes left behind. |
| **Hard fork required?** | Protocol-level only for the v1→v2 cutover (network split, not chain split). None to widen the range. |
| **Public-testnet blocker?** | No — implemented. |
| **Mainnet blocker?** | **YES**, until the M-05 rolling-upgrade demonstration is complete. |
| **Recommendation** | Demonstrate on testnet two nodes with different protocol versions inside the supported range peering, and a rolling upgrade without a synchronized restart (M-05). See D-16. |

## G-17 — Chain upgrade policy

| | |
|---|---|
| **Current behavior** | Documented **operational** upgrade procedure (verify checksums, back up, stop, replace, restart) with rollback guidance. **No on-chain upgrade or activation policy.** Storage-format changes are gated and reversible via `migrate-storage`. |
| **Reason it exists** | Operational needs were real; consensus activation needs were not yet. |
| **Advantages** | The operational path is solid and rehearsed (beta RC1→RC2→RC3). |
| **Disadvantages** | Combines with G-14/G-16: there is no way to schedule or signal a consensus upgrade. |
| **Risk if unchanged** | **High for mainnet.** |
| **Risk if changed later** | Increases with chain age. |
| **Hard fork required?** | For on-chain activation, yes. |
| **Public-testnet blocker?** | Recommended. |
| **Mainnet blocker?** | **YES.** |
| **Recommendation** | Define, before mainnet: who can propose a consensus change, what evidence is required, how activation is signalled and at what height, and what the abort path is. Rehearse it once on testnet. |

---

## Register summary

| ID | Decision | Hard fork? | Public testnet | Mainnet |
|---|---|---|---|---|
| **G-01** | **PoW for testnet/mainnet (SHA-256 vs VeltrisHash)** | Yes (free pre-genesis) | Decide | **DECIDED — VeltrisHash ([record](G-01-PoW-Decision.md))** |
| **G-02** | **Block-size / tx-count limit** | Yes | Done | **DONE** — 1,000,000-byte block-body limit (frozen economic path) |
| G-03 | Timestamp policy | Yes | Recommended | **BLOCKER** |
| G-04 | Signature domain separation | Yes (free pre-genesis) | No | Recommended |
| G-05 | Orphan handling | No | No | No |
| G-06 | Reorg policy / finality | No (Yes for checkpoints) | No | Consider |
| G-07 | Difficulty response curve + ceiling | Yes | Model first | **BLOCKER** |
| G-08 | Replay / startup cost | No | No | Plan |
| G-09 | Localhost RPC policy | No | Document clearly | Recommended |
| G-10 | Faucet CAPTCHA | No | **Blocker if faucet offered** | N/A |
| G-11 | Connection rate limiting | No | Recommended | Recommended |
| **G-12** | **Storage v2 as default + soak** | No | **Complete** | **Complete** |
| G-13 | Resource caps | Via G-02 (resolved) | No | No |
| **G-14** | **Hard-fork activation mechanism** | Yes | Recommended | **BLOCKER** |
| G-15 | Soft-fork policy | Yes | No | Recommended |
| **G-16** | **Protocol version negotiation** | Protocol | Implemented | **BLOCKER** — implemented; rolling-upgrade validation pending (M-05) |
| G-17 | Chain upgrade policy | Yes | Recommended | **BLOCKER** |

**Seven mainnet blockers: G-01, G-02, G-03, G-07, G-12, G-14, G-16, G-17.**
*(Historical list. G-02 has since been resolved: the frozen economic path
enforces a 1,000,000-byte block-body limit. G-12 has also since been resolved:
Storage v2 is default and the required 72-hour certification soak passed.)*

The two cheapest-now/expensive-later items are **G-01 (mainnet PoW)** and **G-04
(signature domain separation)** — both are free before mainnet genesis and
maximally disruptive afterwards.


