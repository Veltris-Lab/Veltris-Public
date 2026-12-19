# Pre-Genesis Decision Report (Phase 80)

The consensus decisions that are cheap before genesis and expensive or impossible
afterwards — analyzed, with recommendations, and **nothing implemented**.

This report separates four things that are easy to blur, and labels them
throughout:

- **VERIFIED FACT** — confirmed by reading code or executing tests during this review
- **ENGINEERING RECOMMENDATION** — my technical judgement, with confidence stated
- **GOVERNANCE CHOICE** — not mine to make; requires the maintainer's decision
- **UNRESOLVED** — evidence is missing; do not decide on this yet

---

## Executive summary

Veltris is in a narrow, closing window. Several consensus decisions currently cost
a constant change and a test update; after mainnet genesis the same decisions cost
a flag-day hard fork — and the mechanism to deliver one **does not exist**.

Three findings dominate:

1. **[VERIFIED FACT, at the time of this report] Mainnet was configured for
   SHA-256** (`network.rs:233` then), not the memory-hard VeltrisHash the project
   built. This matched Phase 79's documentation — no discrepancy — but it meant
   the project's central design goal was not active on the network that will
   matter. *(Since resolved: G-01 made mainnet PoW VeltrisHash, and the legacy
   SHA-256 mainnet configuration now fails closed.)* A side effect: the shipped
   `gpu-miner` is **VeltrisHash-only**, so **SHA-256 mainnet could not be GPU-mined
   with the bundled miner**.
2. **[VERIFIED FACT] Signatures bind no network identifier.** `signable_bytes` is
   `from|to|amount|fee|nonce|timestamp`. A validly signed transaction is
   cryptographically valid on every Veltris network, and addresses are
   network-independent. **This is not currently a loss-of-funds path** (no network
   carries value; mainnet cannot launch), but it becomes one the moment mainnet
   exists and a user reuses a beta wallet.
3. **[VERIFIED FACT] There is no fork-activation mechanism.** This is why the
   block-size (open since P52), timestamp (P51) and mainnet-PoW (P42) questions
   have stayed open: with no way to *ship* a consensus change, deferral was always
   the cheapest option.

**No stop condition was triggered.** No CPU/GPU disagreement was observed, no
miner/validator mismatch exists, and code matches documentation. Two verification
items are **unresolved rather than cleared** — CUDA parity and non-x86-64
determinism could not be tested here.

## Verified current configuration

Confirmed directly from source ([Network-Consensus-Configuration.md](Network-Consensus-Configuration.md)):

| | devnet | beta | testnet | **mainnet** |
|---|---|---|---|---|
| PoW | VeltrisHash (8 KiB/16) | VeltrisHash (64 KiB/32) | SHA-256 | **SHA-256** |
| Genesis difficulty | 2 | 2 | 3 | **3** |
| Block time | 15 s | 30 s | 150 s | **150 s** |
| Launchable | yes | yes | yes | **refused** (`node.rs:1029`) |

**[VERIFIED FACT]** There is exactly **one** validation implementation; the
algorithm always comes from `network.pow_algorithm()`. A block cannot declare its
own algorithm, and miners cannot make a node accept a weaker one.

**[VERIFIED FACT]** Mainnet's genesis timestamp is `1_750_000_000` — **2025-06-15,
already in the past**. It is a placeholder and must be set deliberately.

## Mainnet PoW recommendation

**[ENGINEERING RECOMMENDATION] Adopt VeltrisHash for mainnet, before genesis.
Confidence: Medium-High.**

The decisive argument is economic, not technical: a new SHA-256 chain competes for
rentable hashpower against Bitcoin, so a 51% attack costs an afternoon's rental.
VeltrisHash has no rental market — an attacker must build capacity. A staged
transition (launch SHA-256, fork later) is the worst option: it guarantees the
disruption while accepting the vulnerability during the chain's most fragile period.

**Honest costs to accept explicitly:** botnet attractiveness (CPU-mineable),
**no external cryptographic audit** of the hash, more expensive block verification
(a DoS consideration), no Stratum ecosystem, ongoing GPU support burden.

**[UNRESOLVED — must close before adoption]**
1. **CUDA parity not executed.** `nvcc` fails in this environment; `gpu-miner` ran
   its **CPU fallback**. The CUDA-specific test was **compiled out and did not
   run**. Historical records report bit-exact parity on RTX 4060/3060; **I did not
   verify it and do not claim it.**
2. **No non-x86-64 verification.** Determinism is established for x86-64 Windows
   only — including the valuable `aes_ni_matches_software` result — but ARM,
   big-endian, and Linux are untested.
3. **Mainnet parameters undecided** (scratchpad/iterations). Choosing VeltrisHash
   forces this, and it forces re-deciding initial difficulty.

**[GOVERNANCE CHOICE]** The algorithm, its parameters, and the resulting difficulty.

## Signature-domain recommendation

**[ENGINEERING RECOMMENDATION] Adopt Option C — a structured, versioned domain
prefix (`VLTR|v1|tx|{chain_id}|…`) — before mainnet genesis. Confidence:
Medium-High.**

Options B (chain id) and C (versioned prefix) **cost exactly the same**: both break
every existing signature and both require a beta reset. Given identical cost, C's
additional guarantees — protection against future message-type confusion and an
upgradable signing domain — are free. Today only one message type exists, which is
precisely why adding a type tag is cheap.

**[VERIFIED FACT]** Wallet **file format, keys, and addresses are unchanged** by
this; only the bytes fed to the signer differ. **Transaction serialization is also
unchanged** — no new field.

**[VERIFIED FACT — and a stop condition]** This change **invalidates existing beta
chain data** and requires a fresh beta genesis. It must not be implemented without
explicit approval.

**Confidence is Medium-High rather than High** on one point: the exact preimage
format. The `|` delimiter is only unambiguous because addresses and numerics cannot
contain it — **that property should be asserted by a test** if adopted.

## Fork-activation recommendation

**[ENGINEERING RECOMMENDATION] Fixed activation height, per network, with mainnet
rules at height 0. Confidence: High.**

The simplest fully-deterministic option, and the right complexity for this project's
scale. Activation is a pure function of `(network, rule, height)` — no clock, no
config, no peer input — evaluated at the **validated block's** height, which
preserves Phase 77's replay-equality guarantee.

Rejected: **timestamp activation** (would depend on the unvalidated timestamps of
G-03 — coupling activation to an unresolved rule); **miner signalling** (measures a
miner population Veltris does not yet have); **node-version activation** (nodes
would disagree at arbitrary moments).

**No block or transaction format change.** The mechanism is inert until a rule uses
it, making it the **lowest-risk plan in this package** — and it unblocks the others.

## Decisions required before public testnet

| # | Decision | Why now |
|---|---|---|
| 1 | **Fork-activation mechanism** | Rehearse a real fork on testnet before mainnet depends on it |
| 2 | **Tx-count / block-size rule** | Before adversarial miners arrive |
| 3 | **Protocol version negotiation** | One flag-day now, while every operator is reachable |
| 4 | **Signature domain separation** | It forces a chain reset — decide **before** outsiders depend on the network |

Plus, non-consensus and independent of all of the above: align the storage/transport
caps, complete the storage-v2 soak, and provision real seeds and monitoring.

## Decisions required before mainnet

All of the above, plus: **mainnet PoW algorithm**, **mainnet PoW parameters**,
**initial difficulty** (forced by the parameters), **timestamp rule**, **retarget
response and ceiling** (modelled *after* timestamps are bounded), **coinbase
maturity**, and a deliberately chosen **genesis timestamp**. Full register:
[Genesis-Time-Decisions.md](Genesis-Time-Decisions.md) — **10 must-decide** and
**8 strongly-recommended** items.

## Evidence gaps

| Gap | Impact | How to close |
|---|---|---|
| **CUDA parity not executed** | Blocks the PoW decision | Build with `nvcc` + MSVC env; run `cuda_backend_matches_cpu_and_frozen` |
| **No non-x86-64 determinism data** | Blocks the PoW decision | Run the veltrishash suite on Linux x86-64; ARM if reachable |
| **No external audit of VeltrisHash** | Weakens confidence in B | Independent cryptographic review |
| **No mainnet-parameter vectors or benchmarks** | Blocks parameters and difficulty | Choose candidates, benchmark, freeze vectors |
| **Retarget response never modelled** | Blocks difficulty/retarget decisions | Simulate 10×/100× influx and 90% exodus; test the difficulty-12 ceiling |
| **Beta timestamps unchecked against a proposed MTP rule** | Affects the timestamp activation height | Analyze existing beta blocks before choosing a height |

## Proposed implementation sequence

Ordered so nothing is revisited ([Consensus-Decision-Dependencies.md](Consensus-Decision-Dependencies.md)):

1. **Fork-activation mechanism** (lowest risk, unblocks the rest)
2. **Cap alignment** — non-consensus, removes a live v1/v2 divergence
3. **Protocol version negotiation** — low risk, before outside operators
4. **Close the PoW verification gaps** — prerequisite, not a decision
5. **PoW + parameters + initial difficulty** — one coupled decision, landed together
6. **Signature domain separation** — highest blast radius; **requires a beta reset**
7. **Tx-count and timestamp rules** — shipped through the mechanism from step 1

Steps 1, and the decisions in 5 and 6, are independent of each other and can be
**decided in parallel** — they are also the three with the steepest
cost-after-genesis curve.

## Approval gates

Nothing proceeds without an explicit decision. Each gate is separate:

| Gate | Authorizes | Irreversible after? |
|---|---|---|
| **A** | Implement the fork-activation mechanism (inert) | No — revertible |
| **B** | Align storage/transport caps (non-consensus) | No |
| **C** | Implement protocol version negotiation | Needs one coordinated upgrade |
| **D** | Set mainnet PoW + parameters + difficulty | **Yes, after mainnet genesis** |
| **E** | **Change the signature preimage — resets beta chain data** | **Yes, after any chain you keep** |
| **F** | Adopt tx-count and timestamp rules | Reversible before the activation height passes |

**Gate E is a Phase 80 stop condition** (invalidates existing beta chain data) and
must be approved explicitly and separately.

## Status

- **Production files modified: 0.**
- **Tests added: 0** — every executable item in the brief already had coverage;
  adding tests that cannot run (CUDA) or that duplicate existing assertions would
  have reduced, not increased, the honesty of this package.
- **No consensus behavior changed. No commits. No pushes.**

**All four headline questions are answered with recommendations and confidence
levels — and all four remain GOVERNANCE CHOICES that have not been made.**
