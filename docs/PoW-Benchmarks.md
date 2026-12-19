# Proof-of-Work Benchmarks

SHA-256 vs VeltrisHash, measured. Produced by Phase 83 Task 5.

> **Informational only.** No benchmark here justifies a consensus change, and
> nothing in this phase changed an algorithm.

## Environment

| | |
|---|---|
| CPU | host development machine, Windows 11, release build (`-O3`, LTO per profile) |
| GPU | **NVIDIA GeForce RTX 4060**, 8188 MiB VRAM |
| CUDA | toolkit 13.3, runtime 13.1 |
| Build | `cargo build --release`, CUDA backend **active** |

Single measurement pass on a machine also running an IDE; treat figures as
order-of-magnitude, not competitive benchmarks.

## CPU — single core

| Algorithm | Tier | ms / hash | Hashes / sec |
|---|---|---|---|
| **SHA-256** | block preimage | **0.00157** | **635,317** |
| VeltrisHash | devnet (8 KiB, 16 it) | 0.0114 | 87,352 |
| VeltrisHash | 16 MiB, 524,288 it | 67.97 | **14.71** |
| VeltrisHash | 32 MiB, 1,024 it | 39.88 | 25.08 |
| VeltrisHash | 32 MiB, 524,288 it | 99.72 | 10.03 |

**SHA-256 is ~43,000× faster per core than VeltrisHash at the 16 MiB full
tier.** That ratio is the entire point of a memory-hard function, but it has
direct consequences for difficulty and block time — see below.

Note the shape: at 32 MiB, going from 1,024 to 524,288 iterations only costs
2.5× (39.9 → 99.7 ms). **Scratchpad fill dominates**, not the iteration loop.
Memory bandwidth, not compute, is the limiting resource — which is the intended
design property.

## GPU — RTX 4060, whole device

| Tier | Contexts | Hashes / sec | ms / hash | VRAM |
|---|---|---|---|---|
| devnet (8 KiB, 16 it) | 369 | 190,757 | 0.01 | 2 MiB |
| 8 MiB, 1,024 it | 369 | 278 | 3.59 | 2,952 MiB |
| 16 MiB, 1,024 it | 369 | 142 | 7.06 | 5,904 MiB |
| 32 MiB, 1,024 it | 188 | 69 | 14.52 | 6,016 MiB |

`rejected GPU results: 0 | CPU verification failures: 0`.

## The headline ratio

At the **32 MiB / 1,024-iteration** tier, measured on the same machine:

| | Hashes / sec |
|---|---|
| One CPU core | 25.08 |
| Whole RTX 4060 | 69 |
| **GPU advantage** | **≈ 2.75×** |

An entire mid-range GPU is worth under three CPU cores. Contrast the devnet
tier (8 KiB), where the GPU achieves 190,757 H/s against 87,352 H/s per core —
and where VRAM is irrelevant.

**VeltrisHash's GPU resistance comes from scratchpad size, not iteration
count.** At 32 MiB the RTX 4060 can hold only 188 concurrent contexts in 6 GiB
of VRAM; memory capacity, not shader throughput, caps it. This is strong
evidence the memory-hard design works as intended — and it argues for choosing
the *largest* scratchpad the network can tolerate if VeltrisHash is adopted.

## Memory cost to miners

Each mining thread needs its **own** scratchpad; RAM scales linearly:

| Scratchpad | 1 thread | 4 threads | 8 threads | 16 threads |
|---|---|---|---|---|
| 16 MiB | 16 MiB | 64 MiB | 128 MiB | 256 MiB |
| 32 MiB | 32 MiB | 128 MiB | 256 MiB | 512 MiB |

Modest for CPUs, punishing for wide parallel hardware — the intended asymmetry.

## Consequence for difficulty granularity

This is the operationally significant finding, and it is not about speed.

Veltris expresses difficulty as **leading zero hex digits**, so each step is a
**16× jump** in expected work. Combined with VeltrisHash's low absolute hash
rate, the achievable block times are coarse. At the 16 MiB full tier
(14.71 H/s per core), for a single-core miner:

| Difficulty | Expected hashes | Expected time |
|---|---|---|
| 1 | 16 | ~1 second |
| 2 | 256 | ~17 seconds |
| 3 | 4,096 | ~4.6 minutes |
| 4 | 65,536 | ~74 minutes |

There is no setting between "17 seconds" and "4.6 minutes" for that hashrate.
A network targeting, say, 60-second blocks cannot express it — it can only
oscillate between two difficulties around the target.

SHA-256 has the same 16× granularity, but its far higher hash rate means real
network hashrate lands between steps more gracefully, and the retarget window
smooths it.

**This is a pre-existing property of the difficulty encoding, not a VeltrisHash
defect** — it is governance item **G-07 (future difficulty rule)**. But adopting
VeltrisHash makes it materially more visible, and the two decisions should be
taken together. Flagged in the Go/No-Go.

## Reproducing

```text
cargo build --release --bin veltrishash --bin gpu-miner
./target/release/veltrishash --benchmark
./target/release/gpu-miner --benchmark
./target/release/gpu-miner --verify-gpu
```

On Windows, the CUDA backend requires MSVC `cl.exe` on `PATH` for `nvcc`; see
[VeltrisHash-Go-NoGo.md](VeltrisHash-Go-NoGo.md).
