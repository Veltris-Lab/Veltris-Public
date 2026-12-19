# M-11 — request for proposals, final

**Supersedes** [`docs/release/mainnet-readiness/02-Audit-RFP.md`](../mainnet-readiness/02-Audit-RFP.md),
which remains in the tree as the earlier draft. This version fixes the audit
scope against a frozen candidate and states the condition under which M-11 is
satisfied.

*Send as-is. Square brackets are the only placeholders.*

---

## 0. The condition this engagement must satisfy — read this first

Our own release criteria define M-11 as done when, and we quote
[`docs/Mainnet-Criteria.md:164`](../../Mainnet-Criteria.md) exactly:

> A third party has audited consensus, storage, cryptography and networking;
> the report is published; all Critical and High findings are fixed and
> regression-tested

**M-11 is not satisfied by commissioning an audit, by an audit in progress, or
by a report we hold privately.** All four conditions must hold:

1. an **independent third party** has audited the scope in §3;
2. the **required report is published** — in full, by us, including findings we
   dislike;
3. **every Critical and High finding is resolved**; and
4. each resolution is **regression-tested**, with the test committed.

Until all four hold, M-11 is open, and **M-12** (all Critical and High closed)
and **M-30** (no key can mint, freeze, censor or upgrade — *"verified by audit
(M-11)"*) are blocked behind it. We will not launch mainnet with any of the
three open.

**Nothing in our own prior work substitutes for this.** Our internal review
document says so in its own text: `SECURITY-AUDIT.md:11` states the project
*does not count this review as an independent external security audit, and
nobody should present it as one*, and `:459` states that no independent
third-party audit has yet occurred. We are not offering internal reviews as
assurance. They are prior art, so you do not spend budget re-deriving what we
already know.

---

**To:** [ auditor ]
**From:** Veltris Lab, [ contact name, email, PGP fingerprint ]
**Date:** [ date ]
**Response requested by:** [ date ]

## 1. What we are

Veltris is a proof-of-work cryptocurrency written from scratch in Rust —
**209,001 lines across 193 files, 24 binary targets, no forked codebase**.
Fixed supply of 40,000,000 VLTR, 100 VLTR initial block reward, halving every
210,000 blocks, 8 decimals, terminal emission at height 940,000. Ed25519
signatures, a custom `veltrishash` proof of work, ASERT difficulty, and a custom
P2P wire protocol. Wallets at rest use Argon2 with XChaCha20-Poly1305.

A public testnet launched on 2026-11-04 and is currently down. Mainnet has not
launched and will not until this audit's four conditions in §0 are met.

## 2. What we are asking for

A security audit against **one frozen commit**, identified in
[`00-Audit-Candidate.md`](00-Audit-Candidate.md), producing a report we will
publish in full.

## 3. Scope — ten areas, all in scope

| # | area | principal code | what we most want attacked |
|---|---|---|---|
| 1 | **Consensus and block validation** | the twelve frozen modules: `header.rs`, `block_validation.rs`, `asert.rs`, `chain_work.rs`, `compact_target.rs`, `u256.rs`, `pow_compare.rs`, `genesis.rs`, `veltrishash.rs`, `frozen_p2p.rs`, `body_p2p.rs`, `tx_p2p.rs` | chain-work selection under contested heads; compact-target and 256-bit edge cases; whether any accepted block can violate a stated rule |
| 2 | **Emission, difficulty and mining** | `asert.rs`, the subsidy schedule, `veltrishash`, CPU and GPU miners | that terminal emission is **exactly 4,000,000,000,000,000 Stardust** and not one unit more; ASERT behaviour under hashrate shock; whether a miner can profit by deviating |
| 3 | **Cryptography and wallet security** | ed25519 usage, Argon2/XChaCha20-Poly1305 wallet format, RNG sources, Tor onion identity handling | signature malleability; KDF parameters; key material lifetime in memory and on disk; wallet-file ACLs on Windows |
| 4 | **Transaction signing, replay and recovery** | sighash construction, chain-id binding, mempool admission | **cross-chain replay** — chain ids are private testnet `0x564C5450`, public testnet `0x564C5443`, mainnet `0x564C544D`, and a wrong id fails closed, so please assert the *positive* case too; recovery from a partially applied transaction |
| 5 | **Persistent storage and durability** | chain store, four indexes, atomic file replacement, data-directory locking | crash consistency and torn writes. **We have no power-loss evidence at all** (register §6) |
| 6 | **P2P and network isolation** | the three wire modules, static bootstrap policy, Tor-only mode | eclipse resistance with an **empty `DEFAULT_SEEDS`**, which is the whole of our bootstrap guarantee; whether Tor-only mode leaks |
| 7 | **RPC authentication and HTTP transport** | the bounded HTTP transport, the economic RPC service, and **three residual `tiny_http` services we have not fixed** | the measured `tiny_http` denial of service (register §9); whether a misconfigured bind can expose spending; M-14's authorization path |
| 8 | **Windows signing isolation and authenticated IPC** | `src/win_sign_ipc.rs`, the named-pipe trust boundary | **whether the caller-identity check actually reads the caller.** Thirty tests pass; none crosses an account boundary (register §5). This is the item we would start with |
| 9 | **Reproducible builds and release provenance** | `build.rs`, `scripts/build-release.*`, `scripts/build-release-receipt.ps1`, `src/package.rs`, `harness/Compare-VeltrisBuild.mjs` | whether the chain source → build → receipt → digest → package can be **broken without detection**. We believe we closed a timestamp-forgery hole; please try to reopen it, and note the R3 gap in register §1 |
| 10 | **Known unverified operational requirements** | [`03-Known-Issues-Register.md`](03-Known-Issues-Register.md) in full | every entry in it. We would rather you spend your time where we have not already looked |

**Out of scope.** The mainnet genesis ceremony, which has not been held. CUDA
kernels beyond their known-answer vectors. Third-party wallet software. Our
installer and launcher tooling.

## 4. What we will give you

* The exact frozen commit and a verified source snapshot, with a pinned Rust
  toolchain (`1.97.0` in `rust-toolchain.toml`) and a committed `Cargo.lock`,
  so your build matches ours.
* A complete package index ([`01-Package-Index.md`](01-Package-Index.md))
  mapping each of the ten scope areas to the files and evidence that cover it.
* Reproducible build instructions
  ([`docs/release/Reproducible-Builds.md`](../Reproducible-Builds.md)) and the
  full regression results.
* Our prior internal reviews, **clearly labelled as internal** (§0).
* **A written register of our own known defects and untested areas**
  ([`03-Known-Issues-Register.md`](03-Known-Issues-Register.md)), with a status
  vocabulary that distinguishes an open defect from a control that cannot reach
  its own assertion.

## 5. Current test state — our numbers, for calibration, not assurance

2,128 library tests passing, 0 failing, 4 ignored (exit 0). 92 of 92 integration
targets executed and passing, 2,623 assertions, 18 ignored (exit 0). 27 targets
report zero tests: 11 binaries with no tests, 11 CUDA-gated, and the 5
never-executed Unix targets of register §4. Formatting clean. The twelve
consensus modules unchanged since a single reviewed exception.

**We do not present a passing suite as evidence of security.** Several times
this cycle our own tests passed while the thing they claimed to check was not
running at all — see register §9, last entry. Treat these numbers as a
description of coverage.

## 6. Deliverables

1. A publishable report, findings rated against a stated methodology.
2. For each Critical and High: a reproduction — input, command, observed result.
3. A re-test letter after our remediation confirming closure, since §0(4)
   requires regression testing, not just a fix.
4. A direct statement on whether **any key can mint, freeze, censor or upgrade**
   (our M-30 is delegated to your audit by name).
5. The commit you audited, by hash.

## 7. Please tell us

1. Team, and relevant prior work — **especially audits of non-forked,
   from-scratch consensus implementations, and of proof-of-work rather than
   proof-of-stake**.
2. Methodology: manual review, fuzzing, symbolic execution, differential
   testing, reference implementation.
3. Effort in person-weeks, and calendar timeline.
4. Fixed price or rate, and what the re-test in §6(3) costs.
5. Earliest start.
6. Whether 209,001 lines across those ten areas is one engagement or should be
   phased — **and if phased, which phase you would do first and why**.
7. Anything in the known-issues register that changes your estimate.
8. Whether you will take area 8 (Windows IPC under two real accounts) and area 5
   (power-loss durability), which we cannot currently test ourselves.

## 8. How we will choose

Depth of relevant consensus-level and PoW experience; willingness to engage the
hard parts in the register rather than the easy surface; clarity on what the
scope excludes; and reproduction quality. **Lowest price is not the criterion.**
A proposal that tells us our scope is wrong is more useful than one that accepts
it.

## 9. Terms

We publish the report in full, including findings we dislike — publication is a
condition of M-11, not a courtesy. We will not ask for redactions beyond live
key material and infrastructure addresses. You may publish it yourself after our
remediation window. Coordinated disclosure: [ window ] before publication for
Critical findings.

Contact: [ name, email, PGP fingerprint ].
