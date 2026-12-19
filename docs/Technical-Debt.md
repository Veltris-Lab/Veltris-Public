# Technical Debt Register

Every known shortcut, gap, and deferred cleanup, by area. Compiled from the
Phase 76 [Core-Code-Audit](Core-Code-Audit.md), Phase 77
[Consensus-Lockdown-Report](Consensus-Lockdown-Report.md), Phase 78
[Adversarial-Robustness-Report](Adversarial-Robustness-Report.md),
[Known-Issues.md](Known-Issues.md), and [SECURITY-AUDIT.md](../SECURITY-AUDIT.md).

**Effort** is a rough engineering estimate: **S** ≤ 1 day · **M** ≤ 1 week ·
**L** > 1 week · **XL** multi-week / needs governance.

Items whose resolution is a **protocol decision** are cross-referenced to
[Protocol-Governance.md](Protocol-Governance.md) rather than duplicated here.

---

## Consensus

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| C-1 | ~~**No block-size / tx-count limit**~~ (G-02) — **block size resolved for the shipped stack**: the economic consensus limits a block's canonical serialized body to 1,000,000 bytes (`MAX_BLOCK_BODY_BYTES`), below `MAX_RECORD_BYTES` (32 MiB), so no v1/v2 storability divergence remains for a valid block; recorded as Mainnet-Criteria M-01. There is **no consensus transaction-count rule**; M-01's status records that none is needed, because M-01 asks for a size *and/or* count limit. Transaction counts are bounded only by policy (template and mempool caps) and, implicitly, by the size limit. In the legacy prototype chain the consensus rules are unscheduled; only a non-consensus operational size cap applies | Resolved (shipped stack) | — | — | — | — |
| C-2 | ~~**Mainnet PoW is SHA-256, not VeltrisHash**~~ (G-01) — **resolved**: G-01 decided VeltrisHash for mainnet (Phase 86A); the legacy SHA-256 mainnet configuration is retired and fails closed | Resolved | — | — | — | — |
| C-3 | ~~**No timestamp validation**~~ (M-2 / G-03) — **resolved for the shipped stack**: the frozen header pipeline enforces timestamps strictly above the median time past and defers far-future ones; recorded as Mainnet-Criteria M-02 (2026-10-02). The legacy prototype chain still does not enforce them | Resolved (shipped stack) | — | — | — | — |
| C-4 | **No fork-activation mechanism** (G-14) — every consensus fix is a flag-day | **Critical** | M + governance | High | Recommended | **YES** |
| C-5 | ~~Signature lacks chain-id domain separation~~ (L-2 / G-04) — **resolved for the shipped stack**: the economic consensus sighash commits the network's `chain_id` behind a versioned domain tag; recorded as Mainnet-Criteria M-06 by owner scope decision (2026-10-02). The legacy prototype's `Tx::signable_bytes` still lacks it, and was not changed | Resolved (shipped stack) | — | — | — | — |
| C-6 | Difficulty response never modelled; ±1/window may be too slow; `MAX_DIFFICULTY=12` ceiling (G-07) | High | M (simulation) | Medium | Model | **YES** |
| C-7 | Duplicated difficulty/spacing constants across `types.rs` and `network.rs` (F-5) — not conflicting, but invites error | Low | S | Low | No | No |
| C-8 | Coinbase maturity is exactly one block; no deeper maturity rule | Low | — (governance) | Low | No | Consider |
| C-9 | Unknown JSON fields silently ignored (F-3) — harmless because hashing ignores them | Low | S | Very low | No | No |

## Networking

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| N-1 | ~~**No connection *rate* limit**~~ (R-2 / G-11) — **resolved for the shipped stack**: every `veltris-node` listener admits connections through a global accept token bucket, on by default (64 burst, 32/s); recorded as Mainnet-Criteria M-15 (2026-10-02). The legacy prototype `node` was not re-examined | Resolved (shipped stack) | — | — | — | — |
| N-2 | **Strict protocol-version equality** blocks rolling upgrades (G-16). The legacy prototype's protocol v2 negotiates a supported range; the shipped `veltris-node` protocols (VFP1, VBP1, VTP1) still require identical versions and are frozen for Phase 127 (C-1). No rolling upgrade has been demonstrated on testnet (M-05). Corrected 2026-10-02: this row previously read "code resolved", which was true only of the legacy stack | High | not estimated (design + governance) | Medium | No (protocols frozen by Phase-127 C-1) | **YES** |
| N-3 | No transport encryption or peer authentication (ADR-07 tradeoff) | Medium | L | Low (privacy, not correctness) | No | Consider |
| N-4 | Peer list has no hard size cap (R-7) | Low | S | Low | No | Recommended |
| N-5 | Slowloris/slow-sender behavior relies on a 5 s IO timeout; not directly unit-tested | Low | S | Low | No | No |

## Storage

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| S-1 | **RESOLVED - Storage v2 certification complete** (MED-1 / G-12 / M-18). v2 is default; >=100k-block migration/rollback certification passed; Round 2 72-hour certification soak passed after 72.05 h | **Resolved** | Complete | Certification gate passed | No | No |
| S-2 | `MAX_RECORD_BYTES` (32 MiB) < `MAX_MESSAGE_BYTES` (64 MiB) → v1/v2 storability divergence | High | S (non-consensus) | Medium | **Recommended** | **YES** |
| S-3 | O(height) full revalidation on every startup (G-08) | Medium | L | Low now | No | Plan |
| S-4 | Fatal persistence path (`process::exit(70)`) has no automated test (AR-3) | Medium | M (process-level fault injection) | Low | No | Recommended |
| S-5 | Two storage code paths to maintain and test | Low | — | Low | No | No (resolves via S-1) |

## Wallet

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| W-1 | **No passphrase encryption** — the wallet file *is* the key (ADR-05) | High **for mainnet** | M | High with real value | No | **YES** |
| W-2 | No mnemonic / HD derivation — no human-transcribable backup | Medium | L | Medium | No | Recommended |
| W-3 | No key rotation or multi-sig | Low | XL | Low | No | Future |

## Mining

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| M-1 | Not Stratum-compatible — third-party pool software cannot connect | Medium | L | Low | No | Consider |
| M-2 | Template polling drives RPC handle churn (MED-2); mitigated by throttle + worker pool, not eliminated | Medium | M | Medium | Monitor | Recommended |
| M-3 | GPU miner validated on **two** NVIDIA cards only (RTX 3060 / 4060); no AMD/Intel backend | Low | XL | Low | No | No |
| M-4 | Signature verification is single-threaded per block (parallelizing needs a dep) | Low | M | Low | No | Consider |

## RPC

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| R-1 | ~~**No authentication on the spending endpoint**~~ (L-1 / G-09) — **resolved for the shipped stack**: `veltris-node` has no network spending endpoint; spending is a local request queue bounded by filesystem permissions; recorded as Mainnet-Criteria M-14 by owner scope decision (2026-10-02). **The legacy prototype's `POST /wallet/send` is still unauthenticated** and was not changed | Resolved (shipped stack) | — | — | — | — |
| R-2 | Read-only and spending endpoints share one listener | Medium | M | Medium | No | Recommended |
| R-3 | Not a standard RPC dialect (no JSON-RPC 2.0) — generic tooling doesn't apply | Low | L | Low | No | Consider |

## Explorer

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| E-1 | Reflects a single node's view; no cross-node reconciliation | Medium | L | Low | No | No |
| E-2 | Not hardened for public traffic — needs a caching read-only reverse proxy | Medium | S (ops) | Medium | **Yes if public** | N/A |
| E-3 | `/wallet` spending page shares the explorer server | Medium | M | High if exposed | Document | Recommended |
| E-4 | No search/autocomplete — exact-match lookups only | Low | M | None | No | No |

## Documentation

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| D-1 | **~90 files in `docs/`** with overlapping scope (several triage, readiness, and testnet-guide docs cover adjacent ground) | Medium | M | Low | Recommended | Recommended |
| D-2 | `docs/BUG-TRIAGE.md` vs `docs/Beta-Triage-Policy.md` overlap; `Troubleshooting.md` vs `Node-Troubleshooting.md` split | Low | S | Low | No | No |
| D-3 | Historical RC release notes use package-relative links that appear broken in the repo tree (intentional, but confusing) | Low | S | None | No | No |
| D-4 | Phase-era reports (`RC-STATUS-REPORT`, `Release-Candidate-Report`, `PRIVATE-BETA-READINESS`) are point-in-time and now partly stale | Low | S (archive) | Low | Recommended | Recommended |
| D-5 | The coinbase-maturity consensus rule is documented in code + Phase 77 docs but **not** in `Consensus.md` | Medium | S | Medium (maintainer error) | Recommended | **YES** |

## Testing

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| T-1 | **Windows-only validation.** Linux/Docker are provided but never maintainer-validated | **High** | M | High | **YES** | **YES** |
| T-2 | Integration tests share fixed devnet ports → intermittent contention; `--test-threads=1` is the de facto workaround | Medium | M | Medium (masks regressions) | Recommended | Recommended |
| T-3 | No continuous `cargo-fuzz`; fuzzing is a fixed-budget smoke run | Medium | S (ops) | Medium | Recommended | **Recommended** |
| T-4 | Thin unit coverage in `metrics.rs` (2), `bootstrap.rs` (4), `fuzz.rs` (2) | Low | S | Low | No | No |
| T-5 | No mutation testing — test *quality* is unmeasured | Low | M | Low | No | Consider |
| T-6 | No process-level fault injection (kill-during-append, disk-full, read-only FS at OS level) | Medium | L | Medium | No | Recommended |
| T-7 | **RESOLVED - 72-hour certification soak completed**. Round 2 passed after 72.05 h with final convergence and zero crashes, recovery failures, or violations | **Resolved** | Complete | Certification gate passed | No | No |

## Operations

| # | Description | Priority | Effort | Risk | Pre-testnet? | Pre-mainnet? |
|---|---|---|---|---|---|---|
| O-1 | **No real independent seed hosts, externally reachable seed addresses, or published, authenticated address seed list** — configs are placeholders | **Critical** | M | High | **YES** | **YES** |
| O-2 | **No independent external security audit** | **Critical** | XL | High | Recommended | **YES** |
| O-3 | Builds are toolchain-pinned, **not bit-for-bit reproducible** (MSVC linker embeds timestamps) | Medium | L | Medium | No | Recommended |
| O-4 | No published release binaries. Windows and Linux bundles can be built and checked locally (Linux: `scripts/package-testnet.sh`, 2026-09-28), but none is published or signed | High | M | High | **YES** | **YES** |
| O-5 | No public explorer or faucet instance deployed | Medium | M | Low | Recommended | N/A |
| O-6 | No monitoring/alerting stack stood up against live seeds (docs exist, deployment doesn't) | High | M | Medium | **YES** | **YES** |
| O-7 | Faucet CAPTCHA abstracted but not wired (L-3 / G-10) | High | S | Medium | **YES if faucet offered** | N/A |
| O-8 | No orphan/reorg metric (Phase 76 A-3) | Low | S | Low | No | Recommended |
| O-9 | No bug bounty program | Medium | M | Medium | No | Recommended |

---

## Debt summary

| Area | Critical | High | Medium | Low |
|---|---|---|---|---|
| Consensus | 3 | 3 | 0 | 3 |
| Networking | 0 | 2 | 1 | 2 |
| Storage | 1 | 1 | 2 | 1 |
| Wallet | 0 | 1 | 1 | 1 |
| Mining | 0 | 0 | 2 | 2 |
| RPC | 0 | 1 | 1 | 1 |
| Explorer | 0 | 0 | 3 | 1 |
| Documentation | 0 | 0 | 2 | 3 |
| Testing | 0 | 2 | 3 | 2 |
| Operations | 2 | 3 | 3 | 1 |
| **Total** | **6** | **13** | **18** | **17** |

### The six Critical items

1. **C-1** — block-size / tx-count limit (governance)
2. **C-2** — mainnet PoW algorithm (governance; free before genesis)
3. **C-4** — fork-activation mechanism (governance; blocks every other fix)
5. **O-1** — real seed infrastructure
6. **O-2** — independent external security audit

Three are **governance decisions**, three are **execution**. None require new
feature work; the two cheapest (C-2, C-5) are *free before mainnet genesis and
expensive afterwards*.

