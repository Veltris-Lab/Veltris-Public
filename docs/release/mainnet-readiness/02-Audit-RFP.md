# Request for proposals — independent security audit

*Send as-is. Square brackets are the only placeholders.*

---

**To:** independent blockchain security auditors
**From:** Veltris Lab [ contact ]
**Date:** [ date ]
**Response by:** [ date ]

## 1. What we are

Veltris is a proof-of-work cryptocurrency written from scratch in Rust —
**209,001 lines across 193 files**, no forked codebase. Fixed supply of 40,000,000
VLTR, 100 VLTR initial block reward, halving every 210,000 blocks, 8 decimals.
Ed25519 signatures, a custom `veltrishash` PoW, ASERT difficulty, and a custom P2P
wire protocol. Wallets at rest use Argon2 with XChaCha20-Poly1305.

We have a public testnet that has been launched and is currently down. We have not
launched mainnet and will not until this audit is complete and its Critical and High
findings are closed.

## 2. What we are asking for

A security audit of **consensus, storage, cryptography and networking** against a
single frozen commit, producing a report we will publish in full.

This engagement is a hard gate in our own release criteria. We will not launch
mainnet without it.

## 3. Scope

**In scope.** Consensus: twelve frozen modules covering block and header validation,
ASERT difficulty, chain-work selection, compact targets, 256-bit arithmetic, PoW
comparison, genesis, and three P2P wire modules. Storage: chain store, four indexes,
atomic file replacement, data-directory locking, crash consistency. Cryptography:
ed25519 usage and malleability, sighash construction, the Argon2/XChaCha20-Poly1305
wallet format, RNG sources, Tor onion identity handling. Networking: the P2P
protocols, peer discovery and eclipse resistance, a bounded HTTP transport, three
residual `tiny_http` services, and a Windows named-pipe IPC trust boundary.

**Out of scope.** The mainnet genesis ceremony, which has not been held. CUDA
kernels beyond their known-answer vectors. Third-party wallet software. Our
installer and launcher tooling.

## 4. What we will give you

* The exact commit, with a pinned Rust toolchain (`1.97.0`) so your build matches ours.
* A complete package specification covering architecture, cryptography, the signing
  trust boundary, network exposure, emission, and reproducible build and test
  instructions.
* Our prior internal reviews, **clearly labelled as internal**. One of them states
  in its own text that no independent third-party audit has yet occurred. We are not
  offering these as assurance; they are prior art so you do not spend your budget
  re-deriving what we already know.
* **A written list of our own known defects and untested areas** — see §5. We would
  rather you spend your time where we have not already looked.

## 5. What we already know is wrong or untested

We are stating these up front because withholding them wastes your budget:

* Three legacy HTTP services still use a library whose request handling we have
  measured as vulnerable: one connection declaring a gigabyte body and sending
  nothing produced **total denial of service**, and stalled connections grew process
  threads without bound, **holding them even after the attacker disconnected**.
  These services bind to loopback only and no deployment unit starts them. We have
  not fixed them.
* Our Windows IPC caller-identity check is **not yet verified by live cross-account
  testing**. A server that reported its own identity instead of the caller's would
  pass all 30 of our current tests.
* **Five test targets have never executed on any platform.** On Windows they contain
  no tests at all rather than skipped ones.
* We have **no power-loss durability evidence**. We have explicitly rejected VM
  snapshot reversion as a substitute.
* GPU mining passes its known-answer vectors but has **never mined a real block**.
* **No HD wallet derivation**, which blocks third-party wallet interoperability.
* All of our test evidence was produced on Windows. There is no Linux CI.

## 5a. One historical note, so you are not misled

Three events share our testnet name. A **2026-10-14 rehearsal** ran a throwaway
genesis that was never in our source. The **real genesis is 2026-11-04**
(`005f52bb…`, timestamp 1793808250, nonce 28) and the **first and only block was
founder-mined on 2026-11-12** — 100 VLTR, no premine, disclosed publicly. That
block's tip hash is in our project record but **cannot currently be reverified**
because the chain has been unreadable since 2026-12-05; we classify it as awaiting
verification rather than confirmed. The service is presently down.

## 6. Current test state (our numbers, for your calibration — not assurance)

2,128 library tests passing, zero failing, four ignored. 92 integration targets
passing with 2,613 assertions. 27 targets report zero tests, which decomposes into
11 binaries with no tests, 11 CUDA-gated, and the five never-executed targets above.
Formatting clean; the twelve consensus modules unchanged since a single reviewed
exception.

**We do not present a passing suite as evidence of security.** Several times this
year our own tests passed while the thing they claimed to check was not running at
all. Treat these numbers as a description of coverage, not a result.

## 7. Deliverables

1. A publishable report, findings rated against a stated methodology.
2. For each Critical and High: a reproduction — input, command, observed result.
3. A re-test letter after our remediation confirming closure.
4. A direct statement on whether **any key can mint, freeze, censor or upgrade**.
   One of our criteria is delegated to your audit by name.
5. The commit you audited.

## 8. Please tell us

1. Team, and relevant prior work — **especially audits of non-forked, from-scratch
   consensus implementations**.
2. Methodology: manual review, fuzzing, symbolic execution, differential testing.
3. Effort in person-weeks, and calendar timeline.
4. Fixed price or rate, and what a re-test costs.
5. Earliest start.
6. Whether 209,001 lines across those four areas is one engagement or should be
   phased — **and if phased, which phase you would do first and why**.
7. Anything in §5 that changes your estimate.

## 9. How we will choose

Depth of relevant consensus-level experience; willingness to engage the hard parts
in §5 rather than the easy surface; clarity on what the scope excludes; and
reproduction quality. **Lowest price is not the criterion.** A proposal that tells us
our scope is wrong is more useful than one that accepts it.

## 10. Terms

We publish the report in full, including findings we dislike. We will not ask for
redactions beyond live key material or infrastructure addresses. You may publish it
yourself after our remediation window. Coordinated disclosure: [ window ] before
publication for Critical findings.

Contact: [ name, email, PGP ].
