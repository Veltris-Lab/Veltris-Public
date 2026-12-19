# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Back up beta seed #3 chain data (wallet EXCLUDED unless -IncludeWallet).
param([string]$InstallDir="C:\veltris\beta-seed-3",[string]$Out="C:\veltris\backups",[switch]$IncludeWallet)
$ErrorActionPreference="Stop"
$data = Join-Path $InstallDir "beta-seed3-data"
if (-not (Test-Path $data)) { throw "data dir not found: $data" }
New-Item -ItemType Directory -Force -Path $Out | Out-Null
$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$stage = Join-Path $env:TEMP "vltr-bk-3-$stamp"
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item -Recurse -Force -Path (Join-Path $data '*') -Destination $stage -Exclude @("*wallet*.json","*.key","*.pem")
if ($IncludeWallet) { Copy-Item -Force (Join-Path $InstallDir "beta-seed3-wallet.json") $stage -ErrorAction SilentlyContinue }
$zip = Join-Path $Out "beta-seed3-$stamp.zip"
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip -Force
Remove-Item -Recurse -Force $stage
Write-Host "backup written: $zip (wallet included: $IncludeWallet)"
