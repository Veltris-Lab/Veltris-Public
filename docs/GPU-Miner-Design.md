# VeltrisHash v1 — GPU Miner Architecture (Design Draft)

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

**Status:** DESIGN DRAFT · specification only (no implementation, no code).
**Applies to:** Veltris (VLTR) mining of the VeltrisHash v1 proof of work.
**Consensus impact:** **none.** This document designs an *external miner* that
computes the existing hash faster on GPUs. It does not change the algorithm,
its parameters, block validity, difficulty, the chain, RPC, or P2P. A GPU miner
is a client of the same `GET /mining/template` + `POST /mining/submit` (solo)
and `GET /pool/template` + `POST /pool/submit_share` (pool) interfaces the CPU
miner (`src/miner_cli.rs`) and pool (`src/pool.rs`) already use.

> **Scope discipline.** VeltrisHash v1 is defined in
> [`docs/VeltrisHash-v1.md`](VeltrisHash-v1.md) and implemented (non-consensus
> reference) in [`src/veltrishash.rs`](../src/veltrishash.rs). This spec maps
> that *exact, frozen* function onto GPU hardware. Any GPU kernel is correct
> **only if it reproduces the frozen test vectors bit-for-bit** (§9); the GPU
> is an accelerator, never a second definition of the hash.

---

## 1. Goal

Let a consumer gaming PC mine VeltrisHash competitively on its GPU, with the
RTX 3060 12 GB as the design floor. The PoW was explicitly tuned (VeltrisHash
spec §3.2, §5.3) to make an RTX 3060 a *first-class* miner rather than an
afterthought, so a first-party GPU miner is the natural way to realize that
design intent. The miner must:

- run on mainstream NVIDIA and AMD gaming GPUs without datacenter parts;
- respect the memory-hard structure (one private scratchpad per in-flight
  hash) instead of trying to defeat it;
- stay a well-behaved desktop citizen (thermals, power, driver watchdog);
- interoperate with the existing solo and pool mining endpoints unchanged.

**Non-goals:** beating datacenter GPUs or ASICs (the PoW deliberately caps that
gap, not this miner); changing consensus; supporting headless server farms as a
first priority (consumer desktops come first).

---

## 2. Target hardware

| Tier | GPUs | VRAM | Mem bandwidth (approx) | Role in this design |
|---|---|---|---|---|
| **Floor / baseline** | **RTX 3060 12 GB** | 12 GB GDDR6 | ~360 GB/s | The reference target; all estimates and success criteria anchor here |
| NVIDIA Ada | RTX 4060 (8 GB), 4060 Ti (8/16 GB), 4070/4070 Ti (12 GB), 4080 (16 GB), 4090 (24 GB) | 8–24 GB | ~270–1000 GB/s | Scale with bandwidth **and** VRAM capacity, not shader count |
| NVIDIA Ampere | RTX 3060 Ti / 3070 (8 GB), 3080 (10/12 GB), 3090 (24 GB) | 8–24 GB | ~450–940 GB/s | 8 GB parts run fewer in-flight pads; nothing breaks |
| **AMD RDNA2** | RX 6700 XT (12 GB), 6800/6800 XT (16 GB), 6900 XT (16 GB) | 12–16 GB | ~380–512 GB/s | OpenCL/HIP path; Infinity Cache helps the random-access pattern |
| **AMD RDNA3** | RX 7800 XT (16 GB), 7900 GRE/XT/XTX (16–24 GB) | 16–24 GB | ~620–960 GB/s | Highest consumer bandwidth + large VRAM = most in-flight pads |
| **System** | Ryzen 7/9 or Core i7/i9 host, **32–64 GB RAM**, PCIe 4.0 x16, ≥650 W PSU | — | — | Host runs the node + orchestrates the GPU; RAM lets node + CPU miner + GPU miner coexist |

Design consequence stated up front: because each in-flight hash needs its own
multi-MiB scratchpad in VRAM, **VRAM capacity and memory bandwidth — not core
count — are the scaling axes.** An 8 GB card is limited by how many pads fit; a
24 GB card is limited by how fast it can stream random 64-byte lines. This
matches the PoW's intent exactly.

---

## 3. How VeltrisHash maps to a GPU

### 3.1 The function, restated for a kernel author

Per candidate nonce (from [`src/veltrishash.rs`](../src/veltrishash.rs), the
authoritative reference):

```
per_block_key = BLAKE3(magic_LE ‖ height_LE ‖ prev_hash ‖ merkle_root)   # constant for the whole block
seed          = BLAKE3(per_block_key ‖ timestamp_LE ‖ nonce_LE)          # per nonce
pad[0..N]     = BLAKE3-XOF(key=seed, tag="veltrishash-v1-pad")           # N = 8/16/32 MiB, whole pad written
acc[0..8]     = BLAKE3-XOF(key=seed, tag="veltrishash-v1-acc")           # 512-bit accumulator (eight u64)
for i in 0 .. ITERATIONS:                                                # 2^19 on mainnet
    off      = (acc[0] mod (N/64)) * 64                                  # data-dependent, serial
    v[0..8]  = pad[off .. off+64]                                        # 64-byte random read
    mix(acc, v, i)                                                       # 1 AES round on lane 0 + integer ALU
    pad[off .. off+64] = acc[k] ^ v[k]                                   # read-modify-write back
digest        = BLAKE3("veltrishash-v1-final" ‖ acc ‖ BLAKE3(pad))       # folds the whole final pad
```

The proof of work holds when `digest ≤ target`. Four properties drive every GPU
decision:

1. **`per_block_key` is computed once per block, not per nonce.** The host (or a
   one-time kernel) derives it; the search kernel only varies `nonce` (and
   optionally `timestamp`). This keeps the hot path free of the block-key
   BLAKE3.
2. **The RMW loop is strictly serial and data-dependent.** `off_i` does not
   exist until `acc_i` is known, which needs the read+mix from step `i−1`. No
   prefetch, no reordering, no batching within a single hash. The *only*
   parallelism is running more independent nonces — each needing its own pad.
3. **Every access is a 64-byte read *and* a 64-byte write** to a pseudo-random
   line of a pad far larger than any GPU L2. It is a latency-bound,
   cache-hostile pattern by construction.
4. **Init and finalize each stream the whole pad once** (a BLAKE3-XOF fill and a
   BLAKE3 tree-hash), so per-hash memory *traffic* is `init(N) + loop(2·64·I) +
   final(N)`, dominated by the loop.

### 3.2 Scratchpad per mining context

A "mining context" = one in-flight nonce = one private, mutable `N`-byte pad in
VRAM plus a tiny per-context state (the 512-bit `acc`, the current `off`, the
nonce, a found-flag slot). Pads must be **distinct and writable per context**
(the RMW forbids sharing a read-only pad across contexts — VeltrisHash spec
§4.2). Practically:

- Allocate one large VRAM slab and carve it into `C` aligned pad slots of `N`
  bytes; index by context id. Align each pad to at least 128 B (ideally 512 B)
  so 64 B accesses never straddle an inconvenient boundary and BLAKE3
  streaming stays aligned.
- Keep per-context `acc`/metadata in a separate compact array (coalesced,
  cache-friendly) rather than interleaved with the pads.
- `C` (the concurrency) is chosen from VRAM budget (§4) and tuned by benchmark,
  not fixed.

### 3.3 VRAM usage

VRAM = `C × N` (pads) + small metadata + driver/OS/framebuffer reserve +
template/result buffers. The pads dominate by orders of magnitude. Capacity, not
bandwidth, sets the ceiling on `C`; §4 does the arithmetic.

### 3.4 Memory bandwidth limits

Peak achievable hashrate has two ceilings; the real rate is the lower:

```
H_bandwidth ≈ effective_random_bandwidth / bytes_per_hash
H_latency   ≈ concurrent_pads / (ITERATIONS × effective_access_latency)
H ≈ min(H_bandwidth, H_latency)
```

- `bytes_per_hash` is the loop's `2 × 64 × ITERATIONS` plus the `2N` of
  init+final (§4).
- **`effective_random_bandwidth` is well below the spec-sheet peak.** The 64 B
  per-context reads/writes hit pseudo-random lines of an `N ≫ L2` pad, so they
  do not coalesce across contexts and get little L2 reuse. Expect a large
  fraction of accesses to be full VRAM round trips at 2 sectors (32 B) each.
  On the 3060, plan for *effective* random bandwidth materially under the
  360 GB/s peak; the true figure is a benchmark output, not an assumption.
- AMD RDNA2/3 **Infinity Cache** (e.g. 96 MB on RX 6800) can hold a few whole
  pads and lift effective bandwidth for those contexts — a legitimate,
  measurable advantage to note per-architecture.

### 3.5 Random memory access

This is the crux and the reason a GPU does *not* trivially dominate here:

- Reads/writes are **per-context random**, not warp-uniform. Two lanes in the
  same warp working two different pads at two different `off`s generate two
  uncorrelated transactions — the opposite of the coalesced, strided access
  GPUs are built for.
- The pad (8–32 MiB) dwarfs the GPU L2 (3060 ≈ 3 MB; RDNA2 L2 a few MB behind
  Infinity Cache), so temporal reuse is near zero across the 2¹⁹ accesses.
- Each access is a hard serial dependency, so a single context's chain is a
  latency ladder: `ITERATIONS × access_latency`. One 16 MiB hash is on the
  order of **hundreds of milliseconds** of serial latency; throughput comes
  *only* from many contexts overlapping, which is exactly what memory-hard PoW
  intends and what caps the GPU's edge.

**Mapping choice (important).** Two viable context→thread mappings, to be
decided by benchmark:

- **Thread-per-hash:** one GPU thread owns one context and walks its whole
  chain. Simplest. Occupancy is capped by `C` (pad count), which on a 3060 at
  16 MiB is ~700 threads across 28 SMs — *far* below the ~1 warp/SM needed to
  hide DRAM latency, so the card runs **latency-bound**.
- **Warp-per-hash (recommended to evaluate first):** 32 lanes cooperate on one
  context — parallel 64 B load/store (2 B/lane), parallel BLAKE3 init/final,
  and the `mix()`/AES spread across a few lanes. Occupancy becomes `C × 32`
  resident threads (~22k on a 3060 at 16 MiB) — enough warps to hide access
  latency and push toward the bandwidth ceiling, at the cost of intra-warp
  coordination each step. Block-per-hash is a third option for the big BLAKE3
  passes.

The serial dependency chain is unavoidable either way; warp-per-hash hides its
latency behind *other contexts*, not by breaking the chain.

### 3.6 AES on GPUs (no AES-NI)

Consumer GPUs have **no AES instruction**. The per-iteration AES round (§4.3 of
the PoW spec) must be done in software on the GPU: either **T-tables** (4×256×4 B
= 4 KiB) resident in shared/constant memory, or a **bitsliced** round. This is
real, recurring hot-loop cost and a reason the GPU's advantage over an AES-NI
CPU is bounded, exactly as the PoW intends. The GPU AES **must** be validated to
equal `aes_round_soft`/`aes_round_ni` bit-for-bit (the reference already proves
the two CPU paths agree; the GPU becomes a third path that must match).

### 3.7 BLAKE3 on the GPU

Each hash needs BLAKE3 three ways: the per-nonce `seed` (tiny), the two XOF fills
(pad + acc, `N`+64 bytes), and the finalizer over `acc ‖ BLAKE3(pad)` (a full
`N`-byte tree-hash). BLAKE3's tree mode is parallel and maps well to a warp/block
(good fit for warp-per-hash), but the whole-pad hash is a non-trivial streaming
pass every hash — budget for it in §4's traffic and in kernel time. A correct,
tested GPU BLAKE3 (keyed + XOF + tree) is a prerequisite deliverable.

### 3.8 Occupancy

Occupancy is **VRAM-capacity-limited, not register/shared-limited**, and that is
the defining GPU characteristic of this PoW:

- At 16 MiB, a 3060 holds ~700 pads. Thread-per-hash → ~700 threads → ~25
  threads/SM → under one active warp/SM → poor latency hiding.
- Warp-per-hash lifts *thread* occupancy to ~22k while keeping ~700 contexts, so
  more of the memory system is kept busy per context. This is why the mapping
  choice matters more than raw core count.
- Register/shared pressure (AES T-tables in shared, BLAKE3 state, `acc`) must
  stay low enough not to *further* cut occupancy below the VRAM cap. Target
  ≤ 64 registers/thread and a shared-memory footprint that leaves ≥ 2 resident
  blocks/SM.

### 3.9 Kernel launch strategy

A **persistent, block-partitioned pipeline** rather than one giant kernel:

1. **Block-key stage (host or one-shot kernel):** compute `per_block_key` once
   per template. Upload it plus `target`, `height`, `prev_hash`, `merkle_root`,
   `timestamp`, and the nonce base to constant memory.
2. **Init:** for each context, derive `seed` and fill its pad + `acc` (BLAKE3
   XOF). Fused into the search kernel's prologue or a separate init kernel.
3. **Search:** the persistent kernel runs the 2¹⁹ RMW chain per context, then
   finalizes and compares `digest ≤ target`. Launch **short, bounded batches**
   (a fixed nonce span per launch) so each kernel returns within the driver
   watchdog window (§7) instead of one multi-second monolith. Use a
   grid-stride / persistent-threads pattern to reuse resident contexts across
   nonces without re-alloc.
4. **Result collection:** a device-side found-flag array + atomic winner slot;
   the host polls a small pinned buffer between batches. On a hit, the host
   submits (§5/§6) and advances the nonce base; on template change it swaps the
   uploaded block-key and resets.

Double-buffer template metadata so a new `GET /template` can be swapped in at a
batch boundary with no stall, and keep pads resident across batches (only `acc`
and `off` reset per nonce) to avoid re-paying allocation.

---

## 4. Memory math

Definitions: `N` = scratchpad bytes, `ACCESS = 64 B`, `I` = iterations. Blocks
per pad `= N / 64`. Per-hash DRAM **traffic** `≈ N (init write) + 2·64·I (loop
r+w) + N (finalize read) = 2N + 128·I`. Per-hash **resident VRAM** `= N`.

### 4.1 Devnet — 8 KiB / 16 iterations

`DEVNET_VELTRISHASH_SCRATCHPAD_BYTES = 8 KiB`, `DEVNET_VELTRISHASH_ITERATIONS =
16` (from [`src/network.rs`](../src/network.rs)).

| Quantity | Value |
|---|---|
| Pad size `N` | 8,192 B (8 KiB) |
| Blocks/pad | 128 |
| Loop traffic | 128 · 16 = 2,048 B (2 KiB) |
| Total traffic/hash | 2·8 KiB + 2 KiB ≈ **18 KiB** |
| Resident/pad | 8 KiB |

Devnet is **not memory-hard** — a whole pad fits in L1/registers and the 16-round
loop is trivial. It exists for fast CI and local block production, and a GPU
kernel would be pointless here (host CPU is faster than launch overhead). GPU
work targets mainnet-class parameters; devnet is only for wiring/correctness
tests against a live node.

### 4.2 Mainnet minimum — 8 MiB / 2¹⁹

| Quantity | Value |
|---|---|
| Pad size `N` | 8,388,608 B (8 MiB) |
| Blocks/pad | 131,072 |
| Loop traffic | 128 B · 524,288 = **64 MiB** |
| Init + finalize | 8 + 8 = 16 MiB |
| **Total traffic/hash** | ≈ **80 MiB** |
| Resident/pad | 8 MiB |
| Pads in 11 GB usable VRAM (3060) | ≈ **1,400** |

### 4.3 Mainnet recommended — 16 MiB / 2¹⁹

| Quantity | Value |
|---|---|
| Pad size `N` | 16,777,216 B (16 MiB) |
| Blocks/pad | 262,144 |
| Loop traffic | 128 B · 524,288 = **64 MiB** (independent of `N`) |
| Init + finalize | 16 + 16 = 32 MiB |
| **Total traffic/hash** | ≈ **96 MiB** |
| Resident/pad | 16 MiB |
| Pads in 11 GB usable VRAM (3060) | ≈ **700** |

The loop traffic (64 MiB) is fixed by `I`, so moving 8 → 16 → 32 MiB raises the
*resident* cost (halving `C`) and the init/finalize streaming, while the
dependency-chain cost stays constant. That is the intended lever: bigger pads
punish capacity/on-die-SRAM, not arithmetic.

### 4.4 Mainnet high-security — 32 MiB / 2¹⁹

| Quantity | Value |
|---|---|
| Pad size `N` | 33,554,432 B (32 MiB) |
| Blocks/pad | 524,288 |
| Loop traffic | 128 B · 524,288 = **64 MiB** |
| Init + finalize | 32 + 32 = 64 MiB |
| **Total traffic/hash** | ≈ **128 MiB** |
| Resident/pad | 32 MiB |
| Pads in 11 GB usable VRAM (3060) | ≈ **350** |

### 4.5 VRAM budget rule

```
usable_VRAM ≈ total_VRAM − reserve(driver+OS+framebuffer, ~0.75–1.5 GB)
C_max       = floor(usable_VRAM / N) − small_headroom_for_metadata_and_buffers
```

Never allocate to the last byte — leave headroom or the driver reset/OOMs under
desktop use (a browser or game grabbing VRAM mid-mine). Default to ~85–90 % of
usable VRAM for pads and expose `--vram-budget` / `--pads` overrides.

---

## 5. RTX 3060 12 GB concurrency estimates

Baseline, **16 MiB / 2¹⁹**, to be replaced by measured numbers (§9):

| Parameter | Estimate | Basis |
|---|---|---|
| Usable VRAM | ~11 GB | 12 GB − ~1 GB reserve |
| **Max in-flight pads `C`** | **~700** | 11 GB / 16 MiB, minus metadata/buffers |
| Traffic per hash | ~96 MiB | §4.3 |
| Bandwidth ceiling `H_bw` | 360 GB/s ÷ 96 MiB ≈ **3,900 H/s** at peak; realistically **~30–50 %** of that under random access ⇒ **~1,200–2,000 H/s** | random 64 B, `N ≫ L2` |
| Serial latency per 16 MiB hash | ~2¹⁹ × ~400 ns ≈ **~210 ms** | 524,288 dependent random VRAM reads |
| Latency ceiling `H_lat` (thread-per-hash) | ~700 / 0.21 s ≈ **~3,300 H/s** *if fully overlapped*, but ~1 warp/SM undercuts overlap ⇒ effectively lower | §3.8 |
| **Working estimate (thread-per-hash)** | **~800–1,500 H/s** | latency-bound, poor occupancy |
| **Working estimate (warp-per-hash)** | **~1,500–2,500 H/s** | better overlap toward `H_bw` |
| 8 MiB variant | ~1,400 pads, ~80 MiB/hash ⇒ higher `C` and rate, less memory-hard | §4.2 |
| 32 MiB variant | ~350 pads, ~128 MiB/hash ⇒ lower rate, hardest on capacity | §4.4 |

Read these as an **order-of-magnitude engineering budget with wide error bars**,
not a promise: the effective random bandwidth and access latency are the two
biggest unknowns and are exactly what the §9 benchmark must nail down first. The
honest headline is that VeltrisHash keeps a 3060 in the low-thousands of H/s and
does **not** let it behave like a memoryless-hash monster — which is the point.

Higher-tier cards scale primarily by **bandwidth × VRAM**: e.g. a 4090
(~1000 GB/s, 24 GB) has ~2.8× the bandwidth and ~2× the pad capacity of a 3060,
so a small-single-digit multiple — inside the PoW's intended consumer band, not
a cliff.

---

## 6. CPU vs GPU division of work

The GPU does **only** the inner hash search. Everything stateful,
consensus-touching, or latency-tolerant stays on the CPU/host, mirroring how
`miner_cli.rs`/`pool.rs` already talk to the node.

| Responsibility | Runs on | Notes |
|---|---|---|
| **Template fetching** | **CPU/host** | Poll `GET /mining/template` (solo) or `GET /pool/template` (pool); parse `height`, `prev_hash`, `merkle_root`, `timestamp`, `target`/difficulty, and `pow_algorithm` (already embedded). Refresh on interval and on new-block events. |
| **Block-key derivation** | **CPU/host** (once per template) | `per_block_key = BLAKE3(magic ‖ height ‖ prev ‖ merkle)`; upload to the GPU. Keeps the block-key BLAKE3 out of the hot loop. |
| **Nonce partitioning** | **CPU/host** | Assign disjoint nonce ranges per GPU batch (and per device in multi-GPU). Grid-stride within a batch on-device. Never let two devices/contexts search the same nonce. |
| **Hash search (init + RMW + finalize + target compare)** | **GPU** | The entire memory-hard evaluation and `digest ≤ target` test per nonce. This is the only GPU job. |
| **Winner extraction** | GPU flags → **CPU** reads | Device-side atomic winner slot + found flag; host reads a small pinned buffer between batches. |
| **Share/block construction & submission** | **CPU/host** | Reassemble the winning header, `POST /mining/submit` (solo) or `POST /pool/submit_share` (pool). Verify locally on CPU (`veltris_hash`) before submitting to avoid shipping junk. |
| **Stats / difficulty / stratum bookkeeping** | **CPU/host** | H/s aggregation, accepted/rejected counts, pool share targets, reconnect. |
| **Safety governor** | **CPU/host** | Temp/power polling (NVML/ADLX), throttle/pause (§7). |

Rule of thumb: **the GPU never speaks to the node and never holds consensus
state.** It receives `(per_block_key, target, header fields, nonce base)` and
returns `(winning nonce, digest)` or "nothing found in this span." The
CPU-verified-before-submit step reuses the existing reference hasher as the
single source of truth, so a buggy GPU kernel can never submit an invalid share.

---

## 7. Safety

A desktop miner must be a good citizen; an unattended kernel that overheats, trips
the driver watchdog, or starves the desktop is unacceptable.

### 7.1 Thermal limits

- Poll GPU temperature (NVML on NVIDIA, ADLX/sysfs on AMD) each batch. Enforce a
  **target temp** (default ~80 °C) and a **hard cap** (default ~87 °C): above
  target, reduce `C`/batch size or insert inter-batch idle; at the hard cap,
  pause and resume on cooldown.
- Prefer respecting the user's existing fan/power curve over fighting it; expose
  `--max-temp` and `--target-temp`.
- Memory-junction temp matters here specifically — this workload hammers VRAM.
  Where the API exposes GDDR6 hot-spot/mem-junction temp, honor a separate cap
  (GDDR6 throttles ~95–105 °C); sustained max-bandwidth random access is a
  worst-case for memory heat.

### 7.2 Power usage

- Respect the card's power limit; expose `--power-limit` (percent of TDP) applied
  via NVML/ADLX where permitted. Default to leaving the user's limit untouched.
- A 3060 mining pulls near its ~170 W board power continuously; document PSU
  headroom (≥650 W system) and that 24/7 draw is real electricity cost.
- Provide a **duty-cycle / max-utilization** knob so the miner can run below 100 %
  for a quieter, cooler desktop.

### 7.3 Watchdog / driver-reset (TDR) risk

- Windows **TDR** resets the driver if a kernel doesn't return within ~2 s (default);
  Linux has analogous GPU-hang detection. A monolithic 2¹⁹-iteration kernel over
  hundreds of contexts **will** risk tripping this.
- **Mitigation is architectural (§3.9):** launch **short, bounded batches** each
  well under the watchdog window; the persistent loop advances nonces across many
  small launches, yielding to the OS between them. Never rely on a single
  long-running kernel.
- Detect and recover from device-lost / reset errors: on a driver reset, re-init
  the context, re-upload the template, and resume from the last nonce base rather
  than crashing the miner.
- On the primary display GPU, keep batches small enough that the desktop stays
  responsive; consider auto-detecting a headless/secondary GPU and allowing
  larger batches there.

### 7.4 Correctness safety

- **Every GPU-found solution is re-verified on the CPU** with the reference
  `veltris_hash` before submission (§6). A GPU miscompute (bad AES table, ECC-less
  VRAM bit flip, overclock instability) then costs a rejected local check, never a
  bad share to the pool or a bad block to the node.
- Optional periodic **self-test**: hash a known frozen vector on the GPU and
  compare to the committed digest; halt on mismatch (catches unstable OC / failing
  VRAM).

---

## 8. Implementation options

### 8.1 CUDA first (recommended primary path)

- **Pros:** best tooling (Nsight Compute/Systems for occupancy and memory
  analysis — essential given this is a memory-latency problem), mature NVML for
  thermal/power, largest consumer install base at the target tier, straightforward
  warp-cooperative primitives for the warp-per-hash mapping, reliable path to hit
  the frozen vectors.
- **Cons:** NVIDIA-only; needs the CUDA toolchain; AMD unsupported until §8.2.
- **Fit:** the RTX 3060 floor and most of the target list are NVIDIA; start here.

### 8.2 OpenCL / HIP later (AMD + portability)

- **OpenCL** gives one codebase across NVIDIA and AMD; **HIP** targets AMD RDNA2/3
  (RX 6700/7800/7900) with near-CUDA structure and can cross-compile to NVIDIA.
- **Pros:** unlocks the AMD tiers; broad portability.
- **Cons:** weaker profiling than Nsight; per-vendor performance tuning; more
  driver variance. Ship after CUDA proves the design and the vectors pass.
- **Plan:** port the validated CUDA kernel to HIP/OpenCL; re-validate vectors on
  AMD; treat AMD-specific tuning (Infinity Cache behavior, wavefront=64 vs warp=32)
  as its own tuning pass.

### 8.3 Vulkan compute (optional / future)

- **Pros:** vendor-neutral, driver-level portability including on Windows without
  vendor SDKs; good for a single binary that runs anywhere.
- **Cons:** most verbose; compute-only ergonomics are rough; thermal/power APIs
  live outside Vulkan (still need NVML/ADLX); least mature profiling for this
  memory-bound pattern.
- **Fit:** consider only if broad "runs on any GPU" distribution becomes a goal
  after CUDA + HIP/OpenCL cover the target hardware.

### 8.4 Recommended first implementation path

**CUDA first, RTX 3060 as the reference device.** Rationale: the PoW's floor
target is a 3060; NVIDIA dominates the target install base; and Nsight's
memory/occupancy profiling is exactly the instrument needed to resolve the two
open unknowns (effective random bandwidth, achievable latency hiding) that
determine whether warp-per-hash beats thread-per-hash. Sequence:

1. **Correctness on GPU** — port BLAKE3 (keyed/XOF/tree) and one software AES
   round to CUDA; reproduce the **frozen test vectors bit-for-bit** at 8/16/32 MiB
   before any tuning.
2. **Thread-per-hash baseline** — simplest kernel; measure H/s, occupancy, memory
   throughput on the 3060 at 16 MiB.
3. **Warp-per-hash** — cooperative load/store + BLAKE3 + AES; compare.
4. **Safety + orchestration** — batched launches under the TDR window, NVML
   thermal/power governor, CPU-side template/nonce/submit loop, CPU re-verify.
5. **Solo then pool** integration against a live devnet node, then mainnet-class
   params on testnet.
6. **HIP/OpenCL port** for AMD once CUDA is correct and tuned.

Only step 1's *artifacts* (a GPU BLAKE3 + AES that match the reference) are on the
correctness-critical path; everything else is performance and ergonomics.

---

## 9. Benchmark goals and success criteria

### 9.1 Correctness gate (blocking — before any performance claim)

- The CUDA kernel reproduces **every frozen VeltrisHash vector bit-for-bit**
  (`canonical_vectors()` / `frozen_vectors()` in
  [`src/veltrishash.rs`](../src/veltrishash.rs)) at 8/16/32 MiB, including the
  full-`I` `v1-mainnet-16MiB-full-nonce0` vector.
- GPU digests equal the CPU reference for a large stream of random inputs
  (GPU becomes a *third* path that must match `aes_round_soft` and `aes_round_ni`).
- Every GPU-found solution passes CPU re-verification (§7.4) — target **0**
  false solutions across a multi-hour solo run.

### 9.2 Performance goals (measured on the RTX 3060, 16 MiB / 2¹⁹)

| Metric | Goal |
|---|---|
| Correctness | 100 % vector match; 0 unverifiable submissions |
| Hashrate vs a tuned CPU miner on the same host | **≥ 1×** (GPU should at least match the host CPU; stretch: clearly exceed it, the reason to bother) |
| Hashrate headline | Establish the real 3060 H/s at 16 MiB (working budget ~1–2.5k H/s, §5); publish the measured number |
| Effective random memory bandwidth | Report as % of 360 GB/s peak (the key architecture insight) |
| GPU vs CPU comparison | Report H/s, H/joule, and H/dollar so the consumer-hardware-parity story is quantified |
| Warp-per-hash vs thread-per-hash | Pick the winner by measured H/s and occupancy on the 3060 |
| Scaling check | 8/16/32 MiB sweep confirms `C` and H/s move as §4 predicts |

### 9.3 Stability & safety criteria

- **≥ 12 h** continuous solo mine on a 3060 with **no driver reset / TDR**, no
  crash, and desktop remaining usable.
- Thermals held under the configured cap; memory-junction temp within GDDR6 limits.
- Clean recovery from an induced device-lost event (resumes from last nonce base).
- Correct behavior on template change mid-batch (no stale-block submissions).

### 9.4 Integration criteria

- **Solo:** finds and submits at least one valid block on a live devnet/testnet
  node via `POST /mining/submit`; node accepts it.
- **Pool:** submits valid shares to the pool (`POST /pool/submit_share`) at a
  sane rate; pool accepts; share difficulty tuned so honest flow stays in the
  tens/sec (matching the pool DoS guidance in the PoW spec §6).
- Multi-GPU host: disjoint nonce ranges, aggregated hashrate, no double-search.

### 9.5 Portability criteria (post-CUDA)

- HIP/OpenCL build reproduces the frozen vectors on an AMD RX 6700/7800/7900 and
  hits its own measured H/s and stability targets.

---

## 10. Explicitly out of scope for this phase

- **No Rust code changes, no kernels, no build.** This is the design document
  only; implementation is a later, separate phase.
- **No consensus, PoW, difficulty, protocol, RPC, or P2P changes.** The GPU miner
  is a pure client of the existing template/submit endpoints and the frozen hash.
- **No datacenter/farm optimization, no ASIC discussion** — those are governed by
  the VeltrisHash spec, not the miner.

*End of VeltrisHash v1 GPU miner architecture — specification only; no code in
this phase.*
