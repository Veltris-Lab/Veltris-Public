# Independent audit providers — shortlist

**What this is and is not.** A shortlist for outreach, compiled 2026-12-16 from
the firms' own public service pages. We verified **what each firm says it
does**, from its own site where marked. We did **not** verify quality, price,
availability, or whether any of them will take this engagement. No firm has been
contacted.

## The filter we applied

Veltris is an unusual target and most audit firms are a poor fit for it. The
filter was:

1. **Protocol-layer, not application-layer.** A firm whose portfolio is Solidity
   contracts will not find a bug in a compact-target comparison.
2. **Rust at the node level**, and specifically Rust *consensus* code, not Rust
   smart contracts (CosmWasm, Solana programs, ink!). These are different skills.
3. **Proof of work.** Most protocol-audit experience available today is
   proof-of-stake. ASERT, chain-work selection and a custom PoW hash do not map
   onto fork-choice and slashing expertise.
4. **Cryptography review in-house**, for the ed25519 usage, sighash
   construction, and the Argon2/XChaCha20-Poly1305 wallet format.
5. **Willingness to audit a chain with no users yet.** Several firms price on
   TVL and will not be interested.

No single firm scores well on all five. That is a fact about the market, not
about the candidates, and it is why §4 below exists.

---

## 1. First tier — approach these first

**The contact route for each of these three is in**
[`10-Outreach-Drafts.md`](10-Outreach-Drafts.md) **§1, verified from their own
sites on 2026-12-17. All three are web forms.** It is recorded there, not here,
so there is only one copy to keep correct.

### Sigma Prime
*sigmaprime.io · Sydney, Australia · founded 2016 · contact@sigmaprime.io*

**Verified from their own protocol-audit page:** they review "the consensus,
networking, execution, bridge, and sequencing layers of an L1 or L2 blockchain,
not just the smart contracts that run on top"; they read "protocol-layer code in
Rust, Go, or C++"; their covered areas include consensus safety and liveness,
networking with "eclipse and DoS resistance, sync protocols", and state
transition. They offer **fixed-scope audits against a frozen target commit**,
which is exactly our delivery model. They say the same engineers who maintain
**Lighthouse**, their production Rust Ethereum consensus client, run the audit
engagements, and that they have audited "several proprietary L1s" besides
Ethereum, Cosmos-SDK chains and Polkadot parachains. They publish a methodology
piece, *A Security Engineer's Guide to Reviewing Core Blockchain Nodes*. They
state a **two business day** response to scoping requests.

**Fit:** the strongest match on Rust-at-the-node-level and on the frozen-commit
model. They also ask for exactly the inputs this package already contains —
"current specification, known deviations, and open design questions", "test
vectors, simulation harnesses", and "known consensus, networking, or performance
concerns that should receive a second pass".

**Gap, stated plainly:** their consensus depth is **proof-of-stake**. Nothing on
their page claims PoW difficulty or emission experience. Ask them directly
whether ASERT and chain-work selection are inside their competence or whether
they would subcontract that part.

### Coinspect
*coinspect.com · operating since 2014*

**Verified from their own L1/L2 page:** "comprehensive L1 and L2 blockchain
security analysis covers cryptography, consensus, economics, DoS protection, and
architecture"; they "thoroughly examine the fundamental blockchain protocols,
including consensus mechanisms, network layers, and core functionalities"; Rust
is among their listed languages; their stated experience includes "P2P network
layers, in blockchain designs, and in consensus rules". Their methodology page
names "static, dynamic, fuzz, stress" testing and economic incentive review.
Their site carries a **Zcash** testimonial.

**Fit:** the best **proof-of-work and cryptography** fit on this list. Economics
and DoS are named explicitly in their scope, which covers our areas 2 and 7
directly. A firm with Zcash-class work behind it is the right register for a
from-scratch PoW chain.

**Gap:** their public material is less specific about auditing a Rust node
client as such than Sigma Prime's. Ask for a Rust node-level reference.

### Trail of Bits
*trailofbits.com*

**Now verified from their own service page** (2026-12-17), which an earlier
draft of this file could not do. Their layer table's row for **"Nodes and
clients"** reads: *consensus assumptions, syncing, fork handling, RPC behavior,
mempool behavior, P2P surfaces* — our areas 1, 6 and 7 almost verbatim. Their
overview claims review "from smart contracts and protocol logic to nodes,
bridges, governance, and off-chain infrastructure", and they name a separate
**Cryptography** practice covering "primitives, signatures, key management,
proof systems", brought in cross-practice when it matters.

**Still unverified, and it is the one that matters most: the language.** Their
blockchain page **does not mention Rust once**. The "node clients, consensus and
networking in Go, Rust and C++" characterization comes from a third-party
auditor comparison (procur3.io, 2026), not from them. Ask directly whether a
209,000-line Rust node is inside that practice.

**Fit:** on their own material they cover areas 1, 6, 7 and — through the
cryptography practice — 3, and they are the firm on this list most likely to
take area 9 (reproducible builds and release provenance) seriously as security
work rather than process hygiene.

**Gap:** likely the most expensive, and likely the longest lead time.

---

## 2. Second tier — worth an enquiry

| firm | basis | why | caution |
|---|---|---|---|
| **Oak Security** | their public audit-reports repository describes "Rust consensus engines, node libraries, protocol cores outside CosmWasm" | names exactly our target class, in those words | portfolio is heavily Cosmos; confirm non-Cosmos node work |
| **Nethermind Security** | their own audit index lists Rust cryptography work including secret sharing, distributed proof generation and an oblivious PRF (World ID Nullifier Service, Jan 2026) | strongest **cryptography** depth here, and they are themselves an L1 client team | their published portfolio is dominated by EVM; ask specifically about area 3 and area 4 |
| **Hexens** | own service page: L1/L2 plus cryptography, languages including Rust, Go and C++ | breadth across our areas at likely lower cost | fewer published protocol-level reports than tier 1 |
| **Hacken** | own service pages: L1/L2 protocol audits, a separate cryptography review practice, DDoS resistance testing, wallet security assessment | the only firm here publishing a distinct **DDoS resistance** service, which maps onto area 7 | the largest-volume firm on this list; insist on named engineers and relevant prior work, not a corporate portfolio |

Also worth a note rather than a line: **SlowMist** publishes Bitcoin and Monero
public-blockchain experience, which is relevant to areas 1, 2 and 6, and
**Certora** specializes in formal verification of node implementations, which is
the right tool for our 256-bit arithmetic and compact-target code but probably
not for a whole-system engagement.

---

## 3. Do not approach

* **Any firm whose portfolio is Solidity-only.** One of the comparison sources
  puts it exactly right: *don't audit Rust code with a Solidity-only firm.*
* **Audit marketplaces and contest platforms.** A time-boxed public contest over
  209,001 lines of consensus code does not produce the report M-11 requires, and
  publishing the candidate to a contest platform would publish an unaudited
  pre-mainnet chain.
* **Any firm that will not let us publish the report in full.** Publication is
  one of M-11's four conditions, not a preference.

---

## 4. The likely shape of the engagement, and what to ask

Because no firm covers all ten areas well, expect to **phase it**, and expect
the first proposal to tell you so. Our own view of the order, which §7(6) of the
RFP asks each firm to challenge:

| phase | areas | why first |
|---|---|---|
| 1 | consensus and block validation; emission and difficulty (areas 1–2) | a consensus bug is the only class that cannot be patched after launch without a fork |
| 2 | cryptography; signing, replay and recovery (areas 3–4) | key and signature defects are unrecoverable for users who have already held coins |
| 3 | storage and durability; P2P and isolation (areas 5–6) | these fail operationally rather than catastrophically |
| 4 | RPC and HTTP; Windows IPC; builds and provenance (areas 7–9) | the surface that is loopback-bound or offline today |

**Ask every firm these four things**, in addition to the RFP's §7:

1. Will you take **area 8** — the Windows IPC boundary under two real accounts?
   We cannot test it and it is our highest-priority unknown.
2. Will you take **area 5** — power-loss durability with real torn writes? Same
   reason.
3. Who, by name, would do the **proof-of-work and difficulty** portion, and what
   have they done like it?
4. If you would phase this, which phase first — and if your answer differs from
   the table above, why?

A proposal that argues with that table is more useful than one that accepts it.
