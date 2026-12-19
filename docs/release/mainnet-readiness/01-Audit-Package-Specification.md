# M-11 audit package specification

**Candidate:** `release-candidate/cycle28` @ `b5b8c60` (documentation head `51eaafb`).
**Prepared:** 2026-12-16. **Status:** specification only; no audit commissioned.

---

## 0. What M-11 actually requires, and what this project currently has

M-11, verbatim from [Mainnet-Criteria.md:164](../../Mainnet-Criteria.md):

> **Independent external security audit completed** (O-2) — A third party has
> audited consensus, storage, cryptography and networking; the report is
> published; all Critical and High findings are fixed and regression-tested

Four separable obligations: a **third party**; coverage of **consensus, storage,
cryptography and networking**; a **published** report; and **all Critical and High
findings fixed and regression-tested**.

**None of the four is currently satisfied, and the project's own audit document says
so.** [SECURITY-AUDIT.md](../../SECURITY-AUDIT.md) carries a provenance note at
line 11:

> the project does **not** count this review as an independent external security
> audit, and nobody should present it as one. No auditor or organisation is named

and its own conclusion at line 459: *"no independent third-party audit has yet
occurred."*

**Therefore:** neither `SECURITY-AUDIT.md`, nor the Codex review cycles, nor any
work in cycles 1–28 satisfies M-11, and none of it may be represented to an auditor
or to the public as having done so. Those materials are **inputs to** the audit —
prior-art that narrows the auditor's search — not a substitute for it.

Two criteria stack behind M-11 and cannot be closed without it:

| criterion | text | dependency |
|---|---|---|
| **M-12** | zero open Critical/High in `SECURITY-AUDIT.md`, `Core-Code-Audit.md`, `Consensus-Lockdown-Report.md`, `Adversarial-Robustness-Report.md` | the audit must first produce findings to close |
| **M-30** | "No key can mint, freeze, censor, or upgrade; **verified by audit (M-11)**" | explicitly delegated to M-11 |

M-11 is therefore not one blocker but the root of three.

---

## 1. Source and commit identities

| item | value |
|---|---|
| repository | `https://github.com/Veltris-Lab/Veltris-Public.git` |
| audit branch | `release-candidate/cycle28` |
| audit commit | **`b5b8c60`** |
| documentation head | `51eaafb` |
| **push state** | **NOT PUSHED.** 98 commits ahead of `main`; `origin/release-candidate/cycle28` does not exist |
| language / edition | Rust, edition 2024 |
| toolchain | **pinned** `1.97.0` in `rust-toolchain.toml`, components `rustfmt`, `clippy` |
| size | 193 `.rs` files, **209,001 lines**, 24 `[[bin]]` targets |
| line endings | `core.autocrlf=true`; **CRLF is committed into `src/` blobs** |

**Delivery blocker to resolve before engaging anyone:** the candidate exists only on
this host. An auditor needs either a pushed branch or a signed archive. Pushing is
not authorized; a decision is required. See §10.

## 2. Consensus and network architecture

**Twelve modules are frozen** and must be audited as the consensus core:

`src/header.rs`, `src/block_validation.rs`, `src/asert.rs`, `src/chain_work.rs`,
`src/compact_target.rs`, `src/u256.rs`, `src/pow_compare.rs`, `src/genesis.rs`,
`src/veltrishash.rs`, `src/frozen_p2p.rs`, `src/body_p2p.rs`, `src/tx_p2p.rs`.

Verifiable claim, and the auditor should re-run it: exactly one commit has touched
these since the lockdown — `58353ac` (2026-10-02, the reviewed H-3 exception).

```
git diff --stat 58353ac..b5b8c60 -- <the twelve>     # must be empty
git log --format=%H 3bba3eb..b5b8c60 -- <the twelve> # must print only 58353ac...
```

Chain identities: private testnet `0x564C5450`, public testnet `0x564C5443`,
mainnet `0x564C544D`. **A wrong chain id fails closed**, so the auditor must assert
the positive case too, not only rejection.

## 3. Wallet and transaction security

* **Signatures:** `ed25519-dalek` v2.
* **Wallet at rest:** Argon2 KDF + **XChaCha20-Poly1305** (`econ_wallet_store.rs:89-91`).
  Argon2 parameters are validated and **refused before any allocation** when out of
  range (`:1078`) — an allocation-DoS guard the auditor should attack directly.
* **Windows file ACL:** owner-only DACL verified from the open handle. A prior
  release granted `wallet.vwlt` to `BUILTIN\Users`; that is fixed, and the fix is
  itself worth auditing.
* **No HD derivation.** This is a known, deliberate gap that blocks third-party
  wallet interoperability. Decimals are 8; coinbase maturity is tip+1.

## 4. Windows signing isolation and authenticated IPC

* Named-pipe IPC with **kernel-reported caller SID** verification (`win_sign_ipc.rs`), 30 tests.
* **Audit this specifically:** criterion 3 of our own acceptance list — that the SID
  is the *kernel's* view of the caller and not the server's own — **is not yet
  demonstrated by live cross-account testing.** A server that always reported its
  own SID would satisfy all 30 passing tests. We are telling you this because the
  test suite cannot tell you.
* Participant signing is **disabled**; no signing key is active in the candidate.

## 5. P2P and network exposure

Cycle 28 moved all four exposable HTTP services off `tiny_http` onto one bounded
transport (`src/econ_rpc/transport.rs`). Current matrix:

| service | transport | bind | started by a deploy unit |
|---|---|---|---|
| node observer | bounded | `127.0.0.1` in code and in every approved config | yes (loopback) |
| economic faucet | bounded | loopback default, warns when wider | yes (loopback) |
| legacy faucet | bounded | loopback default, warns when wider | no |
| explorer (`src/explorer.rs`) | `tiny_http` | hard-coded literal `("127.0.0.1", port)` | **no** |
| pool (`src/pool.rs`) | `tiny_http` | hard-coded literal | **no** |
| legacy RPC (`src/rpc.rs`) | `tiny_http` | hard-coded literal | **no** |
| GPU miner | none — its `Server::http` is inside `mod tests` | — | — |

The last three are reachable only by running a **legacy binary that ships in the
distribution but that no service file invokes**, and then only from loopback. They
retain the `tiny_http` weaknesses measured in §8. **We did not fix them**; they are
in scope for the audit as residual local attack surface.

## 6. Mining, difficulty, emission and block validation

* PoW: `veltrishash`. Difficulty: ASERT (`asert.rs`).
* `MAX_SUPPLY_VLTR = 40,000,000`; `INITIAL_BLOCK_REWARD_VLTR = 100`;
  `HALVING_INTERVAL_BLOCKS = 210,000`; `STARDUST_PER_VLTR` sets 8 decimals.
* Public-testnet genesis (`src/econ_node/public_testnet.rs`, NOT `testnet.rs`, which
  is the **private** testnet): `GENESIS_TARGET = 2^248`, `GENESIS_TIMESTAMP =
  1793808250` (2026-11-04T16:04:10Z), `GENESIS_NONCE = 28`, `GENESIS_HASH_HEX =
  005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`, magic/chain id
  `0x564C5443`.
* GPU miner passes 9/9 known-answer vectors but has **never been validated by
  actually mining a block**.

## 6a. Public-testnet history — the three events, kept distinct

Three events share the name `veltris-public-testnet-1`. An auditor given only one
of them will reach a wrong conclusion about the chain.

| event | identity | classification |
|---|---|---|
| **2026-10-14 pre-ceremony rehearsal** | genesis `00d3be31aa87f2c3…`, node 0.1.37 | a local rehearsal. That hash has **never been in `public_testnet.rs` in any commit** |
| **2026-11-04 public-testnet genesis** | `005f52bb…ce05a0ab`, timestamp `1793808250`, nonce `28`, magic `0x564C5443` | **VERIFIED** — source, sealed ceremony transcript, a still-verifying commit-reveal chain, and the live chain store |
| **2026-11-12 founder-mined block 1** | height 1, 100 VLTR, no premine, block timestamp `1794499289` | **VERIFIED** |
| block-1 **tip hash** `00a316c1f3fb42fb…` | project record only | **AWAITING VERIFICATION** — not disproved. The chain has been unreadable since 2026-12-05 |

**Current operational status cannot be inferred from these records.** The service is
down. They say what the chain was, not what it is.

## 7. Prior findings and corrected vulnerabilities

Supply to the auditor as **prior art, explicitly not as assurance**:
`SECURITY-AUDIT.md` (with its provenance note intact — do not strip it),
`docs/Core-Code-Audit.md`, `docs/Consensus-Lockdown-Report.md`,
`docs/Adversarial-Robustness-Report.md`, and the cycle 9–28 remediation records
under `docs/release/`.

Corrected in this cycle, with adversarial tests and mutation controls:
unbounded header/body reads, absent read deadlines, `Content-Length`-driven
allocation, unbounded cleanup drains, and rate-limit checks that ran *after* the
body read. Each protection has a test that fails when the protection is disabled.

## 8. Remaining known defects, blocked tests and environmental limits

State these to the auditor without softening:

1. **`tiny_http` denial, measured not theorized.** One connection declaring
   `Content-Length: 1073741824` and sending nothing caused **total denial** — no
   response at all — for as long as it was held. Separately, stalled
   `Content-Length: 1024` connections grew process threads 9 → 69 **one per
   connection, linearly, with no upper bound**, and **70 threads were still held
   after every attacker disconnected**. Only a restart reclaims them. The three
   legacy services above still have this.
2. **One control cannot reach its assertion.** On single-worker services the
   occupancy permit is structurally redundant — `accept_loop` serves inline, so the
   worker count is the real bound. Proven load-bearing only in `econ_rpc`. Reported
   rather than counted as a pass.
3. **Five `#![cfg(unix)]` test targets have never run.** On Windows they contain
   **no tests at all** rather than skipped ones, so the Windows run says nothing
   about them: `econ_node_send_encrypted`, `multihost_remote_control`,
   `wallet_decrypt_cli`, `wallet_migrate_cli`, `wallet_pty_cli`.
4. **Live two-account IPC untested** (§4).
5. **No power-loss durability evidence.** A snapshot revert is not such evidence and
   has been rejected as a substitute.
6. **GPU mining never validated by mining.**
7. **No HD wallet derivation.**
8. **The original published onion service is down** and its secret key, while
   located, has not been demonstrated recoverable.
9. **`explorer_enabled` defaults to `true`** — it opens an *index*, not a listener,
   but the default is worth an auditor's eye.
10. **Windows-only test evidence.** Every number below was produced on Windows
    11 Pro 26300. No Linux CI exists in this repository.

## 9. Reproducible build and test instructions

See [Reproducible-Builds.md](../Reproducible-Builds.md), [Build-Windows.md](../../Build-Windows.md),
[Build-Linux.md](../../Build-Linux.md).

```
git checkout b5b8c60
cargo build --offline --locked --release
cargo test  --offline --locked --lib      # expect: 2128 passed; 0 failed; 4 ignored
cargo test  --offline --locked --tests    # expect: 92 targets ok; 0 FAILED; 2613 assertions
cargo fmt --all --check                   # expect: clean
```

The toolchain is pinned, so two builds of the same commit use the same compiler;
without that, comparing their output proves nothing.

**27 targets report zero tests, and this decomposes exactly** — the auditor should
verify the decomposition rather than accept the number: 11 binaries with no
`#[test]`, 11 `#![cfg(cuda)]`, and the 5 `#![cfg(unix)]` of §8.3.

## 10. Audit scope, deliverables and acceptance criteria

### In scope (M-11's four named areas, mapped)

**Consensus** — the twelve frozen modules; ASERT; chain-work and reorg selection;
block and header validation; genesis.
**Storage** — chain store, the four indexes, atomic file replacement, data-directory
locking, crash consistency.
**Cryptography** — ed25519 usage and malleability, sighash construction, the Argon2
+ XChaCha20-Poly1305 wallet, RNG sources, the Tor onion identity handling.
**Networking** — the `frozen_p2p`/`body_p2p`/`tx_p2p` wire protocols, peer
discovery and eclipse resistance, the bounded HTTP transport, the three residual
`tiny_http` services, the Windows IPC trust boundary.

### Explicitly out of scope
Mainnet genesis ceremony (not yet held); the GPU CUDA kernels beyond their 9 known
vectors; third-party wallet software; the Snap/launcher tooling.

### Required deliverables
1. A written report fit for **publication**, with each finding rated
   Critical / High / Medium / Low / Informational against a stated methodology.
2. For every Critical and High: a **reproduction** — the input, the command, the
   observed result.
3. A re-test letter after remediation confirming each Critical and High is closed.
4. A statement addressing **M-30 directly**: whether any key can mint, freeze,
   censor or upgrade. M-30 is delegated to this audit by name.
5. Confirmation of which commit was audited.

### Acceptance criteria
M-11 closes when, and only when: a named third party has reported; the report is
published; **every Critical and High is fixed and regression-tested**, with each fix
carrying a test that fails without it; and the re-test letter confirms closure.
M-12 closes when the four named documents show zero open Critical/High. M-30 closes
on deliverable 4.

**A clean report is not the goal. A report that finds nothing in 209,001 lines
should itself raise a question about scope.**
