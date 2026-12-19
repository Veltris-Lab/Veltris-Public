# GPU Miner (CUDA)

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

> **Prototype stack only.** Everything on this page drives the legacy `node`
> binary's HTTP mining API (`/mining/template`, `/mining/submit`, `/pool/*`).
> The current node, `veltris-node`, does not serve that API: it mines on the CPU
> with `veltris-node start --mine`, and **no external CPU, GPU, or pool miner
> works with it yet.** See the [README](../README.md#mining).

Veltris ships a CUDA GPU miner that reproduces VeltrisHash **bit-for-bit** against
the CPU reference and frozen vectors.

- **Build:** [GPU-Miner-Build.md](GPU-Miner-Build.md) (requires the CUDA toolkit / `nvcc`).
- **Design:** [GPU-Miner-Design.md](GPU-Miner-Design.md).
- **Verify correctness (do this first):** `gpu-miner --verify-gpu`
- **Benchmark:** `gpu-miner --benchmark`
- **Mine:** `gpu-miner --rpc 127.0.0.1:9800` (or `--pool <host:port>`).

Without CUDA, `gpu-miner` builds a correct CPU fallback. GitHub-hosted CI runners
have no GPU; GPU validation is manual/self-hosted — see [Testing.md](Testing.md).
