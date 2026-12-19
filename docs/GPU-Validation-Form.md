# GPU Validation Form

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Focused GPU validation for beta testers. Records **only non-identifying**
hardware/result data — **no identity, no wallet information**. Use the collector
script or fill the fields manually, then submit through the private channel.

## Automated collector

From the folder containing `gpu-miner.exe`:

```powershell
pwsh deploy/gpu-validation.ps1 -Bin .\gpu-miner.exe
```

It writes a git-ignored `gpu-validation-<timestamp>.txt`, sanitizes IPs and user
paths, and prints the result. Review it, then submit its contents.

## Fields collected

| Field | How |
|---|---|
| `gpu_model` | `nvidia-smi` (or state your GPU model) |
| `driver_version` | `nvidia-smi` |
| `cuda_available` | `nvcc --version` / runtime present / not detected |
| `verify_gpu` | `gpu-miner --verify-gpu` → PASS/FAIL (bit-for-bit vs. frozen vectors) |
| `benchmark_rate` | `gpu-miner --benchmark` → H/s |
| `mining_result` | success / failure mining on the beta network |
| `crash_device` | any crash, CUDA error, out-of-memory, or device-lost behavior |
| `errors` | relevant error lines, **sanitized** (no IPs/paths/identity) |

## Manual template

```
gpu_model:        <e.g. RTX 4070>
driver_version:   <e.g. 552.22>
cuda_available:   <release X.Y | runtime only | not detected>
verify_gpu:       <PASS | FAIL>
benchmark_rate:   <NNN H/s>
mining_result:    <success | failure - detail>
crash_device:     <none | device-lost | CUDA error | OOM - detail>
errors:           <sanitized lines, or none>
```

## Notes

- **Non-CUDA / AMD GPUs:** the miner falls back to CPU. Still submit the form —
  set `verify_gpu` from the CPU fallback (it should PASS bit-for-bit) and note
  the GPU model so we track compatibility.
- **Never** include your wallet file, private key, IP address, or personal
  identity. The collector strips IPs and user paths automatically; double-check
  before submitting.
- `gpu-validation-*.txt` is git-ignored so results never get committed.
