# ---------------------------------------------------------------------------
# suite-state.tests.ps1 -- CYCLE 27, PRIORITY 4
#
# Proves the suite-outcome classification IN OPERATION, against the code the
# regression runner actually executes.
#
# WHY THIS SUITE EXISTS. Cycle 26 found that a suite which FAILED TO BUILD was
# reported as "Unreadable, 0 assertions, no assertion count could be read" --
# the symptom, with the cause discarded. It recorded that defect as DORMANT
# rather than fixed. The reason it could lie dormant is that nothing could
# reach the classification with a controlled transcript and a controlled exit
# code: the chain sat inline inside Invoke-Suite, where only a real suite run
# could drive it, and no real suite in the set fails to build on purpose.
#
# So the two states that replaced that sentence -- Blocked and NotExecuted --
# had never been observed to fire. A state that has never fired is not a fixed
# reporting path; it is an untested one. This suite fires all six.
#
# THE BLOCKED FIXTURE IS A REAL CARGO BUILD FAILURE, built here, not a string
# written to look like one. A hand-written transcript would prove only that
# the regex matches what I expected cargo to print.
# ---------------------------------------------------------------------------
[CmdletBinding()]
param(
    [string]$Root = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# $PSScriptRoot is NOT reliably populated while a param() default is being
# evaluated on this host. Invoke-VeltrisRegression.ps1 carries the same note
# and the same workaround; this suite tripped over it on its first run.
if ($Root -eq '') { $Root = Split-Path -Parent $PSScriptRoot }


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
        Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail -ne '') { "  [$Detail]" } else { '' }))
    }
}

Write-Host ''
Write-Host 'SUITE-STATE CLASSIFICATION (Cycle 27, Priority 4)'
Write-Host '================================================='

# --- the code under test is the code that runs -----------------------------
$lib = Join-Path $Root 'VeltrisSuiteState.ps1'
if (-not (Test-Path -LiteralPath $lib -PathType Leaf)) {
    Write-Host ''
    Write-Host ("REFUSED: VeltrisSuiteState.ps1 not found at {0}" -f $lib)
    Write-Host '  unique test ids : 0'
    Write-Host '  failed          : 1'
    exit 1
}
. $lib

# =====================================================================
# SS001-SS003: BLOCKED, on a genuine cargo build failure built right here
# =====================================================================
$crate = Join-Path ([System.IO.Path]::GetTempPath()) ('c27-blocked-' + [guid]::NewGuid().ToString('N').Substring(0, 12))
$cargoText = ''
$cargoExit = 0
$cargoRan = $false
try {
    New-Item -ItemType Directory -Path (Join-Path $crate 'src') -Force | Out-Null
    @'
[package]
name = "c27-blocked-fixture"
version = "0.0.0"
edition = "2021"

[lib]
path = "src/lib.rs"
'@ | Set-Content -LiteralPath (Join-Path $crate 'Cargo.toml') -Encoding utf8
    @'
// Deliberately does not compile. Cycle 27 Priority 4 negative fixture.
pub fn broken() -> u32 {
    let x: u32 = "this is not a u32";
    x
}
'@ | Set-Content -LiteralPath (Join-Path $crate 'src\lib.rs') -Encoding utf8

    $prevTarget = $env:CARGO_TARGET_DIR
    $env:CARGO_TARGET_DIR = (Join-Path $crate 'target')
    $outFile = Join-Path $crate 'out.txt'
    $p = Start-Process -FilePath 'cargo' -ArgumentList @('test', '--offline') `
        -WorkingDirectory $crate -NoNewWindow -Wait -PassThru `
        -RedirectStandardOutput $outFile -RedirectStandardError (Join-Path $crate 'err.txt')
    $cargoExit = $p.ExitCode
    $env:CARGO_TARGET_DIR = $prevTarget
    # Stripped for the same reason Get-SuiteState strips: SS001 below anchors
    # `^error\[E\d+\]: ` to line start, and CI sets CARGO_TERM_COLOR=always, so
    # the real diagnostic arrives as `<ESC>[1m<ESC>[91merror[E0308]...`. Without
    # this the PRECONDITION fails on a fixture that broke exactly as intended --
    # which is what happened on the first CI run, 2026-12-20.
    $cargoText = Remove-AnsiSequences -Text (
        (Get-Content -LiteralPath $outFile -Raw -ErrorAction SilentlyContinue) + "`n" +
        (Get-Content -LiteralPath (Join-Path $crate 'err.txt') -Raw -ErrorAction SilentlyContinue))
    $cargoRan = $true
} catch {
    $cargoRan = $false
    $cargoText = ('could not build the fixture crate: ' + $_.Exception.Message)
}

# THE FIXTURE MUST HAVE REACHED THE INTENDED CONDITION. A test that passes
# because its fixture was malformed in some other way proves nothing about the
# check it claims to exercise. So the precondition is asserted first, and if
# cargo is absent this FAILS rather than quietly skipping -- a suite that
# silently does nothing has reported 100% success in this project before.
Test-Id -Id 'SS001' -What 'PRECONDITION: the fixture is a genuine cargo build failure, not a written-out string' `
    -Ok ($cargoRan -and $cargoExit -ne 0 -and $cargoText -match '(?m)^error\[E\d+\]: ') `
    -Detail ("cargo ran={0} exit={1} has error[Ennnn]={2}" -f $cargoRan, $cargoExit, ($cargoText -match '(?m)^error\[E\d+\]: '))

$v = Get-SuiteState -Text $cargoText -ExitCode $cargoExit -GotCount $false -Ids 0 -Failed 0
Test-Id -Id 'SS002' -What 'a suite that FAILED TO BUILD is Blocked, not Unreadable' `
    -Ok ($v.State -eq 'Blocked') -Detail ('state=' + $v.State)
Test-Id -Id 'SS003' -What "the reason NAMES the compiler error instead of describing the symptom" `
    -Ok ($v.Reason -match 'E0308' -and $v.Reason -notmatch 'no assertion count could be read') `
    -Detail $v.Reason

# =====================================================================
# SS004-SS005: NOT EXECUTED -- no output at all
# =====================================================================
$v = Get-SuiteState -Text '' -ExitCode 1 -GotCount $false -Ids 0 -Failed 0
Test-Id -Id 'SS004' -What 'empty output is NotExecuted, stated rather than inferred from a missing count' `
    -Ok ($v.State -eq 'NotExecuted' -and $v.Reason -match 'NO OUTPUT AT ALL') -Detail ('state=' + $v.State)

$v = Get-SuiteState -Text "  `r`n `t " -ExitCode 0 -GotCount $false -Ids 0 -Failed 0
Test-Id -Id 'SS005' -What 'whitespace-only output is also NotExecuted, even on exit 0' `
    -Ok ($v.State -eq 'NotExecuted') -Detail ('state=' + $v.State)

# =====================================================================
# SS006-SS008: THE CONTROLS THAT KEEP Blocked FROM SWALLOWING EVERYTHING
# =====================================================================
# If every odd transcript came back Blocked, SS002 would prove nothing.
$v = Get-SuiteState -Text "ran some things`nnothing parseable here" -ExitCode 0 -GotCount $false -Ids 0 -Failed 0
Test-Id -Id 'SS006' -What 'CONTROL: exit 0, output present, no count -> Unreadable (the only case that word honestly describes)' `
    -Ok ($v.State -eq 'Unreadable') -Detail ('state=' + $v.State)

$v = Get-SuiteState -Text "started`ngave up" -ExitCode 7 -GotCount $false -Ids 0 -Failed 0
Test-Id -Id 'SS007' -What 'a nonzero exit with no count is Blocked even with no compiler error to name' `
    -Ok ($v.State -eq 'Blocked' -and $v.Reason -match 'did not reach its first assertion') -Detail $v.Reason

# THE LIMITATION I RECORDED, NOW TESTED: the error-line regex must not be able
# to hijack a run that did report its count.
$v = Get-SuiteState -Text "error: this suite prints the word error on purpose`nunique test ids : 12" `
    -ExitCode 0 -GotCount $true -Ids 12 -Failed 0
Test-Id -Id 'SS008' -What 'CONTROL: a passing suite that PRINTS an error line is still Passed, not Blocked' `
    -Ok ($v.State -eq 'Passed') -Detail ('state=' + $v.State)

# And the converse control: it is the MISSING count together with the error
# line that means Blocked -- not the error line on its own.
$v = Get-SuiteState -Text $cargoText -ExitCode 0 -GotCount $true -Ids 9 -Failed 0
Test-Id -Id 'SS009' -What 'CONTROL: the same real cargo text with a count and exit 0 is Passed' `
    -Ok ($v.State -eq 'Passed') -Detail ('state=' + $v.State)

# =====================================================================
# SS010-SS013: THE REMAINING STATES
# =====================================================================
$v = Get-SuiteState -Text 'unique test ids : 150' -ExitCode 0 -GotCount $true -Ids 150 -Failed 0
Test-Id -Id 'SS010' -What 'a clean suite is Passed' -Ok ($v.State -eq 'Passed') -Detail ('state=' + $v.State)

$v = Get-SuiteState -Text 'unique test ids : 0' -ExitCode 0 -GotCount $true -Ids 0 -Failed 0
Test-Id -Id 'SS011' -What 'zero assertions is ZeroAssertions, not Passed -- zero assertions is zero evidence' `
    -Ok ($v.State -eq 'ZeroAssertions') -Detail ('state=' + $v.State)

$v = Get-SuiteState -Text 'unique test ids : 150' -ExitCode 0 -GotCount $true -Ids 150 -Failed 2
Test-Id -Id 'SS012' -What 'reported failures make it Failed' -Ok ($v.State -eq 'Failed') -Detail $v.Reason

$v = Get-SuiteState -Text 'unique test ids : 150' -ExitCode 1 -GotCount $true -Ids 150 -Failed 0
Test-Id -Id 'SS013' -What 'a nonzero exit is Failed even when the suite reported no failures' `
    -Ok ($v.State -eq 'Failed') -Detail $v.Reason

# =====================================================================
# SS014-SS015: THIS IS THE SHIPPING CODE, NOT A COPY OF IT
# =====================================================================
$runner = Join-Path $Root 'Invoke-VeltrisRegression.ps1'
$runnerText = Get-Content -LiteralPath $runner -Raw
Test-Id -Id 'SS014' -What 'the regression runner dot-sources this very library' `
    -Ok ($runnerText -match '\.\s+\$script:StateLib') -Detail 'VeltrisSuiteState.ps1 is loaded by the runner'
Test-Id -Id 'SS015' -What 'the runner obtains its verdict by CALLING Get-SuiteState, so this suite tests the live path' `
    -Ok ($runnerText -match 'Get-SuiteState\s+-Text\s+\$text' -and $runnerText -notmatch "\`$state = 'ZeroAssertions'") `
    -Detail 'no second copy of the chain remains inline'

# =====================================================================
# SS016-SS020: A DECLARED BLOCK IS NOT A PASS
#
# CYCLE 27. `wallet-encryption.tests.ps1` reports a provenance block by
# printing BLOCKED, removing the id from its assertion count, leaving
# `failed` at 0 and exiting 0. Before this, those five inputs classified as
# Passed and the gate counted a green suite whose prerequisites were never
# verified -- a worse reporting state than the FAILED it replaced, because
# that one was at least visible.
#
# The two wordings are both real and both in the tree, so both are asserted.
# =====================================================================
$nlc = [char]10
$weHealthy = "  unique test ids : 101" + $nlc + "  failed          : 0" + $nlc +
             "  blocked         : 0  (not executed; NOT counted as assertions)"
$weBlocked = "  unique test ids : 96" + $nlc + "  failed          : 0" + $nlc +
             "  blocked         : 5  (not executed; NOT counted as assertions)"
$nlBlocked = "  unique test ids : 2" + $nlc + "  failed          : 0" + $nlc +
             "  blocked (not executed) : 103"
$nlFailed  = "  unique test ids : 2" + $nlc + "  failed          : 1" + $nlc +
             "  blocked (not executed) : 103"
$proseOnly = "  unique test ids : 10" + $nlc + "  failed          : 0" + $nlc +
             "the prerequisite was blocked : but this is prose, not a totals line"

$v = Get-SuiteState -Text $weHealthy -ExitCode 0 -GotCount $true -Ids 101 -Failed 0
Test-Id -Id 'SS016' -What 'a suite declaring 0 blocked is still Passed, so this changes nothing in a healthy run' `
    -Ok ($v.State -eq 'Passed') -Detail $v.State

$v = Get-SuiteState -Text $weBlocked -ExitCode 0 -GotCount $true -Ids 96 -Failed 0
Test-Id -Id 'SS017' -What 'a suite declaring 5 blocked assertions is Blocked, NOT Passed, despite 0 failures and exit 0' `
    -Ok ($v.State -eq 'Blocked') -Detail $v.State
Test-Id -Id 'SS018' -What 'and the reason NAMES how many assertions did not run' `
    -Ok ($v.Reason -match '5 assertion') -Detail $v.Reason

$v = Get-SuiteState -Text $nlBlocked -ExitCode 0 -GotCount $true -Ids 2 -Failed 0
$v2 = Get-SuiteState -Text $nlFailed -ExitCode 1 -GotCount $true -Ids 2 -Failed 1
Test-Id -Id 'SS019' -What 'the other wording in the tree is recognised too, and a FAILURE still outranks a block' `
    -Ok ($v.State -eq 'Blocked' -and $v2.State -eq 'Failed') `
    -Detail ("no-failure={0} with-failure={1}" -f $v.State, $v2.State)

$v = Get-SuiteState -Text $proseOnly -ExitCode 0 -GotCount $true -Ids 10 -Failed 0
Test-Id -Id 'SS020' -What 'prose containing "blocked :" mid-line does NOT block a suite: the count is read from a line start' `
    -Ok ($v.State -eq 'Passed') -Detail $v.State

try { Remove-Item -LiteralPath $crate -Recurse -Force -ErrorAction SilentlyContinue } catch { }

Write-Host ''
Write-Host ("  unique test ids : {0}" -f $script:Ids.Count)
Write-Host ("  passed          : {0}" -f $script:Pass)
Write-Host ("  failed          : {0}" -f $script:Fail)
if ($script:Fail -gt 0) { exit 1 }
exit 0
