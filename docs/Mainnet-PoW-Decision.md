# Mainnet Proof-of-Work Decision

Analysis of which PoW algorithm Veltris mainnet should use. **This document does
not implement anything** — it is decision input for
[GOVERNANCE.md](../GOVERNANCE.md).

**Verified starting position** ([Network-Consensus-Configuration.md](Network-Consensus-Configuration.md)):
mainnet is configured for **SHA-256** (`network.rs:233`); VeltrisHash runs on
devnet and beta only.

---

## Options

- **Option A — SHA-256** (current configuration)
- **Option B — VeltrisHash** (memory-hard; already implemented and live on two networks)
- **Option C — staged transition** (launch on SHA-256, fork to VeltrisHash later)

## Comparison

| Dimension | A — SHA-256 | B — VeltrisHash | C — Staged |
|---|---|---|---|
| **Security model** | Mature, universally understood | Same Nakamoto model; hash function is young and unaudited externally | Inherits A's launch risk plus fork risk |
| **ASIC resistance** | **None.** Commodity ASICs exist today | Memory-hard by design; measured H/s halves as scratchpad doubles — bandwidth-bound, hostile to cheap ASICs | Temporary none → later yes |
| **CPU accessibility** | Poor — CPUs are ~10⁶× behind ASICs | **Good** — designed for it; integer-only, no AVX/FP requirement | Poor then good |
| **GPU accessibility** | Poor vs ASICs | Good — CUDA backend exists and is bit-exact with CPU | Poor then good |
| **Botnet risk** | Low (CPUs are irrelevant) | **Higher** — CPU-mineable coins are attractive to botnets. An honest cost of B | Shifts over time |
| **Rental-hash availability** | **High and immediate** — SHA-256 hashpower is rentable by the terahash | **Low** — no rental market for a novel memory-hard function | High at launch (the vulnerable period) |
| **51% attack economics** | **Very poor for a new chain.** Veltris would be a rounding error next to Bitcoin's hashrate; an attack is cheap rented capacity | Attacker must build/acquire purpose-specific capacity; no idle market to point at the chain | **Worst case** — the chain is most vulnerable exactly when it is youngest |
| **Pool compatibility** | Any SHA-256 pool software works | Requires the bundled `pool` (no Stratum) | Both, sequentially |
| **Implementation maturity** | Trivial, standard library | Spec frozen (rev. 2), reference impl, **12 frozen vectors**, CPU AES-NI + software paths agree, CUDA parity historically validated, live on devnet + beta | — |
| **Cross-platform determinism** | Trivially deterministic | Integer-only, explicit little-endian seed derivation, no FP — tested (see below) | — |
| **Performance (validation)** | ~µs per hash | Memory-bound; measured ~11 µs at 8 KiB devnet params, ~11.5 ms at 8 MiB | — |
| **Memory requirements** | Negligible | Scratchpad per in-flight hash (8 KiB devnet / 64 KiB beta / 16 MiB reference). **A mainnet parameter choice is required** | — |
| **DoS considerations** | Cheap to verify → cheap to spam invalid blocks | **Verification is deliberately expensive** — an invalid-block flood costs the victim more. Mitigated by peer scoring/bans, but real | — |
| **Auditability** | Universally reviewed | **Not externally audited.** Reviewed only in-project | — |
| **Miner distribution** | Concentrates in ASIC ownership | Broader early distribution (CPU/GPU) — aligns with the fair-launch stance | Concentrated first |
| **Centralization pressure** | **High** | Lower | High at the worst time |
| **Operational complexity** | Lowest | Parameter tuning; VRAM sizing; GPU support burden | Highest — two regimes plus a flag-day |
| **Test coverage** | Implicit | 14 unit tests + 12 frozen vectors + fuzz target + live devnet/beta mining | — |
| **Launch risk** | Low technical / **high economic** | Moderate technical / lower economic | **Highest overall** |
| **Long-term governance burden** | Guaranteed future fork if resistance is ever wanted | None after genesis | Guaranteed fork, at the worst moment |

## Verification questions from the phase brief

**Does VeltrisHash produce identical results across supported architectures?**
Partially verified. Executed here: `seed_derivation_is_little_endian_and_ordered`
(explicit endianness), `aes_ni_matches_software` and
`software_and_hardware_paths_agree_on_every_vector` (the AES-NI and portable CPU
paths agree on every frozen vector), `identical_output_across_repeated_runs`, and
all 12 frozen vectors. **Only x86-64 Windows was exercised.** No ARM, no big-endian,
no Linux run. See [PoW-Verification-Report.md](PoW-Verification-Report.md).

**Do CPU and CUDA implementations agree?**
**Not verifiable in this environment.** `nvcc` fails to compile
`cuda/veltrishash.cu` here, so `gpu-miner` runs the **CPU fallback** despite an
RTX 4060 being present. Project records report bit-exact CUDA parity on RTX 4060
(CUDA 13.3) and RTX 3060, and the tests exist
(`cuda_backend_matches_cpu_and_frozen`, `gpu_vs_cpu_equivalence_across_param_sizes`)
— but **I did not execute them and do not claim them.**

**Do all validation paths use the same implementation?**
**Yes — verified.** Every path funnels through
`Block::validate_with_pow(network.pow_algorithm())` → `pow_hash` → `veltris_hash`.
Live acceptance, `submit_block`, batch apply, startup replay, and v2 cold load all
use it. There is no second implementation.

**Do mining and validation interpret the identifier identically?**
**Yes — structurally.** Both read `network.pow_algorithm()`; a block cannot declare
its own algorithm. Miners fetch templates from the node and the node re-validates
every submission.

**Can old SHA-256 paths accidentally remain enabled on mainnet?**
**Today, SHA-256 on mainnet is not accidental — it is the explicit configuration**
(`network.rs:233`), pinned by two tests. The real risk is the inverse: **switching
mainnet to VeltrisHash requires updating `network.rs:233` and the two tests that
assert SHA-256.** Those tests are the governance tripwire. A partial change (code
without config, or one network but not another) would be caught by
`mainnet_and_testnet_consensus_parameters_unchanged` and
`testnet_and_mainnet_still_use_legacy_sha256`.

## Recommendation

**Option B — VeltrisHash for mainnet — decided before genesis.**

Reasoning:

1. **The economic argument dominates the technical one.** A brand-new SHA-256 chain
   competes for rentable hashpower against Bitcoin. The 51% cost is whatever an
   attacker pays NiceHash for an afternoon. VeltrisHash has no rental market, so an
   attacker must actually build capacity.
2. **It is the project's stated purpose.** VeltrisHash exists specifically to
   resist ASIC centralization; shipping mainnet on SHA-256 forfeits the reason it
   was built.
3. **It is free now.** Pre-genesis this is a constant change plus test updates.
   Post-genesis it is a flag-day fork invalidating every miner's setup.
4. **Option C is the worst of both** — it guarantees the disruption of B while
   accepting the vulnerability of A during the chain's most fragile period.

**Honest costs of B**, which should be accepted explicitly, not glossed:
botnet attractiveness; no external audit of the hash; more expensive block
verification (a DoS consideration); no Stratum/pool ecosystem; ongoing GPU support
burden.

**Confidence: Medium-High.** High on the economics and on implementation maturity
within this project. Held back from High by two real gaps: **no external
cryptographic audit of VeltrisHash**, and **no cross-architecture verification
beyond x86-64 Windows**.

## Unresolved evidence (must close before adoption)

1. **CUDA parity not re-verified** in a working CUDA environment.
2. **No non-x86-64 verification** — ARM/Linux determinism is assumed, not shown.
3. **No external cryptographic review** of VeltrisHash.
4. **Mainnet parameters not chosen** — scratchpad size and iteration count for
   mainnet are undecided (devnet 8 KiB/16, beta 64 KiB/32, reference 16 MiB). This
   is a separate sub-decision with real consequences for verification cost and
   memory footprint.
5. **No sustained mainnet-parameter mining data** — beta uses 64 KiB, far below a
   plausible mainnet setting.

## Tests required before adoption

| # | Test | Status |
|---|---|---|
| 1 | CUDA vs CPU bit-exact across all frozen vectors and param sizes | **Exists; must be executed on CUDA hardware** |
| 2 | Determinism on a second architecture (Linux x86-64 minimum; ARM preferred) | **Missing** |
| 3 | Frozen vectors at the chosen **mainnet** parameters | **Missing** (vectors cover devnet-class sizes) |
| 4 | Network→algorithm mapping asserts mainnet == VeltrisHash | Exists inverted — must be updated as part of the change |
| 5 | Multi-day live mining at mainnet parameters on a testnet | **Missing** |
| 6 | Validation-cost benchmark at mainnet parameters (DoS budget) | **Missing** |

## Exact files that would change

| File | Change |
|---|---|
| `src/network.rs` | `pow_algorithm()`: move `Network::Mainnet` from the `Sha256` arm to a `Veltrishash{..}` arm; add `MAINNET_VELTRISHASH_SCRATCHPAD_BYTES` / `_ITERATIONS` |
| `src/network.rs` (tests) | `mainnet_and_testnet_consensus_parameters_unchanged` must be split — testnet stays SHA-256, mainnet asserts VeltrisHash |
| `src/types.rs` (tests) | `testnet_and_mainnet_still_use_legacy_sha256` renamed/split |
| `src/package.rs` | Manifest `pow_algorithm`/`pow_params` for mainnet (generated, but verify) |
| `docs/Networks.md`, `docs/Consensus.md`, `README.md` | Update the mainnet row |

**No block, transaction, wallet, or storage format changes.** The change is a
constant in a `const fn` plus documentation and tests.

## Free before genesis?

**Yes — entirely.** Mainnet has never run; no block, wallet, or data directory
exists on it. Changing the constant costs a recompile.

## Consequences of changing after genesis

A flag-day hard fork: every miner's hardware and software becomes useless at the
activation height; all mining must re-tool simultaneously; the chain is vulnerable
during the transition; and it requires the fork-activation mechanism that
**does not yet exist** ([Fork-Activation-Design.md](Fork-Activation-Design.md)).
This is the single most expensive change in this document.

## Decision status

**NOT DECIDED — awaiting governance approval.** No code has been changed. See
[Pre-Genesis-Implementation-Plans.md](Pre-Genesis-Implementation-Plans.md) for the
implementation plan, to be executed only on explicit approval.
