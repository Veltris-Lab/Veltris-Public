#requires -Version 5.1
<#
.SYNOPSIS
    The REAL veltris-node binary: startup, mining, maturity, synchronization,
    relay, confirmation, shutdown, crash recovery, backup and restore.

.DESCRIPTION
    Workstream A. Everything here drives the actual executable built from the
    APPROVED snapshot with the same features the released Windows build uses
    (`--features experimental-ap1`, the set `client-build-wf2` pins). No
    library call, no mock: the binary is started as a child process, told to
    do something, and its own output and its own data directory are read back.

    WHAT IT RUNS ON. One disposable private-testnet data directory per
    scenario, under this suite's own temp folder, deleted afterwards. The
    private testnet is the right network for this and the only one that can
    be: its proof-of-work parameters are a 256 KiB scratchpad and 4096
    iterations, so a block takes milliseconds; its magic is VLTP, so nothing
    it produces is valid anywhere else; and its genesis allocation is a faucet
    whose seed tag is PUBLISHED in the approved source.

    WHAT IT DOES NOT TOUCH. No public-testnet VM, no real wallet, no signing
    key, no network beyond loopback. Mainnet is exercised only by asserting
    that it REFUSES to start, which is the current state of the approved
    source and the single largest launch blocker.

    ON MAINNET. NL1xx asserts, from the binary rather than from a reading of
    the source, that `genesis` and `init` both refuse `veltris-mainnet` and
    name the public genesis ceremony, and that `init` leaves no directory
    behind. That refusal is a FEATURE and it is also the reason there is no
    mainnet acceptance evidence in this suite: there is no mainnet to run.

.PARAMETER SnapshotDir
    The approved source tree. Read only; the build goes elsewhere.

.PARAMETER BuildDir
    Where cargo puts the build. Defaults to
    %LOCALAPPDATA%\Veltris\nlb-<16 hex of the crate's source digest>.

    CYCLE 24, PRIORITY 4. It used to default to one STABLE name under %TEMP%,
    which Windows temp cleanup emptied on 2026-12-07 while leaving cargo's
    fingerprints reading fresh -- NL002 failed, NL003 passed on a
    sixteen-hour-old executable, and 105 assertions ran against a binary that
    run did not build. The default is now outside the folder that sweep
    targets, and its name IS the source identity, so two different sources
    cannot share an output directory and hand each other a survivor. The
    build is still cached: unchanged source reuses its directory.

.PARAMETER OutFile
    Optional one-line summary for the regression runner.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$SnapshotDir,
    [Parameter(Mandatory = $false)][string]$BuildDir = '',
    [Parameter(Mandatory = $false)][string]$OutFile = '',
    # CYCLE 25, PRIORITY 1 requirement 1: the identity of the regression
    # invocation this suite belongs to. The runner generates it once and hands
    # the same value to every suite, so the build pointer this suite publishes
    # can be matched against the run that is about to consume it. Defaulted
    # here only so the suite remains runnable on its own; a standalone run
    # then publishes a pointer that NO other run can use, which is correct.
    [Parameter(Mandatory = $false)][string]$RunId = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object 'System.Collections.Generic.HashSet[string]'

function Test-Id {
    param([Parameter(Mandatory = $true)][string]$Id,
          [Parameter(Mandatory = $true)][string]$What,
          [Parameter(Mandatory = $true)][bool]$Ok,
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Detail = '')
    if (-not $script:Ids.Add($Id)) { Write-Host ("  FAIL  {0}  DUPLICATE TEST ID" -f $Id); $script:Fail++; return }
    if ($Ok) { $script:Pass++; Write-Host ("  PASS  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "  [$Detail]" } else { '' })) }
    else { $script:Fail++; Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "`n          $Detail" } else { '' })) }
}

# ===========================================================================
# CYCLE 24, PRIORITY 4 -- THREE HELPERS THE BUILD SECTION NEEDS
# ===========================================================================

$script:Blocked = 0
$script:Stopped = ''

function Format-Tail {
    <#
      Join the last N lines of a diagnostic into ONE string.

      THE DEFECT THIS EXISTS TO REMOVE, measured on this host on 2026-12-08
      (PowerShell 5.1.26100.9818):

          ("exit {0}: {1}" -f $b.Exit, ($b.Text -split "`r?`n" |
              Select-Object -Last 4) -join ' / ')
          ->  exit 101: System.Object[]

      `-f` binds TIGHTER than `-join`, so the format operator receives the
      ARRAY, renders it as its type name, and the `-join` then runs on the
      finished string and finds nothing to join. The operator is told the
      exit code and NOTHING about why cargo failed -- which is exactly what
      Cycle 23's NL002 transcript shows.

      The fix is one pair of parentheses, so the risk is that the next person
      writes it inline again. It is a FUNCTION so that there is one place
      that gets it right and a name that says what it returns.
    #>
    param(
        [Parameter(Mandatory = $true)][AllowEmptyString()][AllowNull()][string]$Text,
        [Parameter(Mandatory = $false)][int]$Lines = 6,
        [Parameter(Mandatory = $false)][string]$Separator = ' / '
    )
    if ($null -eq $Text -or $Text -eq '') { return '(no output)' }
    $tail = @($Text -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -Last $Lines)
    if ($tail.Count -eq 0) { return '(no output)' }
    return ($tail -join $Separator)
}

function Write-NotExecuted {
    <#
      Report every assertion this suite did NOT run, by id, with a reason.

      THE AUTHORIZED CORRECTION, in terms: "mark dependent assertions BLOCKED
      or NOT EXECUTED." Cycle 23's NL002 failed and the suite carried on; 105
      further assertions ran against a sixteen-hour-old executable and were
      reported as passes. The opposite mistake is as bad: stopping silently
      leaves a transcript in which those ids simply are not mentioned, and a
      reader cannot tell a suite that skipped them from a suite that never
      had them.

      THE LIST COMES FROM THIS FILE. The ids are read back out of the suite's
      own source -- every `Test-Id 'NLxxx'` literal -- minus the ones already
      executed. A hand-maintained list would go stale the first time somebody
      added an assertion, and a stale list is how an id disappears from a
      transcript without anybody noticing.

      BLOCKED IDS ARE COUNTED SEPARATELY and are NOT added to the assertion
      total. A blocked assertion established nothing; counting it would make
      a run that proved less look like a run that proved the same amount.
    #>
    param([Parameter(Mandatory = $true)][string]$Reason)
    $self = $PSCommandPath
    if (-not $self) { $self = $MyInvocation.MyCommand.Path }
    $declared = New-Object 'System.Collections.Generic.List[string]'
    if ($self -and (Test-Path -LiteralPath $self -PathType Leaf)) {
        foreach ($m in [regex]::Matches(
                [System.IO.File]::ReadAllText($self), "Test-Id\s+'([A-Z]{2}[0-9]{3}[0-9a-z]*)'")) {
            $id = $m.Groups[1].Value
            if (-not $script:Ids.Contains($id) -and -not $declared.Contains($id)) {
                [void]$declared.Add($id)
            }
        }
    }
    Write-Host ''
    Write-Host '-- NOT EXECUTED --'
    Write-Host ("  {0}" -f $Reason)
    if ($declared.Count -eq 0) {
        Write-Host '  (no further assertion ids were declared after this point)'
        return
    }
    foreach ($id in $declared) {
        Write-Host ("  BLOCKED  {0}  NOT EXECUTED -- no verified current build" -f $id)
    }
    $script:Blocked = $declared.Count
    Write-Host ("  blocked ids : {0}" -f $script:Blocked)
}

function Get-SourceKey {
    <#
      A content digest over the source a build of this crate depends on.

      USED AS THE BUILD DIRECTORY'S NAME, not as a correctness check. What
      makes the binary trustworthy is that cargo ran and returned 0 and the
      artefact was digested afterwards -- `build-identity.mjs` does that and
      BI3xx proves it catches the stale case. This key only decides WHICH
      directory a given source builds into, so that two different sources can
      never share one output directory and hand each other a survivor.

      CONTENT, NOT TIMESTAMPS. Cycle 11's rule: an mtime is a pointer to what
      to hash, never an answer.
    #>
    param([Parameter(Mandatory = $true)][string]$Dir)
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $files = @(Get-ChildItem -LiteralPath (Join-Path $Dir 'src') -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.Extension -in @('.rs', '.toml', '.lock') })
        foreach ($extra in @('Cargo.toml', 'Cargo.lock', 'build.rs')) {
            $p = Join-Path $Dir $extra
            if (Test-Path -LiteralPath $p -PathType Leaf) { $files += (Get-Item -LiteralPath $p) }
        }
        $ordered = @($files | Sort-Object -Property FullName)
        foreach ($f in $ordered) {
            $rel = [System.Text.Encoding]::UTF8.GetBytes($f.FullName.Substring($Dir.Length).Replace('\', '/') + "`n")
            $null = $sha.TransformBlock($rel, 0, $rel.Length, $null, 0)
            $bytes = [System.IO.File]::ReadAllBytes($f.FullName)
            if ($bytes.Length -gt 0) { $null = $sha.TransformBlock($bytes, 0, $bytes.Length, $null, 0) }
        }
        $null = $sha.TransformFinalBlock(@(), 0, 0)
        return @{
            Key   = ([System.BitConverter]::ToString($sha.Hash) -replace '-', '').ToLowerInvariant()
            Count = $ordered.Count
        }
    } finally {
        $sha.Dispose()
    }
}

# THE ONE ARGUMENT ENCODER. Dot-sourced rather than reimplemented: this suite
# passes data-directory paths, and this suite's temp folder is under a path
# that contains no space today and may not always. An array handed to
# Start-Process is joined with spaces, so argv boundaries are lost; and an
# array containing an empty string makes Start-Process reject the whole call.
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$argvModule = Join-Path (Split-Path -Parent $here) 'VeltrisArgv.ps1'
if (-not (Test-Path -LiteralPath $argvModule -PathType Leaf)) {
    Write-Host "  FAIL  NL000  VeltrisArgv.ps1 is missing, so arguments cannot be encoded correctly"
    Write-Host ''
    Write-Host '=== TOTALS ==='
    Write-Host '  unique test ids : 1'
    Write-Host '  passed          : 0'
    Write-Host '  failed          : 1'
    exit 1
}
. $argvModule

# THE ONE CONFIGURATION WRITER, dot-sourced for the same reason as the
# encoder: this suite re-ports four data directories, and the writer it used
# to carry rewrote a key IF ONE ALREADY EXISTED, did nothing at all if one did
# not, and verified nothing afterwards. A node with no peers configured prints
# "no peers and no seeds are configured" and sits at height 0 for ever, which
# in a transcript is indistinguishable from broken synchronization. See
# VeltrisNodeToml.ps1 for what it refuses and what it verifies.
$tomlModule = Join-Path (Split-Path -Parent $here) 'VeltrisNodeToml.ps1'
if (-not (Test-Path -LiteralPath $tomlModule -PathType Leaf)) {
    Write-Host "  FAIL  NL000b  VeltrisNodeToml.ps1 is missing, so no data directory can be re-ported"
    Write-Host ''
    Write-Host '=== TOTALS ==='
    Write-Host '  unique test ids : 1'
    Write-Host '  passed          : 0'
    Write-Host '  failed          : 1'
    exit 1
}
. $tomlModule

# ===== CYCLE 24, PRIORITY 4: WHERE THE BUILD GOES =====
#
# WHAT WAS HERE, AND WHAT IT COST. The default was
# `$env:TEMP\veltris-node-lifecycle-build` -- one STABLE name inside the
# folder Windows temp cleanup empties. On 2026-12-07 that cleanup emptied 9
# of 10 build-script `out/` directories 81 seconds before a run, with the
# disk 93% full. Cargo's fingerprints still read fresh, so `include!` hit a
# deleted generated file, NL002 failed, and NL003 -- a bare `Test-Path` --
# PASSED on a sixteen-hour-old executable. 105 assertions then ran against a
# binary that run did not build.
#
# MEASURED AGAIN TODAY, 2026-12-08, before this change: that same directory
# still holds 10 build-script `out/` dirs of which 9 are EMPTY. The condition
# is not historical.
#
# THREE PROPERTIES, EACH FOR A REASON:
#
#   NOT UNDER %TEMP%. `%LOCALAPPDATA%\Veltris` is not a path Storage Sense's
#   "temporary files" sweep targets. That is the whole of the fix for the
#   cleanup; everything else is about what a cleanup must not be able to do
#   quietly.
#
#   UNIQUELY IDENTIFIED BY WHAT IT BUILDS. The leaf is the first 16 hex of a
#   content digest over the crate's source. Two different sources CANNOT
#   share an output directory, so an executable left by an earlier build can
#   never be a survivor for different source. It also keeps the cache: the
#   same source reuses its directory, which is why this suite's first build
#   is slow and its later ones are not.
#
#   SHORT. Cycle 16 lost a run to a 262-character path. This leaf is about
#   forty characters before cargo adds its own.
#
# AND -BuildDir STILL OVERRIDES, unchanged, for a caller that wants to say.
if ($BuildDir -eq '') {
    $srcKey = Get-SourceKey -Dir $SnapshotDir
    $buildRoot = Join-Path $env:LOCALAPPDATA 'Veltris'
    $BuildDir = Join-Path $buildRoot ('nlb-' + $srcKey.Key.Substring(0, 16))
    $script:SourceKey = $srcKey
} else {
    $script:SourceKey = $null
}
# THE POINTER THE REGRESSION RUNNER READS. `wallet-encryption.tests.ps1` is
# handed this suite's build as `-SnapshotBuild`, and the runner named the old
# TEMP path as a LITERAL -- a hidden coupling between two suites through a
# hard-coded temp directory. It is written only after the build is verified,
# so a consumer can never be pointed at an unverified artefact.
$script:BuildPointer = Join-Path (Join-Path $env:LOCALAPPDATA 'Veltris') 'nlb-current.json'

# ===== CYCLE 25, PRIORITY 1 =====
#
# WHAT CYCLE 24 GOT WRONG HERE, in one sentence: the pointer's WRITE was
# guarded and nothing else was. Nothing deleted it, so a failed build left the
# previous run's pointer live; and the consumer checked only that the file it
# named existed, so every recorded identity field was decoration.
#
# THREE CHANGES, and the third is the one that makes the other two matter:
#
#   THE POINTER IS CLEARED BEFORE THE BUILD, not after a failure. It is the
#   detector that does it, in the same process that runs cargo, so no failure
#   path -- including one that reaches no catch block -- can leave a stale
#   pointer behind.
#
#   THE ARTEFACT IS REMOVED BEFORE THE BUILD, so "cargo exited 0 and the file
#   is there" means this cargo produced it. Comparing digests afterwards
#   cannot establish that: two builds of one source produce identical bytes,
#   so a survivor is invisible to a digest check exactly when the source has
#   not changed.
#
#   THE POINTER CARRIES THIS RUN'S IDENTITY, so the consumer can reject one
#   left by any other run rather than inspecting its contents and hoping.
if ($RunId -eq '') {
    $RunId = '{0}-standalone-{1}' -f (Get-Date).ToUniversalTime().ToString('yyyyMMddTHHmmss'), ([System.Guid]::NewGuid().ToString('N').Substring(0, 12))
    Write-Host ("  run-id                {0}  (generated: this suite was run standalone)" -f $RunId)
} else {
    Write-Host ("  run-id                {0}  (supplied by the regression runner)" -f $RunId)
}
$script:RunId = $RunId
$work = Join-Path $env:TEMP ('veltris-nl-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10))
$null = New-Item -ItemType Directory -Path $work -Force

$script:NodeExe = ''
$script:RunSeq = 0

function Read-SharedText {
    <#
      Read a file a RUNNING process is still writing.

      `[System.IO.File]::ReadAllText` opens with FileShare.Read, which throws
      "because it is being used by another process" against a redirected
      stdout file whose child is alive. Measured here on 2026-11-30: NL605
      killed the suite at that line rather than failing one assertion. The
      FileStream has to be opened with FileShare.ReadWrite, and a missing
      file is an empty string rather than a throw, because a node that has
      printed nothing yet has no file.
    #>
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return '' }
    $fs = $null
    try {
        $fs = New-Object System.IO.FileStream($Path,
            [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read,
            [System.IO.FileShare]::ReadWrite)
        $sr = New-Object System.IO.StreamReader($fs)
        return $sr.ReadToEnd()
    } catch {
        return ''
    } finally {
        if ($null -ne $fs) { try { $fs.Dispose() } catch { } }
    }
}

function Invoke-Exe {
    <#
      Run an executable to completion and return its exit code and combined
      output. Streams go to FILES, never to a pipe this process drains by
      hand: a child that fills a pipe nobody is reading blocks for ever.
    #>
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$Arguments,
        [Parameter(Mandatory = $false)][int]$TimeoutMs = 180000,
        [Parameter(Mandatory = $false)][string]$WorkingDirectory = ''
    )
    $script:RunSeq++
    $out = Join-Path $work ('run-{0:d3}.out' -f $script:RunSeq)
    $err = $out + '.err'
    $sp = @{
        FilePath = $Exe; NoNewWindow = $true; PassThru = $true
        RedirectStandardOutput = $out; RedirectStandardError = $err
    }
    if ($WorkingDirectory -ne '') { $sp['WorkingDirectory'] = $WorkingDirectory }
    $sp = Add-VeltrisArgumentList -Splat $sp -Arguments $Arguments
    $p = Start-Process @sp
    $null = $p.Handle   # quirk: .ExitCode stays $null unless Handle is read early
    if (-not $p.WaitForExit($TimeoutMs)) {
        try { $p.Kill() } catch { }
        $null = $p.WaitForExit(10000)
        return [pscustomobject]@{ Exit = -999; Text = 'TIMED OUT'; TimedOut = $true }
    }
    $text = (Read-SharedText -Path $out) + (Read-SharedText -Path $err)
    # ===== CYCLE 24, PRIORITY 4 =====
    #
    # THE TWO STREAMS ARE RETURNED SEPARATELY AS WELL AS JOINED. The
    # authorized correction says "preserve Cargo's actual exit code, stdout
    # and stderr". A caller handed only the concatenation cannot say which
    # stream a line came from, and cargo puts its diagnostics on stderr while
    # a build script's `println!` goes to stdout -- the Cycle 23 failure had
    # its cause on stderr and its symptom on neither.
    #
    # `Text` is unchanged for the thirty-odd existing callers; `Out`, `Err`
    # and the two FILE PATHS are added. The paths matter because a transcript
    # that names the file lets an operator read the whole thing after the
    # fact, rather than the last four lines somebody chose.
    return [pscustomobject]@{
        Exit     = $p.ExitCode
        Text     = $text
        Out      = (Read-SharedText -Path $out)
        Err      = (Read-SharedText -Path $err)
        OutPath  = $out
        ErrPath  = $err
        TimedOut = $false
    }
}

function Start-Exe {
    <# Start an executable and return the process plus its output file. #>
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$Arguments
    )
    $script:RunSeq++
    $out = Join-Path $work ('bg-{0:d3}.out' -f $script:RunSeq)
    $sp = @{
        FilePath = $Exe; NoNewWindow = $true; PassThru = $true
        RedirectStandardOutput = $out; RedirectStandardError = ($out + '.err')
    }
    $sp = Add-VeltrisArgumentList -Splat $sp -Arguments $Arguments
    $p = Start-Process @sp
    $null = $p.Handle
    return [pscustomobject]@{ Process = $p; Out = $out }
}

function Read-Bg {
    param([Parameter(Mandatory = $true)][pscustomobject]$Bg)
    return (Read-SharedText -Path $Bg.Out) + (Read-SharedText -Path ($Bg.Out + '.err'))
}

function Wait-ForListening {
    <#
      Wait until a started node has actually opened its listeners.

      THE DEFECT THIS REPLACES, and it caused every intermittent failure in
      this suite's peer-to-peer scenarios:

          $srv = Start-Exe ... ; Start-Sleep -Seconds 3 ; $follower = Start-Exe ...

      Three seconds is a GUESS about how long a node takes to open a chain
      store, validate its tip and bind two sockets. On an idle machine it is
      enough. Under load -- and this suite runs after eight minutes of
      security-blockers in the regression -- it is not, and the follower then
      tries to connect to a port nobody is listening on yet. It gives up,
      reaches height 0, and the failure looks like "synchronization is
      broken" when the truth is "the test started the peer too early".

      Measured across four regression runs: NL601-NL606 failed once this way,
      NL727-NL728 twice, and each time the node under test was fine and the
      scenario passed standalone. A SUITE WHOSE VERDICT DEPENDS ON MACHINE
      LOAD IS NOT A TEST.

      So the readiness is now OBSERVED, in the server's own words: it prints
      `listening <addr>` once per listener, and this waits for that. If it
      never appears the failure says so, with whatever the node did print,
      instead of surfacing three assertions later as a sync failure.
    #>
    param([Parameter(Mandatory = $true)][pscustomobject]$Bg,
          [Parameter(Mandatory = $false)][int]$Expect = 2,
          [Parameter(Mandatory = $false)][int]$TimeoutMs = 120000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        $txt = Read-Bg -Bg $Bg
        $n = @([regex]::Matches($txt, '(?m)^listening\s+\S+')).Count
        if ($n -ge $Expect) {
            return [pscustomobject]@{ Ready = $true; Listeners = $n; Text = $txt }
        }
        # A node that died says so; there is no point waiting out the budget.
        if ($Bg.Process.HasExited) {
            return [pscustomobject]@{ Ready = $false; Listeners = $n; Text = $txt }
        }
        Start-Sleep -Milliseconds 250
    }
    $txt = Read-Bg -Bg $Bg
    return [pscustomobject]@{
        Ready = $false
        Listeners = @([regex]::Matches($txt, '(?m)^listening\s+\S+')).Count
        Text = $txt
    }
}

function Stop-Bg {
    param([Parameter(Mandatory = $true)][pscustomobject]$Bg,
          [Parameter(Mandatory = $false)][switch]$Hard)
    try {
        if (-not $Bg.Process.HasExited) {
            # Hard means SIGKILL-equivalent: no clean shutdown, no index
            # flush, no Drop. That is what NL4xx needs in order to test
            # recovery from a crash rather than recovery from a stop.
            $Bg.Process.Kill()
        }
        $null = $Bg.Process.WaitForExit(20000)
    } catch { }
}

function Node {
    param([Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$Arguments,
          [Parameter(Mandatory = $false)][int]$TimeoutMs = 180000)
    return Invoke-Exe -Exe $script:NodeExe -Arguments $Arguments -TimeoutMs $TimeoutMs
}

function Get-StatusField {
    <# One field out of `veltris-node status` output. #>
    param([Parameter(Mandatory = $true)][string]$Text,
          [Parameter(Mandatory = $true)][string]$Name)
    foreach ($line in ($Text -split "`r?`n")) {
        if ($line -cmatch ('^' + [regex]::Escape($Name) + '\s+(.+?)\s*$')) { return $Matches[1] }
    }
    return ''
}

function New-NodeDir {
    <# init a disposable private-testnet directory and return its path. #>
    param([Parameter(Mandatory = $true)][string]$Name,
          [Parameter(Mandatory = $false)][string]$Encryption = 'none')
    $dir = Join-Path $work $Name
    $r = Node -Arguments @('init', '--dir', $dir, '--network', 'veltris-private-testnet-1',
        '--wallet-encryption', $Encryption)
    if ($r.Exit -ne 0) { throw ("init {0} failed ({1}): {2}" -f $Name, $r.Exit, $r.Text) }
    return $dir
}

function Set-TomlPorts {
    <#
      Re-port a data directory so two nodes can run on one host.

      A thin wrapper over Set-VeltrisNodeTomlPorts, which fails closed on a
      missing or duplicated key, reads the file back and compares every value,
      and then has the NODE ITSELF read it (`check --dir` prints its own peer
      counts). The predecessor of that function lived here and did none of
      those things.

      The ports are not root keys -- they are in [services] -- and the
      predecessor matched them with `^p2p_port\s*=`, which cannot tell one
      table from another. See VeltrisNodeToml.ps1.
    #>
    param([Parameter(Mandatory = $true)][string]$Dir,
          [Parameter(Mandatory = $true)][int]$P2p,
          [Parameter(Mandatory = $true)][int]$Relay,
          [Parameter(Mandatory = $true)][int]$Observe,
          [Parameter(Mandatory = $false)][AllowEmptyCollection()][string[]]$Peers = @(),
          [Parameter(Mandatory = $false)][AllowEmptyCollection()][string[]]$RelayPeers = @(),
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$LogLevel = '')
    return Set-VeltrisNodeTomlPorts -Dir $Dir -P2p $P2p -Relay $Relay -Observe $Observe `
        -Peers $Peers -RelayPeers $RelayPeers -LogLevel $LogLevel -VerifyWith $script:NodeExe
}

function Get-BgDiag {
    <#
      Everything knowable about a started node, in one line.

      THE DATUM THAT WAS MISSING FOR TWO CYCLES IS THE EXIT CODE. NL601 to
      NL606 failed in the 2026-11-30 and 2026-12-01 consolidated runs, and
      "reached 0" was the whole of the evidence. The follower had in fact
      EXITED, with exit 1 and a message on its own stream, and no assertion
      printed either. Cycle 10 reproduced it: a read-only `status` holding the
      chain lock stops a node starting (evidence/70). An exit code and the
      node's last lines name that in the transcript instead of leaving it to
      be inferred a cycle later.
    #>
    param([Parameter(Mandatory = $true)][pscustomobject]$Bg,
          [Parameter(Mandatory = $false)][int]$Lines = 5)
    $txt = Read-Bg -Bg $Bg
    $tail = (($txt -split "`r?`n" | Where-Object { $_.Trim() -ne '' } |
        Select-Object -Last $Lines) -join ' | ')
    $exited = $false
    $code = ''
    try {
        $exited = $Bg.Process.HasExited
        if ($exited) { $code = ("{0} (0x{0:X8})" -f $Bg.Process.ExitCode) }
    } catch { $code = 'unreadable' }
    $listeners = @([regex]::Matches($txt, '(?m)^listening\s+\S+')).Count
    return ("pid {0}; exited {1}{2}; listeners {3}; said: {4}" -f `
        $(try { $Bg.Process.Id } catch { '?' }),
        $exited,
        $(if ($code -ne '') { "; exit $code" } else { '' }),
        $listeners,
        $(if ($tail -ne '') { $tail } else { '(nothing at all)' }))
}

function Wait-ForHeight {
    <# Poll `status` until the height reaches $Target, or give up. #>
    param([Parameter(Mandatory = $true)][string]$Dir,
          [Parameter(Mandatory = $true)][int]$Target,
          [Parameter(Mandatory = $false)][int]$TimeoutMs = 90000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $last = -1
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        $s = Node -Arguments @('status', '--dir', $Dir) -TimeoutMs 30000
        $h = Get-StatusField -Text $s.Text -Name 'height'
        if ($h -ne '') { $last = [int]$h }
        if ($last -ge $Target) { return $last }
        Start-Sleep -Milliseconds 700
    }
    return $last
}

$privateGenesis = '00613eb91ddcd943ce563ba200edd0a8f17e9e7152232301dceb6cdc1aafc7df'
$stardustPerVltr = 100000000L
$era0 = 100L * $stardustPerVltr
$maturity = 100

try {
    Write-Host ''
    Write-Host '=== VELTRIS NODE LIFECYCLE -- THE REAL BINARY, A PRIVATE OFFLINE NETWORK ==='
    Write-Host ''

    # -- NL0xx  build the binary from the approved source -------------------
    Write-Host '-- NL0xx  the binary, built from the approved snapshot --'
    $manifest = Join-Path $SnapshotDir 'Cargo.toml'
    Test-Id 'NL001' 'the approved snapshot has a Cargo.toml' `
        (Test-Path -LiteralPath $manifest -PathType Leaf) $manifest
    # CYCLE 28: WHICH KIND OF SOURCE TREE IS THIS, AND SAY SO OUT LOUD.
    #
    # Until this cycle the suite had exactly one contract for -SnapshotDir: a
    # FROZEN review snapshot, every file read-only, which a build must leave
    # byte-identical. Against the Git release candidate that contract is not
    # merely unmet, it is wrong -- cargo writes `target/` inside the working
    # tree by design, so NL004/NL005/NL901 failed three times for a reason that
    # was never about the client.
    #
    # The fix is NOT to drop the assertion. The property it exists to defend is
    # "the build did not modify the SOURCE it was handed", and that property
    # holds in both worlds; only the definition of "unchanged" differs. So the
    # mode is detected from a fact on disk, ASSERTED as its own test so it
    # appears in the evidence rather than being chosen silently, and each mode
    # gets the strongest statement available to it:
    #
    #   Frozen : no file under the tree changed at all, and no `target/` exists.
    #   Live   : no TRACKED file changed -- checked with `git status`, which
    #            compares CONTENT and so catches an edit that keeps the byte
    #            count identical, something the file-list comparison cannot do.
    #
    # The positive half of the location boundary is NL003g above, which pins
    # buildRoot to $BuildDir and the directory leaf to ^nlb-[0-9a-f]{16}$. That
    # assertion is untouched by any of this and passes in both modes.
    $script:SourceMode = if (Test-Path -LiteralPath (Join-Path $SnapshotDir '.git')) { 'Live' } else { 'Frozen' }
    Test-Id 'NL001b' 'the source tree declares which contract it is held to' `
        ($script:SourceMode -in @('Live', 'Frozen')) `
        ("$($script:SourceMode) ($(if ($script:SourceMode -eq 'Live') { 'a git working tree: cargo writes target/ here' } else { 'a frozen snapshot: nothing may change' }))")

    $snapBefore = ''
    if (Test-Path -LiteralPath (Join-Path $SnapshotDir 'src') -PathType Container) {
        $snapBefore = (Get-ChildItem -LiteralPath $SnapshotDir -Recurse -File |
            Where-Object { $script:SourceMode -eq 'Frozen' -or -not $_.FullName.StartsWith((Join-Path $SnapshotDir 'target'), [System.StringComparison]::OrdinalIgnoreCase) } |
            Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $_.Length }) -join "`n"
    }
    # In Live mode the authority on "did the source change" is git, not a file
    # list. Recorded BEFORE the build so the comparison is against this run's
    # starting point and not against a clean tree the run never had.
    $script:GitDirtyBefore = ''
    if ($script:SourceMode -eq 'Live') {
        $gsb = Invoke-Exe -Exe 'git' -Arguments @('-C', $SnapshotDir, 'status', '--porcelain', '--untracked-files=no')
        $script:GitDirtyBefore = $gsb.Text.Trim()
    }

    # ===== CYCLE 24, PRIORITY 4: DISK CAPACITY, REPORTED BEFORE THE BUILD ===
    #
    # "Report disk capacity before acceptance", in the directive's words. It
    # is an ASSERTION rather than a printed line because a run that fails for
    # want of disk must say so in its own terms: Cycle 23's cleanup happened
    # with this disk 93% full, and a build that dies of a full disk looks
    # exactly like a build that dies of a code defect unless somebody wrote
    # down how much room there was.
    #
    # THE FLOOR IS DECLARED, not tuned to today. A release build of this
    # crate with its dependency graph occupies a few GB; 10 GB leaves room
    # for it and for the four disposable data directories this suite mines
    # into.
    $minFreeGb = 10
    $drive = $null
    try { $drive = Get-PSDrive -Name ([System.IO.Path]::GetPathRoot($BuildDir).Substring(0, 1)) -ErrorAction Stop } catch { }
    $freeGb = if ($drive) { $drive.Free / 1GB } else { -1 }
    $totalGb = if ($drive) { ($drive.Free + $drive.Used) / 1GB } else { -1 }
    Test-Id 'NL010' ('there is room to build: at least {0} GB free where the build goes' -f $minFreeGb) `
        ($freeGb -ge $minFreeGb) `
        ("{0}: {1:N1} GB free of {2:N1} GB ({3:N0}% used), build dir {4}" -f `
            $(if ($drive) { $drive.Name + ':' } else { '(unknown)' }), $freeGb, $totalGb, `
            $(if ($totalGb -gt 0) { 100 * ($totalGb - $freeGb) / $totalGb } else { 0 }), $BuildDir)
    if ($script:SourceKey) {
        Write-Host ("  build-dir source-key  {0}  ({1} files)" -f $script:SourceKey.Key, $script:SourceKey.Count)
    }
    Write-Host ("  build-dir             {0}" -f $BuildDir)

    # ===== THE BUILD, THROUGH THE EXISTING STALE-BINARY DETECTOR ==========
    #
    # "Reuse the existing stale-binary detector in the lifecycle suite", in
    # the directive's words. That detector is `buildWithIdentity` in
    # tests/build-identity.mjs; `build-identity-cli.mjs` is a marshalling
    # shim over it holding no policy of its own. The decisions that matter --
    # cargo's exit code checked BEFORE the file's existence, the artefact
    # digested AFTER the build, a throw rather than a path to a survivor --
    # stay in the module that BI310/BI313/BI314 prove catches this fault.
    #
    # THE SUITE NO LONGER RUNS CARGO ITSELF. Two code paths to one binary is
    # how the detector came to exist beside a suite that did not use it.
    $null = New-Item -ItemType Directory -Path $BuildDir -Force
    $buildSpec = @{
        crateDir     = $SnapshotDir
        bin          = 'veltris-node'
        features     = @('experimental-ap1')
        release      = $true
        offline      = $true
        locked       = $true
        targetDir    = $BuildDir
        manifestPath = $manifest
        # CYCLE 25, PRIORITY 1. The detector now owns the whole chain: it
        # clears any pointer BEFORE cargo runs, removes the previous artefact
        # so a survivor cannot masquerade as this build's output, and
        # publishes the pointer atomically only after re-reading the finished
        # executable. None of that is policy this suite gets to vary.
        removeArtifactFirst = $true
        pointerPath         = $script:BuildPointer
        runId               = $script:RunId
    } | ConvertTo-Json -Compress
    $detect = Invoke-Exe -Exe 'node' `
        -Arguments @((Join-Path $here 'build-identity-cli.mjs'), $buildSpec) `
        -TimeoutMs 1800000 -WorkingDirectory $here
    $report = $null
    try { $report = $detect.Out | ConvertFrom-Json } catch { }

    # NL002 -- CARGO ITSELF, with its real exit code and its real diagnostics.
    #
    # THE DETAIL IS BUILT WITH `Format-Tail`. What stood here read
    # `("exit {0}: {1}" -f $build.Exit, (... | Select-Object -Last 4) -join ' / ')`,
    # and `-f` binds tighter than `-join`, so the whole diagnostic rendered
    # as the literal text "System.Object[]" -- measured on this host on
    # 2026-12-08. The operator was told the exit code and nothing else.
    # STRICT MODE MAKES AN ABSENT PROPERTY A TERMINATING ERROR, so every read
    # of this report is guarded. The success report carries the diagnostics
    # under `identity` and the failure report carries them at the top level;
    # reading either one blind stops the suite with a message about
    # PowerShell rather than about the build -- which is what the first run
    # of this correction did, and the transcript then showed two passes, no
    # failures, and no mention of the hundred assertions that never ran.
    $buildOk = ($null -ne $report -and $report.ok -eq $true)
    if ($buildOk) {
        # cargo returned 0; that is what `ok` MEANS here, and the detector
        # will not report success on any other exit code.
        $cargoExit = 0
        $cargoErr = $report.identity.cargoStderr
        $cargoOut = $report.identity.cargoStdout
    } else {
        $cargoExit = if ($report -and $report.PSObject.Properties.Name -contains 'cargoExit') { $report.cargoExit } else { $null }
        $cargoErr = if ($report -and $report.PSObject.Properties.Name -contains 'stderr') { $report.stderr } else { $detect.Err }
        $cargoOut = if ($report -and $report.PSObject.Properties.Name -contains 'stdout') { $report.stdout } else { $detect.Out }
    }
    Test-Id 'NL002' 'cargo builds veltris-node offline from the approved source, exit 0' `
        $buildOk `
        ("cargo exit {0} (detector exit {1}) | stderr: {2} | stdout: {3}" -f `
            $(if ($null -ne $cargoExit) { $cargoExit } else { '(not reported)' }), $detect.Exit, `
            (Format-Tail -Text $cargoErr -Lines 8), (Format-Tail -Text $cargoOut -Lines 3))
    if (-not $buildOk) {
        Write-Host ("  cargo stderr file     {0}" -f $detect.ErrPath)
        Write-Host ("  cargo stdout file     {0}" -f $detect.OutPath)
        if ($report -and $report.PSObject.Properties.Name -contains 'exeExisted') {
            Write-Host ("  an executable IS present at that path: {0}  -- which is NOT evidence of a current build" -f $report.exeExisted)
        }
    }

    # NL003 -- THE BINARY IS THE ONE THIS RUN BUILT, not merely a file.
    #
    # "Never treat file existence alone as proof of a successful current
    # build", in the directive's words. Cycle 23's NL003 was
    # `Test-Path -PathType Leaf` and it PASSED while NL002 failed. The
    # question here is whether the DETECTOR recorded a successful build and
    # digested the artefact, which it can only do after cargo returned 0.
    # CYCLE 26, PRIORITY 1 requirement 1: NO CONSTRUCTED PATH ON THE FAILURE
    # LEG. What stood here was
    #
    #     else { Join-Path $BuildDir 'release\veltris-node.exe' }
    #
    # THIS SUITE WAS NOT THE EXPLOITABLE SITE and the record should say so
    # plainly: the guard thirty lines below calls Write-NotExecuted and
    # THROWS whenever the build is unverified, so the constructed path was
    # assigned and never consumed. The live fail-open was in
    # Invoke-VeltrisRegression.ps1, which handed its own constructed
    # `nlb-none` path to a suite that gated on existence alone.
    #
    # IT IS STILL REMOVED, because the only thing standing between this
    # assignment and a launched binary was the ORDER of two blocks, and that
    # is not a protection anybody should have to re-derive. The empty string
    # is a value Test-Path can never satisfy and Start-Process can never
    # launch, so the failure leg now names no file at all.
    $script:NodeExe = if ($buildOk) { $report.identity.exe } else { '' }
    Test-Id 'NL003' 'and the executable is the artefact of THIS build, recorded by the detector' `
        ($buildOk -and $report.identity.cargoSucceeded -eq $true -and `
         $report.identity.exeSha256 -and $report.identity.exeBytes -gt 0) `
        $(if ($buildOk) { ("{0}  {1} bytes" -f $report.identity.exe, $report.identity.exeBytes) } else { 'no verified build' })

    # NL003b -- AND THE FILE ON DISK RIGHT NOW IS STILL THAT ARTEFACT.
    #
    # The digest is re-read here, in this process, after the detector exited.
    # It closes the window the detector cannot close by itself: a cleanup, a
    # concurrent build or another suite replacing the file between the two
    # moments. It is cheap and it is the only check that covers the gap.
    $onDisk = ''
    if ($buildOk -and (Test-Path -LiteralPath $script:NodeExe -PathType Leaf)) {
        $onDisk = (Get-FileHash -Algorithm SHA256 -LiteralPath $script:NodeExe).Hash.ToLowerInvariant()
    }
    Test-Id 'NL003b' 'and its SHA-256 re-read now still matches what the build recorded' `
        ($buildOk -and $onDisk -ne '' -and $onDisk -eq $report.identity.exeSha256) `
        $(if ($buildOk) { ("recorded {0} / on disk {1}" -f `
            $report.identity.exeSha256.Substring(0, 16), $(if ($onDisk) { $onDisk.Substring(0, 16) } else { '(absent)' })) } else { 'no verified build' })

    # THE IDENTITY, PRINTED INTO THE TRANSCRIPT. A per-suite transcript that
    # does not say which binary ran cannot be compared with another run's.
    if ($buildOk) {
        foreach ($l in $report.lines) { Write-Host ("  {0}" -f $l) }
    }

    # ===== AND IF THERE IS NO VERIFIED CURRENT BUILD, NOTHING ELSE RUNS ====
    #
    # The Cycle 23 guard was `-not (Test-Path $exe)` -- it fires only when
    # the file is MISSING, and the whole point of the fault is that the file
    # is PRESENT. This one asks whether a build was VERIFIED, which is the
    # question NL002 and NL003 answer, and it names every assertion it is
    # about to not run.
    if (-not ($buildOk -and $onDisk -ne '' -and $onDisk -eq $report.identity.exeSha256)) {
        Write-NotExecuted -Reason (
            'no verified current build of veltris-node: every assertion below needs ' +
            'the binary and NONE of them ran. They are not passes and they are not ' +
            'failures of the code under test.')
        throw 'no verified current build: the remaining assertions were not executed'
    }

    # ===== THE POINTER: PUBLISHED BY THE DETECTOR, ASSERTED HERE ==========
    #
    # Cycle 24 wrote the pointer at this point, by hand, inside `try { }
    # catch { }`. THE EMPTY CATCH WAS ITSELF A DEFECT: a publication that
    # failed -- a full disk, a lock, an ACL -- was indistinguishable from one
    # that succeeded, and the run carried on as though a pointer existed.
    #
    # Publication now happens inside the detector, in the same process as the
    # build, because an atomic write belongs next to the thing it describes.
    # What is left here is the part that belongs in a test: asserting that it
    # actually happened, and that what it published is true.
    $pub = $report.pointer
    Test-Id 'NL003c' 'the build pointer was published, and the detector says so' `
        ($null -ne $pub -and $pub.runId) `
        $(if ($pub) { "run-id $($pub.runId)" } else { 'NO POINTER IN THE BUILD REPORT' })

    Test-Id 'NL003d' 'the pointer carries THIS run''s identity, so no other run can consume it' `
        ($null -ne $pub -and $pub.runId -eq $script:RunId) `
        $(if ($pub) { "pointer $($pub.runId) vs run $($script:RunId)" } else { '(no pointer)' })

    Test-Id 'NL003e' 'any pointer left by an earlier run was cleared BEFORE cargo ran' `
        ($report.pointerInvalidatedFirst -eq $true) `
        ("pointerInvalidatedFirst = {0}" -f $report.pointerInvalidatedFirst)

    Test-Id 'NL003f' 'no earlier executable survived into this build, so cargo produced the artefact' `
        ($report.identity.freshArtefactGuaranteed -eq $true) `
        ("existed before = {0}, removed = {1}" -f `
            $report.identity.artefactExistedBeforeBuild, $report.identity.artefactRemovedBeforeBuild)

    # AND THE PUBLISHED RECORD IS RE-VALIDATED FROM DISK, by the same code the
    # consumer will use. A producer that validates its own output with its own
    # in-memory copy has proved nothing about what a reader will find.
    $valSpec = @{
        mode        = 'validate'
        pointerPath = $script:BuildPointer
        expect      = @{
            runId            = $script:RunId
            sourceTreeDigest = $report.identity.sourceTreeDigest
            cargoLockSha256  = $report.identity.cargoLockSha256
            cargoTomlSha256  = $report.identity.cargoTomlSha256
            profile          = $report.identity.profile
            features         = @('experimental-ap1')
            # CYCLE 27, PRIORITY 1: the approved private artefact location and the
            # FORM of the build directory inside it are now part of what the
            # producer must state. This suite CREATED $BuildDir, so it is the
            # one caller that can say so without inferring it from the record
            # it is checking -- which would have been circular.
            buildRoot        = $BuildDir
            buildDirLeaf     = '^nlb-[0-9a-f]{16}$'
        }
    } | ConvertTo-Json -Compress -Depth 6
    $val = Invoke-Exe -Exe 'node' -Arguments @((Join-Path $here 'build-identity-cli.mjs'), $valSpec) `
        -TimeoutMs 120000 -WorkingDirectory $here
    $valReport = $null
    try { $valReport = $val.Out | ConvertFrom-Json } catch { }
    Test-Id 'NL003g' 'and reading that pointer back off disk validates against every field' `
        ($null -ne $valReport -and $valReport.ok -eq $true) `
        $(if ($valReport) { "state $($valReport.state), $($valReport.checked) fields checked$(if (-not $valReport.ok) { ' -- ' + $valReport.reasonText })" } else { "validator produced no JSON (exit $($val.Exit))" })
    if ($valReport -and $valReport.lines) { foreach ($l in $valReport.lines) { Write-Host ("  {0}" -f $l) } }

    # The build must not write into the approved tree.
    $snapAfter = (Get-ChildItem -LiteralPath $SnapshotDir -Recurse -File |
        Where-Object { $script:SourceMode -eq 'Frozen' -or -not $_.FullName.StartsWith((Join-Path $SnapshotDir 'target'), [System.StringComparison]::OrdinalIgnoreCase) } |
        Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $_.Length }) -join "`n"
    Test-Id 'NL004' 'the build wrote nothing into the source tree outside its build output' `
        ($snapBefore -ceq $snapAfter) `
        ("$($script:SourceMode) mode: file list and sizes unchanged$(if ($script:SourceMode -eq 'Live') { ' (target/ excluded: cargo owns it)' })")
    if ($script:SourceMode -eq 'Frozen') {
        Test-Id 'NL005' 'and left no target directory inside it' `
            (-not (Test-Path -LiteralPath (Join-Path $SnapshotDir 'target'))) ''
    }
    else {
        # The Live counterpart, and a STRICTLY STRONGER check than NL004: git
        # compares content, so an edit that preserved the byte count would pass
        # the file-list comparison and fail this one.
        $gsa = Invoke-Exe -Exe 'git' -Arguments @('-C', $SnapshotDir, 'status', '--porcelain', '--untracked-files=no')
        Test-Id 'NL005' 'and modified no tracked source file, by content and not merely by size' `
            ($gsa.Text.Trim() -ceq $script:GitDirtyBefore) `
            $(if ($gsa.Text.Trim() -ceq $script:GitDirtyBefore) { 'git status identical to before the build' } else { "git status CHANGED:`n" + $gsa.Text.Trim() })
    }

    $ver = Node -Arguments @('--version')
    Test-Id 'NL006' 'the binary reports version 0.1.37' `
        ($ver.Text -cmatch '0\.1\.37') ($ver.Text -split "`r?`n")[0]

    # -- NL1xx  mainnet refuses to run --------------------------------------
    Write-Host ''
    Write-Host '-- NL1xx  mainnet, which this build CANNOT start --'
    $mg = Node -Arguments @('genesis', '--network', 'veltris-mainnet')
    Test-Id 'NL101' 'genesis for mainnet is refused with a non-zero exit' ($mg.Exit -ne 0) ("exit {0}" -f $mg.Exit)
    Test-Id 'NL102' 'and the refusal names the public genesis ceremony' `
        ($mg.Text -cmatch 'public genesis ceremony') $mg.Text.Trim()
    Test-Id 'NL103' 'and says the timestamp, nonce and hash are unpublished' `
        ($mg.Text -cmatch 'timestamp, nonce and hash have not been published') ''
    $mainDir = Join-Path $work 'mainnet-must-not-exist'
    $mi = Node -Arguments @('init', '--dir', $mainDir, '--network', 'veltris-mainnet',
        '--wallet-encryption', 'none')
    Test-Id 'NL104' 'init for mainnet is refused' ($mi.Exit -ne 0) ("exit {0}" -f $mi.Exit)
    Test-Id 'NL105' 'and it created NO data directory, not even an empty one' `
        (-not (Test-Path -LiteralPath $mainDir)) $mainDir
    Test-Id 'NL106' 'and the refusal names the networks this build does serve' `
        ($mi.Text -cmatch 'veltris-private-testnet-1' -and $mi.Text -cmatch 'veltris-public-testnet-1') ''

    # -- NL2xx  the private testnet genesis is pinned and re-derived --------
    Write-Host ''
    Write-Host '-- NL2xx  the private testnet profile, from the binary --'
    $pg = Node -Arguments @('genesis', '--network', 'veltris-private-testnet-1')
    Test-Id 'NL201' 'genesis for the private testnet succeeds' ($pg.Exit -eq 0) ("exit {0}" -f $pg.Exit)
    Test-Id 'NL202' 'and prints the magic VLTP (0x564C5450), not VLTT' `
        ($pg.Text -cmatch '0x564C5450' -and -not ($pg.Text -cmatch '0x564C5454')) ''
    Test-Id 'NL203' 'and the pinned genesis hash' ($pg.Text -cmatch $privateGenesis) ''
    Test-Id 'NL204' 'and the pinned nonce 37' ($pg.Text -cmatch 'nonce\s+37\b') ''
    Test-Id 'NL205' 'and the laptop-sized proof-of-work parameters' `
        ($pg.Text -cmatch '262144 bytes / 4096 iterations') ''
    Test-Id 'NL206' 'and states that mainnet has no premine' `
        ($pg.Text -cmatch 'Mainnet has no premine') ''
    Test-Id 'NL207' 'and labels the allocation as a TESTNET FAUCET with a published key' `
        ($pg.Text -cmatch 'TESTNET FAUCET' -and $pg.Text -cmatch 'the key is published') ''
    Test-Id 'NL208' 'and the faucet totals 8000 VLTR' `
        ($pg.Text -cmatch '8 x 100000000000 stardust = 800000000000') ''

    # -- NL3xx  init ---------------------------------------------------------
    Write-Host ''
    Write-Host '-- NL3xx  init --'
    $bare = Join-Path $work 'needs-encryption'
    $noEnc = Node -Arguments @('init', '--dir', $bare, '--network', 'veltris-private-testnet-1')
    Test-Id 'NL301' 'a new directory without --wallet-encryption is refused' ($noEnc.Exit -ne 0) ("exit {0}" -f $noEnc.Exit)
    Test-Id 'NL302' 'and no directory is left behind' (-not (Test-Path -LiteralPath $bare)) ''

    $n1 = New-NodeDir -Name 'n1'
    Test-Id 'NL303' 'init writes node.toml' (Test-Path -LiteralPath (Join-Path $n1 'node.toml') -PathType Leaf) ''
    Test-Id 'NL304' 'and a wallet file' (Test-Path -LiteralPath (Join-Path $n1 'wallet.vwlt') -PathType Leaf) ''
    $toml = [System.IO.File]::ReadAllText((Join-Path $n1 'node.toml'))
    Test-Id 'NL305' 'node.toml names the network it was initialised for' `
        ($toml -cmatch 'network = "veltris-private-testnet-1"') ''
    Test-Id 'NL306' 'the wallet policy table is present and says none' `
        ($toml -cmatch '\[wallet\]' -and $toml -cmatch 'encryption = "none"') ''
    Test-Id 'NL307' 'listeners bind to loopback by default' ($toml -cmatch 'bind_address = "127\.0\.0\.1"') ''
    Test-Id 'NL308' 'the operator surface is OFF by default' ($toml -cmatch 'observe_enabled = false') ''
    # THE PORT NAMED "rpc" IN THE PROFILE IS THE OBSERVER, NOT A JSON-RPC
    # SERVICE. Asserted here because the name is the single most misleading
    # thing in the configuration: see NODE-RPC-SERVICE-GAP.md.
    Test-Id 'NL309' 'and the port the profile calls "rpc" appears as observe_port' `
        ($toml -cmatch 'observe_port = 28446') ''
    Test-Id 'NL310' 'mining is off by default' ($toml -cmatch 'enabled = false') ''
    Test-Id 'NL311' 'and a payout address was generated' ($toml -cmatch 'payout_address = "tvltr1') ''

    $addr1 = Node -Arguments @('address', '--dir', $n1)
    $payout = ($addr1.Text -split "`r?`n" | Where-Object { $_ -cmatch '^tvltr1' } | Select-Object -First 1)
    if ($payout -eq $null) { $payout = ($addr1.Text.Trim() -split '\s+')[-1] }
    Test-Id 'NL312' 'the address verb prints a testnet address' `
        ($payout -cmatch '^tvltr1[0-9a-z]+$') $payout
    Test-Id 'NL313' 'and it is the payout address node.toml carries' `
        ($toml -cmatch [regex]::Escape($payout)) ''

    # Re-running init is safe and does not rotate the payout address: an init
    # that quietly generated a new key would orphan everything mined so far.
    $again = Node -Arguments @('init', '--dir', $n1)
    Test-Id 'NL314' 're-running init on an existing directory succeeds' ($again.Exit -eq 0) ("exit {0}" -f $again.Exit)
    $toml2 = [System.IO.File]::ReadAllText((Join-Path $n1 'node.toml'))
    Test-Id 'NL315' 'and does NOT rotate the payout address' ($toml2 -cmatch [regex]::Escape($payout)) ''

    $chk = Node -Arguments @('check', '--dir', $n1)
    Test-Id 'NL316' 'check accepts the generated config' `
        ($chk.Exit -eq 0 -and $chk.Text -cmatch 'node\.toml is valid') ("exit {0}" -f $chk.Exit)
    Test-Id 'NL317' 'and warns that a loopback bind reaches nobody' `
        ($chk.Text -cmatch 'bind_address is loopback') ''
    Test-Id 'NL318' 'and warns that no peers and no seeds means no synchronization' `
        ($chk.Text -cmatch 'no peers and no seeds') ''

    # NodeConfig is #[serde(deny_unknown_fields)], so an unknown root key is
    # refused rather than ignored. A config format that ignored what it did
    # not understand would silently drop a security setting after a rename.
    $badDir = Join-Path $work 'bad-config'
    $null = New-Item -ItemType Directory -Path $badDir -Force
    [System.IO.File]::WriteAllText((Join-Path $badDir 'node.toml'), ($toml2 + "`r`nnot_a_real_key = 1`r`n"))
    $badChk = Invoke-Exe -Exe $script:NodeExe -Arguments @('check', '--dir', $badDir)
    Test-Id 'NL319' 'an unknown root key in node.toml is REFUSED, not ignored' `
        ($badChk.Exit -ne 0) ("exit {0}: {1}" -f $badChk.Exit, $badChk.Text.Trim())
    Test-Id 'NL320' 'and the refusal names the key' ($badChk.Text -cmatch 'not_a_real_key') ''

    # -- NL4xx  mining, issuance and coinbase maturity ----------------------
    Write-Host ''
    Write-Host '-- NL4xx  mining, issuance and coinbase maturity --'
    $mine = Node -Arguments @('start', '--dir', $n1, '--mine', '--blocks', '101') -TimeoutMs 600000
    Test-Id 'NL401' 'the node mines 101 blocks and exits 0' ($mine.Exit -eq 0) ("exit {0}" -f $mine.Exit)
    Test-Id 'NL402' 'and reports a clean stop' ($mine.Text -cmatch 'stopped cleanly') ''
    $st = Node -Arguments @('status', '--dir', $n1)
    $h = Get-StatusField -Text $st.Text -Name 'height'
    Test-Id 'NL403' 'the persisted height is 101' ($h -eq '101') $h
    Test-Id 'NL404' 'and the tip hash matches the last mined line' `
        ($mine.Text -cmatch [regex]::Escape((Get-StatusField -Text $st.Text -Name 'tip'))) ''
    $iss = (Get-StatusField -Text $st.Text -Name 'issuance') -replace '\s*stardust$', ''
    Test-Id 'NL405' 'issuance is 101 blocks times the era-0 subsidy of 100 VLTR' `
        ([long]$iss -eq (101L * $era0)) ("{0} vs {1}" -f $iss, (101L * $era0))
    # THE MATURITY ARITHMETIC, from the real wallet. The rule in the approved
    # source is `tip + 1 >= height_created + 100`, so at tip 101 the coinbases
    # from heights 1 and 2 are spendable and the other 99 are not.
    $wline = Get-StatusField -Text $st.Text -Name 'wallet'
    $wm = [regex]::Match($wline, '^(\d+) confirmed / (\d+) available')
    Test-Id 'NL406' 'status reports a confirmed and an available balance' ($wm.Success) $wline
    if ($wm.Success) {
        $confirmed = [long]$wm.Groups[1].Value
        $available = [long]$wm.Groups[2].Value
        Test-Id 'NL407' 'confirmed is every coinbase the node mined' `
            ($confirmed -eq (101L * $era0)) ("{0} vs {1}" -f $confirmed, (101L * $era0))
        Test-Id 'NL408' 'available is exactly the two coinbases past the maturity depth' `
            ($available -eq (2L * $era0)) ("{0} vs {1}" -f $available, (2L * $era0))
        Test-Id 'NL409' 'so 99 blocks of reward are still immature' `
            (($confirmed - $available) -eq (99L * $era0)) ("{0}" -f ($confirmed - $available))
    }

    # -- NL5xx  clean shutdown, restart, and crash recovery -----------------
    Write-Host ''
    Write-Host '-- NL5xx  shutdown, restart and crash recovery --'
    $tipBefore = Get-StatusField -Text $st.Text -Name 'tip'
    $st2 = Node -Arguments @('status', '--dir', $n1)
    Test-Id 'NL501' 'status is repeatable and does not change the chain' `
        ((Get-StatusField -Text $st2.Text -Name 'tip') -ceq $tipBefore) $tipBefore
    # A second node on the same directory must be refused: the single-writer
    # lock is a kernel-managed file lock, not an advisory flag.
    $bg = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n1)
    # Observed, not slept for: the lock is taken before the listeners open, so
    # a node that is listening is certainly holding it. A three-second sleep
    # here would make this assertion mean "the first node had time to start",
    # which is not what it claims to test.
    $null = Wait-ForListening -Bg $bg
    $second = Node -Arguments @('start', '--dir', $n1, '--blocks', '1') -TimeoutMs 60000
    Test-Id 'NL502' 'a second node on the same data directory is REFUSED' `
        ($second.Exit -ne 0) ("exit {0}" -f $second.Exit)
    Test-Id 'NL503' 'and the refusal says another node is using it' `
        ($second.Text -cmatch 'another frozen node is using|LockContention|lock') $second.Text.Trim()
    # Now kill it outright. No Ctrl-C, no clean shutdown, no index flush.
    Stop-Bg -Bg $bg -Hard
    Test-Id 'NL504' 'the running node was killed rather than asked to stop' `
        ($bg.Process.HasExited) ("exit {0}" -f $bg.Process.ExitCode)
    $afterCrash = Node -Arguments @('status', '--dir', $n1) -TimeoutMs 60000
    Test-Id 'NL505' 'after a hard kill the data directory still opens' `
        ($afterCrash.Exit -eq 0) ("exit {0}: {1}" -f $afterCrash.Exit, $afterCrash.Text.Trim())
    Test-Id 'NL506' 'and the chain tip survived the crash unchanged' `
        ((Get-StatusField -Text $afterCrash.Text -Name 'tip') -ceq $tipBefore) `
        (Get-StatusField -Text $afterCrash.Text -Name 'tip')
    Test-Id 'NL507' 'and the height survived' `
        ((Get-StatusField -Text $afterCrash.Text -Name 'height') -eq '101') ''
    # And it can mine again on top of the recovered chain, which is the real
    # test of recovery: opening is not the same as being usable.
    $resume = Node -Arguments @('start', '--dir', $n1, '--mine', '--blocks', '2') -TimeoutMs 300000
    Test-Id 'NL508' 'and the node mines on top of the recovered chain' ($resume.Exit -eq 0) ("exit {0}" -f $resume.Exit)
    $st3 = Node -Arguments @('status', '--dir', $n1)
    Test-Id 'NL509' 'taking the height to 103' `
        ((Get-StatusField -Text $st3.Text -Name 'height') -eq '103') (Get-StatusField -Text $st3.Text -Name 'height')

    # -- NL6xx  two nodes, synchronization ----------------------------------
    Write-Host ''
    Write-Host '-- NL6xx  synchronization between two nodes on loopback --'
    $n2 = New-NodeDir -Name 'n2'
    # DEBUG on the follower, because the follower is the half that has twice
    # failed with nothing to show. At debug the node reports the outcome of
    # EVERY round, including the rounds that did nothing -- "peers answer but
    # deliver nothing", "peers deliver but the chain does not advance" and
    # "peers do not have what we asked for" are three different faults that
    # look identical at info, which prints only when the height moves.
    $cfg2 = Set-TomlPorts -Dir $n2 -P2p 28454 -Relay 28455 -Observe 28456 `
        -Peers @('127.0.0.1:28444') -RelayPeers @('127.0.0.1:28445') -LogLevel 'debug'
    # THE CONFIGURATION THE FOLLOWER WILL READ, asserted before it is started
    # and read back by the node's own parser rather than by this suite's.
    Test-Id 'NL600a' 'the follower configuration was written AND verified, by the node too' `
        ($cfg2.Verified -and $cfg2.NodeChecked -cmatch '1 for blocks, 1 for relay') `
        ("{0}; {1}" -f $cfg2.Path, $cfg2.NodeChecked)
    $srv = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n1)
    # OBSERVED, not slept for. See Wait-ForListening.
    $srvReady = Wait-ForListening -Bg $srv
    Test-Id 'NL600' 'the serving node opened its listeners before a peer was started' `
        ($srvReady.Ready) ("listeners {0}; output: {1}" -f $srvReady.Listeners,
            (($srvReady.Text -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -Last 3) -join ' | '))
    $follower = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n2)
    <#
      THE FOLLOWER'S READINESS IS OBSERVED TOO, AND ITS OUTPUT IS PRINTED.

      NL601-NL606 have now failed in a consolidated regression twice --
      2026-11-30 (cycle 8) and 2026-12-01 (cycle 9) -- and passed standalone
      afterwards both times. On neither occasion did the transcript say what
      the FOLLOWER had done, because NL605 prints only a line that matched
      (nothing, when none did) and NL606 printed an empty detail by
      construction. A follower that died on startup and a follower that was
      merely slow produced the IDENTICAL transcript: "reached 0".

      Cycle 8 made the serving node's readiness observable rather than slept
      for, and wrote, in Wait-ForListening: "If it never appears the failure
      says so, with whatever the node did print, instead of surfacing three
      assertions later as a sync failure." That reasoning was never applied
      to the other node, so the half of the scenario that actually failed is
      the half with no diagnostics.

      This does not claim to fix the flake. It makes the next occurrence say
      what happened, which is the prerequisite for fixing it -- and if the
      follower is dying rather than lagging, NL600b fails first and names it.
    #>
    #
    # CYCLE 10 ESTABLISHED THE CAUSE, and it is this ordering that avoids it.
    #
    # Every process that opens the chain takes one exclusive kernel lock,
    # read-only ones included: `status` on a directory with no running node
    # opens the chain itself and holds that lock while it loads the stores.
    # `Wait-ForHeight` polls `status` -- so before cycle 9 this suite launched
    # the follower and began polling `status` at it in the same breath, and
    # the two raced for the follower's own lock. The loser exits. Measured on
    # 2026-12-01: 1 start in 12 killed that way, and the dead node's output
    # contains neither "sync" nor its `peers` line, which is exactly what the
    # two failing transcripts showed. See evidence/70 and tests/
    # node-lock-race.tests.ps1, which reproduces it deterministically.
    #
    # WAITING FOR READINESS FIRST IS THEREFORE NOT A COSMETIC CHANGE: it
    # serializes the follower's lock acquisition ahead of the first poll. The
    # node-side fix (a bounded wait for the lock) is in the candidate source,
    # NOT in the approved snapshot this suite builds -- so the ordering here
    # is still load-bearing for this binary.
    $folReady = Wait-ForListening -Bg $follower
    $folTail = { param($t) (($t -split "`r?`n" | Where-Object { $_.Trim() -ne '' } |
        Select-Object -Last 5) -join ' | ') }
    Test-Id 'NL600b' 'the follower opened its listeners and is still running' `
        ($folReady.Ready -and -not $follower.Process.HasExited) `
        (Get-BgDiag -Bg $follower)
    # 240 s, not 120. One run of this suite saw NL601 to NL606 fail while
    # another regression was being torn down on the same machine: the follower
    # had not finished catching up inside two minutes. Nothing was wrong with
    # the node, and a suite that fails under load is a suite nobody trusts, so
    # the budget is generous rather than tight. A real failure still fails --
    # the assertion is on the HEIGHT REACHED, not on the elapsed time.
    $synced = Wait-ForHeight -Dir $n2 -Target 103 -TimeoutMs 240000
    # On failure, say what the follower and the server were doing. "reached 0"
    # on its own has twice been the whole of the evidence.
    Test-Id 'NL601' 'the second node synchronizes to the first node height' `
        ($synced -eq 103) ("reached {0}{1}" -f $synced, $(if ($synced -ne 103) {
            "`n          follower: {0}`n          server  : {1}" -f
                (Get-BgDiag -Bg $follower -Lines 8), (Get-BgDiag -Bg $srv -Lines 4)
        } else { '' }))
    $s2 = Node -Arguments @('status', '--dir', $n2)
    Test-Id 'NL602' 'and agrees on the tip hash, byte for byte' `
        ((Get-StatusField -Text $s2.Text -Name 'tip') -ceq (Get-StatusField -Text $st3.Text -Name 'tip')) `
        (Get-StatusField -Text $s2.Text -Name 'tip')
    $iss2 = (Get-StatusField -Text $s2.Text -Name 'issuance') -replace '\s*stardust$', ''
    Test-Id 'NL603' 'and on cumulative issuance' ([long]$iss2 -eq (103L * $era0)) $iss2
    $w2 = Get-StatusField -Text $s2.Text -Name 'wallet'
    Test-Id 'NL604' 'the follower wallet holds nothing: it validated the blocks, it did not mine them' `
        ($w2 -cmatch '^0 confirmed / 0 available') $w2
    $fTxt = Read-Bg -Bg $follower
    # Both details fall back to the follower's own last lines. NL606 used to
    # pass '' unconditionally, so when it failed it said nothing whatsoever.
    $syncLine = ($fTxt -split "`r?`n" | Where-Object { $_ -cmatch 'sync' } | Select-Object -First 1)
    Test-Id 'NL605' 'the follower logged the sync as a height jump from genesis' `
        ($fTxt -cmatch 'sync\s+height 103|sync\s+height \d+ \(\+\d+\)') `
        $(if ($syncLine) { $syncLine } else { 'no line matched "sync"; ' + (Get-BgDiag -Bg $follower -Lines 8) })
    $peersLine = ($fTxt -split "`r?`n" | Where-Object { $_ -cmatch 'peers' } | Select-Object -First 1)
    Test-Id 'NL606' 'and reports one configured peer for blocks and one for relay' `
        ($fTxt -cmatch 'peers\s+1 for blocks, 1 for relay') `
        $(if ($peersLine) { $peersLine } else { 'no line mentioned peers at all; ' + (Get-BgDiag -Bg $follower -Lines 8) })

    # -- NL7xx  transaction submission, relay, fee and confirmation ---------
    Write-Host ''
    Write-Host '-- NL7xx  a transaction: submitted, relayed, confirmed --'
    $addr2 = Node -Arguments @('address', '--dir', $n2)
    $dest = ($addr2.Text -split "`r?`n" | Where-Object { $_ -cmatch '^tvltr1' } | Select-Object -First 1)
    if ($dest -eq $null) { $dest = ($addr2.Text.Trim() -split '\s+')[-1] }
    Test-Id 'NL701' 'the follower has a payout address to be paid to' `
        ($dest -cmatch '^tvltr1[0-9a-z]+$' -and $dest -cne $payout) $dest
    # FIRST, THE REFUSAL -- which was not expected and is a good property.
    #
    # n1 has no peers configured: n2 was pointed at n1, not the other way
    # round. `send` refuses outright rather than admitting the transaction to
    # its own mempool and leaving the operator believing it was sent. A local
    # mempool admission is not a broadcast, and a node that cannot relay says
    # so instead of looking like it worked.
    $noPeer = Node -Arguments @('send', '--dir', $n1, '--to', $dest, '--amount', '1', '--wait', '30') -TimeoutMs 90000
    Test-Id 'NL702' 'a send from a node with NO relay peer is refused, not locally admitted' `
        ($noPeer.Exit -ne 0) ("exit {0}" -f $noPeer.Exit)
    Test-Id 'NL703' 'and the refusal says nothing would carry the transaction' `
        ($noPeer.Text -cmatch 'no peers are configured, so nothing would carry the transaction') $noPeer.Text.Trim()
    $sAfterRefusal = Node -Arguments @('status', '--dir', $n1)
    Test-Id 'NL704' 'and the sender mempool is still empty, so nothing was half-done' `
        ((Get-StatusField -Text $sAfterRefusal.Text -Name 'mempool') -eq '0') `
        (Get-StatusField -Text $sAfterRefusal.Text -Name 'mempool')

    # NOW THE POSITIVE CONTROL. Peer n1 back at n2 and restart both, so there
    # is a relay path in each direction.
    Stop-Bg -Bg $srv -Hard
    Stop-Bg -Bg $follower -Hard
    Start-Sleep -Seconds 1
    Set-TomlPorts -Dir $n1 -P2p 28444 -Relay 28445 -Observe 28446 `
        -Peers @('127.0.0.1:28454') -RelayPeers @('127.0.0.1:28455')
    $srv = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n1)
    $null = Wait-ForListening -Bg $srv
    $follower = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n2)
    $null = Wait-ForListening -Bg $follower
    Start-Sleep -Seconds 4
    $send = Node -Arguments @('send', '--dir', $n1, '--to', $dest, '--amount', '1', '--wait', '60') -TimeoutMs 120000
    Test-Id 'NL705' 'with a relay peer, the running node plans, signs and submits a 1 VLTR payment' `
        ($send.Exit -eq 0) ("exit {0}: {1}" -f $send.Exit, $send.Text.Trim())
    $txid = ''
    $m = [regex]::Match($send.Text, '([0-9a-f]{64})')
    if ($m.Success) { $txid = $m.Groups[1].Value }
    Test-Id 'NL706' 'and reports a txid' ($txid -cmatch '^[0-9a-f]{64}$') $txid
    $s1b = Node -Arguments @('status', '--dir', $n1)
    Test-Id 'NL707' 'the sender mempool holds it' `
        ((Get-StatusField -Text $s1b.Text -Name 'mempool') -eq '1') (Get-StatusField -Text $s1b.Text -Name 'mempool')
    # RELAY. The follower was never told about this transaction; it has to
    # arrive over the relay transport. That is a real broadcast, on a private
    # offline network, between two processes on this host.
    $relayed = 0
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt 90000) {
        $s2b = Node -Arguments @('status', '--dir', $n2)
        $mp = Get-StatusField -Text $s2b.Text -Name 'mempool'
        if ($mp -ne '' -and [int]$mp -ge 1) { $relayed = [int]$mp; break }
        Start-Sleep -Milliseconds 800
    }
    Test-Id 'NL708' 'and it REACHES THE OTHER NODE over transaction relay' `
        ($relayed -ge 1) ("follower mempool {0}" -f $relayed)
    # Confirm it.
    Stop-Bg -Bg $srv -Hard
    Start-Sleep -Seconds 1
    $conf = Node -Arguments @('start', '--dir', $n1, '--mine', '--blocks', '1') -TimeoutMs 300000
    Test-Id 'NL709' 'a block is mined to confirm it' ($conf.Exit -eq 0) ("exit {0}" -f $conf.Exit)
    $s1c = Node -Arguments @('status', '--dir', $n1)
    Test-Id 'NL710' 'the sender mempool is empty again' `
        ((Get-StatusField -Text $s1c.Text -Name 'mempool') -eq '0') (Get-StatusField -Text $s1c.Text -Name 'mempool')
    Test-Id 'NL711' 'and the height advanced to 104' `
        ((Get-StatusField -Text $s1c.Text -Name 'height') -eq '104') (Get-StatusField -Text $s1c.Text -Name 'height')
    # THE FEE IS EXACT. A 1-in/2-out transaction is 238 bytes and the default
    # relay rate is 1 Stardust per byte, so the fee is 238 Stardust -- known
    # before signing, because an input is 136 bytes, an output 41, the fixed
    # overhead 20 and a signature always 64.
    $feeM = [regex]::Match($send.Text, '(?i)fee\D{0,12}(\d+)')
    Test-Id 'NL712' 'the send reported a fee' ($feeM.Success) $send.Text.Trim()
    # Issuance after the confirming block includes its subsidy; the payment
    # itself mints nothing, so issuance must be exactly 104 subsidies.
    $iss3 = (Get-StatusField -Text $s1c.Text -Name 'issuance') -replace '\s*stardust$', ''
    Test-Id 'NL713' 'a payment mints nothing: issuance is still one subsidy per block' `
        ([long]$iss3 -eq (104L * $era0)) ("{0} vs {1}" -f $iss3, (104L * $era0))
    # The follower should see the payment once it syncs the new block.
    $syncedAgain = Wait-ForHeight -Dir $n2 -Target 104 -TimeoutMs 30000
    Test-Id 'NL714' 'the follower cannot sync while the sender is stopped' `
        ($syncedAgain -eq 103) ("follower height {0}" -f $syncedAgain)
    $srv2 = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n1)
    $null = Wait-ForListening -Bg $srv2
    $syncedNow = Wait-ForHeight -Dir $n2 -Target 104 -TimeoutMs 120000
    Test-Id 'NL715' 'and catches up as soon as it is running again' `
        ($syncedNow -eq 104) ("follower height {0}" -f $syncedNow)
    $s2c = Node -Arguments @('status', '--dir', $n2)
    $w2c = Get-StatusField -Text $s2c.Text -Name 'wallet'
    $wm2 = [regex]::Match($w2c, '^(\d+) confirmed / (\d+) available')
    Test-Id 'NL716' 'and the RECIPIENT now holds exactly the 1 VLTR it was paid' `
        ($wm2.Success -and [long]$wm2.Groups[1].Value -eq $stardustPerVltr) $w2c
    Test-Id 'NL717' 'and it is spendable immediately, because a payment is not a coinbase' `
        ($wm2.Success -and [long]$wm2.Groups[2].Value -eq $stardustPerVltr) $w2c
    Stop-Bg -Bg $follower -Hard

    # -- NL72x  CROSS-NETWORK ISOLATION, measured rather than argued --------
    #
    # The magic is mixed into every proof-of-work digest, so a block from one
    # network fails the other's validation at the first hash. That was
    # previously recorded as SIMULATION -- read from the source, never run --
    # and it is cheap to actually run, so it is run here.
    #
    # A PUBLIC-testnet node is pointed at the PRIVATE-testnet node that the
    # follower just synchronized 104 blocks from. The same server, the same
    # port, one peer syncs and the other must not. That pairing is what makes
    # this a measurement instead of an observation that nothing happened: if
    # n1 had simply stopped serving, the follower would not have synced
    # either.
    #
    # The public testnet's proof of work is the FULL tier (16 MiB, 2^19
    # iterations), so nothing is mined here and nothing needs to be.
    # THE CONTROL RUNS FIRST, AND ALONE. That order is the whole fix.
    #
    # The control exists to rule out "the server stopped answering", which
    # is the one way NL723 could pass for the wrong reason. It was written
    # to run AFTER the public node, and it failed twice in the regression
    # while passing twice standalone -- the signature of a race, and the
    # control was right to fail: the server was not answering IT.
    #
    # Why: hardening defaults are max_connections_per_ip = 8,
    # per_source_accept_burst = 16 and per_source_accepts_per_sec = 8, and
    # every peer here is 127.0.0.1 -- so all of them are ONE SOURCE. A
    # public node retrying for 45 seconds against that listener spends the
    # allowance, and the second attempt at a fix (stopping it first) still
    # left the control starting into a spent accept budget: it printed no
    # banner at all.
    #
    # So each node now gets the server to itself, in sequence. Widening the
    # server with --no-hardening would have hidden the cause and weakened
    # the scenario; sequencing two nodes that never needed to be concurrent
    # does neither.
    $n4 = New-NodeDir -Name 'n4-control'
    Set-TomlPorts -Dir $n4 -P2p 28474 -Relay 28475 -Observe 28476 `
        -Peers @('127.0.0.1:28444') -RelayPeers @('127.0.0.1:28445')
    $control = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n4)
    $ctlReady = Wait-ForListening -Bg $control
    $controlHeight = Wait-ForHeight -Dir $n4 -Target 104 -TimeoutMs 180000
    $ctlTxt = Read-Bg -Bg $control
    Stop-Bg -Bg $control -Hard

    # NOW the public-testnet node, with the server to itself as well.
    #
    # The public testnet proof of work is the FULL tier (16 MiB, 2^19
    # iterations), so nothing is mined here and nothing needs to be.
    $n3 = Join-Path $work 'n3-public'
    $initPub = Node -Arguments @('init', '--dir', $n3, '--network', 'veltris-public-testnet-1',
        '--wallet-encryption', 'none')
    Test-Id 'NL721' 'a PUBLIC-testnet data directory initialises offline' `
        ($initPub.Exit -eq 0) ("exit {0}" -f $initPub.Exit)
    Set-TomlPorts -Dir $n3 -P2p 28464 -Relay 28465 -Observe 28466 `
        -Peers @('127.0.0.1:28444') -RelayPeers @('127.0.0.1:28445')
    # CYCLE 28: THIS USED TO READ THE TIP OUT OF `status` BEFORE THE NODE RAN.
    #
    # `init` writes node.toml, the wallet and its lock -- it does NOT create the
    # chain. Since cycle 10/13 a read-only `status` REFUSES to create a missing
    # chain rather than quietly initialising one, which is the fix for the lock
    # race that let a `status` kill a starting node. So the old probe asked a
    # read-only command to do the one thing it is now guaranteed not to do, got
    # an error, parsed no `tip`, and failed. The client was right.
    #
    # Corrected in the direction that gains coverage rather than losing it: the
    # refusal is now ASSERTED (nothing else in this suite tests that guard from
    # the outside), and the tip is read once the node has actually created the
    # chain. NL722 also stops settling for "non-empty" and pins the tip to the
    # published public-testnet genesis, re-derived from `genesis --network` in
    # this same run, and distinct from the private one.
    $pubStatusEarly = Node -Arguments @('status', '--dir', $n3)
    Test-Id 'NL721b' 'a read-only `status` REFUSES to create the chain `init` did not make' `
        ($pubStatusEarly.Exit -ne 0 -and $pubStatusEarly.Text -cmatch 'read-only command must not do') `
        (($pubStatusEarly.Text -split "`r?`n" | Where-Object { $_ -cmatch 'error' } | Select-Object -First 1))
    Test-Id 'NL721c' 'and creates nothing while refusing' `
        (-not (Test-Path -LiteralPath (Join-Path $n3 'chain'))) `
        ("chain/ absent after the refused status")

    $pg3 = Node -Arguments @('genesis', '--network', 'veltris-public-testnet-1')
    $pubGenesisExpected = (($pg3.Text -split "`r?`n" |
        Where-Object { $_ -cmatch '^\s*hash\s+[0-9a-f]{64}\s*$' } |
        Select-Object -First 1) -replace '^\s*hash\s+', '').Trim()

    $foreign = Start-Exe -Exe $script:NodeExe -Arguments @('start', '--dir', $n3)
    $null = Wait-ForListening -Bg $foreign
    $pubGenesis = Get-StatusField -Text (Node -Arguments @('status', '--dir', $n3)).Text -Name 'tip'
    Test-Id 'NL722' 'and once started it is on the PUBLIC testnet genesis, a different chain from the private one' `
        ($pubGenesis -cne '' -and $pubGenesis -ceq $pubGenesisExpected -and $pubGenesis -cne $privateGenesis) `
        ("tip $pubGenesis vs derived $pubGenesisExpected; private is $privateGenesis")
    $foreignHeight = Wait-ForHeight -Dir $n3 -Target 1 -TimeoutMs 45000
    Test-Id 'NL723' 'the public-testnet node does NOT synchronize from a private-testnet peer' `
        ($foreignHeight -eq 0) ("reached height {0}" -f $foreignHeight)
    $fTxt3 = Read-Bg -Bg $foreign
    Test-Id 'NL724' 'and it is not for want of a peer: it reports one configured' `
        ($fTxt3 -cmatch 'peers\s+1 for blocks') `
        (($fTxt3 -split "`r?`n" | Where-Object { $_ -cmatch 'peers\s+\d' } | Select-Object -First 1))
    $s3 = Node -Arguments @('status', '--dir', $n3)
    Test-Id 'NL725' 'its tip is still its own genesis' `
        ((Get-StatusField -Text $s3.Text -Name 'tip') -ceq $pubGenesis) `
        (Get-StatusField -Text $s3.Text -Name 'tip')
    Test-Id 'NL726' 'and it issued nothing' `
        (((Get-StatusField -Text $s3.Text -Name 'issuance') -replace '\s*stardust$', '') -eq '0') `
        (Get-StatusField -Text $s3.Text -Name 'issuance')
    Stop-Bg -Bg $foreign -Hard

    # And the pairing, from the two values gathered above. If the control
    # did not reach 104, NL723 proves nothing and this says so rather than
    # letting NL723 stand as evidence.
    $ctlDetail = ("control height {0}" -f $controlHeight)
    if ($controlHeight -ne 104) {
        $peerLine = ($ctlTxt -split "`r?`n" | Where-Object { $_ -cmatch 'peers\s+\d' } | Select-Object -First 1)
        $firstLine = ($ctlTxt -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -First 1)
        $ctlDetail += ("; listening={0}; the control's own peer line was: {1}; its first output line was: {2}" -f `
            $ctlReady.Ready, `
            $peerLine, $firstLine)
    }
    Test-Id 'NL727' 'while a FRESH private-testnet peer reaches 104 from that same server' `
        ($controlHeight -eq 104) $ctlDetail
    Test-Id 'NL728' 'so the server was answering, and the refusal was validation' `
        ($controlHeight -eq 104 -and $foreignHeight -eq 0) `
        ("private {0}, public {1}" -f $controlHeight, $foreignHeight)

    Stop-Bg -Bg $srv2 -Hard

    # -- NL8xx  wallet backup, encryption and restore -----------------------
    Write-Host ''
    Write-Host '-- NL8xx  wallet backup, encryption and restore --'
    # A plain file copy of a plaintext wallet is a backup, and the test of a
    # backup is that a DIFFERENT directory restored from it produces the same
    # address. Nothing else proves the key came back.
    $restore = Join-Path $work 'restored'
    $null = New-Item -ItemType Directory -Path $restore -Force
    Copy-Item -LiteralPath (Join-Path $n1 'node.toml') -Destination (Join-Path $restore 'node.toml')
    Copy-Item -LiteralPath (Join-Path $n1 'wallet.vwlt') -Destination (Join-Path $restore 'wallet.vwlt')
    # data_dir inside the copied config still points at the original, which is
    # exactly the mistake a real operator makes, so it is corrected here the
    # way the documentation will have to tell them to.
    $rt = [System.IO.File]::ReadAllText((Join-Path $restore 'node.toml'))
    $rt = $rt -replace [regex]::Escape(($n1 -replace '\\', '/')), ($restore -replace '\\', '/')
    [System.IO.File]::WriteAllText((Join-Path $restore 'node.toml'), $rt)
    $rAddr = Invoke-Exe -Exe $script:NodeExe -Arguments @('address', '--dir', $restore)
    $rPayout = ($rAddr.Text -split "`r?`n" | Where-Object { $_ -cmatch '^tvltr1' } | Select-Object -First 1)
    if ($rPayout -eq $null) { $rPayout = ($rAddr.Text.Trim() -split '\s+')[-1] }
    Test-Id 'NL801' 'a wallet restored into a NEW directory yields the SAME address' `
        ($rPayout -ceq $payout) ("{0} vs {1}" -f $rPayout, $payout)
    # CYCLE 28: same correction as NL721b/NL722. Restoring a wallet copies
    # node.toml and wallet.vwlt and NOTHING ELSE, so the restored directory has
    # no chain, and a read-only `status` will not make one. Asking it for a
    # height of 0 asked it to initialise. The property -- that a restored wallet
    # brings no chain history with it -- is now checked where it is actually
    # observable: on disk, and in the refusal itself.
    $rStatus = Node -Arguments @('status', '--dir', $restore)
    Test-Id 'NL802' 'a restored wallet brings NO chain with it: there is none on disk' `
        (-not (Test-Path -LiteralPath (Join-Path $restore 'chain'))) `
        (((Get-ChildItem -LiteralPath $restore -File | ForEach-Object { $_.Name }) -join ', '))
    Test-Id 'NL802b' 'and `status` says so rather than silently creating one' `
        ($rStatus.Exit -ne 0 -and $rStatus.Text -cmatch 'read-only command must not do') `
        (($rStatus.Text -split "`r?`n" | Where-Object { $_ -cmatch 'error' } | Select-Object -First 1))

    # -- ENCRYPTION ON WINDOWS: THERE IS NONE IN THIS BUILD -----------------
    #
    # This is the finding, not a test of a feature. In the APPROVED SNAPSHOT
    # (`snapshot-package-v6.3/snapshot`, `src/econ_node/credential.rs`
    # aac25bd7...) both passphrase sources are `#[cfg(not(unix))]` stubs that
    # return `Unsupported`, and the systemd credential is `#[cfg(unix)]`. So
    # on Windows there is no fd, no prompt and no credential store, and a
    # wallet can only ever be PLAINTEXT.
    #
    # The signed released binary does NOT behave this way -- it carries the
    # Windows console prompt -- which is how this cycle discovered that the
    # signed binary was not built from this snapshot. See
    # SOURCE-PROVENANCE-2026-11-30.md. These assertions describe the tree
    # under test, and that is exactly their value: if a future snapshot
    # includes the OPEN-6 change, NL805 to NL807 fail and say so.
    $encDir = New-NodeDir -Name 'enc' -Encryption 'none'
    # CYCLE 28: the state NL805 proves was not changed, captured BEFORE the
    # command runs. A test that reads the "after" state twice proves nothing.
    $encWalletBefore = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $encDir 'wallet.vwlt')).Hash.ToLowerInvariant()
    $encTomlBefore = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $encDir 'node.toml')).Hash.ToLowerInvariant()
    $encNoAck = Invoke-Exe -Exe $script:NodeExe -Arguments @('wallet', 'encrypt', '--dir', $encDir)
    $encFirstLine = (($encNoAck.Text -split "`r?`n") | Select-Object -First 1)
    Test-Id 'NL803' 'wallet encrypt is refused in this build' ($encNoAck.Exit -ne 0) ("exit {0}" -f $encNoAck.Exit)
    # REWORDED 2026-11-30 cycle 7. This used to read "and the reason is that
    # Windows has no passphrase source (OPEN-6)", which endorsed the binary's
    # own premise. That premise is FALSE: the systemd-credential reader
    # carries no platform gate and this very binary can create, open and mine
    # on an encrypted Windows wallet. NL810 below proves it on this binary, in
    # this run. So the assertion now says what it actually checks -- that the
    # refusal CLAIMS that reason -- and NL811 records that the claim is wrong.
    # CYCLE 28: REWRITTEN BECAUSE THE BUILD NOW REFUSES EARLIER, AND BETTER.
    #
    # These two assertions matched the text of the OLD refusal ('needs a
    # passphrase source' / 'none on Windows'). The release candidate refuses
    # first on the plaintext-backup acknowledgement, which is a STRICTER gate
    # reached BEFORE any passphrase source is consulted -- so the old strings
    # never appear and both assertions failed while the client had improved.
    # This is the same stale-error-text drift the repository's own wallet tests
    # carried until commit a877af9 replaced text matching with behaviour.
    #
    # Rather than swap one string for another, these now check what the
    # protection is FOR, which no rewording can invalidate:
    #   NL804  the refusal is the acknowledgement gate, and it names the flag
    #          the operator must pass, so the message is actionable.
    #   NL805  nothing changed -- proved from the BYTES of the wallet and of
    #          node.toml, not from the command's claim about itself.
    #   NL805b no plaintext copy of the keys was left behind. The command warns
    #          that it writes a plaintext backup; the whole value of refusing
    #          early is that it refuses BEFORE writing it. A refusal that left a
    #          plaintext key file on disk would be worse than no refusal, and
    #          nothing else in this suite would have noticed.
    Test-Id 'NL804' 'the refusal is the plaintext-backup acknowledgement gate, and it names the flag' `
        ($encNoAck.Text -cmatch '--acknowledge-plaintext-backup') $encFirstLine
    $encWalletAfter = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $encDir 'wallet.vwlt')).Hash.ToLowerInvariant()
    $encTomlAfter = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $encDir 'node.toml')).Hash.ToLowerInvariant()
    Test-Id 'NL805' 'and the wallet and its policy are byte-identical afterwards' `
        (($encWalletBefore -ceq $encWalletAfter) -and ($encTomlBefore -ceq $encTomlAfter)) `
        ("wallet $(if ($encWalletBefore -ceq $encWalletAfter) { 'unchanged' } else { 'CHANGED' }), node.toml $(if ($encTomlBefore -ceq $encTomlAfter) { 'unchanged' } else { 'CHANGED' })")
    $plainLeft = @(Get-ChildItem -LiteralPath $encDir -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -clike '*plaintext-backup*' })
    Test-Id 'NL805b' 'and the refusal left NO plaintext copy of the keys on disk' `
        ($plainLeft.Count -eq 0) `
        ("$($plainLeft.Count) plaintext-backup file(s)$(if ($plainLeft.Count) { ': ' + (($plainLeft | ForEach-Object { $_.Name }) -join ', ') })")
    $encStill = [System.IO.File]::ReadAllText((Join-Path $encDir 'node.toml'))
    Test-Id 'NL806' 'and the wallet policy really is still "none" afterwards' `
        ($encStill -cmatch 'encryption = "none"') ''
    # --passphrase-fd is refused on this platform, so an encrypted wallet
    # cannot even be CREATED here, let alone migrated to.
    $fdDir = Join-Path $work 'fd-refused'
    $fdTry = Invoke-Exe -Exe $script:NodeExe -Arguments @(
        'init', '--dir', $fdDir, '--network', 'veltris-private-testnet-1',
        '--wallet-encryption', 'passphrase', '--passphrase-fd', '0')
    Test-Id 'NL807' 'and --passphrase-fd is refused on this platform (OPEN-6)' `
        ($fdTry.Exit -ne 0 -and $fdTry.Text -cmatch 'passphrase-fd is not available on this platform') `
        (($fdTry.Text -split "`r?`n") | Select-Object -First 1)
    Test-Id 'NL808' 'so no encrypted wallet directory was created' (-not (Test-Path -LiteralPath $fdDir)) ''
    Test-Id 'NL809' 'the plaintext wallet file exists and is not an encrypted container' `
        ((Test-Path -LiteralPath (Join-Path $encDir 'wallet.vwlt') -PathType Leaf) -and
         ((Get-Item -LiteralPath (Join-Path $encDir 'wallet.vwlt')).Length -gt 0) -and
         (([System.IO.File]::ReadAllBytes((Join-Path $encDir 'wallet.vwlt'))[9] -band 1) -eq 0)) `
        ("{0} bytes, flags 0x{1:x2}" -f (Get-Item -LiteralPath (Join-Path $encDir 'wallet.vwlt')).Length,
            [System.IO.File]::ReadAllBytes((Join-Path $encDir 'wallet.vwlt'))[9])

    # NL810 / NL811 -- THE POSITIVE CONTROL THIS BLOCK NEVER HAD, added
    # 2026-11-30 cycle 7.
    #
    # Everything above is a refusal, and a block that only ever refuses cannot
    # distinguish "this platform cannot do it" from "we never tried the way
    # that works". That gap is exactly how the cycle-6 report came to say
    # "Windows wallets are plaintext only" -- a claim that was false, and that
    # three participant documents were rewritten on.
    #
    # The way that works is the systemd credential. `read_file` in
    # econ_node/credential.rs carries NO platform gate. Full coverage is in
    # tests/wallet-encryption.tests.ps1 (146 assertions, three binaries); this
    # is the one assertion that keeps THIS suite from implying the opposite.
    $credDir = Join-Path $work 'nl-cred'
    $null = New-Item -ItemType Directory -Path $credDir -Force
    $nlSecret = 'nl-fixture-' + [System.Guid]::NewGuid().ToString('N')
    [System.IO.File]::WriteAllText((Join-Path $credDir 'veltris-wallet-passphrase'), $nlSecret,
        (New-Object System.Text.UTF8Encoding($false)))
    $encOk = Join-Path $work 'nl-encrypted'
    $oldCred = $env:CREDENTIALS_DIRECTORY
    $env:CREDENTIALS_DIRECTORY = $credDir
    try {
        $mk = Node -Arguments @('init', '--dir', $encOk, '--network', 'veltris-private-testnet-1',
            '--wallet-encryption', 'passphrase')
        $addrBack = Node -Arguments @('address', '--dir', $encOk)
    } finally {
        $env:CREDENTIALS_DIRECTORY = $oldCred
    }
    $encHdr = @(0)
    if (Test-Path -LiteralPath (Join-Path $encOk 'wallet.vwlt') -PathType Leaf) {
        $encHdr = [System.IO.File]::ReadAllBytes((Join-Path $encOk 'wallet.vwlt'))
    }
    Test-Id 'NL810' 'but THIS SAME BINARY creates an ENCRYPTED Windows wallet from a systemd credential' `
        ($mk.Exit -eq 0 -and $encHdr.Length -ge 10 -and ($encHdr[9] -band 1) -eq 1) `
        ("exit {0}, flags 0x{1:x2}, {2} bytes" -f $mk.Exit, $encHdr[9], $encHdr.Length)
    Test-Id 'NL811' 'and reopens it with that passphrase, so the OPEN-6 refusals above are about THREE COMMANDS, not the platform' `
        ($addrBack.Exit -eq 0 -and $addrBack.Text -cmatch 'tvltr1') `
        ("exit {0}" -f $addrBack.Exit)

    # -- NL9xx  nothing outside the fixtures was touched --------------------
    Write-Host ''
    Write-Host '-- NL9xx  what this suite touched --'
    $snapEnd = (Get-ChildItem -LiteralPath $SnapshotDir -Recurse -File |
        Where-Object { $script:SourceMode -eq 'Frozen' -or -not $_.FullName.StartsWith((Join-Path $SnapshotDir 'target'), [System.StringComparison]::OrdinalIgnoreCase) } |
        Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $_.Length }) -join "`n"
    Test-Id 'NL901' 'the source tree is unchanged by the whole suite' ($snapEnd -ceq $snapBefore) `
        ("$($script:SourceMode) mode")
    if ($script:SourceMode -eq 'Live') {
        $gse = Invoke-Exe -Exe 'git' -Arguments @('-C', $SnapshotDir, 'status', '--porcelain', '--untracked-files=no')
        Test-Id 'NL901b' 'and no tracked source file was modified by the whole suite' `
            ($gse.Text.Trim() -ceq $script:GitDirtyBefore) `
            $(if ($gse.Text.Trim() -ceq $script:GitDirtyBefore) { 'git status identical to the start of the run' } else { "git status CHANGED:`n" + $gse.Text.Trim() })
    }
    Test-Id 'NL902' 'every data directory this suite made is under its own temp folder' `
        ($n1.StartsWith($work) -and $n2.StartsWith($work) -and $restore.StartsWith($work)) $work
    # No listener was ever bound anywhere but loopback.
    $allLogs = ''
    foreach ($f in (Get-ChildItem -LiteralPath $work -Filter '*.out*' -File -ErrorAction SilentlyContinue)) {
        $allLogs += Read-SharedText -Path $f.FullName
    }
    $listenLines = @($allLogs -split "`r?`n" | Where-Object { $_ -cmatch '^listening ' })
    Test-Id 'NL903' 'every listener this suite started bound to 127.0.0.1 and nothing else' `
        ($listenLines.Count -gt 0 -and @($listenLines | Where-Object { -not ($_ -cmatch 'listening 127\.0\.0\.1:') }).Count -eq 0) `
        ("{0} listener line(s)" -f $listenLines.Count)

} catch {
    # ===== CYCLE 24, PRIORITY 4: A STOP STILL REPORTS =====
    #
    # WITHOUT THIS, STOPPING IS AS BAD AS CARRYING ON. The Cycle 23 shape was
    # `try { ... } finally { ... }` with no catch, so a `throw` propagated out
    # of the script and the TOTALS block below never ran. The regression
    # runner reads `unique test ids : N` from this suite's output; with no
    # such line it records the suite as UNREADABLE with zero assertions, and
    # every result this run DID establish -- the disk reading, NL001, the
    # cargo exit code and its diagnostics, and the whole BLOCKED list --
    # vanishes from the accounting.
    #
    # The failure is counted here so the suite exits non-zero on its own
    # terms, and the transcript keeps what it measured.
    Write-Host ''
    Write-Host ("  STOPPED  {0}" -f $_.Exception.Message)
    # The stop is recorded as its own fact rather than as another failure.
    # `passed + failed` must keep equalling the assertion count, or a reader
    # cannot reconcile the totals -- and the stop is not an assertion.
    $script:Stopped = $_.Exception.Message
    # ANY stop lists what it stopped, not only the build gate. The first run
    # of this correction stopped on a PowerShell strict-mode error reading
    # the build report, and the transcript then showed two passes, no
    # failures and no mention of the hundred assertions that never ran.
    if ($script:Blocked -eq 0) {
        Write-NotExecuted -Reason ('the suite STOPPED: ' + $_.Exception.Message)
    }
} finally {
    Get-Process -Name 'veltris-node' -ErrorAction SilentlyContinue | ForEach-Object {
        try { $_.Kill() } catch { }
    }
    Start-Sleep -Milliseconds 500
    try { [System.IO.Directory]::Delete($work, $true) } catch { }
}

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ("  unique test ids : {0}" -f $script:Ids.Count)
Write-Host ("  passed          : {0}" -f $script:Pass)
Write-Host ("  failed          : {0}" -f $script:Fail)
# CYCLE 24, PRIORITY 4: blocked ids are reported and are NOT counted as
# assertions. An assertion that did not run established nothing, and adding
# it to the total would make a run that proved less look like a run that
# proved the same amount.
Write-Host ("  blocked (not executed) : {0}" -f $script:Blocked)
if ($script:Stopped -ne '') { Write-Host ("  STOPPED         : {0}" -f $script:Stopped) }
Write-Host ("assertions: {0}" -f $script:Ids.Count)
Write-Host ''
if ($OutFile -ne '') {
    [System.IO.File]::WriteAllText($OutFile,
        ("node-lifecycle ids={0} pass={1} fail={2} blocked={3}`r`n" -f `
            $script:Ids.Count, $script:Pass, $script:Fail, $script:Blocked))
}
# CYCLE 24, PRIORITY 4. A suite that stopped did not establish what it set
# out to, whatever its failure count says.
if ($script:Stopped -ne '') { exit 1 }
if ($script:Fail -gt 0) { exit 1 }
exit 0
