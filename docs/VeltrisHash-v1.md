# VeltrisHash v1 — Proof-of-Work Specification (Design Draft, rev. 2)

**Status:** DESIGN DRAFT rev. 2 · pre-mainnet · specification only (no implementation).
**Applies to:** Veltris (VLTR).
**Supersedes (when adopted):** the current SHA-256 proof of work.
**Revision note:** rev. 2 raises the scratchpad range to 8–32 MiB (16 MiB
recommended), makes the algorithm strictly integer-only (floating-point is
banned, not deferred), pins the target hardware class (Ryzen 7/9, Intel
i7/i9, RTX 3060+, 32–64 GB gaming PCs), sets the quantified ASIC-advantage
target at **1.5×–5×**, and adds mandatory test-vector and future-upgrade
sections.

> **This is a consensus change.** Adopting VeltrisHash v1 alters the block
> validity rule, so every node must upgrade at a coordinated activation
> height. Any chain data mined under the old rule is incompatible and must be
> re-mined (as with the P11 difficulty and P27 Merkle-commitment breaks).
> Because Veltris has **no mainnet yet**, this lands *before* genesis, so
> there is no live chain to fork. If it were ever proposed after a mainnet
> launch it would be a hard fork with all the usual coordination risk.

This document specifies the algorithm, parameters, threat model, target
hardware, tradeoffs, a comparison of alternatives, the mandatory test-vector
regime, and the long-term upgrade policy. It does **not** contain code;
implementation is a later phase.

---

## 1. Motivation and scope

Veltris today computes a block hash as:

```
hash = SHA-256( height | prev_hash | timestamp | nonce | difficulty | merkle_root )
```

and proof of work requires the hex hash to begin with `difficulty` zero
digits. SHA-256 is *compute-hard* and trivially parallel with almost no
memory footprint, which is exactly what SHA-256 ASICs are built to exploit.
On such a chain, one modern ASIC out-hashes a gaming PC by roughly
10⁴–10⁶×, so consumer hardware cannot mine competitively and hashrate
concentrates in a handful of industrial farms.

VeltrisHash v1 replaces the *proof-of-work hash* (not the transaction/Merkle
hashing, not addresses, not signatures) with a **memory-hard** function whose
cost is dominated by serially dependent random access to a multi-**mega**byte
scratchpad. The goal is to move the bottleneck from raw arithmetic (where
ASICs win enormously) to **memory latency and bandwidth** (where consumer
CPUs and GPUs are already near the economic frontier and an ASIC's advantage
shrinks to a small constant factor).

**Explicit non-goal:** VeltrisHash v1 does **not** claim ASIC-proofness.
ASIC resistance is a moving target and eventually loses. The quantified goal
(§3, §5.6) is to hold a future ASIC's advantage in the **1.5×–5×** band —
comparable to buying better commodity hardware — rather than the millions-of-
times regime SHA-256 permits.

---

## 2. Threat model

VeltrisHash v1 is designed against the following adversaries, roughly in
order of how much the design targets them.

| Adversary | Capability | What they exploit today | VeltrisHash countermeasure |
|---|---|---|---|
| **SHA-256 ASIC farms** | Purpose-built silicon doing ~10¹³–10¹⁴ SHA-256/s at pennies of power | SHA-256 is memoryless and pipelines perfectly | Force each hash attempt through **8–32 MiB** of serially dependent random RAM access; an ASIC still needs commodity DRAM and cannot pipeline around cache misses |
| **Bitmain-style vendors** | Can tape out a custom chip for any *fixed* algorithm within ~6–18 months | A stable, simple, compute-only inner loop | Use hardware primitives already efficient on consumer silicon (AES round, integer mix) so a custom chip's edge is bounded by its memory subsystem — DRAM it must buy on the same market as everyone else |
| **Large industrial farms** | Cheap power, dense racks, thousands of units | Perfect linear scaling of memoryless hashing | 16 MiB per in-flight hash caps how many parallel hashers fit per dollar and per watt; a farm now pays for DRAM channels and capacity, not just gates |
| **Botnets** | Millions of low-end/compromised machines, "free" power | Small memory footprint lets even weak devices contribute | A 16 MiB working set with a serial dependency chain makes cache-starved, low-RAM devices inefficient, and background stealth mining obvious (it saturates the memory subsystem and drags the whole machine) |
| **GPU farms** | High memory bandwidth, thousands of threads | Bandwidth-bound but poor at *random*, latency-bound access with a large per-thread working set | Serially dependent read-modify-write to a private 16 MiB scratchpad limits in-flight threads; a datacenter GPU's edge over a desktop GPU collapses to its bandwidth ratio (a small multiple), not its thread-count ratio |

Two adversaries are treated as **acceptable participants rather than
threats**: ordinary GPU owners (an RTX 3060 is a *wanted* miner, not an
attacker) and ordinary CPU owners. The design keeps the gap between
datacenter and consumer hardware small (single-digit multiple), and the gap
to a hypothetical ASIC inside the 1.5×–5× band.

---

## 3. Design goals and target hardware

### 3.1 Goals

1. **A gaming PC can mine competitively.** The reference miner (§3.2) should
   earn a hashrate share within a small constant factor of the best available
   hardware — not thousands of times less.
2. **RTX 3060-class GPUs and above are useful.** The function must map onto
   GPU memory and integer/AES throughput well enough that a consumer GPU is a
   first-class miner. (This is an explicit divergence from RandomX, which is
   deliberately GPU-hostile.)
3. **CPUs remain viable.** A modern desktop CPU with AES-NI and a large L3
   should be competitive, so the network is not GPU-only.
4. **ASIC advantage reduced to 1.5×–5×, not claimed impossible.** A rational
   ASIC/FPGA builder should gain no more from custom silicon than a miner
   gains from upgrading one hardware tier — for a multi-year window.
5. **Memory bandwidth *and* latency matter.** The dominant cost of a hash
   attempt must be moving data to/from a large working set at unpredictable,
   serially dependent addresses, so DRAM/VRAM characteristics — not gate
   count — set the ceiling.
6. **Determinism is absolute.** The function is specified entirely over
   integers (§4.3): every conforming implementation on every platform
   produces bit-identical output. There is no floating-point anywhere in the
   consensus path.
7. **Verification stays affordable for full nodes.** A node validating one
   block every ~150 s must recompute the PoW in low tens of milliseconds at
   most (§5.5).

Goals 1–3 are in genuine tension (§5.4): CPU-optimal and GPU-optimal points
differ, and pushing hard toward one weakens the other. VeltrisHash v1 sits
deliberately in the middle and accepts that neither device class is
*perfectly* optimal.

### 3.2 Reference target hardware (the machines this PoW is tuned for)

VeltrisHash v1 is explicitly designed and must be benchmarked against the
**2020s gaming/enthusiast PC class**:

| Class | Reference parts | Relevant properties |
|---|---|---|
| **CPU (AMD)** | Ryzen 7 5800X/7700X/9700X, Ryzen 9 5900X/7950X/9950X | 8–16 cores, AES-NI, 32–128 MB L3 (X3D parts up to 96–128 MB), dual-channel DDR4/DDR5 |
| **CPU (Intel)** | Core i7-12700K/13700K/14700K, i9-12900K/13900K/14900K | 12–24 cores, AES-NI, 25–36 MB L3, dual-channel DDR4/DDR5 |
| **GPU** | RTX 3060 (12 GB, ~360 GB/s) as the floor; 3070/3080/4070/4080-class and above welcome | Thousands of threads, hardware AES-class integer throughput, 8–24 GB VRAM |
| **System RAM** | **32–64 GB** DDR4/DDR5 | A 16-thread CPU miner at 16 MiB/thread uses 256 MiB — under 1 % of a 32 GB machine |

Design consequences, stated explicitly:

- The **16 MiB recommended scratchpad** (§5.1) is chosen so that a *few*
  pads fit in a Ryzen 9's large L3 (a 7950X's 64 MB L3 holds ~4) while most
  accesses on mainstream parts (i7's 25–33 MB L3) spill to DRAM. Both CPU
  vendors' flagship *and* mid-range parts stay effective; big-L3 X3D parts
  get a modest, legitimate consumer edge — which is fine, they are exactly
  the hardware we want mining.
- An RTX 3060's 12 GB VRAM holds ~**700** concurrent 16 MiB pads; even a
  fraction of that keeps its memory controller saturated, which is the
  intended operating point. Higher-tier GPUs scale with their bandwidth
  (a small multiple), not their shader count.
- A 32–64 GB gaming PC can run a full node, a CPU miner, and a GPU miner
  simultaneously without memory pressure.
- Hardware *below* this class (old laptops, phones, IoT — i.e., botnet
  fodder) is deliberately inefficient: not enough cache, not enough memory
  parallelism, and mining is impossible to hide from the machine's owner.

---

## 4. Algorithm components

VeltrisHash v1 is a single-shot, per-nonce, scratchpad-hard function in the
CryptoNight/RandomX family, simplified for a first version and specified
**entirely over integers**. Conceptually:

```
H(header_without_pow, nonce):
    seed      = KDF(per-block key, nonce)            # §4.5
    pad       = init_scratchpad(seed)                # §4.1
    acc       = absorb(seed)                         # 512-bit accumulator
    for i in 0 .. ITERATIONS:                        # §4.2, §4.3
        idx        = address(acc)                    # depends on all prior reads
        v          = pad[idx]                        # latency-bound read
        acc        = mix(acc, v, i)                  # §4.3 (AES round + int mix)
        pad[idx]   = feedback(acc, v)                # write depends on the read
    digest    = finalize(acc, pad)                   # §4.4
    return digest                                    # 32 bytes
```

Proof of work holds when `digest` meets the 256-bit target (§5.5).

### 4.1 Memory-hard scratchpad

A contiguous buffer of `SCRATCHPAD_BYTES` — **minimum 8 MiB, recommended
16 MiB, high-security option 32 MiB** (§5.1) — is allocated per hash attempt
and initialized as a keystream expansion of the seed using the **BLAKE3
XOF**. Initialization is O(scratchpad size) and is itself part of the memory
cost: the entire pad must be written before the loop begins, so a miner
cannot skip allocation, and a verifier provably touches every byte once.

Why the raise from the rev. 1 draft's 2 MiB: 2 MiB fits comfortably inside a
single modern L3 slice and even inside some L2 complexes, which would let a
cache-heavy ASIC or a repurposed server chip hold *many* whole pads on-die
and dodge DRAM entirely. At 16 MiB, on-die SRAM for even a handful of
concurrent hashes becomes the dominant silicon cost of any custom chip —
SRAM is the most expensive thing you can put on a die — which is precisely
the economics that keep the ASIC advantage inside the 1.5×–5× band.

### 4.2 Randomized, **dependency-chained** memory access

Each iteration derives its scratchpad address from the current accumulator:

```
idx_i = truncate( acc_i ) mod (SCRATCHPAD_BYTES / ACCESS_BYTES)
```

and `acc_i` is a function of **every previous read and write** (`acc_{i} =
mix(acc_{i-1}, pad[idx_{i-1}], i-1)`, and the value written back at step
`i-1` was itself `feedback(acc_i, v)`). This makes the access pattern:

- **data-dependent** — unknowable before the previous read completes, so it
  cannot be prefetched, batched, or reordered by a compiler, memory
  controller, or ASIC scheduler;
- **serially chained** — step *i*'s address does not exist until step
  *i−1*'s DRAM round trip has finished, so the loop's floor is
  `ITERATIONS × memory_latency` no matter how many ALUs the attacker has;
- **write-entangled** — because the loop *writes back* to the address it
  read (read-modify-write), an implementation must keep the real, mutated
  pad; it cannot recompute reads from the seed or share a read-only pad
  between threads.

The only parallelism available to any implementation — commodity or custom —
is running *more independent hashes*, and each of those costs another full
scratchpad. That is the central anti-ASIC lever.

`ITERATIONS` (default **2¹⁹ = 524,288**) sets the length of the dependency
chain; total memory traffic per hash ≈ `ITERATIONS × ACCESS_BYTES × 2`
(read + write) = **64 MiB** of DRAM traffic per attempt at the defaults, on
top of the 16 MiB initialization stream.

### 4.3 Integer-only mixing (AES round + ALU mix) — **no floating-point**

The per-round `mix()` combines, in order:

1. **One AES round** on a 128-bit lane of the accumulator, keyed by the
   just-read scratchpad word. AES is chosen because it is a *hardware
   primitive on the exact consumer devices we want to favor*: AES-NI on
   x86 CPUs (Ryzen, Core), the ARMv8 crypto extension, and native AES-class
   integer throughput on modern GPUs. An attacker cannot win big by building
   a faster AES core — consumer silicon already has one at full speed.
2. **Integer ALU mixing** across the rest of the 512-bit accumulator:
   64-bit multiply (high and low halves), add, XOR, and data-dependent
   rotation. These keep general-purpose ALUs busy so the function is not a
   pure AES pipeline (frustrating a fixed-function AES-only chip), and they
   are cheap, universal, and bit-exact everywhere.

**Floating-point is banned from the consensus path entirely.** Rev. 1 listed
an FP multiply as "optional/experimental"; rev. 2 removes it. Rationale:
cross-platform FP determinism (rounding modes, FMA contraction, x87 vs SSE,
GPU fast-math) is the single most notorious source of consensus forks in
memory-hard PoW implementations, and the hardware-leveling benefit is
marginal next to AES + integer multiply. VeltrisHash v1 is therefore
specified exclusively over: **integer add/sub/mul, XOR, AND/OR, fixed and
data-dependent rotations, AES round function, BLAKE3, and (as alternates)
SHA3/SHA-256.** Every conforming implementation must be bit-identical; the
test vectors of §8 enforce this.

A **table-free, constant-time bitsliced AES fallback** MUST be specified and
shipped so devices without hardware AES can still mine and (more
importantly) verify, at a performance penalty that affects only them.

### 4.4 Finalization

After the loop, the 512-bit accumulator and the (now fully mutated)
scratchpad are folded into the final 256-bit output with a standard,
well-reviewed hash. **Primary: BLAKE3-256** (fast, integer-only,
tree-hashable, excellent on both CPU and GPU). Conservative alternates, if
review prefers a NIST primitive: **SHA3-256** or **SHA-256**.

Finalization hashes the accumulator **and the entire final scratchpad
state** (BLAKE3's tree mode makes hashing 16 MiB cheap and parallel). Hashing
the whole pad — not a sample — means a miner provably maintained all
16 MiB through all 2¹⁹ mutations; there is no shortcut that keeps only the
accumulator live.

### 4.5 Per-block seed (domain separation)

The PoW seed binds each attempt to its exact chain position and network:

```
per_block_key = BLAKE3( network_magic_LE
                      || height_LE
                      || prev_hash_bytes
                      || merkle_root_bytes )       # 32-byte key
seed          = BLAKE3( per_block_key || timestamp_LE || nonce_LE )
```

- `network_magic` (already defined per network in `network.rs`:
  devnet/testnet/mainnet) prevents cross-network precomputation and reuse of
  work between chains.
- `height` + `prev_hash` bind the work to a single tip, so no scratchpad or
  partial state precomputed for one block is valid for another.
- Including `merkle_root` keeps the PoW committed to the block's
  transactions, preserving the P27 SPV-soundness property.
- `nonce` and `timestamp` are the search space.

Veltris already exposes all of these inputs (`Block { height, prev_hash,
timestamp, nonce, difficulty, merkle_root }` and `Network::network_magic`),
so **no new header fields are required**. All integers are serialized
**little-endian, fixed-width** (u32 for `network_magic`, u64 for the rest);
hashes are the raw 32 bytes, not hex. The §8 test vectors pin this encoding.

---

## 5. Parameters

### 5.1 Parameter table

| Parameter | Symbol | v1 value | Notes |
|---|---|---|---|
| Scratchpad size — minimum | `SCRATCHPAD_BYTES` | **8 MiB** | Floor for any conforming deployment; devnet/testnet may use it for faster CI |
| Scratchpad size — **recommended (mainnet)** | `SCRATCHPAD_BYTES` | **16 MiB** | The mainnet value; all §3.2 hardware handles it easily |
| Scratchpad size — high-security option | `SCRATCHPAD_BYTES` | **32 MiB** | Held in reserve: activates via the §9 upgrade path if ASIC pressure appears; punishes on-die-SRAM designs hardest |
| Iterations (RMW rounds) | `ITERATIONS` | **2¹⁹ (524,288)** | Dependency-chain length; ~64 MiB DRAM traffic/hash at 64 B width |
| Access width | `ACCESS_BYTES` | **64 B** | One cache line; the CPU/GPU balance knob (§5.4) |
| Accumulator | — | **512 bit** | Four 128-bit AES lanes / eight u64s |
| Mixing | — | **1 AES round + int mul/xor/rot** | Integer-only; FP banned (§4.3) |
| Init keystream | — | **BLAKE3 XOF** | Fills the pad; part of the memory cost |
| Finalizer | — | **BLAKE3-256 over acc ‖ full pad** | SHA3-256/SHA-256 as review alternates |
| Seed re-key cadence | — | **per block** | Simple; nothing precomputable across blocks |
| Difficulty/target | — | **256-bit compact target** | Replaces the coarse leading-hex-digit rule; bundled into the same consensus change |
| Endianness | — | **little-endian, fixed-width** | Pinned by test vectors (§8) |

### 5.2 Cache behavior

At 16 MiB the working set exceeds every mainstream L2 and most single-CCX L3
slices, so the dependency-chained accesses of §4.2 pay DRAM (or L3-miss)
latency on the reference CPUs — that latency *is* the unit of work. Large-L3
parts (Ryzen X3D) keep a few pads resident and enjoy a legitimate consumer
advantage of roughly their latency ratio, which is acceptable and even
desirable (it rewards exactly the gaming hardware we target). The achievable
hashrate of any device is approximately:

```
H ≈ min( memory_bandwidth / bytes_per_hash ,
         concurrent_pads / (ITERATIONS × effective_access_latency) )
```

so both bandwidth and latency appear, satisfying goal 5.

### 5.3 GPU friendliness (RTX 3060 floor)

- 16 MiB per in-flight hash × the pads a 12 GB card can hold (~700) is more
  than enough parallelism to saturate ~360 GB/s of VRAM bandwidth; the card
  operates bandwidth-bound, which is its natural strength.
- 64-byte accesses coalesce into full memory transactions; the AES round and
  64-bit integer ops map directly onto GPU integer pipelines.
- A datacenter GPU (A100/H100) beats a 3060 roughly by its bandwidth ratio
  (~4–5×) — inside the same band as the ASIC target, i.e., no cliff.
- Below 8 GB VRAM a card can still mine with fewer in-flight pads; it simply
  earns proportionally less. Nothing breaks.

### 5.4 CPU friendliness

- AES-NI + 25–128 MB L3 + deep out-of-order windows make the §3.2 CPUs
  first-class: one hash per core, 8–24 in flight, 128–384 MiB total —
  trivial on a 32–64 GB machine.
- The integer multiply/rotate path keeps scalar ALUs busy during the memory
  stalls, so CPUs are not purely idle on misses.

**The CPU-vs-GPU dial.** `SCRATCHPAD_BYTES` (up ⇒ CPU/big-cache) and
`ACCESS_BYTES` (up ⇒ GPU/bandwidth) trade CPU and GPU optimality. There is
no setting where they are *exactly* equal; v1 targets "both within a
single-digit factor of each other and of the best hardware," and the knobs
let a future v1.x retune from live data without a structural redesign
(§9).

### 5.5 Verification cost for nodes

VeltrisHash is **symmetric**: verifying a nonce costs one evaluation —
initialize 16 MiB, run 2¹⁹ chained RMW rounds, finalize over the pad. On a
reference CPU core this is on the order of **5–20 ms** (dominated by
~64 MiB of dependent DRAM traffic plus two 16 MiB streaming passes).

- **Per-block validation:** negligible at a 150 s block target.
- **Full-chain re-validation:** the real cost. Veltris re-validates the
  whole chain on load; at ~10 ms/block, 100k blocks ≈ 17 minutes single-
  threaded. Mitigations (required in the implementation phase): parallel
  verification across cores; a persisted **PoW-verified marker** in the
  index so clean reloads skip re-hashing already-verified history; optional
  checkpoint/`assumevalid` for deep history.
- **Difficulty representation:** the current rule (hash must start with
  `difficulty` hex zeroes) steps in 16× jumps. VeltrisHash v1 bundles a move
  to a **256-bit compact target** (`digest ≤ target`), with the existing
  windowed ±step retarget re-expressed against that target, so difficulty
  tracks the 150 s block time smoothly. One consensus break, not two.

### 5.6 Quantified ASIC-advantage target

The design target, stated as a falsifiable number: a purpose-built
VeltrisHash machine should achieve **no more than 1.5×–5×** the
hashes/joule and hashes/dollar of a well-tuned §3.2 gaming PC.

Why this is credible: per §4.2 the floor of every hash is a serial chain of
~2¹⁹ dependent DRAM accesses over a private 16 MiB pad. An ASIC can strip
control overhead, integrate memory controllers, and use HBM — worth roughly
1.5×–3× in latency/bandwidth-per-watt — but it must buy the same DRAM/HBM
market as everyone else, and putting the pads in on-die SRAM costs more
silicon per hash-engine than the engine itself. If measurements ever show
the advantage escaping this band, the §9 escalation path (32 MiB option,
then v2) activates.

---

## 6. Tradeoffs

- **RAM requirement (miners/nodes):** 16 MiB per concurrent hash. A
  16-thread CPU miner: 256 MiB. A node verifying on 8 threads: 128 MiB.
  Under 1 % of a §3.2 machine — a *feature* against botnets and memoryless
  ASICs, a non-issue for legitimate participants.
- **VRAM requirement (GPU miners):** ~700 pads fit in a 3060's 12 GB;
  smaller cards run proportionally fewer. VRAM capacity and bandwidth —
  not shader count — become the GPU scaling limits. Intended.
- **Mobile / light-node implications:** the biggest cost, and it grew with
  the pad size: verifying one header's PoW now costs 16 MiB + ~10 ms instead
  of one SHA-256. SPV/mobile clients must (a) verify only recent headers,
  (b) rely on checkpoints/`assumevalid` for depth, or (c) delegate deep
  verification to a full node. The P26/P27 header + Merkle machinery is
  unchanged; only the PoW check inside header validation is heavier. This is
  inherent to memory-hard PoW and must be documented for light-client
  authors.
- **Pool mining implications:** structurally unchanged — the Phase 34/36
  template + share model still applies; shares are VeltrisHash outputs
  meeting an easier target. But share *verification* now costs the pool
  ~10 ms + 16 MiB each, so the pool must: verify cheap structural fields
  first (exactly Phase 36's `validate_share` ordering), cap per-miner share
  rate, and size share difficulty so honest share flow stays in the tens
  per second per pool, not thousands.
- **DoS risks:** (1) *PoW-spam:* attacker submits structurally valid but
  wrong-PoW blocks/shares to force 10 ms verifications. Mitigation: all
  cheap checks (height, prev-hash, difficulty field, merkle match,
  signatures if cheaper) run first; per-peer rate limits + the P31
  misbehavior/ban machinery score PoW failures heavily. (2) *Memory
  exhaustion:* verification memory is bounded (pads per verify thread) and
  freed immediately; cap concurrent verifications. (3) *Restart
  amplification:* full re-validation cost on load — solved by the persisted
  verified-marker (§5.5).
- **Consensus-upgrade risk:** any PoW change is a validity-rule change.
  Pre-mainnet there is no live chain to split, which is exactly why this
  ships before genesis. The residual risks are implementation risks:
  cross-platform bit-exactness (addressed by the integer-only rule §4.3 and
  the mandatory vectors §8) and the difficulty-representation migration
  (bundled, tested once).

---

## 7. Comparison of options

| Property | RandomX-like | Equihash-like | **Custom VeltrisHash v1** |
|---|---|---|---|
| Core idea | Random VM programs over a 2 GB dataset / 256 MB cache | Memory-hard birthday/collision search (Wagner) | Dependency-chained scratchpad RMW + AES + BLAKE3 |
| Memory model | 2 GB dataset (fast) or 256 MB cache (light) per hasher | ~50 MB–2 GB solve, cheap verify | **8–32 MiB (16 MiB mainnet) per in-flight hash** |
| Best device today | **CPU** (deliberately GPU-hostile) | **GPU** (bandwidth-friendly) | **Both** consumer CPU *and* GPU by design |
| Verify cost | ~ms, needs 256 MB cache resident | **Asymmetric: cheap verify** | Symmetric ~5–20 ms, 16 MiB |
| Determinism risk | High (JIT VM + FP semantics) | Medium (parameter fragility) | **Low (integer-only, fixed encoding, §8 vectors)** |
| ASIC resistance | Strong | Moderate (Equihash ASICs exist) | Targeted **1.5×–5×** band; §9 escalation if exceeded |
| Light-client cost | High | **Low** | Medium (16 MiB + ~10 ms per header) |
| Implementation complexity | **Very high** (JIT, VM, FP) | High (Wagner, params) | **Medium** (scratchpad loop + AES + BLAKE3) |
| Fit to Veltris goals | Fails goal 2 (no GPUs) | Weak on CPUs | Meets goals 1–6; goal 7 acceptable with mitigations |

- **RandomX-like:** the strongest CPU/ASIC story, but *intentionally*
  GPU-hostile (fails the RTX 3060 goal) and its faithful implementation — a
  JIT'd VM with reproducible floating-point — is enormous and historically
  the richest source of consensus bugs in this space.
- **Equihash-like:** cheap asymmetric verification (the best light-client
  story) and GPU-friendly, but weak on CPUs, parameter-fragile, and real
  Equihash ASICs already shipped — evidence its resistance band is worse
  than our target.
- **Custom VeltrisHash v1:** the only option that *by construction* keeps
  both consumer CPUs and consumer GPUs competitive, is integer-only end to
  end, has a tractable and auditable implementation, and reuses primitives
  (AES, BLAKE3) and header fields Veltris already has. Costs: heavier
  full-node/light-client verification and *targeted* rather than maximal
  ASIC resistance — both accepted and mitigated above.

---

## 8. Mandatory test vectors (blocking requirement for mainnet)

Because VeltrisHash v1 is consensus-critical and integer-exact, a frozen
**reference test-vector suite is a hard gate**: **no mainnet genesis until
the Rust implementation reproduces every vector bit-for-bit**, and the
vectors ship in-repo so every future refactor re-proves conformance in CI.

### 8.1 Reference input fields (one vector = one full evaluation)

Each vector fixes every input the function consumes:

| Field | Type / encoding | Example |
|---|---|---|
| `network_magic` | u32, little-endian | `0x564C5444` (devnet) |
| `height` | u64, little-endian | `1` |
| `prev_hash` | 32 raw bytes (the previous block hash) | genesis hash bytes |
| `merkle_root` | 32 raw bytes | coinbase-only root |
| `timestamp` | u64, little-endian | `1_735_689_600` |
| `nonce` | u64, little-endian | `0`, `1`, `0xFFFF_FFFF_FFFF_FFFF`, … |
| `scratchpad_bytes` | u32 | `8 MiB`, `16 MiB`, `32 MiB` |
| `iterations` | u32 | `2¹⁹` (plus a reduced `2¹⁰` CI tier) |

### 8.2 Expected output format

For every vector, the suite records the expected values of **each pipeline
stage**, not just the final digest, so a failure localizes immediately:

```json
{
  "name": "v1-devnet-16MiB-nonce0",
  "inputs": { "...": "all fields of §8.1, hex-encoded" },
  "expected": {
    "per_block_key": "32-byte hex",
    "seed":          "32-byte hex",
    "pad_init_head": "first 64 bytes of the initialized pad, hex",
    "pad_init_tail": "last 64 bytes of the initialized pad, hex",
    "acc_after_1024_iters": "64-byte hex (early-loop checkpoint)",
    "acc_final":     "64-byte hex",
    "pad_digest":    "BLAKE3-256 of the final pad, hex",
    "digest":        "final 32-byte PoW output, hex"
  }
}
```

The final `digest` is 32 bytes, rendered as 64 lowercase hex characters,
compared against the 256-bit compact target with `digest ≤ target`
(big-endian numeric comparison).

### 8.3 Required coverage

The frozen suite MUST include at minimum:

1. All three scratchpad sizes (8/16/32 MiB) at full iterations.
2. A reduced-iteration (e.g. 2¹⁰) tier for fast CI on every commit.
3. Edge nonces (`0`, `1`, `u64::MAX`) and edge timestamps.
4. All three `network_magic` values — proving cross-network domain
   separation (same block, different magic ⇒ different digest).
5. A vector pair differing only in one `merkle_root` bit (SPV commitment).
6. Hardware-AES vs bitsliced-AES fallback equality on every vector.
7. Cross-platform runs (x86-64 Windows/Linux, ARM64) in CI, all
   bit-identical.

**Rust requirement:** the vectors must be committed to the Veltris repo as
data plus `#[test]`s *before* any mainnet genesis, and the implementation
phase is not "done" until they pass on all CI platforms.

---

## 9. Future-upgrade plan (PoW lifecycle policy)

1. **VeltrisHash v1 at mainnet.** Mainnet genesis launches with VeltrisHash
   v1 at the 16 MiB recommended parameters. The SHA-256 PoW never reaches
   mainnet; it remains a devnet/testnet artifact of the pre-launch phases.
2. **Built-in first escalation: parameters, not algorithm.** If ASIC or
   repurposed-datacenter advantage is *measured* approaching the top of the
   1.5×–5× band, the first response is the reserved **32 MiB high-security
   scratchpad** (and/or an `ITERATIONS` bump) — a parameter change within
   the same audited algorithm, activating at a scheduled height.
3. **VeltrisHash v2 only if advantage becomes excessive.** A full algorithm
   replacement (v2 — e.g., RandomX-grade program randomization) is triggered
   **only** by sustained evidence that custom hardware exceeds the target
   band despite the parameter escalation — e.g., credibly >5× efficiency or
   a single-vendor hashrate majority. v2 would follow the same discipline as
   v1: written spec first, frozen vectors, then code.
4. **Avoid frequent PoW changes.** Each PoW change taxes every honest
   participant (re-tuned miners, re-audited code, upgrade coordination) and
   is itself a centralization risk (whoever controls the change schedule
   controls the miners). Veltris therefore commits to changing PoW **only**
   on measured evidence per (2)–(3), never on rumor or a fixed timer, and to
   announcing any activation height far in advance.

---

## 10. Consensus & rollout notes (for the future implementation phase)

- Replaces the SHA-256 PoW inside block hashing/validation
  (`Block::compute_hash`'s PoW role, `hash_meets_difficulty`,
  `Chain::validate_next_block`, `Block::validate`). Transaction ids, the
  Merkle tree, addresses, and signatures are **unchanged**.
- **No new header fields.** All seed inputs already exist (§4.5).
- **Difficulty semantics change** (leading-hex-digit → 256-bit compact
  target); retarget window/cadence preserved, re-expressed against the
  target. One bundled break.
- **Pre-mainnet, so ship before genesis.** If ever proposed post-launch it
  is a coordinated hard fork at an activation height, with old data
  invalidated (as in P11/P27).
- Implementation phase must deliver: the reference Rust implementation with
  hardware-AES and bitsliced paths; the frozen §8 test-vector suite passing
  on all CI platforms; parallel + marker-cached chain verification (§5.5);
  the difficulty/target migration; and pool/miner updates (Phases 34–36
  binaries) to the new hash and share targets.

*End of VeltrisHash v1 design draft rev. 2 — specification only; no code in
this phase.*
