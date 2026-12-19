# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Veltris - private BETA reset tooling (Windows PowerShell).
#
# Safely ends a private beta and prepares for a fresh public network. It:
#   1. (optional) stops local beta processes
#   2. archives beta chain data into a timestamped folder
#   3. preserves logs/reports WITHOUT wallet secrets or keys
#   4. verifies cross-network rejection (beta data cannot load as any public net)
#
# It DOES NOT generate a public mainnet genesis. Mainnet genesis is created only
# at the separately-announced launch, with its own reviewed parameters. See
# docs/Private-Beta.md (section 7) and docs/Fair-Launch-Policy.md.
#
# Usage:
#   pwsh deploy/beta-reset.ps1 [-DataDir beta-data] [-ArchiveRoot beta-archive] `
#                              [-StopProcesses] [-SkipVerify]

param(
  [string]$DataDir     = "beta-data",
  [string]$ArchiveRoot = "beta-archive",
  [switch]$StopProcesses,
  [switch]$SkipVerify
)

$ErrorActionPreference = "Stop"
$stamp   = Get-Date -Format "yyyyMMdd-HHmmss"
$archive = Join-Path $ArchiveRoot $stamp

Write-Host "=== Veltris private beta reset ($stamp) ==="

# 1. Stop local beta processes (opt-in - only touches local processes).
if ($StopProcesses) {
  Write-Host "-> stopping local beta processes (node/miner/gpu-miner/pool/faucet)"
  foreach ($p in @("node","miner","gpu-miner","pool","faucet")) {
    Get-Process -Name $p -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  }
} else {
  Write-Host "-> (skipping process stop; pass -StopProcesses to stop local beta processes)"
}

New-Item -ItemType Directory -Force -Path $archive | Out-Null

# 2. Archive beta chain data (moved, so it is no longer live).
if (Test-Path $DataDir) {
  Write-Host "-> archiving chain data '$DataDir' -> '$archive/chain-data'"
  # Copy the whole data dir EXCEPT wallet/key/seed material, then remove originals.
  $excluded = @("*wallet*.json","*.key","*.pem","*.wallet")
  Copy-Item -Path $DataDir -Destination (Join-Path $archive "chain-data") -Recurse -Force `
    -Exclude $excluded
  # Remove the live data dir so the beta cannot silently continue.
  Remove-Item -Path $DataDir -Recurse -Force
} else {
  Write-Host "-> no data dir '$DataDir' found (nothing to archive)"
}

# 3. Preserve logs & reports WITHOUT secrets.
Write-Host "-> preserving logs/reports (excluding wallets, keys, seeds)"
$reportDir = Join-Path $archive "reports"
New-Item -ItemType Directory -Force -Path $reportDir | Out-Null
Get-ChildItem -Path "." -Recurse -Include *.log,report.json,timeseries.csv,events.log `
    -ErrorAction SilentlyContinue |
  Where-Object { $_.FullName -notmatch "wallet|\.key$|\.pem$|BETA-SEEDS\.toml" } |
  ForEach-Object { Copy-Item $_.FullName -Destination $reportDir -Force -ErrorAction SilentlyContinue }

# Safety check: fail loudly if any secret slipped into the archive.
$leaked = Get-ChildItem -Path $archive -Recurse -ErrorAction SilentlyContinue |
  Where-Object { $_.Name -match "wallet" -or $_.Extension -in @(".key",".pem",".wallet") }
if ($leaked) {
  Write-Error "ABORT: secret-looking files found in archive: $($leaked.FullName -join ', ')"
  exit 1
}
Write-Host "   archive contains no wallet/key/seed files. OK"

# 4. Verify cross-network rejection (final gate). Requires the repo + cargo.
if (-not $SkipVerify) {
  if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Host "-> verifying cross-network rejection (cargo test --test cross_network)"
    $env:VELTRIS_DISABLE_CUDA = "1"
    cargo test --test cross_network
    if ($LASTEXITCODE -ne 0) { Write-Error "cross-network verification FAILED"; exit 1 }
    Write-Host "   cross-network rejection verified. OK"
  } else {
    Write-Host "-> cargo not found; skipping cross-network verification (run in the repo to verify)"
  }
} else {
  Write-Host "-> -SkipVerify set; skipping cross-network verification"
}

Write-Host ""
Write-Host "=== Beta reset complete ==="
Write-Host "archive: $archive"
Write-Host "NOTE: no public mainnet genesis was generated. Mainnet launches only"
Write-Host "      at the separately-announced time (see docs/Fair-Launch-Policy.md)."
