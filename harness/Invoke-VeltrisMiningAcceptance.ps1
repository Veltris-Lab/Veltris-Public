#requires -Version 5.1
<#
.SYNOPSIS
    CPU and GPU mining acceptance preparation: correctness first, throughput
    second, and nothing mined.

.DESCRIPTION
    WHAT THIS IS. The approved crate carries its own consensus-correctness
    gates for VeltrisHash, one per backend, both comparing against the same
    frozen digest table:

        veltrishash --verify      the CPU implementation against the table
        gpu-miner  --verify-gpu   the CUDA backend against the same table

    This script builds both binaries from the approved snapshot WITHOUT
    touching it, runs both gates, and cross-checks them by vector name. Then,
    optionally, it measures throughput with each backend's own bounded
    benchmark.

    WHAT THIS IS NOT, AND IT MATTERS. It is not mining validation.

        nothing is mined          no block template is fetched
        no share is submitted     no block is found or published
        no pool is contacted      no RPC connection is opened at all
        no sustained run          no thermal or stability result

    Both verify modes and both benchmark modes return before any RPC or pool
    selection in the approved sources, so this run opens no socket. That is a
    property of the code, recorded here, not a promise from this script.

    The CPU miner (`miner`) and the GPU miner's mining mode both REQUIRE an
    --rpc target. This script never passes one and never builds a command that
    would, so there is no flag here that turns it into a miner.

    WHY THE CROSS-CHECK IS BY NAME. Neither gate prints a digest when it
    passes; each prints that the digest it computed equalled the frozen one.
    So "the CPU passed vector V" and "the GPU passed vector V" together mean
    both produced the frozen digest for V, and therefore the same digest as
    each other. This script asserts the two NAME SETS are equal and says that
    is the reasoning, rather than claiming a byte comparison it did not make.

.PARAMETER SnapshotDir
    The approved source tree. READ ONLY. Its combined source digest is
    recorded before and after, and the run fails if it moved.

.PARAMETER BuildDir
    The cargo target directory. Must be OUTSIDE SnapshotDir; the script
    refuses otherwise, because a build inside the approved tree changes it.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$SnapshotDir,
    [Parameter(Mandatory = $true)][string]$BuildDir,
    [Parameter(Mandatory = $false)][string]$EvidenceFile = '',
    # vcvars64.bat. The CUDA backend compiles through nvcc, which needs the
    # MSVC host compiler, and cl.exe is NOT on PATH by default on this machine
    # even though it is installed -- an earlier cycle recorded "no C++
    # toolchain" for exactly that reason and was wrong. When this is given the
    # build runs through cmd.exe with that environment loaded first.
    [Parameter(Mandatory = $false)][string]$VcVars = '',
    [switch]$SkipBuild,
    [switch]$IncludeBenchmark,
    [Parameter(Mandatory = $false)][int]$BuildTimeoutMs = 2700000
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Lines = New-Object System.Collections.Generic.List[string]
function Say { param([Parameter(Mandatory = $false)][AllowEmptyString()][string]$Text = '')
    Write-Host $Text; [void]$script:Lines.Add($Text) }

$script:Checks = New-Object System.Collections.Generic.List[object]
function Record {
    param([Parameter(Mandatory = $true)][string]$Id,
          [Parameter(Mandatory = $true)][string]$What,
          [Parameter(Mandatory = $true)][string]$Verdict,
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Detail = '')
    [void]$script:Checks.Add([pscustomobject]@{ Id = $Id; What = $What; Verdict = $Verdict; Detail = $Detail })
    Say ('  {0,-6} {1,-8} {2}{3}' -f $Id, $Verdict, $What, $(if ($Detail) { "`r`n                  $Detail" } else { '' }))
}

function Get-SourceDigest {
    <#
      A combined digest over every source file in the tree: .rs, .toml, .lock,
      .cu, .h. Sorted by path, path and digest both in the stream, so a rename
      moves it as well as an edit.
    #>
    param([Parameter(Mandatory = $true)][string]$Dir)
    $sb = New-Object System.Text.StringBuilder
    foreach ($f in (Get-ChildItem -LiteralPath $Dir -Recurse -File -ErrorAction SilentlyContinue |
                    Where-Object { $_.Extension -in @('.rs', '.toml', '.lock', '.cu', '.h', '.cuh') } |
                    Sort-Object FullName)) {
        [void]$sb.AppendLine(('{0} {1}' -f $f.FullName.Substring($Dir.Length).TrimStart('\'),
            (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()))
    }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { return ([System.BitConverter]::ToString($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($sb.ToString()))) -replace '-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

function Invoke-Tool {
    <#
      A child process with both streams going to files and a REACHABLE
      timeout. The streams are redirected to files rather than read through
      pipes, because reading one pipe to the end before waiting is how a
      timeout becomes unreachable -- a lesson from the regression runner.
    #>
    param([Parameter(Mandatory = $true)][string]$Exe,
          [Parameter(Mandatory = $false)][string[]]$Arguments = @(),
          [Parameter(Mandatory = $false)][int]$TimeoutMs = 600000,
          [Parameter(Mandatory = $false)][string]$WorkDir = '')
    $o = [System.IO.Path]::GetTempFileName()
    $e = $o + '.err'
    $psi = @{
        FilePath = $Exe; NoNewWindow = $true; PassThru = $true
        RedirectStandardOutput = $o; RedirectStandardError = $e
    }
    if (@($Arguments).Count -gt 0) { $psi['ArgumentList'] = $Arguments }
    if ($WorkDir -ne '') { $psi['WorkingDirectory'] = $WorkDir }
    $p = Start-Process @psi
    $null = $p.Handle     # quirk: .ExitCode is $null without an early .Handle read
    $timedOut = $false
    if (-not $p.WaitForExit($TimeoutMs)) {
        $timedOut = $true
        try { $p.Kill() } catch { }
        try { $p.WaitForExit(10000) | Out-Null } catch { }
    }
    $t = ''
    foreach ($x in @($o, $e)) { if (Test-Path -LiteralPath $x) { $t += [System.IO.File]::ReadAllText($x) } }
    foreach ($x in @($o, $e)) { if (Test-Path -LiteralPath $x) { Remove-Item -LiteralPath $x -Force -ErrorAction SilentlyContinue } }
    return [pscustomobject]@{ Exit = $(if ($timedOut) { -999 } else { $p.ExitCode }); Text = $t; TimedOut = $timedOut }
}

$snap  = [System.IO.Path]::GetFullPath($SnapshotDir)
$build = [System.IO.Path]::GetFullPath($BuildDir)

Say ''
Say 'VELTRIS CPU AND GPU MINING ACCEPTANCE -- CORRECTNESS AND THROUGHPUT'
Say '=================================================================='
Say ("  started    : {0}" -f ([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')))
Say ("  snapshot   : {0}  (READ ONLY)" -f $snap)
Say ("  build dir  : {0}" -f $build)
Say ''
Say '  NOTHING IS MINED HERE. No template, no share, no block, no pool, no RPC.'
Say '  Both verify modes and both benchmark modes return before any RPC or pool'
Say '  selection in the approved sources, so this run opens no socket.'
Say ''

if (-not [System.IO.Directory]::Exists($snap)) { throw "$snap is not a directory" }
if (-not [System.IO.File]::Exists((Join-Path $snap 'Cargo.toml'))) { throw "$snap has no Cargo.toml" }

# The build directory must be outside the snapshot. A build inside it would
# change the tree this script exists to leave alone.
$snapN  = $snap.TrimEnd('\') + '\'
$buildN = $build.TrimEnd('\') + '\'
if ($buildN.StartsWith($snapN, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw ("the build directory is inside the approved snapshot ($build). Building there would " +
           "modify the tree this script is measuring. Choose a path outside it.")
}

# ---------------------------------------------------------------------------
# M0xx  the tree, before
# ---------------------------------------------------------------------------
Say '-- M0xx  the approved tree, before anything is built --'
$before = Get-SourceDigest -Dir $snap
Record -Id 'M001' -What 'the approved snapshot source digest was taken' -Verdict 'NOTED' -Detail $before
$targetInside = Test-Path -LiteralPath (Join-Path $snap 'target')
Record -Id 'M002' -What 'no target directory inside the snapshot to begin with' `
    -Verdict $(if ($targetInside) { 'HOLD' } else { 'PASS' }) `
    -Detail $(if ($targetInside) { 'a target directory already exists inside the approved tree' } else { '' })
Say ''

# ---------------------------------------------------------------------------
# M1xx  build, outside the tree
# ---------------------------------------------------------------------------
$vh  = Join-Path $build 'release\veltrishash.exe'
$gpu = Join-Path $build 'release\gpu-miner.exe'

if ($SkipBuild) {
    Say '-- M1xx  build skipped (-SkipBuild) --'
    Record -Id 'M101' -What 'veltrishash.exe is present' -Verdict $(if (Test-Path -LiteralPath $vh) { 'PASS' } else { 'FAIL' }) -Detail $vh
    Record -Id 'M102' -What 'gpu-miner.exe is present' -Verdict $(if (Test-Path -LiteralPath $gpu) { 'PASS' } else { 'FAIL' }) -Detail $gpu
} else {
    Say '-- M1xx  building from the approved tree, into a directory outside it --'
    Say '  cargo build --release --offline --locked --manifest-path <snapshot>\Cargo.toml'
    Say '              --target-dir <outside> --bin veltrishash --bin gpu-miner'
    Say '  --offline and --locked, so no dependency is resolved or upgraded by this run.'
    Say ''
    $cargo = (Get-Command cargo -ErrorAction SilentlyContinue)
    if ($null -eq $cargo) {
        Record -Id 'M100' -What 'cargo is on PATH' -Verdict 'FAIL' -Detail 'cargo was not found'
    } else {
        $cargoArgs = @(
            'build', '--release', '--offline', '--locked',
            '--manifest-path', (Join-Path $snap 'Cargo.toml'),
            '--target-dir', $build,
            '--bin', 'veltrishash', '--bin', 'gpu-miner')
        if ($VcVars -ne '') {
            if (-not [System.IO.File]::Exists($VcVars)) { throw "-VcVars was given and $VcVars is not a file" }
            Say ("  MSVC environment : {0}" -f $VcVars)
            # A .cmd FILE rather than a /c command line. Start-Process joins
            # its ArgumentList with spaces, so a command line carrying quotes,
            # && and paths with spaces in them does not survive the trip. A
            # file does, and it can be read afterwards to see exactly what ran.
            $bat = Join-Path ([System.IO.Path]::GetTempPath()) (
                'veltris-accept-build-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10) + '.cmd')
            $batText = ("@echo off`r`n" +
                        ('call "{0}" >nul' -f $VcVars) + "`r`n" +
                        'if errorlevel 1 exit /b 1' + "`r`n" +
                        ('"{0}" {1}' -f $cargo.Source,
                         ((@($cargoArgs) | ForEach-Object { '"' + $_ + '"' }) -join ' ')) + "`r`n" +
                        'exit /b %ERRORLEVEL%' + "`r`n")
            [System.IO.File]::WriteAllText($bat, $batText,
                (New-Object System.Text.UTF8Encoding($false)))
            Say ('  build script     : ' + $bat)
            $r = Invoke-Tool -Exe (Join-Path $env:SystemRoot 'System32\cmd.exe') `
                    -TimeoutMs $BuildTimeoutMs -Arguments @('/c', $bat)
            try { Remove-Item -LiteralPath $bat -Force -ErrorAction SilentlyContinue } catch { }
        } else {
            $r = Invoke-Tool -Exe $cargo.Source -TimeoutMs $BuildTimeoutMs -Arguments $cargoArgs
        }
        $tail = @($r.Text -split "`r?`n" | Where-Object { $_ -ne '' })
        $tail = @($tail | Select-Object -Last 6)
        Record -Id 'M100' -What 'the build completed' `
            -Verdict $(if ($r.Exit -eq 0) { 'PASS' } else { 'FAIL' }) `
            -Detail (("exit {0}; last lines: " -f $r.Exit) + (@($tail) -join ' | '))
        Record -Id 'M101' -What 'veltrishash.exe was produced' -Verdict $(if (Test-Path -LiteralPath $vh) { 'PASS' } else { 'FAIL' }) -Detail $vh
        Record -Id 'M102' -What 'gpu-miner.exe was produced' -Verdict $(if (Test-Path -LiteralPath $gpu) { 'PASS' } else { 'FAIL' }) -Detail $gpu
    }
}
Say ''

# ---------------------------------------------------------------------------
# M2xx  the tree is unchanged
# ---------------------------------------------------------------------------
Say '-- M2xx  the approved tree after the build --'
$after = Get-SourceDigest -Dir $snap
Record -Id 'M201' -What 'the approved snapshot source digest is unchanged' `
    -Verdict $(if ($after -ceq $before) { 'PASS' } else { 'FAIL' }) `
    -Detail ("before {0} after {1}" -f $before, $after)
Record -Id 'M202' -What 'no target directory was created inside the snapshot' `
    -Verdict $(if (Test-Path -LiteralPath (Join-Path $snap 'target')) { 'FAIL' } else { 'PASS' })
Say ''

# ---------------------------------------------------------------------------
# M3xx  CPU correctness
# ---------------------------------------------------------------------------
Say '-- M3xx  CPU correctness: veltrishash against the frozen table --'
$cpuNames = New-Object 'System.Collections.Generic.List[string]'
$cpuDigests = @{}
if (Test-Path -LiteralPath $vh) {
    $rv = Invoke-Tool -Exe $vh -Arguments @('--verify') -TimeoutMs 900000
    Record -Id 'M301' -What 'veltrishash --verify exits 0' `
        -Verdict $(if ($rv.Exit -eq 0) { 'PASS' } else { 'FAIL' }) `
        -Detail ("exit {0}" -f $rv.Exit)
    foreach ($l in ($rv.Text -split "`r?`n")) { if ($l.Trim() -ne '') { Say ('    | ' + $l) } }

    # name -> digest, from the paste-ready block --test-vectors prints.
    $rt = Invoke-Tool -Exe $vh -Arguments @('--test-vectors') -TimeoutMs 900000
    foreach ($m in [regex]::Matches($rt.Text, '\("([^"]+)",\s*"([0-9a-f]{64})"\),')) {
        $nm = $m.Groups[1].Value
        if (-not $cpuDigests.ContainsKey($nm)) {
            $cpuDigests[$nm] = $m.Groups[2].Value
            [void]$cpuNames.Add($nm)
        }
    }
    Record -Id 'M302' -What 'veltrishash --test-vectors names its vectors and their digests' `
        -Verdict $(if ($cpuNames.Count -gt 0) { 'PASS' } else { 'FAIL' }) `
        -Detail ("{0} vector(s): {1}" -f $cpuNames.Count, (@($cpuNames.ToArray()) -join ', '))
} else {
    Record -Id 'M301' -What 'veltrishash --verify ran' -Verdict 'FAIL' -Detail 'the binary is not there'
}
Say ''

# ---------------------------------------------------------------------------
# M4xx  GPU correctness
# ---------------------------------------------------------------------------
Say '-- M4xx  GPU correctness: gpu-miner --verify-gpu against the same table --'
$gpuOk = New-Object 'System.Collections.Generic.List[string]'
$gpuFailed = New-Object 'System.Collections.Generic.List[string]'
if (Test-Path -LiteralPath $gpu) {
    $rg = Invoke-Tool -Exe $gpu -Arguments @('--verify-gpu') -TimeoutMs 900000
    foreach ($l in ($rg.Text -split "`r?`n")) { if ($l.Trim() -ne '') { Say ('    | ' + $l) } }
    foreach ($m in [regex]::Matches($rg.Text, '(?m)^\s*ok\s+(\S+)\s*$')) { [void]$gpuOk.Add($m.Groups[1].Value) }
    foreach ($m in [regex]::Matches($rg.Text, '(?m)^\s*FAIL\s+(\S+)\s*$')) { [void]$gpuFailed.Add($m.Groups[1].Value) }
    Record -Id 'M401' -What 'gpu-miner --verify-gpu exits 0' `
        -Verdict $(if ($rg.Exit -eq 0) { 'PASS' } else { 'FAIL' }) -Detail ("exit {0}" -f $rg.Exit)
    Record -Id 'M402' -What 'it reports that the backend reproduces VeltrisHash bit-for-bit' `
        -Verdict $(if ($rg.Text -match 'reproduces VeltrisHash bit-for-bit') { 'PASS' } else { 'FAIL' })
    Record -Id 'M403' -What 'no vector failed on the GPU' `
        -Verdict $(if ($gpuFailed.Count -eq 0) { 'PASS' } else { 'FAIL' }) `
        -Detail (@($gpuFailed.ToArray()) -join ', ')
    Record -Id 'M404' -What 'the run opened no socket: it printed no RPC or pool target' `
        -Verdict $(if ($rg.Text -match 'solo @|pool @') { 'FAIL' } else { 'PASS' })
} else {
    Record -Id 'M401' -What 'gpu-miner --verify-gpu ran' -Verdict 'FAIL' -Detail 'the binary is not there'
}
Say ''

# ---------------------------------------------------------------------------
# M5xx  THE CROSS-CHECK
# ---------------------------------------------------------------------------
Say '-- M5xx  the cross-check: the two backends covered the same vectors --'
Say '  Each gate compares its own digest against the SAME frozen table'
Say '  (expected_digest(name) in the approved sources). So a name that passed on'
Say '  both backends produced the frozen digest on both, and therefore the same'
Say '  digest on both. That is the reasoning; neither gate prints a digest when'
Say '  it passes, so this is not a direct byte comparison and is not claimed as'
Say '  one.'
Say ''
$cpuSet = @($cpuNames.ToArray() | Sort-Object)
$gpuSet = @($gpuOk.ToArray() | Sort-Object)
$onlyCpu = @($cpuSet | Where-Object { $gpuSet -notcontains $_ })
$onlyGpu = @($gpuSet | Where-Object { $cpuSet -notcontains $_ })
Record -Id 'M501' -What 'both backends were measured over at least one vector' `
    -Verdict $(if (@($cpuSet).Count -gt 0 -and @($gpuSet).Count -gt 0) { 'PASS' } else { 'FAIL' }) `
    -Detail ("cpu {0}, gpu {1}" -f @($cpuSet).Count, @($gpuSet).Count)
Record -Id 'M502' -What 'every vector the CPU computed also passed on the GPU' `
    -Verdict $(if (@($onlyCpu).Count -eq 0 -and @($cpuSet).Count -gt 0) { 'PASS' } else { 'FAIL' }) `
    -Detail ("CPU only: " + (@($onlyCpu) -join ', '))
Record -Id 'M503' -What 'and the GPU passed no vector the CPU did not compute' `
    -Verdict $(if (@($onlyGpu).Count -eq 0) { 'PASS' } else { 'FAIL' }) `
    -Detail ("GPU only: " + (@($onlyGpu) -join ', '))
Record -Id 'M504' -What 'the two name sets are equal' `
    -Verdict $(if ((@($cpuSet) -join '|') -ceq (@($gpuSet) -join '|') -and @($cpuSet).Count -gt 0) { 'PASS' } else { 'FAIL' }) `
    -Detail ("cpu: " + (@($cpuSet) -join ', ') + " || gpu: " + (@($gpuSet) -join ', '))
Say ''

# ---------------------------------------------------------------------------
# M6xx  throughput, optional, still offline
# ---------------------------------------------------------------------------
if ($IncludeBenchmark) {
    Say '-- M6xx  throughput: each backend''s own bounded benchmark --'
    Say '  Bounded by the approved code, not by this script: the CPU benchmark'
    Say '  measures fixed tiers and the GPU benchmark keeps each launch to one'
    Say '  hash per context so the Windows TDR watchdog is respected. Neither'
    Say '  fetches a template, and neither submits anything.'
    Say ''
    if (Test-Path -LiteralPath $vh) {
        $rb = Invoke-Tool -Exe $vh -Arguments @('--benchmark') -TimeoutMs 900000
        foreach ($l in ($rb.Text -split "`r?`n")) { if ($l.Trim() -ne '') { Say ('    | ' + $l) } }
        Record -Id 'M601' -What 'the CPU benchmark completed' `
            -Verdict $(if ($rb.Exit -eq 0) { 'PASS' } else { 'FAIL' }) -Detail ("exit {0}" -f $rb.Exit)
    }
    if (Test-Path -LiteralPath $gpu) {
        $rgb = Invoke-Tool -Exe $gpu -Arguments @('--benchmark') -TimeoutMs 900000
        foreach ($l in ($rgb.Text -split "`r?`n")) { if ($l.Trim() -ne '') { Say ('    | ' + $l) } }
        Record -Id 'M602' -What 'the GPU benchmark completed' `
            -Verdict $(if ($rgb.Exit -eq 0) { 'PASS' } else { 'FAIL' }) -Detail ("exit {0}" -f $rgb.Exit)
        Record -Id 'M603' -What 'and it contacted no node or pool' `
            -Verdict $(if ($rgb.Text -match 'solo @|pool @') { 'FAIL' } else { 'PASS' })
    }
    Say ''
} else {
    Say '-- M6xx  throughput not measured (-IncludeBenchmark was not given) --'
    Say ''
}

# ---------------------------------------------------------------------------
# The verdict
# ---------------------------------------------------------------------------
Say '-- RESULT --'
$fails = @($script:Checks.ToArray() | Where-Object { $_.Verdict -eq 'FAIL' })
$holds = @($script:Checks.ToArray() | Where-Object { $_.Verdict -eq 'HOLD' })
Say ("  {0} check(s): {1} failed, {2} on hold" -f $script:Checks.Count, @($fails).Count, @($holds).Count)
Say ''
if (@($fails).Count -eq 0 -and @($holds).Count -eq 0) {
    Say '  CORRECTNESS ESTABLISHED for both backends, over the frozen vectors, with'
    Say '  the approved tree unchanged.'
} else {
    Say '  NOT ESTABLISHED. The failures above are the result; nothing here is'
    Say '  rounded up to a pass.'
    foreach ($f in @($fails)) { Say ('    FAIL  ' + $f.Id + '  ' + $f.What) }
    foreach ($h in @($holds)) { Say ('    HOLD  ' + $h.Id + '  ' + $h.What) }
}
Say ''
Say '  WHAT IS STILL NOT ESTABLISHED, and no run of this script will establish it:'
Say '    * that either backend can mine a block. Nothing was mined.'
Say '    * that a share would be accepted. Nothing was submitted.'
Say '    * stability, thermals, or behaviour over hours. Nothing ran that long.'
Say '    * that a pool or a node would accept this miner. Neither was contacted.'
Say '  Those need an authorized network test, and they are a separate decision.'
Say ''

if ($EvidenceFile -ne '') {
    Add-Content -LiteralPath $EvidenceFile -Value (($script:Lines.ToArray() -join "`r`n") + "`r`n")
    Write-Host ("  transcript appended to {0}" -f $EvidenceFile)
}
Write-Host ("acceptance: checks={0} failed={1} hold={2}" -f $script:Checks.Count, @($fails).Count, @($holds).Count)
if (@($fails).Count -gt 0) { exit 1 }
if (@($holds).Count -gt 0) { exit 2 }
exit 0
