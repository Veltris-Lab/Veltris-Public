# CUDA/GPU verification, 2026-12-14

Run under the Cycle 28 GPU decision, on this host, at commit `d25cf65`
(`src/`, `Cargo.toml` and `Cargo.lock` unchanged since). **No mining on the
public testnet, and no consensus, difficulty or mining algorithm was changed:
`git diff` over `src/` for this work is empty.**

## The environment, and why it was not working before

| | |
|---|---|
| GPU | NVIDIA GeForce RTX 4060, 8188 MiB, driver 610.88 |
| CUDA | 13.3, V13.3.73, `C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13.3` |
| Host compiler | MSVC 14.44.35207, via `vcvars64.bat` |

Nothing was missing. `nvcc` on Windows needs MSVC's `cl.exe` **on PATH**, and
it is not there in a normal shell — it is at
`...\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\cl.exe`. `build.rs` already
prints this exact fix, so the 11 empty targets were a documented environment
condition rather than a discovery. With `vcvars64.bat` applied, `where cl`
resolves and the kernel compiles.

`VELTRIS_REQUIRE_CUDA=1` was set, which makes a missing CUDA backend a build
error rather than a silent CPU fallback. The build emitted
`CUDA toolkit found — gpu-miner built with the CUDA GPU backend.` and **zero**
fallback warnings, so `cfg(cuda)` really was active: the targets below are not
reporting success while compiled out.

## What ran

Debug, the 12 GPU targets:

**15 passed, 0 failed, 6 ignored, across 12 targets. EXIT=0.**

| target | passed | ignored |
|---|---|---|
| `economic_gpu_16mib_batch` | 1 | 0 |
| `economic_gpu_batch` | 2 | 3 |
| `economic_gpu_correctness` | 3 | 0 |
| `economic_gpu_edge_cases` | 2 | 0 |
| `economic_gpu_full_batch` | 1 | 0 |
| `economic_gpu_full_benchmark` | 0 | 1 |
| `economic_gpu_full_params` | 1 | 0 |
| `economic_gpu_grind` | 2 | 1 |
| `economic_gpu_header` | 1 | 0 |
| `economic_gpu_nonce` | 1 | 0 |
| `economic_gpu_reference` | 1 | 0 |
| `economic_gpu_throughput` | 0 | 1 |

All six ignored are `#[ignore = "performance benchmark"]`. Since zero-test
targets must not be reported as coverage, they were then run explicitly in
release with `--ignored --nocapture --test-threads=1`: **6 passed, 0 failed,
4 targets, EXIT=0.** So every one of the 12 targets executed, and 21 of 21
tests passed in total.

## CPU/GPU hash consistency

The point of the correctness targets, and all of them passed:

* `economic_cuda_matches_cpu` — "Economic CUDA hash matches Rust CPU consensus!"
* `gpu_nonce_validation_matches_cpu` — acceptance **and** rejection match, so
  the GPU does not merely agree on hashes it likes
* `economic_header_gpu_matches_consensus` — through the canonical header
* `partial_blake3_chunks_match_cpu`
* `thirty_two_mib_scratchpad_matches_cpu` — at the full 32 MiB scratchpad
* `reused_context_with_smaller_later_batches_matches_cpu` — a reused GPU
  context with shrinking batches still matches, which is the state-leak case

## Throughput, and a result worth noticing

| parameters | CPU 1 thread | CPU 16 threads | GPU (reused ctx) | GPU vs 16 threads |
|---|---|---|---|---|
| 256 KiB / 4096 it (public testnet) | 3,100 H/s | 26,651 H/s | 13,152 H/s | **0.49×** |
| 8 MiB / 2^19 it | 33.4 H/s | 94.5 H/s | 67.4 H/s | **0.71×** |
| 16 MiB / 2^19 it (full) | 18.7 H/s | 71.6 H/s | 28.5 H/s | **0.40×** |

**An RTX 4060 is slower than this machine's 16 CPU threads at every parameter
set, and the gap widens as the scratchpad grows.** The GPU beats a single CPU
thread by 4.24× at testnet parameters and only 1.53× at full parameters.

That is the memory-hard design working rather than a defect: VeltrisHash's
scratchpad is sized to deny a GPU its parallelism advantage, and at 16 MiB a
4060's 8 GiB of VRAM holds few enough concurrent lanes that the batch collapses
to 16. It should not be read as "GPU mining is pointless" — a different card,
and the release rather than debug build of the miner itself, would move these
numbers. It is one card on one host.

## What this does not establish

* Not a release, not an authorization to mine, and nothing about the public
  testnet, which stays dormant.
* Not independent verification: one GPU, one host, one operator.
* The 11 targets are `#![cfg(cuda)]`, so they will report **zero tests** again
  on any machine without the toolkit and on every GitHub-hosted runner.
  `ci.yml` says so and leaves the GPU job commented out for a self-hosted
  runner. Zero is to be reported as zero.
