# Building and running the Veltris GPU miner (`gpu-miner`)

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The `gpu-miner` binary is a CUDA-first, NVIDIA-only GPU miner for VeltrisHash. It
is designed against the RTX 3060 12 GB floor and runs on Windows. This document
covers prerequisites, the two build modes (GPU vs CPU fallback), and how to run
it. See [`GPU-Miner-Design.md`](GPU-Miner-Design.md) for the architecture.

---

## ✅ CUDA hardware-validation status: **VALIDATED / PASS** (Phase 47, 2026-07-10)

The CUDA GPU backend is **hardware-validated** on this machine. Working setup:

| Item | Value |
|---|---|
| GPU | NVIDIA GeForce RTX 4060 8 GB (Ada, **sm_89**) |
| Driver | a current NVIDIA driver |
| CUDA Toolkit | **13.3** (`nvcc` V13.3.73); runtime DLL reports 13.1 (driver-provided `cudart`) |
| Host compiler | Visual Studio 2022, MSVC v143 **14.44.35207** (x64) |
| `gpu-miner` backend | **CUDA GPU (RTX 4060, ~365 contexts) — CUDA backend active** |

**Validation results (all PASS):**
- `--verify-gpu`: all **9 frozen vectors** reproduced bit-for-bit **on the GPU**.
- `cargo test` (cuda build): **256 tests pass**, including
  `cuda_backend_matches_cpu_and_frozen` — the real GPU backend equals the CPU
  reference across devnet-reduced + 8/16/32 MiB × all three network magics ×
  edge nonces (0/1/u64::MAX).
- Real devnet mine: the CUDA miner mined and submitted **real devnet blocks**
  that the node **accepted**; RPC `/tip` and the explorer both showed them
  (0 rejected, 0 CPU-verify failures, 0 device-lost).
- Benchmark (release, reduced-iter tiers): devnet ~136k H/s; 8 MiB ~294 H/s;
  16 MiB ~147 H/s; 32 MiB ~71 H/s (32 MiB auto-reduced to fit 8 GB VRAM).
- **30-minute soak** (devnet, continuous CUDA mining): **164 blocks accepted**,
  **0** rejected, **0** CPU-verify failures, **0** device-lost / driver resets,
  clean stop, 0 leftover processes. Max temp **56 °C**. Hashrate settled from
  ~6.6M H/s (low difficulty) to ~308k H/s as devnet difficulty auto-ratcheted up
  (more search waves per block) — stable, not drifting toward failure.

> **Build gotcha that mattered:** nvcc 13.3's *default* GPU architecture fails
> to compile this kernel under cargo. `build.rs` therefore pins
> `-gencode arch=compute_86,code=sm_86 -gencode arch=compute_89,code=sm_89`
> (+ PTX). This covers the RTX 30xx (sm_86) and 40xx (sm_89) target cards. If you
> build for a different NVIDIA arch, add its `-gencode` in `build.rs`.

---

> **Consensus is unchanged.** The GPU recomputes the exact hash from
> [`src/veltrishash.rs`](../src/veltrishash.rs); every GPU-found solution is
> re-verified on the CPU with the reference hasher before it is submitted.

---

## 1. Two build modes

The build **never fails for lack of CUDA.** `build.rs` looks for the CUDA
toolkit (`nvcc`) and picks one of two modes automatically:

| Mode | When | What runs |
|---|---|---|
| **CUDA GPU backend** | `nvcc` is found (CUDA toolkit installed) | `cuda/veltrishash.cu` is compiled and linked; `gpu-miner` mines on the GPU |
| **CPU fallback** | `nvcc` not found | `gpu-miner` builds and runs on a bit-identical CPU backend (the reference hasher) |

You can tell which you got from the build output (`cargo:warning=...`) and from
the miner's banner line (`backend: CUDA GPU (...)` vs `backend: CPU fallback`).

To **force** the CPU fallback even on a CUDA machine (CI parity / debugging):

```
set VELTRIS_DISABLE_CUDA=1        # Windows cmd
$env:VELTRIS_DISABLE_CUDA = "1"   # PowerShell
```

---

## 2. Prerequisites

### Always required
- **Rust** (the toolchain this repo already uses).
- An **NVIDIA driver** — provides `nvidia-smi`, which the miner uses to report
  GPU name, VRAM, temperature, and power even on the CPU-fallback build.

### 2.1 Exact steps to install the GPU-backend toolchain (the validation PC: RTX 4060, Windows 11)

Two things are needed — the MSVC C++ compiler (nvcc drives `cl.exe` on Windows)
and the CUDA Toolkit. The RTX 4060 is `sm_89`, supported since CUDA 11.8, and the
installed driver already supported the CUDA version used, **so no driver change is needed**.

**Step 1 — MSVC C++ build tools (required first; CUDA's installer checks for it):**
- Download "Build Tools for Visual Studio 2022" (or full VS 2022 Community):
  <https://visualstudio.microsoft.com/downloads/>
- In the installer, check the **"Desktop development with C++"** workload
  (gives MSVC v143 `cl.exe` + the Windows 11 SDK). Install.

**Step 2 — NVIDIA CUDA Toolkit** (recommended **13.1** to match the driver; **12.6**
is a fine conservative alternative — both support `sm_89` on a current driver):
- Download: <https://developer.nvidia.com/cuda-downloads> → **Windows → x86_64 →
  11 → exe (local)**. For a specific version use the archive:
  <https://developer.nvidia.com/cuda-toolkit-archive>
- Run the installer. **Express** is fine. If you use **Custom**, you may UNCHECK
  the bundled display driver to keep your working driver. The installer sets
  `CUDA_PATH` and adds `%CUDA_PATH%\bin` to `PATH`.

**Step 3 — open a NEW terminal** (so PATH/CUDA_PATH refresh) and verify:
```
nvcc --version           # should print "release 13.1" (or 12.6)
echo %CUDA_PATH%         # C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13.1
nvidia-smi               # confirms the RTX 4060 + driver
```
`build.rs` locates `nvcc` via `%CUDA_PATH%\bin\nvcc` first, then `PATH`.

**Step 4 — (optional, faster startup) native arch for the 4060:** add
`-gencode arch=compute_89,code=sm_89` to the `nvcc` args in `build.rs`. Not
required — the default build JIT-compiles to the installed GPU.

### GPU compute capability
The kernel is written for Ampere/Ada consumer cards (RTX 30xx/40xx). The default
`nvcc` invocation compiles a portable build that JITs to the installed GPU. To
target a specific architecture for a small startup speedup, add a `-gencode`
flag in `build.rs` (e.g. `-gencode arch=compute_86,code=sm_86` for a 3060;
`sm_89` for a 4060/4070/4080/4090).

---

## 3. Building

```
# From the repo root (the Veltris checkout):
set CARGO_HTTP_CHECK_REVOKE=false        # only if your network needs a crates.io TLS workaround
cargo build --release --bin gpu-miner
```

- **Without the toolkit:** you'll see
  `warning: ... CUDA toolkit (nvcc) not found — gpu-miner will build with the CPU fallback backend.`
  This is expected and fine.
- **With the toolkit:** you'll see
  `warning: ... CUDA toolkit found — gpu-miner built with the CUDA GPU backend.`

`cargo build` / `cargo test` build every other binary and the whole test suite
unchanged; the CUDA path is isolated to `gpu-miner`.

---

## 4. Running

### Verify correctness (do this first on any new GPU/build)
```
gpu-miner --verify-gpu
```
Runs every frozen VeltrisHash test vector through the active backend and checks
each digest bit-for-bit. On the CUDA build this is the **hardware correctness
gate** — do not mine with a GPU that fails it. Exit code is non-zero on any
mismatch.

### Benchmark
```
gpu-miner --benchmark [--contexts <n>]
```
Reports hashrate at devnet and mainnet-class parameters. Use a **release** build
for meaningful numbers (a debug build is ~100× slower).

### Solo mining (against a local node)
```
gpu-miner --rpc 127.0.0.1:8645
```
Fetches `GET /mining/template`, grinds, submits `POST /mining/submit`.

### Pool mining
```
gpu-miner --pool 127.0.0.1:8646
```
Fetches `GET /pool/template`, mines to the pool's share target, submits
`POST /pool/submit_share`.

### Useful flags
| Flag | Meaning | Default |
|---|---|---|
| `--rpc <host:port>` | Node RPC (solo mode) | `127.0.0.1:8645` |
| `--pool <host:port>` | Pool endpoint (pool mode) | — |
| `--device <index>` | Which GPU | `0` |
| `--contexts <n>` | Parallel scratchpads (in-flight hashes). Auto-sized from free VRAM if omitted | auto |
| `--batch-size <n>` | Nonces per context per launch wave (keeps each launch under the Windows TDR watchdog) | `64` |
| `--power-limit-warning <watts>` | Warn if `nvidia-smi` reports power draw above this | — |
| `--verify-gpu` | Run the frozen-vector correctness gate and exit | — |
| `--benchmark` | Measure hashrate and exit | — |

---

## 5. Safety notes

- **Overclocking / undervolting / power limits are user-controlled** (driver,
  MSI Afterburner, etc.). Veltris does not manage them; the miner only prints a
  reminder and an optional `--power-limit-warning`.
- **VRAM safety:** the miner refuses to launch if `--contexts × scratchpad`
  would exceed ~85% of free VRAM, and refuses absurd context counts. Lower
  `--contexts` if you hit this.
- **Windows TDR:** the miner launches short, batched kernels (`--batch-size`) so
  no single launch trips the ~2 s display-driver watchdog. On a device-lost /
  driver-reset error it reports, recovers, and re-fetches the template rather
  than crashing.
- **No bad submissions:** a GPU miscompute (unstable OC, failing VRAM) is caught
  by the mandatory CPU re-verification and counted as a
  `CPU-verify fail`, never submitted.

---

## 6. Current status / limitations

**CUDA path status: VALIDATED / PASS** (see the banner at the top). The kernel
compiles with CUDA 13.3, the backend reports `backend: CUDA`, reproduces all
frozen vectors on the GPU, matches the CPU reference across the full matrix, and
mined real devnet blocks the node accepted.

> **Fresh-install env note:** right after installing the toolkit, an *already-open*
> terminal has a stale environment (no `CUDA_PATH`/PATH yet). Open a **new**
> terminal, or set the build env explicitly. On this machine the build was run
> from a shell that first called
> `"...\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat"`
> (so `nvcc` can find `cl.exe`) and set
> `CUDA_PATH=C:\Program Files\NVIDIA GPU Computing Toolkit\CUDA\v13.3` with
> `%CUDA_PATH%\bin` on `PATH` (so `nvcc` and, at runtime, `cudart` are found).

### 6.1 Re-validation checklist (re-run after any kernel change)
Confirm the GPU path end-to-end — **do not trust GPU-mined results until every
step passes:**

1. **Build enables CUDA:**
   ```
   set CARGO_HTTP_CHECK_REVOKE=false
   cargo build --release --bin gpu-miner
   ```
   Expect the build log line: `CUDA toolkit found — gpu-miner built with the CUDA GPU backend.`
2. **Backend is CUDA (not fallback):**
   ```
   cargo run --release --bin gpu-miner -- --verify-gpu
   ```
   The banner MUST read `backend: CUDA GPU (NVIDIA GeForce RTX 4060, ...)`. If it
   says `CPU fallback`, the toolkit was not detected — stop and fix §2.1. All 9
   frozen vectors must print `ok` (`9 passed, 0 failed`). Any mismatch = stop.
3. **Benchmark (release):** `cargo run --release --bin gpu-miner -- --benchmark`
   — reports devnet + 8/16/32 MiB reduced-iteration tiers (short launches, TDR-safe).
4. **Real devnet mine:** start a devnet node, then
   `cargo run --release --bin gpu-miner -- --rpc 127.0.0.1:8645` and confirm the
   node accepts a block (RPC `/health` height advances; explorer shows the block).
5. **Soak:** run the miner ≥30 min on devnet; watch for device-lost/driver resets,
   hash-rate drift, max temperature, and CPU-verification failures (must stay 0).

### 6.2 Design note
The kernel maps one warp per hash with lane 0 driving the pipeline
(correctness-first); cooperative use of all 32 lanes for the 64-byte loads, the
BLAKE3 passes, and the AES round is the next optimization and does not change the
digest. The CPU fallback is always available and is what runs on machines without
the toolkit.
