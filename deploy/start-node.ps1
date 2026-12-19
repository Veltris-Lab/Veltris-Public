# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Start a Veltris testnet node (Windows PowerShell). Generates a wallet on first run.
$ErrorActionPreference = "Stop"

$Data     = if ($env:VELTRIS_DATA)    { $env:VELTRIS_DATA }    else { ".\data" }
$Network  = if ($env:VELTRIS_NETWORK) { $env:VELTRIS_NETWORK } else { "testnet" }
$Seeds    = if ($env:VELTRIS_SEEDS)   { $env:VELTRIS_SEEDS }   else { "seed1.testnet.example:9700,seed2.testnet.example:9700" }
$Bin      = if ($env:VELTRIS_BIN)     { $env:VELTRIS_BIN }     else { ".\node.exe" }
$WalletGen= if ($env:VELTRIS_WALLETGEN){ $env:VELTRIS_WALLETGEN } else { ".\wallet_gen.exe" }

New-Item -ItemType Directory -Force -Path $Data | Out-Null
if (-not (Test-Path "$Data\wallet.json")) {
  Write-Host "generating wallet at $Data\wallet.json"
  & $WalletGen --out "$Data\wallet.json"
}

& $Bin `
  --network $Network `
  --data $Data `
  --wallet "$Data\wallet.json" `
  --port 9700 --rpc-port 9800 --explorer-port 9801 `
  --headless `
  --seeds $Seeds `
  --log-level info --log-file "$Data\node.log"
