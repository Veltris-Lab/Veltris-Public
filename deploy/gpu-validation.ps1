# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Veltris - GPU validation collector (Windows PowerShell).
#
# Records ONLY non-identifying GPU validation data for the beta:
# GPU model, driver version, CUDA availability, verify-gpu result, benchmark
# rate, mining success/failure, crash/device-lost behavior, and sanitized error
# text. It collects NO identity and NO wallet information. Output goes to a
# git-ignored gpu-validation-<stamp>.txt for the tester to review + submit.
#
# Usage (from the folder containing gpu-miner.exe):
#   pwsh deploy/gpu-validation.ps1 -Bin .\gpu-miner.exe

param([string]$Bin = ".\gpu-miner.exe")
$ErrorActionPreference = "Continue"
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$out = "gpu-validation-$stamp.txt"
function Sanitize([string]$s) {
  if ($null -eq $s) { return "" }
  # strip IPs and user paths so submitted text carries no identity.
  ($s -replace '(\d{1,3}\.){3}\d{1,3}', '<ip>') -replace 'C:\\Users\\[^\\]+', 'C:\Users\<user>'
}

$lines = @("Veltris GPU validation  ($stamp)  [non-identifying]")

# GPU model + driver (nvidia-smi if present)
$gpu = "unknown"; $driver = "unknown"
$smi = Get-Command nvidia-smi -ErrorAction SilentlyContinue
if ($smi) {
  try {
    $q = & nvidia-smi --query-gpu=name,driver_version --format=csv,noheader 2>$null | Select-Object -First 1
    if ($q) { $parts = $q -split ','; $gpu = $parts[0].Trim(); $driver = $parts[1].Trim() }
  } catch {}
}
$lines += "gpu_model:        $gpu"
$lines += "driver_version:   $driver"

# CUDA toolkit/runtime availability
$cuda = "not detected"
if (Get-Command nvcc -ErrorAction SilentlyContinue) {
  $v = (& nvcc --version 2>$null | Select-String 'release') -join ' '
  if ($v) { $cuda = ($v -replace '.*release', 'release').Trim() }
} elseif ($smi) { $cuda = "runtime present (nvidia-smi), toolkit unknown" }
$lines += "cuda_available:   $cuda"

# verify-gpu (bit-for-bit against frozen VeltrisHash vectors)
$vraw = & $Bin --verify-gpu 2>&1 | Out-String
$verify = if ($vraw -match 'all vectors match') { "PASS" } elseif ($vraw -match 'FAIL|failed') { "FAIL" } else { "UNKNOWN" }
$lines += "verify_gpu:       $verify"

# benchmark rate (best H/s line)
$braw = & $Bin --benchmark 2>&1 | Out-String
$rate = "n/a"
foreach ($ln in ($braw -split "`n")) { if ($ln -match '([\d.]+)\s*H/s') { $rate = $Matches[1] + " H/s"; break } }
$lines += "benchmark_rate:   $rate"

# mining success + crash/device-lost heuristics from the captured output
$mining = if ($verify -eq "PASS") { "success (backend produces valid hashes)" } else { "see errors" }
$deviceLost = if (($vraw + $braw) -match 'device.?lost|CUDA error|out of memory|driver') { "possible device/driver issue - see errors" } else { "none observed" }
$lines += "mining_result:    $mining"
$lines += "crash_device:     $deviceLost"

# sanitized error text (any error/warn lines only)
$errs = @()
foreach ($ln in (($vraw + $braw) -split "`n")) { if ($ln -match 'error|fail|warn|panic') { $errs += (Sanitize $ln).Trim() } }
$lines += "errors (sanitized):"
if ($errs.Count) { $errs | Select-Object -First 20 | ForEach-Object { $lines += "  $_" } } else { $lines += "  none" }

$lines | Set-Content -Encoding UTF8 $out
Write-Host "wrote $out (review, then submit through the private channel)"
$lines | ForEach-Object { Write-Host $_ }
