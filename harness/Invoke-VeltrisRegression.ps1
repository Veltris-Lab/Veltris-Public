# ===========================================================================
# Invoke-VeltrisRegression.ps1 -- ONE command, every suite, one total.
#
# WHY A RUNNER AND NOT A LIST IN A DOCUMENT. A reproduce section in a markdown
# file is a claim that the commands work. This is the command, and running it
# is the claim. If a suite has rotted, this says so rather than the document
# staying optimistic.
#
# HOW THE TOTAL IS COUNTED, AND WHY THAT MATTERS HERE.
#
# Each suite prints its own count of UNIQUE TEST IDS and refuses a duplicate
# id, so a suite cannot inflate itself. This runner reads those printed counts
# and adds them up. It does NOT add a figure from a previous cycle: the 647
# and 733 totals reported earlier include the payout, codec and Rust/
# PowerShell tests, and those same tests are run again by this runner. Adding
# the old total to this one would count them twice, which is the error the
# sprint brief specifically called out.
#
# So: the number this prints is THIS RUN, from this run's output. Earlier
# cycles' numbers are history, not addends.
#
# WHAT IT NEEDS: Windows PowerShell 5.1, Node (for the JS suites), cargo (for
# the two Rust suites). A missing tool is reported as SKIPPED with the reason
# and makes the run incomplete -- never silently green.
# ===========================================================================

[CmdletBinding()]
param(
    [string]$Root = $PSScriptRoot,
    [string]$LibDir = '',
    # The APPROVED source tree. Two suites need it: the node-lifecycle suite
    # builds the real binary from it, and the Tor-only safety suite reads the
    # profile sources for the compiled-in seed lists. It is READ ONLY -- the
    # lifecycle suite asserts the tree is byte-identical afterwards (NL004,
    # NL901) and sends the build output elsewhere.
    #
    # Defaulted in the BODY, not here. `$PSScriptRoot` is not reliably
    # populated while a param() default is being evaluated, so
    # `Split-Path -Parent $PSScriptRoot` threw
    # "Cannot bind argument to parameter 'Path' because it is an empty string"
    # and killed the whole run before the first suite. `$Root = $PSScriptRoot`
    # survives it only because an empty default is not an error.
    [string]$SnapshotDir = '',
    # The VALIDATED release executable, and the source it was built from.
    # Needed by the wallet-encryption suite, which drives three binaries side
    # by side: this one, one built from the approved snapshot, and one built
    # from the preserved release source. Both are READ ONLY and both default
    # in the body, for the same $PSScriptRoot reason as $SnapshotDir.
    [string]$ReleaseExe = '',
    [string]$ReleaseSourceDir = '',
    [switch]$SkipSlow,
    [string]$OutFile = ''
)

$ErrorActionPreference = 'Continue'

if ([string]::IsNullOrWhiteSpace($Root)) {
    # $PSScriptRoot is EMPTY in a param default under -File (a measured
    # quirk), so it is resolved here instead.
    $Root = Split-Path -Parent $MyInvocation.MyCommand.Path
}
$Root = [System.IO.Path]::GetFullPath($Root)

# ===== CYCLE 25, PRIORITY 1 requirement 1: THIS RUN'S IDENTITY ===========
#
# Generated ONCE, here, and handed to the suite that builds and to the check
# that consumes. It is what makes "a pointer left by a previous run" a
# detectable condition rather than a judgement call about timestamps.
#
# A timestamp cannot do this job. Two runs minutes apart both look recent, and
# the failure Cycle 24 shipped was a pointer HOURS old being accepted -- but
# also one SECONDS old would have been accepted, from a different run, after a
# build that failed. Identity is the question; age is a proxy for it that is
# wrong in both directions.
$script:RunId = '{0}-{1}' -f (Get-Date).ToUniversalTime().ToString('yyyyMMddTHHmmss'), ([System.Guid]::NewGuid().ToString('N').Substring(0, 12))
Write-Host ("REGRESSION RUN IDENTITY  {0}" -f $script:RunId)

# ---------------------------------------------------------------------------
# ARGUMENT ENCODING
# (corrected 2026-11-29 cycle 5, closing an independent-review HOLD)
#
# WHAT WAS WRONG. Every suite below was started with
#
#     $spArgs['ArgumentList'] = @($Arguments)
#
# and Windows PowerShell 5.1 JOINS that array with single spaces into one raw
# command line. The child re-splits it on whitespace, so an argument holding a
# space arrived as two. Measured against a native process that printed its
# argv: four arguments sent, six received. Pre-quoting does not help -- the
# quotes are stripped -- and an EMPTY argument makes Start-Process refuse the
# whole call, so the suite silently never runs.
#
# This is not hypothetical here. It is why this cycle's composer calls had to
# be rewritten to use -Command, and why the mock node had to take a file
# instead of a string: both were this defect, diagnosed twice as a broken
# test. A suite that cannot be given a path with a space in it cannot be run
# from "C:\Program Files" or from any path a participant might use.
#
# VeltrisArgv.ps1 holds the one correct encoding. It is dot-sourced rather
# than copied so that the suite which tests it is testing the code that runs.
# ---------------------------------------------------------------------------
$script:ArgvLib = Join-Path $Root 'VeltrisArgv.ps1'
if (-not (Test-Path -LiteralPath $script:ArgvLib -PathType Leaf)) {
    Write-Host ''
    Write-Host ('REFUSED: VeltrisArgv.ps1 is not beside this runner (' + $script:ArgvLib + ').')
    Write-Host 'Without it every suite would be started with an argument list this host'
    Write-Host 'splits on spaces, and a suite that was never started is not a suite that'
    Write-Host 'passed. Nothing was run.'
    exit 1
}
. $script:ArgvLib

# ===== CYCLE 27, PRIORITY 4 =====
# The suite-outcome decision, in its own file for the same reason as the line
# above: the suite that tests it must test the code that runs.
$script:StateLib = Join-Path $Root 'VeltrisSuiteState.ps1'
if (-not (Test-Path -LiteralPath $script:StateLib -PathType Leaf)) {
    Write-Host ''
    Write-Host ('REFUSED: VeltrisSuiteState.ps1 is not beside this runner (' + $script:StateLib + ').')
    Write-Host 'Without it no suite outcome could be classified, and a run that cannot say'
    Write-Host 'whether a suite passed is not a run that passed. Nothing was run.'
    exit 1
}
. $script:StateLib

if ($LibDir -eq '') {
    $LibDir = Join-Path (Split-Path -Parent $Root) 'veltris-wallet-ecosystem-phase2-2026-11-25\prototype\lib'
}

$script:Results = New-Object System.Collections.Generic.List[object]

# ---------------------------------------------------------------------------
# RUN IDENTITY AND EVIDENCE
# (added 2026-11-28 cycle 3, closing independent-review findings)
#
# Every run gets its own stamp, so a transcript is never overwritten by a
# later run and a historical failure is never lost. The previous version wrote
# only a summary table, to a fixed path, overwriting whatever was there -- so
# the evidence for a failure disappeared the moment someone re-ran the suite
# to see if it was flaky.
# ---------------------------------------------------------------------------
$script:RunStamp = (Get-Date).ToUniversalTime().ToString('yyyyMMdd-HHmmss') + 'Z'
$script:EvidenceDir = Join-Path $Root 'evidence'
if (-not (Test-Path -LiteralPath $script:EvidenceDir -PathType Container)) {
    [void](New-Item -ItemType Directory -Path $script:EvidenceDir)
}
$script:SeenNames = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

function Get-Slug {
    param([Parameter(Mandatory = $true)][string]$Text)
    $s = ($Text.ToLowerInvariant() -replace '[^a-z0-9]+', '-').Trim('-')
    if ($s.Length -gt 48) { $s = $s.Substring(0, 48).Trim('-') }
    return $s
}

function Get-FileDigest {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return '(absent)' }
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
# ===== CYCLE 25, PRIORITY 1: CALLING THE SHIM WITHOUT LOSING THE ARGUMENT ==
#
# A DEFECT THIS CYCLE INTRODUCED AND THIS CYCLE'S OWN REGRESSION CAUGHT.
#
# The provenance check below was first written as
#
#     $out = & node <cli> $spec 2>$null
#
# with $spec a compressed JSON object. Windows PowerShell 5.1 strips the
# double quotes when it builds a native command line, so node received
#
#     {crateDir:C:\tmp,mode:sourcedigest}
#
# measured, not supposed -- and JSON.parse failed at position 1. The shim
# reported `argv[2] is not JSON`, provenance could NEVER be established, and
# every dependent snapshot-build assertion was blocked on every run.
#
# IT FAILED CLOSED, WHICH IS WHY IT WAS SURVIVABLE AND WHY IT WAS INVISIBLE.
# Nothing passed that should not have. But the Priority 1 consumer check --
# the entire point of the correction -- never executed in the one place it was
# written for, and 97 build-identity assertions plus 114 argument-encoding
# assertions all passed while it did nothing, because none of them called the
# runner.
#
# THE ENCODING RULE WAS ALREADY WRITTEN IN THIS FILE, 530 LINES ABOVE: "why
# the mock node had to take a file instead of a string: both were this defect,
# diagnosed twice as a broken test." It is now diagnosed a third time.
#
# SO THE CALL GOES THROUGH THE ONE CORRECT ENCODING, Add-VeltrisArgumentList
# in VeltrisArgv.ps1 -- the same path every suite and the lifecycle suite's
# own Invoke-Exe use, and the one the 114-assertion argument-encoding suite
# tests. Not a second encoder written here.
#
# AND THE THREE FACTS COME BACK SEPARATELY -- exit, stdout, stderr -- because
# Priority 1 requirement 11 says to preserve them and because this defect put
# its cause on stdout while the symptom was the absence of a field.
function Invoke-NodeSpec {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)][string]$Cli,
        [Parameter(Mandatory = $true)][string]$Spec,
        [Parameter(Mandatory = $false)][int]$TimeoutMs = 300000
    )
    $dir = $script:EvidenceDir
    if ([string]::IsNullOrEmpty($dir) -or -not (Test-Path -LiteralPath $dir)) {
        $dir = $env:TEMP
    }
    $tag = [System.Guid]::NewGuid().ToString('N').Substring(0, 8)
    $o = Join-Path $dir ('.nodespec-' + $tag + '.out')
    $e = Join-Path $dir ('.nodespec-' + $tag + '.err')
    $sp = @{
        FilePath               = 'node'
        NoNewWindow            = $true
        PassThru               = $true
        RedirectStandardOutput = $o
        RedirectStandardError  = $e
    }
    $sp = Add-VeltrisArgumentList -Splat $sp -Arguments @($Cli, $Spec)
    $p = $null
    try { $p = Start-Process @sp } catch {
        return [pscustomobject]@{ Exit = -1; Out = ''; Err = $_.Exception.Message; TimedOut = $false }
    }
    # Handle before the wait, or .ExitCode is $null afterwards.
    $null = $p.Handle
    $timedOut = $false
    if (-not $p.WaitForExit($TimeoutMs)) {
        $timedOut = $true
        try { $p.Kill() } catch { }
    }
    # The parameterless wait is required: WaitForExit(int) does not flush the
    # redirected streams, and the files can still be short without it.
    $p.WaitForExit()
    $outText = ''
    $errText = ''
    if (Test-Path -LiteralPath $o) { $outText = [System.IO.File]::ReadAllText($o) }
    if (Test-Path -LiteralPath $e) { $errText = [System.IO.File]::ReadAllText($e) }
    foreach ($t in @($o, $e)) {
        if (Test-Path -LiteralPath $t) { Remove-Item -LiteralPath $t -Force -ErrorAction SilentlyContinue }
    }
    $code = -999
    if (-not $timedOut) { $code = $p.ExitCode }
    return [pscustomobject]@{ Exit = $code; Out = $outText; Err = $errText; TimedOut = $timedOut }
}


function Invoke-Suite {
    param(
        [Parameter(Mandatory = $true)][string]$Name,
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)]
        [AllowEmptyCollection()][AllowEmptyString()]
        [string[]]$Arguments,
        [string]$WorkingDirectory = '',
        # A regex with one capture group giving the number of assertions.
        [string]$CountPattern = 'unique test ids\s*:\s*(\d+)',
        [string]$FailPattern = 'failed\s*:\s*(\d+)',
        # cargo prints one "test result" line PER TEST TARGET (lib, each
        # integration test, doc-tests), and the last one is usually the
        # doc-tests with 0 passed. Taking the last match would report zero for
        # a suite that ran 25 tests, so these are summed instead.
        [switch]$SumCounts,
        [int]$TimeoutMs = 2400000
    )
    Write-Host ''
    Write-Host ('--- ' + $Name + ' ---')

    # A DUPLICATE SUITE NAME IS REFUSED. The consolidated total is a sum over
    # suites, so two suites with the same name make the table ambiguous and
    # make a per-suite transcript overwrite another's. Each suite's own
    # assertion ids are unique within it (each suite enforces that itself);
    # this is the matching guarantee one level up.
    if (-not $script:SeenNames.Add($Name)) {
        Write-Host '  REFUSED: a suite with this name has already run in this session.'
        [void]$script:Results.Add([pscustomobject]@{
                Name = $Name; State = 'Failed'; Ids = 0; Failed = 1
                Exit = -1; Seconds = 0; Reason = 'duplicate suite name'
                Transcript = ''
            })
        return
    }
    $slug = Get-Slug -Text $Name

    # The IDENTITY of what is being run, recorded with the result. A suite
    # whose script changed between two runs is not the same suite, and a
    # result without that digest cannot be compared across runs.
    $suiteScript = ''
    foreach ($a in @($Arguments)) {
        if ($a -match '\.(ps1|mjs|rs)$' -and (Test-Path -LiteralPath $a -PathType Leaf)) { $suiteScript = $a; break }
    }
    if ($suiteScript -eq '' -and $WorkingDirectory -ne '') {
        foreach ($a in @($Arguments)) {
            $cand2 = Join-Path $WorkingDirectory $a
            if ($a -match '\.(ps1|mjs|rs)$' -and (Test-Path -LiteralPath $cand2 -PathType Leaf)) { $suiteScript = $cand2; break }
        }
    }
    $suiteDigest = $(if ($suiteScript -ne '') { Get-FileDigest -Path $suiteScript } else { '(not a single script)' })
    Write-Host ('  suite source: ' + $(if ($suiteScript -ne '') { [System.IO.Path]::GetFileName($suiteScript) + ' ' + $suiteDigest.Substring(0, 16) } else { $suiteDigest }))

    $exePath = $Exe
    if (-not [System.IO.File]::Exists($exePath)) {
        $cmd = Get-Command -Name $Exe -ErrorAction SilentlyContinue
        if ($null -eq $cmd) {
            Write-Host ('  SKIPPED: ' + $Exe + ' is not on this machine, so this suite did not run.')
            [void]$script:Results.Add([pscustomobject]@{
                    Name = $Name; State = 'Skipped'; Ids = 0; Failed = 0
                    Reason = ($Exe + ' not found')
                })
            return
        }
        $exePath = $cmd.Source
    }

    # -----------------------------------------------------------------------
    # STREAMS GO TO FILES, NOT TO PIPES THIS PROCESS DRAINS BY HAND
    # (corrected 2026-11-28 cycle 3, closing independent-review findings)
    #
    # THE DEADLOCK THIS REMOVES. The previous version did:
    #
    #     $out = $p.StandardOutput.ReadToEnd()
    #     $err = $p.StandardError.ReadToEnd()
    #     if (-not $p.WaitForExit($TimeoutMs)) { ... }
    #
    # `ReadToEnd()` on stdout blocks until stdout closes. A child that fills
    # the STDERR pipe buffer -- a few kilobytes -- while this process is
    # blocked on stdout cannot continue, because nobody is draining stderr.
    # The child waits for us, we wait for the child, and neither ever moves.
    #
    # AND THE TIMEOUT COULD NOT SAVE IT: `WaitForExit` was called AFTER those
    # reads, so in the one situation the timeout existed for, it was never
    # reached. The runner hung indefinitely, which is worse than a failure
    # because it looks like a slow test.
    #
    # Redirecting both streams to FILES removes the pipe entirely: the
    # operating system writes them, nothing in this process has to be drained
    # in the right order, and WaitForExit is the first thing that blocks -- so
    # the timeout is enforceable.
    # -----------------------------------------------------------------------
    $stdoutPath = Join-Path $script:EvidenceDir ('.run-' + $slug + '.out')
    $stderrPath = Join-Path $script:EvidenceDir ('.run-' + $slug + '.err')
    foreach ($t in @($stdoutPath, $stderrPath)) {
        if (Test-Path -LiteralPath $t) { Remove-Item -LiteralPath $t -Force }
    }

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $p = $null
    $spArgs = @{
        FilePath               = $exePath
        NoNewWindow            = $true
        PassThru               = $true
        RedirectStandardOutput = $stdoutPath
        RedirectStandardError  = $stderrPath
    }
    # ONE correctly encoded command-line string, never an array. See the
    # ARGUMENT ENCODING note at the top of this file and VeltrisArgv.ps1.
    $spArgs = Add-VeltrisArgumentList -Splat $spArgs -Arguments $Arguments
    if ($spArgs.ContainsKey('ArgumentList')) {
        Write-Host ('  argv: ' + $spArgs['ArgumentList'])
    }
    if ($WorkingDirectory -ne '') { $spArgs['WorkingDirectory'] = $WorkingDirectory }
    try {
        $p = Start-Process @spArgs
    } catch {
        Write-Host ('  SKIPPED: could not start ' + $exePath + ': ' + $_.Exception.Message)
        [void]$script:Results.Add([pscustomobject]@{
                Name = $Name; State = 'Skipped'; Ids = 0; Failed = 0
                Reason = $_.Exception.Message
            })
        return
    }
    # Reading .Handle BEFORE WaitForExit, or .ExitCode comes back $null even
    # after the process has ended (a measured PowerShell behaviour, not a
    # theory).
    $null = $p.Handle

    $timedOut = $false
    if (-not $p.WaitForExit($TimeoutMs)) {
        $timedOut = $true
        try { $p.Kill() } catch { }
        try { [void]$p.WaitForExit(15000) } catch { }
    }
    $sw.Stop()

    $out = ''
    $err = ''
    if (Test-Path -LiteralPath $stdoutPath) { $out = [System.IO.File]::ReadAllText($stdoutPath) }
    if (Test-Path -LiteralPath $stderrPath) { $err = [System.IO.File]::ReadAllText($stderrPath) }
    $text = $out + $err

    # EVERY SUITE'S FULL TRANSCRIPT IS KEPT, pass or fail. The previous
    # version echoed a few matching lines and discarded the rest, so a
    # failure could not be investigated after the fact and a pass had no
    # evidence behind it at all.
    $transcript = Join-Path $script:EvidenceDir ($script:RunStamp + '-' + $slug + '.txt')
    [System.IO.File]::WriteAllText($transcript, $text, (New-Object System.Text.UTF8Encoding($false)))
    foreach ($t in @($stdoutPath, $stderrPath)) {
        if (Test-Path -LiteralPath $t) { Remove-Item -LiteralPath $t -Force }
    }

    if ($timedOut) {
        Write-Host ('  TIMED OUT after ' + [int]($TimeoutMs / 1000) + 's; transcript: ' + [System.IO.Path]::GetFileName($transcript))
        [void]$script:Results.Add([pscustomobject]@{
                Name = $Name; State = 'TimedOut'; Ids = 0; Failed = 0
                Exit = -1; Seconds = [math]::Round($sw.Elapsed.TotalSeconds, 1)
                Reason = ('timed out after ' + [int]($TimeoutMs / 1000) + 's')
                Transcript = [System.IO.Path]::GetFileName($transcript)
            })
        try { $p.Dispose() } catch { }
        return
    }

    $code = $p.ExitCode
    if ($null -eq $code) {
        # Not a pass. An exit code that cannot be read is an unknown outcome.
        Write-Host '  the exit code could not be read, so the outcome is unknown'
        [void]$script:Results.Add([pscustomobject]@{
                Name = $Name; State = 'Unreadable'; Ids = 0; Failed = 0
                Exit = -1; Seconds = [math]::Round($sw.Elapsed.TotalSeconds, 1)
                Reason = 'the process exit code could not be read'
                Transcript = [System.IO.Path]::GetFileName($transcript)
            })
        try { $p.Dispose() } catch { }
        return
    }
    try { $p.Dispose() } catch { }

    $ids = 0
    $failed = 0
    $gotCount = $false
    # The LAST match wins by default: a suite that prints a per-section total
    # before its grand total must not be read as the section. With -SumCounts
    # every match is added, for a tool that reports once per target.
    foreach ($m in [regex]::Matches($text, $CountPattern)) {
        if ($SumCounts) { $ids += [int]$m.Groups[1].Value } else { $ids = [int]$m.Groups[1].Value }
        $gotCount = $true
    }
    foreach ($m in [regex]::Matches($text, $FailPattern)) {
        if ($SumCounts) { $failed += [int]$m.Groups[1].Value } else { $failed = [int]$m.Groups[1].Value }
    }

    # ===== CYCLE 27, PRIORITY 4 =====
    #
    # The decision itself lives in VeltrisSuiteState.ps1, dot-sourced at the
    # top of this runner, so that suite-state.tests.ps1 exercises THIS code
    # and not a copy of it. While the chain sat inline here, nothing could
    # call it with a controlled transcript and a controlled exit code, and
    # three of its states had never been observed to fire at all -- which is
    # precisely how Cycle 26 came to record a reporting defect as DORMANT.
    $verdict = Get-SuiteState -Text $text -ExitCode $code -GotCount $gotCount -Ids $ids -Failed $failed
    $state = $verdict.State
    $reason = $verdict.Reason

    Write-Host ('  exit {0}, {1} assertion(s), {2} failed, {3:N1}s -> {4}' -f `
            $code, $ids, $failed, $sw.Elapsed.TotalSeconds, $state)
    Write-Host ('  transcript: ' + [System.IO.Path]::GetFileName($transcript))
    if ($state -ne 'Passed') {
        # ===== CYCLE 27, PRIORITY 4 requirement 3 =====
        #
        # THIS IS NOT THE FAILURE LIST, AND IT NO LONGER PRETENDS TO BE. These
        # lines merely MENTION a failure word. Cycle 26 recorded the
        # consequence: this echo printed TEN entries for a run in which libtest
        # named exactly ONE failing test. Nine of the ten were tests that
        # PASSED -- including `sq770`, whose panic is REQUIRED, and nine
        # `#[should_panic]` mainnet tests. A reader counted the lines and got
        # ten failures from a run that had one.
        #
        # The authoritative numbers are the ones the suite itself reported, and
        # they are printed FIRST so the lines below cannot be mistaken for them.
        Write-Host ('  AUTHORITATIVE: the suite reported {0} assertion(s), {1} failed, exit {2}.' -f $ids, $failed, $code)
        $mentions = @($text -split "`r?`n" | Where-Object { $_ -match 'FAIL|MISMATCH|error|Error|Exception' })
        Write-Host ('  the {0} line(s) below MENTION a failure word. They are CONTEXT, not a failure count:' -f $mentions.Count)
        foreach ($line in $mentions) {
            Write-Host ('    ' + $line.Trim())
        }
    }
    [void]$script:Results.Add([pscustomobject]@{
            Name = $Name; State = $state; Ids = $ids; Failed = $failed
            Exit = $code; Seconds = [math]::Round($sw.Elapsed.TotalSeconds, 1); Reason = $reason
            Transcript = [System.IO.Path]::GetFileName($transcript)
        })
}

# The approved source tree, resolved HERE because $PSScriptRoot is not
# reliably set while a param() default is evaluated.
if ($SnapshotDir -eq '') {
    $SnapshotDir = Join-Path (Split-Path -Parent $Root) 'snapshot-package-v6.3\snapshot'
}
if ($ReleaseExe -eq '') {
    $ReleaseExe = Join-Path (Split-Path -Parent $Root) 's5-evidence-freeze-2026-11-17\package\veltris-node.exe'
}
if ($ReleaseSourceDir -eq '') {
    $ReleaseSourceDir = Join-Path (Split-Path -Parent $Root) 'open6-commit2-source-2026-11-30'
}
if (-not (Test-Path -LiteralPath $SnapshotDir -PathType Container)) {
    Write-Host ('  WARNING: -SnapshotDir does not exist: ' + $SnapshotDir)
    Write-Host '  The suites that need the approved source will report their own failure.'
}

# HOW MANY SUITES THIS FILE IS SUPPOSED TO REGISTER.
#
# ADDED 2026-11-30, after this runner reported "suites run : 25 of 25" and
# "failed : 0" and exited 0 on a run where TWO SUITES NEVER STARTED.
#
# The cause was a three-argument `Join-Path`, which PowerShell 5.1 does not
# support (it is 6+). The error was NON-TERMINATING, so the argument it could
# not bind became $null, `Invoke-Suite` was never entered, and nothing was
# added to $script:Results. The totals are computed FROM that list, so
# "25 of 25" was literally true and completely wrong: the denominator cannot
# notice a suite that was never registered.
#
# A count that cannot see what is missing is the defect this project keeps
# finding. So the expected number is declared here, by hand, and the run
# REFUSES if fewer suites registered than that. Adding a suite means changing
# this number -- which is the point: a new suite that silently fails to start
# now fails the run instead of being invisible.
# 38 -> 40 in cycle 10: the data-directory lock race, and the feature matrix.
# 42 -> 43 in cycle 12: the dependency closure.
# 43 -> 44 in cycle 27: the suite-outcome classification, which Cycle 26
#          found defective and which nothing exercised.
#
# WHY THE CLOSURE SUITE IS A SUITE AND NOT A NOTE. Nine cycles of green runs
# never noticed that `rust-oracle` depended on a directory OUTSIDE the review
# package, because the regression ran in the workspace where that directory
# exists. Codex extracted the package somewhere else and it did not build. A
# property that only holds where the tests happen to run is exactly the kind
# this runner exists to catch, so it is now checked on every run.
$script:ExpectedSuites = 44
$script:NotARegression = $false

$ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$cand = Join-Path $Root 'integrated-candidate'
$snap = Join-Path $Root 'snap-candidate'
$oracle = Join-Path $Root 'rust-oracle'
$tw = Join-Path $Root 'tw-veltris'

Write-Host ''
Write-Host '==========================================================='
Write-Host ' VELTRIS CONSOLIDATED REGRESSION'
Write-Host (' root : ' + $Root)
Write-Host (' utc  : ' + [datetime]::UtcNow.ToString('yyyy-MM-dd HH:mm:ssZ'))
Write-Host '==========================================================='

# --- 1. the JS suites: BLAKE3, the codec, transactions, the Snap ---------
# `node tests/x.mjs` per suite rather than `npm test`, so one failing suite
# does not hide the counts of the others.
Invoke-Suite -Name 'JS BLAKE3 vs the reference implementation' -Exe 'node' `
    -Arguments @('tests/b3-reference.test.mjs') -WorkingDirectory $snap `
    -CountPattern 'lengths checked\s*:\s*(\d+)' -FailPattern 'failed\s*:\s*(\d+)'
Invoke-Suite -Name 'JS BLAKE3 recorded vectors' -Exe 'node' `
    -Arguments @('tests/blake3.test.mjs') -WorkingDirectory $snap `
    -CountPattern 'pass=(\d+)' -FailPattern 'fail=(\d+)'
Invoke-Suite -Name 'JS BLAKE3 extra sizes' -Exe 'node' `
    -Arguments @('tests/b3extra.mjs') -WorkingDirectory $snap `
    -CountPattern 'TOTAL pass=(\d+)' -FailPattern 'fail=(\d+)'
Invoke-Suite -Name 'JS Veltris address codec' -Exe 'node' `
    -Arguments @('tests/address.test.mjs') -WorkingDirectory $snap `
    -CountPattern 'TOTAL pass=(\d+)' -FailPattern 'fail=(\d+)'
Invoke-Suite -Name 'JS transactions vs the approved Rust crate' -Exe 'node' `
    -Arguments @('tests/tx.test.mjs') -WorkingDirectory $snap
# SHA-512 vs sha2 0.10, strict Ed25519 vs ed25519-dalek 2.2.0, and the
# end-to-end check: real signed Veltris transactions parsed, their sighash
# recomputed and their signatures verified, all in JavaScript.
Invoke-Suite -Name 'JS SHA-512 and strict Ed25519 verification' -Exe 'node' `
    -Arguments @('tests/ed25519.test.mjs') -WorkingDirectory $snap
Invoke-Suite -Name 'MetaMask Snap handlers, mocked platform and node' -Exe 'node' `
    -Arguments @('tests/snap.test.mjs') -WorkingDirectory $snap
# The REAL entry point, snap/src/index.js -- the one file the handler suite
# does not reach, and the one the review said to test. Added 2026-11-29.
Invoke-Suite -Name 'MetaMask Snap entry point (snap/src/index.js)' -Exe 'node' `
    -Arguments @('tests/entrypoint.test.mjs') -WorkingDirectory $snap
# THE SNAP'S OWN CLIENT AGAINST THE REAL RUST JSON-RPC SERVER, over a socket.
# Added 2026-11-30. Every other Snap suite drives node-rpc.mjs through a mock
# transport built from MY READING of methods.rs; if that reading is wrong, the
# mock and the client agree with each other and neither agrees with the node.
# This suite starts rust-oracle's rpcserve harness, which binds the APPROVED
# econ_rpc::server over a real EconomicChain, and talks to it. It also
# measures the HTTP-level gap (NODE-RPC-SERVICE-GAP.md) and drives the
# admission guard in both directions.
Invoke-Suite -Name 'Snap client against the real JSON-RPC server (loopback)' -Exe 'node' `
    -Arguments @('tests/live-rpc.test.mjs') -WorkingDirectory $snap

# --- 2. the Rust suites --------------------------------------------------
# No --quiet: it suppresses the "test result" lines this reads. Summed,
# because cargo prints one per target and the doc-test target reports 0.
Invoke-Suite -Name 'tw_veltris conformance (Wallet Core candidate)' -Exe 'cargo' `
    -Arguments @('test', '--offline') -WorkingDirectory $tw `
    -CountPattern 'test result: \w+\. (\d+) passed' -FailPattern '(\d+) failed' -SumCounts
# The SAME crate with its optional `verify` feature on, which adds
# ed25519-dalek and compiles src/verify.rs. Run as its own suite because the
# default build must keep working with no dependencies at all -- two
# configurations, two results, no assuming one covers the other.
Invoke-Suite -Name 'tw_veltris native signature verification (--features verify)' -Exe 'cargo' `
    -Arguments @('test', '--offline', '--features', 'verify') -WorkingDirectory $tw `
    -CountPattern 'test result: \w+\. (\d+) passed' -FailPattern '(\d+) failed' -SumCounts
# The authoritative transaction pipeline: the approved crate's own wallet
# plans, signs with real Ed25519, re-verifies with the frozen verifier, and
# submits to a real mempool. Nothing is reimplemented and no socket is opened.
Invoke-Suite -Name 'Native transaction pipeline (approved crate, offline)' -Exe 'cargo' `
    -Arguments @('run', '--offline', '--bin', 'txpipeline') -WorkingDirectory $oracle `
    -CountPattern 'TOTAL pass=(\d+)' -FailPattern 'fail=(\d+)'
# THE MONETARY AND DIFFICULTY ACCEPTANCE ORACLE. Added 2026-11-30. The 40 M
# cap is not asserted as a constant: the real block_subsidy is summed over
# every one of the 940,000 heights that can ever pay one, and compared with
# MAX_SUPPLY_STARDUST. ASERT is driven through the same pure function the node
# uses, in both directions and at both clamps.
Invoke-Suite -Name 'Emission, supply cap and ASERT difficulty (approved crate)' -Exe 'cargo' `
    -Arguments @('run', '--offline', '--release', '--bin', 'emission') -WorkingDirectory $oracle `
    -CountPattern 'assertions (\d+)' -FailPattern 'fail (\d+)'
# CHAIN REORGANIZATION. Added 2026-11-30, and it is the row of the mainnet
# acceptance matrix that had no evidence of any kind before it: reorgs were
# implemented, had unit tests inside the crate, and had never been driven from
# outside. Two chains are forked by giving them different payout addresses and
# the heavier branch is fed in through connect_block, the same path a block
# from a peer takes.
Invoke-Suite -Name 'Chain reorganization (approved crate, offline)' -Exe 'cargo' `
    -Arguments @('run', '--offline', '--release', '--bin', 'reorg') -WorkingDirectory $oracle `
    -CountPattern 'assertions (\d+)' -FailPattern 'fail (\d+)'

# --- 3. the PowerShell component suites ---------------------------------
Invoke-Suite -Name 'PowerShell address codec and BLAKE3' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\verify-codec.ps1'), '-LibDir', $LibDir) `
    -CountPattern 'pass\s*=\s*(\d+)' -FailPattern 'fail\s*=\s*(\d+)'
Invoke-Suite -Name 'Gate C+ payout module' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'launcher-candidate\tests\payout.tests.ps1'),
    '-LibDir', $LibDir, '-ModuleDir', (Join-Path $Root 'launcher-candidate')) `
    -CountPattern 'TOTAL pass=(\d+)' -FailPattern 'fail=(\d+)'
Invoke-Suite -Name 'Chain and mining view (offline, no node)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\chainview.tests.ps1'),
    '-ComponentPath', (Join-Path $cand 'components\VeltrisChainView.ps1'))
# --- the targeted security regressions ----------------------------------
# These reproduce the attacks an independent review described. They run on
# COPIES of the candidate and assert at the end that the real one is
# byte-identical, so a suite cannot alter the artifact it judges.
Invoke-Suite -Name 'Security blockers: manifest, release mode, promotion' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\security-blockers.tests.ps1'), '-CandidateDir', $cand) `
    -TimeoutMs 1800000
Invoke-Suite -Name 'Wallet call-time recheck (time-of-check to time-of-use)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\wallet-toctou.tests.ps1'), '-CandidateDir', $cand)
# The bootstrap connectivity diagnostic, against a loopback mock this suite
# starts itself. No network is touched. Added 2026-11-29.
Invoke-Suite -Name 'Bootstrap connectivity diagnostic (loopback mock)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\bootstrap-diagnostic.tests.ps1'),
    '-DiagnosticPath', (Join-Path $Root 'Invoke-VeltrisBootstrapDiagnostic.ps1'),
    '-MockPath', (Join-Path $Root 'tests\bootstrap-mock-node.ps1')) `
    -TimeoutMs 1200000
# The package identity, computed in two places on purpose and therefore held
# to itself. Added 2026-11-29.
Invoke-Suite -Name 'Package identity (launcher and tool agree)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\package-identity.tests.ps1'), '-CandidateDir', $cand,
    '-ToolPath', (Join-Path $Root 'Get-VeltrisPackageIdentity.ps1')) `
    -TimeoutMs 1200000
# THIS RUNNER'S OWN ARGUMENT ENCODING, against a native process that reports
# the argv it actually received. Added 2026-11-29 cycle 5: the defect it
# covers is in this file, so the suite that proves the fix has to start a real
# child and ask it, not inspect a string. It dot-sources the same
# VeltrisArgv.ps1 this runner uses, so there is one encoder under test.
# THE REAL veltris-node BINARY: startup, mining, maturity, two-node
# synchronization, transaction relay, confirmation, clean shutdown, crash
# recovery, backup and restore. Added 2026-11-30 (Workstream A). It builds the
# binary from the APPROVED snapshot with the same feature set the released
# Windows build uses, then drives it as a child process against disposable
# private-testnet directories. The first build is slow and is cached in TEMP.
Invoke-Suite -Name 'Node lifecycle (the real binary, private offline network)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path (Join-Path $Root 'tests') 'node-lifecycle.tests.ps1'),
    '-SnapshotDir', $SnapshotDir,
    '-RunId', $script:RunId) `
    -TimeoutMs 2400000
# THE TOR-ONLY SAFETY CHECK, in both directions. Added 2026-11-30 (Workstream
# D). There is no Tor-only mode in the node: PeerTarget::Direct is chosen for
# anything that parses as a socket address, whatever [tor.dial] says, and the
# binary's own seeds cannot be removed by node.toml. This suite drives the
# checker that refuses such an arrangement, with a configuration it must
# ACCEPT as the control.
Invoke-Suite -Name 'Tor-only safety check (configuration and seeds)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path (Join-Path $Root 'tests') 'tor-safety.tests.ps1'),
    '-ScriptPath', (Join-Path $Root 'Invoke-VeltrisTorSafetyCheck.ps1'),
    '-SnapshotDir', $SnapshotDir) `
    -TimeoutMs 1200000
# ===========================================================================
# CYCLE 7 (2026-11-30). Five suites.
# ===========================================================================
#
# WINDOWS WALLET ENCRYPTION, reconciled across three binaries. The cycle-6
# report said Windows wallets are plaintext; Gate C had already created and
# reopened an encrypted one on 2026-11-27. The cycle-6 claim is the false one:
# the systemd-credential reader carries no platform gate, so an encrypted
# Windows wallet can be created, opened, mined on and refused a wrong
# passphrase -- on the RELEASED binary and on one built from the approved
# snapshot. OPEN-6 covers --passphrase-fd and the two migration commands, not
# the platform. The real Gate C wallet is never named as --dir; WE7xx asserts
# that over every directory the suite used.
# ===== CYCLE 24, PRIORITY 4: THIS PATH IS NO LONGER A LITERAL =====
#
# A HIDDEN COUPLING BETWEEN TWO SUITES THROUGH A TEMP DIRECTORY. What stood
# here named `$env:TEMP\veltris-node-lifecycle-build\release\veltris-node.exe`
# as a string, which is where the node-lifecycle suite USED to build. That
# suite now builds into a directory named after its source identity, outside
# the folder Windows temp cleanup empties, and writes a pointer only after it
# has VERIFIED the artefact -- cargo exit 0, the detector's digest, and that
# digest re-read from disk.
#
# READING THE POINTER RATHER THAN GUESSING THE PATH ALSO FIXES A SECOND
# FAULT THE OLD LITERAL HAD: it would have handed this suite a stale
# executable just as readily as the lifecycle suite tested one. With the
# pointer absent -- because the lifecycle suite did not run, or did not get a
# verified build -- the path below does not exist and WE's `$haveSnap`
# assertion fails, which is the honest outcome.
# ===== CYCLE 25, PRIORITY 1 requirements 7, 9, 11 and 12 =================
#
# THE DEFECT THIS REPLACES. What stood here read the pointer, tested
# `Test-Path -LiteralPath $nlp.exe -PathType Leaf`, and accepted it. It read
# none of exeSha256, sourceDigest, exeBytes or writtenUtc, although the
# producer wrote all four. An independent reviewer demonstrated the
# consequence with a pointer whose digest was sixty-four zeros, whose source
# fingerprint was sixty-four ones, whose size was 999, whose timestamp was in
# the year 2000, and whose executable was a thirty-byte TEXT FILE. It was
# accepted and handed downstream as -SnapshotBuild.
#
# EXISTENCE WAS THE ENTIRE CHECK, so no value in the record could have failed
# it, and the record might as well not have been written.
#
# WHAT HAPPENS NOW. The pointer is validated by the same module that
# published it -- every field, against this run's identity and this run's
# source, with the executable RE-DIGESTED at this moment rather than trusted
# from the record. Validation happens HERE, immediately before the suite that
# uses the binary is launched, because the value of the check decays with
# every millisecond between it and the launch.
#
# AND A FAILURE IS A BLOCK, NOT A DEGRADATION. If provenance cannot be
# established the dependent suite is told so explicitly and its snapshot-build
# assertions do not run. They are not passes and they are not failures of the
# code under test; a stale artefact must never be able to contribute a passing
# assertion.
$nlPointer = Join-Path (Join-Path $env:LOCALAPPDATA 'Veltris') 'nlb-current.json'
$snapshotBuildExe = ''
$snapshotBuildWhy = ''
# CYCLE 26, PRIORITY 1: the explicit unavailable state, initialised beside
# the others so it is never read undefined. Empty means "provenance was
# established"; any other value is the reason it was not, and the
# dependent suite BLOCKS on it rather than testing a file it found.
$snapshotBuildBlocked = ''

# ===== CYCLE 27, PRIORITY 1: THE FINGERPRINT IS MANDATORY ==============
#
# WHAT STOOD HERE AND WHY IT WAS FAIL-OPEN. The expectation began as
# `@{ runId = $script:RunId }` and the source digest was ADDED TO IT only
# when the fingerprint run succeeded:
#
#     if ($srcJson -and $srcJson.ok -eq $true -and $srcJson.sourceTreeDigest) {
#         $nlExpect['sourceTreeDigest'] = $srcJson.sourceTreeDigest
#     }
#
# There was no else. A failed, unparseable, empty or absent fingerprint
# therefore produced a SMALLER EXPECTATION, the consumer skipped the check it
# was never asked to make, and both halves agreed that nothing was wrong.
#
# Cycle 27 reproduced it on the frozen source: expectation {runId} alone
# returned ok:true on a pointer whose source digest was 1111...1111 and whose
# artefact was a 26-byte text file. Supplying the one real digest took the
# same fixture to REJECTED. One field was the entire difference.
#
# AND A THIRD DEFECT, FOUND WHILE BUILDING THE TEST FOR THE SECOND. The
# fingerprint CLI returned ok:true with sourceFileCount 0 and the SHA-256 of
# the empty string for a src/ containing no source files. That digest would
# have been adopted here as this run's expectation. Both sides would have
# agreed about a source neither had read. The CLI now refuses it; this block
# refuses it a second time, because a consumer that trusts its producer to
# have checked is the shape of every defect in this family.
#
# SO THERE IS NO SMALLER EXPECTATION TO FALL BACK TO. Either a complete one
# is built, or provenance is UNAVAILABLE and the dependent suite is told.
$nlExpect = $null
$fpBlocked = ''
if ($SnapshotDir -eq '') {
    $fpBlocked = 'no snapshot source directory was supplied to this run, so no source fingerprint exists and no artefact can be bound to a source'
} else {
    # Bind the pointer to the source this run was pointed at, not merely to
    # some source. Derived through the same module so the two fingerprints are
    # computed one way and cannot disagree over method.
    $srcSpec = @{ mode = 'sourcedigest'; crateDir = $SnapshotDir } | ConvertTo-Json -Compress
    $srcRun = Invoke-NodeSpec -Cli (Join-Path (Join-Path $Root 'tests') 'build-identity-cli.mjs') -Spec $srcSpec
    $srcOut = $srcRun.Out
    $srcJson = $null
    try { $srcJson = ($srcOut | Out-String) | ConvertFrom-Json } catch { }
    if ($null -eq $srcJson) {
        $fpBlocked = ("the source fingerprint produced no parseable JSON (exit {0}); provenance is UNAVAILABLE" -f $srcRun.Exit)
    } elseif ($srcJson.ok -ne $true) {
        $fpBlocked = ("the source fingerprint FAILED: {0}" -f [string]$srcJson.error)
    } elseif (-not ([string]$srcJson.sourceTreeDigest -match '^[0-9a-f]{64}$')) {
        $fpBlocked = ("the source fingerprint is not a SHA-256: '{0}'" -f [string]$srcJson.sourceTreeDigest)
    } elseif ([string]$srcJson.sourceTreeDigest -eq 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855') {
        $fpBlocked = 'the source fingerprint is the SHA-256 of nothing, so it identifies no source tree'
    } elseif (-not ($srcJson.PSObject.Properties.Name -contains 'sourceFileCount') -or [int]$srcJson.sourceFileCount -le 0) {
        $fpBlocked = ("the source fingerprint covers {0} files; a digest over no files binds an artefact to no source" -f [string]$srcJson.sourceFileCount)
    } else {
        # THE APPROVED PRIVATE ARTEFACT LOCATION, and the FORM of the build
        # directory inside it. The root alone is not enough and that is not a
        # detail: %LOCALAPPDATA%\Veltris is exactly where the independent
        # reviewer planted nlb-none\release\veltris-node.exe, twice. A
        # containment test against the root would accept it. The leaf form --
        # nlb- followed by sixteen hex digits, which is what
        # node-lifecycle.tests.ps1 creates from the source key -- does not.
        $nlExpect = @{
            runId            = $script:RunId
            sourceTreeDigest = $srcJson.sourceTreeDigest
            buildRoot        = (Join-Path $env:LOCALAPPDATA 'Veltris')
            buildDirLeaf     = '^nlb-[0-9a-f]{16}$'
        }
        Write-Host ("  source fingerprint    {0}  ({1} files)" -f $srcJson.sourceTreeDigest, $srcJson.sourceFileCount)
    }
}

$valJson = $null
if ($null -eq $nlExpect) {
    Write-Host '  BUILD PROVENANCE NOT ESTABLISHED -- the source fingerprint is a prerequisite.'
    Write-Host ("    reason: {0}" -f $fpBlocked)
} else {
    $valSpec = @{ mode = 'validate'; pointerPath = $nlPointer; expect = $nlExpect } | ConvertTo-Json -Compress -Depth 6
    $valRun = Invoke-NodeSpec -Cli (Join-Path (Join-Path $Root 'tests') 'build-identity-cli.mjs') -Spec $valSpec
    $valOut = $valRun.Out
    try { $valJson = ($valOut | Out-String) | ConvertFrom-Json } catch { }
}

if ($valJson -and $valJson.ok -eq $true) {
    $snapshotBuildExe = $valJson.record.exe
    Write-Host ("  build provenance VERIFIED: {0} fields checked against run {1}" -f $valJson.checked, $script:RunId)
    foreach ($l in $valJson.lines) { Write-Host ("    {0}" -f $l) }
} else {
    # REASONS, PLURAL, AND NEVER "System.Object[]". The validator returns the
    # reasons both as a list and pre-joined for exactly this line: PowerShell
    # 5.1 renders a string array as System.Object[] the moment it meets a
    # string operator, and Cycle 23 lost a build failure's cause that way.
    # CYCLE 27: the FINGERPRINT reason comes first. A run blocked before the
    # validator ever ran must not report "the validator produced no usable
    # JSON" -- that names the wrong step and sends the reader to the wrong
    # place. The validator was never asked.
    $snapshotBuildWhy =
        if ($fpBlocked)                        { [string]$fpBlocked }
        elseif ($valJson -and $valJson.reasonText) { [string]$valJson.reasonText }
        elseif ($valJson -and $valJson.error)  { [string]$valJson.error }
        else { 'the build-pointer validator produced no usable JSON' }
    Write-Host '  BUILD PROVENANCE NOT ESTABLISHED.'
    Write-Host ("    state : {0}" -f $(if ($valJson) { $valJson.state } else { '(no report)' }))
    Write-Host ("    reason: {0}" -f $snapshotBuildWhy)
    # ===== WHAT THIS ACTUALLY DOES, CORRECTED 2026-12-09 =================
    #
    # THIS LINE USED TO CLAIM "the snapshot-build assertions will be BLOCKED,
    # not failed." THAT WAS FALSE, and this cycle's own regression printed the
    # proof two screens later: WE004 FAILED.
    #
    # The dependent suite asserts the binary's availability with Test-Id, and
    # Test-Id has exactly two outcomes. Handing it a path that cannot exist
    # produces a FAILED assertion in a suite called "Windows wallet
    # encryption", which tells a reader that wallet encryption is broken. It
    # is not. The binary to compare against was never built.
    #
    # Priority 5 requires the distinction between passed, failed, blocked and
    # not executed to be preserved. A block rendered as a failure destroys it,
    # and claiming otherwise in the transcript is worse than the mislabelling,
    # because it tells the reader not to look.
    #
    # SO THE CLAIM IS WITHDRAWN AND THE CONSEQUENCE IS NAMED INSTEAD. The one
    # correct fix -- a blocked state at the assertion level, the shape
    # `Write-NotExecuted` already has in node-lifecycle.tests.ps1 -- needs
    # Test-Id changed in every suite with this dependency, which this
    # directive does not authorize and which would ship unreviewed in the
    # cycle that wrote it. It is carried to Cycle 26 as a named defect.
    Write-Host '    CONSEQUENCE: WE004 ("a binary built from the approved SNAPSHOT tree is'
    Write-Host '    available to compare") WILL FAIL. That failure means THIS -- no verified'
    Write-Host '    current build existed to compare against -- and does NOT mean the wallet'
    Write-Host '    encryption behaviour under test is broken. The suite has no blocked state'
    Write-Host '    at the assertion level; that is an OPEN REPORTING DEFECT, not a result.'
    Write-Host '    Every other assertion in that suite is unaffected and is a real result.'
    # ===== CYCLE 26, PRIORITY 1: NO PATH IS SUPPLIED AT ALL ==============
    #
    # WHAT STOOD HERE, and the comment that came with it:
    #
    #   # A path that cannot exist, so the dependent suite compares against
    #   # nothing rather than against something it was not handed on purpose.
    #   $snapshotBuildExe = Join-Path (Join-Path $env:LOCALAPPDATA 'Veltris') \
    #                       'nlb-none\release\veltris-node.exe'
    #
    # "A PATH THAT CANNOT EXIST" WAS SIMPLY FALSE. Nothing reserves
    # %LOCALAPPDATA%\Veltris\nlb-none\, the independent review created that
    # directory and put 44 bytes of text in it, and the dependent suite --
    # which gates on `Test-Path -PathType Leaf` and nothing else -- reported
    #
    #     PASS  WE004  a binary built from the approved SNAPSHOT tree is
    #                  available to compare  [298e76168838179c]
    #
    # printing the digest OF THE PLANTED FILE, added it to the binaries under
    # test, and then tried to EXECUTE it. Reproduced in full in
    # evidence/251-P1-fail-open-reproduced.txt.
    #
    # A SENTINEL MUST NOT BE A PATH. That is the whole lesson: a path is a
    # name in a namespace anyone can write to, so it can never carry the
    # meaning "there is nothing here". The absence is now represented by
    # supplying NO PATH -- the empty string, which Test-Path can never
    # satisfy -- and by passing the REASON as its own argument, so the
    # dependent suite knows the difference between "not handed a binary" and
    # "handed a binary that could not be verified", and can block rather than
    # guess.
    $snapshotBuildExe = ''
    $snapshotBuildBlocked = $snapshotBuildWhy
}
Invoke-Suite -Name 'Windows wallet encryption (three binaries, disposable wallets)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path (Join-Path $Root 'tests') 'wallet-encryption.tests.ps1'),
    '-SignedExe', $ReleaseExe,
    '-SnapshotBuild', $snapshotBuildExe,
    '-SnapshotBuildUnavailable', $snapshotBuildBlocked,
    '-Commit2Build', (Join-Path $env:TEMP 'veltris-c7-commit2-build-R\x86_64-pc-windows-msvc\release\veltris-node.exe'),
    '-Commit2Source', $ReleaseSourceDir) `
    -TimeoutMs 2400000
# THE ECONOMIC-NODE RPC INTEGRATION CANDIDATE, over a real socket. The guard,
# a per-caller rate limit, a body cap, and the method-class policy in front of
# the APPROVED handle_body. IRPC1xx re-measures the gap against the UNGUARDED
# approved server in the same run, so the difference is measured rather than
# asserted. Builds rpcserve itself if needed.
Invoke-Suite -Name 'Economic RPC integration candidate (guard, policy, limits)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'integrated-rpc.test.mjs')) `
    -WorkingDirectory $Root -TimeoutMs 2400000
# EXTERNAL MINING OF THE ECONOMIC CHAIN. A separate process takes a template
# over JSON-RPC, searches the nonce space, and submits a block that
# connect_block accepts. Also the batched (CUDA) path: the batch function does
# NOT fall back to the CPU, so a build without the cuda cfg refuses it, and
# the suite asserts whichever of the two is true of the build it finds --
# never six empty greens for a binary that cannot reach a GPU.
Invoke-Suite -Name 'External economic mining (template, nonce search, submit)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'econ-mining.test.mjs')) `
    -WorkingDirectory $Root -TimeoutMs 2400000
# BUILD PROVENANCE, by mutation. The comparison tool classifies every
# differing byte as a link-time artefact or as unexplained. This suite mutates
# ONE byte at a time in each region and asserts the verdict that must follow,
# then runs the two real comparisons: the preserved release source
# ESTABLISHES the signed binary, and the upstream snapshot built with the
# identical recipe is REFUSED.
Invoke-Suite -Name 'Build provenance comparison (mutation-proven verdict)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'build-provenance.test.mjs')) `
    -WorkingDirectory $Root -TimeoutMs 1200000
# THE MAINNET INVENTORY AND THE CANDIDATE-GENESIS VERIFIER. Mainnet cannot be
# started: two launch values are Unset and there are no seeds. Of the four
# empty slots only TWO are decisions -- the timestamp and the seed list -- and
# the ceremony module REFUSES the mainnet profile, so nothing approved
# verifies a mainnet ceremony result or enforces its first-nonce rule. Selects
# nothing: every timestamp it uses is deliberately absurd.
Invoke-Suite -Name 'Mainnet inventory and candidate-genesis verifier' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'mainnet-genesis.test.mjs')) `
    -WorkingDirectory $Root -TimeoutMs 1200000
Invoke-Suite -Name 'Regression runner argument encoding (native argv)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\argument-encoding.tests.ps1'),
    '-ArgvLib', (Join-Path $Root 'VeltrisArgv.ps1'),
    '-RunnerPath', (Join-Path $Root 'Invoke-VeltrisRegression.ps1')) `
    -TimeoutMs 1200000
Invoke-Suite -Name 'Payment calculator (fees and amounts, offline)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\txview.tests.ps1'),
    '-ComponentPath', (Join-Path $cand 'components\VeltrisTxView.ps1'))
Invoke-Suite -Name 'Distribution candidate and its verifier' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\distribution.tests.ps1'),
    '-BuilderPath', (Join-Path $Root 'New-VeltrisDistribution.ps1'),
    '-LauncherCandidate', $cand)

# ===========================================================================
# CYCLE 12 (2026-12-02). One suite: the dependency closure.
#
# The expensive half of phase E -- a cold build from an extraction with no
# siblings -- is run at freeze time and its log is the evidence. This is the
# fast invariant whose violation caused the problem, checked every run: no
# path dependency may resolve outside the package, and the vendored copy of
# the approved snapshot must still be the approved snapshot by digest.
# ===========================================================================
Invoke-Suite -Name 'Dependency closure (the package builds from the package)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\dependency-closure.tests.ps1'),
    '-Candidate', $Root)

# ===========================================================================
# CYCLE 8 (2026-12-01). Four suites.
#
# CYCLE-8 COUNTER PATTERN. All four print `assertions: N` / `failed: N`; the
# default CountPattern here is `unique test ids : N`, which the Snap suites
# use. Registered WITHOUT it, two of these came back `Unreadable` with 0
# assertions -- which the runner correctly treats as broken, because a suite
# that established nothing is not a suite that passed. Named explicitly.
# ===========================================================================
#
# THE LAUNCHER WALLET POLICY, AND THE RETRACTION OF CYCLE-7 A-2. That
# finding said the launcher is why a participant gets a plaintext wallet. It
# is not: every `init` the package can build passes
# `--wallet-encryption passphrase`, four separate guards refuse anything
# else, a real console is required, standard input is never redirected, and
# CREDENTIALS_DIRECTORY is removed from the client. Every positive assertion
# here has a planted negative twin, because a rule that cannot fail is not
# evidence. It also answers the last Priority-B requirement in the strong
# form: `NodeConfig` has no rpc_enabled and no rpc_port field, so there is
# nothing for a launcher to switch on.
#
# AND, STRONGER, measured on the SIGNED RELEASE BINARY itself: not one
# econ_rpc method name is in it. The linker eliminated the whole JSON-RPC
# method table because nothing in the binary calls it -- so the listener is
# not "off by configuration", the code is not there. `health` and `metrics`
# ARE present and are the control, without which "no match" would be
# indistinguishable from a broken search.
Invoke-Suite -Name 'Launcher wallet policy and RPC surface (package-level)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\launcher-wallet-policy.tests.ps1'),
    '-CandidateDir', $cand,
    '-ClientSourceDir', (Join-Path $Root 'client-source-candidate'),
    '-NodeExe', $ReleaseExe) `
    -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 600000
# THE WALLET MIGRATION, ON TWO BINARIES. `wallet encrypt` and
# `wallet decrypt` were `cfg(not(unix))` stubs refusing on Windows because
# "this build has none on Windows (OPEN-6)" -- false in that same binary,
# which reads the systemd credential through a reader with no platform gate.
# The released binary refuses both; the candidate performs both and carries
# the address through a plaintext -> encrypted -> plaintext round trip
# unchanged. Every data directory is disposable; the real Gate C wallet is
# never named.
Invoke-Suite -Name 'Windows wallet migration (encrypt and decrypt, two binaries)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\wallet-migration.tests.ps1'),
    '-ReleaseExe', $ReleaseExe,
    '-ClientSourceDir', (Join-Path $Root 'client-source-candidate')) `
    -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 2400000
# THE RPC BINDING, VERIFIED RATHER THAN DECLARED. The harness used to check
# the REQUESTED address with a string prefix; now the BOUND address is read
# back from the socket and the port is probed on this host's own routable
# address. It also measures the shutdown: `tiny_http`'s Drop pokes its
# accept thread and returns WITHOUT JOINING IT, so a single sample taken
# straight after the drop printed `listener-released false`. The bounded
# poll reports the real delay, measured at roughly 150 ms.
Invoke-Suite -Name 'RPC local binding, ownership and shutdown (probed)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'rpc-binding.test.mjs')) `
    -WorkingDirectory $Root -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 1200000
# THE MINER CONTROL BEHAVIOURS. The proof-of-work parameters consumed and
# cross-checked; the GPU decision made once at startup by TRYING it, with
# refusal as the default, because a miner that quietly drops to a CPU while
# its operator believes a GPU farm is running is the worst outcome
# available; duplicate submission measured rather than assumed; and a stop
# file that ends a run between blocks. This suite found three defects in
# that code, including `--resubmit` doing nothing on the path almost every
# run takes, because the two submit blocks were two implementations.
Invoke-Suite -Name 'Economic miner control (pow params, GPU policy, duplicates)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'miner-control.test.mjs')) `
    -WorkingDirectory $Root -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 2400000

# ===========================================================================
# CYCLE 9 (2026-12-01). TWO new suites, and one extended in place.
#
# The count went 36 -> 38, not 39. The forged-metadata work extends the
# EXISTING build-provenance suite (31 assertions -> 50) rather than adding a
# registration, and counting it as new made ExpectedSuites disagree with the
# number of Invoke-Suite calls by one. The registration guard would have
# refused the run for it, which is what it is for.
# ===========================================================================
#
# Each one exists because a claimed defect turned out to be REAL and was
# reproduced before it was fixed. The counter pattern is named explicitly:
# the runner default is `unique test ids : N` and these print
# `assertions: N`, which cost cycle 8 two whole runs.
#
# THE TRANSPORT BOUNDARY, attacked over a real socket. tiny_http charges the
# client-declared Content-Length on cleanup -- 1,433 MiB measured for a
# request whose body was never sent -- and has no absolute read deadline, so
# headers plus silence held a worker for the full seven seconds the test
# waited. Both attacks run against BOTH transports in the same run, so the
# difference is measured rather than asserted, and the vulnerable mode is
# kept for exactly that reason.
Invoke-Suite -Name 'RPC transport safety (oversize, stalled, malformed, cross-origin)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'transport-safety.test.mjs')) `
    -WorkingDirectory $Root -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 2400000
# BUILD IDENTITY. Codex showed a stale executable could bypass compilation,
# and cycle 8 walked into it: a helper returned early when the file existed,
# tested a binary built before the change, and reported three failures
# against a server whose source plainly contained the lines it called
# missing. BI3xx breaks a COPY of the crate, shows the stale executable is
# still on disk with an unchanged mtime, and shows the helper refusing rather
# than handing it back. BI4xx sweeps the suites for the pattern -- and found
# two cycle-7 suites that still had it.
Invoke-Suite -Name 'Build identity (no stale binary can be tested)' -Exe 'node' `
    -Arguments @((Join-Path (Join-Path $Root 'tests') 'build-identity.test.mjs')) `
    -WorkingDirectory $Root -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 2400000
# THE COMPARATOR, ATTACKED WITH FORGED METADATA. Cycle 7 Codex demonstrated
# that forged debug metadata could conceal changes to .text, and cycle 9
# reproduced it: 20 bytes of executable code changed, all 20 credited to the
# CodeView record, verdict PROVENANCE ESTABLISHED. BP5xx is that exploit and
# six more malformed-metadata shapes, with the honest 04b4f60 comparison kept
# as the control so the fix cannot have been "refuse everything".
#
# This is the same suite as cycle 7, extended: 31 assertions -> 50.

# ===========================================================================
# CYCLE 10 (2026-12-01). TWO new suites.
# ===========================================================================
#
# THE FEATURE CONFIGURATIONS A PARTICIPANT CAN BUILD. The crate did not
# compile with DEFAULT features at all: `Node::peer_target_from` takes
# `Option<&TorSettings>` and gates every USE of it behind `experimental-ap1`,
# but a parameter's TYPE cannot be gated away, so a plain `cargo build` died
# on "cannot find type TorSettings ... found an item that was configured out".
# That reads as broken source rather than as a missing flag, and it is the
# first thing anyone who clones the source does. Nothing in this regression
# had ever built the crate that way.
# CYCLE 11. THE CLIENT CRATE'S OWN LIBRARY SUITE, NOW MANDATORY.
#
# THIS RUNNER DID NOT RUN IT. Before 2026-12-02 it declared 40 suites and
# 3,556 assertions, and its only two `cargo test` invocations targeted
# tw-veltris. The client crate was covered indirectly -- three rust-oracle
# binaries calling its public API, and the built veltris-node.exe driven by
# the PowerShell and JavaScript suites -- which is real coverage and is not
# the same thing as the crate's own ~1,790 tests.
#
# Nearly every Rust change of the last two cycles lives in those tests: the
# Windows owner-only DACL work and its negative twin, the data-directory lock
# race, the migration fault injection, the wallet-store round trips, the
# transaction-confirmation protocol and the difficulty fields. Each was run
# and reported by a separate command because the author chose to; a future
# cycle could regress any of it while this runner still said 0 failed.
#
# The wrapper refuses an OMITTED, FAILED or UNREADABLE suite and reports
# executed, passed, failed and ignored separately -- one number cannot say
# that nothing failed AND nothing was skipped AND enough ran. It also refuses
# a GROWN IGNORE LIST, because marking a test ignored is the easiest way to
# silence a failure.
#
# It has its OWN CARGO_TARGET_DIR: two cargo invocations sharing one target
# directory collide with LNK1104 on this host.
Invoke-Suite -Name 'Rust library suite, economic client (mandatory)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\rust-library.tests.ps1'),
    '-ClientSourceDir', (Join-Path $Root 'client-source-candidate')) `
    -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 2700000

# ===== CYCLE 27, PRIORITY 4 =====
#
# THE REPORTING PATH IS ITSELF A SUITE NOW. Cycle 26 found two defects in how
# this runner reports a suite's outcome, and recorded one of them as DORMANT
# rather than fixed -- because nothing exercised it. A reporting path that
# acceptance never drives is exactly how a defect stays dormant for a cycle.
#
# So the classification runs on every acceptance run, and the Blocked state is
# driven by a REAL cargo build failure that the suite builds itself. Before
# this, Blocked and NotExecuted had never been observed to fire at all.
Invoke-Suite -Name 'Suite-outcome classification, incl. a real build failure' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\suite-state.tests.ps1')) `
    -CountPattern 'unique test ids *: *([0-9]+)' -TimeoutMs 600000
# CYCLE 11. WALLET RECOVERY IS THE BACKUP, AND NOTHING CHECKED THE BACKUP.
#
# A Veltris wallet has no HD derivation, no seed phrase and no recovery code:
# the key is 32 random bytes in one file and the file is the only copy. The
# participant documentation states the right test -- "a DIFFERENT folder
# giving the same address" -- as a manual procedure, so `wallet verify-backup`
# mechanises it, and this suite drives the real binary with disposable wallets
# only.
#
# Every positive assertion has a negative twin, because a checker that cannot
# fail manufactures confidence: a one-byte change, a truncation, a wrong
# passphrase and a DIFFERENT wallet must each be distinguished from a good
# backup. WB5xx is that set.
Invoke-Suite -Name 'Wallet backup verification (disposable wallets only)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path $Root 'tests\wallet-backup.tests.ps1'),
    '-ClientSourceDir', (Join-Path $Root 'client-source-candidate')) `
    -CountPattern 'assertions *: *([0-9]+)' -TimeoutMs 1800000
Invoke-Suite -Name 'Feature configurations (default and the release set)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path (Join-Path $Root 'tests') 'feature-matrix.tests.ps1')) `
    -TimeoutMs 2400000
#
# THE DATA-DIRECTORY LOCK RACE, which is what NL601-NL606 actually was. Every
# process that opens the chain takes one exclusive kernel lock, INCLUDING the
# read-only ones: `status` on a directory with no running node opens the chain
# itself and holds that lock while it loads the stores. `status` decides which
# of its two paths to take by probing a DIFFERENT lock -- the wallet's -- and a
# starting node takes the chain lock first and the wallet lock last. So a
# `status` in flight could stop a node starting, and a `status` issued at a
# starting node failed and told the operator to stop it.
#
# Reproduced deterministically here by holding the lock from PowerShell with
# FILE_SHARE_NONE, which is the same OS mechanism the node uses -- so the
# defect is MEASURED on the approved binary and the fix is MEASURED on the
# candidate, side by side in one run, rather than waited for.
#
# LR1xx asserts the defect IS STILL PRESENT in the approved binary, because
# the fix is in client-source-candidate and the signed release is untouched.
# The day the candidate is promoted, LR1xx fails and says exactly why.
Invoke-Suite -Name 'Data-directory lock race (approved vs candidate binary)' -Exe $ps `
    -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
    (Join-Path (Join-Path $Root 'tests') 'node-lock-race.tests.ps1'),
    '-SnapshotDir', $SnapshotDir) `
    -TimeoutMs 2400000

# --- 4. the slow one: the launcher driven through its own entry point ----
# Around twenty minutes, because every one of its ~45 launcher starts compiles
# six native types. It is the suite that matters most and the one most likely
# to be skipped for time, so skipping it is explicit and reported.
if ($SkipSlow) {
    Write-Host ''
    Write-Host '--- Launcher menu, end to end through the real entry point ---'
    Write-Host '  SKIPPED by -SkipSlow. This is the suite that proves the menu is'
    Write-Host '  reachable at all; a run without it is not a full regression.'
    [void]$script:Results.Add([pscustomobject]@{
            Name = 'Launcher menu end to end'; State = 'Skipped'; Ids = 0; Failed = 0
            Reason = '-SkipSlow was passed'
        })
} else {
    Invoke-Suite -Name 'Launcher menu, end to end through the real entry point' -Exe $ps `
        -Arguments @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $Root 'tests\menu-e2e.ps1'), '-CandidateDir', $cand) `
        -TimeoutMs 2400000
    # CHANGED TWICE on 2026-11-30, and the second change is the correction.
    #
    # It was 3,000,000 ms (fifty minutes). That looked like a place for a hang
    # to hide -- when this suite deadlocked on a sequential ReadToEnd pair it
    # sat inside its own timeout and the run merely looked slow -- so it was
    # lowered to 1,200,000 (twenty minutes) on the belief that the suite takes
    # about twelve.
    #
    # IT DOES NOT. Measured across two completed runs: 1,524.6 s and 1,635.8 s
    # -- twenty-five to twenty-seven minutes. The "about twelve" came from
    # extrapolating a partial standalone run, which is exactly the kind of
    # guess this cycle kept being punished for. Twenty minutes then produced a
    # TimedOut on a suite that was working, and cost a whole run.
    #
    # 2,400,000 (forty minutes) is about 1.5x the measured maximum: enough
    # margin for a loaded machine, and still a reported timeout rather than an
    # endless wait. The suite launches the real launcher roughly ninety times;
    # that is why it is the slowest thing here.
}

# --- the total -----------------------------------------------------------
$totalIds = 0
$totalFailed = 0
$skipped = 0
$broken = 0
foreach ($r in @($script:Results.ToArray())) {
    $totalIds += [int]$r.Ids
    $totalFailed += [int]$r.Failed
    if ($r.State -eq 'Skipped') { $skipped++ }
    # ZeroAssertions counts as broken. A suite that established nothing is
    # not a suite that passed, and the exit code must say so.
    if ($r.State -eq 'Failed' -or $r.State -eq 'Unreadable' -or
        $r.State -eq 'Blocked' -or $r.State -eq 'NotExecuted' -or
        $r.State -eq 'TimedOut' -or $r.State -eq 'ZeroAssertions') { $broken++ }
}

Write-Host ''
Write-Host '==========================================================='
Write-Host ' RESULTS'
Write-Host '==========================================================='
Write-Host ('{0,-56} {1,-11} {2,6} {3,6}' -f 'suite', 'state', 'ids', 'failed')
foreach ($r in @($script:Results.ToArray())) {
    Write-Host ('{0,-56} {1,-11} {2,6} {3,6}' -f $r.Name, $r.State, $r.Ids, $r.Failed)
}
Write-Host ''
# THE REGISTRATION CHECK, BEFORE THE TOTALS MEAN ANYTHING.
#
# $script:Results holds one row per suite that was ENTERED. A suite whose
# arguments could not be built is not in it, and no count derived from it can
# say so. This compares against the number declared at the top of this file.
$registered = $script:Results.Count
if ($registered -ne $script:ExpectedSuites) {
    Write-Host ''
    Write-Host '  ####################################################################'
    Write-Host '  #  THIS RUN IS NOT A REGRESSION.                                   #'
    Write-Host '  ####################################################################'
    Write-Host ''
    Write-Host ('  This file declares ' + $script:ExpectedSuites + ' suites and only ' + $registered + ' registered.')
    Write-Host ''
    Write-Host '  A suite missing from the table did NOT fail -- it never started, so'
    Write-Host '  it is not in the results at all and every total below is over the'
    Write-Host '  wrong set. The usual cause is an argument that could not be built:'
    Write-Host '  a non-terminating error leaves the value $null and Invoke-Suite is'
    Write-Host '  never entered. Scroll up for the first error in this transcript.'
    Write-Host ''
    Write-Host '  If a suite was deliberately removed, change $script:ExpectedSuites.'
    Write-Host ''
    $script:NotARegression = $true
}
Write-Host ('  suites run        : ' + ($script:Results.Count - $skipped) + ' of ' + $script:Results.Count)
Write-Host ('  skipped           : ' + $skipped)
Write-Host ('  assertions THIS RUN: ' + $totalIds)
Write-Host ('  failed            : ' + $totalFailed)
Write-Host ''
Write-Host '  This total is THIS RUN only. Earlier cycles reported 647 and then 733;'
Write-Host '  those figures include the codec, payout and Rust/PowerShell suites that'
Write-Host '  this runner RUNS AGAIN, so adding them would double-count. They are'
Write-Host '  history, not addends.'
Write-Host ''

if ($script:NotARegression) {
    Write-Host '  VERDICT: REFUSED -- fewer suites registered than this file declares.'
    Write-Host ''
}
if ($OutFile -ne '') {
    # THE -f EXPRESSION IS PARENTHESISED, AND IT HAS TO BE.
    #
    # `$list.Add('{0} {1}' -f $a, $b)` does NOT format and add one string: the
    # commas bind to the METHOD CALL, so Add() is handed three arguments, no
    # overload matches, and under $ErrorActionPreference = 'Continue' the row
    # is silently dropped. The first version of this file wrote a summary whose
    # table was entirely blank while the totals underneath were correct.
    $lines = New-Object System.Collections.Generic.List[string]
    [void]$lines.Add('VELTRIS CONSOLIDATED REGRESSION -- ' + [datetime]::UtcNow.ToString('yyyy-MM-dd HH:mm:ssZ'))
    [void]$lines.Add('')
    [void]$lines.Add(('{0,-56} {1,-11} {2,6} {3,6}' -f 'suite', 'state', 'ids', 'failed'))
    foreach ($r in @($script:Results.ToArray())) {
        [void]$lines.Add(('{0,-56} {1,-11} {2,6} {3,6}' -f $r.Name, $r.State, $r.Ids, $r.Failed))
    }
    [void]$lines.Add('')
    [void]$lines.Add('assertions THIS RUN : ' + $totalIds)
    [void]$lines.Add('failed              : ' + $totalFailed)
    [void]$lines.Add('skipped suites      : ' + $skipped)
    [void]$lines.Add('broken suites       : ' + $broken + '  (Failed, Blocked, NotExecuted, Unreadable, TimedOut or ZeroAssertions)')
    [void]$lines.Add('')
    [void]$lines.Add('Per-suite transcripts, in ' + $script:EvidenceDir + ':')
    foreach ($r in @($script:Results.ToArray())) {
        if ([string]$r.Transcript -ne '') {
            [void]$lines.Add(('  {0,-56} {1}' -f $r.Name, $r.Transcript))
        }
    }
    [System.IO.File]::WriteAllLines($OutFile, $lines.ToArray())
}

# ---------------------------------------------------------------------------
# THE HISTORY IS APPENDED, NEVER OVERWRITTEN
#
# -OutFile writes one run's summary to a path the caller chooses, and a second
# run to the same path replaces it. That is how the evidence for a failure
# vanishes: someone re-runs to see whether it was flaky, and the failing run's
# record is gone. This file only ever grows.
# ---------------------------------------------------------------------------
$histPath = Join-Path $script:EvidenceDir 'regression-history.txt'
$hist = New-Object System.Collections.Generic.List[string]
[void]$hist.Add('=== RUN ' + $script:RunStamp + ' ===')
[void]$hist.Add(('  root            : {0}' -f $Root))
[void]$hist.Add(('  assertions      : {0}' -f $totalIds))
[void]$hist.Add(('  failed          : {0}' -f $totalFailed))
[void]$hist.Add(('  skipped suites  : {0}' -f $skipped))
[void]$hist.Add(('  broken suites   : {0}' -f $broken))
# SOURCE IDENTITY. A result that does not say what it was measuring cannot be
# compared with another run. These are the artifacts the suites judge.
foreach ($art in @(
    @('integrated-candidate\LAUNCHER-MANIFEST.json', 'launcher manifest'),
    @('integrated-candidate\components\SET-MANIFEST.json', 'component set manifest'),
    @('integrated-candidate\policy\accepted-pins.json', 'component pins'),
    @('integrated-candidate\policy\accepted-policy-pins.json', 'policy pins'),
    @('integrated-candidate\policy\release-policy.json', 'release policy'),
    @('rust-oracle\chain-ids.tsv', 'chain-id table'),
    @('rust-oracle\coin-meta.tsv', 'coin and network metadata'),
    @('rust-oracle\signed-tx-vectors.tsv', 'signed tx vectors')
)) {
    [void]$hist.Add(('  {0,-24}: {1}' -f $art[1], (Get-FileDigest -Path (Join-Path $Root $art[0]))))
}
# AND THE PACKAGE IDENTITY of the candidate these suites judged. One line, and
# it makes a run record say WHICH package it is about rather than only which
# of its files were what. Computed by the tool, not by this script: a third
# implementation of that definition is the last thing this needs.
# A failure here is recorded as a failure to compute, never skipped silently.
$pidTool = Join-Path $Root 'Get-VeltrisPackageIdentity.ps1'
$pidLine = '(Get-VeltrisPackageIdentity.ps1 is not beside this script)'
if (Test-Path -LiteralPath $pidTool -PathType Leaf) {
    $pidOut = ''
    try {
        $pidOut = & $ps '-NoProfile' '-NonInteractive' '-ExecutionPolicy' 'Bypass' '-File' $pidTool `
                    '-CandidateDir' $cand 2>&1 | Out-String
    } catch { $pidOut = '' }
    $pidM = [regex]::Match([string]$pidOut, '(?m)^identity: ([0-9a-f]{64})\s*$')
    $pidLine = $(if ($pidM.Success) { $pidM.Groups[1].Value } else { 'COULD NOT BE COMPUTED' })
}
[void]$hist.Add(('  {0,-24}: {1}' -f 'package identity', $pidLine))
foreach ($r in @($script:Results.ToArray())) {
    [void]$hist.Add(('  {0,-52} {1,-14} ids={2,-5} failed={3,-3} {4}' -f `
        $r.Name, $r.State, $r.Ids, $r.Failed, [string]$r.Transcript))
    if ([string]$r.Reason -ne '') { [void]$hist.Add(('      reason: ' + $r.Reason)) }
}
[void]$hist.Add('')
# Append. The file keeps every run, including every failure.
[System.IO.File]::AppendAllLines($histPath, [string[]]$hist.ToArray(), (New-Object System.Text.UTF8Encoding($false)))
Write-Host ('  history appended  : ' + $histPath)
Write-Host ('  transcripts       : ' + $script:EvidenceDir + '\' + $script:RunStamp + '-*.txt')
Write-Host ''

# A RUN WITH A MISSING SUITE IS NOT A CLEAN RUN, WHATEVER ELSE PASSED.
# Checked FIRST, before the failure and skip rules: a run that did not even
# register every suite cannot be described by either of them.
if ($script:NotARegression) { exit 3 }
if ($totalFailed -gt 0 -or $broken -gt 0) { exit 1 }
if ($skipped -gt 0) { exit 2 }   # ran clean, but not complete
exit 0
