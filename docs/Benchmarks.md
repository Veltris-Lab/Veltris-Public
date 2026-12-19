# Benchmarks & Expected Performance

What to expect when running Veltris — startup, sync, and mining rates, plus
recommended and minimum hardware.

> **These are approximate, hardware-dependent, beta-stage figures**, not
> guarantees. Measure your own machine with `bench`, `gpu-miner --benchmark`, and
> `veltris status`. Numbers here were observed on the maintainers' Windows
> development hardware.

## The one thing that dominates hashrate: scratchpad size

VeltrisHash is **memory-hard** — each hash fills and chews through a scratchpad,
so throughput is set far more by the **network's scratchpad size** than by raw
clock speed. The same CPU can differ by ~4 orders of magnitude between networks:

| Network | Scratchpad | Iterations | Effect on hashrate |
|---|---|---|---|
| **devnet** | 8 KiB | 16 | very high (fits in L1/L2 cache) |
| **beta** | 64 KiB | 32 | high |
| **testnet** | — (SHA-256) | — | not memory-hard |
| mainnet-class (reference) | 16 MiB | 524 288 | low (RAM-bound) — see [VeltrisHash.md](VeltrisHash.md) |

Always compare rates **at the same parameters**. A "kH/s on devnet" number is not
comparable to an "H/s at 16 MiB" number.

## Expected startup

- **Node ready:** typically **well under a second** on a warm machine — the node
  opens its store, binds ports, and serves `/health` almost immediately.
- **Chain revalidation on load:** both storage formats **re-validate the full
  chain** at startup (`O(height)`). For a short beta chain this is negligible; for
  a very long chain expect a few seconds. Storage v2 (append-only) loads faster
  than v1 (`chain.json`) as the chain grows.
- **`veltris start` first run:** adds a moment to create the home folder, wallet,
  and config (one-time).

## Expected sync

- Sync is **header-first**, then blocks are fetched and validated; the network
  converges by cumulative-work fork choice.
- Wall-clock time depends on **chain height, peer bandwidth, and peer count** — it
  is bounded by how fast peers serve blocks and how fast your CPU validates them,
  not by a fixed rate. A fresh node on a healthy beta network catches up in
  seconds to low minutes.
- Seeds are retried with backoff + jitter and **never block startup**; a node can
  come up peerless and sync once a peer is reachable.
- Watch progress with `veltris status` or `GET /health` (`height`) and
  `GET /bootstrap` (seed reachability).

## Expected CPU mining

- VeltrisHash is **integer-only** (no floating-point or AVX requirement) and scales
  with core count via `--threads`.
- **Devnet (8 KiB):** roughly **~0.9 MH/s** aggregate on a modern multi-core
  desktop CPU (this is what `veltris start --mine cpu` shows on devnet).
- **Beta (64 KiB):** lower than devnet (larger scratchpad); still comfortably
  mineable on a normal CPU.
- **Mainnet-class (16 MiB):** memory-bound — expect **tens to hundreds of H/s per
  core**, dominated by memory bandwidth rather than clock.
- Measure with the `bench` binary (release build) at your target parameters.

## Expected GPU mining (CUDA)

- **Always run `gpu-miner --verify-gpu` first** — it reproduces the CPU reference
  **bit-for-bit**; only mine if it passes.
- Observed on an **NVIDIA RTX 3060 (8 GB)** at mainnet-class parameters:
  **~147 H/s at 16 MiB**, **~71 H/s at 32 MiB** (32 MiB auto-reduced to fit 8 GB
  VRAM). At devnet/beta scratchpad sizes the rate is far higher (kH/s range;
  tens of kH/s observed on an RTX 4060).
- Throughput is set by **memory bandwidth and how many scratchpads (`--contexts`)
  fit in VRAM**. The miner auto-sizes contexts to ~85% of free VRAM and refuses
  unsafe launches.
- Measure with `gpu-miner --benchmark`. Full detail:
  [GPU-Miner-Build.md](GPU-Miner-Build.md) · [GPU-Miner-Design.md](GPU-Miner-Design.md).

## Recommended hardware

| | Recommended |
|---|---|
| **CPU** | A modern multi-core x86-64 (4+ cores) for responsive validation and CPU mining |
| **RAM** | 4 GB+ (mainnet-class mining touches ~16 MiB of scratchpad per in-flight hash, plus the node's working set) |
| **Disk** | An SSD with headroom for chain growth (v1 rewrites `chain.json` per block; v2 appends to `blocks.dat`) |
| **GPU (optional)** | An NVIDIA CUDA GPU with enough VRAM for `contexts × scratchpad`; CUDA toolkit installed |
| **Network** | A stable connection; open the **P2P** port inbound if you want others to peer with you |

## Minimum hardware

| | Minimum |
|---|---|
| **CPU** | Any 64-bit CPU (integer-only PoW — no AVX/FP or special instructions required) |
| **RAM** | A few hundred MB for a node; more if you mine at large scratchpad sizes |
| **Disk** | Space for the chain and log file (grows over time) |
| **GPU** | None required — CPU mining and full-node operation need no GPU |
| **OS** | Windows x86_64 (validated). Linux builds are provided but not maintainer-validated. |

## How to reproduce these numbers

```bash
cargo build --release
target/release/bench                        # CPU hashing / node micro-benchmarks
target/release/gpu-miner --verify-gpu       # correctness (must pass before mining)
target/release/gpu-miner --benchmark        # GPU hashrate at each scratchpad size
veltris start --mine cpu --network devnet   # end-to-end CPU mining + live status
```

See [Testing.md](Testing.md) for the full harness reference and
[Mining-Testnet.md](Mining-Testnet.md) for additional rough hashrate notes.
