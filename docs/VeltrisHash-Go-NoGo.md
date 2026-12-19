# VeltrisHash — Go / No-Go

Final technical audit before any governance decision to adopt VeltrisHash as the
mainnet proof of work. Produced by Phase 83 Task 7.

> **This is a recommendation. Nothing was activated.** Mainnet and testnet are
> still configured for SHA-256, pinned by a test
> (`pow_consistency::mainnet_pow_selection_is_unchanged`).

## Recommendation

### **A — technically ready before genesis**, conditional on three items below.

No stop condition was triggered. No consensus defect was found. The three
conditions are verification and decision items, not defects, and none requires
changing VeltrisHash itself.

## What this phase established

### CUDA parity is now PROVEN on real hardware

This is the headline change from the Phase 80 report, which recorded CUDA
verification as an open gate.

Phase 80 concluded "nvcc failed to compile cuda/veltrishash.cu". **That was an
environment problem, not a kernel defect.** The actual error, reproduced
directly this phase:

```
nvcc fatal : Cannot find compiler 'cl.exe' in PATH
```

`nvcc` on Windows needs MSVC's host compiler on `PATH`. With
`.../VC/Tools/MSVC/14.44.35207/bin/Hostx64/x64` added, the kernel compiles
cleanly (exit 0), and `gpu-miner` builds with the CUDA backend.

On an **RTX 4060**:

```
9 passed, 0 failed
all vectors match: backend reproduces VeltrisHash bit-for-bit.
```

and the previously compiled-out test now runs:

```
test tests::cuda_backend_matches_cpu_and_frozen ... ok
13 passed; 0 failed
```

**CPU and GPU agree bit-for-bit** across all 9 frozen vectors, covering three
scratchpad sizes, nonce 0 / 1 / `u64::MAX`, three network magics, and a
Merkle-flip case. Benchmarks ran with `rejected GPU results: 0 | CPU
verification failures: 0`.

### Single consensus hash path — verified

`Block::pow_hash(algo)` is the only consensus dispatch. Both algorithms consume
the same six committed fields and share one difficulty rule and one work
function. No algorithm-specific difficulty maths exists. See
[PoW-Inventory.md](PoW-Inventory.md).

### Field coverage and domain separation — tested

New tests prove that height, prev_hash, timestamp, nonce, **difficulty** and the
transaction Merkle root each change the digest under **both** algorithms; that
the two algorithms never agree on a block; that network magic separates
VeltrisHash domains across all four networks; and that a block mined under one
algorithm fails validation under the other.

That last one matters: an accidental algorithm fallback produces an obviously
invalid block, not a silently accepted one.

### Algorithm selection cannot be misconfigured

`Network::pow_algorithm()` is a `const fn` match on the network — compile-time,
not runtime. No flag, config key or environment variable can change a network's
PoW. `PowAlgorithm::default()` exists but has **no call sites** in selection
(verified), so the SHA-256 default cannot leak in.

### Defence in depth on the GPU path

`verify_and_build` recomputes the digest with the node's own `pow_hash` before
submitting. A GPU/CPU divergence costs work and increments a counter; it cannot
produce an accepted block.

### Memory hardness works — measured

At the 32 MiB tier, a whole RTX 4060 achieves **69 H/s** against **25.08 H/s**
for one CPU core: a **2.75× GPU advantage** for an entire mid-range GPU. VRAM
capacity, not shader throughput, is the limit (188 contexts in 6 GiB). See
[PoW-Benchmarks.md](PoW-Benchmarks.md).

## Remaining technical risks

| # | Risk | Severity | Notes |
|---|---|---|---|
| R-1 | **Difficulty granularity is 16× per step.** At 14.71 H/s/core there is no expressible setting between ~17 s and ~4.6 min block times | **Medium** | Pre-existing property of the difficulty encoding (**G-07**), but VeltrisHash's low hash rate makes it acute. Decide with G-07, not after |
| R-2 | The GPU miner **duplicates** the VeltrisHash input derivation instead of calling the node's | **Low** | Pinned by `job_matches_block_pow_hash`, which explicitly guards against drift. Recommended cleanup: make the derivation shared |
| R-3 | Parity proven on **one** GPU (RTX 4060, Ada, CUDA 13.3) | **Medium** | Bit-exactness is unlikely to vary across NVIDIA architectures for integer-only code, but it is not proven. No AMD/OpenCL backend exists at all |
| R-4 | Parity proven on **one** CPU architecture (x86-64, Windows) | **Low–Medium** | The hash is integer-only with no floating point, so endianness is the only real hazard and all packing is explicit little-endian. ARM/Linux unverified |
| R-5 | Windows CUDA builds **silently fall back to CPU** when `cl.exe` is absent | **Low** | Exactly what misled Phase 80 for a whole phase. It is a `cargo:warning`, easily lost in build output |
| R-6 | Mainnet VeltrisHash **parameters are not chosen** | **Medium** | Devnet is 8 KiB/16, beta 64 KiB/32; neither is a mainnet proposal. Benchmarks argue for the largest scratchpad the network tolerates |

## Remaining verification gaps

Stated as gaps, not failures — none is known to be broken.

1. **Multi-GPU-vendor parity.** One NVIDIA card tested. No AMD, no Intel, no
   OpenCL backend exists.
2. **Cross-platform CPU parity.** Linux, macOS and ARM64 unverified. The Unix
   build was compile-checked in Phase 82C but never executed.
3. **Sustained GPU soak.** Verification and short benchmarks only; no long run
   under thermal load, where a marginal card would show silent corruption. The
   CPU re-verification makes this safe rather than dangerous, but the *rate*
   is unmeasured.
4. **No independent third-party review** of the VeltrisHash construction. The
   design is documented (`docs/VeltrisHash-v1.md`) but has not been reviewed by
   an outside cryptographer.
5. **No ASIC-resistance claim is verifiable.** Memory hardness raises the cost;
   it does not prevent dedicated hardware.

## The three conditions on "Go"

1. **Choose mainnet parameters** (scratchpad size and iteration count) using the
   benchmark data, and freeze them with test vectors before genesis.
2. **Resolve G-07 (difficulty rule) in the same decision.** Adopting VeltrisHash
   without addressing 16× difficulty granularity means committing to coarse,
   oscillating block times at genesis — the one thing that cannot be fixed later
   without a fork.
3. **Verify parity on at least one Linux host and one non-Ada NVIDIA GPU.**
   Cheap, and it converts R-3 and R-4 from assumptions into evidence.

## Why not B or C

**B (needs more verification)** was the correct answer before this phase, and was
the Phase 80 position. The single largest gap — CUDA parity — is now closed with
hardware evidence. The remaining gaps are breadth (more platforms), not depth.

**C (remain SHA-256)** is defensible and is the lower-risk path: it is what
mainnet is configured for today, it needs no decision, and Veltris ships with it
working. It should be chosen if the project is unwilling to resolve G-07 before
genesis, or unwilling to accept R-3/R-4 on a single-platform proof. It forfeits
the measured GPU resistance, which is the main reason VeltrisHash exists.

**The decision is genuinely governance, not engineering.** Engineering says the
algorithm is correct, deterministic, single-path, domain-separated,
GPU-verified, and defended in depth. What remains is a choice about
parameters, difficulty policy, and how much platform breadth is required before
a one-way genesis commitment.

## Explicitly unchanged

- Mainnet and testnet PoW: **SHA-256**.
- Genesis, monetary policy, supply, rewards, fees: untouched.
- `FuturePoW` in the Phase 81 activation registry: **unscheduled on every
  network**.
- G-02 (block size) and G-07 (difficulty rule): **open**.
