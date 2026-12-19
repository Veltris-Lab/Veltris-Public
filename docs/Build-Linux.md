# Building on Linux

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

> **Validation status:** the Linux build is exercised by the CI workflow, but the
> maintainers develop primarily on Windows. Report Linux-specific issues — help
> validating Linux is welcome. See [../ROADMAP.md](../ROADMAP.md).

## Prerequisites
- **Rust** stable (edition 2024) — install via <https://rustup.rs>.
- A C toolchain (`build-essential` / `gcc`) for linking.
- **Optional:** the **CUDA Toolkit** (`nvcc`) for `gpu-miner`.

## Build
```bash
# CPU-only:
VELTRIS_DISABLE_CUDA=1 cargo build --release
# With CUDA (nvcc on PATH):
cargo build --release
```
Binaries appear in `target/release/`.

## Test
```bash
cargo test
```

## Docker
See [Docker](Docker.md) and [`../deploy/Dockerfile`](../deploy/Dockerfile) for a
containerized CPU build.
