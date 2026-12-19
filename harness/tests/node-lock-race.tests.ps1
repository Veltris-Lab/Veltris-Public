#requires -Version 5.1
<#
.SYNOPSIS
    The data-directory lock race that made two-node synchronization
    (NL601-NL606) fail intermittently -- on the APPROVED binary, which still
    has it, and on the CANDIDATE binary, which does not.

.DESCRIPTION
    WHAT WAS WRONG, and it is not in the test harness.

    Every process that opens the chain takes one exclusive, kernel-held lock
    on `<dir>\chain\<network>\.frozen-lock` (crate::proc_lock, FILE_SHARE_NONE
    on Windows). That includes the READ-ONLY ones: `veltris-node status` on a
    directory with no running node opens the chain itself and holds that lock
    for the couple of hundred milliseconds it takes to load the header and
    economic stores.

    `status` decides which of its two paths to take by probing a DIFFERENT
    lock -- the wallet's. A node that is starting takes the chain lock first
    and the wallet lock last, with the whole store load in between, so:

      * a `status` that lands in that window sees an unheld wallet, concludes
        no node is running, opens the chain itself, and FAILS -- "another
        frozen node is using ...; stop it first" -- about a node it could
        have asked; and

      * a node that starts while such a `status` holds the lock FAILS TO
        START, with that same message, and exits.

    The second one is the NL6xx flake. Before cycle 9 the suite began polling
    `status` the instant it launched the follower, with no readiness wait, so
    the two raced on every run. Measured 2026-12-01: 1 start in 12 killed this
    way, and the dead follower's output contains neither the substring "sync"
    nor its `peers` line -- which is exactly, and completely, what the
    2026-11-30 and 2026-12-01 transcripts showed.

    WHY THIS SUITE EXISTS RATHER THAN A RETRY. The race is reproduced here
    DETERMINISTICALLY, by holding the lock from PowerShell exactly as a
    read-only process does, so the defect and the fix are both measured
    instead of waited for. LR1xx is the defect on the approved binary. LR2xx
    is the same thing on the candidate binary, which waits out a transient
    holder and still refuses a permanent one. LR3xx is `status` itself.

    THE APPROVED BINARY IS STILL AFFECTED. The fix is in
    client-source-candidate; the signed release and the approved snapshot are
    not touched by this cycle. LR1xx asserts the defect is present there, so
    the day the candidate is promoted this suite fails and says why.

.PARAMETER SnapshotDir
    The approved source tree. Read only; the build goes to TEMP.

.PARAMETER CandidateDir
    The candidate source tree whose fix is under test. Defaults to
    client-source-candidate beside this suite.

.PARAMETER OutFile
    Optional one-line summary for the regression runner.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$SnapshotDir,
    [Parameter(Mandatory = $false)][string]$CandidateDir = '',
    [Parameter(Mandatory = $false)][string]$OutFile = ''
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

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $here
. (Join-Path $root 'VeltrisArgv.ps1')
if ($CandidateDir -eq '') { $CandidateDir = Join-Path $root 'client-source-candidate' }

$work = Join-Path $env:TEMP ('veltris-lr-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10))
$null = New-Item -ItemType Directory -Path $work -Force
$script:RunSeq = 0

function Read-SharedText {
    # A running process still owns this file; FileShare.ReadWrite or nothing.
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return '' }
    $fs = $null
    try {
        $fs = New-Object System.IO.FileStream($Path, [System.IO.FileMode]::Open,
            [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        $sr = New-Object System.IO.StreamReader($fs)
        return $sr.ReadToEnd()
    } catch { return '' } finally { if ($null -ne $fs) { try { $fs.Dispose() } catch { } } }
}

function Invoke-Node {
    param([Parameter(Mandatory = $true)][string]$Exe,
          [Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$Arguments,
          [Parameter(Mandatory = $false)][int]$TimeoutMs = 120000)
    $script:RunSeq++
    $out = Join-Path $work ('run-{0:d3}.out' -f $script:RunSeq)
    $sp = @{ FilePath = $Exe; NoNewWindow = $true; PassThru = $true
             RedirectStandardOutput = $out; RedirectStandardError = ($out + '.err') }
    $sp = Add-VeltrisArgumentList -Splat $sp -Arguments $Arguments
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $p = Start-Process @sp
    $null = $p.Handle
    if (-not $p.WaitForExit($TimeoutMs)) {
        try { $p.Kill() } catch { }
        $null = $p.WaitForExit(10000)
        return [pscustomobject]@{ Exit = -999; Text = 'TIMED OUT'; Ms = $sw.ElapsedMilliseconds }
    }
    return [pscustomobject]@{
        Exit = $p.ExitCode
        Text = (Read-SharedText -Path $out) + (Read-SharedText -Path ($out + '.err'))
        Ms   = $sw.ElapsedMilliseconds
    }
}

function Start-Node {
    param([Parameter(Mandatory = $true)][string]$Exe,
          [Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$Arguments)
    $script:RunSeq++
    $out = Join-Path $work ('bg-{0:d3}.out' -f $script:RunSeq)
    $sp = @{ FilePath = $Exe; NoNewWindow = $true; PassThru = $true
             RedirectStandardOutput = $out; RedirectStandardError = ($out + '.err') }
    $sp = Add-VeltrisArgumentList -Splat $sp -Arguments $Arguments
    $p = Start-Process @sp
    $null = $p.Handle
    return [pscustomobject]@{ Process = $p; Out = $out; Started = [System.Diagnostics.Stopwatch]::StartNew() }
}

function Read-Node { param($Bg) return (Read-SharedText -Path $Bg.Out) + (Read-SharedText -Path ($Bg.Out + '.err')) }

function Wait-Listening {
    param($Bg, [int]$Expect = 2, [int]$TimeoutMs = 60000)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    while ($sw.ElapsedMilliseconds -lt $TimeoutMs) {
        $txt = Read-Node -Bg $Bg
        if (@([regex]::Matches($txt, '(?m)^listening\s+\S+')).Count -ge $Expect) {
            return [pscustomobject]@{ Ready = $true; Ms = $sw.ElapsedMilliseconds; Text = $txt }
        }
        if ($Bg.Process.HasExited) { return [pscustomobject]@{ Ready = $false; Ms = $sw.ElapsedMilliseconds; Text = $txt } }
        Start-Sleep -Milliseconds 50
    }
    return [pscustomobject]@{ Ready = $false; Ms = $sw.ElapsedMilliseconds; Text = (Read-Node -Bg $Bg) }
}

function Stop-Node { param($Bg)
    try { if (-not $Bg.Process.HasExited) { $Bg.Process.Kill() } } catch { }
    try { $null = $Bg.Process.WaitForExit(20000) } catch { }
}

function One-Line { param([AllowEmptyString()][string]$t)
    return ((($t -split "`r?`n") | Where-Object { $_.Trim() -ne '' }) -join ' | ') }

# A lock held exactly as the node's own ProcessLock holds it: an open handle
# with FILE_SHARE_NONE. Nothing about this is a simulation -- it is the same
# OS mechanism, and a node cannot tell it from another node.
function Lock-ChainDir {
    param([Parameter(Mandatory = $true)][string]$ChainDir)
    $p = Join-Path $ChainDir '.frozen-lock'
    return New-Object System.IO.FileStream($p,
        [System.IO.FileMode]::OpenOrCreate, [System.IO.FileAccess]::ReadWrite,
        [System.IO.FileShare]::None)
}

function Get-ChainDir {
    param([Parameter(Mandatory = $true)][string]$Dir)
    $base = Join-Path $Dir 'chain'
    $subs = @(Get-ChildItem -LiteralPath $base -Directory -ErrorAction SilentlyContinue)
    if ($subs.Count -ne 1) { throw ("expected one network directory under {0}, found {1}" -f $base, $subs.Count) }
    return $subs[0].FullName
}

function New-NodeDir {
    param([Parameter(Mandatory = $true)][string]$Exe,
          [Parameter(Mandatory = $true)][string]$Name)
    $d = Join-Path $work $Name
    $r = Invoke-Node -Exe $Exe -Arguments @('init', '--dir', $d, '--network',
        'veltris-private-testnet-1', '--wallet-encryption', 'none')
    if ($r.Exit -ne 0) { throw ("init {0} failed ({1}): {2}" -f $Name, $r.Exit, $r.Text) }
    # Create the chain directory, its stores and its lock path, before anything
    # contends for them.
    #
    # THIS USED TO BE `status`, AND THAT WAS A DEPENDENCE ON THE DEFECT.
    #
    # `status` created the chain because a read-write open creates all three
    # stores on the way past -- cycle 12's finding C3 -- and it did more than
    # create: it installed a pending reorg marker, committing a chain
    # reorganisation, and would mint and save a wallet address. A command that
    # reports a height must not initialise anything, so `ChainAccess::ReadOnly`
    # now refuses and names the write it would have needed.
    #
    # So the fixture asks the command whose job IS creating a chain, and waits
    # for the node to be listening rather than for a fixed time: a node that is
    # listening has opened all three stores.
    #
    # `start --blocks 1` was tried first and TIMED OUT at 120 s. `--blocks N`
    # counts MINED blocks, and a node with no miner running never reaches one,
    # so it ran until the timeout. Recorded because the mistake is easy to
    # repeat: "stop after one block" is not a way to initialise anything.
    #
    # The suite's subject is the lock race, not initialisation. This is setup,
    # and NO LR ASSERTION CHANGED -- LR101 below asserts the lock file exists
    # rather than assuming it.
    $bg = Start-Node -Exe $Exe -Arguments @('start', '--dir', $d)
    $ready = Wait-Listening -Bg $bg
    Stop-Node -Bg $bg
    if (-not $ready.Ready) {
        throw ("chain creation for {0} failed: the node never listened within {1} ms: {2}" -f
            $Name, $ready.Ms, (One-Line $ready.Text))
    }
    return $d
}

# Build a binary from a source tree. CARGO IS THE FRESHNESS CHECK: the build
# is run every time and is a no-op when nothing changed. `if (Test-Path $exe)
# { return $exe }` tests a STALE binary, which is how a suite ends up
# certifying code that is not the code it was given.
function Build-Node {
    param([Parameter(Mandatory = $true)][string]$SourceDir,
          [Parameter(Mandatory = $true)][string]$TargetDir,
          [Parameter(Mandatory = $true)][string]$Tag)
    if (-not (Test-Path -LiteralPath (Join-Path $SourceDir 'Cargo.toml') -PathType Leaf)) {
        return [pscustomobject]@{ Exe = ''; Why = ("no Cargo.toml in {0}" -f $SourceDir) }
    }
    $env:CARGO_TARGET_DIR = $TargetDir
    $log = Join-Path $work ("build-{0}.log" -f $Tag)
    Push-Location $SourceDir
    try {
        cmd /c "cargo build --release --offline --locked --features experimental-ap1 --bin veltris-node > `"$log`" 2>&1"
        $code = $LASTEXITCODE
    } finally { Pop-Location; Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue }
    $exe = Join-Path $TargetDir 'release\veltris-node.exe'
    if ($code -ne 0 -or -not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        return [pscustomobject]@{ Exe = ''; Why = ("cargo build exit {0}; see {1}" -f $code, $log) }
    }
    return [pscustomobject]@{ Exe = $exe; Why = '' }
}

try {
    Write-Host ''
    Write-Host '=== THE DATA-DIRECTORY LOCK RACE: THE DEFECT, AND THE FIX ==='
    Write-Host ''

    Write-Host '-- LR0xx  the two binaries --'
    # ITS OWN TARGET DIRECTORY, not the node-lifecycle suite's. Relinking the
    # same source gives a different executable -- the PE header carries a
    # link timestamp -- so building into another suite's cache would change
    # the digest of the binary that suite reports, for no reason connected to
    # this one. Two suites sharing a build cache is one suite silently
    # rebuilding the other's evidence.
    $snapBefore = (Get-ChildItem -LiteralPath $SnapshotDir -Recurse -File |
        Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $_.Length }) -join "`n"
    $approved = Build-Node -SourceDir $SnapshotDir `
        -TargetDir (Join-Path $env:TEMP 'veltris-lockrace-approved-build') -Tag 'approved'
    Test-Id 'LR001' 'the approved snapshot builds a veltris-node' `
        ($approved.Exe -ne '') $(if ($approved.Exe -eq '') { $approved.Why } else { $approved.Exe })
    $snapAfter = (Get-ChildItem -LiteralPath $SnapshotDir -Recurse -File |
        Sort-Object FullName | ForEach-Object { $_.FullName + '|' + $_.Length }) -join "`n"
    Test-Id 'LR001b' 'and the build wrote nothing into the approved snapshot' `
        ($snapBefore -ceq $snapAfter) 'file list and sizes unchanged'
    $candidate = Build-Node -SourceDir $CandidateDir `
        -TargetDir (Join-Path $env:TEMP 'veltris-cycle10-target') -Tag 'candidate'
    Test-Id 'LR002' 'the candidate source builds a veltris-node' `
        ($candidate.Exe -ne '') $(if ($candidate.Exe -eq '') { $candidate.Why } else { $candidate.Exe })
    if ($approved.Exe -eq '' -or $candidate.Exe -eq '') {
        throw 'both binaries are needed; nothing below can be measured without them'
    }
    $ha = (Get-FileHash $approved.Exe -Algorithm SHA256).Hash.ToLower()
    $hc = (Get-FileHash $candidate.Exe -Algorithm SHA256).Hash.ToLower()
    Test-Id 'LR003' 'they are DIFFERENT binaries, so a side-by-side result means something' `
        ($ha -cne $hc) ("approved {0}... candidate {1}..." -f $ha.Substring(0, 16), $hc.Substring(0, 16))

    # ------------------------------------------------------------------
    # LR1xx  THE DEFECT, on the approved binary
    # ------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- LR1xx  the approved binary: a read-only lock holder stops a node starting --'
    $da = New-NodeDir -Exe $approved.Exe -Name 'approved'
    $chainA = Get-ChainDir -Dir $da
    Test-Id 'LR101' 'the chain directory, and its lock, exist after one open' `
        (Test-Path -LiteralPath (Join-Path $chainA '.frozen-lock') -PathType Leaf) $chainA

    # The lock is held for 1.5 s and then released: the shape of a `status`
    # that is loading the stores. A node started inside it must survive.
    $lock = Lock-ChainDir -ChainDir $chainA
    $bg = Start-Node -Exe $approved.Exe -Arguments @('start', '--dir', $da)
    Start-Sleep -Milliseconds 1500
    $diedEarly = $bg.Process.HasExited
    $exitA = $(if ($diedEarly) { $bg.Process.ExitCode } else { 'still running' })
    $txtA = Read-Node -Bg $bg
    $lock.Dispose()
    Test-Id 'LR102' 'THE DEFECT: the approved node exits rather than waiting for a transient holder' `
        ($diedEarly -and $bg.Process.ExitCode -ne 0) ("exit {0}" -f $exitA)
    Test-Id 'LR103' 'and it blames another node, which is the message the operator sees' `
        ($txtA -cmatch 'another frozen node is using') (One-Line $txtA)
    # THE FINGERPRINT. This is why two consolidated regressions said nothing
    # useful: the only two assertions that printed the follower's output
    # looked for the substring "sync" and for its `peers` line, and a node
    # that died this way has printed neither.
    Test-Id 'LR104' 'its output contains no "sync" and no peers line -- the 2026-11-30/12-01 fingerprint' `
        (-not ($txtA -cmatch 'sync') -and -not ($txtA -cmatch 'peers\s+\d+ for blocks')) `
        ("sync present {0}; peers line present {1}" -f ($txtA -cmatch 'sync'), ($txtA -cmatch 'peers\s+\d+ for blocks'))
    Stop-Node -Bg $bg
    # And with nothing holding the lock the same binary starts, so what was
    # measured is the lock and not the binary.
    $ok = Start-Node -Exe $approved.Exe -Arguments @('start', '--dir', $da)
    $okReady = Wait-Listening -Bg $ok
    Test-Id 'LR105' 'CONTROL: with the lock free, the approved node starts normally' `
        ($okReady.Ready) ("listening after {0} ms" -f $okReady.Ms)
    Stop-Node -Bg $ok

    # ------------------------------------------------------------------
    # LR2xx  THE FIX, on the candidate binary
    # ------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- LR2xx  the candidate binary: a bounded wait for the chain lock --'
    $dc = New-NodeDir -Exe $candidate.Exe -Name 'candidate'
    $chainC = Get-ChainDir -Dir $dc

    $lock = Lock-ChainDir -ChainDir $chainC
    $bg = Start-Node -Exe $candidate.Exe -Arguments @('start', '--dir', $dc)
    Start-Sleep -Milliseconds 1500
    $aliveDuring = -not $bg.Process.HasExited
    $textDuring = Read-Node -Bg $bg
    $lock.Dispose()
    $cReady = Wait-Listening -Bg $bg
    Test-Id 'LR201' 'THE FIX: the candidate node is still alive while a reader holds the lock' `
        ($aliveDuring) ("alive {0}; it said: {1}" -f $aliveDuring, (One-Line $textDuring))
    Test-Id 'LR202' 'and it printed nothing at all until it had the lock' `
        ($textDuring.Trim() -eq '') ("output while blocked: '{0}'" -f (One-Line $textDuring))
    Test-Id 'LR203' 'and once the holder lets go it starts and opens its listeners' `
        ($cReady.Ready) ("listening {0} ms after the release" -f $cReady.Ms)
    $cTxt = Read-Node -Bg $bg
    Test-Id 'LR204' 'and it reports its peer counts, which a node killed by the race never reaches' `
        ($cTxt -cmatch 'peers\s+\d+ for blocks, \d+ for relay') `
        (($cTxt -split "`r?`n" | Where-Object { $_ -cmatch '^peers' } | Select-Object -First 1))
    Stop-Node -Bg $bg

    # THE BUDGET IS A BUDGET. A wait that became a hang would be worse than
    # the race: a second node must still be refused, and promptly.
    $lock = Lock-ChainDir -ChainDir $chainC
    $refused = Invoke-Node -Exe $candidate.Exe -Arguments @('start', '--dir', $dc) -TimeoutMs 60000
    $lock.Dispose()
    Test-Id 'LR205' 'a holder that NEVER lets go is still refused, not waited on for ever' `
        ($refused.Exit -ne 0 -and $refused.Exit -ne -999) ("exit {0} after {1} ms" -f $refused.Exit, $refused.Ms)
    Test-Id 'LR206' 'with the same message the operator has always seen' `
        ($refused.Text -cmatch 'another frozen node is using') (One-Line $refused.Text)
    Test-Id 'LR207' 'and it waited for the budget before refusing, rather than giving up at once' `
        ($refused.Ms -ge 4000 -and $refused.Ms -lt 30000) ("{0} ms; the budget is 5 s" -f $refused.Ms)

    # AND THE NORMAL PATH IS UNCHANGED: nothing holding the lock, no wait.
    $fast = Start-Node -Exe $candidate.Exe -Arguments @('start', '--dir', $dc)
    $fastReady = Wait-Listening -Bg $fast
    Test-Id 'LR208' 'with the lock free the candidate starts as quickly as before' `
        ($fastReady.Ready -and $fastReady.Ms -lt 4000) ("listening after {0} ms" -f $fastReady.Ms)
    # A real second node is refused while the first one runs, which is the
    # property the lock exists for and the one a wait could have broken.
    $second = Invoke-Node -Exe $candidate.Exe -Arguments @('start', '--dir', $dc, '--blocks', '1') -TimeoutMs 60000
    Test-Id 'LR209' 'and a genuine SECOND NODE is still refused, so exclusion is intact' `
        ($second.Exit -ne 0 -and $second.Text -cmatch 'another frozen node is using') `
        ("exit {0} after {1} ms: {2}" -f $second.Exit, $second.Ms, (One-Line $second.Text))
    Stop-Node -Bg $fast

    # ------------------------------------------------------------------
    # LR3xx  the other half: `status` on a node that is starting
    # ------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- LR3xx  status, while a node holds the chain lock and not yet the wallet --'
    # Held from outside, which is exactly the state a starting node is in
    # between its two locks.
    $lock = Lock-ChainDir -ChainDir $chainA
    $sa = Invoke-Node -Exe $approved.Exe -Arguments @('status', '--dir', $da) -TimeoutMs 60000
    $lock.Dispose()
    Test-Id 'LR301' 'the approved status FAILS when the chain lock is held by a starting node' `
        ($sa.Exit -ne 0) ("exit {0}: {1}" -f $sa.Exit, (One-Line $sa.Text))
    Test-Id 'LR302' 'and tells the operator to stop a node that is in fact starting up' `
        ($sa.Text -cmatch 'stop that one first|stop it first') (One-Line $sa.Text)

    # THE HOLDER THAT NEVER REACHES A WALLET.
    #
    # LR304 WAS INVERTED ON 2026-12-01, in the same cycle that wrote it, by
    # the phase-B review of this cycle's own fix. It used to assert that the
    # candidate "asked the node instead, and says what went unanswered" --
    # that is, that contention fell through to the query path and waited
    # QUERY_WAIT_SECS (30 s) for an answer. For a node that is the right
    # behaviour. For THIS state it is not: the lock here is held from
    # PowerShell, the wallet is free, and no query will ever be answered. The
    # old path therefore waited half a minute and then reported the failure in
    # the WALLET's words -- "another Veltris process holds this directory's
    # wallet" -- when the wallet was the one thing that was not held.
    #
    # A second `veltris-node status` or `check` on the same directory is in
    # exactly this state, so this is not a contrived case.
    #
    # The corrected behaviour: wait out the chain lock for STATUS_CHAIN_WAIT,
    # and if the wallet is still free, say the state is UNKNOWN and say why.
    $lock = Lock-ChainDir -ChainDir $chainC
    $sc = Invoke-Node -Exe $candidate.Exe -Arguments @('status', '--dir', $dc) -TimeoutMs 120000
    $lock.Dispose()
    Test-Id 'LR303' 'the candidate status stops telling the operator to stop a running node' `
        (-not ($sc.Text -cmatch 'stop that one first|stop it first')) ("exit {0}: {1}" -f $sc.Exit, (One-Line $sc.Text))
    Test-Id 'LR304' 'it reports the state as UNKNOWN rather than asking a holder that has no wallet' `
        ($sc.Text -cmatch 'UNKNOWN') (One-Line $sc.Text)
    Test-Id 'LR305' 'and does not claim a node is running' `
        ($sc.Text -cmatch 'does not say that one is' -and $sc.Exit -ne 0) `
        ("exit {0}: {1}" -f $sc.Exit, (One-Line $sc.Text))
    Test-Id 'LR306' 'and does not blame the wallet, which is not what was held' `
        (-not ($sc.Text -cmatch "holds this directory's wallet")) (One-Line $sc.Text)
    Test-Id 'LR307' 'and says not to delete a lock file or restore a backup' `
        ($sc.Text -cmatch 'do not delete a lock file' -and $sc.Text -cmatch 'do not restore a backup') `
        (One-Line $sc.Text)
    Test-Id 'LR308' 'and it waited the chain budget first, rather than refusing at once' `
        ($sc.Ms -ge 1800 -and $sc.Ms -lt 20000) ("{0} ms; the budget is 2 s" -f $sc.Ms)

    # THE READER THAT LETS GO: the case the whole budget exists for, and the
    # one nothing tested until now. A holder released inside the budget must
    # leave `status` working, not failing -- this is what a second `status` or
    # a `check` looks like from here.
    # `status` is started while the lock is held and the lock is released from
    # THIS runspace 700 ms later -- the FileStream cannot be handed to a
    # background job, so the holder has to be here and the child has to be
    # started without waiting for it.
    #
    # STARTED THROUGH `Start-Node`, NOT `Start-Process` DIRECTLY. The first
    # two runs of this assertion failed with "exit  after 768 ms" -- a BLANK
    # exit code -- beside output showing `status` had printed a full height,
    # so the product was right and the measurement was not. The cause is the
    # `$null = $p.Handle` inside `Start-Node`: touching `Handle` keeps the
    # Win32 handle open, and without it PowerShell disposes it and `.ExitCode`
    # reads back empty for ever afterwards. Neither `WaitForExit(ms)` nor the
    # no-argument overload can recover what was already thrown away. It is the
    # same rule as owning a process by its handle rather than its pid, and the
    # helper that already does it correctly is the one to use.
    $lock = Lock-ChainDir -ChainDir $chainC
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $reader = Start-Node -Exe $candidate.Exe -Arguments @('status', '--dir', $dc)
    Start-Sleep -Milliseconds 700
    $lock.Dispose()
    $exited = $reader.Process.WaitForExit(60000)
    $sw.Stop()
    $statusProc = $reader.Process
    $readerText = Read-Node -Bg $reader
    if (-not $exited) { Stop-Node -Bg $reader }
    Test-Id 'LR309' 'a reader that lets go inside the budget leaves status WORKING, not failing' `
        ($statusProc.ExitCode -eq 0 -and $readerText -cmatch '(?m)^height\s') `
        ("exit {0} after {1} ms: {2}" -f $statusProc.ExitCode, $sw.ElapsedMilliseconds, (One-Line $readerText))
    Test-Id 'LR310' 'and it is the directory it read, not a node it asked' `
        (-not ($readerText -cmatch 'nothing answered')) (One-Line $readerText)

    # And the whole point: a running node is answered, by both binaries,
    # through the query path -- the case that works and must keep working.
    foreach ($pair in @(@{ N = 'approved'; E = $approved.Exe; D = $da; I = 'LR320' },
                        @{ N = 'candidate'; E = $candidate.Exe; D = $dc; I = 'LR321' })) {
        $bg = Start-Node -Exe $pair.E -Arguments @('start', '--dir', $pair.D)
        $r = Wait-Listening -Bg $bg
        $st = Invoke-Node -Exe $pair.E -Arguments @('status', '--dir', $pair.D) -TimeoutMs 60000
        Test-Id $pair.I ("the {0} binary answers status for a node that is fully running" -f $pair.N) `
            ($r.Ready -and $st.Exit -eq 0 -and $st.Text -cmatch '(?m)^height\s') `
            ("ready {0}; status exit {1}" -f $r.Ready, $st.Exit)
        Stop-Node -Bg $bg
    }

    # ------------------------------------------------------------------
    # LR9xx  nothing outside this suite's own temp was touched
    # ------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- LR9xx  containment --'
    Test-Id 'LR901' 'every data directory this suite made is under its own temp folder' `
        ($da.StartsWith($work) -and $dc.StartsWith($work)) $work
    $allLogs = ''
    foreach ($f in (Get-ChildItem -LiteralPath $work -Filter '*.out*' -File -ErrorAction SilentlyContinue)) {
        $allLogs += Read-SharedText -Path $f.FullName
    }
    $listenLines = @($allLogs -split "`r?`n" | Where-Object { $_ -cmatch '^listening ' })
    Test-Id 'LR902' 'and every listener it started bound to loopback and nothing else' `
        ($listenLines.Count -gt 0 -and @($listenLines | Where-Object { -not ($_ -cmatch 'listening 127\.0\.0\.1:') }).Count -eq 0) `
        ("{0} listener line(s)" -f $listenLines.Count)

} catch {
    Test-Id 'LR000' 'the suite ran to completion' $false ("{0}`n{1}" -f $_.Exception.Message, $_.ScriptStackTrace)
} finally {
    Get-Process -Name 'veltris-node' -ErrorAction SilentlyContinue | ForEach-Object { try { $_.Kill() } catch { } }
    Start-Sleep -Milliseconds 500
    try { [System.IO.Directory]::Delete($work, $true) } catch { }
}

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ("  unique test ids : {0}" -f $script:Ids.Count)
Write-Host ("  passed          : {0}" -f $script:Pass)
Write-Host ("  failed          : {0}" -f $script:Fail)
Write-Host ("assertions: {0}" -f $script:Ids.Count)
Write-Host ''
if ($OutFile -ne '') {
    [System.IO.File]::WriteAllText($OutFile,
        ("node-lock-race ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
