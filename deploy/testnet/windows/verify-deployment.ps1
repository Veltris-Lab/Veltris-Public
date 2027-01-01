# Verify a Veltris deployment on Windows.
#
# Answers one question -- "is this node installed correctly, and is it well?" --
# with named checks, each PASS, WARN, or FAIL. Exit code 0 when nothing failed,
# 1 when something did. Safe to run against a node that is running, and safe to
# run against one that is not: it never writes to the data directory and never
# takes the directory lock.
#
# Examples:
#   .\verify-deployment.ps1 -Dir C:\veltris\node
#   .\verify-deployment.ps1 -Dir C:\veltris\node -ObserveUrl http://127.0.0.1:28446
#   .\verify-deployment.ps1 -Dir C:\veltris\node -Json

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string] $Dir,
    [string] $BinDir = '',
    # The node's operator surface. Empty means "read it from node.toml".
    [string] $ObserveUrl = '',
    # Warn below this much free space on the volume holding the data directory.
    [int] $MinFreeGb = 5,
    # Emit one JSON object instead of the table, for a harness to consume.
    [switch] $Json
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$results = New-Object System.Collections.ArrayList

function Add-Result {
    param([string] $Name, [string] $Status, [string] $Detail)
    [void] $results.Add([pscustomobject]@{ check = $Name; status = $Status; detail = $Detail })
}

function Resolve-NodeBinary {
    param([string] $BinDir)
    $candidates = @()
    if ($BinDir) { $candidates += (Join-Path $BinDir 'veltris-node.exe') }
    $candidates += (Join-Path $PSScriptRoot 'veltris-node.exe')
    $candidates += (Join-Path (Split-Path $PSScriptRoot -Parent) 'veltris-node.exe')
    # Two and three levels up as well, because the release bundle puts the
    # binaries at its root and these scripts under deploy/testnet/windows.
    # Without this an operator who unpacked the bundle and ran the obvious
    # command would be told the binary does not exist while it sits three
    # directories above the script.
    $up2 = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
    if ($up2) {
        $candidates += (Join-Path $up2 'veltris-node.exe')
        $up3 = Split-Path $up2 -Parent
        if ($up3) { $candidates += (Join-Path $up3 'veltris-node.exe') }
    }
    foreach ($c in $candidates) { if (Test-Path $c) { return (Resolve-Path $c).Path } }
    $onPath = Get-Command veltris-node -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    return $null
}

# ---- binary -----------------------------------------------------------------

$node = Resolve-NodeBinary -BinDir $BinDir
$binaryVersion = $null
# CAPTURED HERE, REPORTED AS THE NODE'S NETWORK ONLY WHERE node.toml IS KNOWN.
#
# `veltris-node version` prints the network this BUILD defaults to and that
# network's genesis. This block used to report the genesis line as `PASS
# network` immediately -- before the data directory had been looked at at all
# -- so a directory configured for one network was told, in the words of a
# passing check, the genesis of a different one. Run 53202499827 printed
#
#     PASS network   genesis 005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab
#
# for a directory whose own node.toml said `veltris-private-testnet-1`; that
# hash is the PUBLIC testnet's. A check that reports the wrong fact and calls
# it PASS is the cycle 12 shape, and verify-deployment.sh had it too.
$binaryNetwork = ''
$binaryGenesis = ''
if (-not $node) {
    Add-Result 'binary' 'FAIL' 'veltris-node.exe not found (pass -BinDir or put it on PATH)'
}
else {
    $out = & $node version 2>&1
    if ($LASTEXITCODE -ne 0) {
        Add-Result 'binary' 'FAIL' "veltris-node version exited $LASTEXITCODE"
    }
    else {
        $binaryVersion = ($out | Select-Object -First 1).ToString().Trim()
        Add-Result 'binary' 'PASS' "$node -- version $binaryVersion"
        $line = ($out | Where-Object { $_ -match '^network ' } | Select-Object -First 1)
        if ($line) { $binaryNetwork = ($line.ToString().Trim() -replace '^network\s+', '') }
        $line = ($out | Where-Object { $_ -match '^genesis ' } | Select-Object -First 1)
        if ($line) { $binaryGenesis = ($line.ToString().Trim() -replace '^genesis\s+', '') }
    }
}

# ---- data directory ---------------------------------------------------------

if (-not (Test-Path $Dir)) {
    Add-Result 'data directory' 'FAIL' "no such directory: $Dir"
}
else {
    $Dir = (Resolve-Path $Dir).Path
    Add-Result 'data directory' 'PASS' $Dir

    foreach ($f in @('node.toml', 'wallet.vwlt')) {
        $p = Join-Path $Dir $f
        if (Test-Path $p) { Add-Result "file $f" 'PASS' $p }
        else { Add-Result "file $f" 'FAIL' "missing: $p -- run install-node.ps1" }
    }

    $chain = Join-Path $Dir 'chain'
    if (Test-Path $chain) {
        $bytes = (Get-ChildItem $chain -Recurse -File -ErrorAction SilentlyContinue |
            Measure-Object -Property Length -Sum).Sum
        if (-not $bytes) { $bytes = 0 }
        Add-Result 'chain storage' 'PASS' ("{0:N1} MB in {1}" -f ($bytes / 1MB), $chain)
    }
    else {
        # Not a failure: a node that has never started has no chain directory.
        Add-Result 'chain storage' 'WARN' "no chain directory yet -- this node has not started"
    }

    # Free space, on the volume that actually holds the directory.
    try {
        $qualifier = (Split-Path -Qualifier $Dir)
        $drive = Get-PSDrive -Name $qualifier.TrimEnd(':') -ErrorAction Stop
        $freeGb = [math]::Round($drive.Free / 1GB, 1)
        if ($freeGb -lt $MinFreeGb) {
            Add-Result 'free space' 'WARN' "$freeGb GB free on $qualifier (below -MinFreeGb $MinFreeGb)"
        }
        else {
            Add-Result 'free space' 'PASS' "$freeGb GB free on $qualifier"
        }
    }
    catch {
        Add-Result 'free space' 'WARN' "could not determine free space: $($_.Exception.Message)"
    }
}

# ---- configuration ----------------------------------------------------------
#
# `check` is the authority here, not this script: it is the same loader the node
# uses, so a configuration it accepts is one the node can run, and a second
# opinion written in PowerShell could only ever be wrong in a new way.

$configText = ''
$configPath = Join-Path $Dir 'node.toml'
if ($node -and (Test-Path $configPath)) {
    $configText = [System.IO.File]::ReadAllText($configPath)
    $checkOut = & $node check --dir $Dir 2>&1
    $warnings = @($checkOut | Where-Object { $_ -match '^warning' })
    if ($LASTEXITCODE -ne 0) {
        Add-Result 'configuration' 'FAIL' (($checkOut | Select-Object -Last 3) -join '; ')
    }
    elseif ($warnings.Count -gt 0) {
        Add-Result 'configuration' 'WARN' ("valid, with $($warnings.Count) advisory/advisories: " +
            (($warnings | ForEach-Object { ($_ -replace '^warning\s+', '') -replace '\s+', ' ' }) -join ' | '))
    }
    else {
        Add-Result 'configuration' 'PASS' 'valid, nothing flagged'
    }

    # THE NETWORK THIS DIRECTORY IS ON, from its own node.toml.
    #
    # The genesis is reported only when the configured network is the one this
    # build defaults to, because `version` prints that network's genesis and no
    # other. When they differ the genesis is NOT printed: naming a hash that
    # belongs to a different network is how this check went wrong in the first
    # place, and saying nothing is better than saying something untrue.
    $configNetwork = if ($configText -match '(?m)^network\s*=\s*"([^"]+)"') { $Matches[1] } else { '' }
    if (-not $configNetwork) {
        Add-Result 'network' 'FAIL' 'node.toml names no network'
    }
    elseif (-not $binaryNetwork) {
        # Reachable only if `version` stops printing a network line, since an
        # unreadable binary already failed above. Said plainly rather than
        # rendered as "this build defaults to , so ..." -- a message that names
        # nothing is worse than no message.
        Add-Result 'network' 'WARN' "$configNetwork (from node.toml); the binary did not report a network, so nothing confirms it"
    }
    elseif ($configNetwork -eq $binaryNetwork) {
        Add-Result 'network' 'PASS' "$configNetwork, genesis $binaryGenesis"
    }
    else {
        Add-Result 'network' 'PASS' ("$configNetwork (from node.toml); this build defaults to " +
            "$binaryNetwork, so its genesis is not this network's and is not shown")
    }

    # A node with no peers is a valid isolated miner and an invalid participant.
    # Only the operator knows which they meant, so this is a warning.
    if ($configText -match '(?m)^peers\s*=\s*\[\s*\]' -and $configText -match '(?m)^seeds\s*=\s*\[\s*\]') {
        Add-Result 'peers' 'WARN' 'no peers and no seeds -- this node will not synchronize with anyone'
    }
    else {
        Add-Result 'peers' 'PASS' 'at least one peer or seed is configured'
    }
}

# ---- the running node -------------------------------------------------------

if (-not $ObserveUrl -and $configText) {
    if ($configText -match '(?m)^observe_enabled\s*=\s*true') {
        $ob = if ($configText -match '(?m)^observe_bind\s*=\s*"([^"]+)"') { $Matches[1] } else { '127.0.0.1' }
        $op = if ($configText -match '(?m)^observe_port\s*=\s*(\d+)') { $Matches[1] } else { '28446' }
        # 0.0.0.0 is a bind address, not a destination.
        if ($ob -eq '0.0.0.0') { $ob = '127.0.0.1' }
        $ObserveUrl = "http://${ob}:${op}"
    }
}

if (-not $ObserveUrl) {
    Add-Result 'liveness' 'WARN' 'the operator surface is off (observe_enabled = false) -- liveness cannot be checked'
}
else {
    try {
        $health = Invoke-WebRequest -Uri "$ObserveUrl/health" -TimeoutSec 5 -UseBasicParsing
        if ($health.StatusCode -eq 200) {
            Add-Result 'liveness' 'PASS' "$ObserveUrl/health -- 200 $($health.Content)"
        }
        else {
            Add-Result 'liveness' 'FAIL' "$ObserveUrl/health -- $($health.StatusCode)"
        }

        $status = (Invoke-WebRequest -Uri "$ObserveUrl/status" -TimeoutSec 5 -UseBasicParsing).Content |
            ConvertFrom-Json
        Add-Result 'chain state' 'PASS' ("height {0}  tip {1}  peers configured {2}  connections {3}  mempool {4}" -f `
                $status.height, $status.tip.Substring(0, 16), $status.peers_configured, $status.connections, $status.mempool_txs)

        # The check that gives an upgrade a verdict: the RUNNING process, not the
        # file on disk. Replacing a binary and restarting nothing is the most
        # common way an upgrade silently does not happen.
        if ($binaryVersion -and $status.version) {
            if ($status.version -eq $binaryVersion) {
                Add-Result 'running version' 'PASS' "the running node is $($status.version), matching the binary"
            }
            else {
                Add-Result 'running version' 'FAIL' ("the running node is $($status.version) but the binary on " +
                    "disk is $binaryVersion -- it was replaced without a restart")
            }
        }
    }
    catch {
        # Not reachable is not necessarily broken: a node may be deliberately
        # stopped. Say what was tried rather than guessing which it is.
        Add-Result 'liveness' 'WARN' "$ObserveUrl is not answering ($($_.Exception.Message)) -- the node may be stopped"
    }
}

# ---- report -----------------------------------------------------------------

$failed = @($results | Where-Object { $_.status -eq 'FAIL' }).Count
$warned = @($results | Where-Object { $_.status -eq 'WARN' }).Count

if ($Json) {
    [pscustomobject]@{
        directory = $Dir
        version   = $binaryVersion
        failed    = $failed
        warned    = $warned
        checks    = $results
    } | ConvertTo-Json -Depth 5
}
else {
    Write-Host ""
    foreach ($r in $results) {
        $colour = switch ($r.status) { 'PASS' { 'Green' } 'WARN' { 'Yellow' } default { 'Red' } }
        Write-Host ("  {0,-4} {1,-18} {2}" -f $r.status, $r.check, $r.detail) -ForegroundColor $colour
    }
    Write-Host ""
    Write-Host ("{0} checks, {1} failed, {2} warned" -f $results.Count, $failed, $warned)
}

if ($failed -gt 0) { exit 1 }
exit 0
