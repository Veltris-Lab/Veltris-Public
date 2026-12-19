# ===========================================================================
# rust-library.tests.ps1 -- the economic client's OWN Rust library suite, as a
# mandatory part of the release gate.
#
# WHY THIS SUITE EXISTS, AND IT IS NOT A NICETY.
#
# Until 2026-12-02 the consolidated regression declared 40 suites and
# 3,556 assertions and DID NOT RUN THE CLIENT CRATE'S OWN TESTS AT ALL. Its
# only two `cargo test` invocations target tw-veltris, the Wallet Core
# candidate. The client crate was exercised indirectly -- three rust-oracle
# binaries calling its public API, and the built veltris-node.exe driven by
# the PowerShell and JavaScript suites -- which is real coverage and is not
# the same thing.
#
# Nearly every Rust change of the last two cycles lives in those library
# tests: the Windows owner-only DACL work and its negative twin, the
# data-directory lock race, the migration fault injection that drives EVERY
# fault point, the wallet-store round trips, the transaction-confirmation
# query protocol and the difficulty fields. All of it was run and reported --
# by a separate command, because the author chose to run it. A future cycle
# could regress any of it and "40 of 40, 0 failed" would still be true.
#
# WHAT THIS SUITE REFUSES. An omitted suite, a failed suite, and an
# UNREADABLE one. The third matters most: a run whose result line cannot be
# parsed has established nothing, and a gate that treats "I could not tell"
# as "fine" is worse than no gate. Each of the four counts -- executed,
# passed, failed, ignored -- is reported separately rather than folded into
# one number.
#
# AND IT REFUSES A GROWN IGNORE LIST. Five tests are ignored, each with a
# stated reason. Marking a test ignored is the easiest way to silence a
# failure, so the count is pinned: if it grows, this suite fails and names the
# number. That is a guard against a remedy nobody should reach for.
#
# IT WENT FROM THREE TO FOUR IN CYCLE 18, AND THE GATE CAUGHT IT. The cycle-18
# run reported "4 ignored, expected at most 3" and FAILED RL107 while every
# Rust test passed -- which is the guard working, not a nuisance. The fourth
# is `w140_child_stops_at_the_commit_boundary`, and it is ignored for the same
# reason `path_b_owned_node_child` is: it is not a test, it is the CHILD HALF
# of one. It stages a wallet temporary, stops at the commit boundary and waits
# to be killed; its parent (W140/W141) launches it by exact name with
# `--ignored --exact` and kills it with TerminateProcess. Run on its own it
# would never return. Nothing was silenced: W140, W141 and W142 all run in
# this gate and all pass.
#
# The count is raised here, deliberately, in the change that added the ignore
# -- which is what the RL107 failure message asks for.
#
# IT WENT FROM FOUR TO FIVE IN CYCLE 21, AND THE GATE CAUGHT IT AGAIN. The
# cycle-21 integrated regression reported "5 ignored, expected at most 4" and
# FAILED RL107 while the suite itself was clean -- cargo exit 0, 1965 passed,
# 0 failed, 862s. That one assertion was the ONLY failure in 3,729 across all
# 43 suites, and it was the guard doing exactly its job: cycle 21 added an
# ignore and did not declare it. Recorded in evidence/178.
#
# The fifth is `send_interruption_child`, and it is the CHILD HALF of the
# Priority-4 interruption fixture -- the same category as
# `path_b_owned_node_child` and `w140_child_stops_at_the_commit_boundary`.
# It reads VLTR_P4_DIR, VLTR_P4_PHASE, VLTR_P4_ID, VLTR_P4_TO, VLTR_P4_AMOUNT
# and VLTR_P4_OUT from its environment and `expect`s every one of them, so run
# on its own -- which is what this gate would do -- it panics on its first
# lines before it has tested anything. Its parents launch it by exact name
# with `--ignored --exact`, arm a crash point, and kill it at that boundary
# with TerminateProcess. Nothing was silenced: the P4 parent tests all run in
# this gate and their failures are real failures -- one of them, sq749, FAILED
# a cycle-21 acceptance run and is reported as UNRESOLVED rather than ignored.
# See evidence/173 and evidence/179.
#
# A SIXTH STILL FAILS THIS GATE. The bound is raised to exactly five; it was
# not widened to leave room.
# ===========================================================================

param(
    [string]$ClientSourceDir = '',
    [string]$ScratchRoot = '',
    [int]$ExpectedIgnored = 5,
    [int]$MinimumExecuted = 1500,
    # THREAD COUNT. 0 means cargo's default (one per logical core).
    #
    # A CAP WAS TRIED AND DID NOT HELP, and the attempt is recorded because
    # the reasoning behind it was wrong. The theory was that cargo's default
    # (16 threads here) exhausted the ephemeral TCP port range. Measured:
    # 16 threads peak 16,746 local ports of 16,384; FOUR threads peak 16,153
    # -- barely lower -- and a test still failed. Then the SERIAL run peaked
    # at 15,959, the same pressure, and passed every test. Same pressure,
    # opposite outcome. Port consumption is not the cause and the thread count
    # is not the lever, so no cap is imposed.
    [int]$TestThreads = 0,
    # TCP usage is RECORDED, NOT ASSERTED.
    #
    # An earlier version of this file FAILED the gate above 60% of the port
    # range. That assertion encoded a theory which has since been disproved by
    # the serial run above, and an assertion that encodes a disproved theory
    # fails honest runs for a reason nobody can act on. The numbers are still
    # collected and printed, because they are worth watching and because a
    # future investigation will want them -- but they do not decide the gate.
    [switch]$AssertPortHeadroom
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
if ($ClientSourceDir -eq '') { $ClientSourceDir = Join-Path $root 'client-source-candidate' }
$scratchWasGiven = ($ScratchRoot -ne '')
if ($ScratchRoot -eq '') { $ScratchRoot = $env:TEMP }
# ===== CYCLE 27: THE MANDATORY GATE'S BUILD CACHE LEAVES %TEMP% ============
# Windows temp cleanup deletes FILES by age without removing the directories
# that hold them. Cargo's fingerprint for a build script does not re-check
# that the files the script emitted still exist, so a swept cache makes rustc
# fail on `include!(concat!(env!("OUT_DIR"), "/private.rs"))` with no hint of
# why. That is exactly how the Cycle 27 Priority 7 acceptance run lost FM501
# and FM505, and Cycle 23 recorded the same sweep emptying nine of ten
# build-script out/ directories -- where it produced a FALSE PASS on a
# 16-hour-old binary rather than a failure.
# This is the MANDATORY gate, so it is the worst place to leave that exposure.
# $ScratchRoot still defaults to %TEMP% for throwaway TEXT files, which is
# what %TEMP% is for; only the cargo cache moves. An explicitly supplied
# -ScratchRoot is still honoured, so a caller can still direct the build.
if ($scratchWasGiven) {
    $buildDir = Join-Path $ScratchRoot 'veltris-rust-library-suite'
} else {
    $buildDir = Join-Path (Join-Path $env:LOCALAPPDATA 'Veltris') 'rustlib-suite-build'
}

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object 'System.Collections.Generic.HashSet[string]'

function Test-Id {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Detail = ''
    )
    if (-not $script:Ids.Add($Id)) { throw ("duplicate test id {0}" -f $Id) }
    if ($Ok) {
        $script:Pass++
        Write-Host ("  PASS  {0}  {1}{2}" -f $Id, $What, $(if ($Detail -ne '') { "  [$Detail]" } else { '' }))
    } else {
        $script:Fail++
        Write-Host ("  FAIL  {0}  {1}" -f $Id, $What)
        if ($Detail -ne '') { Write-Host ("          {0}" -f $Detail) }
    }
}

if (-not (Test-Path -LiteralPath $ClientSourceDir -PathType Container)) {
    Write-Host 'assertions: 1'
    Write-Host 'failed: 1'
    Write-Host ''
    Write-Host ("  FAIL  RL001  the client source is not there: {0}" -f $ClientSourceDir)
    exit 1
}

# NO `2>&1`, AND ErrorActionPreference LOWERED FOR THIS CALL ONLY. cargo
# writes progress to stderr, and in PowerShell 5.1 redirecting a native
# command's stderr wraps each line in an ErrorRecord which THROWS under
# 'Stop'. The output is captured by redirecting to a FILE instead, so the
# result line can be parsed without touching the stream Rust writes it on.
$out = Join-Path $ScratchRoot ("veltris-rustlib-" + [guid]::NewGuid().ToString('N').Substring(0, 10) + '.txt')
$env:CARGO_TARGET_DIR = $buildDir

# The dynamic port range, read from the OS rather than assumed, because the
# gate's headroom assertion is meaningless against a guessed denominator.
$script:PortStart = 49152
$script:PortCount = 16384
try {
    $dyn = & netsh int ipv4 show dynamicport tcp 2>$null | ForEach-Object { $_.ToString() }
    foreach ($l in $dyn) {
        if ($l -match 'Start Port\s*:\s*(\d+)') { $script:PortStart = [int]$matches[1] }
        if ($l -match 'Number of Ports\s*:\s*(\d+)') { $script:PortCount = [int]$matches[1] }
    }
} catch { }
$script:PortPeak = 0
$script:TimeWaitPeak = 0
$script:RowPeak = 0

# ---------------------------------------------------------------------------
# WHAT WAS TESTED, BOUND TO ITS SOURCE.
#
# A result with no identity is a result about an unknown tree. Each digest is
# printed so a transcript can be matched to the code that produced it, and
# Cargo.lock is included because `--locked` is what makes the dependency set
# the same set a reviewer would resolve.
# ---------------------------------------------------------------------------
function Get-Digest16 { param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return '(absent)' }
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}
$lockPath = Join-Path $ClientSourceDir 'Cargo.lock'
$tomlPath = Join-Path $ClientSourceDir 'Cargo.toml'
$srcFiles = @(Get-ChildItem -LiteralPath (Join-Path $ClientSourceDir 'src') -Recurse -File -Filter '*.rs' |
    Sort-Object FullName)
# One digest over every .rs file, so the whole tested tree has one identity.
$agg = New-Object System.Text.StringBuilder
foreach ($f in $srcFiles) { [void]$agg.Append((Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash) }
$aggBytes = [System.Text.Encoding]::ASCII.GetBytes($agg.ToString())
$sha = [System.Security.Cryptography.SHA256]::Create()
$srcDigest = ([BitConverter]::ToString($sha.ComputeHash($aggBytes)) -replace '-', '').ToLowerInvariant()
Write-Host ''
Write-Host '-- what is being tested --'
Write-Host ("  source dir     : {0}" -f $ClientSourceDir)
Write-Host ("  .rs files      : {0}" -f $srcFiles.Count)
Write-Host ("  source digest  : {0}" -f $srcDigest)
Write-Host ("  Cargo.toml     : {0}" -f (Get-Digest16 $tomlPath))
Write-Host ("  Cargo.lock     : {0}" -f (Get-Digest16 $lockPath))
Write-Host ("  features       : experimental-ap1   (the release configuration)")
Write-Host ''

# THE TOP OF THE RANGE, SO THE SAMPLER CAN FILTER ON BOTH ENDS OF IT.
#
# CYCLE 19, PRIORITY 5.4, for the cycle-18 review: "The sampler still filters
# only on the lower bound of the configured range. Apply the upper bound
# before using its optional headroom assertion on custom ranges."
#
# WHY IT MATTERED EVEN THOUGH IT NEVER FIRED HERE. On this host the range ends
# at 65535, which is also the largest port there is, so nothing could be above
# it and a lower-bound filter happened to be exact. On a host whose range is
# narrower -- the review's "custom ranges" -- every port above the range counts
# toward a peak that is divided by the range's own size, and that is the same
# defect class as the row-versus-port count this sampler already carries a
# comment about: a numerator that is not what its label says. One of them
# produced "103.3%" in the cycle-18 gate.
$script:PortEnd = $script:PortStart + $script:PortCount - 1
Write-Host ("the dynamic port range: {0} ports from {1} (through {2}, and the sampler counts only this range)" -f $script:PortCount, $script:PortStart, $script:PortEnd)
Write-Host ("running the client crate library suite (offline, locked, experimental-ap1, {0} threads) ..." -f $TestThreads)
Push-Location $ClientSourceDir
$saved = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$sw = [System.Diagnostics.Stopwatch]::StartNew()
try {
    # `--nocapture`, FOR TWO INDEPENDENT REASONS.
    #
    # 1. DIAGNOSTICS. Under the default capture, TWO of four observed failures
    #    produced NO output section at all -- they appeared under `failures:`
    #    with no panic message -- so their assertions were never named and
    #    could not be investigated. A gate whose failures cannot be read is
    #    not a gate. This is the requirement that matters.
    #
    # 2. And empirically the suite is stable in this mode: 4 of 5 default-
    #    capture parallel runs failed one socket test each, while both
    #    `--nocapture` runs and the serial run passed all of them. THAT
    #    CORRELATION HAS NO DEMONSTRATED MECHANISM and is NOT offered as one;
    #    it is recorded as an observation. Reason 1 stands on its own.
    #
    # Nothing is skipped and no assertion is relaxed by this: every test runs
    # with every assertion intact. Only output handling changes.
    $testArgs = @('test', '--offline', '--locked', '--lib', '--features',
        'experimental-ap1', '--', '--nocapture')
    if ($TestThreads -gt 0) { $testArgs += @('--test-threads', "$TestThreads") }
    $p = Start-Process -FilePath 'cargo' -NoNewWindow -PassThru `
        -ArgumentList $testArgs `
        -RedirectStandardOutput $out -RedirectStandardError ($out + '.err')
    # Touching .Handle keeps the Win32 handle open; without it PowerShell
    # disposes it and .ExitCode reads back EMPTY for ever (measured).
    $null = $p.Handle
    # SAMPLE THE SHARED RESOURCE WHILE IT RUNS. The suite's own failures were
    # invisible from its output; the peak is what makes them predictable.
    $deadline = [DateTime]::UtcNow.AddMilliseconds(2400000)
    while (-not $p.HasExited -and [DateTime]::UtcNow -lt $deadline) {
        $rows = & netstat -ano -p tcp 2>$null | ForEach-Object { $_.ToString() }
        $eph = @($rows | ForEach-Object {
            if ($_ -match '^\s*TCP\s+\S+:(\d+)\s') { [int]$matches[1] } }) |
            Where-Object { $_ -ge $script:PortStart -and $_ -le $script:PortEnd }
        # DISTINCT PORTS, NOT ROWS. netstat prints one row per connection, so
        # one local port appears in many rows. Counting rows made this figure
        # EXCEED ITS OWN DENOMINATOR -- 16,931 of 16,384, "103.3%" -- in the
        # cycle-18 gate runs of 2026-12-04. A percentage over 100 is the
        # measurement telling you the numerator is not what the label says.
        # Both are kept now; only the distinct count is comparable to the
        # range, and only it feeds RL108.
        $n  = @($eph | Select-Object -Unique).Count
        $nr = @($eph).Count
        if ($n  -gt $script:PortPeak) { $script:PortPeak = $n }
        if ($nr -gt $script:RowPeak)  { $script:RowPeak  = $nr }
        $tw = @($rows | Where-Object { $_ -match '\sTIME_WAIT\s' }).Count
        if ($tw -gt $script:TimeWaitPeak) { $script:TimeWaitPeak = $tw }
        Start-Sleep -Seconds 20
    }
    $finished = $p.HasExited
    if (-not $finished) { try { $p.Kill() } catch { } }
    $code = if ($finished) { $p.ExitCode } else { -999 }
} finally {
    $ErrorActionPreference = $saved
    $sw.Stop()
    Pop-Location
}

# THE TWO STREAMS ARE KEPT APART. They are concatenated for the diagnostics
# below, but the libtest summary is parsed from STDOUT ONLY -- see the
# correction in the result-line section.
$outText = ''
$errText = ''
if (Test-Path -LiteralPath $out) { $outText = (Get-Content -Raw -LiteralPath $out) }
if (Test-Path -LiteralPath ($out + '.err')) { $errText = (Get-Content -Raw -LiteralPath ($out + '.err')) }
$text = $outText + $errText
Write-Host ("cargo exit {0} after {1:n0}s" -f $code, ($sw.ElapsedMilliseconds / 1000))

# ---------------------------------------------------------------------------
# PRESERVE THE DIAGNOSTICS FIRST, BEFORE ANY VERDICT.
#
# THIS FILE DELETED THEM. The first version removed the cargo output at the
# end of the run, unconditionally -- so the one run that failed under
# `--nocapture`, the run whose message was the entire reason for using
# `--nocapture`, had its output thrown away by the gate that asked for it.
# The failure diagnostics are now copied beside the evidence BEFORE anything
# can exit, and the failing tests and their panics are printed inline.
#
# AND IT STILL DELETED THEM, FOR A SECOND REASON, UNTIL CYCLE 18. This block
# sat BELOW the result-line section, whose `exit 1` ran first -- so a run
# that produced no readable summary, the case this block exists for, exited
# without preserving anything. The cycle-18 regression of 2026-12-04 hit
# exactly that: 1910 passed, 1 failed, and the gate discarded the transcript.
# Its output survived only because the final cleanup is guarded on a clean
# run and that `exit 1` skipped it too; it was recovered from the scratch
# directory by hand and is kept as evidence/136 and evidence/137. The block
# is now ABOVE every verdict, which is what its own first line always said.
# ---------------------------------------------------------------------------
$failedNames = @([regex]::Matches($text, '(?m)^test (\S+) \.\.\. FAILED') |
    ForEach-Object { $_.Groups[1].Value })
$panics = @([regex]::Matches($text, "(?m)^thread '([^']*)'[^\n]*panicked at [^\n]+\r?\n[^\n]*"))
if ($failedNames.Count -gt 0 -or $code -ne 0) {
    $keep = Join-Path (Join-Path $root 'evidence') `
        ("rust-library-FAILED-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.txt')
    try {
        Copy-Item -LiteralPath $out -Destination $keep -Force
        if (Test-Path -LiteralPath ($out + '.err')) {
            Get-Content -Raw -LiteralPath ($out + '.err') | Add-Content -LiteralPath $keep
        }
        Write-Host ''
        Write-Host ("  FULL OUTPUT PRESERVED: {0}" -f $keep)
    } catch {
        Write-Host ("  the output could not be preserved: {0}" -f $_.Exception.Message)
    }
    Write-Host ''
    Write-Host '-- the tests libtest named as FAILED, and what they said --'
    # ===== CYCLE 27, PRIORITY 4 requirement 3 =====
    #
    # PANICS ARE ATTRIBUTED BY THE TEST NAME THE PANIC LINE ITSELF CARRIES.
    # This block used to print `$failedNames` and then EVERY panic message in
    # the transcript, loose, under a heading that says "the tests that failed".
    # Cycle 26 recorded the consequence: FOURTEEN entries for a run in which
    # libtest named exactly ONE failing test. Ten came from tests that PASSED
    # -- `sq770`, whose panic is REQUIRED, and nine `#[should_panic]` mainnet
    # tests -- and three from unnamed spawned threads. Every one of those is a
    # test WORKING.
    #
    # AND THE OBVIOUS ATTRIBUTION IS WRONG HERE, WHICH IS WHY IT IS NOT USED.
    # Assigning each panic to the nearest `test NAME ...` marker above it looks
    # right and gives a confidently wrong answer: this suite appends the stderr
    # capture AFTER the whole stdout capture, so EVERY panic sits below EVERY
    # marker and the nearest-marker rule hands them all to whichever test ran
    # last. Measured on evidence/rust-library-FAILED-20261209-175244.txt that
    # rule credited all 14 panics to `every_benchmark_produces_measurements`,
    # which PASSED, and credited the actual failure with none.
    #
    # libtest already prints the owner: `thread 'the::test::name' panicked at`.
    # That is used instead. A panic on a spawned thread says `<unnamed>` and is
    # reported as unattributable rather than guessed at.
    $byOwner = @{}
    $unnamed = 0
    foreach ($pm in $panics) {
        $owner = $pm.Groups[1].Value
        $msg = ($pm.Value -replace "`r?`n", ' || ')
        if ($owner -eq '<unnamed>' -or $owner -eq '') {
            $unnamed++
            continue
        }
        if (-not $byOwner.ContainsKey($owner)) { $byOwner[$owner] = @() }
        $byOwner[$owner] += $msg
    }
    if ($failedNames.Count -eq 0) {
        Write-Host '  cargo exited non-zero but libtest named no failing test.'
    }
    foreach ($n in $failedNames) {
        Write-Host ("    FAILED  {0}" -f $n)
        if ($byOwner.ContainsKey($n)) {
            foreach ($line in $byOwner[$n]) { Write-Host ("      " + $line) }
        } else {
            Write-Host '      (no panic message in this transcript names this test)'
        }
    }
    $passedOwners = @($byOwner.Keys | Where-Object { $failedNames -notcontains $_ })
    $requiredPanics = 0
    foreach ($o in $passedOwners) { $requiredPanics += $byOwner[$o].Count }
    $failedPanics = $panics.Count - $requiredPanics - $unnamed
    Write-Host ''
    Write-Host ("  panic messages in this transcript: {0} total" -f $panics.Count)
    Write-Host ("    {0} named by the {1} test(s) libtest called FAILED" -f $failedPanics, $failedNames.Count)
    Write-Host ("    {0} named by tests that PASSED -- these are NOT failures" -f $requiredPanics)
    Write-Host ("    {0} on unnamed spawned threads -- owner not stated by the line" -f $unnamed)
    if ($requiredPanics -gt 0) {
        Write-Host '  A PANIC INSIDE A TEST THAT PASSED IS THE TEST WORKING: a `#[should_panic]`'
        Write-Host '  test, or one asserting a refusal. The authoritative failure count is'
        Write-Host "  libtest's own summary, never the number of panic lines."
        foreach ($o in ($passedOwners | Sort-Object)) {
            Write-Host ("    passed, panicked by design: {0} ({1} message(s))" -f $o, $byOwner[$o].Count)
        }
    }
    if ($panics.Count -eq 0 -and $failedNames.Count -gt 0) {
        Write-Host '  NO PANIC MESSAGE WAS RECORDED for a named failure. That is itself the'
        Write-Host '  finding: the harness produced a failure with no diagnostics, which is'
        Write-Host '  why this gate preserves the whole transcript above.'
    }
}

# ---------------------------------------------------------------------------
# THE RESULT LINE, OR NOTHING IS ESTABLISHED.
#
# Rust prints exactly one summary per test binary:
#   test result: ok. 1785 passed; 0 failed; 3 ignored; 0 measured; 0 filtered out
# `--lib` runs ONE binary, so exactly one line is expected. Zero lines means
# the run produced no summary -- the UNREADABLE case -- and more than one
# means this suite is not measuring what it thinks it is.
#
# TWO CORRECTIONS, both forced by the cycle-18 consolidated regression of
# 2026-12-04, in which this assertion failed with "2 result line(s) found".
#
# 1. THE SUMMARY IS PARSED FROM STDOUT ONLY, AND ANCHORED TO A LINE START.
#    RL101 was RIGHT to refuse that run: there were two matches. The second
#    was not libtest's own. The path_b fixture captures each child process's
#    log and emits it on stderr, and a path_b child IS this same test binary
#    re-invoked -- so the captured log carries the CHILD's libtest summary.
#    Concatenating stderr into the parsed text let a nested harness's summary
#    impersonate this one. Measured over the eight preserved raw captures on
#    this host: every stdout capture holds exactly one summary and it is at a
#    line start; no stderr capture holds any, except that one nested record,
#    which is not at a line start because it sits inside a JSON string.
#
# 2. THE ANCHOR IS CONTROLLED, NOT TRUSTED. Anchoring a pattern is the move
#    that produced this project's eleventh instrument fault, so the
#    unanchored count is taken as well and the two must AGREE. `--nocapture`
#    lets a test write to stdout with no trailing newline, which would push
#    the summary off a line start; if that ever happens this gate says so
#    instead of picking one of two disagreeing counts and believing it.
# ---------------------------------------------------------------------------
$rxSummary = 'test result:\s+(\w+)\.\s+(\d+) passed;\s+(\d+) failed;\s+(\d+) ignored;\s+(\d+) measured;\s+(\d+) filtered out'
$anchored   = @([regex]::Matches($outText, ('(?m)^' + $rxSummary)))
$unanchored = @([regex]::Matches($outText, $rxSummary))
$nested     = @([regex]::Matches($errText, $rxSummary))
Write-Host ("  summary lines: stdout {0} anchored / {1} unanchored; stderr {2} nested child summary line(s), none counted" -f `
    $anchored.Count, $unanchored.Count, $nested.Count)

Test-Id 'RL110' 'the summary count does not depend on the line anchor' `
    ($anchored.Count -eq $unanchored.Count) `
    ("anchored {0}, unanchored {1}" -f $anchored.Count, $unanchored.Count)

$matches = $anchored

Test-Id 'RL101' 'the library suite produced exactly one readable result line' `
    ($matches.Count -eq 1) ("{0} result line(s) found" -f $matches.Count)

if ($matches.Count -ne 1) {
    Write-Host ''
    Write-Host 'THE RUN ESTABLISHED NOTHING. The last 25 lines of its output:'
    ($text -split "`r?`n" | Where-Object { $_.Trim() -ne '' } | Select-Object -Last 25) | ForEach-Object { Write-Host ("    " + $_) }
    Write-Host ''
    Write-Host ("assertions: {0}" -f ($script:Pass + $script:Fail))
    Write-Host ("failed: {0}" -f $script:Fail)
    Write-Host ''
    Write-Host ("  passed          : {0}" -f $script:Pass)
    Write-Host ("  failed          : {0}" -f $script:Fail)
    exit 1
}

$m = $matches[0]
$verdict  = $m.Groups[1].Value
$passed   = [int]$m.Groups[2].Value
$failed   = [int]$m.Groups[3].Value
$ignored  = [int]$m.Groups[4].Value
$filtered = [int]$m.Groups[6].Value
$executed = $passed + $failed

# EACH COUNT SEPARATELY, as the gate requires. One number cannot say that
# nothing was skipped AND nothing failed AND enough ran.
Write-Host ''
Write-Host '-- the four counts, separately --'
Write-Host ("  executed : {0}" -f $executed)
Write-Host ("  passed   : {0}" -f $passed)
Write-Host ("  failed   : {0}" -f $failed)
Write-Host ("  ignored  : {0}" -f $ignored)
Write-Host ("  filtered : {0}" -f $filtered)
Write-Host ''

Test-Id 'RL109' 'the tested source has an identity, and Cargo.lock pins the dependencies' `
    ($srcFiles.Count -ge 100 -and (Test-Path -LiteralPath $lockPath)) `
    ("{0} .rs files, source {1}, lock present {2}" -f $srcFiles.Count, $srcDigest.Substring(0, 16), (Test-Path -LiteralPath $lockPath))
Test-Id 'RL102' 'cargo exited 0' ($code -eq 0) ("exit {0}" -f $code)
Test-Id 'RL103' 'the suite verdict is ok' ($verdict -eq 'ok') $verdict
Test-Id 'RL104' 'NOTHING FAILED' ($failed -eq 0) ("{0} failed" -f $failed)

# AN OMITTED SUITE IS A FAILED SUITE. A filter, a build that produced no
# tests, or a crate that lost its test module would otherwise report
# "0 failed" and look like success.
Test-Id 'RL105' 'the suite was not omitted: it executed a plausible number of tests' `
    ($executed -ge $MinimumExecuted) ("{0} executed, minimum {1}" -f $executed, $MinimumExecuted)
Test-Id 'RL106' 'and nothing was filtered out, so the whole suite ran' `
    ($filtered -eq 0) ("{0} filtered out" -f $filtered)

# THE SHARED RESOURCE, MEASURED RATHER THAN HOPED FOR.
#
# At cargo's default parallelism (16 threads on this host) this suite consumed
# 16,746 local ports against the 16,384 available and four different socket
# tests failed, one per run, never the same one twice. The cap is what fixes
# that; this assertion is what stops it coming back silently.
$fraction = if ($script:PortCount -gt 0) { $script:PortPeak / $script:PortCount } else { 0 }
Write-Host ''
Write-Host '-- TCP resource usage during the suite (recorded, not asserted) --'
Write-Host ("  peak DISTINCT local ports in the range: {0} of {1}  ({2:p1})" -f `
    $script:PortPeak, $script:PortCount, $fraction)
Write-Host ("  peak TCP rows using such a port       : {0}  (one port appears in" -f $script:RowPeak)
Write-Host "                                          many rows -- NOT a utilisation figure)"
Write-Host ("  peak TIME_WAIT                        : {0}" -f $script:TimeWaitPeak)
Write-Host '  NOT a pass/fail criterion -- AND THE OLD VERSION OF THIS BLOCK WAS WRONG.'
Write-Host '  Until cycle 18 the numerator counted netstat ROWS and called them ports,'
Write-Host '  so it printed figures like "15,959 of 16,384" and, in the cycle-18 gate'
Write-Host '  runs, "16,931 of 16,384 (103.3%)" -- a percentage over 100, which is the'
Write-Host '  instrument announcing itself. The DISTINCT-port peak above is an order of'
Write-Host '  magnitude smaller: this suite has never been near the range. EVERY earlier'
Write-Host '  "port pressure" figure in this project is a connection count, not a port'
Write-Host '  count. No run of any mode has ever produced a port-allocation error'
Write-Host '  (no 10048/10049/10055, no AddrInUse). See evidence/139 section 6, and'
Write-Host '  evidence/11 and evidence/13 for the runs, whose numerators are rows.'
Write-Host '  CYCLE 12: THE FAILURES ARE NOT CONFINED TO SOCKET TESTS. One run failed'
Write-Host '  a filesystem rename (ERROR_ACCESS_DENIED, in code touching no socket)'
Write-Host '  and a mining deadline, with ZERO socket failures -- which retires every'
Write-Host '  socket-specific hypothesis, port exhaustion included. See evidence/30.'
if ($AssertPortHeadroom) {
    Test-Id 'RL108' 'the suite stayed clear of the ephemeral port range (opt-in)' `
        ($fraction -le 0.60) ("peak {0} of {1} ({2:p1})" -f $script:PortPeak, $script:PortCount, $fraction)
}

# A GROWN IGNORE LIST IS HOW A FAILURE GETS SILENCED.
Test-Id 'RL107' 'the ignored count has not grown' `
    ($ignored -le $ExpectedIgnored) ("{0} ignored, expected at most {1}" -f $ignored, $ExpectedIgnored)
if ($ignored -gt $ExpectedIgnored) {
    Write-Host '          Marking a test ignored is the easiest way to silence a failure.'
    Write-Host '          If an ignore is legitimate, raise -ExpectedIgnored deliberately'
    Write-Host '          and say why in the same change.'
}

# The five known ignores, named so that a reader can see what is NOT being run
# by this gate. Two cost minutes of real work; THREE are the child halves of
# parent tests that launch and kill them, and would never return on their own.
#
# THIS LIST IS PRINTED, SO IT IS ALSO THE THING THAT GOES STALE. In cycle 21 it
# named four while the same transcript reported five ignored, which is a
# transcript telling a reviewer something untrue. The pinned count and these
# names are changed together, in one edit, for that reason.
Write-Host ''
Write-Host '  the known ignores, which this gate does NOT run:'
Write-Host '    path_b_owned_node_child                              (an owned process fixture)'
Write-Host '    the_ceremony_grinder_produces_a_genesis_the_profile_accepts  (~10 min of real grinding)'
Write-Host '    real_frozen_testnet_child_mines_and_persists         (mines a real 16 MiB child)'
Write-Host '    w140_child_stops_at_the_commit_boundary              (a child half: W140/W141 launch and kill it)'
Write-Host '    send_interruption_child                              (a child half: the P4 fixture arms and kills it)'

Write-Host ''
Write-Host ("assertions: {0}" -f ($script:Pass + $script:Fail))
Write-Host ("failed: {0}" -f $script:Fail)
Write-Host ''
Write-Host ("  executed        : {0}" -f $executed)
Write-Host ("  passed          : {0}" -f $script:Pass)
Write-Host ("  failed          : {0}" -f $script:Fail)
Write-Host ("  rust tests run  : {0} passed, {1} failed, {2} ignored" -f $passed, $failed, $ignored)
# THE TRANSCRIPT IS ONLY DELETED ON A CLEAN RUN. On a failure it has already
# been copied beside the evidence above, and the temporary copy is left in
# place as well: throwing away the output of a failing run is what made two
# of these failures permanently undiagnosable.
if ($script:Fail -eq 0) {
    try { Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue } catch { }
    try { Remove-Item -LiteralPath ($out + '.err') -Force -ErrorAction SilentlyContinue } catch { }
} else {
    Write-Host ''
    Write-Host ("  the run's own transcript is also still at: {0}" -f $out)
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
