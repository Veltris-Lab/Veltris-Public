# Deployment validation for the Veltris economic testnet stack.
#
# Phase 126, milestone 4. Exercises the five things a deployment has to get
# right and that unit tests cannot cover, because each of them is about a real
# process on a real filesystem:
#
#   1. build identity      -- every binary can say which build it is
#   2. configuration errors -- a bad node.toml is refused, by name, before start
#   3. startup and shutdown -- it comes up, answers, and stops cleanly
#   4. recovery             -- restart, index loss, and an abrupt kill
#   5. logging              -- log_level actually changes what is written
#
# Each scenario is PASS or FAIL. Exit 0 when everything passed. Nothing here
# touches the repository or any real data directory: it works in a scratch
# directory it creates and removes.
#
#   .\scripts\validate-deployment.ps1
#   .\scripts\validate-deployment.ps1 -BinDir .\target\release -Root D:\scratch

[CmdletBinding()]
param(
    [string] $BinDir = '',
    [string] $Root = '',
    # Keep the scratch directory for inspection after a failure.
    [switch] $KeepRoot
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repo = Split-Path $PSScriptRoot -Parent
if (-not $BinDir) { $BinDir = Join-Path $repo 'target\debug' }
$BinDir = (Resolve-Path $BinDir).Path
$node = Join-Path $BinDir 'veltris-node.exe'
$ops = Join-Path $BinDir 'veltris-ops.exe'
$faucet = Join-Path $BinDir 'veltris-faucet.exe'
foreach ($b in @($node, $ops, $faucet)) {
    if (-not (Test-Path $b)) { throw "missing binary: $b -- cargo build --bins first" }
}

if (-not $Root) { $Root = Join-Path ([System.IO.Path]::GetTempPath()) "veltris-deploy-$PID" }
if (Test-Path $Root) { Remove-Item -Recurse -Force $Root }
New-Item -ItemType Directory -Force -Path $Root | Out-Null

$passed = 0
$failed = 0

function Scenario {
    param([string] $Name, [scriptblock] $Body)
    try {
        $detail = & $Body
        $script:passed++
        Write-Host ("  PASS  {0,-42} {1}" -f $Name, $detail) -ForegroundColor Green
    }
    catch {
        $script:failed++
        Write-Host ("  FAIL  {0,-42} {1}" -f $Name, $_.Exception.Message) -ForegroundColor Red
    }
}

function Fail { param([string] $Message) throw $Message }

# Run a native command and collect BOTH streams, without PowerShell deciding
# that stderr means "throw".
#
# With $ErrorActionPreference = 'Stop', Windows PowerShell turns any line a
# native executable writes to stderr under redirection into a terminating
# error. Since half of this file's job is provoking error messages, that turns
# every deliberate refusal into a harness crash reported as a product failure --
# which is exactly what happened on the first run of this script. The same trap
# cost a broken release script in Phase 125.
function Invoke-Native {
    param([string] $Exe, [string[]] $Arguments)
    $previous = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $text = (& $Exe @Arguments 2>&1 | Out-String)
        return [pscustomobject]@{ ExitCode = $LASTEXITCODE; Text = $text }
    }
    finally { $ErrorActionPreference = $previous }
}

# A node.toml field, rewritten in place. TOML is line-oriented enough for this,
# and a real parser here would be a dependency for six lines of test fixture.
function Set-Field {
    param([string] $Path, [string] $Key, [string] $Value)
    $text = [System.IO.File]::ReadAllText($Path)
    $text = $text -replace "(?m)^$Key = .*$", "$Key = $Value"
    [System.IO.File]::WriteAllText($Path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

function New-NodeDir {
    param([string] $Name)
    $dir = Join-Path $Root $Name
    # Disposable validation nodes: plaintext, chosen explicitly (M-13 OPEN-2).
    & $node init --dir $dir --wallet-encryption none *> $null
    if ($LASTEXITCODE -ne 0) { Fail "init failed for $Name" }
    return $dir
}

# Run the node to completion with a bounded workload, and return its output.
function Invoke-Node {
    param([string] $Dir, [string[]] $ExtraArgs = @())
    $out = Join-Path $Root ("run-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + ".txt")
    $err = "$out.err"
    # Named $argList, not $args: inside a function $args is the automatic array
    # of unbound arguments, and reusing it is a trap for the next reader.
    $argList = @('start', '--dir', $Dir) + $ExtraArgs
    $p = Start-Process -FilePath $node -ArgumentList $argList -PassThru -Wait -NoNewWindow `
        -RedirectStandardOutput $out -RedirectStandardError $err
    [pscustomobject]@{
        ExitCode = $p.ExitCode
        Stdout   = (Get-Content $out -Raw -ErrorAction SilentlyContinue)
        Stderr   = (Get-Content $err -Raw -ErrorAction SilentlyContinue)
    }
}

function Get-Height {
    param([string] $Dir)
    $status = Invoke-Native -Exe $node -Arguments @('status', '--dir', $Dir)
    if ($status.Text -match '(?m)^height\s+(\d+)') { return [int]$Matches[1] }
    Fail "could not read a height from status: $($status.Text)"
}

Write-Host ""
Write-Host "Veltris deployment validation"
Write-Host "  binaries  $BinDir"
Write-Host "  scratch   $Root"
Write-Host ""

# ---- 1. build identity ------------------------------------------------------

Write-Host "build identity"

Scenario 'every binary reports a version' {
    $versions = @{}
    foreach ($pair in @(@('veltris-node', $node), @('veltris-ops', $ops), @('veltris-faucet', $faucet))) {
        $v = (((Invoke-Native -Exe $pair[1] -Arguments @('version')).Text -split "`n")[0]).Trim()
        if ($v -notmatch '^\d+\.\d+\.\d+') { Fail "$($pair[0]) version is '$v'" }
        $versions[$pair[0]] = $v
    }
    $distinct = @($versions.Values | Sort-Object -Unique)
    if ($distinct.Count -ne 1) { Fail "the binaries disagree: $($versions | Out-String)" }
    # A version nobody can read from an unconfigured binary is no use during an
    # upgrade, so this deliberately runs against no data directory at all.
    return "all three report $($distinct[0])"
}

Scenario 'the node names its network alongside its version' {
    $out = (Invoke-Native -Exe $node -Arguments @('version')).Text
    if ($out -notmatch 'veltris-private-testnet-1') { Fail "no network in: $out" }
    if ($out -notmatch '(?m)^genesis [0-9a-f]{64}\s*$') { Fail "no genesis hash in: $out" }
    return "version, network, and genesis in one answer"
}

# ---- 2. configuration errors ------------------------------------------------

Write-Host "configuration errors"

# Each case: a field, a bad value, and the word the refusal must contain. The
# point is not that bad input is refused -- it is that the refusal NAMES the
# field, because an operator reading a service log at 3am gets one line.
$badConfigs = @(
    @{ Case = 'foreign network';  Key = 'network';      Value = '"veltris-mainnet"';   Expect = 'network' },
    @{ Case = 'unusable bind';    Key = 'bind_address'; Value = '"not-an-address"';    Expect = 'bind_address' },
    @{ Case = 'unknown log level';Key = 'log_level';    Value = '"chatty"';            Expect = 'log_level' },
    @{ Case = 'unparseable peer'; Key = 'peers';        Value = '["not a host:::"]';   Expect = 'peers' },
    @{ Case = 'oversized tag';    Key = 'coinbase_tag'; Value = '"012345678901234567890123456789"'; Expect = 'coinbase_tag' }
)

foreach ($bad in $badConfigs) {
    Scenario "refused by name: $($bad.Case)" {
        $dir = New-NodeDir ("bad-" + ($bad.Case -replace '\s', '-'))
        Set-Field -Path (Join-Path $dir 'node.toml') -Key $bad.Key -Value $bad.Value
        $check = Invoke-Native -Exe $node -Arguments @('check', '--dir', $dir)
        if ($check.ExitCode -eq 0) { Fail "check accepted it: $($check.Text)" }
        if ($check.Text -notmatch [regex]::Escape($bad.Expect)) {
            Fail "refused, but without naming '$($bad.Expect)': $($check.Text)"
        }
        # And `start` must refuse it too -- a configuration that only `check`
        # rejects would let a service manager start a broken node.
        $run = Invoke-Node -Dir $dir -ExtraArgs @('--blocks', '1')
        if ($run.ExitCode -eq 0) { Fail "start accepted a configuration check refused" }
        return "check and start both refuse it"
    }
}

Scenario 'refused by name: two listeners on one port' {
    $dir = New-NodeDir 'bad-port-collision'
    $cfg = Join-Path $dir 'node.toml'
    Set-Field -Path $cfg -Key 'observe_enabled' -Value 'true'
    Set-Field -Path $cfg -Key 'observe_port' -Value '28444'
    $check = Invoke-Native -Exe $node -Arguments @('check', '--dir', $dir)
    if ($check.ExitCode -eq 0) { Fail "a port collision was accepted: $($check.Text)" }
    if ($check.Text -notmatch 'observe_port') { Fail "refused without naming it: $($check.Text)" }
    return "observe_port colliding with p2p_port is named"
}

Scenario 'a valid configuration is accepted with its advisories' {
    $dir = New-NodeDir 'good'
    $check = Invoke-Native -Exe $node -Arguments @('check', '--dir', $dir)
    if ($check.ExitCode -ne 0) { Fail "a default configuration was refused: $($check.Text)" }
    if ($check.Text -notmatch 'warning') { Fail "no advisory for a loopback node with no peers" }
    return "valid, and the advisories are still reported"
}

# ---- 3. startup and shutdown ------------------------------------------------

Write-Host "startup and shutdown"

$live = New-NodeDir 'live'
# Only observe_enabled is set in the file. Mining is turned on with --mine per
# run: `enabled` is a key in BOTH [mining] and [hardening], and a line-oriented
# rewrite of it would quietly disable the connection bounds as well.
Set-Field -Path (Join-Path $live 'node.toml') -Key 'observe_enabled' -Value 'true'

Scenario 'starts, mines, and stops cleanly' {
    $run = Invoke-Node -Dir $live -ExtraArgs @('--mine', '--blocks', '2')
    if ($run.ExitCode -ne 0) { Fail "exit $($run.ExitCode): $($run.Stderr)" }
    if ($run.Stdout -notmatch 'listening') { Fail "no listener was reported" }
    if ($run.Stdout -notmatch 'mined') { Fail "no block was mined" }
    if ($run.Stdout -notmatch 'stopped cleanly') { Fail "shutdown did not report clean" }
    if ($run.Stdout -match 'a worker still held the chain') { Fail "a worker outlived shutdown" }
    return "clean shutdown, listeners released"
}

Scenario 'the operator surface answers while it runs' {
    # Started detached this time, because /health cannot be asked of a process
    # that has already exited.
    $out = Join-Path $Root 'observe.out'
    $p = Start-Process -FilePath $node -ArgumentList @('start', '--dir', $live, '--no-mine') `
        -PassThru -NoNewWindow -RedirectStandardOutput $out -RedirectStandardError "$out.err"
    try {
        $ready = $false
        $deadline = (Get-Date).AddSeconds(30)
        while ((Get-Date) -lt $deadline -and -not $ready) {
            Start-Sleep -Milliseconds 500
            try {
                $h = Invoke-WebRequest -Uri 'http://127.0.0.1:28446/health' -TimeoutSec 2 -UseBasicParsing
                if ($h.StatusCode -eq 200) { $ready = $true }
            }
            catch { }
        }
        if (-not $ready) { Fail "/health never answered within 30s" }

        $status = (Invoke-WebRequest -Uri 'http://127.0.0.1:28446/status' -TimeoutSec 5 -UseBasicParsing).Content | ConvertFrom-Json
        $binaryVersion = (((Invoke-Native -Exe $node -Arguments @('version')).Text -split "`n")[0]).Trim()
        if ($status.version -ne $binaryVersion) {
            Fail "the surface reports $($status.version), the binary is $binaryVersion"
        }
        $metrics = (Invoke-WebRequest -Uri 'http://127.0.0.1:28446/metrics' -TimeoutSec 5 -UseBasicParsing).Content
        if ($metrics -notmatch 'veltris_build_info\{version="') { Fail "no build_info in /metrics" }
        if ($metrics -notmatch 'veltris_chain_height') { Fail "no height in /metrics" }
        return "health, status, and metrics all agree the build is $binaryVersion"
    }
    finally {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep -Seconds 1
    }
}

# ---- 4. recovery ------------------------------------------------------------

Write-Host "recovery"

Scenario 'a restart resumes the same chain' {
    $before = Get-Height -Dir $live
    $run = Invoke-Node -Dir $live -ExtraArgs @('--mine', '--blocks', '1')
    if ($run.ExitCode -ne 0) { Fail "the restart failed: $($run.Stderr)" }
    $after = Get-Height -Dir $live
    if ($after -le $before) { Fail "height did not advance: $before -> $after" }
    if ($run.Stdout -notmatch "chain     height $before") {
        Fail "it did not resume from $before -- see the startup banner"
    }
    return "resumed at $before, advanced to $after"
}

Scenario 'a lost explorer index is rebuilt' {
    $index = Join-Path $live 'explorer.vexi'
    if (-not (Test-Path $index)) { Fail "there is no index to lose at $index" }
    $before = Get-Height -Dir $live
    Remove-Item $index -Force
    # Opening the directory is what rebuilds the index, and `status` opens it,
    # reports, and shuts down -- which is also what persists the rebuilt file.
    # No `start` is needed, and using one here would mean picking an exit
    # condition that has nothing to do with what is being tested.
    $after = Get-Height -Dir $live
    if ($after -ne $before) { Fail "height changed while rebuilding: $before -> $after" }
    if (-not (Test-Path $index)) { Fail "the index was not rebuilt" }
    return "index deleted and rebuilt at height $after, chain untouched"
}

Scenario 'an abrupt kill leaves a recoverable directory' {
    # No Ctrl-C, no clean shutdown: the case a service manager produces every
    # time it stops a task, and the case a power cut produces.
    $out = Join-Path $Root 'kill.out'
    $p = Start-Process -FilePath $node -ArgumentList @('start', '--dir', $live, '--mine') `
        -PassThru -NoNewWindow -RedirectStandardOutput $out -RedirectStandardError "$out.err"
    Start-Sleep -Seconds 4
    Stop-Process -Id $p.Id -Force
    Start-Sleep -Seconds 2

    $height = Get-Height -Dir $live
    $run = Invoke-Node -Dir $live -ExtraArgs @('--mine', '--blocks', '1')
    if ($run.ExitCode -ne 0) { Fail "the node would not reopen after a kill: $($run.Stderr)" }
    $after = Get-Height -Dir $live
    if ($after -le $height) { Fail "it reopened but could not extend: $height -> $after" }
    return "killed at $height, reopened and extended to $after"
}

# ---- 5. logging -------------------------------------------------------------

Write-Host "logging"

Scenario 'log_level changes what a running node writes' {
    $cfg = Join-Path $live 'node.toml'
    $seen = @{}
    foreach ($level in @('error', 'warn', 'info', 'debug')) {
        Set-Field -Path $cfg -Key 'log_level' -Value "`"$level`""
        $run = Invoke-Node -Dir $live -ExtraArgs @('--mine', '--blocks', '1')
        if ($run.ExitCode -ne 0) { Fail "the node failed at log_level = $level" }
        # @(...) so that zero matching lines is 0 rather than $null, which has
        # no .Count and trips Set-StrictMode.
        $seen[$level] = @($run.Stdout -split "`n" | Where-Object { $_.Trim() }).Count
    }
    Set-Field -Path $cfg -Key 'log_level' -Value '"info"'

    # The property that was missing before M4: the field was validated and then
    # obeyed by nothing, so all four of these numbers were identical.
    if ($seen['error'] -ne 0) { Fail "log_level = error still wrote $($seen['error']) lines" }
    if ($seen['warn'] -ne 0) { Fail "log_level = warn wrote $($seen['warn']) lines to stdout" }
    if ($seen['info'] -le $seen['warn']) { Fail "info is not louder than warn" }
    # `debug` is not asserted to be louder here: this node has no peers, so the
    # synchronization block -- and with it the round trace -- never runs. That
    # is what the next scenario is for.
    return "error $($seen['error']), warn $($seen['warn']), info $($seen['info']), debug $($seen['debug']) lines"
}

Scenario 'debug adds the per-round trace, and info does not' {
    # The trace is the whole point of having a debug level: at `info` a round
    # that found nothing looks exactly like a round that never happened, and
    # "peers answer but deliver nothing" cannot be told from "peers are down".
    # It needs a peer to be configured -- reachable or not -- because with no
    # peers the node skips synchronization entirely.
    $dir = New-NodeDir 'trace'
    $cfg = Join-Path $dir 'node.toml'
    Set-Field -Path $cfg -Key 'p2p_port' -Value '28474'
    Set-Field -Path $cfg -Key 'relay_port' -Value '28475'
    Set-Field -Path $cfg -Key 'peers' -Value '["127.0.0.1:28479"]'   # nothing listens there

    Set-Field -Path $cfg -Key 'log_level' -Value '"debug"'
    $debug = Invoke-Node -Dir $dir -ExtraArgs @('--mine', '--blocks', '4')
    Set-Field -Path $cfg -Key 'log_level' -Value '"info"'
    $info = Invoke-Node -Dir $dir -ExtraArgs @('--mine', '--blocks', '4')

    if ($debug.Stdout -notmatch 'debug   round') { Fail "no round trace at log_level = debug" }
    if ($info.Stdout -match 'debug   round') { Fail "the round trace leaked into log_level = info" }
    $traces = @($debug.Stdout -split "`n" | Where-Object { $_ -match 'debug   round' }).Count
    return "$traces trace line(s) at debug, none at info"
}

Scenario 'warnings go to stderr, not stdout' {
    # So that a service manager, a pipe, or a 2> redirection can separate a
    # problem from the ordinary chatter without parsing it.
    $cfg = Join-Path $live 'node.toml'
    Set-Field -Path $cfg -Key 'log_level' -Value '"warn"'
    $run = Invoke-Node -Dir $live -ExtraArgs @('--mine', '--blocks', '1')
    Set-Field -Path $cfg -Key 'log_level' -Value '"info"'
    if ($run.Stderr -notmatch 'warning') { Fail "no advisory reached stderr" }
    if ($run.Stdout -match 'warning') { Fail "an advisory reached stdout as well" }
    return "advisories on stderr only"
}

# ---- 6. the deployment procedures -------------------------------------------
#
# Idempotency and configuration preservation, exercised by running the real
# scripts in deploy/testnet/windows against a real node.
#
# These need a scheduled task, so they register one under a distinctive name
# with an AtLogOn trigger (no elevation) and remove it again. Skipped when the
# scripts are not present.

$deployDir = Join-Path $repo 'deploy\testnet\windows'
$installScript = Join-Path $deployDir 'install-node.ps1'
$serviceScript = Join-Path $deployDir 'service-node.ps1'
$upgradeScript = Join-Path $deployDir 'upgrade-node.ps1'
$firewallScript = Join-Path $deployDir 'firewall-node.ps1'
$taskName = "VeltrisDeployCheck$PID"

if (-not (Test-Path $installScript)) {
    Write-Host "deployment procedures  (skipped: $deployDir not found)"
}
else {
    Write-Host "deployment procedures"

    # A private copy of the binary and the scripts, so an upgrade has something
    # of its own to swap without disturbing the build tree.
    #
    # Staged under target/ rather than under $Root, because $Root lives in the
    # system temp directory and endpoint protection on Windows commonly refuses
    # writes there for executables and for scripts whose names look like
    # installers. On the machine this was written on, copying
    # `veltris-node.exe` and `install-node.ps1` into %TEMP% failed while the
    # other four scripts copied fine -- a partial staging that produced four
    # confident-looking failures with nothing wrong in the thing under test.
    # The WHOLE deploy/testnet tree, not just the scripts: install-node.ps1
    # reads ../config/node.<profile>.toml relative to itself, and staging the
    # scripts alone gave it a config directory that was not there. That is the
    # scripts behaving correctly -- the shipped bundle preserves this structure
    # for exactly this reason -- and a harness that flattens it is testing a
    # layout nobody deploys.
    $stageRoot = Join-Path $repo "target\deploy-check-$PID"
    if (Test-Path $stageRoot) { Remove-Item -Recurse -Force $stageRoot }
    Copy-Item (Split-Path $deployDir -Parent) $stageRoot -Recurse -Force
    $stage = Join-Path $stageRoot 'windows'
    Copy-Item $node (Join-Path $stage 'veltris-node.exe') -Force
    $stagedNode = Join-Path $stage 'veltris-node.exe'
    $target = Join-Path $Root 'deployed'

    # Prove the staging worked before drawing conclusions from it.
    foreach ($needed in @('windows\veltris-node.exe', 'windows\install-node.ps1',
            'windows\service-node.ps1', 'windows\upgrade-node.ps1',
            'windows\verify-deployment.ps1', 'windows\firewall-node.ps1',
            'config\node.community.toml')) {
        if (-not (Test-Path (Join-Path $stageRoot $needed))) {
            throw "could not stage $needed into $stageRoot. Nothing below would mean anything."
        }
    }

    Scenario 'install is idempotent and never overwrites a backup' {
        # Deliberately back to back: no sleeps, and nothing here waits for the
        # clock to tick over. D-1 -- two installs inside one second sharing a
        # backup filename, the earlier one silently overwritten -- is invisible
        # to a scenario that pauses between runs, which is exactly how it
        # survived a passing run in milestone 4.
        #
        # Each run is given a DIFFERENT peer so the configurations are
        # distinguishable. Counting backups only proves that files exist;
        # reading them proves the prior configurations were actually kept.
        $peerRuns = @('127.0.0.1:28444', '127.0.0.1:28444', '127.0.0.1:28454', '127.0.0.1:28444')
        $live = @()
        for ($i = 0; $i -lt $peerRuns.Count; $i++) {
            $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
                '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'install-node.ps1'),
                '-Dir', $target, '-ConfigProfile', 'community', '-BinDir', $stage,
                '-WalletEncryption', 'none', '-Peers', $peerRuns[$i])
            if ($r.ExitCode -ne 0) { Fail "run $i failed: $($r.Text)" }
            $live += (Get-Content (Join-Path $target 'node.toml') -Raw)
        }

        # Idempotent content: re-running with the same arguments must leave the
        # configuration byte-identical, not rewrite it differently each time.
        if ($live[0] -ne $live[1]) { Fail "node.toml changed when the same install was repeated" }

        # One backup per re-run of an existing install. The first run creates
        # the directory, so it makes none: four runs, three backups.
        $baks = @(Get-ChildItem $target -Filter 'node.toml.*.bak' -ErrorAction SilentlyContinue)
        if ($baks.Count -ne 3) {
            Fail "expected 3 backups after 4 back-to-back runs, found $($baks.Count) -- a backup was overwritten"
        }
        if (@($baks.Name | Sort-Object -Unique).Count -ne 3) { Fail "backup names are not distinct" }

        # Both prior configurations are readable, not merely present: two
        # backups holding the first peer, one holding the peer it was changed to.
        $bodies = @($baks | ForEach-Object { Get-Content $_.FullName -Raw })
        $withOriginal = @($bodies | Where-Object { $_ -match [regex]::Escape('127.0.0.1:28444') }).Count
        $withChanged = @($bodies | Where-Object { $_ -match [regex]::Escape('127.0.0.1:28454') }).Count
        if ($withOriginal -ne 2) { Fail "expected 2 backups holding the original peer, found $withOriginal" }
        if ($withChanged -ne 1) { Fail "expected 1 backup holding the changed peer, found $withChanged" }

        # And the live configuration is the last one asked for, which is also
        # the state the scenarios after this one expect.
        if ($live[3] -notmatch [regex]::Escape('127.0.0.1:28444')) { Fail "live node.toml is not the last configuration installed" }

        return "4 back-to-back runs, 3 distinct backups, both prior configurations readable"
    }

    Scenario 'install preserves the wallet and the chain' {
        # A wallet regenerated by a re-install would be a lost key, which is the
        # single most expensive thing this tooling could do.
        $addressBefore = (Invoke-Native -Exe $node -Arguments @('address', '--dir', $target)).Text.Trim()
        $walletBefore = (Get-FileHash (Join-Path $target 'wallet.vwlt') -Algorithm SHA256).Hash
        $run = Invoke-Node -Dir $target -ExtraArgs @('--mine', '--blocks', '2')
        if ($run.ExitCode -ne 0) { Fail "could not mine: $($run.Stderr)" }
        $heightBefore = Get-Height -Dir $target

        $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'install-node.ps1'),
            '-Dir', $target, '-ConfigProfile', 'community', '-BinDir', $stage)
        if ($r.ExitCode -ne 0) { Fail "re-install failed: $($r.Text)" }

        $addressAfter = (Invoke-Native -Exe $node -Arguments @('address', '--dir', $target)).Text.Trim()
        $walletAfter = (Get-FileHash (Join-Path $target 'wallet.vwlt') -Algorithm SHA256).Hash
        $heightAfter = Get-Height -Dir $target
        if ($addressAfter -ne $addressBefore) { Fail "the payout address changed" }
        if ($walletAfter -ne $walletBefore) { Fail "wallet.vwlt was rewritten" }
        if ($heightAfter -ne $heightBefore) { Fail "height changed: $heightBefore -> $heightAfter" }
        return "wallet and chain untouched across a re-install at height $heightAfter"
    }

    Scenario 'service install and uninstall are idempotent' {
        try {
            for ($i = 0; $i -lt 2; $i++) {
                $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
                    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'service-node.ps1'),
                    '-Action', 'Install', '-Dir', $target, '-BinDir', $stage,
                    '-TaskName', $taskName, '-Trigger', 'AtLogOn')
                if ($r.ExitCode -ne 0) { Fail "install run $i failed: $($r.Text)" }
            }
            # Two installs, one task. -Force replaces rather than duplicating.
            $tasks = @(Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue)
            if ($tasks.Count -ne 1) { Fail "expected 1 task, found $($tasks.Count)" }

            # Stopping something already stopped is not an error.
            $stop = Invoke-Native -Exe 'powershell.exe' -Arguments @(
                '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'service-node.ps1'),
                '-Action', 'Stop', '-Dir', $target, '-TaskName', $taskName)
            if ($stop.ExitCode -ne 0) { Fail "stopping an idle task failed: $($stop.Text)" }

            for ($i = 0; $i -lt 2; $i++) {
                $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
                    '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'service-node.ps1'),
                    '-Action', 'Uninstall', '-TaskName', $taskName)
                if ($r.ExitCode -ne 0) { Fail "uninstall run $i failed: $($r.Text)" }
            }
            if (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue) {
                Fail "the task survived uninstall"
            }
            # And uninstall must not take the data with it.
            if (-not (Test-Path (Join-Path $target 'wallet.vwlt'))) { Fail "uninstall deleted the wallet" }
            if (-not (Test-Path (Join-Path $target 'chain'))) { Fail "uninstall deleted the chain" }
            return "2 installs -> 1 task; 2 uninstalls -> none; data directory intact"
        }
        finally {
            Unregister-ScheduledTask -TaskName $taskName -Confirm:$false -ErrorAction SilentlyContinue
        }
    }

    Scenario 'firewall audit is read-only and repeatable' {
        # Audit needs no elevation, which is the point: the check everyone can
        # run is the one that gets run.
        $a = Invoke-Native -Exe 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $firewallScript, '-Action', 'Audit')
        $b = Invoke-Native -Exe 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $firewallScript, '-Action', 'Audit')
        if ($a.ExitCode -ne 0) { Fail "audit exited $($a.ExitCode): $($a.Text)" }
        if ($a.Text -ne $b.Text) { Fail "two audits disagreed, so one of them changed something" }
        if ($a.Text -notmatch '28446') { Fail "the audit does not mention the operator surface port" }
        return "identical across two runs, and it reports on 28446"
    }

    Scenario 'upgrading to the version already installed does nothing' {
        $before = @(Get-ChildItem (Join-Path $target 'upgrade-backups') -Directory -ErrorAction SilentlyContinue).Count
        $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'upgrade-node.ps1'),
            '-Dir', $target, '-NewBinary', $node, '-BinDir', $stage, '-TaskName', $taskName)
        if ($r.ExitCode -ne 0) { Fail "exited $($r.ExitCode): $($r.Text)" }
        if ($r.Text -notmatch 'Nothing to do') { Fail "it did not recognise the same version: $($r.Text)" }
        $after = @(Get-ChildItem (Join-Path $target 'upgrade-backups') -Directory -ErrorAction SilentlyContinue).Count
        if ($after -ne $before) { Fail "a no-op upgrade created a backup directory" }
        return "recognised as a no-op; no backup, no stop, no restart"
    }

    Scenario 'a genesis mismatch is refused before anything is stopped' {
        # The check that makes an upgrade safe to run on a live node: a binary
        # for another network is not an upgrade, and finding out afterwards
        # would mean a stopped node and an orphaned chain.
        $fake = Join-Path $Root 'fake-node.cmd'
        # A stand-in that answers `version` for a different genesis. The script
        # only ever asks the binary what it is, so this is a faithful fixture.
        Set-Content -Path $fake -Encoding ascii -Value @(
            '@echo off',
            'echo 9.9.9',
            'echo network veltris-other-network',
            'echo genesis 0000000000000000000000000000000000000000000000000000000000000000'
        )
        $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'upgrade-node.ps1'),
            '-Dir', $target, '-NewBinary', $fake, '-BinDir', $stage, '-TaskName', $taskName)
        if ($r.ExitCode -eq 0) { Fail "a different genesis was accepted: $($r.Text)" }
        if ($r.Text -notmatch 'different genesis') { Fail "refused for the wrong reason: $($r.Text)" }
        # And the installed binary is still the real one.
        $still = (((Invoke-Native -Exe $stagedNode -Arguments @('version')).Text -split "`n")[0]).Trim()
        if ($still -ne (((Invoke-Native -Exe $node -Arguments @('version')).Text -split "`n")[0]).Trim()) {
            Fail "the installed binary was replaced anyway"
        }
        return "refused by genesis, installed binary untouched"
    }

    Scenario 'rollback keeps operator edits rather than discarding them' {
        # node.toml must be restored on rollback -- NodeConfig is
        # deny_unknown_fields, so an older binary refuses a newer file. The
        # question is whether an edit made since the upgrade survives that.
        $cfg = Join-Path $target 'node.toml'
        Set-Field -Path $cfg -Key 'coinbase_tag' -Value '"operator-edit/1"'
        $backups = Join-Path $target 'upgrade-backups'
        New-Item -ItemType Directory -Force -Path (Join-Path $backups '19700101-000000') | Out-Null
        $slot = Join-Path $backups '19700101-000000'
        Copy-Item $stagedNode (Join-Path $slot 'veltris-node.exe')
        # A config as it was BEFORE the operator's edit.
        $older = (Get-Content $cfg -Raw) -replace '(?m)^coinbase_tag = .*$', 'coinbase_tag = "before-edit/1"'
        [System.IO.File]::WriteAllText((Join-Path $slot 'node.toml'), $older, (New-Object System.Text.UTF8Encoding($false)))

        $walletBefore = (Get-FileHash (Join-Path $target 'wallet.vwlt') -Algorithm SHA256).Hash
        $heightBefore = Get-Height -Dir $target

        $r = Invoke-Native -Exe 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $stage 'upgrade-node.ps1'),
            '-Dir', $target, '-BinDir', $stage, '-TaskName', $taskName, '-Rollback')
        if ($r.ExitCode -ne 0) { Fail "rollback exited $($r.ExitCode): $($r.Text)" }

        $now = Get-Content $cfg -Raw
        if ($now -notmatch 'before-edit/1') { Fail "the backed-up node.toml was not restored" }
        # The edit is not lost -- it is beside the file.
        $kept = @(Get-ChildItem $target -Filter 'node.toml.*.bak' | ForEach-Object {
                Get-Content $_.FullName -Raw } | Where-Object { $_ -match 'operator-edit/1' })
        if ($kept.Count -lt 1) { Fail "the operator's edit was discarded, not kept as a .bak" }

        $walletAfter = (Get-FileHash (Join-Path $target 'wallet.vwlt') -Algorithm SHA256).Hash
        if ($walletAfter -ne $walletBefore) { Fail "rollback rewrote the wallet" }
        if ((Get-Height -Dir $target) -ne $heightBefore) { Fail "rollback changed the chain height" }
        return "config restored, operator edit kept as .bak, wallet and chain untouched"
    }

    if (-not $KeepRoot) { Remove-Item -Recurse -Force $stageRoot -ErrorAction SilentlyContinue }
}

# ---- report -----------------------------------------------------------------

Write-Host ""
Write-Host ("{0} scenarios, {1} passed, {2} failed" -f ($passed + $failed), $passed, $failed)

if ($KeepRoot -or $failed -gt 0) {
    Write-Host "scratch kept at $Root"
}
else {
    Remove-Item -Recurse -Force $Root -ErrorAction SilentlyContinue
}

if ($failed -gt 0) { exit 1 }
exit 0
