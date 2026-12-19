<#
.SYNOPSIS
    The regression runner's argument encoding, proven against a native argv.

.DESCRIPTION
    THE DEFECT THIS COVERS IS IN THE RUNNER ITSELF. It started every suite
    with `Start-Process -ArgumentList @($Arguments)`, and Windows PowerShell
    5.1 joins that array with single spaces into one raw command line. The
    child re-splits it on whitespace, so an argument holding a space arrives
    as two.

    WHY A NATIVE FIXTURE AND NOT A STRING COMPARISON. Nothing observable
    inside PowerShell shows this: the array is correct, the splat is correct,
    and the damage happens in CreateProcess. The only witness is a process
    that reports the argv it was handed. So this suite builds a twenty-line
    C# console program with the in-box .NET Framework compiler -- no
    third-party binary, nothing downloaded -- which prints its argument count,
    each argument, and THE UTF-16 HEX of each argument.

    The hex matters. The first version of this measurement compared the
    printed text and reported a Unicode path as mangled; the argument was
    fine and the console codepage was not. A value compared as bytes cannot
    be made to look right or wrong by whatever encoding a transcript is read
    with.

    IT TESTS THE CODE THAT RUNS. VeltrisArgv.ps1 is dot-sourced here and
    dot-sourced by the runner. A second copy of an escaping rule is a second
    escaping rule, which is the shape of the defect two directories over.

.PARAMETER ArgvLib
    VeltrisArgv.ps1 -- the encoder under test.

.PARAMETER RunnerPath
    Invoke-VeltrisRegression.ps1, checked statically for the array form.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ArgvLib,
    [Parameter(Mandatory = $true)][string]$RunnerPath,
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
    if ($Ok) { $script:Pass++; Write-Host ("  PASS  {0}  {1}" -f $Id, $What) }
    else { $script:Fail++; Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "`n          $Detail" } else { '' })) }
}

$lib = [System.IO.Path]::GetFullPath($ArgvLib)
$runner = [System.IO.Path]::GetFullPath($RunnerPath)
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-argv-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10))
[void][System.IO.Directory]::CreateDirectory($work)

Write-Host ''
Write-Host '=== VELTRIS REGRESSION RUNNER ARGUMENT ENCODING ==='
Write-Host ("  encoder : {0}" -f $lib)
Write-Host ("  runner  : {0}" -f $runner)
Write-Host ("  work    : {0}" -f $work)
Write-Host ''

try {
    # -----------------------------------------------------------------------
    # AE0xx  the encoder is present, loads, and is the one the runner uses
    # -----------------------------------------------------------------------
    Write-Host '-- AE0xx  the encoder, and the runner that must use it --'
    Test-Id 'AE001' 'VeltrisArgv.ps1 exists' (Test-Path -LiteralPath $lib -PathType Leaf) $lib
    if (-not (Test-Path -LiteralPath $lib -PathType Leaf)) { throw 'no encoder to test' }
    . $lib
    Test-Id 'AE002' 'and defines Get-VeltrisWin32CommandLine' (
        $null -ne (Get-Command -Name 'Get-VeltrisWin32CommandLine' -ErrorAction SilentlyContinue))
    Test-Id 'AE003' 'and defines Add-VeltrisArgumentList' (
        $null -ne (Get-Command -Name 'Add-VeltrisArgumentList' -ErrorAction SilentlyContinue))

    # The static check, with COMMENTS STRIPPED FIRST. The runner's own
    # explanation of the defect quotes the defective line, so a scan of the
    # raw text matches that comment and reports a defect that is not there.
    # A scan of your own source has your own source as an adversary.
    $runnerText = [System.IO.File]::ReadAllText($runner)
    $codeLines = New-Object System.Collections.Generic.List[string]
    foreach ($ln in ($runnerText -split "`r?`n")) {
        $t = $ln.TrimStart()
        if ($t.StartsWith('#')) { continue }
        [void]$codeLines.Add($ln)
    }
    $code = ($codeLines.ToArray() -join "`n")
    Test-Id 'AE010' 'the runner no longer assigns an ARRAY to ArgumentList' (
        -not ($code -match "ArgumentList'\]\s*=\s*@\(")) (
        'found the array form in non-comment code')
    Test-Id 'AE011' 'the runner dot-sources the encoder' ($code -match '\.\s+\$script:ArgvLib')
    Test-Id 'AE012' 'and refuses to run at all if the encoder is missing' (
        $code -match 'VeltrisArgv\.ps1 is not beside this runner')
    Test-Id 'AE013' 'and routes its arguments through Add-VeltrisArgumentList' (
        $code -match 'Add-VeltrisArgumentList -Splat')
    # The encoder is the only place the escaping rule exists.
    $libText = [System.IO.File]::ReadAllText($lib)
    Test-Id 'AE014' 'the encoder declares AllowEmptyString, without which an empty argument cannot bind' (
        $libText -match '\[AllowEmptyString\(\)\]')

    # -----------------------------------------------------------------------
    # AE1xx  the encoded text itself, for vectors whose answer is known
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- AE1xx  the encoded command line, exact text --'
    $v = @(
        @{ id = 'AE101'; args = @('-NoProfile', 'plain');        want = '-NoProfile plain';        why = 'nothing special is left unquoted' },
        @{ id = 'AE102'; args = @('a b');                        want = '"a b"';                   why = 'a space is quoted' },
        @{ id = 'AE103'; args = @('');                           want = '""';                      why = 'an empty argument becomes a quoted nothing' },
        @{ id = 'AE104'; args = @('', '');                       want = '"" ""';                   why = 'two empty arguments stay two' },
        @{ id = 'AE105'; args = @('"');                          want = '"\""';                    why = 'a bare quote is escaped' },
        @{ id = 'AE106'; args = @('C:\dir\');                    want = 'C:\dir\';                 why = 'a trailing backslash with no quoting needed is left alone' },
        @{ id = 'AE107'; args = @('C:\a b\');                    want = '"C:\a b\\"';              why = 'a trailing backslash inside quotes is doubled' },
        @{ id = 'AE108'; args = @('C:\a b\\');                   want = '"C:\a b\\\\"';            why = 'two trailing backslashes become four' },
        @{ id = 'AE109'; args = @('say "hi" now');               want = '"say \"hi\" now"';        why = 'embedded quotes are escaped, the spaces force quoting' },
        @{ id = 'AE110'; args = @('a\"b');                       want = '"a\\\"b"';                why = 'a backslash before a quote becomes 2N+1' },
        @{ id = 'AE111'; args = @("tab`there");                  want = "`"tab`there`"";           why = 'a tab is a separator too, so it is quoted' }
    )
    foreach ($c in $v) {
        $got = Get-VeltrisWin32CommandLine -Arguments ([string[]]$c.args)
        Test-Id $c.id ("{0}  ->  {1}" -f $c.why, $c.want) ($got -ceq $c.want) ("got: [" + $got + "]")
    }
    Test-Id 'AE120' 'an empty argument vector encodes to an empty string' (
        (Get-VeltrisWin32CommandLine -Arguments ([string[]]@())) -ceq '')
    Test-Id 'AE121' 'a null argument vector encodes to an empty string rather than throwing' (
        (Get-VeltrisWin32CommandLine -Arguments $null) -ceq '')

    # Add-VeltrisArgumentList: no key at all for nothing to pass, because
    # Start-Process rejects an empty ArgumentList.
    $sp1 = @{ FilePath = 'x' }
    $null = Add-VeltrisArgumentList -Splat $sp1 -Arguments ([string[]]@())
    Test-Id 'AE130' 'an empty vector adds no ArgumentList key, which Start-Process would reject' (
        -not $sp1.ContainsKey('ArgumentList'))
    $sp2 = @{ FilePath = 'x' }
    $null = Add-VeltrisArgumentList -Splat $sp2 -Arguments ([string[]]@('a b', 'c'))
    Test-Id 'AE131' 'a non-empty vector adds ONE string, not an array' (
        $sp2.ContainsKey('ArgumentList') -and ($sp2['ArgumentList'] -is [string])) (
        'type: ' + $(if ($sp2.ContainsKey('ArgumentList')) { $sp2['ArgumentList'].GetType().FullName } else { '(absent)' }))
    Test-Id 'AE132' 'and that string is the encoded command line' ($sp2['ArgumentList'] -ceq '"a b" c')

    # -----------------------------------------------------------------------
    # The fixture. Built here, from source written here.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- AE2xx  a native process reports the argv it actually received --'
    $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    if (-not (Test-Path -LiteralPath $csc -PathType Leaf)) {
        $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework\v4.0.30319\csc.exe'
    }
    Test-Id 'AE200' 'the in-box .NET Framework compiler is present, so no third-party binary is needed' (
        Test-Path -LiteralPath $csc -PathType Leaf) $csc
    if (-not (Test-Path -LiteralPath $csc -PathType Leaf)) { throw 'no compiler for the argv fixture' }

    $srcPath = Join-Path $work 'VeltrisArgEcho.cs'
    $src = @'
using System;
using System.IO;
using System.Text;
public static class VeltrisArgEcho {
    public static int Main(string[] args) {
        StreamWriter w = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false));
        w.WriteLine("ARGC=" + args.Length);
        for (int i = 0; i < args.Length; i++) {
            w.WriteLine("ARG[" + i + "]=<" + args[i] + ">");
            StringBuilder sb = new StringBuilder();
            byte[] b = Encoding.Unicode.GetBytes(args[i]);
            for (int j = 0; j < b.Length; j++) sb.Append(b[j].ToString("x2"));
            w.WriteLine("HEX[" + i + "]=" + sb.ToString());
        }
        w.WriteLine("RAW=<" + Environment.CommandLine + ">");
        w.Flush();
        return 0;
    }
}
'@
    [System.IO.File]::WriteAllText($srcPath, $src, (New-Object System.Text.ASCIIEncoding))
    $exe = Join-Path $work 'VeltrisArgEcho.exe'
    $cscOut = & $csc /nologo /target:exe ('/out:' + $exe) $srcPath 2>&1 | Out-String
    Test-Id 'AE201' 'the argv fixture builds' (Test-Path -LiteralPath $exe -PathType Leaf) $cscOut

    function Get-ChildArgv {
        <#
          Start the fixture with a vector, through the encoder, and return
          what it received: the count and the UTF-16 hex of each argument.
        #>
        param(
            [Parameter(Mandatory = $true)][string]$Exe,
            [Parameter(Mandatory = $true)][AllowEmptyCollection()][AllowEmptyString()][string[]]$Argv,
            [Parameter(Mandatory = $false)][switch]$UseArrayForm
        )
        $o = Join-Path $work ('r-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
        $sp = @{
            FilePath = $Exe; NoNewWindow = $true; PassThru = $true
            RedirectStandardOutput = $o
        }
        if ($UseArrayForm) {
            # THE OLD, DEFECTIVE FORM, kept here deliberately so this suite
            # can show the difference rather than assert it.
            $sp['ArgumentList'] = @($Argv)
        } else {
            $sp = Add-VeltrisArgumentList -Splat $sp -Arguments $Argv
        }
        try {
            $p = Start-Process @sp -ErrorAction Stop
        } catch {
            return [pscustomobject]@{ Started = $false; Argc = -1; Hex = @(); Text = @(); Error = $_.Exception.Message }
        }
        $null = $p.Handle
        [void]$p.WaitForExit(60000)
        $txt = ''
        if (Test-Path -LiteralPath $o) { $txt = [System.IO.File]::ReadAllText($o, [System.Text.Encoding]::UTF8) }
        $lines = @($txt -split "`r?`n")
        $argc = -1
        $al = @($lines | Where-Object { $_ -like 'ARGC=*' })
        if ($al.Count -gt 0) { $argc = [int](($al[0]) -replace 'ARGC=', '') }
        return [pscustomobject]@{
            Started = $true
            Argc = $argc
            Hex = @($lines | Where-Object { $_ -like 'HEX`[*' } | ForEach-Object { ($_ -split '=', 2)[1] })
            Text = @($lines | Where-Object { $_ -like 'ARG`[*' } | ForEach-Object { ($_ -split '=', 2)[1] })
            Error = ''
        }
    }

    function Get-WantHex {
        param([Parameter(Mandatory = $true)][AllowEmptyCollection()][AllowEmptyString()][string[]]$Argv)
        return @($Argv | ForEach-Object {
            -join ([System.Text.Encoding]::Unicode.GetBytes([string]$_) | ForEach-Object { $_.ToString('x2') })
        })
    }

    function Test-Roundtrip {
        <#
          EXACT ARGUMENT COUNT AND VALUES, which is the whole point: a suite
          that only checked the count would pass on the quote-stripping case.
        #>
        param(
            [Parameter(Mandatory = $true)][string]$IdBase,
            [Parameter(Mandatory = $true)][string]$What,
            [Parameter(Mandatory = $true)][string]$Exe,
            [Parameter(Mandatory = $true)][AllowEmptyCollection()][AllowEmptyString()][string[]]$Argv
        )
        $r = Get-ChildArgv -Exe $Exe -Argv $Argv
        Test-Id ($IdBase + 'a') ($What + ' -- the call starts') $r.Started $r.Error
        if (-not $r.Started) {
            Test-Id ($IdBase + 'b') ($What + ' -- exact count') $false 'did not start'
            Test-Id ($IdBase + 'c') ($What + ' -- every value byte for byte') $false 'did not start'
            return
        }
        Test-Id ($IdBase + 'b') ($What + (' -- exact count ({0})' -f $Argv.Length)) (
            $r.Argc -eq $Argv.Length) ("sent $($Argv.Length), received $($r.Argc): " + (@($r.Text) -join ' | '))
        $want = Get-WantHex -Argv $Argv
        Test-Id ($IdBase + 'c') ($What + ' -- every value byte for byte') (
            ((@($r.Hex) -join '|') -ceq (@($want) -join '|'))) (
            "want " + (@($want) -join ' | ') + "`n          got  " + (@($r.Hex) -join ' | '))
    }

    # A plain control first: if this fails, nothing below means anything.
    Test-Roundtrip -IdBase 'AE21' -What 'a plain argument list' -Exe $exe `
        -Argv ([string[]]@('-NoProfile', '-NonInteractive', 'plain'))

    # -------- script paths with spaces --------
    Write-Host ''
    Write-Host '-- AE3xx  paths with spaces: script, directory, and the executable itself --'
    Test-Roundtrip -IdBase 'AE30' -What 'a SCRIPT path containing spaces' -Exe $exe `
        -Argv ([string[]]@('-NoProfile', '-File', 'C:\Program Files\Veltris\tests\menu e2e.ps1'))
    Test-Roundtrip -IdBase 'AE31' -What 'a DIRECTORY path containing spaces' -Exe $exe `
        -Argv ([string[]]@('-CandidateDir', 'C:\My Candidate\integrated-candidate'))
    Test-Roundtrip -IdBase 'AE32' -What 'the real package file whose name has a space in it' -Exe $exe `
        -Argv ([string[]]@('-Expect', 'launcher.ps1', 'Veltris Launcher.cmd', 'policy\accepted-pins.json'))
    Test-Roundtrip -IdBase 'AE33' -What 'several space-bearing paths at once' -Exe $exe `
        -Argv ([string[]]@('C:\a b\one.ps1', 'C:\c d\two.ps1', 'C:\e f\three.ps1'))

    # -------- an EXECUTABLE path with spaces --------
    $spacedDir = Join-Path $work 'Program Files Mock'
    [void][System.IO.Directory]::CreateDirectory($spacedDir)
    $spacedExe = Join-Path $spacedDir 'Veltris Arg Echo.exe'
    Copy-Item -LiteralPath $exe -Destination $spacedExe
    Test-Id 'AE340' 'the fixture copies to a path with spaces in both the directory and the file name' (
        Test-Path -LiteralPath $spacedExe -PathType Leaf) $spacedExe
    Test-Roundtrip -IdBase 'AE34' -What 'an EXECUTABLE path containing spaces, with space-bearing arguments' `
        -Exe $spacedExe -Argv ([string[]]@('-File', 'C:\My Dir\x.ps1', 'tail'))

    # -------- unicode --------
    Write-Host ''
    Write-Host '-- AE4xx  non-ASCII paths --'
    $uDir = Join-Path $work ("Caf" + [char]0xE9 + " " + [char]0x00DC + "bung")
    [void][System.IO.Directory]::CreateDirectory($uDir)
    $uExe = Join-Path $uDir ("pr" + [char]0xFC + "fung.exe")
    Copy-Item -LiteralPath $exe -Destination $uExe
    Test-Id 'AE400' 'a non-ASCII directory and file name can be created on this machine' (
        Test-Path -LiteralPath $uExe -PathType Leaf) $uExe
    Test-Roundtrip -IdBase 'AE41' -What 'a non-ASCII argument' -Exe $exe `
        -Argv ([string[]]@('-File', ("C:\Caf" + [char]0xE9 + "\pr" + [char]0xFC + "fung.ps1")))
    Test-Roundtrip -IdBase 'AE42' -What 'a non-ASCII argument that also contains a space' -Exe $exe `
        -Argv ([string[]]@('-Dir', ("C:\Caf" + [char]0xE9 + " Dir\pr" + [char]0xFC + "fung one.ps1")))
    Test-Roundtrip -IdBase 'AE43' -What 'a non-ASCII EXECUTABLE path' -Exe $uExe `
        -Argv ([string[]]@('-X', ("w" + [char]0xF6 + "rter")))
    Test-Roundtrip -IdBase 'AE44' -What 'characters outside the ANSI codepage entirely' -Exe $exe `
        -Argv ([string[]]@([char]0x4E2D + [char]0x6587, [char]0x03B1 + [char]0x03B2))

    # -------- quoted arguments --------
    Write-Host ''
    Write-Host '-- AE5xx  arguments that already contain quotes --'
    Test-Roundtrip -IdBase 'AE50' -What 'an argument the caller quoted itself' -Exe $exe `
        -Argv ([string[]]@('-Expect', '"Veltris Launcher.cmd"'))
    Test-Roundtrip -IdBase 'AE51' -What 'a quote in the middle of a value' -Exe $exe `
        -Argv ([string[]]@('-Msg', 'he said "no" twice'))
    Test-Roundtrip -IdBase 'AE52' -What 'an argument that is nothing but a quote' -Exe $exe `
        -Argv ([string[]]@('"', 'after'))
    Test-Roundtrip -IdBase 'AE53' -What 'a JSON fragment, quotes and braces together' -Exe $exe `
        -Argv ([string[]]@('-Json', '{"Mode": "release"}'))

    # -------- empty arguments --------
    Write-Host ''
    Write-Host '-- AE6xx  empty arguments --'
    Test-Roundtrip -IdBase 'AE60' -What 'an empty argument between two others' -Exe $exe `
        -Argv ([string[]]@('-Label', '', '-Tail'))
    Test-Roundtrip -IdBase 'AE61' -What 'an empty argument last' -Exe $exe `
        -Argv ([string[]]@('-Label', ''))
    Test-Roundtrip -IdBase 'AE62' -What 'an empty argument first' -Exe $exe `
        -Argv ([string[]]@('', '-Tail'))
    Test-Roundtrip -IdBase 'AE63' -What 'nothing but empty arguments' -Exe $exe `
        -Argv ([string[]]@('', '', ''))

    # -------- embedded backslashes --------
    Write-Host ''
    Write-Host '-- AE7xx  embedded and trailing backslashes --'
    Test-Roundtrip -IdBase 'AE70' -What 'a trailing backslash on a space-bearing path' -Exe $exe `
        -Argv ([string[]]@('-Dir', 'C:\a b\', '-Next'))
    Test-Roundtrip -IdBase 'AE71' -What 'two trailing backslashes' -Exe $exe `
        -Argv ([string[]]@('-Dir', 'C:\a b\\', '-Next'))
    Test-Roundtrip -IdBase 'AE72' -What 'a UNC path with spaces' -Exe $exe `
        -Argv ([string[]]@('-Share', '\\server name\share name\dir\'))
    Test-Roundtrip -IdBase 'AE73' -What 'a backslash immediately before a quote' -Exe $exe `
        -Argv ([string[]]@('-V', 'a\"b', 'tail'))
    Test-Roundtrip -IdBase 'AE74' -What 'backslashes with no quoting needed at all' -Exe $exe `
        -Argv ([string[]]@('C:\dir\sub\file.ps1'))

    # -------- the exact shape the runner uses --------
    Write-Host ''
    Write-Host '-- AE8xx  the real runner invocations, including from a path with a space --'
    Test-Roundtrip -IdBase 'AE80' -What 'a full PowerShell suite invocation as the runner builds it' -Exe $exe `
        -Argv ([string[]]@('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File',
            'C:\Veltris Dev Cycle\tests\security-blockers.tests.ps1',
            '-CandidateDir', 'C:\Veltris Dev Cycle\integrated candidate'))
    Test-Roundtrip -IdBase 'AE81' -What 'a cargo invocation' -Exe $exe `
        -Argv ([string[]]@('test', '--offline', '--features', 'verify'))
    Test-Roundtrip -IdBase 'AE82' -What 'a node invocation with a space-bearing test path' -Exe $exe `
        -Argv ([string[]]@('tests\entrypoint.test.mjs', '--out', 'C:\My Evidence\run one.txt'))

    # -----------------------------------------------------------------------
    # AE9xx  THE DEFECT ITSELF, still demonstrable. This is what changed.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- AE9xx  the old array form, shown failing the same cases --'
    $bad = [string[]]@('-NoProfile', '-File', 'C:\Program Files\Veltris\menu e2e.ps1')
    $rb = Get-ChildArgv -Exe $exe -Argv $bad -UseArrayForm
    Test-Id 'AE901' 'the ARRAY form splits a space-bearing path into extra arguments' (
        $rb.Started -and $rb.Argc -gt $bad.Length) ("sent $($bad.Length), received $($rb.Argc)")
    Test-Id 'AE902' 'and this suite''s own encoder does not' (
        (Get-ChildArgv -Exe $exe -Argv $bad).Argc -eq $bad.Length)
    $badQ = [string[]]@('-Expect', '"Veltris Launcher.cmd"')
    $rq = Get-ChildArgv -Exe $exe -Argv $badQ -UseArrayForm
    Test-Id 'AE903' 'the ARRAY form keeps the count but STRIPS the quotes, so a count check would pass' (
        $rq.Started -and $rq.Argc -eq $badQ.Length -and
        ((@($rq.Hex) -join '|') -cne (@(Get-WantHex -Argv $badQ) -join '|'))) (
        'got ' + (@($rq.Text) -join ' | '))
    Test-Id 'AE904' 'and the encoder preserves them' (
        (@((Get-ChildArgv -Exe $exe -Argv $badQ).Hex) -join '|') -ceq (@(Get-WantHex -Argv $badQ) -join '|'))
    $badE = [string[]]@('-Label', '', '-Tail')
    $re = Get-ChildArgv -Exe $exe -Argv $badE -UseArrayForm
    Test-Id 'AE905' 'the ARRAY form cannot pass an empty argument at all: Start-Process refuses the call' (
        -not $re.Started -and $re.Error -match 'null or empty') $re.Error
    Test-Id 'AE906' 'and the encoder passes it' (
        (Get-ChildArgv -Exe $exe -Argv $badE).Argc -eq 3)
    $badB = [string[]]@('-Dir', 'C:\a b\', '-Next')
    $rbs = Get-ChildArgv -Exe $exe -Argv $badB -UseArrayForm
    Test-Id 'AE907' 'the ARRAY form splits on the space before a trailing backslash' (
        $rbs.Started -and $rbs.Argc -ne $badB.Length) ("received $($rbs.Argc)")
    Test-Id 'AE908' 'and the encoder keeps the trailing backslash without escaping the closing quote' (
        (@((Get-ChildArgv -Exe $exe -Argv $badB).Hex) -join '|') -ceq (@(Get-WantHex -Argv $badB) -join '|'))

    # -----------------------------------------------------------------------
    # AE92x  A JSON OBJECT AS ONE ARGUMENT, AND THE THIRD MECHANISM.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- AE92x  a JSON object argument, and the call operator that destroys it --'
    #
    # WHY THIS EXISTS. Cycle 25's Priority 1 work added a build-provenance
    # check to the regression runner which handed a compressed JSON object to
    # node as a single argument, written
    #
    #     $out = & node <cli> $spec
    #
    # Windows PowerShell 5.1 strips the double quotes when it builds a native
    # command line. node received {mode:validate,...}, JSON.parse failed at
    # position 1, build provenance could NEVER be established on any run, and
    # the consumer check the whole correction exists for never executed once
    # in the place it was written for.
    #
    # NINETY-SEVEN build-identity assertions and ONE HUNDRED AND FOURTEEN
    # argument-encoding assertions passed while that was true, because not one
    # of them sent a JSON object to a native child. The failure was invisible
    # precisely because it failed CLOSED: nothing passed that should not have,
    # so no assertion anywhere had a reason to complain.
    #
    # THE CALL OPERATOR IS A THIRD MECHANISM. This suite already measures
    # Start-Process -ArgumentList (AE901-AE908) and the encoder. `& exe $arg`
    # is neither, and it had never been measured here.
    $json = @{ mode = 'validate'; pointerPath = 'C:\a b\nlb-current.json'
               expect = @{ runId = 'r-1' } } | ConvertTo-Json -Compress -Depth 6
    $jv = [string[]]@($json)

    $jg = Get-ChildArgv -Exe $exe -Argv $jv
    Test-Id 'AE920' 'the encoder delivers a compressed JSON object as ONE argument, byte for byte' (
        $jg.Started -and $jg.Argc -eq 1 -and
        (@($jg.Hex) -join '|') -ceq (@(Get-WantHex -Argv $jv) -join '|')) (
        'argc ' + $jg.Argc + ', got ' + (@($jg.Text) -join ' | '))

    # THE MUTATION CONTROL. The defective form, run for real against the same
    # fixture, so the difference is measured here rather than asserted.
    $callOut = (& $exe $json 2>$null) | Out-String
    $callArgc = -1
    $callArg = ''
    foreach ($l in @($callOut -split "`r?`n")) {
        if ($l -like 'ARGC=*') { $callArgc = [int]($l -replace 'ARGC=', '') }
        if ($l -like 'ARG`[0`]=*' -and $callArg -eq '') { $callArg = ($l -split '=', 2)[1] }
    }
    if ($callArg.Length -ge 2) { $callArg = $callArg.Substring(1, $callArg.Length - 2) }
    Test-Id 'AE921' 'the CALL OPERATOR strips every double quote from that same object' (
        $callArg -ne '' -and $callArg -cne $json -and $callArg -notmatch '"') (
        'argc ' + $callArgc + ', child received: ' + $callArg)

    Test-Id 'AE922' 'so what the child receives is not JSON at all -- the consequence, not the cosmetics' (
        $(try { $null -eq (($callArg | ConvertFrom-Json)) } catch { $true })) (
        'the mangled text was offered to ConvertFrom-Json')

    # AE923  THE DEFECT SITE. A behavioural test cannot reach a call the
    # runner makes forty minutes into a run, so this reads the file. Comment
    # lines are skipped deliberately: the corrected runner DESCRIBES the
    # defective form in its own comment, and a guard that cannot tell code
    # from a warning about code is a guard that forbids writing the warning.
    # The runner is named by -RunnerPath, which this suite already takes and
    # which the regression runner already passes. Rebuilding the path here
    # by hand -- as this test first did -- is how a guard ends up reading a
    # file nobody ships.
    $runner = $RunnerPath
    $runnerText = ''
    if (Test-Path -LiteralPath $runner -PathType Leaf) {
        $runnerText = [System.IO.File]::ReadAllText($runner)
    }
    $bare = New-Object 'System.Collections.Generic.List[string]'
    foreach ($l in @($runnerText -split "`r?`n")) {
        $t = $l.TrimStart()
        if ($t.StartsWith('#')) { continue }
        if ($t -match '&\s*node\s') { [void]$bare.Add($t) }
    }
    Test-Id 'AE923' 'and the regression runner invokes node through the encoder, never the call operator' (
        $runnerText -ne '' -and $bare.Count -eq 0) (
        $(if ($runnerText -eq '') { 'THE RUNNER COULD NOT BE READ at ' + $runner }
          elseif ($bare.Count -gt 0) { 'A BARE CALL-OPERATOR NODE INVOCATION IS BACK: ' + $bare[0] }
          else { 'no call-operator node invocation in executable lines' }))

} finally {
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
        ("argument-encoding ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
