# Building on Windows

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

## Prerequisites
- **Rust** stable (edition 2024) — install via <https://rustup.rs> (MSVC toolchain).
- **Visual Studio Build Tools** (MSVC linker) — required by Rust on Windows.
- **Optional:** the **CUDA Toolkit** (for `gpu-miner`); building CUDA needs the
  MSVC environment (`vcvars64.bat`) on `PATH` so `nvcc` finds `cl.exe`.

## Build
```powershell
# CPU-only (no CUDA):
$env:VELTRIS_DISABLE_CUDA = "1"
cargo build --release

# With CUDA (from a Developer PowerShell / after calling vcvars64.bat):
cargo build --release
```
Binaries appear in `target\release\`.

## Test
```powershell
cargo test
```

## Notes
- If crates.io fetches fail with a revocation error, set
  `$env:CARGO_HTTP_CHECK_REVOKE = "false"`.
- Kill any running `node.exe`/`devnet.exe` before rebuilding (they lock the
  output).
- The GPU backend is optional; the CPU fallback is always built.
