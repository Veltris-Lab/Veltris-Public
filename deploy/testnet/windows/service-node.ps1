# Run a Veltris node unattended on Windows, as a scheduled task.
#
# WHY A SCHEDULED TASK AND NOT A WINDOWS SERVICE
#
# veltris-node is a console application. A real Windows service must implement
# the Service Control Manager protocol -- register a control handler, report
# SERVICE_START_PENDING, then SERVICE_RUNNING, and answer stop requests -- and a
# console program that does none of that is killed by the SCM after about
# thirty seconds with "the service did not respond to the start request".
#
# The usual answer is a wrapper (NSSM, WinSW, srvany). We do not ship one:
# adding a third-party binary to a deployment story is a supply-chain decision,
# and it is the operator's to make, not ours.
#
# A scheduled task with -AtStartup and a restart policy gives what a testnet
# node actually needs -- start on boot, restart on failure, no console -- using
# only what Windows already has. Its one real limitation is stated plainly in
# the Stop section below.
#
# Examples:
#   .\service-node.ps1 -Action Install -Dir C:\veltris\node
#   .\service-node.ps1 -Action Status
#   .\service-node.ps1 -Action Stop
#   .\service-node.ps1 -Action Uninstall

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('Install', 'Uninstall', 'Start', 'Stop', 'Status')]
    [string] $Action,

    # The node's data directory. Required for Install.
    [string] $Dir = '',

    # Where veltris-node.exe lives.
    [string] $BinDir = '',

    # Task name, so several nodes can coexist on one host.
    [string] $TaskName = 'VeltrisNode',

    # When the node starts.
    #
    #   AtStartup  at boot, with no user logged on. What a seed or any
    #              unattended node wants. REQUIRES ADMINISTRATOR -- a boot
    #              trigger is a machine-level registration, and a non-elevated
    #              Register-ScheduledTask fails with "Access is denied".
    #   AtLogOn    when this account logs on. Registrable without elevation,
    #              and the right shape for a node on a workstation.
    [ValidateSet('AtStartup', 'AtLogOn')][string] $Trigger = 'AtStartup',

    # Where the node's output is written. Defaults to node.log in the data
    # directory. See the Logging note at the bottom.
    [string] $LogFile = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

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
    throw "veltris-node.exe not found. Pass -BinDir, or put it on PATH."
}

# The data directory a registered task runs against, read out of its own action.
# The task is the authority on what it was installed to run.
function Get-TaskDataDir {
    param([string] $TaskName)
    $t = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
    if (-not $t) { return $null }
    foreach ($a in $t.Actions) {
        if ($a.Arguments -match '--dir\s+"([^"]+)"') { return $Matches[1] }
    }
    return $null
}

# Stop the node processes belonging to ONE data directory.
#
# Stopping the task is not enough, and finding that out is the reason this
# function exists. The task's action is cmd.exe, so Windows tracks cmd as the
# task's process; Stop-ScheduledTask kills that, and veltris-node.exe -- its
# child -- is left running with no supervisor, still holding the data
# directory's single-writer lock. Measured, not theorised: after a
# Stop-ScheduledTask the task read Ready and `Get-Process veltris-node` still
# returned a live process.
#
# Scoped by the data directory rather than by image name, so a host running
# several nodes does not have them all stopped by one of them.
function Stop-NodeProcess {
    param([string] $DataDir)
    if (-not $DataDir) { return 0 }
    $stopped = 0
    $procs = Get-CimInstance Win32_Process -Filter "Name='veltris-node.exe'" -ErrorAction SilentlyContinue
    foreach ($p in $procs) {
        if ($p.CommandLine -and $p.CommandLine.Contains($DataDir)) {
            Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
            $stopped++
        }
    }
    return $stopped
}

switch ($Action) {

    'Install' {
        if (-not $Dir) { throw "-Dir is required for Install." }
        if (-not (Test-Path $Dir)) { throw "no such directory: $Dir. Run install-node.ps1 first." }
        $Dir = (Resolve-Path $Dir).Path
        $node = Resolve-NodeBinary -BinDir $BinDir
        if (-not $LogFile) { $LogFile = Join-Path $Dir 'node.log' }

        # Refuse to schedule a node that would not start. A task that fails at
        # every boot is worse than no task: it looks installed.
        & $node check --dir $Dir | Out-Null
        if ($LASTEXITCODE -ne 0) {
            & $node check --dir $Dir
            throw "the configuration in $Dir is not valid. Nothing was installed."
        }

        # cmd.exe does the redirection because Register-ScheduledTask has no
        # notion of stdout. `>>` appends, so a restart does not discard the log
        # that explains why the last run stopped.
        #
        # THE OUTER PAIR OF QUOTES IS LOAD-BEARING. `cmd /c` has a rule that
        # catches everybody once: when its argument starts with a quote, it
        # deletes that quote and the LAST quote in the whole string. Without the
        # extra pair, this
        #
        #   /c "C:\...\veltris-node.exe" start --dir "C:\...\data" >> "C:\...\node.log" 2>&1
        #
        # becomes an unbalanced mess ending in `node.log 2>&1`, and cmd answers
        # "The system cannot find the path specified" and exits 1. The task then
        # sits at Ready with LastTaskResult 1 and an empty log -- installed,
        # scheduled, and running nothing. Wrapping the whole command gives cmd
        # an outer pair to strip and leaves the inner quotes intact.
        #
        # Found by running this script rather than by reading it.
        $inner = '""{0}" start --dir "{1}" >> "{2}" 2>&1"' -f $node, $Dir, $LogFile
        # Named $taskAction, not $action: PowerShell variables are
        # case-insensitive, so `$action` IS the validated -Action parameter, and
        # assigning a task object to it fails the ValidateSet at the assignment.
        $taskAction = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument ('/c ' + $inner)
        $taskTrigger = if ($Trigger -eq 'AtLogOn') {
            New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME
        }
        else {
            New-ScheduledTaskTrigger -AtStartup
        }

        # RestartCount/RestartInterval is the whole reason to use a scheduled
        # task rather than a shortcut in Startup: an unattended node that dies
        # comes back without anybody logging in.
        $taskSettings = New-ScheduledTaskSettingsSet `
            -AllowStartIfOnBatteries `
            -DontStopIfGoingOnBatteries `
            -StartWhenAvailable `
            -RestartCount 999 `
            -RestartInterval (New-TimeSpan -Minutes 1) `
            -ExecutionTimeLimit (New-TimeSpan -Seconds 0)

        try {
            Register-ScheduledTask -TaskName $TaskName -Action $taskAction -Trigger $taskTrigger `
                -Settings $taskSettings -Description "Veltris node ($Dir)" -Force `
                -ErrorAction Stop | Out-Null
        }
        catch {
            if ($Trigger -eq 'AtStartup') {
                throw ("could not register the task: $($_.Exception.Message)`n" +
                    "An -AtStartup trigger is a machine-level registration and needs " +
                    "Administrator. Either re-run this in an elevated PowerShell, or " +
                    "use -Trigger AtLogOn for a node that runs under this account.")
            }
            throw "could not register the task: $($_.Exception.Message)"
        }

        # Register-ScheduledTask can report a failure through a channel that
        # does not stop the script, and a script that says "installed" over a
        # task that was never created is the exact failure this whole file warns
        # about elsewhere. So: ask Windows whether it is there.
        if (-not (Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue)) {
            throw "the task did not register (see the error above). Nothing is scheduled."
        }

        Write-Host "installed task  $TaskName ($Trigger)"
        Write-Host "  binary        $node"
        Write-Host "  directory     $Dir"
        Write-Host "  log           $LogFile"
        Write-Host ""
        if ($Trigger -eq 'AtStartup') {
            Write-Host "It starts at boot. To start it now: .\service-node.ps1 -Action Start"
        }
        else {
            Write-Host "It starts when $env:USERNAME logs on, and NOT at boot -- a rebooted"
            Write-Host "host with nobody logged on runs no node. Use -Trigger AtStartup from"
            Write-Host "an elevated PowerShell for anything unattended."
            Write-Host "To start it now: .\service-node.ps1 -Action Start"
        }
        Write-Host "Registered for $env:USERNAME. A node that must run with no user logged"
        Write-Host "on needs the task's principal changed to a service account with the"
        Write-Host "'Log on as a batch job' right -- an Administrator step."
    }

    'Uninstall' {
        $t = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        if (-not $t) { Write-Host "no such task: $TaskName"; break }
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
        Write-Host "removed task    $TaskName"
        Write-Host "The data directory was NOT touched. Delete it by hand if that is what you meant."
    }

    'Start' {
        Start-ScheduledTask -TaskName $TaskName
        Write-Host "started         $TaskName"
    }

    'Stop' {
        # Two steps, and the second one is not optional -- see Stop-NodeProcess.
        #
        # Neither delivers Ctrl-C, so the node's clean-shutdown path does NOT
        # run: this is an abrupt stop. That is safe (storage v2 is
        # crash-consistent by design and recovers a torn tail on the next open)
        # but not free -- the explorer index is rebuilt on the next start, which
        # costs time and nothing else.
        #
        # For a genuinely clean shutdown, run the node in the foreground and
        # press Ctrl-C. There is no way to deliver a console control event to a
        # detached task from here, and pretending otherwise would be worse than
        # saying so.
        $dataDir = if ($Dir) { $Dir } else { Get-TaskDataDir -TaskName $TaskName }
        Stop-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        $killed = Stop-NodeProcess -DataDir $dataDir
        Write-Host "stopped         $TaskName (abrupt; the index rebuilds on next start)"
        Write-Host "                $killed orphaned node process(es) terminated"
        if (-not $dataDir) {
            Write-Warning ("could not tell which data directory this task uses, so no node " +
                "process was terminated. Pass -Dir, or check for a running veltris-node.")
        }
    }

    'Status' {
        $t = Get-ScheduledTask -TaskName $TaskName -ErrorAction SilentlyContinue
        if (-not $t) { Write-Host "not installed   $TaskName"; break }
        $info = Get-ScheduledTaskInfo -TaskName $TaskName
        Write-Host "task            $TaskName"
        Write-Host "  state         $($t.State)"
        Write-Host "  last run      $($info.LastRunTime)"
        Write-Host "  last result   $($info.LastTaskResult)"
        Write-Host "  next run      $($info.NextRunTime)"
        Write-Host ""
        Write-Host "Task state is not node health. A task can be Running with a node that"
        Write-Host "cannot reach a peer. Ask the node: verify-deployment.ps1 -Dir <dir>"
    }
}

# LOGGING
#
# Output is appended to one file and nothing rotates it. A node at log_level =
# "info" writes a heartbeat every thirty seconds -- on the order of a few MB a
# month, which is fine until it is not. Rotate it with a scheduled task, or set
# log_level = "warn" in node.toml, which turns a healthy node almost silent
# while leaving every problem visible.
