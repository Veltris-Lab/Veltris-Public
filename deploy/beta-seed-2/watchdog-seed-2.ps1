# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Watchdog for beta seed #2: relaunch node.exe if it exits (restart policy).
$ErrorActionPreference = "SilentlyContinue"
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
while ($true) {
  & (Join-Path $dir "node.exe") --config (Join-Path $dir "veltris.toml")
  Start-Sleep -Seconds 5   # let a killed port release before rebind (Windows)
}
