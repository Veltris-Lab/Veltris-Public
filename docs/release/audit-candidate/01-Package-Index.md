# Audit package index

Where to find each thing, by the ten scope areas of
[`02-Audit-RFP-Final.md`](02-Audit-RFP-Final.md) §3. Paths are relative to the
snapshot root. Every path in this file exists at the frozen commit; the manifest
in [`00-Audit-Candidate.md`](00-Audit-Candidate.md) carries a SHA-256 for each.

## Start here, in this order

| | |
|---|---|
| 0 | [`09-Auditor-Handoff.md`](09-Auditor-Handoff.md) — **the cover document that travels beside the archive**: its SHA-256, how to verify and extract it, the five changed code lines, the seven privacy exceptions, the non-PASS checks and the coverage gaps |
| 1 | [`00-Audit-Candidate.md`](00-Audit-Candidate.md) — what the candidate is, and how to verify you received it intact |
| 2 | [`08-Sanitization-Ledger.md`](08-Sanitization-Ledger.md) — **which of the two archives you are holding**, and every line that differs between them |
| 3 | [`03-Known-Issues-Register.md`](03-Known-Issues-Register.md) — **read before the code.** Our own defects and non-verifications, with a status vocabulary |
| 4 | [`02-Audit-RFP-Final.md`](02-Audit-RFP-Final.md) — scope and the four conditions that satisfy M-11 |
| 5 | `docs/Veltris-Consensus-Spec-v1.1.md` with `docs/Consensus-Spec-Errata-v1.1.md` — the specification to read the implementation against |
| 6 | `docs/release/Reproducible-Builds.md` — build it yourself before reading it; §3.2 is the privacy screens, their separator spellings, their exceptions and their controls |

---

## 1 — Consensus and block validation

**The twelve frozen modules.** These are change-controlled: `git diff` against
the baseline is empty, and exactly one reviewed commit touches them.

`src/header.rs` · `src/block_validation.rs` · `src/asert.rs` ·
`src/chain_work.rs` · `src/compact_target.rs` · `src/u256.rs` ·
`src/pow_compare.rs` · `src/genesis.rs` · `src/veltrishash.rs` ·
`src/frozen_p2p.rs` · `src/body_p2p.rs` · `src/tx_p2p.rs`

Chain and reorganization: `src/chain.rs`, `src/econ_chain.rs`,
`src/econ_chain_side.rs`, `src/econ_chain_txn.rs`, `src/econ_block.rs`,
`src/frozen_chain.rs`, `src/block_body.rs`, `src/block_template.rs`.

| specification and prior review | |
|---|---|
| `docs/Veltris-Consensus-Spec-v1.md`, `-v1.1.md`, `Consensus-Spec-Errata-v1.1.md` | the spec and its errata |
| `docs/Veltris-Consensus-Vectors-v1.md` | test vectors |
| `docs/Consensus-Constants.md`, `docs/Consensus-Surface-Shipping.md`, `docs/Consensus-Surface.md` | the constants, the shipping surface, and the retired prototype surface |
| `docs/Consensus-Lockdown-Report.md`, `docs/Genesis-Consensus-Freeze.md` | what was frozen and when |
| `docs/Consensus-Spec-Cross-Language-Audit.md` | spec read against two independent reimplementations |
| `docs/Independent-Consensus-Ratification.md` | the ratification record |
| `docs/consensus/` (17 files) | per-component implementation status |
| `docs/protocol/Frozen-Header-P2P-v1.md`, `Frozen-Runtime-v1.md`, `Frozen-Socket-Transport-v1.md` | the frozen wire formats |

**Independent reimplementations — the most useful artifact in this package.**
`ratification/` contains the consensus rules and ASERT reimplemented in
JavaScript *and* Python, with recorded results:

```
ratification/independent_consensus.js      ratification/independent_consensus.py
ratification/asert_analysis.js             ratification/run_vectors.js / .py
ratification/edge_cases.js
ratification/results-vectors.txt           ratification/results-edge-cases.txt
ratification/results-asert-analysis.txt    ratification/ASERT-Derivation-and-Error-Analysis.md
```

Differential testing against these is cheaper than deriving the rules again.

## 2 — Emission, difficulty and mining

`src/asert.rs` (difficulty), the subsidy schedule, `src/veltrishash.rs` (PoW),
`src/miner.rs` and the GPU path under `cuda/`.

Constants are authoritative in `docs/Consensus-Constants.md`:
`MAX_SUPPLY_VLTR = 40_000_000`, `INITIAL_BLOCK_REWARD_VLTR = 100`,
`HALVING_INTERVAL_BLOCKS = 210_000`, `STARDUST_PER_VLTR = 100_000_000`,
terminal emission exactly `4_000_000_000_000_000` Stardust at height 940,000
(`FINAL_SUBSIDY_HEIGHT`), test-locked by
`total_emission_equals_the_supply_cap_exactly`.

Supporting: `docs/release/M-07-ASERT-Shock-Validation-2026-10-02.md`,
`docs/Timestamp-Consensus-Survey.md`,
`docs/release/GPU-Verification-2026-12-14.md` (**9/9 known-answer vectors, never
mined a real block** — register §9).

## 3 — Cryptography and wallet security

`src/econ_wallet.rs`, `src/econ_wallet_store.rs`, `src/wallet.rs`,
`src/wallet_gen.rs`, `src/econ_address.rs`, `src/econ_node/credential.rs`,
`src/econ_node/decrypt.rs`, `src/econ_node/wallet_policy.rs`.

Argon2 + XChaCha20-Poly1305 at rest. Windows file ACLs are enforced from the
handle, owner-only: `src/fs_atomic.rs`, `src/fs_atomic_win_tests.rs`.

Docs: `docs/Security-Model.md`, `docs/Threat-Model.md`,
`docs/Adversarial-Threat-Model.md`, `docs/release/Custody.md`,
`docs/release/Network-Identity.md`,
`docs/release/Onion-Identity-Verified-2026-12-15.md`.

**No HD derivation** (register §9).

## 4 — Transaction signing, replay and recovery

Sighash construction and chain-id binding; mempool admission in
`src/econ_node/send.rs`, `src/econ_node/push.rs`, `src/econ_node/query.rs`.

Chain ids — **assert the positive case, not only that a wrong id fails**:

| network | id | source |
|---|---|---|
| private testnet | `0x564C5450` | `src/econ_node/testnet.rs` |
| public testnet | `0x564C5443` | `src/econ_node/public_testnet.rs` |
| mainnet | `0x564C544D` | `src/econ_node/mainnet.rs` |

Docs: `docs/consensus/Signature-Authorization-Implementation-Status.md`,
`docs/consensus/Transaction-Relay-Status.md`,
`docs/consensus/Mempool-Implementation-Status.md`.

## 5 — Persistent storage and durability

`src/econ_store.rs`, `src/frozen_store.rs`, `src/body_store.rs`,
`src/storage_v2.rs`, `src/storage_cert.rs`, `src/fs_atomic.rs`,
`src/proc_lock.rs`.

Docs: `docs/Storage-V2-Commit-Protocol.md`,
`docs/Filesystem-Durability-Audit.md`,
`docs/release/Storage-v2-72h-Certification-2026-09-22.md`,
`docs/release/Durability-And-Linux-Readiness-2026-12-15.md`.

**No power-loss evidence exists** (register §6). The 72-hour soak does not
answer this question and we are not offering it as though it does.

## 6 — P2P and network isolation

`src/frozen_p2p.rs`, `src/body_p2p.rs`, `src/tx_p2p.rs`,
`src/econ_node/peer_transport.rs`, `src/econ_node/sync.rs`,
`src/econ_node/observe.rs`.

`DEFAULT_SEEDS` is **empty**; that emptiness is the entire bootstrap guarantee.
Docs: `docs/testnet/Static-Bootstrap-Policy.md`,
`docs/Network-Consensus-Configuration.md`,
`docs/Resource-Exhaustion-Audit.md`,
`docs/release/Seed-Host-Checklist.md`.

## 7 — RPC authentication and HTTP transport

Bounded transport and the economic RPC service: `src/econ_rpc/transport.rs`,
`server.rs`, `methods.rs`, `policy.rs`, `errors.rs`, `types.rs`
(59 tests in `src/econ_rpc/tests.rs`, plus `transport_tests.rs`,
`policy_tests.rs`).

**Three services still on `tiny_http` and not fixed** — explorer, pool, legacy
RPC. Measurements and the full exposure matrix:
`docs/release/HTTP-Exposure-Final-2026-12-15.md`,
`docs/release/HTTP-Exposure-Matrix-2026-12-15.md`,
`docs/release/Legacy-Faucet-Protocol-And-Repro-2026-12-15.md`.

M-14 authorization: `docs/release/M14-Closure-Assessment-2026-12-15.md`,
`docs/release/M14-Control-Mapping-2026-12-15.md`.

## 8 — Windows signing isolation and authenticated IPC

`src/win_sign_ipc.rs` with `src/win_sign_ipc_tests.rs` — **30 tests, all
passing, none crossing an account boundary** (register §5, the item to start
with). Setup for the test that would settle it:
`docs/release/Two-Account-IPC-Setup-2026-12-15.md`.

## 9 — Reproducible builds and release provenance

| | |
|---|---|
| `build.rs` | embeds `VELTRIS_GIT_COMMIT` (line 24) — the cause of the 14-byte artifact difference |
| `rust-toolchain.toml` | channel `1.97.0`, pinned |
| `Cargo.lock` | committed; do not run `cargo update` for a release build |
| `scripts/build-release.ps1` / `.sh` | the release build |
| `scripts/build-release-receipt.ps1` | writes the receipt the packager requires; **writes one recording a failure too**, because an absent receipt looks like an oversight and a failed one is a statement |
| `src/package.rs` | the fail-closed packager (15 tests) |
| `scripts/source-identity.sh`, `check-artifact-privacy.*`, `check-private-keys.sh` | the identity and secret screens |
| `scripts/public-snapshot.sh` with `.exclude` and `.reviewed` | the snapshot builder that produced this package |
| `harness/Compare-VeltrisBuild.mjs` | the PE-structure provenance comparator, pinned by digest |
| `harness/MANIFEST.sha256` | the **original** import manifest, 40 entries, untouched |
| `harness/MANIFEST.current.sha256` | the working-tree manifest, 44 entries |
| `harness/CHANGES-SINCE-IMPORT.md` | every divergence from the import, with both digests, including a retraction |
| `tests/harness_guard.rs` | 10 tests that police the above, including the comparator's digest |

Docs: `docs/release/Reproducible-Builds.md`,
`docs/release/mainnet-readiness/08-Provenance-Trust-Chain.md`,
`docs/release/mainnet-readiness/07-Step4-Verification-Evidence.md`,
`docs/release/Release-Authentication.md`, `docs/release/Verifying-Downloads.md`.

## 10 — Known unverified operational requirements

[`03-Known-Issues-Register.md`](03-Known-Issues-Register.md), in full, plus:

`docs/Mainnet-Criteria.md` (the criteria, including M-11 at :164 and M-22 at
:270) · `docs/release/Mainnet-Launch-Requirements-2026-12-15.md` ·
`docs/release/mainnet-readiness/` (eight documents) ·
`docs/release/Mainnet-Ceremony-Authorization-Boundary.md` ·
`GOVERNANCE.md`, `docs/Protocol-Governance.md` · `SECURITY.md`,
`CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`.

---

## Test results

| | |
|---|---|
| `docs/release/evidence/regression-2026-12-16-final.md` | the accepted run |
| `docs/release/evidence/regression-2026-12-15-observer-and-econ-faucet.md` | the prior run |
| `docs/release/evidence/regression-2026-12-15-pre-observer.md` | the prior run |
| [`04-Regression-Results.md`](04-Regression-Results.md) | the accepted run transcribed for this package, with exit codes |

**Earlier failing runs are preserved deliberately** and are described in
[`00-Audit-Candidate.md`](00-Audit-Candidate.md) §6. A package that shows only
green runs is hiding something.

## Internal reviews — prior art, not assurance

`SECURITY-AUDIT.md` (which states at `:11` that it is **not** an independent
external audit and nobody should present it as one, and at `:459` that no
independent third-party audit has occurred) · `docs/Core-Code-Audit.md` ·
`docs/Consensus-Readiness-Review.md` · `docs/Panic-Crash-Audit.md` ·
`docs/Resource-Exhaustion-Audit.md` · `docs/Filesystem-Durability-Audit.md` ·
`docs/Private-Beta-Security.md`.
