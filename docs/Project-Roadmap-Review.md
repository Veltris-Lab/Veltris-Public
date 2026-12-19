# Project Roadmap Review (Phases 1–78)

A retrospective across the whole build: what was completed, what was deferred,
what was dropped, what remains, and where effort was duplicated.

**Source note (honesty about evidence).** Phases 49–78 are reconstructed from
detailed project records and, for Phases 72–78, from direct work in this repository.
Phases 1–48 are reconstructed from summarized records and the code they produced;
individual phase boundaries in that range are therefore lower-confidence than the
later ones. Where a phase's detail could not be verified it is described by its
surviving artifact rather than asserted.

---

## Phase map

| Range | Theme | Outcome |
|---|---|---|
| **1–9, 11–27** | Core chain | Types, transactions, blocks, chain, mempool, miner + emission, node CLI, RPC, P2P, wallet send, explorer, pool, faucet. **P27 = deliberate consensus break**: the block hash preimage now commits the Merkle root, which is what makes SPV sound. *(Phase 10 was skipped by the operator.)* |
| **28–37** | Consolidation | Difficulty, indexes, persistence, peer scoring/bans, gossip, RPC/explorer expansion *(reconstructed from artifacts)* |
| **38–43** | VeltrisHash | Spec (frozen) → reference implementation + 9 frozen vectors → benchmark → optimize (bit-identical) → **devnet switched to VeltrisHash** → devnet params tuned. **Testnet/mainnet deliberately left on SHA-256** |
| **44–48** | Tooling | Stress generator; GPU miner architecture → CUDA prototype → **hardware validation** (bit-exact vs CPU); distributed net-sim harness |
| **49–50** | Public testnet prep | Packaging + operational hardening; testnet launch RC; version 0.1.37 |
| **51–53** | Assurance | Adversarial audit + attack-sim (**found and fixed P51-01: unbounded P2P line read**); fuzzing + property tests (**found and fixed P52-01: unbounded HTTP body read**); performance profiling (**~35× mining template, ~3× mempool insert**) |
| **54–58** | Durability | Soak + crash recovery; storage v2 design → implementation → **10 correctness fixes + fault injection** → dedicated v2 soak + readiness gate |
| **59–60** | Ecosystem | `/metrics`, bootstrap diagnostics, faucet hardening, deployment bundles; GitHub public-repo preparation |
| **61–67** | Private beta | Beta network profile + cross-network isolation tests; seed infrastructure; coordinator tooling; tester onboarding; RC prep; **real CUDA mining validated on a live beta node** |
| **68–71** | Beta hardening & UX | **M-1 fixed** (bounded inbound connections); RC2; **new-user launcher** (`veltris` start/status/doctor); RC3 |
| **72–78** | Readiness & assurance | Contributor readiness; DevEx; public-testnet operations docs; independent-validation kit; **core code audit**; **consensus lockdown (+14 tests)**; **adversarial robustness (+9 tests)** |
| **79** | Governance | This phase — decisions, debt, criteria, and this review |

## Completed objectives

**Chain and consensus.** A working PoW chain with account-model transactions,
Ed25519 signatures, nonce replay protection, supply cap enforcement, cumulative-work
fork choice with reorg, orphan handling, Merkle/SPV proofs, and four isolated
network profiles with proven cross-network rejection.

**Proof of work.** A complete memory-hard PoW (VeltrisHash v1) — specified, frozen
by test vectors, reference-implemented, optimized without changing outputs, and
**GPU-accelerated with bit-exact CPU parity**. Live on devnet and beta.

**Storage.** Two formats with a migration path: v1 (simple, legacy) and v2
(append-only, CRC-protected, crash-safe, single-writer-locked, index-rebuildable),
plus a fault-injection suite covering torn tails, interior corruption, deleted
metadata, and forced-kill recovery.

**Assurance.** 423 tests across 23 suites; 14 fuzz targets; attack-sim with 7
adversarial scenarios; net-sim multi-node resilience; property tests; and — from
Phases 76–78 — a mapped consensus surface, a consensus regression lock, and an
adversarial-robustness suite. **Three real vulnerabilities were found and fixed by
this project's own audits** (P51-01, P52-01, M-1).

**Operability.** Health/readiness endpoints, Prometheus metrics, bootstrap
diagnostics, structured logging with secret redaction, a built-in explorer, a
one-command launcher with diagnostics, and full operator documentation.

**Release engineering.** Deterministic, version-consistent packaging with
per-binary checksums and a manifest; three beta release candidates packaged,
verified, and tagged.

## Deferred objectives (still open)

Every one of these is recorded in [Protocol-Governance.md](Protocol-Governance.md)
or [Technical-Debt.md](Technical-Debt.md):

| Item | First deferred | Why it keeps slipping |
|---|---|---|
| **Block-size / tx-count limit** | **P52** | Requires a consensus change; deferred to "a future coordinated upgrade" that has not happened. Re-raised at P77 (F-1) and P78 (AR-2) |
| **Block-timestamp bounds** | **P51** (as P51-02) | Same reason; rated LOW then, Medium now |
| **Mainnet PoW algorithm** | **P42** | Devnet was switched; testnet/mainnet "left for later" and never revisited |
| **Signature domain separation** | Security audit (L-2) | Would invalidate existing signatures |
| **Storage v2 as default** | **P58** | **Completed**; v2 is now the default and G-12 / M-18 certification is complete |
| **72-hour soak** | **P58** | **Completed**; Round 2 passed after 72.05 h with final convergence and zero crashes, recovery failures, or violations |
| **Linux validation** | **P49** | CI job exists; no maintainer has validated a real Linux deployment |
| **Real seed hosts / DNS** | **P49** | Placeholder configs since the first testnet packaging phase |
| **Faucet CAPTCHA** | **P50** | Abstraction built; no provider wired |
| **External security audit** | — | Never started |

**Pattern worth naming:** the longest-lived deferrals (block size, timestamps,
mainnet PoW) are all **consensus decisions**, and they persist precisely because
no fork-activation mechanism exists (G-14). The absence of a way to *ship* a
consensus change is what turned three specific deferrals into permanent ones.

## Removed / superseded objectives

| Item | Status |
|---|---|
| Phase 10 | **Skipped by the operator**; never reinstated, and nothing appears to depend on it |
| Original raw-txid block hash preimage | **Superseded at P27** by the Merkle-root commitment (deliberate consensus break; pre-P27 data directories are incompatible) |
| Storage v1 as the long-term format | **Superseded in practice** by v2; v2 is now the default and v1 remains available for legacy compatibility and rollback (S-1) |
| "Public testnet ~90% ready" (P50) | **Superseded.** That estimate predated the beta pivot; the current honest assessment is in [Public-Testnet-Scorecard.md](Public-Testnet-Scorecard.md), which is NO-GO on Operations |

## Outstanding objectives

1. **Open the public testnet** — blocked on real seeds, monitoring deployment, and
   the block-size decision.
2. **Complete the storage-v2 certification** and make it the default.
3. **Establish governance machinery** — fork activation, version negotiation, and
   an upgrade policy.
4. **Independent external audit.**
5. **Mainnet** — 31 mandatory criteria, all currently unmet
   ([Mainnet-Criteria.md](Mainnet-Criteria.md)).

## Duplicate and overlapping work

Identified during this review. **None is a defect**; all are candidates for
consolidation:

| Area | Overlap | Recommendation |
|---|---|---|
| **Adversarial testing** | `attack-sim` (7 scenarios), `src/fuzz.rs` (14 targets), `fuzz-smoke`, `tests/adversarial_robustness.rs`, plus per-module hostile-input tests | Keep all — they operate at different levels. But **document the division of labour**, because Phase 78 found the fuzz corpus wasn't running under `cargo test` at all, which is exactly the kind of gap overlap hides |
| **Triage documents** | `docs/BUG-TRIAGE.md` and `docs/Beta-Triage-Policy.md` cover severity and categories from different angles | Merge or make one an explicit pointer to the other |
| **Troubleshooting** | `Troubleshooting.md` (broad) vs `Node-Troubleshooting.md` (storage deep-dive) | Intentional split; keep, but the naming invites confusion |
| **Readiness reports** | `PRIVATE-BETA-READINESS.md` (root), `RC-STATUS-REPORT.md`, `Release-Candidate-Report.md`, `docs/Private-Beta-Readiness.md`, `docs/Public-Testnet-Scorecard.md` | Several are point-in-time snapshots now partly stale — **archive** rather than maintain |
| **Checklists** | `Public-Testnet-Launch-Checklist.md` (gates) vs `Public-Testnet-Checklist.md` (go/no-go) | Deliberately complementary and cross-linked; keep |
| **Soak harnesses** | `soak` binary, `net-sim`, `stress` | Distinct purposes; keep |

## Documentation overlap

`docs/` holds roughly **90 files**. That is a lot for one project, and it grew
because most phases added documentation without retiring any. Consequences:

- Some pages are point-in-time reports rather than living documentation.
- A reader can land on a stale snapshot instead of the current guide.
- The canonical index (`docs/README.md`) is now the only reliable entry point.

## Recommended for archiving

Move to `docs/archive/` (preserve, stop maintaining) — **historical release notes
must be preserved regardless**:

| File | Reason |
|---|---|
| `RC-STATUS-REPORT.md` | Point-in-time RC snapshot, superseded |
| `Release-Candidate-Report.md` | Point-in-time; its "15 binaries" is already stale (now 16) |
| `PRIVATE-BETA-READINESS.md` (root) | Superseded by `docs/Private-Beta-Readiness.md` |
| `BETA-OPERATIONS-READY.md` | Phase-completion artifact |
| `LAUNCH-CHECKLIST.md` | Superseded by the two current testnet checklists |
| `docs/First-Private-Beta-Checklist.md`, `docs/First-Week-Beta-Plan.md`, `docs/Beta-Exercise-Plan.md` | Beta-window-specific; retain for the record |

**Keep in place, do not archive:** all `BETA-RC*-RELEASE-NOTES.md` and
`*-UPGRADE-NOTES.md` (historical release record), `TESTNET-RELEASE-NOTES.md`,
`SECURITY-AUDIT.md`, `KNOWN-LIMITATIONS.md`, and every specification document.

## Retrospective observations

**What worked well.**
- *Phase discipline* — build, verify, stop for approval — produced an unusually
  complete audit trail, and every phase's validation battery is reproducible.
- *Self-auditing* — the project found its own three real vulnerabilities before any
  outsider did, which is the strongest available signal about the process.
- *Dependency minimalism* (~10 direct deps) kept the auditable surface small.
- *Separating the hash preimage from serialization* (ADR-04) removed an entire
  class of consensus bugs, and Phase 77 was able to prove it.

**What to do differently.**
- **Consensus decisions were deferred rather than decided.** Three of them
  (block size, timestamps, mainnet PoW) have now been open since Phases 42–52. The
  root cause is structural: with no fork mechanism, deferral was always the path of
  least resistance.
- **Documentation accreted without pruning** — ~90 files, several stale.
- **Operational infrastructure lagged the software.** Seeds have been placeholders
  since P49; the software is far ahead of the deployment.
- **The certification soak was gated but never completed**, so a readiness gate the
  project set for itself has been open for ~20 phases.

**The single highest-leverage next action** is not code: it is establishing the
**fork-activation mechanism (G-14)**, because it converts three permanently-deferred
consensus decisions into shippable ones.
