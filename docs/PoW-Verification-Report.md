# PoW Verification Report

What was **actually executed** versus what was **only inspected**, for VeltrisHash
determinism and miner/validator equivalence.

**Environment:** Windows 11 x86-64, Rust edition 2024, working tree at HEAD
`749859e` + uncommitted Phases 75–79. NVIDIA RTX 4060 present.

> **CUDA status — read this first.** `nvcc` **fails to compile**
> `cuda/veltrishash.cu` in this environment (`build.rs` reports
> *"nvcc failed to compile cuda/veltrishash.cu (exit code 1); falling back to the
> CPU backend for gpu-miner"*). `gpu-miner` therefore runs its **CPU fallback**
> even though a GPU is physically installed. **No CUDA code was executed. No CUDA
> claim in this report is made from execution.**

---

## Executed — VeltrisHash core (14/14 passed, 52.40 s)

`cargo test --lib veltrishash:: -- --test-threads=1`

| Test | What it establishes | Result |
|---|---|---|
| `every_published_test_vector_matches` | All **12 frozen known-answer vectors** reproduce exactly | **PASS** |
| `deterministic_same_input_same_output` | Same input → same digest | **PASS** |
| `identical_output_across_repeated_runs` | Repeated hashing is stable | **PASS** |
| `seed_derivation_is_little_endian_and_ordered` | **Endianness is explicit**, not host-dependent | **PASS** |
| `aes_ni_matches_software` | **AES-NI and portable software paths agree** | **PASS** |
| `software_and_hardware_paths_agree_on_every_vector` | Both CPU paths agree on *every* vector | **PASS** |
| `fallback_path_still_works` | Portable path works without CPU features | **PASS** |
| `cross_network_magic_separates_domains` | Network magic domain-separates the hash | **PASS** |
| `one_bit_input_changes_change_the_output` | Avalanche behavior | **PASS** |
| `scratchpad_is_read_modify_written` | Memory-hardness is real, not simulated | **PASS** |
| `hardware_scratchpad_sizes_all_run` | 8/16/32 MiB all execute | **PASS** |
| `digest_is_thirty_two_bytes_and_not_trivial` | Output shape | **PASS** |
| `benchmark_helper_reports_sane_numbers`, `threaded_benchmark_accounts_for_per_thread_memory` | Benchmark accounting | **PASS** |

**Boundary nonce values:** covered by frozen vectors `v1-devnet-8MiB-r1024-nonce0`
and `v1-devnet-8MiB-r1024-nonceMAX` (executed as part of the vector test).

## Executed — miner backend (12/12 passed, 20.45 s)

`cargo test --bin gpu-miner -- --test-threads=1`

| Test | Result | **Important caveat** |
|---|---|---|
| `all_frozen_vectors_match_backend` | **PASS** | Backend was the **CPU fallback**, not CUDA |
| `gpu_vs_cpu_equivalence_across_param_sizes` | **PASS** | **Compared the CPU fallback against the CPU reference — this did NOT test CUDA** |
| `cuda_unavailable_falls_back_to_cpu` | **PASS** | Correctly detected the absent toolkit |
| `cpu_reverification_rejects_wrong_gpu_digest` | **PASS** | A wrong backend digest is caught before submission |
| `job_matches_block_pow_hash` | **PASS** | **Miner and validator agree** on the PoW hash for a job |
| `mines_devnet_block_against_live_rpc` | **PASS** | End-to-end mine + node acceptance (devnet, VeltrisHash) |
| `submits_pool_share_to_mock_pool` | **PASS** | Pool path |
| `insufficient_vram_is_rejected`, `nonce_partitioning_is_disjoint`, `stale_template_is_detected`, `stale_template_poll_is_rate_limited`, `parse_flags_defaults_and_overrides` | **PASS** | Operational correctness |

## NOT executed

| Item | Why | Status |
|---|---|---|
| **`cuda_backend_matches_cpu_and_frozen`** | **Compiled out** — the test is gated on the CUDA backend being built. It did not appear in the 12 tests that ran | **NOT RUN** |
| **CUDA ↔ CPU bit-exact equivalence** | No CUDA toolkit at build time | **NOT VERIFIED HERE** |
| **Non-x86-64 determinism** (ARM, big-endian) | No such hardware available | **NOT VERIFIED — EVER** |
| **Linux determinism** | Not available in this environment | **NOT VERIFIED** |
| **Mainnet-parameter vectors** | Mainnet parameters are undecided | **N/A until chosen** |

**I did not fake, simulate, or infer any CUDA result.**

## Inspected (read, not executed)

- **Single validation implementation.** Every path funnels through
  `Block::validate_with_pow(network.pow_algorithm())` → `pow_hash` →
  `veltris_hash`. No second implementation exists.
- **Algorithm identifier mapping.** `PowAlgorithm::name()` → `"sha256"` /
  `"veltrishash"` (`network.rs:105–110`).
- **Network→algorithm mapping.** `network.rs:218–235`; asserted by
  `network.rs::mainnet_and_testnet_consensus_parameters_unchanged` and
  `types.rs::testnet_and_mainnet_still_use_legacy_sha256` (both executed as part of
  the full 423-test suite).
- **Serialization independence.** `compute_hash`/`pow_hash` build a manual
  pipe-delimited preimage; JSON field order cannot affect a PoW hash
  (established Phase 77, re-read here).
- **Malformed input handling.** Fuzz target `veltrishash_input` plus Phase 78's
  hostile-payload sweep — both executed in the full suite, no panics.

## Coverage assessment against the phase brief

| Requested | Status |
|---|---|
| CPU known-answer vectors | ✅ **Executed** — 12 vectors |
| CUDA vs CPU equivalence | ⚠️ **Test exists, not executable here** |
| Repeated hashing determinism | ✅ Executed |
| Boundary nonce values | ✅ Executed (nonce0, nonceMAX vectors) |
| Malformed input handling | ✅ Executed (fuzz target + hostile sweep) |
| Algorithm identifier mapping | ✅ Inspected; behavior covered indirectly |
| Network→algorithm mapping | ✅ Executed (2 tests) |
| Validator/miner agreement | ✅ Executed (`job_matches_block_pow_hash`, live devnet mine) |
| Serialization independence | ✅ Inspected + Phase 77 tests |
| Supported-platform assumptions | ⚠️ **x86-64 Windows only** |
| Endianness assumptions | ✅ Executed (`seed_derivation_is_little_endian_and_ordered`) |

**No new tests were added.** Coverage for every executable item already exists; the
two gaps (CUDA execution, non-x86-64) are **environmental**, and adding tests would
not close them. Writing a test that cannot run here — or that passes against the
CPU fallback while appearing to validate CUDA — would be worse than the gap.

## Stop-condition check

| Stop condition | Result |
|---|---|
| CPU and GPU VeltrisHash disagreement | **Not observed** — but also **not testable here**. Unresolved, not cleared |
| Architecture-dependent PoW output | **Not observed on x86-64.** Untested elsewhere |
| Miner/validator algorithm mismatch | **Not observed** — structurally impossible (single source) and test-confirmed |
| Mainnet config differing from documentation | **No discrepancy** — code confirms SHA-256, matching Phase 79 |

**No stop condition triggered.** Two items remain **unresolved rather than cleared**
and are recorded as blockers in [Mainnet-PoW-Decision.md](Mainnet-PoW-Decision.md).

## Required before adopting VeltrisHash for mainnet

1. Build with CUDA (`nvcc` + MSVC env) and execute
   `cuda_backend_matches_cpu_and_frozen` and
   `gpu_vs_cpu_equivalence_across_param_sizes` **against the real CUDA backend**.
2. Execute the veltrishash suite on **Linux x86-64** at minimum; ARM if reachable.
3. Generate and freeze **vectors at the chosen mainnet parameters**.
4. Benchmark validation cost at mainnet parameters (DoS budget).

Until (1) and (2) are done, the claim "VeltrisHash is deterministic across
supported platforms" is **supported for x86-64 Windows only**.
