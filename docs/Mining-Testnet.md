# Veltris (VLTR) — Mining the Testnet

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Test coins have **no value**. Mining the testnet is for exercising the network,
your hardware, and the software — nothing else.

**Read this first — which miner mines what:**

| Miner | Algorithm it computes | Testnet (SHA-256) | Devnet (VeltrisHash) |
|---|---|:--:|:--:|
| `miner` (CPU) | follows the node's template (SHA-256 **or** VeltrisHash) | ✅ | ✅ |
| `pool` + miners | follows the node's template | ✅ | ✅ |
| `gpu-miner` (CUDA) | **VeltrisHash only** | ❌ (refuses SHA-256) | ✅ |

> The public **testnet mines SHA-256**. Use the **CPU `miner`** or the **pool**.
> The **`gpu-miner` targets VeltrisHash networks (devnet today)** — pointed at a
> SHA-256 testnet node it exits with
> `template advertises SHA-256; gpu-miner supports VeltrisHash networks only`.
> That is expected, not a bug. See "GPU miner" below for how to validate GPU
> mining on devnet.

Verify your binaries before running anything: see
[Release-Verification.md](Release-Verification.md).

---

## 1. CPU miner (testnet)

The CPU miner pulls a work template from a running node's RPC, grinds the nonce
with the template's algorithm (SHA-256 on testnet), and submits solved blocks
back to that node. Rewards go to the **node's** wallet.

```
# start (or point at) a testnet node with RPC on 127.0.0.1:8745, then:
miner --rpc 127.0.0.1:8745 --threads 4 --poll-interval 2
```

| Flag | Meaning | Default |
|---|---|---|
| `--rpc <host:port>` | node RPC to mine against | `127.0.0.1:8645` (devnet) — set `…:8745` for testnet |
| `--threads <n>` | worker threads (start at your core count) | 1 |
| `--poll-interval <secs>` | how often to refresh the template | 2 |

Testnet genesis difficulty is only 3 hex digits, so a modern CPU finds early
blocks in well under a second; difficulty retargets every 100 blocks toward the
150 s target block time.

## 2. GPU miner (VeltrisHash / devnet) — CUDA

The `gpu-miner` computes **VeltrisHash**, the memory-hard algorithm. Today that
means **devnet**. It is the tool to validate your GPU, benchmark VeltrisHash,
and prepare for a future VeltrisHash testnet.

### CUDA requirements

- **NVIDIA GPU**, Ampere (RTX 30xx, `sm_86`) or Ada (RTX 40xx, `sm_89`) — other
  archs run via JIT from embedded PTX.
- **NVIDIA driver** recent enough for your CUDA toolkit.
- **CUDA Toolkit** (`nvcc`) + the **MSVC C++ build tools** — required to
  *compile* the GPU backend. `build.rs` finds `nvcc` via `CUDA_PATH\bin` or
  `PATH`. Without the toolkit, `gpu-miner` still builds and runs on a **CPU
  fallback** backend (correct, just slow).
- VRAM ≥ the scratchpad you select (8–32 MiB per hash context — tiny; VeltrisHash
  is bandwidth/latency-bound, not capacity-bound).

Confirm the toolkit: `nvcc --version` prints a version, and the release build log
shows `CUDA toolkit found — gpu-miner built with the CUDA GPU backend`.

### verify-gpu (do this before trusting any GPU result)

```
gpu-miner --verify-gpu
```

Runs every frozen VeltrisHash test vector through the active backend and checks
the digest **bit-for-bit** against the reference. It must print:

```
all vectors match: backend reproduces VeltrisHash bit-for-bit.
```

The banner also states the backend: `backend: CUDA — CUDA backend active` means
the GPU is in use; `CPU fallback` means the toolkit was absent at build time.
**A GPU result is only trustworthy after `--verify-gpu` passes.** Every solution
the miner submits is additionally re-verified on the CPU before it goes to the
node, so a miscomputing GPU can never submit an invalid block.

### Benchmark and interpreting it

```
gpu-miner --benchmark
```

Reports hashes/second for the devnet (reduced) and the 8/16/32 MiB scratchpad
sizes. How to read it:

- **Higher H/s is better.** VeltrisHash is deliberately memory-latency bound, so
  rates are far lower than SHA-256 — that is the point (ASIC/again-farm
  resistance), not a defect.
- Rates **fall as the scratchpad grows** (8 → 16 → 32 MiB): more memory traffic
  per hash. A roughly linear drop is healthy.
- If the "GPU" rate is within a small factor of a single CPU core, you are almost
  certainly on the **CPU fallback** — recheck the backend banner and your CUDA
  toolkit.

### Expected hashrates (rough, hardware-dependent)

VeltrisHash is memory-hard, so these are **orders of magnitude** below SHA-256.
Indicative only — validate on your own card with `--benchmark`:

| Hardware | VeltrisHash (16 MiB) | Notes |
|---|---|---|
| RTX 4060 (validated in Phase 47) | tens of kH/s range | Ada `sm_89`, CUDA backend |
| RTX 30xx | similar order | Ampere `sm_86` |
| CPU fallback (single core) | ~hundreds of H/s | correctness reference, not for mining |
| SHA-256 CPU (testnet, for contrast) | millions of H/s | different algorithm entirely |

Do not compare VeltrisHash H/s to SHA-256 H/s — they are different work.

### Running (devnet)

```
gpu-miner --rpc 127.0.0.1:8645 --batch-size 65536 --contexts 1
# or against a pool:
gpu-miner --pool 127.0.0.1:8555
```

Short, batched kernel launches keep the OS GPU watchdog (TDR) happy; `--contexts`
controls parallel scratchpads, `--batch-size` the nonces per launch.

## 3. Pool miner

The pool sits between miners and a node: miners submit easier **shares**, and the
pool forwards network-valid solutions to the node.

```
# run the pool against a testnet node:
pool --rpc 127.0.0.1:8745 --port 8555 --share-difficulty 2

# point CPU miners at the pool's RPC (same miner binary, pool's port):
miner --rpc 127.0.0.1:8555 --threads 4
```

- `--share-difficulty` must be **below** the network difficulty so shares arrive
  often; the pool only relays shares that also meet the real network target.
- `GET /pool/stats` shows per-miner share counts.

---

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `gpu-miner` exits: *"template advertises SHA-256…"* | Expected on testnet. GPU miner is VeltrisHash-only; use the CPU `miner`/pool for testnet, or point `gpu-miner` at a **devnet** node. |
| Banner says `CPU fallback` | CUDA toolkit was missing at build time. Install the CUDA Toolkit + MSVC tools and rebuild; confirm with `nvcc --version`. |
| `--verify-gpu` reports a mismatch | Do **not** mine. The backend is not consensus-correct (bad driver/toolkit/overclock). Reset clocks, update the driver, rebuild. |
| `cannot reach <host>` | The node RPC isn't up or the port is wrong (testnet RPC is 8745, devnet 8645). |
| No blocks found | Check the node is on the right network and syncing (`GET /health`, `GET /ready`); verify `--threads` > 0. |
| GPU screen freezes / driver resets | TDR watchdog tripped by too-long a launch. Lower `--batch-size`. |
| Windows: build fails with `LNK1104` | Antivirus (e.g. Norton) locked a binary. Add a build-folder exclusion or bump the crate version and rebuild. |

Never share your `wallet.json` or any private key. Mining pays the **node's**
wallet — back it up and keep it secret even on testnet.
