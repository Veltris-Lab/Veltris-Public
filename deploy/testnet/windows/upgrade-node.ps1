# Upgrade a Veltris node on Windows, with a rollback that is prepared before
# anything is changed rather than improvised afterwards.
#
# THE SHAPE OF THIS
#
#   1. Verify the new binary runs and serves the same network.
#   2. Back up the current binary and node.toml.  <-- before anything moves
#   3. Stop the node.
#   4. Swap the binary.
#   5. Start the node.
#   6. Verify: it answers, and it reports the NEW version.
#   7. If 6 fails, put step 2 back and start the old one again.
#
# Step 6 is the point. An upgrade is not finished when the file is replaced; it
# is finished when the running process says so. Before Phase 126 M4 the node
# could not say, and this script could not have been written honestly.
#
# THE CHAIN IS NOT TOUCHED. Storage v2 is forward-compatible within this
# network, and a rollback restores a binary, never data. If a future release
# changes the on-disk format it will say so in its release notes and this
# script is not the tool for that upgrade.
#
# Examples:
#   .\upgrade-node.ps1 -Dir C:\veltris\node -NewBinary C:\downloads\veltris-node.exe -WhatIf
#   .\upgrade-node.ps1 -Dir C:\veltris\node -NewBinary C:\downloads\veltris-node.exe
#   .\upgrade-node.ps1 -Dir C:\veltris\node -Rollback

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [Parameter(Mandatory = $true)][string] $Dir,

    # The new veltris-node.exe. Required unless -Rollback.
    [string] $NewBinary = '',

    # Where the installed binary lives. Defaults to this script's directory.
    [string] $BinDir = '',

    # Restore the most recent backup instead of upgrading.
    [switch] $Rollback,

    # The scheduled task to stop and start, if there is one.
    [string] $TaskName = 'VeltrisNode',

    # How long to wait for the node to answer after starting it.
    [int] $ReadyTimeoutSec = 60
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if (-not (Test-Path $Dir)) { throw "no such directory: $Dir" }
$Dir = (Resolve-Path $Dir).Path
if (-not $BinDir) { $BinDir = $PSScriptRoot }
$installed = Join-Path $BinDir 'veltris-node.exe'
$backupDir = Join-Path $Dir 'upgrade-backups'
$verify = Join-Path $PSScriptRoot 'verify-deployment.ps1'

# Every veltris-node process serving THIS data directory. Scoped by the
# directory rather than by image name, so a host running several nodes does not
# have an upgrade of one blocked -- or worse, satisfied -- by another.
function Get-NodeProcesses {
    Get-CimInstance Win32_Process -Filter "Name='veltris-node.exe'" -ErrorAction SilentlyContinue |
        Where-Object { $_.CommandLine -and $_.CommandLine.Contains($Dir) }
}

# Ask a binary what it is, without PowerShell deciding that stderr means throw.
#
# With $ErrorActionPreference = 'Stop', Windows PowerShell turns any line a
# native executable writes to stderr *under redirection* into a terminating
# error. The whole point of interrogating the new binary is to survive it being
# broken and say so clearly -- and a broken binary writes to stderr, which
# without this would abort with a stack trace instead of the message below.
function Get-BinaryIdentity {
    param([string] $Exe)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $text = (& $Exe version 2>&1 | Out-String)
        return [pscustomobject]@{
            ExitCode = $LASTEXITCODE
            Version  = (($text -split "`n")[0]).Trim()
            Genesis  = (($text -split "`n" | Where-Object { $_ -match '^genesis ' } |
                    Select-Object -First 1) -as [string]).Trim()
            Text     = $text
        }
    }
    finally { $ErrorActionPreference = $previous }
}

function Stop-Node {
    $t = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if ($t) {
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        Write-Host "stopped   scheduled task $TaskName"
    }
    # Stopping the task is not enough. Its action is cmd.exe, so Windows tracks
    # cmd as the task's process; killing that leaves veltris-node.exe running
    # as an orphan, still holding the data directory's single-writer lock. The
    # swap would then succeed and the START would fail, on a node with no
    # binary backup in place yet. Measured, not theorised.
    foreach ($p in Get-NodeProcesses) {
        Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
    }
    # And wait for the lock to actually be free, because a process that is
    # exiting still holds it.
    $deadline = (Get-Date).AddSeconds(30)
    while ((Get-Date) -lt $deadline) {
        if (-not (Get-NodeProcesses)) { return $true }
        Start-Sleep -Milliseconds 500
    }
    Write-Warning "a veltris-node process for $Dir is still running after 30s. Stop it before continuing."
    return $false
}

function Start-Node {
    $t = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if ($t) {
        Start-ScheduledTask -TaskName $TaskName
        Write-Host "started   scheduled task $TaskName"
        return $true
    }
    Write-Host "note      no scheduled task named $TaskName; start the node yourself"
    return $false
}

function Remove-LockArtifacts {
    # Phase 127 M3R. Since M3R the single-writer lock is held by the operating
    # system on the open handle, so the lock FILE is a permanent fixture of a
    # data directory rather than a marker that comes and goes. A pre-M3R binary
    # does the opposite: it creates the file with `create_new` and treats the
    # file's existence as proof that another node is running. So rolling back
    # across M3R leaves an older binary refusing to start, reporting contention
    # and naming a node that does not exist.
    #
    # Removing them is safe here and nowhere else, which is why this function
    # refuses to run unless the caller has CONFIRMED the node is stopped. Under
    # a live node the running process keeps its lock on the now-unlinked file
    # while a second process creates a fresh one and locks that -- two writers
    # on one directory, and no error from either. That is a worse outcome than
    # the failed rollback this is avoiding.
    param([Parameter(Mandatory = $true)][bool] $Stopped)

    if (-not $Stopped) {
        throw "refusing to remove lock artifacts: the node was not confirmed stopped."
    }

    $names = @('wallet.vwlt.lock', '.lock', '.frozen-lock')
    $removed = 0
    foreach ($n in $names) {
        Get-ChildItem -Path $Dir -Recurse -Force -Filter $n -File -ErrorAction SilentlyContinue |
        ForEach-Object {
            Remove-Item $_.FullName -Force -ErrorAction SilentlyContinue
            if (-not (Test-Path $_.FullName)) {
                Write-Host "removed   $($_.FullName)"
                $removed++
            }
        }
    }
    if ($removed -eq 0) { Write-Host "note      no lock artifacts to remove" }
}

function Wait-Healthy {
    param([int] $TimeoutSec)
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        & $verify -Dir $Dir -BinDir $BinDir *> $null
        if ($LASTEXITCODE -eq 0) { return $true }
        Start-Sleep -Seconds 2
    }
    return $false
}

# ---- rollback ---------------------------------------------------------------

if ($Rollback) {
    if (-not (Test-Path $backupDir)) { throw "nothing to roll back to: $backupDir does not exist" }
    $latest = Get-ChildItem $backupDir -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if (-not $latest) { throw "nothing to roll back to: $backupDir is empty" }
    $saved = Join-Path $latest.FullName 'veltris-node.exe'
    if (-not (Test-Path $saved)) { throw "backup $($latest.Name) has no veltris-node.exe" }

    $savedVersion = (Get-BinaryIdentity -Exe $saved).Version
    Write-Host "rollback  to $($latest.Name) -- version $savedVersion"
    if ($PSCmdlet.ShouldProcess($installed, "restore version $savedVersion from $($latest.Name)")) {
        # Captured, not discarded: everything below depends on the node really
        # being stopped, and Remove-LockArtifacts refuses to run without it.
        $stopped = Stop-Node
        if (-not $stopped) {
            throw "aborting rollback: a veltris-node process is still running for $Dir. Stop it, then re-run."
        }
        Copy-Item $saved $installed -Force
        $savedConfig = Join-Path $latest.FullName 'node.toml'
        $liveConfig = Join-Path $Dir 'node.toml'
        if (Test-Path $savedConfig) {
            # node.toml is restored, and it has to be: NodeConfig is
            # `deny_unknown_fields`, so an OLDER binary refuses to load a file
            # written by a NEWER one -- rolling back the binary alone would
            # leave a node that will not start, naming a field the operator
            # never typed.
            #
            # But the current file may carry edits made since the upgrade, and
            # losing those silently would be its own defect. So it is kept
            # beside itself first, with the same .bak convention install-node
            # uses. Nothing an operator wrote is ever discarded here.
            if (Test-Path $liveConfig) {
                $keep = "$liveConfig.$(Get-Date -Format 'yyyyMMddHHmmss').bak"
                Copy-Item $liveConfig $keep
                Write-Host "kept      $keep"
            }
            Copy-Item $savedConfig $liveConfig -Force
            Write-Host "restored  node.toml"
        }
        # Last, after the binary and its configuration are both in place and
        # while the node is still confirmed down. The order is stop, confirm
        # stopped, remove, restore, start -- the same order Runbooks.md R4
        # gives an operator doing this by hand.
        Remove-LockArtifacts -Stopped $stopped
        [void] (Start-Node)
        if (Wait-Healthy -TimeoutSec $ReadyTimeoutSec) {
            Write-Host "rolled back to $savedVersion and healthy."
        }
        else {
            Write-Warning "rolled back to $savedVersion, but the node is not verifying. Run:"
            Write-Warning "  $verify -Dir $Dir"
        }
    }
    exit 0
}

# ---- upgrade ----------------------------------------------------------------

if (-not $NewBinary) { throw "-NewBinary is required (or use -Rollback)." }
if (-not (Test-Path $NewBinary)) { throw "no such file: $NewBinary" }
$NewBinary = (Resolve-Path $NewBinary).Path

# The new binary is interrogated BEFORE anything is stopped. A binary that will
# not run, or that serves a different network, must be found out while the old
# node is still up and nothing is at risk.
$new = Get-BinaryIdentity -Exe $NewBinary
if ($new.ExitCode -ne 0) { throw "the new binary does not run: $($new.Text)" }
$newVersion = $new.Version

$oldVersion = 'unknown'
if (Test-Path $installed) {
    $old = Get-BinaryIdentity -Exe $installed
    if ($old.ExitCode -eq 0) {
        $oldVersion = $old.Version
        # A genesis change is a different network, and swapping the binary would
        # not upgrade this node -- it would orphan it from its own chain.
        if ($old.Genesis -and $new.Genesis -and ($old.Genesis -ne $new.Genesis)) {
            throw ("the new binary serves a different genesis.`n" +
                "  installed: $($old.Genesis)`n" +
                "  new:       $($new.Genesis)`n" +
                "That is a different network, not an upgrade. Stopping.")
        }
    }
}

Write-Host "upgrade   $oldVersion -> $newVersion"
Write-Host "  binary  $installed"
Write-Host "  from    $NewBinary"
Write-Host "  dir     $Dir"

if ($oldVersion -eq $newVersion) {
    Write-Host "Already at $newVersion. Nothing to do."
    exit 0
}

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$thisBackup = Join-Path $backupDir $stamp

if (-not $PSCmdlet.ShouldProcess($installed, "upgrade $oldVersion -> $newVersion")) {
    Write-Host "(-WhatIf) would back up to $thisBackup, stop, swap, start, and verify."
    exit 0
}

New-Item -ItemType Directory -Force -Path $thisBackup | Out-Null
if (Test-Path $installed) { Copy-Item $installed (Join-Path $thisBackup 'veltris-node.exe') }
$cfg = Join-Path $Dir 'node.toml'
if (Test-Path $cfg) { Copy-Item $cfg (Join-Path $thisBackup 'node.toml') }
Write-Host "backup    $thisBackup"

if (-not (Stop-Node)) { throw "could not stop the node. Nothing was changed." }

Copy-Item $NewBinary $installed -Force
Write-Host "swapped   $installed"

[void] (Start-Node)

if (Wait-Healthy -TimeoutSec $ReadyTimeoutSec) {
    Write-Host ""
    Write-Host "Upgraded to $newVersion and verified healthy."
    Write-Host "Backup kept at $thisBackup. Roll back with:"
    Write-Host "  .\upgrade-node.ps1 -Dir $Dir -Rollback"
    exit 0
}

# The failure path, taken automatically rather than left to an operator reading
# a runbook at the worst possible moment.
Write-Warning "the node did not verify within ${ReadyTimeoutSec}s. Rolling back to $oldVersion."
[void] (Stop-Node)
$saved = Join-Path $thisBackup 'veltris-node.exe'
if (Test-Path $saved) {
    Copy-Item $saved $installed -Force
    [void] (Start-Node)
    if (Wait-Healthy -TimeoutSec $ReadyTimeoutSec) {
        Write-Warning "rolled back to $oldVersion, which is healthy. The upgrade to $newVersion failed."
    }
    else {
        Write-Error ("rolled back to $oldVersion and it is ALSO not verifying. " +
            "This is not an upgrade problem. Run: $verify -Dir $Dir")
    }
}
else {
    Write-Error "no backup binary to restore -- $saved is missing."
}
exit 1
