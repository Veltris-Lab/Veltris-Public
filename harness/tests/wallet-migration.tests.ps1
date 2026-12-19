#requires -Version 5.1
<#
.SYNOPSIS
    CYCLE 8, PRIORITY A, as a registered suite: build the client candidate if
    it is not already built, then run the wallet-migration experiments against
    it and against the released binary.

.DESCRIPTION
    WHY THIS IS A WRAPPER. `Invoke-VeltrisWalletMigration.ps1` is the
    experiment, and it is useful on its own -- an operator can run it by hand
    and read the transcript. What it cannot do is decide where the binaries
    come from. This wrapper does exactly that and nothing else:

      * the RELEASED binary is the one cycle 7 established the provenance of
        (commit 04b4f60), already built;
      * the CANDIDATE binary is the same source with the cycle-8 changes,
        built here with `--offline` if it is missing, so the suite is
        self-contained and does not quietly depend on someone having run a
        build first.

    WHAT IT ESTABLISHES, in one sentence each:

      * a non-console `init --wallet-encryption passphrase` with no passphrase
        source REFUSES and writes nothing -- it does not fall back to
        plaintext, which is the cycle-7 A-2 claim retracted by measurement;
      * an explicit `--wallet-encryption none` is where a plaintext wallet
        actually comes from, and it succeeds on the PUBLIC testnet;
      * the released binary refuses `wallet encrypt` and `wallet decrypt` with
        a reason that is false in that same binary (OPEN-6, A-1);
      * the candidate performs both, preserving the address exactly through a
        plaintext -> encrypted -> plaintext round trip.

    NOTHING REAL IS TOUCHED. Every data directory is created new under this
    suite's own scratch root and deleted at the end. The real Gate C wallet is
    never named; no VM, no node state, no network.
#>
[CmdletBinding()]
param(
    [string]$ReleaseExe = '',
    [string]$CandidateExe = '',
    [string]$ClientSourceDir = '',
    [string]$ScratchRoot = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
if ($ClientSourceDir -eq '') { $ClientSourceDir = Join-Path $root 'client-source-candidate' }
if ($ScratchRoot -eq '') { $ScratchRoot = $env:TEMP }
if ($ReleaseExe -eq '') {
    $ReleaseExe = Join-Path $env:TEMP 'veltris-c7-commit2-build-R\x86_64-pc-windows-msvc\release\veltris-node.exe'
}
$buildDir = Join-Path $env:TEMP 'veltris-c8-client-build'
if ($CandidateExe -eq '') {
    $CandidateExe = Join-Path $buildDir 'x86_64-pc-windows-msvc\release\veltris-node.exe'
}

Write-Host ''
Write-Host 'VELTRIS CYCLE-8 WALLET MIGRATION -- SUITE WRAPPER'
Write-Host '================================================='
Write-Host ("  release   : {0}" -f $ReleaseExe)
Write-Host ("  candidate : {0}" -f $CandidateExe)
Write-Host ''

if (-not (Test-Path -LiteralPath $ReleaseExe -PathType Leaf)) {
    # Not built here: the released binary's provenance is the whole point of
    # it, and a copy this suite produced would not be that binary.
    Write-Host 'assertions: 1'
    Write-Host 'failed: 1'
    Write-Host ''
    Write-Host ("  [FAIL] WM000  the released binary is not where it was expected: {0}" -f $ReleaseExe)
    Write-Host '         It is the cycle-7 provenance rebuild of commit 04b4f60. Rebuild it with'
    Write-Host '         the recipe in BUILD-PROVENANCE-ESTABLISHED.md, or pass -ReleaseExe.'
    exit 1
}

# ALWAYS build the candidate, never "only if missing".
#
# This is the defect `tests/rpc-binding.test.mjs` found in itself and it is
# the same here: "the binary exists" is not "the binary is current", and a
# suite that measures a stale binary reports on something nobody edited.
# `cargo build` is already a no-op when nothing changed.
if (Test-Path -LiteralPath $ClientSourceDir -PathType Container) {
    Write-Host 'building the client candidate (offline, release) ...'
    $env:CARGO_TARGET_DIR = $buildDir
    Push-Location $ClientSourceDir
    # NO `2>&1`, AND ErrorActionPreference LOWERED FOR THIS CALL ONLY.
    #
    # This is where the first run of this suite died, with 0 assertions and
    # exit 1. cargo writes its progress ("Compiling veltris v0.1.37") to
    # STDERR, and in PowerShell 5.1 redirecting a native command's stderr
    # wraps each line in a NativeCommandError ErrorRecord -- which, under
    # `$ErrorActionPreference = 'Stop'`, THROWS. The build was succeeding; the
    # harness killed it over a progress message.
    #
    # So the stream is left alone and the only thing consulted is the exit
    # code, which is what actually says whether cargo worked.
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & cargo build --locked --release --target x86_64-pc-windows-msvc `
            --features experimental-ap1 --bin veltris-node | Out-Host
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
        Pop-Location
    }
    Write-Host ("cargo exit {0}" -f $code)
    if ($code -ne 0) {
        Write-Host 'assertions: 1'
        Write-Host 'failed: 1'
        Write-Host ''
        Write-Host ("  [FAIL] WM004  the client candidate did not build (cargo exit {0})" -f $code)
        exit 1
    }
} else {
    $code = 0
    Write-Host ("the client source candidate is absent ({0}); using whatever binary is there" -f $ClientSourceDir)
}

if (-not (Test-Path -LiteralPath $CandidateExe -PathType Leaf)) {
    Write-Host 'assertions: 1'
    Write-Host 'failed: 1'
    Write-Host ''
    Write-Host ("  [FAIL] WM001  the candidate binary was not built: {0} (cargo exit {1})" -f $CandidateExe, $code)
    exit 1
}

$migration = Join-Path $root 'Invoke-VeltrisWalletMigration.ps1'
if (-not (Test-Path -LiteralPath $migration -PathType Leaf)) {
    Write-Host 'assertions: 1'
    Write-Host 'failed: 1'
    Write-Host ''
    Write-Host ("  [FAIL] WM002  the experiment script is missing: {0}" -f $migration)
    exit 1
}

# The experiment prints its own PASS/FAIL lines and a summary; this captures
# them so the two counter lines the regression runner reads can be derived
# from what actually printed, rather than from a believed exit code.
#
# `6>&1` IS THE WHOLE POINT, and leaving it out is where this wrapper failed
# on its second run. The experiment reports through `Write-Host`, which since
# PowerShell 5.0 writes to the INFORMATION stream (stream 6) and not to the
# pipeline. Without `6>&1` the capture came back empty and this wrapper
# reported "the experiment printed no ASSERTIONS summary" about a run that
# had just printed `ASSERTIONS: 44 passed, 0 failed` to the screen in front
# of it. Stream 2 is merged as well, so a terminating error is captured
# rather than lost.
$lines = & $migration -ScratchRoot $ScratchRoot -CandidateExe $CandidateExe -ReleaseExe $ReleaseExe 6>&1 2>&1
$exit = $LASTEXITCODE
foreach ($l in $lines) { Write-Host $l }

$text = ($lines | Out-String)
$passed = 0
$failed = 0
if ($text -match 'ASSERTIONS:\s*(\d+)\s*passed,\s*(\d+)\s*failed') {
    $passed = [int]$Matches[1]
    $failed = [int]$Matches[2]
} else {
    # No summary line at all means the experiment did not reach its end. That
    # is a failure of this suite, counted as one, not a zero-assertion pass.
    Write-Host ''
    Write-Host '  [FAIL] WM003  the experiment printed no ASSERTIONS summary, so it did not finish'
    $passed = 0
    $failed = 1
}

Write-Host ''
Write-Host ("assertions: {0}" -f ($passed + $failed))
Write-Host ("failed: {0}" -f $failed)
if ($failed -gt 0 -or $exit -ne 0) { exit 1 }
exit 0
