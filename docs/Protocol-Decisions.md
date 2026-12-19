# Protocol Decision Matrix

Option analysis for each unresolved decision in
[Protocol-Governance.md](Protocol-Governance.md). Recommendations here are
**engineering advice, not adopted decisions** — adoption happens through
[GOVERNANCE.md](../GOVERNANCE.md).

**Confidence** reflects how strongly the evidence supports the recommendation:
High = backed by measurement/tests in this repo; Medium = sound reasoning,
limited local evidence; Low = needs modelling or external input.

---

## D-01 — Mainnet proof-of-work algorithm (G-01)

| | Option A — Mainnet uses VeltrisHash | Option B — Mainnet stays SHA-256 | Option C — Launch SHA-256, fork to VeltrisHash later |
|---|---|---|---|
| **Pros** | Delivers the project's stated ASIC-resistance goal; already implemented, tuned, CUDA-verified bit-exact, and exercised on devnet + beta | Simplest; maximum verifier compatibility; no new code path on mainnet | Fastest launch |
| **Cons** | Testnet would differ from mainnet unless also switched | **Abandons the core design goal**; a young SHA-256 chain is trivially dominated by rented/ASIC hashpower | **Worst of both** — a guaranteed future flag-day fork that invalidates all mining setups |
| **Complexity** | Low (flip the network profile before genesis) | None | High |
| **Security impact** | **Strongly positive** — raises the cost of a hashpower attack on a young chain | **Negative** | Negative during the transition |
| **Performance impact** | Slower verification (memory-hard); measured and acceptable | Fastest | Mixed |
| **Consensus impact** | Pre-genesis: **none**. Post-genesis: maximal | None | Maximal at fork time |
| **Backward compatibility** | N/A pre-genesis | N/A | Breaks all miners |
| **Recommendation** | **Option A**, decided **before mainnet genesis** | | |
| **Confidence** | **High** — the implementation exists, is frozen by vectors, and is proven on two live networks | | |

## D-02 — Block-size / transaction-count limit (G-02)

> **Current resolution (frozen economic consensus).** The frozen economic
> consensus ultimately selected **Option A**: a block's canonical serialized
> `BlockBody` must be ≤ `MAX_BLOCK_BODY_BYTES` = 1,000,000 bytes. It is enforced
> by `validate_economic_block` before any economic processing and locked by the
> C-39 boundary tests. Option A's main con — a fragile, JSON-based size — does
> not arise, because the frozen body is a binary encoding with a single canonical
> form. The Option B (tx-count-first) recommendation below predates that body
> format and is superseded for G-02 / M-01: no separate consensus
> transaction-count cap is currently required, and template and mempool
> transaction-count caps remain non-consensus. `MAX_RECORD_BYTES` (32 MiB) exceeds
> the 1,000,000-byte limit, so the valid-block storage mismatch described below
> does not apply to frozen economic blocks. The analysis below is the historical
> record.

| | Option A — Byte-size limit | Option B — Transaction-count limit | Option C — Keep unbounded |
|---|---|---|---|
| **Pros** | Directly bounds bandwidth, storage and validation cost; aligns naturally with the existing 32 MiB storage cap | Trivial to implement and reason about; caps signature-verification cost directly | No fork |
| **Cons** | Serialized size must be computed identically on every node (JSON size is a fragile thing to make consensus-critical) | Doesn't bound *bytes* — a few huge transactions still bloat a block | Leaves DoS amplification **and** the v1/v2 partition risk open |
| **Complexity** | Medium (needs a canonical size definition) | **Low** | None |
| **Security impact** | High positive | Medium-high positive | Negative |
| **Performance impact** | Bounds worst case | Bounds verification count | Unbounded worst case |
| **Consensus impact** | Hard fork (soft-fork-shaped: restricting) | Same | None |
| **Backward compatibility** | Old nodes accept blocks new nodes reject → miner-majority adoption suffices | Same | — |
| **Recommendation** | **Option B first** (tx-count limit — low complexity, directly caps the verification amplifier), **plus** the non-consensus cap alignment. Consider A later if byte-size proves to be the binding constraint. | | |
| **Confidence** | **Medium** — the risk is well evidenced (Phase 77 F-1, Phase 78 R-1/R-4); the *choice of value* needs modelling and is explicitly not made here |

> **Non-consensus companion (do regardless):** align `MAX_RECORD_BYTES` with
> `MAX_MESSAGE_BYTES` so a v1 node and a v2 node cannot disagree about whether a
> valid block is storable. This removes the partition risk without a fork.

## D-03 — Timestamp policy (G-03)

| | Option A — Median-time-past monotonicity (past-only) | Option B — MTP + future-drift limit | Option C — Keep unvalidated |
|---|---|---|---|
| **Pros** | **Preserves the current property that validation never reads the clock**; blocks a monotonic time-warp | Also bounds far-future timestamps | No fork |
| **Cons** | Doesn't stop a miner stamping far-future times | **Reintroduces wall-clock dependence into validation** — acceptance becomes observer-dependent near the boundary | Retarget stays miner-influenceable |
| **Complexity** | Low | Medium | None |
| **Security impact** | Medium positive | Higher positive | Neutral-negative |
| **Performance impact** | Negligible | Negligible | None |
| **Consensus impact** | Hard fork | Hard fork | None |
| **Backward compatibility** | Restricting → soft-fork-shaped | Same | — |
| **Recommendation** | **Option A** as the default; adopt B only if far-future stamping is judged a real threat, accepting the clock-dependence tradeoff **explicitly** | | |
| **Confidence** | **Medium-High** — the tradeoff is well understood; the risk today is bounded (±1 difficulty per window, clamped) |

## D-06 — Reorg depth / finality (G-06)

| | Option A — No limit (current) | Option B — Max reorg depth | Option C — Periodic checkpoints |
|---|---|---|---|
| **Pros** | Pure Nakamoto; no trusted input; no fork | Bounds deep-reorg damage on a low-hashpower chain | Strong protection for a young chain |
| **Cons** | A well-resourced attacker can rewrite deep history early on | Can **permanently partition** honest nodes that legitimately saw a deep reorg | Introduces a **trusted party** — conflicts with the project's fair-launch/decentralization stance |
| **Complexity** | None | Medium | Medium |
| **Security impact** | Weakest early | Stronger, with a partition failure mode | Strongest early, weakest philosophically |
| **Performance impact** | None | None | None |
| **Consensus impact** | None | Hard fork | Hard fork |
| **Backward compatibility** | — | Breaking | Breaking |
| **Recommendation** | **Option A for testnet.** For mainnet, evaluate B honestly against expected early hashpower — but prefer A unless the launch hashpower is demonstrably tiny. **Avoid C**: checkpoints contradict the fair-launch ethos. | | |
| **Confidence** | **Low-Medium** — depends on launch hashpower, which is not yet known |

## D-07 — Difficulty response curve (G-07)

| | Option A — Keep ±1 per window, clamp [1,12] | Option B — Proportional retarget | Option C — Keep the algorithm, raise `MAX_DIFFICULTY` |
|---|---|---|---|
| **Pros** | Extremely predictable; hard to game; fully tested | Responds properly to hashpower shocks | Minimal change; removes only the ceiling risk |
| **Cons** | **Very slow** (×16 per step, one step per window); the difficulty-12 ceiling may be reachable by a real network | More gameable via timestamps unless paired with D-03; more complex | Leaves the slow response unchanged |
| **Complexity** | None | Medium-High | **Very low** |
| **Security impact** | Slow recovery from a hashpower exodus (chain can stall) | Better liveness | Removes a hard ceiling |
| **Performance impact** | None | None | None |
| **Consensus impact** | None | Hard fork | Hard fork |
| **Backward compatibility** | — | Breaking | Breaking |
| **Recommendation** | **Model first, then decide.** Simulate a 10×/100× hashpower influx and a 90% exodus against the current rule before choosing. At minimum adopt **Option C** if modelling shows the ceiling is reachable. | | |
| **Confidence** | **Low — modelling has not been done.** This is a genuine gap, not a preference. |

## D-09 — RPC authentication (G-09)

| | Option A — Keep localhost-only, no auth | Option B — Optional token auth on spending endpoints | Option C — Split read-only and spending servers |
|---|---|---|---|
| **Pros** | Simplest; safe by default; no credential handling | Defense in depth against misconfiguration; opt-in = backward compatible | Cleanest separation; a public explorer can never reach spending |
| **Cons** | One bad bind/proxy exposes spending | Credential management; a token in a config file is itself a secret | Most work; two listeners to operate |
| **Complexity** | None | Low-Medium | Medium |
| **Security impact** | Adequate if operated correctly | Positive | Most positive |
| **Performance impact** | None | Negligible | Negligible |
| **Consensus impact** | **None** for all options | | |
| **Backward compatibility** | — | Full (opt-in) | Full (opt-in) |
| **Recommendation** | **Option B before mainnet**; keep A as the default. C is a good longer-term shape given the public-explorer plans. | | |
| **Confidence** | **High** — purely local, no consensus interaction |

## D-14 — Hard-fork activation mechanism (G-14)

| | Option A — Height-activated rules | Option B — Miner signalling (BIP9-style) | Option C — Flag-day (manual, current de facto) |
|---|---|---|---|
| **Pros** | Simple, deterministic, easy to test and reason about; every node agrees on the activation point | Measures actual adoption before activating; safer for contentious changes | No mechanism to build |
| **Cons** | Requires choosing a height with enough lead time; no abort if adoption lags | Considerably more complex; needs a signalling field and threshold rules | **Every upgrade needs synchronized manual action; no abort path; error-prone** |
| **Complexity** | **Low** | High | None (but high operational cost forever) |
| **Security impact** | Positive — makes future fixes deliverable | Positive | Negative over time |
| **Performance impact** | None | None | None |
| **Consensus impact** | The mechanism is itself a consensus feature | Same | — |
| **Backward compatibility** | Old nodes fork off at the activation height (expected) | Old nodes fork off after activation | — |
| **Recommendation** | **Option A**, defined before mainnet and **rehearsed once on testnet**. Height activation is the right complexity level for this project's size. | | |
| **Confidence** | **High** — this is a well-trodden design space and the simplest option is clearly sufficient here |

## D-16 — Protocol version negotiation (G-16)

| | Option A — Keep strict equality | Option B — Min/max supported range | Option C — Feature bits |
|---|---|---|---|
| **Pros** | Unambiguous; no partial-compatibility bugs | Enables **rolling upgrades**; small change | Most flexible; per-feature capability |
| **Cons** | **Any protocol change partitions the network**; forces simultaneous restarts | Must define behavior for the overlap range | Most complex; capability-matrix testing burden |
| **Complexity** | None | **Low** | Medium-High |
| **Security impact** | Neutral | Neutral | Neutral |
| **Performance impact** | None | None | None |
| **Consensus impact** | None (transport only) | None | None |
| **Backward compatibility** | — | Introducing it needs one flag-day, then never again | Same |
| **Recommendation** | **Option B before public testnet** — pay the one-time cost now, while the network is small and every operator is reachable. | | |
| **Confidence** | **High** — low-risk, clearly beneficial, and cheapest while the operator set is tiny |

> **Implementation status:** Option B is implemented in the legacy P2P
> handshake. Protocol v2 advertises `MIN_SUPPORTED_PROTOCOL..=MAX_SUPPORTED_PROTOCOL`
> (currently `2..=2`); peers connect only when ranges overlap and use the highest
> common version. v2 is the one synchronized upgrade this option requires — v1
> identities are refused. A rolling upgrade has **not** yet been demonstrated on
> testnet (M-05).

## D-12 — Storage v2 as default (G-12)

| | Option A — Complete the soak, make v2 default | Option B — Ship public testnet on v1 | Option C — Make v2 default without completing the soak |
|---|---|---|---|
| **Pros** | Removes the O(n)-per-block write amplification; v2 is already implemented, hardened, fault-injection tested and reversible | No new work | Immediate scaling benefit |
| **Cons** | Requires finishing the 24h/72h soak | **v1 does not scale** — hundreds of MB rewritten per block at 100k height | Ships an uncertified storage engine as the default — contradicts the project's own gate |
| **Complexity** | Low (run the soak) | None | None |
| **Security impact** | Positive (crash-safety) | Neutral | Unknown until certified |
| **Performance impact** | **Large positive at scale** | Degrades over time | Large positive, unverified |
| **Consensus impact** | **None** — storage is node-local | None | None |
| **Backward compatibility** | Full — format gate + `migrate-storage` with rollback | — | Full |
| **Recommendation** | **Option A.** This is the highest-value **non-consensus** item outstanding, and the work remaining is *running a test*, not writing code. | | |
| **Confidence** | **High** — v2 is implemented and tested; only the certification run is missing |

---

## Priority ordering

Ordered by (value × urgency) ÷ cost:

| Rank | Decision | Why now |
|---|---|---|
| 1 | **D-12** — finish the v2 soak, make it default | No fork, code already written, unblocks scaling |
| 2 | **D-01** — mainnet PoW = VeltrisHash | **Free before genesis, catastrophic after** |
| 3 | **D-14** — height-activated fork mechanism | Every other consensus item depends on being able to ship a fork |
| 4 | **D-02** — block-size / tx-count limit | Closes the last unbounded resource path |
| 5 | **D-16** — protocol version negotiation | One-time cost now, permanent benefit |
| 6 | **G-04** — signature domain separation | Free before genesis, invalidates all signatures after |
| 7 | **D-03** — timestamp policy | Bounded risk today; needed before mainnet |
| 8 | **D-07** — difficulty modelling | Needs simulation work before a decision is possible |
| 9 | **D-09** — optional RPC auth | Local, additive |
| 10 | **D-06** — reorg/finality | Depends on unknown launch hashpower |

Items 2 and 6 share a property worth stating plainly: **they cost nothing today
and cannot be undone cheaply once mainnet genesis exists.**
