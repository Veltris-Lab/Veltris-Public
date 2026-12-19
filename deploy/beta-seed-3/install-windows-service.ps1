# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Install Veltris beta seed #3 as an auto-restarting boot task (run as Administrator).
# Registers watchdog-seed-3.ps1 to start at boot and relaunch on exit.
param([string]$InstallDir = "C:\veltris\beta-seed-3")
$ErrorActionPreference = "Stop"
$watch = Join-Path $InstallDir "watchdog-seed-3.ps1"
if (-not (Test-Path (Join-Path $InstallDir "node.exe"))) { throw "node.exe not found in $InstallDir" }
if (-not (Test-Path $watch)) { throw "watchdog-seed-3.ps1 not found in $InstallDir" }
$tr = "powershell -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File " + '"' + $watch + '"'
schtasks /Create /F /TN "VeltrisBetaSeed3" /SC ONSTART /RL HIGHEST /RU SYSTEM /TR $tr
Write-Host "Installed VeltrisBetaSeed3. Start now: schtasks /Run /TN VeltrisBetaSeed3"
