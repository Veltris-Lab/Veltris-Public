<#
.SYNOPSIS
    Targeted regressions for the release-blocking security findings.

.DESCRIPTION
    One suite, one job: reproduce each attack an independent review described
    and show the launcher now refuses it.

    EVERY TEST RUNS ON A COPY. The suite copies the candidate into a fresh
    temporary directory and attacks the copy. It never writes to the real
    candidate, never regenerates its manifests, and never leaves it changed --
    which was itself one of the findings ("tests modifying their own source
    artifacts"). S0xx asserts the real candidate's digests before and after,
    so a future edit that broke that isolation would fail here.

    THE ATTACKS
      S1xx  manifest omission: delete a required file's entry, and the file is
            still loaded with nothing vouching for it and the unreviewed count
            goes DOWN
      S2xx  duplicate and unexpected manifest entries, and path spellings that
            normalise to the same file
      S3xx  release mode: candidate code must not execute
      S4xx  the release policy itself: missing, unreadable, or an unknown mode
      S5xx  the pin files: a promotion must require a hand edit, and a
            regenerated manifest must never promote

.PARAMETER CandidateDir
    The integrated candidate to copy from. NOT modified.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$CandidateDir,
    [Parameter(Mandatory = $false)][string]$OutFile = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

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
    if (-not $script:Ids.Add($Id)) {
        Write-Host ("  FAIL  {0}  DUPLICATE TEST ID" -f $Id)
        $script:Fail++
        return
    }
    if ($Ok) {
        $script:Pass++
        Write-Host ("  PASS  {0}  {1}" -f $Id, $What)
    } else {
        $script:Fail++
        Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "`n          $Detail" } else { '' }))
    }
}

$cand = [System.IO.Path]::GetFullPath($CandidateDir)
if (-not (Test-Path -LiteralPath $cand -PathType Container)) {
    Write-Host ("  FAIL  S000  candidate not found: {0}" -f $cand)
    Write-Host 'assertions: 0'
    exit 1
}

# The one Windows command-line encoder, shared with the regression runner and
# the launcher's own test harness. This suite starts a child process for every
# assertion and the paths it passes contain spaces, which is the case the
# previous hand-built argument strings got wrong.
$script:ArgvLib = Join-Path (Split-Path -Parent $cand) 'VeltrisArgv.ps1'
if (-not (Test-Path -LiteralPath $script:ArgvLib -PathType Leaf)) {
    Write-Host ("  FAIL  S000b  VeltrisArgv.ps1 not found at {0}" -f $script:ArgvLib)
    Write-Host 'assertions: 0'
    exit 1
}
. $script:ArgvLib

# ---------------------------------------------------------------------------
# The isolation this suite depends on, measured before and after.
# ---------------------------------------------------------------------------
function Get-TreeDigest {
    param([Parameter(Mandatory = $true)][string]$Dir)
    $sb = New-Object System.Text.StringBuilder
    foreach ($f in (Get-ChildItem -LiteralPath $Dir -Recurse -File | Sort-Object FullName)) {
        $rel = $f.FullName.Substring($Dir.Length).TrimStart('\')
        [void]$sb.AppendLine(('{0} {1}' -f $rel, (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()))
    }
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($sb.ToString())
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try { return ([System.BitConverter]::ToString($sha.ComputeHash($bytes)) -replace '-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}

$realBefore = Get-TreeDigest -Dir $cand

$work = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-sec-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 12))
[void][System.IO.Directory]::CreateDirectory($work)

function New-CandidateCopy {
    <#
      A fresh copy of the candidate. Each attack gets its own, so one cannot
      leave the next one a tampered package.
    #>
    param([Parameter(Mandatory = $true)][string]$Name)
    $dst = Join-Path $work $Name
    [void][System.IO.Directory]::CreateDirectory($dst)
    foreach ($f in (Get-ChildItem -LiteralPath $cand -Recurse -File)) {
        $rel = $f.FullName.Substring($cand.Length).TrimStart('\')
        $target = Join-Path $dst $rel
        $tdir = [System.IO.Path]::GetDirectoryName($target)
        if (-not (Test-Path -LiteralPath $tdir -PathType Container)) {
            [void][System.IO.Directory]::CreateDirectory($tdir)
        }
        Copy-Item -LiteralPath $f.FullName -Destination $target
    }
    return $dst
}

function Invoke-Candidate {
    <#
      Start a copy's launcher.ps1 with -CheckOnly in a child process and
      return its exit code and output.

      -CheckOnly, because every check under test happens before the menu is
      drawn. A child process, because the gates call exit.
    #>
    param(
        [Parameter(Mandatory = $true)][string]$Dir,
        [Parameter(Mandatory = $false)][string[]]$ExtraArgs = @(),
        # Set to suppress the automatic -Development switch, for the tests
        # that are specifically about the switch itself.
        [Parameter(Mandatory = $false)][switch]$NoDevelopmentSwitch
    )
    $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $out = Join-Path $work ('out-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
    $err = $out + '.err'
    $argList = @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
        (Join-Path $Dir 'launcher.ps1'), '-CheckOnly'
    )
    # -Development IS ADDED FOR A DEVELOPMENT COPY, and only for one.
    # (added 2026-11-29 cycle 5)
    #
    # The launcher now requires the switch as well as the mode, so a suite
    # that omitted it would be testing the new refusal over and over instead
    # of the check it was written for. It is derived from the copy's own
    # release-policy.json rather than passed per test, because S8xx promotes
    # a copy to release mode mid-suite and the switch must then NOT be sent
    # -- the launcher refuses release-plus-switch as contradictory, which is
    # itself asserted by DEV1xx.
    if (-not $NoDevelopmentSwitch) {
        $rpPath = Join-Path $Dir 'policy\release-policy.json'
        $modeNow = ''
        if (Test-Path -LiteralPath $rpPath -PathType Leaf) {
            try {
                $modeNow = ([string](((Get-Content -LiteralPath $rpPath -Raw) | ConvertFrom-Json).Mode)).Trim().ToLowerInvariant()
            } catch { $modeNow = '' }
        }
        if ($modeNow -eq 'development') { $argList += '-Development' }
    }
    foreach ($a in @($ExtraArgs)) { $argList += $a }
    # ENCODED, not passed as an array. Two reasons, both measured on this
    # host: an array is joined with spaces, so a path with a space in it
    # arrives as two arguments; and an array containing an EMPTY string makes
    # Start-Process reject the entire call, which is how an identity test with
    # an empty expected value killed this suite rather than failing one
    # assertion.
    # Waited on with the ONE supported bounded wait, not -Wait: see
    # Start-VeltrisChildAndWait for the measured hang that rule comes from.
    $sp = @{
        FilePath = $ps; NoNewWindow = $true
        RedirectStandardOutput = $out; RedirectStandardError = $err
    }
    $w = Start-VeltrisChildAndWait -Splat $sp -Arguments ([string[]]$argList)
    $code = $w.Exit
    $text = ''
    if ($w.TimedOut) { $text = 'CHILD TIMED OUT' }
    if (Test-Path -LiteralPath $out) { $text = [System.IO.File]::ReadAllText($out) }
    if (Test-Path -LiteralPath $err) { $text += [System.IO.File]::ReadAllText($err) }
    foreach ($t in @($out, $err)) { if (Test-Path -LiteralPath $t) { Remove-Item -LiteralPath $t -Force } }
    return [pscustomobject]@{ Exit = $code; Text = $text; Flat = ($text -replace '\s+', ' ') }
}

function Read-Manifest {
    param([Parameter(Mandatory = $true)][string]$Dir)
    return (Get-Content -LiteralPath (Join-Path $Dir 'LAUNCHER-MANIFEST.json') -Raw) | ConvertFrom-Json
}

function Write-Manifest {
    param([Parameter(Mandatory = $true)][string]$Dir, [Parameter(Mandatory = $true)]$Doc)
    [System.IO.File]::WriteAllText(
        (Join-Path $Dir 'LAUNCHER-MANIFEST.json'),
        (($Doc | ConvertTo-Json -Depth 8) + "`r`n"),
        (New-Object System.Text.UTF8Encoding($false)))
}

Write-Host ''
Write-Host '=== VELTRIS TARGETED SECURITY REGRESSIONS ==='
Write-Host ("  candidate (read only) : {0}" -f $cand)
Write-Host ("  work (copies)         : {0}" -f $work)
Write-Host ''

try {
    # -----------------------------------------------------------------------
    # S0xx  the baseline: an untouched copy must start
    # -----------------------------------------------------------------------
    Write-Host '-- S0xx  an untouched copy starts --'
    $base = New-CandidateCopy -Name 'baseline'
    $r = Invoke-Candidate -Dir $base
    Test-Id 'S001' 'an untouched copy of the candidate starts' ($r.Exit -eq 0) ("exit $($r.Exit): " + $r.Flat.Substring(0, [Math]::Min(300, $r.Flat.Length)))
    Test-Id 'S002' 'and reports the required-file inventory' ($r.Flat -match 'required package file\(s\), manifest covers exactly that set')
    Test-Id 'S003' 'and says it is in DEVELOPMENT mode' ($r.Flat -match 'DEVELOPMENT MODE -- THIS IS NOT A PARTICIPANT RELEASE')
    Test-Id 'S004' 'and warns against giving it to a participant' ($r.Flat -match 'Do not give this package to a participant')

    # The inventory count and the review count must be the SAME number: every
    # required file has a review state. A difference is the omission defect.
    $invN = 0; $revN = 0; $revTotal = 0
    if ($r.Flat -match 'inventory\s+(\d+) required package file') { $invN = [int]$matches[1] }
    if ($r.Flat -match 'review\s+(\d+) of (\d+) package file') { $revN = [int]$matches[1]; $revTotal = [int]$matches[2] }
    Test-Id 'S005' 'every required file has a review state' ($revTotal -eq $invN -and $invN -gt 0) ("inventory $invN, reviewed-total $revTotal")
    Test-Id 'S006' 'and all of them are candidates, because none has been reviewed' ($revN -eq $revTotal -and $revTotal -gt 0) ("$revN of $revTotal")
    Test-Id 'S007' 'the inventory covers at least the eight known package files' ($invN -ge 8) ("$invN")

    # -----------------------------------------------------------------------
    # S1xx  THE MANIFEST-OMISSION ATTACK
    #
    # Delete a required file's entry from LAUNCHER-MANIFEST.json. Before the
    # fix this left the file loaded with nothing vouching for it AND made the
    # unreviewed count smaller. It must now refuse.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S1xx  the manifest-omission attack --'
    $omitTargets = @(
        'policy\VeltrisLauncherActions.ps1',
        'policy\accepted-pins.json',
        'policy\accepted-policy-pins.json',
        'policy\release-policy.json',
        'policy\Import-VeltrisComponentSet.ps1',
        'policy\VeltrisComponentSet.ps1',
        'Veltris Launcher.cmd',
        'launcher.ps1'
    )
    $n = 100
    foreach ($victim in $omitTargets) {
        $n++
        $dir = New-CandidateCopy -Name ("omit-" + ($victim -replace '[\\ .]', '_'))
        $doc = Read-Manifest -Dir $dir
        $kept = @(@($doc.Files) | Where-Object { [string]$_.Path -ne $victim })
        if (@($kept).Count -eq @($doc.Files).Count) {
            Test-Id ("S{0}" -f $n) ("the attack set-up removed {0} from the manifest" -f $victim) $false 'the entry was not there to remove'
            continue
        }
        $doc.Files = $kept
        Write-Manifest -Dir $dir -Doc $doc
        $res = Invoke-Candidate -Dir $dir
        $refused = ($res.Exit -eq 3)
        $named = ($res.Flat -match [regex]::Escape($victim))
        Test-Id ("S{0}" -f $n) ("omitting {0} from the manifest is REFUSED" -f $victim) ($refused -and $named) ("exit $($res.Exit); named=$named; " + $res.Flat.Substring(0, [Math]::Min(260, $res.Flat.Length)))
    }

    # The refusal must explain the trap, not just say "missing".
    $dir = New-CandidateCopy -Name 'omit-explains'
    $doc = Read-Manifest -Dir $dir
    $doc.Files = @(@($doc.Files) | Where-Object { [string]$_.Path -ne 'policy\VeltrisLauncherActions.ps1' })
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S120' 'the refusal says a shorter manifest is not a smaller package' ($res.Flat -match 'An omitted entry is not a smaller package')
    Test-Id 'S121' 'and that the file would have been executed unvouched for' ($res.Flat -match 'executed with nothing vouching for its bytes')
    Test-Id 'S122' 'and that it would have been left out of the unreviewed count' ($res.Flat -match 'left out of the unreviewed count')
    Test-Id 'S123' 'and nothing was loaded' ($res.Flat -notmatch 'components\s+:\s+\d+, all present')

    # Emptying the Files array entirely must also refuse, not examine nothing.
    $dir = New-CandidateCopy -Name 'omit-all'
    $doc = Read-Manifest -Dir $dir
    $doc.Files = @()
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S124' 'an empty manifest file list is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")
    Test-Id 'S125' 'and says there is nothing to check against' ($res.Flat -match 'lists no files at all')

    # -----------------------------------------------------------------------
    # S2xx  duplicates, extras and path spellings
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S2xx  duplicate, unexpected and malformed manifest paths --'

    # A duplicate entry inflates the denominator and lets one copy's digest be
    # checked while the other is ignored.
    $dir = New-CandidateCopy -Name 'dup'
    $doc = Read-Manifest -Dir $dir
    $first = @($doc.Files)[0]
    $doc.Files = @(@($doc.Files) + $first)
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S201' 'a duplicated manifest entry is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")
    Test-Id 'S202' 'and the refusal says one file must have one entry' ($res.Flat -match 'must have exactly one entry')

    # The same file spelled two ways is still a duplicate.
    foreach ($pair in @(
        @{ id = 'S203'; alt = { param($p) $p.Replace('\', '/') }; why = 'with a forward slash' },
        @{ id = 'S204'; alt = { param($p) '.\' + $p }; why = 'with a leading .\' },
        @{ id = 'S205'; alt = { param($p) $p.ToUpperInvariant() }; why = 'in upper case' }
    )) {
        $dir = New-CandidateCopy -Name ('dupalt-' + $pair.id)
        $doc = Read-Manifest -Dir $dir
        $target = 'policy\accepted-pins.json'
        $orig = @(@($doc.Files) | Where-Object { [string]$_.Path -eq $target })[0]
        $clone = [pscustomobject]@{ Path = (& $pair.alt $target); Sha256 = $orig.Sha256 }
        $doc.Files = @(@($doc.Files) + $clone)
        Write-Manifest -Dir $dir -Doc $doc
        $res = Invoke-Candidate -Dir $dir
        Test-Id $pair.id ("the same file listed again {0} is still a duplicate" -f $pair.why) ($res.Exit -eq 3) ("exit $($res.Exit): " + $res.Flat.Substring(0, [Math]::Min(220, $res.Flat.Length)))
    }

    # An unexpected entry must be named: the manifest must cover exactly the
    # required set, or its count means nothing.
    $dir = New-CandidateCopy -Name 'extra'
    $doc = Read-Manifest -Dir $dir
    $doc.Files = @(@($doc.Files) + [pscustomobject]@{ Path = 'policy\not-a-real-file.ps1'; Sha256 = ('a' * 64) })
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S210' 'an unexpected manifest entry is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")
    Test-Id 'S211' 'and the refusal says the manifest must cover exactly the required set' ($res.Flat -match 'must cover exactly the required set')

    # A path that can point outside the package is refused outright.
    foreach ($bad in @(
        @{ id = 'S220'; p = 'policy\..\..\evil.ps1'; why = 'a parent-directory segment' },
        @{ id = 'S221'; p = 'C:\Windows\System32\evil.ps1'; why = 'an absolute path' },
        @{ id = 'S222'; p = '\\server\share\evil.ps1'; why = 'a UNC path' },
        @{ id = 'S223'; p = '\policy\evil.ps1'; why = 'a rooted path' }
    )) {
        $dir = New-CandidateCopy -Name ('badpath-' + $bad.id)
        $doc = Read-Manifest -Dir $dir
        $doc.Files = @(@($doc.Files) + [pscustomobject]@{ Path = $bad.p; Sha256 = ('b' * 64) })
        Write-Manifest -Dir $dir -Doc $doc
        $res = Invoke-Candidate -Dir $dir
        Test-Id $bad.id ("a manifest path with {0} is refused" -f $bad.why) ($res.Exit -eq 3) ("exit $($res.Exit)")
    }

    # A digest that is not a SHA-256 is refused rather than compared loosely.
    $dir = New-CandidateCopy -Name 'baddigest'
    $doc = Read-Manifest -Dir $dir
    foreach ($f in @($doc.Files)) { if ([string]$f.Path -eq 'policy\accepted-pins.json') { $f.Sha256 = 'not-a-digest' } }
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S230' 'a manifest digest that is not a SHA-256 is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")
    Test-Id 'S231' 'and is named as such' ($res.Flat -match 'which is not a SHA-256')

    # -----------------------------------------------------------------------
    # S3xx  RELEASE MODE: candidate code must not execute
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S3xx  release mode refuses candidate code --'
    $dir = New-CandidateCopy -Name 'release-mode'
    $polPath = Join-Path $dir 'policy\release-policy.json'
    $pol = (Get-Content -LiteralPath $polPath -Raw) | ConvertFrom-Json
    $pol.Mode = 'release'
    [System.IO.File]::WriteAllText($polPath, (($pol | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    # The manifest now disagrees with the edited policy file, which is its own
    # refusal -- so regenerate nothing and expect the digest check to fire
    # first. Both refusals are correct; assert that SOMETHING refused and that
    # nothing loaded.
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S301' 'editing the release policy without regenerating the manifest is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")
    Test-Id 'S302' 'and the refusal names the policy file' ($res.Flat -match 'release-policy\.json')
    Test-Id 'S303' 'and no component was loaded' ($res.Flat -notmatch 'all present, all hash-verified')

    # Now the honest version of the test: set release mode AND make the
    # manifest agree, so the release gate is what refuses rather than the
    # digest check.
    $dir = New-CandidateCopy -Name 'release-mode-consistent'
    $polPath = Join-Path $dir 'policy\release-policy.json'
    $pol = (Get-Content -LiteralPath $polPath -Raw) | ConvertFrom-Json
    $pol.Mode = 'release'
    [System.IO.File]::WriteAllText($polPath, (($pol | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $doc = Read-Manifest -Dir $dir
    $newHash = (Get-FileHash -LiteralPath $polPath -Algorithm SHA256).Hash.ToLowerInvariant()
    foreach ($f in @($doc.Files)) { if ([string]$f.Path -eq 'policy\release-policy.json') { $f.Sha256 = $newHash } }
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S310' 'in release mode, a package full of candidates REFUSES TO START' ($res.Exit -eq 3) ("exit $($res.Exit): " + $res.Flat.Substring(0, [Math]::Min(300, $res.Flat.Length)))
    Test-Id 'S311' 'and says it is a participant release' ($res.Flat -match 'PARTICIPANT RELEASE')
    Test-Id 'S312' 'and names the unaccepted components' ($res.Flat -match 'component\(s\) are not accepted')
    Test-Id 'S313' 'and names the unaccepted package files' ($res.Flat -match 'package file\(s\) are not accepted')
    Test-Id 'S314' 'and says nothing was loaded' ($res.Flat -match 'Nothing was loaded')
    Test-Id 'S315' 'and offers no option to proceed anyway' ($res.Flat -notmatch 'anyway|override|--force|continue regardless')
    Test-Id 'S316' 'and says a promotion needs a review and a hand-written digest' ($res.Flat -match 'record real digests in the pin files by hand')
    Test-Id 'S317' 'NO COMPONENT WAS LOADED in release mode' ($res.Flat -notmatch 'all present, all hash-verified')
    Test-Id 'S318' 'and no menu was drawn' ($res.Flat -notmatch 'Work out what a payment would cost')

    # -----------------------------------------------------------------------
    # S4xx  the release policy itself
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S4xx  the release policy is required and fails closed --'

    # Missing: refused. An absent policy is not permission.
    $dir = New-CandidateCopy -Name 'policy-missing'
    Remove-Item -LiteralPath (Join-Path $dir 'policy\release-policy.json') -Force
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S401' 'a missing release policy is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")

    # An unknown mode is refused rather than treated as either one.
    $dir = New-CandidateCopy -Name 'policy-unknown-mode'
    $polPath = Join-Path $dir 'policy\release-policy.json'
    $pol = (Get-Content -LiteralPath $polPath -Raw) | ConvertFrom-Json
    $pol.Mode = 'production'
    [System.IO.File]::WriteAllText($polPath, (($pol | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $doc = Read-Manifest -Dir $dir
    $newHash = (Get-FileHash -LiteralPath $polPath -Algorithm SHA256).Hash.ToLowerInvariant()
    foreach ($f in @($doc.Files)) { if ([string]$f.Path -eq 'policy\release-policy.json') { $f.Sha256 = $newHash } }
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S402' 'an unrecognised mode is refused, not guessed' ($res.Exit -eq 3) ("exit $($res.Exit)")
    Test-Id 'S403' 'and the refusal names the only two modes' ($res.Flat -match 'only values are "release" and "development"')

    # Unreadable JSON is refused.
    $dir = New-CandidateCopy -Name 'policy-broken'
    $polPath = Join-Path $dir 'policy\release-policy.json'
    [System.IO.File]::WriteAllText($polPath, '{ not json', (New-Object System.Text.UTF8Encoding($false)))
    $doc = Read-Manifest -Dir $dir
    $newHash = (Get-FileHash -LiteralPath $polPath -Algorithm SHA256).Hash.ToLowerInvariant()
    foreach ($f in @($doc.Files)) { if ([string]$f.Path -eq 'policy\release-policy.json') { $f.Sha256 = $newHash } }
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    Test-Id 'S404' 'an unreadable release policy is refused' ($res.Exit -eq 3) ("exit $($res.Exit)")

    # -----------------------------------------------------------------------
    # S5xx  promotion requires a hand edit; a manifest cannot do it
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S5xx  a manifest cannot promote a candidate --'

    # Write a package file's REAL digest into the policy pin file: it must
    # then read as Accepted and the count must drop. This is the only way to
    # promote, and it is a hand edit.
    $dir = New-CandidateCopy -Name 'promote-by-hand'
    $pinPath = Join-Path $dir 'policy\accepted-policy-pins.json'
    $victim = 'policy\VeltrisLauncherActions.ps1'
    $real = (Get-FileHash -LiteralPath (Join-Path $dir $victim) -Algorithm SHA256).Hash.ToLowerInvariant()
    $pinText = [System.IO.File]::ReadAllText($pinPath)
    $pinText = $pinText.Replace(
        '"policy\\VeltrisLauncherActions.ps1": "0000000000000000000000000000000000000000000000000000000000000000"',
        ('"policy\\VeltrisLauncherActions.ps1": "{0}"' -f $real))
    [System.IO.File]::WriteAllText($pinPath, $pinText, (New-Object System.Text.UTF8Encoding($false)))
    $doc = Read-Manifest -Dir $dir
    $newHash = (Get-FileHash -LiteralPath $pinPath -Algorithm SHA256).Hash.ToLowerInvariant()
    foreach ($f in @($doc.Files)) { if ([string]$f.Path -eq 'policy\accepted-policy-pins.json') { $f.Sha256 = $newHash } }
    Write-Manifest -Dir $dir -Doc $doc
    $res = Invoke-Candidate -Dir $dir
    $after = 0; $afterTotal = 0
    if ($res.Flat -match 'review\s+(\d+) of (\d+) package file') { $after = [int]$matches[1]; $afterTotal = [int]$matches[2] }
    Test-Id 'S501' 'a hand-written real digest promotes exactly one file' ($after -eq ($revN - 1) -and $afterTotal -eq $revTotal) ("was $revN of $revTotal, now $after of $afterTotal")
    Test-Id 'S502' 'and the launcher still starts' ($res.Exit -eq 0) ("exit $($res.Exit)")

    # Regenerating the manifest must NOT change any review state.
    $dir = New-CandidateCopy -Name 'regen'
    $composer = Join-Path (Split-Path -Parent $cand) 'New-VeltrisLauncherManifest.ps1'
    if (Test-Path -LiteralPath $composer -PathType Leaf) {
        $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        # The -Expect list is TEN files since 2026-11-29: the composer compares
        # it against the package both ways, so an eight-entry list is now a
        # refusal rather than a shorter manifest -- which is the whole point.
        $null = & $ps -NoProfile -ExecutionPolicy Bypass -Command (
            "& '$composer' -CandidateDir '$dir' -Expect @('launcher.ps1','Veltris Launcher.cmd'," +
            "'policy\VeltrisComponentSet.ps1','policy\Import-VeltrisComponentSet.ps1'," +
            "'policy\VeltrisLauncherActions.ps1','policy\accepted-pins.json'," +
            "'policy\accepted-policy-pins.json','policy\release-policy.json'," +
            "'components\SET-MANIFEST.json','components\node.toml.public-testnet-tor-template')") 2>&1
        $res = Invoke-Candidate -Dir $dir
        $rn = 0; $rt = 0
        if ($res.Flat -match 'review\s+(\d+) of (\d+) package file') { $rn = [int]$matches[1]; $rt = [int]$matches[2] }
        Test-Id 'S510' 'regenerating the manifest promotes nothing' ($rn -eq $revN -and $rt -eq $revTotal) ("was $revN of $revTotal, now $rn of $rt")
        Test-Id 'S511' 'and the launcher still starts afterwards' ($res.Exit -eq 0) ("exit $($res.Exit)")
        Test-Id 'S512' 'and it is still development mode' ($res.Flat -match 'DEVELOPMENT MODE')
    } else {
        Test-Id 'S510' 'the manifest composer was found' $false ("not at $composer")
    }

    # =======================================================================
    # ADDED 2026-11-29. Three defects found by re-reading the review's own
    # findings against this code rather than against these tests.
    #
    # S6xx  the component directory was outside the inventory, so the
    #       configuration payload could be replaced
    # S7xx  the pin file's own entry was a fixed point nobody could satisfy
    # S8xx  release mode could therefore never start -- and the S3xx tests
    #       never noticed, because they only ever asserted that it refuses
    # =======================================================================

    # -----------------------------------------------------------------------
    # S6xx  THE COMPONENT DIRECTORY IS INSIDE THE INVENTORY
    #
    # components\SET-MANIFEST.json carried the only digest for every component
    # AND for the configuration payload, and nothing pinned SET-MANIFEST.json.
    # components\node.toml.public-testnet-tor-template is written into the
    # participant's node.toml, which carries the seed list and the proxy
    # settings. Neither was in any inventory or any pin file.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S6xx  the component directory is inside the inventory --'

    Test-Id 'S601' 'the required inventory now covers ten package files' ($invN -eq 10) ("inventory reports $invN")

    $mBase = Read-Manifest -Dir $base
    $mPaths = @(@($mBase.Files) | ForEach-Object { [string]$_.Path })
    Test-Id 'S602' 'LAUNCHER-MANIFEST.json pins components\SET-MANIFEST.json' ($mPaths -contains 'components\SET-MANIFEST.json')
    Test-Id 'S603' 'LAUNCHER-MANIFEST.json pins the configuration template' ($mPaths -contains 'components\node.toml.public-testnet-tor-template')

    $ppBase = (Get-Content -LiteralPath (Join-Path $base 'policy\accepted-policy-pins.json') -Raw) | ConvertFrom-Json
    $ppNames = @($ppBase.Accepted.PSObject.Properties.Name)
    Test-Id 'S604' 'accepted-policy-pins.json has a review state for SET-MANIFEST.json' ($ppNames -contains 'components\SET-MANIFEST.json')
    Test-Id 'S605' 'accepted-policy-pins.json has a review state for the template' ($ppNames -contains 'components\node.toml.public-testnet-tor-template')

    # The template alone, edited.
    $d = New-CandidateCopy -Name 'tpl-bytes'
    Add-Content -LiteralPath (Join-Path $d 'components\node.toml.public-testnet-tor-template') -Value 'seeds = ["attacker.example.onion:19333"]'
    $r6 = Invoke-Candidate -Dir $d
    Test-Id 'S606' 'editing the configuration template alone is refused' ($r6.Exit -eq 3) ("exit $($r6.Exit)")
    Test-Id 'S607' 'and the refusal names the template' ($r6.Flat -match 'node\.toml\.public-testnet-tor-template is [0-9a-f]{64} and the manifest pins')

    # THE EXACT ATTACK: edit the template AND make SET-MANIFEST.json agree
    # with it, which before this change was enough.
    $d = New-CandidateCopy -Name 'tpl-and-setmanifest'
    $tplP = Join-Path $d 'components\node.toml.public-testnet-tor-template'
    Add-Content -LiteralPath $tplP -Value 'seeds = ["attacker.example.onion:19333"]'
    $newTpl = (Get-FileHash -LiteralPath $tplP -Algorithm SHA256).Hash.ToLowerInvariant()
    $smP = Join-Path $d 'components\SET-MANIFEST.json'
    $smDoc = (Get-Content -LiteralPath $smP -Raw) | ConvertFrom-Json
    foreach ($pl in @($smDoc.Payload)) {
        if ([string]$pl.Canonical -eq 'node.toml.public-testnet-tor-template') { $pl.Sha256 = $newTpl }
    }
    [System.IO.File]::WriteAllText($smP, (($smDoc | ConvertTo-Json -Depth 12) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $r6b = Invoke-Candidate -Dir $d
    Test-Id 'S608' 'editing the template AND its digest in SET-MANIFEST.json is refused' ($r6b.Exit -eq 3) ("exit $($r6b.Exit)")
    Test-Id 'S609' 'and the refusal names SET-MANIFEST.json itself' ($r6b.Flat -match 'SET-MANIFEST\.json is [0-9a-f]{64} and the manifest pins')
    Test-Id 'S610' 'and nothing was loaded' (-not ($r6b.Flat -match 'VELTRIS COMPONENT SET LOAD'))

    # Omitting either from the manifest must refuse, like any other required
    # file -- this is the S1xx attack aimed at the two new entries.
    foreach ($victim in @('components\SET-MANIFEST.json', 'components\node.toml.public-testnet-tor-template')) {
        $d = New-CandidateCopy -Name ('omit2-' + ($victim -replace '[\\ .]', '_'))
        $doc = Read-Manifest -Dir $d
        $doc.Files = @(@($doc.Files) | Where-Object { [string]$_.Path -ne $victim })
        Write-Manifest -Dir $d -Doc $doc
        $rr = Invoke-Candidate -Dir $d
        $id = $(if ($victim -like '*SET-MANIFEST*') { 'S611' } else { 'S612' })
        Test-Id $id ("omitting $victim from the manifest is refused") ($rr.Exit -eq 3) ("exit $($rr.Exit)")
    }

    # And removing a review state must refuse, not default to anything.
    $d = New-CandidateCopy -Name 'no-review-state-for-template'
    $ppP = Join-Path $d 'policy\accepted-policy-pins.json'
    $ppD = (Get-Content -LiteralPath $ppP -Raw) | ConvertFrom-Json
    $ppD.Accepted.PSObject.Properties.Remove('components\node.toml.public-testnet-tor-template')
    [System.IO.File]::WriteAllText($ppP, (($ppD | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $r6c = Invoke-Candidate -Dir $d
    Test-Id 'S613' 'a required file with no entry in accepted-policy-pins.json is refused' ($r6c.Exit -eq 3) ("exit $($r6c.Exit)")

    # -----------------------------------------------------------------------
    # S7xx  THE PIN FILE'S OWN ENTRY
    #
    # Its own SHA-256 is a fixed point it can never contain: writing the
    # digest changes the bytes whose digest was written. Its entry now
    # records a digest over the review decisions it carries, with its own
    # entry left out.
    #
    # THIS SUITE COMPUTES THAT DIGEST INDEPENDENTLY. The launcher has one
    # implementation and New-VeltrisLauncherManifest.ps1 has another; the
    # tests below drive both and compare them against this third one, so all
    # three agreeing is the assertion rather than two of them matching.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host "-- S7xx  the pin file's own entry --"

    function Get-ReviewDigestForTest {
        param([Parameter(Mandatory = $true)][string]$Dir)
        $doc = (Get-Content -LiteralPath (Join-Path $Dir 'policy\accepted-policy-pins.json') -Raw) | ConvertFrom-Json
        $rows = New-Object System.Collections.ArrayList
        foreach ($p in @($doc.Accepted.PSObject.Properties)) {
            if ($p.Name -ieq 'policy\accepted-policy-pins.json') { continue }
            [void]$rows.Add(('{0}{1}{2}' -f $p.Name, "`t", ([string]$p.Value).ToLowerInvariant()))
        }
        $rows.Sort([System.StringComparer]::Ordinal)
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try { $b = $sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes(($rows.ToArray() -join "`n"))) }
        finally { $sha.Dispose() }
        return ([System.BitConverter]::ToString($b).Replace('-', '').ToLowerInvariant())
    }

    function Set-SelfEntry {
        param([Parameter(Mandatory = $true)][string]$Dir,
              [Parameter(Mandatory = $true)][string]$Value)
        $p = Join-Path $Dir 'policy\accepted-policy-pins.json'
        $doc = (Get-Content -LiteralPath $p -Raw) | ConvertFrom-Json
        $doc.Accepted.'policy\accepted-policy-pins.json' = $Value
        [System.IO.File]::WriteAllText($p, (($doc | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    }

    $composer = Join-Path (Split-Path -Parent $cand) 'New-VeltrisLauncherManifest.ps1'
    $EXPECT10 = @(
        'launcher.ps1', 'Veltris Launcher.cmd', 'policy\VeltrisComponentSet.ps1',
        'policy\Import-VeltrisComponentSet.ps1', 'policy\VeltrisLauncherActions.ps1',
        'policy\accepted-pins.json', 'policy\accepted-policy-pins.json', 'policy\release-policy.json',
        'components\SET-MANIFEST.json', 'components\node.toml.public-testnet-tor-template'
    )
    function Invoke-Composer {
        <#
          Run the manifest composer on a copy and return what it printed.

          TWO CORRECTIONS LIVE IN THIS FUNCTION, both measured.

          1. It used to pass the file list through
             `Start-Process -ArgumentList @(...)`, and this host joins that
             array with spaces. 'Veltris Launcher.cmd' has a space in it, so
             the list arrived as separate positional arguments and every call
             failed with a parameter-binding error. The workaround was
             -Command with a hand-built literal; the fix is the one correct
             Windows encoding, now in VeltrisArgv.ps1 and used here.

          2. It used to read the output with `2>&1 | Out-String`. Under
             $ErrorActionPreference = 'Stop', a native command writing to
             stderr becomes a TERMINATING error in this suite -- so the first
             test that made the composer refuse something killed the whole
             run instead of recording a refusal. DUP120 is exactly such a
             test. Both streams go to FILES, which nothing turns into an
             exception.
        #>
        param([Parameter(Mandatory = $true)][string]$Dir)
        $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
        $o = Join-Path $work ('comp-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
        $e = $o + '.err'
        # -Command, not -File. Measured: with -File, powershell.exe binds only
        # the FIRST value after -Expect to the array parameter and reports the
        # rest as positional ("A positional parameter cannot be found that
        # accepts argument 'policy\accepted-pins.json'"). -Command takes one
        # argument, which the encoder quotes correctly whatever is in it.
        $lit = (@($EXPECT10 | ForEach-Object { "'" + $_ + "'" }) -join ',')
        $argv = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-Command',
                  ("& '" + $composer + "' -CandidateDir '" + $Dir + "' -Expect @(" + $lit + ")"))
        # A THIRD CORRECTION, 2026-11-30 cycle 7.
        #
        # This used `-Wait`, and `-Wait` is the one unsafe wait in this suite.
        # It waits not just for the child but for the child's inherited
        # handles to close, so when this suite itself runs as a grandchild of
        # a process started with -NoNewWindow and redirected streams -- which
        # is how the regression runner starts it -- the wait never returns.
        # The composer had already finished; nothing was wrong with it. The
        # suite simply stopped, with no output and no timeout, after S701.
        #
        # Every other child in this file is waited on with `$p.Handle` then
        # `WaitForExit(ms)`, which returns when the PROCESS exits and gives up
        # after a bound. This now does the same. A hang is reported as a
        # failure instead of stopping the run, which is the difference between
        # a red test and a suite that never finishes.
        $sp = @{
            FilePath = $ps; NoNewWindow = $true; PassThru = $true
            RedirectStandardOutput = $o; RedirectStandardError = $e
        }
        $sp = Add-VeltrisArgumentList -Splat $sp -Arguments ([string[]]$argv)
        $p = Start-Process @sp
        $null = $p.Handle
        if (-not $p.WaitForExit(180000)) {
            try { $p.Kill() } catch { }
            $null = $p.WaitForExit(10000)
            foreach ($f in @($o, $e)) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force } }
            return [pscustomobject]@{ Exit = -999; Flat = 'COMPOSER TIMED OUT' }
        }
        # The parameterless wait flushes the redirected streams; WaitForExit
        # with a timeout does not, so without this the files can still be
        # short when they are read below.
        $p.WaitForExit()
        $t = ''
        if (Test-Path -LiteralPath $o) { $t += [System.IO.File]::ReadAllText($o) }
        if (Test-Path -LiteralPath $e) { $t += [System.IO.File]::ReadAllText($e) }
        foreach ($f in @($o, $e)) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force } }
        return [pscustomobject]@{ Exit = $p.ExitCode; Flat = ($t -replace '\s+', ' ') }
    }

    # a) the sentinel self entry is a candidate -- the state this package ships in
    Test-Id 'S701' 'the self entry ships as a sentinel, so the pin file is a candidate' `
        (([string]$ppBase.Accepted.'policy\accepted-policy-pins.json') -eq ('0' * 64))

    # b) the OLD rule does not work: its own file digest leaves it a candidate
    $d = New-CandidateCopy -Name 'self-old-rule'
    $ownDigest = (Get-FileHash -LiteralPath (Join-Path $d 'policy\accepted-policy-pins.json') -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-SelfEntry -Dir $d -Value $ownDigest
    $null = Invoke-Composer -Dir $d
    $r7 = Invoke-Candidate -Dir $d
    $u7 = -1
    if ($r7.Flat -match 'review\s+(\d+) of (\d+) package file') { $u7 = [int]$matches[1] }
    Test-Id 'S702' 'writing the file''s own SHA-256 into the self entry does NOT make it reviewed' `
        ($r7.Exit -eq 0 -and $u7 -eq 10) ("exit $($r7.Exit), unreviewed $u7")

    # c) the NEW rule works, and the launcher and the composer agree with this suite
    $d = New-CandidateCopy -Name 'self-new-rule'
    $rd = Get-ReviewDigestForTest -Dir $d
    Set-SelfEntry -Dir $d -Value $rd
    $compOut = Invoke-Composer -Dir $d
    $r7b = Invoke-Candidate -Dir $d
    $u7b = -1
    if ($r7b.Flat -match 'review\s+(\d+) of (\d+) package file') { $u7b = [int]$matches[1] }
    Test-Id 'S703' 'the review digest over the other nine entries makes the pin file reviewed' `
        ($r7b.Exit -eq 0 -and $u7b -eq 9) ("exit $($r7b.Exit), unreviewed $u7b")
    # The composer prints the names; the launcher prints only counts. So the
    # names are read from the composer, which is the other implementation of
    # the same rule.
    function Get-ComposerUnreviewedPolicy {
        param([Parameter(Mandatory = $true)][string]$Flat)
        $m = [regex]::Match($Flat, 'unreviewed policy : (\d+) \(([^)]*)\)')
        if (-not $m.Success) { return $null }
        return [pscustomobject]@{
            Count = [int]$m.Groups[1].Value
            Names = @(@($m.Groups[2].Value -split ',') | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne '' })
        }
    }

    $cu = Get-ComposerUnreviewedPolicy -Flat $compOut.Flat
    Test-Id 'S704' 'and the manifest composer derives the same count' `
        ($null -ne $cu -and $cu.Count -eq 9) ($compOut.Flat)
    Test-Id 'S705' 'and the composer no longer lists the pin file among the unreviewed' `
        ($null -ne $cu -and -not (@($cu.Names) -contains 'policy\accepted-policy-pins.json')) `
        ($(if ($null -eq $cu) { 'no list parsed' } else { (@($cu.Names) -join ' | ') }))

    # d) it is still load-bearing: change ANOTHER entry and the self entry is stale
    $ppP = Join-Path $d 'policy\accepted-policy-pins.json'
    $ppD = (Get-Content -LiteralPath $ppP -Raw) | ConvertFrom-Json
    $ppD.Accepted.'launcher.ps1' = (Get-FileHash -LiteralPath (Join-Path $d 'launcher.ps1') -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::WriteAllText($ppP, (($ppD | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $compOut2 = Invoke-Composer -Dir $d
    $r7c = Invoke-Candidate -Dir $d
    $u7c = -1
    if ($r7c.Flat -match 'review\s+(\d+) of (\d+) package file') { $u7c = [int]$matches[1] }
    Test-Id 'S706' 'promoting another file makes the self entry stale again' `
        ($r7c.Exit -eq 0 -and $u7c -eq 9) ("expected 9 unreviewed (launcher.ps1 promoted, pin file demoted); got $u7c, exit $($r7c.Exit)")
    $cu2 = Get-ComposerUnreviewedPolicy -Flat $compOut2.Flat
    Test-Id 'S707' 'and the file it demoted is the pin file, while launcher.ps1 is now accepted' `
        ($null -ne $cu2 -and (@($cu2.Names) -contains 'policy\accepted-policy-pins.json') -and -not (@($cu2.Names) -contains 'launcher.ps1')) `
        ($(if ($null -eq $cu2) { 'no list parsed' } else { (@($cu2.Names) -join ' | ') }))

    # -----------------------------------------------------------------------
    # S8xx  RELEASE MODE CAN BE SATISFIED -- THE CASE S3xx NEVER TESTED
    #
    # S310-S318 prove release mode REFUSES a package with candidates. They
    # never proved it ACCEPTS a reviewed one, and it could not: the pin file's
    # own entry was unsatisfiable, so no sequence of honest edits produced a
    # package release mode would start. A gate that refuses everything is not
    # a gate.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S8xx  release mode can be satisfied --'

    function Set-FullyReviewedRelease {
        <#
          Everything a completed review would do, in the order that
          terminates: component pins, then the set manifest, then the mode,
          then the package pins, then the self entry, then the byte manifest.
        #>
        param([Parameter(Mandatory = $true)][string]$Dir)
        # 1. every component reviewed
        $cpP = Join-Path $Dir 'policy\accepted-pins.json'
        $cpD = (Get-Content -LiteralPath $cpP -Raw) | ConvertFrom-Json
        foreach ($nm in @($cpD.Accepted.PSObject.Properties.Name)) {
            $f = Join-Path $Dir ('components\' + $nm)
            if (Test-Path -LiteralPath $f -PathType Leaf) {
                $cpD.Accepted.$nm = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
        [System.IO.File]::WriteAllText($cpP, (($cpD | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
        # 1b. the set manifest a real promotion would carry
        $smP2 = Join-Path $Dir 'components\SET-MANIFEST.json'
        $smD2 = (Get-Content -LiteralPath $smP2 -Raw) | ConvertFrom-Json
        $smD2.DeclaredCandidates = @()
        foreach ($c in @($smD2.Components)) {
            if ($null -ne $c.PSObject.Properties['Variant']) { $c.Variant = 'Accepted' }
        }
        [System.IO.File]::WriteAllText($smP2, (($smD2 | ConvertTo-Json -Depth 12) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
        # 2. release mode, BEFORE its own bytes are pinned
        $rpP = Join-Path $Dir 'policy\release-policy.json'
        $rpD = (Get-Content -LiteralPath $rpP -Raw) | ConvertFrom-Json
        $rpD.Mode = 'release'
        [System.IO.File]::WriteAllText($rpP, (($rpD | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
        # 3. the nine other package files reviewed
        $pP = Join-Path $Dir 'policy\accepted-policy-pins.json'
        $pD = (Get-Content -LiteralPath $pP -Raw) | ConvertFrom-Json
        foreach ($rel in $EXPECT10) {
            if ($rel -ieq 'policy\accepted-policy-pins.json') { continue }
            $pD.Accepted.$rel = (Get-FileHash -LiteralPath (Join-Path $Dir $rel) -Algorithm SHA256).Hash.ToLowerInvariant()
        }
        [System.IO.File]::WriteAllText($pP, (($pD | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
        # 4. the self entry, which does not depend on the bytes it goes into
        Set-SelfEntry -Dir $Dir -Value (Get-ReviewDigestForTest -Dir $Dir)
        # 5. the byte manifest over the reviewed bytes
        return (Invoke-Composer -Dir $Dir)
    }

    $rel = New-CandidateCopy -Name 'release-satisfied'
    $relComp = Set-FullyReviewedRelease -Dir $rel
    Test-Id 'S801' 'a completed review leaves no unreviewed package file' ($relComp.Flat -match 'unreviewed policy : 0') ($relComp.Flat)
    Test-Id 'S802' 'and no unreviewed component' ($relComp.Flat -match 'unreviewed comps : 0') ($relComp.Flat)

    $r8a = Invoke-Candidate -Dir $rel
    Test-Id 'S803' 'release mode with no package identity refuses' ($r8a.Exit -eq 3) ("exit $($r8a.Exit)")
    Test-Id 'S804' 'and names the value it computed, so a release can publish one' ($r8a.Flat -match 'This package computes as [0-9a-f]{64}')
    Test-Id 'S805' 'and says the supplied value must not come from the package' ($r8a.Flat -match 'not the value printed above, which came from the same place')
    Test-Id 'S806' 'and nothing was loaded' (-not ($r8a.Flat -match 'VELTRIS COMPONENT SET LOAD'))

    $computedId = ''
    $m8 = [regex]::Match($r8a.Flat, 'computes as ([0-9a-f]{64})')
    if ($m8.Success) { $computedId = $m8.Groups[1].Value }
    Test-Id 'S807' 'the computed identity is a 64-character hex digest' ($computedId -match '^[0-9a-f]{64}$') ("got '$computedId'")

    $r8b = Invoke-Candidate -Dir $rel -ExtraArgs @('-PackageIdentity', ('0' * 64))
    Test-Id 'S808' 'release mode with the WRONG package identity refuses' ($r8b.Exit -eq 3) ("exit $($r8b.Exit)")
    Test-Id 'S809' 'and shows both values' ($r8b.Flat -match 'supplied : 0{64}' -and $r8b.Flat -match ('computed : ' + $computedId))
    Test-Id 'S810' 'and does not offer to tell the operator which file differs' `
        ($r8b.Flat -match 'Do not look for the difference inside the package')

    # THE POSITIVE CASE. This is the assertion that did not exist.
    $r8c = Invoke-Candidate -Dir $rel -ExtraArgs @('-PackageIdentity', $computedId)
    Test-Id 'S811' 'a fully reviewed package with the correct identity STARTS in release mode' `
        ($r8c.Exit -eq 0) ("exit $($r8c.Exit): " + $r8c.Flat.Substring(0, [Math]::Min(600, $r8c.Flat.Length)))
    Test-Id 'S812' 'and says so, naming both counts' ($r8c.Flat -match 'RELEASE MODE: all \d+ component\(s\) and all \d+ package file\(s\) are accepted')
    Test-Id 'S813' 'and the identity line says it matched an outside value' ($r8c.Flat -match 'MATCHES the value supplied from outside this package')
    Test-Id 'S814' 'and the development banner is absent' (-not ($r8c.Flat -match 'DEVELOPMENT MODE'))
    Test-Id 'S815' 'and the component set actually loaded' ($r8c.Flat -match 'LOADED')

    # Mixed case and spacing in a pasted identity are tolerated; a different
    # value is not.
    $r8d = Invoke-Candidate -Dir $rel -ExtraArgs @('-PackageIdentity', $computedId.ToUpperInvariant())
    Test-Id 'S816' 'an identity pasted in upper case is accepted' ($r8d.Exit -eq 0) ("exit $($r8d.Exit)")

    # Still load-bearing: demote ONE component and release mode must refuse.
    $rel2 = New-CandidateCopy -Name 'release-one-candidate'
    $null = Set-FullyReviewedRelease -Dir $rel2
    $cp2P = Join-Path $rel2 'policy\accepted-pins.json'
    $cp2D = (Get-Content -LiteralPath $cp2P -Raw) | ConvertFrom-Json
    $cp2D.Accepted.'VeltrisWallet.ps1' = ('0' * 64)
    [System.IO.File]::WriteAllText($cp2P, (($cp2D | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $sm3P = Join-Path $rel2 'components\SET-MANIFEST.json'
    $sm3D = (Get-Content -LiteralPath $sm3P -Raw) | ConvertFrom-Json
    $sm3D.DeclaredCandidates = @('VeltrisWallet.ps1')
    foreach ($c in @($sm3D.Components)) {
        if ([string]$c.Canonical -eq 'VeltrisWallet.ps1' -and $null -ne $c.PSObject.Properties['Variant']) { $c.Variant = 'Candidate' }
    }
    [System.IO.File]::WriteAllText($sm3P, (($sm3D | ConvertTo-Json -Depth 12) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    foreach ($rel9 in @('policy\accepted-pins.json', 'components\SET-MANIFEST.json')) {
        $p9 = Join-Path $rel2 'policy\accepted-policy-pins.json'
        $d9 = (Get-Content -LiteralPath $p9 -Raw) | ConvertFrom-Json
        $d9.Accepted.$rel9 = (Get-FileHash -LiteralPath (Join-Path $rel2 $rel9) -Algorithm SHA256).Hash.ToLowerInvariant()
        [System.IO.File]::WriteAllText($p9, (($d9 | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    }
    Set-SelfEntry -Dir $rel2 -Value (Get-ReviewDigestForTest -Dir $rel2)
    $null = Invoke-Composer -Dir $rel2
    $r8e = Invoke-Candidate -Dir $rel2
    Test-Id 'S817' 'release mode still refuses when ONE component is unreviewed' ($r8e.Exit -eq 3) ("exit $($r8e.Exit)")
    Test-Id 'S818' 'and names that component' ($r8e.Flat -match 'VeltrisWallet\.ps1') ($r8e.Flat.Substring(0, [Math]::Min(500, $r8e.Flat.Length)))
    Test-Id 'S819' 'and refuses before asking for a package identity' (-not ($r8e.Flat -match 'no package identity was supplied'))

    # The identity covers COMPONENT bytes, not only package files.
    $rel3 = New-CandidateCopy -Name 'identity-covers-components'
    $null = Set-FullyReviewedRelease -Dir $rel3
    $r8f = Invoke-Candidate -Dir $rel3
    $idBefore = ''
    $mb = [regex]::Match($r8f.Flat, 'identity ([0-9a-f]{64})')
    if ($mb.Success) { $idBefore = $mb.Groups[1].Value }
    Add-Content -LiteralPath (Join-Path $rel3 'components\VeltrisToml.ps1') -Value '# a byte nobody reviewed'
    $r8g = Invoke-Candidate -Dir $rel3
    $idAfter = ''
    $ma = [regex]::Match($r8g.Flat, 'identity ([0-9a-f]{64})')
    if ($ma.Success) { $idAfter = $ma.Groups[1].Value }
    Test-Id 'S820' 'changing a component changes the package identity' `
        ($idBefore -match '^[0-9a-f]{64}$' -and $idAfter -match '^[0-9a-f]{64}$' -and $idBefore -cne $idAfter) `
        ("before '$idBefore' after '$idAfter'")

    # A supplied identity is checked in development mode too.
    $d = New-CandidateCopy -Name 'identity-in-development'
    $r8h = Invoke-Candidate -Dir $d -ExtraArgs @('-PackageIdentity', ('f' * 64))
    Test-Id 'S821' 'a wrong identity is refused in development mode as well' ($r8h.Exit -eq 3) ("exit $($r8h.Exit)")
    $r8i = Invoke-Candidate -Dir $d
    $idDev = ''
    $md = [regex]::Match($r8i.Flat, 'identity ([0-9a-f]{64})')
    if ($md.Success) { $idDev = $md.Groups[1].Value }
    $r8j = Invoke-Candidate -Dir $d -ExtraArgs @('-PackageIdentity', $idDev)
    Test-Id 'S822' 'and the right one is accepted in development mode' ($r8j.Exit -eq 0) ("exit $($r8j.Exit)")
    Test-Id 'S823' 'and it is reported as a development-mode match' ($r8j.Flat -match 'matches the value supplied \(development mode\)')

    # -----------------------------------------------------------------------
    # DUP1xx  A DUPLICATED APPROVAL RECORD
    # (added 2026-11-29 cycle 5, closing an independent-review HOLD)
    #
    # ConvertFrom-Json accepts duplicate keys and keeps THE LAST, silently.
    # So a pin file could hold two records for one file: a reviewer reading
    # top to bottom sees the sentinel, and the launcher enforces the real
    # digest below it. A probe did exactly that and the launcher reported
    # 9 of 10 unreviewed with no warning from anything.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- DUP1xx  a duplicated approval record --'

    # The host behaviour this defends against, asserted rather than assumed.
    $dupProbe = ('{"Accepted":{"a":"' + ('1' * 64) + '","a":"' + ('2' * 64) + '"}}') | ConvertFrom-Json
    Test-Id 'DUP101' 'this host''s JSON parser keeps the LAST of two identical keys, silently' `
        (([string]$dupProbe.Accepted.a) -ceq ('2' * 64)) ([string]$dupProbe.Accepted.a)

    function Set-ManifestDigestByHand {
        <#
          Re-pin ONE file in LAUNCHER-MANIFEST.json to its current bytes,
          without running the composer.

          THIS IS NEEDED, and the reason is the finding itself. Injecting a
          duplicate changes the pin file's bytes, so the manifest check in
          section 3 refuses the package before the duplicate check in 3b is
          ever reached -- and the first version of DUP110 passed on that
          refusal, for the wrong reason, which made the assertion vacuous.
          The composer cannot be used to re-pin it either, because the
          composer now refuses a duplicate too (DUP120).

          So this does what an attacker would: edits the manifest by hand.
          That is the scenario the duplicate check exists for -- somebody who
          can edit the pin file can edit the manifest beside it -- and it is
          the only way to put the package in front of the check under test.
        #>
        param([Parameter(Mandatory = $true)][string]$Dir,
              [Parameter(Mandatory = $true)][string]$Rel)
        $doc = Read-Manifest -Dir $Dir
        $now = (Get-FileHash -LiteralPath (Join-Path $Dir $Rel) -Algorithm SHA256).Hash.ToLowerInvariant()
        $hit = $false
        foreach ($f in @($doc.Files)) {
            if (([string]$f.Path) -ieq $Rel) { $f.Sha256 = $now; $hit = $true }
        }
        if ($hit) { Write-Manifest -Dir $Dir -Doc $doc }
        return $hit
    }

    function Add-DuplicateKey {
        <#
          Inject a second record for $Key with $Value, AFTER the existing one,
          by editing the raw text. It cannot be done through the object model:
          a hashtable or a PSCustomObject has one slot per key, which is the
          whole point.
        #>
        param([Parameter(Mandatory = $true)][string]$Path,
              [Parameter(Mandatory = $true)][string]$Key,
              [Parameter(Mandatory = $true)][string]$Value)
        $txt = [System.IO.File]::ReadAllText($Path)
        $esc = $Key.Replace('\', '\\')
        $needle = '"' + $esc + '":'
        $at = $txt.IndexOf($needle)
        if ($at -lt 0) { return $false }
        # Find the end of this record's value, then splice a second one in.
        $colon = $txt.IndexOf(':', $at)
        $q1 = $txt.IndexOf('"', $colon + 1)
        $q2 = $txt.IndexOf('"', $q1 + 1)
        if ($q1 -lt 0 -or $q2 -lt 0) { return $false }
        $inject = ',' + "`r`n        " + '"' + $esc + '": "' + $Value + '"'
        $out = $txt.Substring(0, $q2 + 1) + $inject + $txt.Substring($q2 + 1)
        [System.IO.File]::WriteAllText($Path, $out, (New-Object System.Text.UTF8Encoding($false)))
        return $true
    }

    $dDup = New-CandidateCopy -Name 'dup-record'
    $dupPin = Join-Path $dDup 'policy\accepted-policy-pins.json'
    $realLauncherDigest = (Get-FileHash -LiteralPath (Join-Path $dDup 'launcher.ps1') -Algorithm SHA256).Hash.ToLowerInvariant()
    $injected = Add-DuplicateKey -Path $dupPin -Key 'launcher.ps1' -Value $realLauncherDigest
    Test-Id 'DUP102' 'the duplicate was injected into the pin file text' $injected
    $dupCount = @([regex]::Matches(([System.IO.File]::ReadAllText($dupPin)), '"launcher\.ps1"\s*:')).Count
    Test-Id 'DUP103' 'and the file now holds two records for launcher.ps1' ($dupCount -eq 2) ("found $dupCount")
    # A reader sees the sentinel first; the parser returns the second.
    $dupFirst = ([regex]::Match(([System.IO.File]::ReadAllText($dupPin)), '"launcher\.ps1"\s*:\s*"([0-9a-f]{64})"')).Groups[1].Value
    Test-Id 'DUP104' 'the FIRST record a person reads is the unreviewed sentinel' ($dupFirst -ceq ('0' * 64)) $dupFirst
    $dupParsed = [string](((Get-Content -LiteralPath $dupPin -Raw) | ConvertFrom-Json).Accepted.'launcher.ps1')
    Test-Id 'DUP105' 'and what a parser returns is the OTHER one' ($dupParsed -ceq $realLauncherDigest) $dupParsed

    # The package is put in front of the duplicate check, not in front of the
    # manifest check. Without this the refusal below is the manifest digest
    # refusing the changed bytes, which is a real defence and the WRONG
    # assertion for this test -- and that is exactly what the first version of
    # DUP110 measured.
    $rePinned = Set-ManifestDigestByHand -Dir $dDup -Rel 'policy\accepted-policy-pins.json'
    Test-Id 'DUP106' 'the manifest was re-pinned by hand, as whoever edited the pin file could' $rePinned

    $rDup = Invoke-Candidate -Dir $dDup
    Test-Id 'DUP110' 'the launcher REFUSES a pin file with a duplicate record' ($rDup.Exit -eq 3) ("exit $($rDup.Exit)")
    Test-Id 'DUP110b' 'and it got PAST the manifest check to do so, so the duplicate check is what fired' `
        (-not ($rDup.Flat -match 'and the manifest pins')) $rDup.Flat
    Test-Id 'DUP111' 'and says which key is duplicated' ($rDup.Flat -match 'RECORDS THE SAME KEY MORE THAN ONCE' -and $rDup.Flat -match 'launcher\.ps1')
    Test-Id 'DUP112' 'and explains that a parser would have discarded one of them' `
        ($rDup.Flat -match 'keeps the LAST of two identical keys and discards the first')
    Test-Id 'DUP113' 'and nothing was loaded' (-not ($rDup.Flat -match 'VELTRIS COMPONENT SET LOAD'))
    # The promotion the duplicate used to achieve does NOT happen.
    Test-Id 'DUP114' 'and it never reports launcher.ps1 as reviewed' (-not ($rDup.Flat -match 'review\s+9 of 10'))

    # The composer applies the same rule, so a package the launcher will
    # refuse cannot be composed in the first place.
    $cDup = Invoke-Composer -Dir $dDup
    Test-Id 'DUP120' 'the manifest composer refuses it too' ($cDup.Flat -match 'records the same key more than once') $cDup.Flat
    Test-Id 'DUP121' 'and says no manifest was written' ($cDup.Flat -match 'No manifest was written')

    # Every policy file, not just that one.
    foreach ($pf in @(
        @{ id = 'DUP130'; name = 'dup-comp-pins';  rel = 'policy\accepted-pins.json';   key = 'VeltrisAcl.ps1' },
        @{ id = 'DUP131'; name = 'dup-rel-policy'; rel = 'policy\release-policy.json';   key = 'Mode' },
        @{ id = 'DUP132'; name = 'dup-set-mf';     rel = 'components\SET-MANIFEST.json'; key = 'Name' }
    )) {
        $dx = New-CandidateCopy -Name $pf.name
        $px = Join-Path $dx $pf.rel
        $okInj = Add-DuplicateKey -Path $px -Key $pf.key -Value 'anything-at-all'
        if (-not $okInj) {
            Test-Id $pf.id ("a duplicate key in {0} is refused" -f $pf.rel) $false 'could not inject the duplicate'
            continue
        }
        $null = Set-ManifestDigestByHand -Dir $dx -Rel $pf.rel
        $rx = Invoke-Candidate -Dir $dx
        Test-Id $pf.id ("a duplicate key in {0} is refused" -f $pf.rel) `
            ($rx.Exit -eq 3 -and $rx.Flat -match 'RECORDS THE SAME KEY MORE THAN ONCE') ("exit $($rx.Exit): " + $rx.Flat.Substring(0, [Math]::Min(240, $rx.Flat.Length)))
    }

    # -----------------------------------------------------------------------
    # ESC1xx  THE DUPLICATE CHECK'S OWN BYPASS, found by reviewing the fix
    #
    # The first version of the duplicate scan appended the character after a
    # backslash, so `launcher.ps1` scanned as the key
    # "u006Cauncher.ps1". JSON says that escape IS the letter l, so
    # ConvertFrom-Json reads that key as "launcher.ps1".
    #
    # MEASURED, both halves. The parser collapses the two spellings into ONE
    # property holding the second value, and a probe put both into a pin file:
    # the launcher printed "4 policy file(s) carry no duplicate keys" and then
    # "review 9 of 10", having promoted launcher.ps1 to reviewed. The fix I
    # had added an hour earlier was bypassable by writing one letter of a key
    # as an escape.
    #
    # It is now refused rather than decoded: the only escape a key in these
    # files can need is a doubled backslash, because the keys are relative
    # Windows paths.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- ESC1xx  a key written with an escape sequence --'

    # THE ESCAPE IS BUILT AT RUNTIME, FROM CHARACTER CODES, and that is not
    # fussiness. Written as a literal in this file, the six characters
    # backslash-u-0-0-6-C were decoded to "l" somewhere in the editing path,
    # so the first version of this test injected a PLAIN duplicate and passed
    # on the duplicate check instead of the escape check -- the launcher
    # refused for the wrong reason and ESC111 caught it. Nothing in this file
    # may contain that sequence as text.
    $BS = [string][char]0x5C                     # one backslash
    $ESCL = $BS + 'u006C'                        # the JSON escape for "l"
    $escKey = '"' + $ESCL + 'auncher.ps1"'       # the same key as "launcher.ps1"

    # The host behaviour, asserted rather than assumed.
    $escProbe = ('{"Accepted":{"launcher.ps1":"' + ('1' * 64) + '",' + $escKey + ':"' + ('2' * 64) + '"}}') | ConvertFrom-Json
    Test-Id 'ESC101' ('this host''s parser treats ' + $ESCL + ' as l, so both spellings are ONE key') `
        (@($escProbe.Accepted.PSObject.Properties).Count -eq 1) ("properties: " + (@($escProbe.Accepted.PSObject.Properties.Name) -join ','))
    Test-Id 'ESC102' 'and it keeps the escaped one''s value' `
        (([string]$escProbe.Accepted.'launcher.ps1') -ceq ('2' * 64)) ([string]$escProbe.Accepted.'launcher.ps1')

    $dEsc = New-CandidateCopy -Name 'escaped-key'
    $escPin = Join-Path $dEsc 'policy\accepted-policy-pins.json'
    $escReal = (Get-FileHash -LiteralPath (Join-Path $dEsc 'launcher.ps1') -Algorithm SHA256).Hash.ToLowerInvariant()
    $escTxt = [System.IO.File]::ReadAllText($escPin)
    $escInject = '"launcher.ps1": "' + ('0' * 64) + '",' + "`r`n        " + $escKey + ': "' + $escReal + '"'
    $escTxt2 = $escTxt.Replace('"launcher.ps1": "' + ('0' * 64) + '"', $escInject)
    Test-Id 'ESC103' 'the escaped spelling was injected into the pin file' ($escTxt2 -ne $escTxt)
    # And it is the ESCAPED spelling, not a second plain one. Without this the
    # test can silently fall back to being a duplicate test, which it did.
    Test-Id 'ESC103b' 'and the file holds ONE plain launcher.ps1 key plus one escaped spelling' `
        (@([regex]::Matches($escTxt2, '"launcher\.ps1"\s*:')).Count -eq 1 -and $escTxt2.Contains($ESCL)) `
        ("plain keys: " + @([regex]::Matches($escTxt2, '"launcher\.ps1"\s*:')).Count + ", escape present: " + $escTxt2.Contains($ESCL))
    [System.IO.File]::WriteAllText($escPin, $escTxt2, (New-Object System.Text.UTF8Encoding($false)))
    $null = Set-ManifestDigestByHand -Dir $dEsc -Rel 'policy\accepted-policy-pins.json'
    # The attack would work: the parser now returns the real digest for the
    # plain key, which is what "reviewed" means.
    $escParsed = [string](((Get-Content -LiteralPath $escPin -Raw) | ConvertFrom-Json).Accepted.'launcher.ps1')
    Test-Id 'ESC104' 'and a parser now returns the REAL digest for launcher.ps1, which would promote it' `
        ($escParsed -ceq $escReal) $escParsed

    $rEsc = Invoke-Candidate -Dir $dEsc
    Test-Id 'ESC110' 'the launcher REFUSES a pin file with an escaped key' ($rEsc.Exit -eq 3) ("exit $($rEsc.Exit)")
    Test-Id 'ESC111' 'and says a key was written with an escape sequence' `
        ($rEsc.Flat -match 'HAS A KEY WRITTEN WITH AN ESCAPE SEQUENCE')
    Test-Id 'ESC112' 'and explains that it is the same key once decoded' `
        ($rEsc.Flat -match 'is the same key as')
    Test-Id 'ESC113' 'and it does NOT report 9 of 10 unreviewed, which is what the bypass achieved' `
        (-not ($rEsc.Flat -match 'review\s+9 of 10')) $rEsc.Flat
    Test-Id 'ESC114' 'and nothing was loaded' (-not ($rEsc.Flat -match 'VELTRIS COMPONENT SET LOAD'))
    $cEsc = Invoke-Composer -Dir $dEsc
    Test-Id 'ESC115' 'the composer refuses it too' ($cEsc.Flat -match 'key written with an escape sequence') $cEsc.Flat

    # Other escapes in a key are refused as well, not just \u.
    foreach ($esc in @(
        @{ id = 'ESC120'; name = 'esc-tab';   seq = '\t' },
        @{ id = 'ESC121'; name = 'esc-quote'; seq = '\"' },
        @{ id = 'ESC122'; name = 'esc-nl';    seq = '\n' }
    )) {
        $dx = New-CandidateCopy -Name $esc.name
        $px = Join-Path $dx 'policy\accepted-policy-pins.json'
        $tx = [System.IO.File]::ReadAllText($px)
        $tx2 = $tx.Replace('"policy\\release-policy.json"', ('"policy' + $esc.seq + '\\release-policy.json"'))
        if ($tx2 -eq $tx) {
            Test-Id $esc.id ("a key containing {0} is refused" -f $esc.seq) $false 'could not inject the escape'
            continue
        }
        [System.IO.File]::WriteAllText($px, $tx2, (New-Object System.Text.UTF8Encoding($false)))
        $null = Set-ManifestDigestByHand -Dir $dx -Rel 'policy\accepted-policy-pins.json'
        $rx = Invoke-Candidate -Dir $dx
        Test-Id $esc.id ("a key containing {0} is refused" -f $esc.seq) `
            ($rx.Exit -eq 3 -and $rx.Flat -match 'ESCAPE SEQUENCE') ("exit $($rx.Exit): " + $rx.Flat.Substring(0, [Math]::Min(200, $rx.Flat.Length)))
    }

    # AND THE ESCAPE THAT MUST STILL BE ALLOWED. Every path key in these files
    # is written with `\\`, so a check that refused all escapes would refuse
    # every real package -- which is what DUP140 below would catch, and this
    # states it directly.
    $escCountInShipped = @([regex]::Matches(([System.IO.File]::ReadAllText((Join-Path $cand 'policy\accepted-policy-pins.json'))), '\\\\')).Count
    Test-Id 'ESC130' 'the shipped pin file does contain doubled backslashes in its keys' `
        ($escCountInShipped -ge 5) ("found $escCountInShipped")

    # AND THE POSITIVE CONTROL. The check must not be refusing everything.
    $dClean = New-CandidateCopy -Name 'dup-clean'
    $rClean = Invoke-Candidate -Dir $dClean
    Test-Id 'DUP140' 'an untouched package passes the duplicate check and starts' ($rClean.Exit -eq 0) ("exit $($rClean.Exit)")
    Test-Id 'DUP141' 'and says how many policy files it checked' ($rClean.Flat -match 'policy file\(s\) carry no duplicate keys')

    # -----------------------------------------------------------------------
    # EXTRA1xx  A SUBSTITUTED APPROVAL RECORD, and MISS1xx a missing one
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- EXTRA1xx / MISS1xx  substituted and missing approval records --'

    $dEx = New-CandidateCopy -Name 'extra-record'
    $exPin = Join-Path $dEx 'policy\accepted-policy-pins.json'
    $exDoc = (Get-Content -LiteralPath $exPin -Raw) | ConvertFrom-Json
    $exDoc.Accepted | Add-Member -NotePropertyName 'policy\NOT-A-REAL-FILE.ps1' -NotePropertyValue ('ab' * 32)
    [System.IO.File]::WriteAllText($exPin, (($exDoc | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    # Re-pinned by hand, or the manifest digest refuses the changed bytes
    # first and this test measures that instead -- which it did on its first
    # run, passing EXTRA101 for the wrong reason.
    $null = Set-ManifestDigestByHand -Dir $dEx -Rel 'policy\accepted-policy-pins.json'
    $rEx = Invoke-Candidate -Dir $dEx
    Test-Id 'EXTRA101' 'an approval record for a file the launcher never loads is REFUSED' ($rEx.Exit -eq 3) ("exit $($rEx.Exit)")
    Test-Id 'EXTRA102' 'and it is named' ($rEx.Flat -match 'NOT-A-REAL-FILE\.ps1')
    Test-Id 'EXTRA103' 'and the required set is printed, so the difference is visible' `
        ($rEx.Flat -match 'The required set is these 10 file\(s\)')
    Test-Id 'EXTRA104' 'and nothing was loaded' (-not ($rEx.Flat -match 'VELTRIS COMPONENT SET LOAD'))
    $cEx = Invoke-Composer -Dir $dEx
    Test-Id 'EXTRA105' 'the composer refuses it too' ($cEx.Flat -match 'not in the expected set') $cEx.Flat

    # A near-miss spelling, which is the reason this matters: an entry a
    # reviewer would read as the real one, enforced for nothing.
    $dNm = New-CandidateCopy -Name 'extra-nearmiss'
    $nmPin = Join-Path $dNm 'policy\accepted-policy-pins.json'
    $nmDoc = (Get-Content -LiteralPath $nmPin -Raw) | ConvertFrom-Json
    $nmDoc.Accepted | Add-Member -NotePropertyName 'launcher.ps1 ' -NotePropertyValue (
        (Get-FileHash -LiteralPath (Join-Path $dNm 'launcher.ps1') -Algorithm SHA256).Hash.ToLowerInvariant())
    [System.IO.File]::WriteAllText($nmPin, (($nmDoc | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $null = Set-ManifestDigestByHand -Dir $dNm -Rel 'policy\accepted-policy-pins.json'
    $rNm = Invoke-Candidate -Dir $dNm
    Test-Id 'EXTRA110' 'a near-miss spelling of a required file is refused rather than ignored' ($rNm.Exit -eq 3) ("exit $($rNm.Exit)")
    Test-Id 'EXTRA111' 'and the real file is still reported as unreviewed, not promoted by it' `
        (-not ($rNm.Flat -match 'review\s+9 of 10')) $rNm.Flat

    # A record whose path differs only in CASE is the same file on Windows and
    # must not be treated as an extra.
    $dCs = New-CandidateCopy -Name 'extra-case'
    $csPin = Join-Path $dCs 'policy\accepted-policy-pins.json'
    $csTxt = [System.IO.File]::ReadAllText($csPin)
    $csTxt = $csTxt.Replace('"launcher.ps1"', '"Launcher.PS1"')
    [System.IO.File]::WriteAllText($csPin, $csTxt, (New-Object System.Text.UTF8Encoding($false)))
    $null = Set-ManifestDigestByHand -Dir $dCs -Rel 'policy\accepted-policy-pins.json'
    $rCs = Invoke-Candidate -Dir $dCs
    Test-Id 'EXTRA120' 'a required path spelled in another case is NOT treated as an extra entry' `
        (-not ($rCs.Flat -match 'records a decision about')) $rCs.Flat
    Test-Id 'EXTRA121' 'and the package still starts with all ten unreviewed' `
        ($rCs.Exit -eq 0 -and $rCs.Flat -match 'review\s+10 of 10') ("exit $($rCs.Exit)")

    # MISSING: already refused per file, asserted here as its own case so the
    # four record classes the brief names are all covered in one place.
    $dMs = New-CandidateCopy -Name 'missing-record'
    $msPin = Join-Path $dMs 'policy\accepted-policy-pins.json'
    $msTxt = [System.IO.File]::ReadAllText($msPin)
    $msTxt = $msTxt.Replace('        "policy\\release-policy.json": "' + ('0' * 64) + '",' + "`r`n", '')
    $msTxt = $msTxt.Replace('        "policy\\release-policy.json": "' + ('0' * 64) + '",' + "`n", '')
    [System.IO.File]::WriteAllText($msPin, $msTxt, (New-Object System.Text.UTF8Encoding($false)))
    $null = Set-ManifestDigestByHand -Dir $dMs -Rel 'policy\accepted-policy-pins.json'
    $msStill = @([regex]::Matches($msTxt, 'release-policy\.json"\s*:')).Count
    Test-Id 'MISS101' 'the record for release-policy.json was removed from the pin file' ($msStill -eq 0) ("still $msStill")
    $rMs = Invoke-Candidate -Dir $dMs
    Test-Id 'MISS102' 'a MISSING approval record is refused' ($rMs.Exit -eq 3) ("exit $($rMs.Exit)")
    Test-Id 'MISS103' 'and names the file with nothing establishing its review state' `
        ($rMs.Flat -match 'release-policy\.json is in LAUNCHER-MANIFEST\.json and is not in accepted-policy-pins\.json')
    Test-Id 'MISS104' 'and does not count it as reviewed by omitting it' (-not ($rMs.Flat -match 'review\s+9 of 9'))

    # MODIFIED: a record changed to a digest that is not the file's.
    $dMo = New-CandidateCopy -Name 'modified-record'
    Set-SelfEntry -Dir $dMo -Value (Get-ReviewDigestForTest -Dir $dMo)
    $moPin = Join-Path $dMo 'policy\accepted-policy-pins.json'
    $moDoc = (Get-Content -LiteralPath $moPin -Raw) | ConvertFrom-Json
    $moDoc.Accepted.'launcher.ps1' = ('cd' * 32)
    [System.IO.File]::WriteAllText($moPin, (($moDoc | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Composer -Dir $dMo
    $rMo = Invoke-Candidate -Dir $dMo
    $moUn = -1
    if ($rMo.Flat -match 'review\s+(\d+) of (\d+) package file') { $moUn = [int]$matches[1] }
    Test-Id 'MODIF101' 'a MODIFIED record that is not the file''s digest leaves it a candidate' `
        ($moUn -ge 1) ("unreviewed $moUn")
    Test-Id 'MODIF102' 'and an arbitrary digest never promotes anything' ($rMo.Exit -eq 0 -and $moUn -ne 0) ("exit $($rMo.Exit), unreviewed $moUn")

    # -----------------------------------------------------------------------
    # DEV1xx  THE DEVELOPMENT BYPASS IS EXPLICIT AND NOT IN THE PACKAGE
    # (added 2026-11-29 cycle 5, closing an independent-review HOLD)
    #
    # The probe this covers: take a fully reviewed release package that starts
    # with its published identity, tamper with launcher.ps1 (refused -- good),
    # then flip release-policy.json to "development" and regenerate the
    # manifest. Both are data-file edits. The launcher STARTED and loaded the
    # tampered launcher, asking for no identity at all.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- DEV1xx  development mode must be asked for on the command line --'

    # a) the switch is required, and the mode alone is not enough
    $dSw = New-CandidateCopy -Name 'dev-switch'
    $rNoSw = Invoke-Candidate -Dir $dSw -NoDevelopmentSwitch
    Test-Id 'DEV101' 'a development package with no -Development switch REFUSES to start' ($rNoSw.Exit -eq 3) ("exit $($rNoSw.Exit)")
    Test-Id 'DEV102' 'and says nothing on the command line asked for one' `
        ($rNoSw.Flat -match 'NOTHING ON THE COMMAND LINE ASKED FOR ONE')
    Test-Id 'DEV103' 'and tells a participant not to use it' ($rNoSw.Flat -match 'Do not use it')
    Test-Id 'DEV104' 'and tells a developer what to pass' ($rNoSw.Flat -match 'pass -Development as well')
    Test-Id 'DEV105' 'and says the switch is deliberately not in the double-click entry point' `
        ($rNoSw.Flat -match 'deliberately not in')
    Test-Id 'DEV106' 'and nothing was loaded' (-not ($rNoSw.Flat -match 'VELTRIS COMPONENT SET LOAD'))
    $rWithSw = Invoke-Candidate -Dir $dSw
    Test-Id 'DEV107' 'with the switch it starts' ($rWithSw.Exit -eq 0) ("exit $($rWithSw.Exit)")
    Test-Id 'DEV108' 'and reports that both the switch and the mode agree' `
        ($rWithSw.Flat -match '-Development was passed AND release-policy\.json agrees')

    # b) the switch cannot demote a release either
    $dRelSw = New-CandidateCopy -Name 'dev-switch-on-release'
    $null = Set-FullyReviewedRelease -Dir $dRelSw
    $rRelSw = Invoke-Candidate -Dir $dRelSw -NoDevelopmentSwitch -ExtraArgs @('-Development')
    Test-Id 'DEV110' '-Development on a RELEASE package is refused as contradictory' ($rRelSw.Exit -eq 3) ("exit $($rRelSw.Exit)")
    Test-Id 'DEV111' 'and says the switch does not demote a release' ($rRelSw.Flat -match 'does not demote a release')
    Test-Id 'DEV112' 'and nothing was loaded' (-not ($rRelSw.Flat -match 'VELTRIS COMPONENT SET LOAD'))

    # c) THE WHOLE PROBE, end to end: the downgrade must now fail
    $dDg = New-CandidateCopy -Name 'downgrade-attack'
    $dgComp = Set-FullyReviewedRelease -Dir $dDg
    Test-Id 'DEV120' 'a fully reviewed release package was built' ($dgComp.Flat -match 'unreviewed policy : 0') $dgComp.Flat
    $rDg1 = Invoke-Candidate -Dir $dDg
    $dgId = ''
    $mdg = [regex]::Match($rDg1.Flat, 'computes as ([0-9a-f]{64})')
    if ($mdg.Success) { $dgId = $mdg.Groups[1].Value }
    Test-Id 'DEV121' 'it refuses with no identity and publishes the value to use' `
        ($rDg1.Exit -eq 3 -and $dgId -match '^[0-9a-f]{64}$') ("exit $($rDg1.Exit), id '$dgId'")
    $rDg2 = Invoke-Candidate -Dir $dDg -ExtraArgs @('-PackageIdentity', $dgId)
    Test-Id 'DEV122' 'and starts with the correct identity' ($rDg2.Exit -eq 0) ("exit $($rDg2.Exit)")

    # now the attacker: tamper, then try to downgrade
    [System.IO.File]::AppendAllText((Join-Path $dDg 'launcher.ps1'), "`r`n# attacker code would go here`r`n")
    $rDg3 = Invoke-Candidate -Dir $dDg -ExtraArgs @('-PackageIdentity', $dgId)
    Test-Id 'DEV123' 'a tampered launcher is refused on the published identity' ($rDg3.Exit -eq 3) ("exit $($rDg3.Exit)")
    $dgRp = Join-Path $dDg 'policy\release-policy.json'
    $dgRpDoc = (Get-Content -LiteralPath $dgRp -Raw) | ConvertFrom-Json
    $dgRpDoc.Mode = 'development'
    [System.IO.File]::WriteAllText($dgRp, (($dgRpDoc | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $null = Invoke-Composer -Dir $dDg
    $rDg4 = Invoke-Candidate -Dir $dDg -NoDevelopmentSwitch
    Test-Id 'DEV124' 'and flipping the mode to development plus regenerating the manifest NO LONGER STARTS IT' `
        ($rDg4.Exit -eq 3) ("exit $($rDg4.Exit): " + $rDg4.Flat.Substring(0, [Math]::Min(400, $rDg4.Flat.Length)))
    Test-Id 'DEV125' 'and the tampered launcher was not loaded' (-not ($rDg4.Flat -match 'VELTRIS COMPONENT SET LOAD'))
    Test-Id 'DEV126' 'and the refusal is about the mode, not about a digest' `
        ($rDg4.Flat -match 'DECLARES ITSELF A DEVELOPMENT CANDIDATE')

    # d) the participant entry point does not contain the switch
    $cmdText = [System.IO.File]::ReadAllText((Join-Path $cand 'Veltris Launcher.cmd'))
    $cmdCode = New-Object System.Collections.Generic.List[string]
    foreach ($ln in ($cmdText -split "`r?`n")) {
        $t = $ln.TrimStart()
        if ($t -match '^(rem\b|::)') { continue }
        [void]$cmdCode.Add($ln)
    }
    $cmdCodeText = ($cmdCode.ToArray() -join "`n")
    Test-Id 'DEV130' 'the double-click entry point does not pass -Development' `
        (-not ($cmdCodeText -match '-Development')) 'found -Development in non-comment lines of the .cmd'
    Test-Id 'DEV131' 'and it does ask for the package identity' ($cmdCodeText -match 'PackageIdentity')
    Test-Id 'DEV132' 'with a prompt, so a participant who double-clicks can supply one' `
        ($cmdCodeText -match 'set /p "VELTRIS_ID=')
    Test-Id 'DEV133' 'and quotation marks are stripped from what was typed' `
        ($cmdCodeText -match 'VELTRIS_ID:"=')
    Test-Id 'DEV134' 'and arguments given on the command line are still forwarded' ($cmdCodeText -match 'launcher\.ps1" %\*')

    # DEV14x  THE .cmd DRIVEN FOR REAL, not read as text.
    #
    # DEV130-DEV134 check what the file says. These start it. A prompt added
    # to the one file a participant double-clicks is worth more than a static
    # check: a `set /p` that blocked on redirected input, or one that fired
    # when arguments were given, would break every automated path through the
    # entry point and would not show up in a text scan.
    function Invoke-EntryCmd {
        param([Parameter(Mandatory = $true)][string]$Dir,
              [Parameter(Mandatory = $false)][AllowEmptyString()][string]$ArgLine = '',
              [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Typed = '',
              # Keystrokes for the MENU, after the prompt has taken its line.
              # Without a quit key the launcher starts, draws the menu, finds
              # no more input and exits 2 (EXIT_NOINPUT) -- which is not a
              # refusal, and the first version of DEV153 read it as one.
              [Parameter(Mandatory = $false)][string[]]$ThenKeys = @())
        $o = Join-Path $work ('cmd-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
        $inFile = $o + '.in'
        # A REAL FILE, not NUL: Start-Process rejects a device name for
        # RedirectStandardInput. An empty file is end-of-input, which is what
        # a `set /p` with nothing typed has to survive.
        $lines = New-Object System.Collections.Generic.List[string]
        if ($Typed -ne '') { [void]$lines.Add($Typed) }
        foreach ($k in @($ThenKeys)) { [void]$lines.Add($k) }
        $stdinText = ''
        if ($lines.Count -gt 0) { $stdinText = (($lines.ToArray() -join "`r`n") + "`r`n") }
        [System.IO.File]::WriteAllText($inFile, $stdinText, (New-Object System.Text.UTF8Encoding($false)))
        $sp = @{
            FilePath = (Join-Path $Dir 'Veltris Launcher.cmd')
            NoNewWindow = $true
            RedirectStandardOutput = $o; RedirectStandardInput = $inFile
        }
        if ($ArgLine -ne '') { $sp['ArgumentList'] = $ArgLine }
        # Bounded: a launcher that waited for input it was not given would
        # otherwise stop this suite rather than fail one assertion.
        $w = Start-VeltrisChildAndWait -Splat $sp
        $p = $w.Process
        $t = ''
        if ($w.TimedOut) { $t = 'LAUNCHER TIMED OUT' }
        if (Test-Path -LiteralPath $o) { $t = [System.IO.File]::ReadAllText($o) }
        foreach ($f in @($o, $inFile)) { if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force } }
        return [pscustomobject]@{ Exit = $p.ExitCode; Text = $t; Flat = ($t -replace '\s+', ' ') }
    }

    $dCmd = New-CandidateCopy -Name 'entry-cmd'
    # a) arguments given: the prompt must not appear, and the launcher runs
    $ec1 = Invoke-EntryCmd -Dir $dCmd -ArgLine '-CheckOnly -Development'
    Test-Id 'DEV140' 'given arguments, the entry point does NOT prompt' `
        (-not ($ec1.Flat -match 'Package identity \(or Enter')) $ec1.Flat.Substring(0, [Math]::Min(200, $ec1.Flat.Length))
    Test-Id 'DEV141' 'and the launcher ran' ($ec1.Flat -match 'review 10 of 10') ("exit $($ec1.Exit)")
    Test-Id 'DEV142' 'and exited 0' ($ec1.Exit -eq 0) ("exit $($ec1.Exit)")

    # b) double-clicked, nothing typed: the prompt appears, survives
    #    end-of-input, and the launcher refuses because this is a
    #    development package and the .cmd does not pass -Development.
    $ec2 = Invoke-EntryCmd -Dir $dCmd
    Test-Id 'DEV143' 'double-clicked, it asks for the package identity' `
        ($ec2.Flat -match 'Package identity \(or Enter') $ec2.Flat.Substring(0, [Math]::Min(300, $ec2.Flat.Length))
    Test-Id 'DEV144' 'and end-of-input does not hang it: it says it is continuing without one' `
        ($ec2.Flat -match 'Continuing with no package identity')
    Test-Id 'DEV145' 'and a development package double-clicked REFUSES, which is the point' `
        ($ec2.Exit -eq 3 -and $ec2.Flat -match 'DECLARES ITSELF A DEVELOPMENT CANDIDATE') ("exit $($ec2.Exit)")
    Test-Id 'DEV146' 'and it tells the reader to obtain the release package again' `
        ($ec2.Flat -match 'Obtain the release package again')

    # c) a release package, double-clicked, with the identity TYPED at the
    #    prompt. This is the gap cycle 4 recorded as open: a participant who
    #    double-clicks had no way to supply the one check that mattered.
    $dCmdRel = New-CandidateCopy -Name 'entry-cmd-release'
    $null = Set-FullyReviewedRelease -Dir $dCmdRel
    $relRun = Invoke-Candidate -Dir $dCmdRel
    $relId = ''
    $mrel = [regex]::Match($relRun.Flat, 'computes as ([0-9a-f]{64})')
    if ($mrel.Success) { $relId = $mrel.Groups[1].Value }
    Test-Id 'DEV150' 'a reviewed release package publishes an identity' ($relId -match '^[0-9a-f]{64}$') $relId
    $ec3 = Invoke-EntryCmd -Dir $dCmdRel
    Test-Id 'DEV151' 'double-clicked with nothing typed, a RELEASE package refuses' `
        ($ec3.Exit -eq 3 -and $ec3.Flat -match 'no package identity was supplied') ("exit $($ec3.Exit)")
    $ec4 = Invoke-EntryCmd -Dir $dCmdRel -Typed ('0' * 64)
    Test-Id 'DEV152' 'and a WRONG identity typed at the prompt is refused' `
        ($ec4.Exit -eq 3 -and $ec4.Flat -match 'THE PACKAGE IDENTITY DOES NOT MATCH') ("exit $($ec4.Exit)")
    # THE POSITIVE CASE, which is the gap being closed. 'Q' quits the menu,
    # so this is a clean start and a clean exit rather than a start that ran
    # out of input.
    $ec5 = Invoke-EntryCmd -Dir $dCmdRel -Typed $relId -ThenKeys @('Q')
    Test-Id 'DEV153' 'and the CORRECT identity typed at the prompt STARTS the release package' `
        ($ec5.Exit -eq 0) ("exit $($ec5.Exit): " + $ec5.Flat.Substring(0, [Math]::Min(400, $ec5.Flat.Length)))
    Test-Id 'DEV154' 'and the launcher says it matched a value from outside the package' `
        ($ec5.Flat -match 'MATCHES the value supplied from outside this package')
    Test-Id 'DEV154b' 'and release mode reports every file accepted' `
        ($ec5.Flat -match 'RELEASE MODE: all \d+ component\(s\) and all \d+ package file\(s\) are accepted')
    # -cmatch, not -match: PowerShell's -match is case-INSENSITIVE, so
    # 'LOADED' also matches the refusal sentence 'Nothing was loaded.' and an
    # assertion that a package did NOT load would pass on a package that did
    # not load AND on one that said so. DEV156 found that the hard way.
    Test-Id 'DEV154c' 'and the component set actually loaded, so it really started' ($ec5.Flat -cmatch 'VELTRIS COMPONENT SET LOAD')
    # Quotation marks pasted around the value must not break it.
    $ec6 = Invoke-EntryCmd -Dir $dCmdRel -Typed ('"' + $relId + '"') -ThenKeys @('Q')
    Test-Id 'DEV155' 'an identity pasted with quotation marks around it still works' `
        ($ec6.Exit -eq 0) ("exit $($ec6.Exit)")
    # And the gate is still the gate: reaching the menu required the identity.
    $ec7 = Invoke-EntryCmd -Dir $dCmdRel -Typed ('f' * 64) -ThenKeys @('Q')
    Test-Id 'DEV156' 'while a wrong identity never reaches the menu, whatever is typed after it' `
        ($ec7.Exit -eq 3 -and -not ($ec7.Flat -cmatch 'VELTRIS COMPONENT SET LOAD')) ("exit $($ec7.Exit)")

    # e) REGENERATING THE MANIFEST STILL APPROVES NOTHING, and now also
    #    invalidates a published identity -- so a recomposed package cannot
    #    pass as the one that was announced.
    $dRg = New-CandidateCopy -Name 'regen-identity'
    $null = Set-FullyReviewedRelease -Dir $dRg
    $rRg1 = Invoke-Candidate -Dir $dRg
    $rgId = ''
    $mrg = [regex]::Match($rRg1.Flat, 'computes as ([0-9a-f]{64})')
    if ($mrg.Success) { $rgId = $mrg.Groups[1].Value }
    Test-Id 'REGEN101' 'a reviewed release package has an identity' ($rgId -match '^[0-9a-f]{64}$') $rgId
    $pinBefore = (Get-FileHash -LiteralPath (Join-Path $dRg 'policy\accepted-policy-pins.json') -Algorithm SHA256).Hash.ToLowerInvariant()
    [System.IO.File]::AppendAllText((Join-Path $dRg 'launcher.ps1'), "`r`n# an edit the operator made`r`n")
    $null = Invoke-Composer -Dir $dRg
    $pinAfter = (Get-FileHash -LiteralPath (Join-Path $dRg 'policy\accepted-policy-pins.json') -Algorithm SHA256).Hash.ToLowerInvariant()
    Test-Id 'REGEN102' 'regenerating the manifest does not touch the pin file at all' ($pinBefore -ceq $pinAfter) ("before $pinBefore after $pinAfter")
    $rRg2 = Invoke-Candidate -Dir $dRg -ExtraArgs @('-PackageIdentity', $rgId)
    Test-Id 'REGEN103' 'and the edited package is refused even with the published identity' ($rRg2.Exit -eq 3) ("exit $($rRg2.Exit)")
    # THE REFUSAL IS ABOUT THE REVIEW STATE, NOT THE IDENTITY, and that order
    # is deliberate: "this file is not reviewed" is something the operator can
    # act on, and it is reported before "this is not the package you were
    # promised". The first version of REGEN104 asserted the identity message
    # here and failed, because the earlier, more useful refusal fired. That
    # was the test being wrong about its own design.
    Test-Id 'REGEN104' 'and the refusal names the file the edit left unreviewed, before any identity complaint' `
        ($rRg2.Flat -match 'package file\(s\) are not accepted' -and $rRg2.Flat -match 'launcher\.ps1') $rRg2.Flat

    # NOW the identity question on its own: complete an honest re-review of
    # the edited package, so nothing is unreviewed, and show that the
    # published identity STILL does not match it. That is the property --
    # re-reviewing and recomposing cannot reproduce an announced identity.
    $null = Set-FullyReviewedRelease -Dir $dRg
    $rRg3 = Invoke-Candidate -Dir $dRg -ExtraArgs @('-PackageIdentity', $rgId)
    Test-Id 'REGEN105' 'a fully RE-reviewed edited package is still refused on the published identity' `
        ($rRg3.Exit -eq 3 -and $rRg3.Flat -match 'THE PACKAGE IDENTITY DOES NOT MATCH') ("exit $($rRg3.Exit): " + $rRg3.Flat.Substring(0, [Math]::Min(300, $rRg3.Flat.Length)))
    $rRg4 = Invoke-Candidate -Dir $dRg
    $rgId2 = ''
    $mrg2 = [regex]::Match($rRg4.Flat, 'computes as ([0-9a-f]{64})')
    if ($mrg2.Success) { $rgId2 = $mrg2.Groups[1].Value }
    Test-Id 'REGEN106' 'because the edit changed the identity' ($rgId2 -match '^[0-9a-f]{64}$' -and $rgId2 -cne $rgId) ("was $rgId now $rgId2")
    $rRg5 = Invoke-Candidate -Dir $dRg -ExtraArgs @('-PackageIdentity', $rgId2)
    Test-Id 'REGEN107' 'and it starts only on the NEW identity, which must be published afresh' ($rRg5.Exit -eq 0) ("exit $($rRg5.Exit)")

    # f) THE POLICY FILE'S BYTES ARE STILL AUTHENTICATED.
    #    The self entry compares against the review decisions, not the file's
    #    own digest -- so prose in the pin file is outside that comparison.
    #    The package identity covers the bytes, and this is the assertion that
    #    it does. (The first version of this probe edited the text with a
    #    literal that PS 5.1's ConvertTo-Json formatting never produces, so it
    #    silently tested an unmodified file and reported a gap that was not
    #    there. The byte comparison below is why that cannot happen again.)
    $dPr = New-CandidateCopy -Name 'prose-bytes'
    $null = Set-FullyReviewedRelease -Dir $dPr
    $rPr1 = Invoke-Candidate -Dir $dPr
    $prId = ''
    $mpr = [regex]::Match($rPr1.Flat, 'computes as ([0-9a-f]{64})')
    if ($mpr.Success) { $prId = $mpr.Groups[1].Value }
    $prPin = Join-Path $dPr 'policy\accepted-policy-pins.json'
    $prBefore = (Get-FileHash -LiteralPath $prPin -Algorithm SHA256).Hash.ToLowerInvariant()
    $prDoc = (Get-Content -LiteralPath $prPin -Raw) | ConvertFrom-Json
    $prDoc.Note = 'TAMPERED PROSE. ' + [string]$prDoc.Note
    [System.IO.File]::WriteAllText($prPin, (($prDoc | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))
    $prAfter = (Get-FileHash -LiteralPath $prPin -Algorithm SHA256).Hash.ToLowerInvariant()
    Test-Id 'BYTES101' 'the pin file bytes really did change, so this test is not vacuous' ($prBefore -cne $prAfter) ("before $prBefore after $prAfter")
    $prEntriesOk = $true
    $prDoc2 = (Get-Content -LiteralPath $prPin -Raw) | ConvertFrom-Json
    foreach ($rel in $EXPECT10) {
        if (([string]$prDoc2.Accepted.$rel) -eq '') { $prEntriesOk = $false }
    }
    Test-Id 'BYTES102' 'and no approval record was changed, only prose' $prEntriesOk
    $null = Invoke-Composer -Dir $dPr
    $rPr2 = Invoke-Candidate -Dir $dPr -ExtraArgs @('-PackageIdentity', $prId)
    Test-Id 'BYTES103' 'a prose-only edit to the pin file still breaks the published identity' ($rPr2.Exit -eq 3) ("exit $($rPr2.Exit)")
    Test-Id 'BYTES104' 'so the policy file''s BYTES are authenticated, not just its decisions' `
        ($rPr2.Flat -match 'THE PACKAGE IDENTITY DOES NOT MATCH')

    # -----------------------------------------------------------------------
    # S9xx  THE CANDIDATE WAS NOT TOUCHED
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- S9xx  this suite did not modify the real candidate --'
    $realAfter = Get-TreeDigest -Dir $cand
    Test-Id 'S901' 'the real candidate is byte-identical after every attack' ($realBefore -ceq $realAfter) ("before $realBefore after $realAfter")

} finally {
    # Copies are temporary and are removed. A failure leaves the real
    # candidate untouched either way, which S901 measures.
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
        ("security-blockers ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
