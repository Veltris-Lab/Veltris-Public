#requires -Version 5.1
<#
.SYNOPSIS
    The package identity: two implementations, held to each other.

.DESCRIPTION
    The identity is computed in two places, and that is deliberate -- the
    launcher must compute it without help, and whoever prepares a release
    must be able to compute it without starting the launcher. Two
    implementations of one definition is also exactly how a definition
    quietly becomes two definitions, so this suite starts the launcher, reads
    what it printed, runs Get-VeltrisPackageIdentity.ps1, and compares.

    It also tests what the TOOL does on its own, because the tool is the one
    a release manager runs and a tool that silently computes a digest over
    fewer files than the launcher checks would produce a number that agrees
    with nothing.

    Everything runs on copies. PI9xx measures that the real candidate was not
    written to.

.PARAMETER CandidateDir
    The integrated candidate. NOT modified.

.PARAMETER ToolPath
    Get-VeltrisPackageIdentity.ps1.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$CandidateDir,
    [Parameter(Mandatory = $true)][string]$ToolPath,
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

$cand = [System.IO.Path]::GetFullPath($CandidateDir)
$tool = [System.IO.Path]::GetFullPath($ToolPath)
$ps   = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'

function Get-TreeDigest {
    param([Parameter(Mandatory = $true)][string]$Dir)
    $sb = New-Object System.Text.StringBuilder
    foreach ($f in (Get-ChildItem -LiteralPath $Dir -Recurse -File | Sort-Object FullName)) {
        [void]$sb.AppendLine(('{0} {1}' -f $f.FullName.Substring($Dir.Length).TrimStart('\'),
            (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()))
    }
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { return ([System.BitConverter]::ToString($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($sb.ToString()))) -replace '-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

$realBefore = Get-TreeDigest -Dir $cand
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-pid-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 12))
[void][System.IO.Directory]::CreateDirectory($work)

function New-Copy {
    param([Parameter(Mandatory = $true)][string]$Name)
    $dst = Join-Path $work $Name
    [void][System.IO.Directory]::CreateDirectory($dst)
    foreach ($f in (Get-ChildItem -LiteralPath $cand -Recurse -File)) {
        $t = Join-Path $dst $f.FullName.Substring($cand.Length).TrimStart('\')
        $td = [System.IO.Path]::GetDirectoryName($t)
        if (-not (Test-Path -LiteralPath $td -PathType Container)) { [void][System.IO.Directory]::CreateDirectory($td) }
        Copy-Item -LiteralPath $f.FullName -Destination $t
    }
    return $dst
}

function Invoke-Child {
    <#
      A child process with its streams going to FILES.

      Not `& $ps ... 2>&1`: that writes the child's stderr into this script's
      error stream, and with $ErrorActionPreference = 'Stop' a child that
      refuses would end the suite instead of being one test's result. A
      refusal is a result here, not an accident.
    #>
    param([Parameter(Mandatory = $true)][string[]]$ChildArgs)
    $o = Join-Path $work ('c-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
    $e = $o + '.err'
    $p = Start-Process -FilePath $ps -ArgumentList $ChildArgs -NoNewWindow -Wait -PassThru `
            -RedirectStandardOutput $o -RedirectStandardError $e
    $null = $p.Handle   # quirk: .ExitCode is $null without an early .Handle read
    $t = ''
    if (Test-Path -LiteralPath $o) { $t += [System.IO.File]::ReadAllText($o) }
    if (Test-Path -LiteralPath $e) { $t += [System.IO.File]::ReadAllText($e) }
    foreach ($x in @($o, $e)) { if (Test-Path -LiteralPath $x) { Remove-Item -LiteralPath $x -Force } }
    return [pscustomobject]@{ Exit = $p.ExitCode; Text = $t }
}

function Invoke-Tool {
    param([Parameter(Mandatory = $true)][string]$Dir, [switch]$WithDetail)
    $a = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $tool, '-CandidateDir', $Dir)
    if ($WithDetail) { $a += '-Detail' }
    $r = Invoke-Child -ChildArgs $a
    $t = $r.Text
    $code = $r.Exit
    $id = ''
    $m = [regex]::Match($t, '(?m)^identity: ([0-9a-f]{64})\s*$')
    if ($m.Success) { $id = $m.Groups[1].Value }
    $cov = ''
    $mc = [regex]::Match($t, 'covered\s+: (\d+) required package file\(s\) \+ (\d+) component')
    if ($mc.Success) { $cov = ('{0}+{1}' -f $mc.Groups[1].Value, $mc.Groups[2].Value) }
    return [pscustomobject]@{ Exit = $code; Identity = $id; Covered = $cov; Flat = ($t -replace '\s+', ' '); Text = $t }
}

function Invoke-Launcher {
    param([Parameter(Mandatory = $true)][string]$Dir)
    # -Development for a development copy. The launcher requires the switch as
    # well as the mode since 2026-11-29 cycle 5, so a start without it would
    # be testing that refusal rather than the identity. Derived from the
    # copy's own release-policy.json so a copy promoted to release mode is
    # still started correctly.
    $childArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
                   (Join-Path $Dir 'launcher.ps1'), '-CheckOnly')
    $rpPath = Join-Path $Dir 'policy\release-policy.json'
    if (Test-Path -LiteralPath $rpPath -PathType Leaf) {
        $modeNow = ''
        try {
            $modeNow = ([string](((Get-Content -LiteralPath $rpPath -Raw) | ConvertFrom-Json).Mode)).Trim().ToLowerInvariant()
        } catch { $modeNow = '' }
        if ($modeNow -eq 'development') { $childArgs += '-Development' }
    }
    $r = Invoke-Child -ChildArgs $childArgs
    $t = $r.Text
    $code = $r.Exit
    $id = ''
    $m = [regex]::Match($t, 'identity\s+([0-9a-f]{64})')
    if ($m.Success) { $id = $m.Groups[1].Value }
    return [pscustomobject]@{ Exit = $code; Identity = $id; Flat = ($t -replace '\s+', ' ') }
}

Write-Host ''
Write-Host '=== VELTRIS PACKAGE IDENTITY -- THE TWO IMPLEMENTATIONS AGREE ==='
Write-Host ("  candidate (read only) : {0}" -f $cand)
Write-Host ''

try {
    # --- PI1xx the two agree ------------------------------------------------
    Write-Host '-- PI1xx  the launcher and the tool compute the same number --'
    $d = New-Copy -Name 'agree'
    $t1 = Invoke-Tool -Dir $d
    $l1 = Invoke-Launcher -Dir $d
    Test-Id 'PI101' 'the tool computes an identity' ($t1.Identity -match '^[0-9a-f]{64}$') ($t1.Flat)
    Test-Id 'PI102' 'the launcher prints one' ($l1.Identity -match '^[0-9a-f]{64}$') ($l1.Flat)
    Test-Id 'PI103' 'and they are the same number' ($t1.Identity -ceq $l1.Identity) ("tool $($t1.Identity) launcher $($l1.Identity)")
    Test-Id 'PI104' 'the tool covers the ten package files and the nineteen components' ($t1.Covered -eq '10+19') ($t1.Covered)
    Test-Id 'PI105' 'and says the package is in development mode' ($t1.Flat -match 'mode : development')
    Test-Id 'PI106' 'and says it is not a signature' ($t1.Flat -match 'NOT A SIGNATURE')

    # --- PI2xx the number moves when the package moves ---------------------
    Write-Host ''
    Write-Host '-- PI2xx  the identity follows the bytes --'
    $d2 = New-Copy -Name 'component-changed'
    Add-Content -LiteralPath (Join-Path $d2 'components\VeltrisToml.ps1') -Value '# one more byte'
    $t2 = Invoke-Tool -Dir $d2
    $l2 = Invoke-Launcher -Dir $d2
    Test-Id 'PI201' 'a changed component changes the identity' ($t2.Identity -cne $t1.Identity) ("$($t2.Identity)")
    Test-Id 'PI202' 'and the launcher agrees with the tool about the new value' ($t2.Identity -ceq $l2.Identity) ("tool $($t2.Identity) launcher $($l2.Identity)")

    # A package file. The launcher refuses to start on a stale manifest, which
    # is a different control and is tested elsewhere; here only the TOOL is
    # asked, because its job is to compute an identity for whatever is there.
    $d3 = New-Copy -Name 'package-file-changed'
    Add-Content -LiteralPath (Join-Path $d3 'policy\release-policy.json') -Value ''
    $t3 = Invoke-Tool -Dir $d3
    Test-Id 'PI203' 'a changed package file changes the identity' ($t3.Identity -cne $t1.Identity) ("$($t3.Identity)")
    Test-Id 'PI204' 'and the tool still computed one' ($t3.Exit -eq 0) ("exit $($t3.Exit)")

    # Reordering SET-MANIFEST.json's component list must not change WHICH
    # LINES go into the digest or their order: they are sorted, so the
    # identity is about contents, not about the order a composer happened to
    # write them in.
    #
    # The identity itself DOES change, and must: SET-MANIFEST.json is one of
    # the required package files, so rewriting it changes its own bytes. (My
    # first version of this test asserted the identity was unchanged and
    # failed for exactly that reason -- the test was wrong, not the tool.) So
    # the property is asserted where it lives: the C lines.
    $d4 = New-Copy -Name 'components-reordered'
    $smP = Join-Path $d4 'components\SET-MANIFEST.json'
    $smD = (Get-Content -LiteralPath $smP -Raw) | ConvertFrom-Json
    $rev = @(@($smD.Components))
    [array]::Reverse($rev)
    $smD.Components = $rev
    [System.IO.File]::WriteAllText($smP, (($smD | ConvertTo-Json -Depth 12) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $t4 = Invoke-Tool -Dir $d4 -WithDetail
    $tOrig = Invoke-Tool -Dir $d -WithDetail
    function Get-CLines {
        param([Parameter(Mandatory = $true)][string]$Text)
        return @([regex]::Matches($Text, '(?m)^\s+C\s+(.+?)\s+([0-9a-f]{64})\s*$') |
                 ForEach-Object { $_.Groups[1].Value + ' ' + $_.Groups[2].Value })
    }
    $cRev = Get-CLines -Text $t4.Text
    $cOrd = Get-CLines -Text $tOrig.Text
    Test-Id 'PI205' 'reordering the component list does not reorder the hashed lines' `
        ((@($cRev) -join '|') -ceq (@($cOrd) -join '|')) `
        ("reordered: " + (@($cRev) -join ' ; ') + " || original: " + (@($cOrd) -join ' ; '))
    Test-Id 'PI206' 'and the covered counts are unchanged' ($t4.Covered -eq $t1.Covered) ($t4.Covered)
    Test-Id 'PI207' 'but the identity does change, because SET-MANIFEST.json is itself pinned' `
        ($t4.Identity -cne $t1.Identity) ("$($t4.Identity)")

    # --- PI3xx the tool fails closed ---------------------------------------
    Write-Host ''
    Write-Host '-- PI3xx  the tool refuses rather than computing something smaller --'
    $d5 = New-Copy -Name 'required-list-unreadable'
    $lp = Join-Path $d5 'launcher.ps1'
    $txt = [System.IO.File]::ReadAllText($lp)
    $txt = $txt.Replace('$script:RequiredPackageFiles = @(', '$script:RequiredPackageFilesXX = @(')
    [System.IO.File]::WriteAllText($lp, $txt, (New-Object System.Text.UTF8Encoding($false)))
    $t5 = Invoke-Tool -Dir $d5
    Test-Id 'PI301' 'a required-file list it cannot find is a refusal' ($t5.Exit -ne 0) ("exit $($t5.Exit)")
    Test-Id 'PI302' 'and it says it will not fall back to a list of its own' ($t5.Flat -match 'will not fall back to a list of its own')

    # A shortened list must produce a DIFFERENT number and a smaller count --
    # which is what proves the tool reads the launcher's list rather than
    # carrying one.
    $d6 = New-Copy -Name 'required-list-shortened'
    $lp6 = Join-Path $d6 'launcher.ps1'
    $txt6 = [System.IO.File]::ReadAllText($lp6)
    # Rewrite the whole literal array rather than deleting lines from it: an
    # exact-text edit is a test that breaks when a comma moves, and this
    # suite is about the tool, not about the launcher's formatting.
    $shortList = ("`$script:RequiredPackageFiles = @(" + "`r`n" +
                  "    'launcher.ps1'," + "`r`n" +
                  "    'policy\VeltrisComponentSet.ps1'," + "`r`n" +
                  "    'policy\accepted-pins.json'" + "`r`n" + ")")
    # Spliced by index rather than through Regex.Replace: the replacement text
    # starts with '$', which Replace would read as a group reference.
    $mArr = [regex]::Match($txt6, '\$script:RequiredPackageFiles\s*=\s*@\([^)]*\)',
        [System.Text.RegularExpressions.RegexOptions]::Singleline)
    if (-not $mArr.Success) { throw 'the required-file array could not be located for the shortening test' }
    $txt6 = $txt6.Substring(0, $mArr.Index) + $shortList + $txt6.Substring($mArr.Index + $mArr.Length)
    [System.IO.File]::WriteAllText($lp6, $txt6, (New-Object System.Text.UTF8Encoding($false)))
    $t6 = Invoke-Tool -Dir $d6
    Test-Id 'PI303' 'a shortened required list is read as shortened' ($t6.Covered -ne $t1.Covered) `
        ("shortened '$($t6.Covered)' original '$($t1.Covered)'")
    Test-Id 'PI304' 'and it computes a different identity, so the tool is not carrying its own list' `
        ($t6.Identity -cne $t1.Identity -and $t6.Identity -match '^[0-9a-f]{64}$') ("$($t6.Identity)")

    $d7 = New-Copy -Name 'file-missing'
    Remove-Item -LiteralPath (Join-Path $d7 'components\node.toml.public-testnet-tor-template') -Force
    $t7 = Invoke-Tool -Dir $d7
    Test-Id 'PI305' 'a file the package names and does not have is a refusal' ($t7.Exit -ne 0) ("exit $($t7.Exit)")
    Test-Id 'PI306' 'and it names the missing file' ($t7.Flat -match 'node\.toml\.public-testnet-tor-template')
    Test-Id 'PI307' 'and explains that a partial digest would never match' ($t7.Flat -match 'will never match the one published')

    $d8 = New-Copy -Name 'set-manifest-gone'
    Remove-Item -LiteralPath (Join-Path $d8 'components\SET-MANIFEST.json') -Force
    $t8 = Invoke-Tool -Dir $d8
    Test-Id 'PI308' 'a missing SET-MANIFEST.json is a refusal' ($t8.Exit -ne 0) ("exit $($t8.Exit)")

    # A COMMENT CONTAINING A CLOSING PARENTHESIS, inside the array.
    #
    # The first version of this tool matched the array with `@\(([^)]*)\)`,
    # which stops at the first `)`. A comment like "# (see the note above)"
    # placed after two entries made it read TWO of three and say nothing --
    # measured, not supposed: the old pattern returned 2 of 3 on a three-entry
    # array. That is a parser quietly returning a shorter list, which is the
    # same shape as the defect this whole mechanism exists to stop.
    $d9 = New-Copy -Name 'paren-in-a-comment'
    $lp9 = Join-Path $d9 'launcher.ps1'
    $txt9 = [System.IO.File]::ReadAllText($lp9)
    $needle = "`$script:RequiredPackageFiles = @("
    $at = $txt9.IndexOf($needle)
    if ($at -lt 0) {
        Test-Id 'PI309' 'the array opening was found, so this case could be built' $false 'not found'
    } else {
        # Put the comment AFTER the first two entries, which is where it did
        # real damage, rather than at the top where the old parser happened to
        # read zero and throw.
        $eol = $txt9.IndexOf("`n", $at)
        $afterTwo = $txt9.IndexOf("`n", $txt9.IndexOf("`n", $eol + 1) + 1)
        $txt9 = $txt9.Substring(0, $afterTwo + 1) + "    # (see the note above)`n" + $txt9.Substring($afterTwo + 1)
        [System.IO.File]::WriteAllText($lp9, $txt9, (New-Object System.Text.UTF8Encoding($false)))
        $t9p = Invoke-Tool -Dir $d9
        Test-Id 'PI309' 'a comment containing ")" inside the array does not shorten the list' `
            ($t9p.Covered -eq $t1.Covered) ("covered '$($t9p.Covered)', expected '$($t1.Covered)'")
        Test-Id 'PI310' 'and an identity is still computed' ($t9p.Identity -match '^[0-9a-f]{64}$') ($t9p.Flat)
        Test-Id 'PI311' 'and it differs, because launcher.ps1 own bytes changed' `
            ($t9p.Identity -cne $t1.Identity) ("$($t9p.Identity)")
    }

    # An array that is never closed by a line containing only ")" must refuse
    # rather than read to the end of the file.
    $d10 = New-Copy -Name 'array-never-closed'
    $lp10 = Join-Path $d10 'launcher.ps1'
    $txt10 = [System.IO.File]::ReadAllText($lp10)
    $txt10 = $txt10.Replace("    'components\node.toml.public-testnet-tor-template'`n)", "    'components\node.toml.public-testnet-tor-template'")
    [System.IO.File]::WriteAllText($lp10, $txt10, (New-Object System.Text.UTF8Encoding($false)))
    $t10 = Invoke-Tool -Dir $d10
    Test-Id 'PI312' 'an array with no closing line of its own is a refusal' ($t10.Exit -ne 0) ("exit $($t10.Exit)")

    # --- PI4xx what the detail view shows ----------------------------------
    Write-Host ''
    Write-Host '-- PI4xx  the detail view shows what was covered --'
    $t9 = Invoke-Tool -Dir $d -WithDetail
    Test-Id 'PI401' 'the detail view computes the same identity' ($t9.Identity -ceq $t1.Identity)
    $pLines = @([regex]::Matches($t9.Text, '(?m)^\s+P\s+.+?\s+[0-9a-f]{64}\s*$') | ForEach-Object { $_.Value })
    $cLines = @([regex]::Matches($t9.Text, '(?m)^\s+C\s+.+?\s+[0-9a-f]{64}\s*$') | ForEach-Object { $_.Value })
    Test-Id 'PI402' 'and lists one P line per required package file' (@($pLines).Count -eq 10) ("$(@($pLines).Count)")
    Test-Id 'PI403' 'and one C line per component' (@($cLines).Count -eq 19) ("$(@($cLines).Count)")
    $names = @([regex]::Matches($t9.Text, '(?m)^\s+([CP])\s+(.+?)\s+[0-9a-f]{64}\s*$') |
                ForEach-Object { $_.Groups[1].Value + "`t" + $_.Groups[2].Value })
    $sorted = New-Object System.Collections.ArrayList
    foreach ($x in $names) { [void]$sorted.Add($x) }
    $sorted.Sort([System.StringComparer]::Ordinal)
    Test-Id 'PI404' 'and the hashed lines are printed in the order they were hashed' `
        ((@($names) -join '|') -ceq (@($sorted.ToArray()) -join '|')) `
        ("as printed: " + (@($names) -join ' ; '))

    # --- PI9xx nothing was written -----------------------------------------
    Write-Host ''
    Write-Host '-- PI9xx  the real candidate was not written to --'
    Test-Id 'PI901' 'the real candidate is byte-identical' ((Get-TreeDigest -Dir $cand) -ceq $realBefore)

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
        ("package-identity ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
