# ===========================================================================
# distribution.tests.ps1 -- the participant package, and its verifier.
#
# The package claims two things. Both are tested rather than asserted:
#
#   1. The verifier CATCHES a damaged, missing or added file. Tested by doing
#      each of those to a throwaway copy and checking the exit code and the
#      message. A verifier that only ever passes is not a verifier.
#
#   2. The build is REPRODUCIBLE apart from BuiltUtc. Tested by building
#      twice into different directories and comparing every file, then
#      comparing the manifests with that one field removed.
#
# Nothing here touches the operator's folders: every package is built into a
# fresh directory under the system temp directory and removed at the end.
# ===========================================================================

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$BuilderPath,
    [Parameter(Mandatory = $true)][string]$LauncherCandidate
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object System.Collections.Generic.List[string]

function Test-Id {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [string]$Detail = ''
    )
    if ($script:Ids -contains $Id) { throw "duplicate test id $Id" }
    [void]$script:Ids.Add($Id)
    if ($Ok) { $script:Pass++ } else {
        $script:Fail++
        Write-Host ('  FAIL  {0}  {1}' -f $Id, $What)
        if ($Detail -ne '') { Write-Host ('          ' + $Detail) }
    }
}
function Test-Eq {
    param([string]$Id, [string]$What, $Got, $Want)
    Test-Id -Id $Id -What $What -Ok ([string]$Got -ceq [string]$Want) `
        -Detail ("got  [{0}]`r`n          want [{1}]" -f $Got, $Want)
}

function Set-VeltrisTestPins {
    <#
      Rewrite every client-digest pin in a candidate COPY to $Digest, and
      return how many were changed.

      Only ever called on a throwaway copy under the temp directory. It exists
      because a release package must now name the client its launcher starts,
      so a fixture that wants to test anything else has to satisfy that first.

      It returns the count so a caller can refuse to proceed on zero: a
      rewriting helper that matched nothing and said so by returning quietly is
      how Cycle 12's build-identity guard stopped guarding anything.
    #>
    param(
        [Parameter(Mandatory = $true)][string]$CandidateDir,
        [Parameter(Mandatory = $true)][string]$Digest
    )
    $changed = 0
    foreach ($f in (Get-ChildItem -LiteralPath $CandidateDir -Recurse -File -Filter *.ps1)) {
        $text = [System.IO.File]::ReadAllText($f.FullName)
        $new = [System.Text.RegularExpressions.Regex]::Replace(
            $text,
            "(?i)([A-Za-z_:]*exe_?sha256\s*=\s*')([0-9a-f]{64})(')",
            ('${1}' + $Digest + '${3}'))
        if ($new -cne $text) {
            [System.IO.File]::WriteAllText($f.FullName, $new, (New-Object System.Text.UTF8Encoding($false)))
            $changed++
        }
    }
    if ($changed -eq 0) {
        throw "Set-VeltrisTestPins rewrote nothing in $CandidateDir -- the fixture would prove nothing"
    }
    return $changed
}

function Invoke-Child {
    <#
      A child powershell.exe, so a native exit code can be observed. Both the
      builder and the verifier end with `exit`, and `exit` in a script called
      with `&` or dot-sourced ENDS THE CALLER -- which is how an earlier
      attempt at capturing this output silently skipped the lines after it.
    #>
    param([string]$ScriptPath, [string[]]$ChildArgs = @())
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe')
    $list = New-Object System.Collections.Generic.List[string]
    foreach ($a in @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath)) {
        [void]$list.Add($a)
    }
    foreach ($a in @($ChildArgs)) { [void]$list.Add($a) }
    # Quoted PER ARGUMENT: a path with a space joined into one string becomes
    # two arguments, and the test then measures nothing.
    $psi.Arguments = (@($list.ToArray() | ForEach-Object { '"' + $_ + '"' }) -join ' ')
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $p = [System.Diagnostics.Process]::Start($psi)
    # BOTH STREAMS CONCURRENTLY. Sequential ReadToEnd calls -- stdout, then
    # stderr -- deadlock when the child fills the stderr buffer while the
    # parent is still blocked reading stdout: the child cannot write, so it
    # never exits, so stdout never closes. The timeout below cannot save it,
    # because the deadlock is on the line before it. The same pattern stalled
    # menu-e2e.ps1 for ten minutes twice on 2026-11-30; this one had not been
    # unlucky yet.
    $tOut = $p.StandardOutput.ReadToEndAsync()
    $tErr = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(180000)) {
        try { $p.Kill() } catch { }
        $null = $p.WaitForExit(10000)
        return [pscustomobject]@{ Text = 'CHILD TIMED OUT'; Exit = -999 }
    }
    # Required: WaitForExit(int) does not wait for the readers.
    $p.WaitForExit()
    $o = $tOut.Result
    $e = $tErr.Result
    $code = $p.ExitCode
    $p.Dispose()
    return [pscustomobject]@{ Text = ($o + $e); Exit = $code }
}

$fixRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-dist-test-' + [guid]::NewGuid().ToString('N').Substring(0, 12))
[void][System.IO.Directory]::CreateDirectory($fixRoot)
$pkgA = Join-Path $fixRoot 'a'
$pkgB = Join-Path $fixRoot 'b'

Write-Host ''
Write-Host '=== VELTRIS DISTRIBUTION CANDIDATE ==='
Write-Host ('fixture : ' + $fixRoot)
Write-Host ''

# --- D1xx the build -------------------------------------------------------
$r = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $pkgA, '-DevelopmentPackage')
Test-Eq 'D101' 'the builder exits 0' $r.Exit 0
Test-Id 'D102' 'and says nothing is signed' ($r.Text -match 'NOT SIGNED')
Test-Id 'D103' 'and that the client is referenced, not included' ($r.Text -match 'referenced, not included')
Test-Id 'D104' 'every launcher file was verified after the copy' ($r.Text -match 'each verified after the copy')
Test-Id 'D105' 'the separate template copy matches the pinned one' ($r.Text -match "identical to the launcher's pinned copy")

foreach ($need in @('READ-THIS-FIRST.txt', 'INSTALL.txt', 'WALLET-BACKUP.txt',
        'CLIENT-REFERENCE.txt', 'TOR.txt', 'MAINNET-READINESS.txt',
        'RELEASE-AUTHENTICATION.txt', 'DISTRIBUTION-MANIFEST.json',
        'SHA256SUMS.txt', 'Verify-VeltrisPackage.ps1',
        'launcher\launcher.ps1', 'launcher\Veltris Launcher.cmd',
        'launcher\policy\accepted-pins.json',
        'launcher\policy\accepted-policy-pins.json',
        'launcher\components\VeltrisPayout.ps1',
        'launcher\components\VeltrisChainView.ps1',
        'config\node.toml.public-testnet-tor-template')) {
    $id = 'D1' + ('{0:D2}' -f (10 + $script:Ids.Count))
    Test-Id $id ("the package carries " + $need) ([System.IO.File]::Exists((Join-Path $pkgA $need))) "missing: $need"
}

# THE EXECUTABLE AND TOR MUST NOT BE IN IT.
Test-Id 'D140' 'veltris-node.exe is NOT in the package' (
    @(Get-ChildItem -LiteralPath $pkgA -Recurse -File -Filter '*.exe').Count -eq 0)
Test-Id 'D141' 'no DLL is in the package either' (
    @(Get-ChildItem -LiteralPath $pkgA -Recurse -File -Filter '*.dll').Count -eq 0)
Test-Id 'D142' 'and no archive that could hide one' (
    @(Get-ChildItem -LiteralPath $pkgA -Recurse -File | Where-Object { $_.Extension -in @('.zip', '.7z', '.gz', '.msi') }).Count -eq 0)

$mf = [System.IO.File]::ReadAllText((Join-Path $pkgA 'DISTRIBUTION-MANIFEST.json')) | ConvertFrom-Json
Test-Eq 'D143' 'the manifest names the supply cap' $mf.MaxSupplyVltr 40000000
Test-Eq 'D144' 'eight decimals' $mf.Decimals 8
Test-Eq 'D145' 'the network' $mf.NetworkId 'veltris-public-testnet-1'
Test-Eq 'D146' 'the genesis' $mf.Genesis '005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab'
Test-Eq 'D147' 'coinbase maturity' $mf.CoinbaseMaturityBlocks 100
Test-Eq 'D148' 'the client digest it expects' $mf.ClientReference.Sha256 '7a239e5abcd03e0b8692a4604e626f3b2e3dfd0a07575474cf984941ec8bb854'
Test-Eq 'D149' 'and its size' $mf.ClientReference.Bytes 3341312
Test-Id 'D150' 'the label says internal candidate' ($mf.Label -match 'INTERNAL CANDIDATE')
Test-Id 'D151' 'and not signed, not published, not reviewed' (
    ($mf.Label -match 'NOT SIGNED') -and ($mf.Label -match 'NOT PUBLISHED') -and ($mf.Label -match 'NOT REVIEWED'))
Test-Id 'D152' 'the manifest lists what is deliberately absent' (@($mf.NotIncluded).Count -ge 3)
Test-Id 'D153' 'including the Tor allowlist reason' ((@($mf.NotIncluded) -join ' ') -match 'allowlist is empty')
Test-Id 'D154' 'the sums are described as NOT proof against tampering' (
    $mf.WhatTheSumsProve -match 'NOT that this is the package its authors made')
Test-Id 'D155' 'BuiltUtc is named as the only varying field' (
    (@($mf.Reproducibility.ExcludedFromComparison) -join ',') -ceq 'BuiltUtc')
Test-Id 'D156' 'the file list is not empty' (@($mf.Files).Count -ge 30)
Test-Eq 'D157' 'and FileCount agrees with it' $mf.FileCount @($mf.Files).Count

# --- D2xx the verifier on an intact package ------------------------------
$v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
Test-Eq 'D201' 'the verifier exits 0 on an intact package' $v.Exit 0
Test-Id 'D202' 'and reports zero problems' ($v.Text -match 'problems      : 0')
Test-Id 'D203' 'and says what the sums do not mean' ($v.Text -match 'WHAT IT DOES NOT MEAN')
Test-Id 'D204' 'and points at the missing signature' ($v.Text -match 'no signature')
# CYCLE 10. The verification a participant can make BEFORE executing anything
# from the package: one digest, with a command that is part of Windows.
Test-Id 'D204b' 'and names the out-of-band check, with a command not from the package' (
    $v.Text -match 'Get-FileHash \.\\SHA256SUMS\.txt' -and $v.Text -match 'out of band')
Test-Id 'D204c' 'and says the sums now cover the verifier as well' (
    $v.Text -match 'this script included')
$checked = 0
if ($v.Text -match 'files checked : (\d+)') { $checked = [int]$matches[1] }
Test-Id 'D205' 'it checked every file in the sums' ($checked -ge 30) "checked $checked"
Test-Id 'D206' 'and matched all of them' ($v.Text -match ("matched       : {0}" -f $checked))

# --- D3xx NEGATIVE CONTROLS -- the verifier must bite -------------------
# 1. one changed byte in the launcher.
$target = Join-Path $pkgA 'launcher\launcher.ps1'
$keep = [System.IO.File]::ReadAllBytes($target)
try {
    [System.IO.File]::AppendAllText($target, "`r`n# one added comment`r`n")
    $v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
    Test-Eq 'D301' 'one added comment makes the verifier fail' $v.Exit 1
    Test-Id 'D302' 'and it names the file as CHANGED' ($v.Text -match 'CHANGED   launcher\\launcher\.ps1')
    Test-Id 'D303' 'and prints both digests' ($v.Text -match 'it is   ' -and $v.Text -match 'sums say ')
    Test-Id 'D304' 'and says not to run the launcher' ($v.Text -match 'Do not run the launcher')
} finally {
    [System.IO.File]::WriteAllBytes($target, $keep)
}
$v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
Test-Eq 'D305' 'restoring the byte makes it pass again' $v.Exit 0

# 2. a missing file.
$victim = Join-Path $pkgA 'launcher\components\VeltrisPayout.ps1'
$keep2 = [System.IO.File]::ReadAllBytes($victim)
try {
    [System.IO.File]::Delete($victim)
    $v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
    Test-Eq 'D306' 'a deleted file makes the verifier fail' $v.Exit 1
    Test-Id 'D307' 'and it is reported as MISSING' ($v.Text -match 'MISSING   launcher\\components\\VeltrisPayout\.ps1')
} finally {
    [System.IO.File]::WriteAllBytes($victim, $keep2)
}

# 3. an ADDED file. A package someone put something extra into is not the
#    package, even though every listed file still matches.
$intruder = Join-Path $pkgA 'launcher\components\VeltrisExtra.ps1'
try {
    [System.IO.File]::WriteAllText($intruder, "# not in the sums`r`n")
    $v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
    Test-Eq 'D308' 'an added file makes the verifier fail' $v.Exit 1
    Test-Id 'D309' 'and it is reported as EXTRA' ($v.Text -match 'EXTRA     launcher\\components\\VeltrisExtra\.ps1')
} finally {
    if ([System.IO.File]::Exists($intruder)) { [System.IO.File]::Delete($intruder) }
}

# 4. SHA256SUMS.txt itself gone: a refusal, not a pass.
$sums = Join-Path $pkgA 'SHA256SUMS.txt'
$keep3 = [System.IO.File]::ReadAllBytes($sums)
try {
    [System.IO.File]::Delete($sums)
    $v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
    Test-Eq 'D310' 'no sums file is exit 2, not exit 0' $v.Exit 2
    Test-Id 'D311' 'and it says the package is incomplete' ($v.Text -match 'not a complete package')
} finally {
    [System.IO.File]::WriteAllBytes($sums, $keep3)
}

# 5. An EMPTY sums file: a check that examines nothing must not pass.
try {
    [System.IO.File]::WriteAllText($sums, '')
    $v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
    Test-Eq 'D312' 'an empty sums file is exit 2' $v.Exit 2
    Test-Id 'D313' 'and it says a check that examines nothing is not a check' (
        $v.Text -match 'examines nothing is not a check')
} finally {
    [System.IO.File]::WriteAllBytes($sums, $keep3)
}
$v = Invoke-Child -ScriptPath (Join-Path $pkgA 'Verify-VeltrisPackage.ps1') -ChildArgs @('-Quiet','-IntegrityOnly')
Test-Eq 'D314' 'and after restoring it, it passes' $v.Exit 0

# --- D4xx reproducibility ------------------------------------------------
$r2 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $pkgB, '-DevelopmentPackage')
Test-Eq 'D401' 'a second build exits 0' $r2.Exit 0

$filesA = @{}
foreach ($f in @(Get-ChildItem -LiteralPath $pkgA -File -Recurse)) {
    $filesA[$f.FullName.Substring($pkgA.Length).TrimStart('\')] = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
}
$filesB = @{}
foreach ($f in @(Get-ChildItem -LiteralPath $pkgB -File -Recurse)) {
    $filesB[$f.FullName.Substring($pkgB.Length).TrimStart('\')] = (Get-FileHash -LiteralPath $f.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
}
Test-Eq 'D402' 'both builds hold the same number of files' $filesB.Count $filesA.Count
Test-Id 'D403' 'and the same paths' (
    ((@($filesA.Keys | Sort-Object)) -join '|') -ceq ((@($filesB.Keys | Sort-Object)) -join '|'))

# Every file identical EXCEPT the manifest and the sums, which carry BuiltUtc
# (directly, and through the manifest's own digest).
$differ = New-Object System.Collections.Generic.List[string]
foreach ($k in @($filesA.Keys | Sort-Object)) {
    if ($filesA[$k] -cne $filesB[$k]) { [void]$differ.Add($k) }
}
$expectedDiffer = @('DISTRIBUTION-MANIFEST.json', 'SHA256SUMS.txt')
Test-Id 'D404' 'only the manifest and the sums differ between two builds' (
    ((@($differ.ToArray() | Sort-Object)) -join '|') -ceq ((@($expectedDiffer | Sort-Object)) -join '|')) `
    ("differ: " + ((@($differ.ToArray())) -join ', '))

# And they differ ONLY because of BuiltUtc: strip it and compare.
$mA = [System.IO.File]::ReadAllText((Join-Path $pkgA 'DISTRIBUTION-MANIFEST.json'))
$mB = [System.IO.File]::ReadAllText((Join-Path $pkgB 'DISTRIBUTION-MANIFEST.json'))
Test-Id 'D405' 'the two manifests are not byte-identical' ($mA -cne $mB)
$strip = { param($t) ($t -replace '"BuiltUtc":\s*"[^"]*"', '"BuiltUtc": "<stripped>"') }
Test-Id 'D406' 'and with BuiltUtc removed they ARE identical' (
    (& $strip $mA) -ceq (& $strip $mB))
# The sums differ only in the manifest's row.
$sA = @([System.IO.File]::ReadAllLines((Join-Path $pkgA 'SHA256SUMS.txt')) | Where-Object { $_ -notmatch 'DISTRIBUTION-MANIFEST\.json$' })
$sB = @([System.IO.File]::ReadAllLines((Join-Path $pkgB 'SHA256SUMS.txt')) | Where-Object { $_ -notmatch 'DISTRIBUTION-MANIFEST\.json$' })
Test-Id 'D407' 'the sums differ only in the manifest row' (($sA -join "`n") -ceq ($sB -join "`n"))

# --- D5xx the sums file's own form ---------------------------------------
$lines = @([System.IO.File]::ReadAllLines((Join-Path $pkgA 'SHA256SUMS.txt')) | Where-Object { $_.Trim() -ne '' })
Test-Id 'D501' 'every row is coreutils format: 64 hex, two spaces, a path' (
    @($lines | Where-Object { $_ -notmatch '^[0-9a-f]{64}  .+$' }).Count -eq 0)
Test-Id 'D502' 'the rows are sorted' (
    (($lines -join "`n")) -ceq ((@($lines | Sort-Object) -join "`n")))
$raw = [System.IO.File]::ReadAllBytes((Join-Path $pkgA 'SHA256SUMS.txt'))
# A COUNTING LOOP, NOT A PIPELINE. Under Set-StrictMode -Version 2.0
# (pipeline | Where-Object).Count THROWS when nothing matches, and nothing
# matching is exactly the passing case here. That killed the suite once.
$crlf = 0
for ($bi = 0; $bi -lt ($raw.Length - 1); $bi++) {
    if ($raw[$bi] -eq 13 -and $raw[$bi + 1] -eq 10) { $crlf++ }
}
Test-Id 'D503' 'the sums file has LF endings, not CRLF' ($crlf -eq 0) ('CRLF pairs: ' + $crlf)
Test-Id 'D504' 'and no byte-order mark' (
    -not ($raw.Length -ge 3 -and $raw[0] -eq 239 -and $raw[1] -eq 187 -and $raw[2] -eq 191))
$verifierText = [System.IO.File]::ReadAllText((Join-Path $pkgA 'Verify-VeltrisPackage.ps1'))
# INVERTED IN CYCLE 10, deliberately. This used to assert the verifier was
# NOT in the sums, on the reasoning that "a file cannot usefully check
# itself". That is true of a SELF-check and beside the point: with the
# verifier outside SHA256SUMS.txt, an out-of-band digest of that file -- or a
# signature over it, which is the whole plan -- covered every file in the
# package EXCEPT the one a participant is instructed to execute first.
Test-Id 'D505' 'the verifier IS in the sums, so one external digest covers it too' (
    @($lines | Where-Object { $_ -match 'Verify-VeltrisPackage\.ps1$' }).Count -eq 1)
# The package's OWN sums file is the one thing it cannot list, and the match
# is on the exact path: the launcher's component set carries a SHA256SUMS.txt
# of its own, so `SHA256SUMS\.txt$` matches a row that is supposed to be there.
Test-Id 'D505b' 'and the top-level SHA256SUMS.txt is the only file it cannot cover: itself' (
    @($lines | Where-Object { $_ -match '^[0-9a-f]{64}  SHA256SUMS\.txt$' }).Count -eq 0)
Test-Id 'D505e' 'while the launcher component set keeps its own sums file, which IS covered' (
    @($lines | Where-Object { $_ -match '^[0-9a-f]{64}  launcher\\SHA256SUMS\.txt$' }).Count -eq 1)
# The verifier says so, and says what a self-check is worth.
Test-Id 'D505c' 'the verifier refuses to pass if the sums do not cover it' (
    $verifierText -match 'NOT COVERED' -and $verifierText -match 'SHA256SUMS\.txt has no line for the verifier itself')
Test-Id 'D505d' 'and tells the participant the step that needs nothing from the package' (
    $verifierText -match 'Get-FileHash \.\\SHA256SUMS\.txt')
Test-Id 'D506' 'but the manifest IS' (
    @($lines | Where-Object { $_ -match 'DISTRIBUTION-MANIFEST\.json$' }).Count -eq 1)

# --- D6xx the documents say the true things ------------------------------
$read = [System.IO.File]::ReadAllText((Join-Path $pkgA 'READ-THIS-FIRST.txt'))
Test-Id 'D601' 'READ-THIS-FIRST says it is not signed' ($read -match 'IT IS NOT SIGNED')
Test-Id 'D602' 'and that nothing has been reviewed' ($read -match 'HAS BEEN INDEPENDENTLY REVIEWED')
Test-Id 'D603' 'and that the digests are worth nothing against tampering' ($read -match 'worth nothing against someone who can edit')
Test-Id 'D604' 'and names the 40,000,000 cap as unchanging' ($read -match '40,000,000 VLTR, and it will never change')
Test-Id 'D605' 'and the genesis' ($read -match '005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab')
Test-Id 'D606' 'and the testnet end date' ($read -match '2026-12-24')
Test-Id 'D607' 'and that mining is off by default and CPU only' ($read -match 'OFF by default, CPU only')

# D6xx -- THE GENERATED PARTICIPANT DOCUMENTS.
#
# REWRITTEN 2026-11-30. Three of these assertions were enforcing text that is
# now known to be FALSE, which is the worst thing a test can do:
#
#   * D608/D609 required WALLET-BACKUP.txt to talk about a passphrase and a
#     seed phrase, and the document said "a copy of it is not a copy of your
#     coins", which for a plaintext key file is exactly wrong. Someone
#     following it would have put an unencrypted key on a USB stick believing
#     it was safe.
#
# CORRECTED AGAIN 2026-12 (cycle 7), AND THIS IS THE IMPORTANT PART. The
# cycle-6 replacement over-corrected: it said "ON WINDOWS, WITH THIS BUILD,
# YOUR WALLET FILE IS NOT ENCRYPTED", and D608/D609/D652 ENFORCED that. It is
# false. The reason given was that every Windows passphrase source is a
# cfg(not(unix)) stub, and that is false too: the systemd-credential reader
# `read_file` carries no platform gate at all, works on Windows, and was used
# to create, open, mine on and refuse a wrong passphrase against encrypted
# wallets on BOTH the released binary and one built from the approved
# snapshot (tests/wallet-encryption.tests.ps1, 146 assertions). Gate C had
# already created a real encrypted Windows wallet on 2026-11-27 and reopened
# it, which is the record the cycle-6 claim contradicted.
#
# What is actually true, and is what these assertions now require: THIS
# LAUNCHER creates a plaintext wallet, because it offers the program no way to
# receive a passphrase -- not because Windows cannot hold an encrypted one.
# And `wallet encrypt` / `wallet decrypt` really are refused on Windows, so
# the choice made at creation is final on this platform.
#
# The lesson, recorded because it cost two cycles: a correction that widens a
# finding is as dangerous as the finding it replaces, and a test that enforces
# the widened version makes it permanent.
#   * D613 required TOR.txt to mention SOCKS5 error 0x04. That finding was
#     RETRACTED on 2026-11-14 (the probe sent the onion name without its
#     .onion suffix, so Tor failed a DNS lookup), and on 2026-11-17 a
#     validated client synchronized the public testnet THROUGH that onion. A
#     test that required a participant document to repeat a retracted finding.
#   * D617 required MAINNET-READINESS.txt to say transactions had never been
#     created, signed or broadcast. The crate signs, and this cycle created,
#     signed, submitted, relayed and confirmed one on a private network.
#
# So each one now asserts what must STILL be true, which is the harder and
# more useful thing: that the document states the limitation accurately.
$backup = [System.IO.File]::ReadAllText((Join-Path $pkgA 'WALLET-BACKUP.txt'))
$backupFlat = $backup -replace '\s+', ' '
Test-Id 'D608' 'the backup document scopes the plaintext warning to THIS LAUNCHER, not to Windows' `
    ($backupFlat -cmatch 'A WALLET THIS LAUNCHER CREATES IS A PLAINTEXT WALLET')
# D609 FAILED ON ITS FIRST RUN, AND THE ASSERTION WAS THE WRONG ONE.
#
# It forbade the phrase "YOUR WALLET FILE IS NOT ENCRYPTED" anywhere in the
# document -- but the document now RETRACTS that claim, and a retraction has
# to quote what it retracts. So the assertion forbade the correction.
#
# What must actually be absent is the claim made as a STATEMENT about the
# platform, which is how the cycle-6 text opened: "ON WINDOWS, WITH THIS
# BUILD, YOUR WALLET FILE IS NOT ENCRYPTED". The retraction's own sentence
# begins "AN EARLIER VERSION OF THIS DOCUMENT SAID", and D666 requires it.
Test-Id 'D609' 'and does NOT state, as current, that a Windows wallet file cannot be encrypted' `
    (-not ($backupFlat -cmatch 'WITH THIS BUILD, YOUR WALLET FILE IS NOT ENCRYPTED'))
# CYCLE 10 PHASE C/F. The folder-permissions advice must be SCOPED TO THE
# CLIENT IN THE PACKAGE.
#
# "On Windows a file inherits its permissions from its folder, so THE FOLDER'S
# PERMISSIONS ARE YOUR WALLET'S ONLY SECURITY" was true of the signed client
# this package ships and was MEASURED to be true of it -- in a folder granting
# BUILTIN\Users full control, its wallet.vwlt came out granting BUILTIN\Users
# full control. It is NOT true of the cycle-10 candidate, which gives the file
# its own list. So the sentence could not simply be corrected: a correction
# would be wrong about the binary a participant actually runs. It is scoped
# instead, and the coming change is named.
#
# WHEN THE CANDIDATE IS PROMOTED, D680 FAILS and says why -- which is the
# point of asserting the scoping rather than the claim.
Test-Id 'D680' 'the folder advice is scoped to the client in THIS package, not to Windows' `
    ($backupFlat -match 'For THIS client the folder''s permissions are your wallet''s only protection')
Test-Id 'D681' 'and says it was measured rather than assumed, with the account it granted' `
    ($backupFlat -match 'measured on 2026-12-01, not assumed' -and $backupFlat -match 'BUILTIN\\Users full control')
Test-Id 'D682' 'and names the later client that gives the file its own permissions' `
    ($backupFlat -match 'A later client gives the file its own access list naming only your account')
Test-Id 'D683' 'while keeping the advice, because the folder still decides who can DELETE the file' `
    ($backupFlat -match 'who can DELETE or REPLACE the file')
Test-Id 'D684' 'and no longer states as a fact about Windows that the folder is the only security' `
    (-not ($backupFlat -cmatch "On Windows a file inherits its permissions from its folder, so THE FOLDER'S PERMISSIONS ARE YOUR WALLET'S ONLY SECURITY"))
Test-Id 'D663' 'and gives the participant the command that DOES create an encrypted wallet' `
    ($backupFlat -match 'init --dir <your folder> --wallet-encryption passphrase')
Test-Id 'D664' 'and says why the launcher cannot: it redirects the program''s input' `
    ($backupFlat -match 'input redirected, so it cannot prompt you')
Test-Id 'D665' 'and tells the participant how to CHECK which kind they got, with no passphrase' `
    ($backupFlat -match 'byte 10 of wallet.vwlt is 01 for an encrypted wallet and 00 for a plaintext one')
Test-Id 'D666' 'and retracts the over-correction explicitly, rather than quietly editing it away' `
    ($backupFlat -match 'SAID YOUR WALLET FILE IS NOT ENCRYPTED ON WINDOWS, FULL STOP. That was wrong')
Test-Id 'D650' 'and quotes the actual refusal, so a reader can check it' `
    ($backup -match 'passphrase-fd is not available on this platform')
# The quote must be BYTE-EXACT against what the program prints, backticks
# included. It was not: every backtick in these documents was being eaten by
# the double-quoted here-string that builds them, so the document read
#     error: wallet decrypt needs ...
# where the program prints
#     error: `wallet decrypt` needs ...
# A participant comparing the two would have seen a difference, in a document
# that says "Measured, on the real program, not assumed".
Test-Id 'D667' 'and quotes the wallet decrypt refusal EXACTLY, backticks included' `
    ($backupFlat -match [regex]::Escape("error: ``wallet decrypt`` needs the wallet's passphrase"))
Test-Id 'D672' 'and the wallet encrypt refusal likewise' `
    ($backupFlat -match [regex]::Escape("error: ``wallet encrypt`` needs a passphrase source"))
Test-Id 'D668' 'and states that the choice at creation cannot be changed on this platform' `
    ($backupFlat -match 'cannot be encrypted later and an encrypted one cannot be exported as plaintext')
Test-Id 'D651' 'and says a backup copy must be encrypted BY THE PARTICIPANT when it is plaintext' `
    ($backupFlat -match 'ENCRYPT THE COPY YOURSELF')
Test-Id 'D652' 'and says a passphrase protects the file from being READ but is not a recovery code' `
    ($backupFlat -match 'does not give you a way to regenerate it')
Test-Id 'D653' 'and there is still no seed phrase, which has not changed' `
    ($backupFlat -match 'no seed phrase')
Test-Id 'D669' 'and the advice after a wallet file leaks differs for the two kinds, since the urgency does' `
    (($backupFlat -match 'WITH A PLAINTEXT WALLET: move your coins') -and
     ($backupFlat -match 'WITH AN ENCRYPTED WALLET: the copy is only as good as your passphrase'))
# Flattened: this sentence is wrapped in the document, so a regex spanning
# the wrap fails even though the text is right there. The same trap caught two
# assertions in the launcher suite.
# D610 WAS INVERTED ON 2026-12-01 (cycle 10, phase C).
#
# It required the document to contain, verbatim, "THE FOLDER'S PERMISSIONS ARE
# YOUR WALLET'S ONLY SECURITY" -- that is, it asserted the UNSCOPED claim as a
# property to preserve. The claim is true of the client this package ships and
# false of the cycle-10 candidate, which gives the wallet file its own
# access-control list, so keeping the assertion would have forced the document
# to stay wrong about one of the two binaries for ever.
#
# What survives is the part that is actually load-bearing: the document must
# still tell a participant that the folder decides who can read the wallet
# WITH THE CLIENT THEY HAVE. That is asserted in its scoped form by D680-D684,
# and here as the weaker, permanent property -- the folder permissions are
# named as security at all, which must never quietly disappear.
Test-Id 'D610' 'and still names the FOLDER permissions as what protects the wallet from being read' (
    $backupFlat -match "folder's permissions are your wallet's only protection from being READ")
Test-Id 'D611' 'and tells the reader to read it before creating a wallet' ($backup -match 'READ THIS BEFORE YOU CREATE A WALLET')
Test-Id 'D654' 'and the test of a backup is a DIFFERENT folder giving the same address' `
    ($backupFlat -match 'IF IT PRINTS THE SAME ADDRESS, THE BACKUP WORKS')

# D68x -- NO GENERATED DOCUMENT MAY CONTAIN A CONTROL CHARACTER.
#
# THE DEFECT THIS CATCHES, found 2026-11-30 and shipped by cycle 6:
# the documents are built with @"..."@ here-strings, which are DOUBLE-quoted,
# so a backtick in them is an ESCAPE and not a character. In
# MAINNET-READINESS.txt the text
#
#     error: network `veltris-mainnet` cannot be run yet
#
# had its `v read as the VERTICAL TAB escape, so the shipped document said
#
#     error: network <0x0B>eltris-mainnet cannot be run yet
#
# -- the network name mangled, inside a quote the document calls measured.
# No assertion caught it, because every one of them matched text after the
# mangled part, or flattened the whitespace, which swallows a vertical tab.
#
# This assertion is about the CLASS, not that line: any future `a, `b,
# `f, `v or `0 in any generated document fails here.
foreach ($docName in @('READ-THIS-FIRST.txt', 'WALLET-BACKUP.txt', 'TOR.txt',
        'MAINNET-READINESS.txt', 'INSTALL.txt', 'CLIENT-REFERENCE.txt',
        'RELEASE-AUTHENTICATION.txt')) {
    $dp = Join-Path $pkgA $docName
    if (-not (Test-Path -LiteralPath $dp -PathType Leaf)) {
        Test-Id ('D68-' + $docName) ($docName + ' exists') $false ''
        continue
    }
    $dt = [System.IO.File]::ReadAllText($dp)
    # CR, LF and TAB are the only control characters a plain-text document
    # may hold. Anything else is a swallowed escape.
    $bad = [regex]::Matches($dt, "[\x00-\x08\x0b\x0c\x0e-\x1f]")
    $where = ''
    if ($bad.Count -gt 0) {
        $bi = $bad[0].Index
        $from = [Math]::Max(0, $bi - 40)
        $where = ("0x{0:x2} at {1}: ...{2}..." -f [int][char]$bad[0].Value, $bi,
            ($dt.Substring($from, [Math]::Min(80, $dt.Length - $from)) -replace "[\x00-\x1f]", ('?')))
    }
    Test-Id ('D68-' + $docName) ($docName + ' holds no control character but CR, LF and TAB') `
        ($bad.Count -eq 0) $where
}

$tor = [System.IO.File]::ReadAllText((Join-Path $pkgA 'TOR.txt'))
$torFlat = $tor -replace '\s+', ' '
Test-Id 'D612' 'the Tor document says the allowlist is empty' ($tor -match 'list is EMPTY')
Test-Id 'D613' 'and does NOT repeat the retracted unreachability finding as current' `
    ($torFlat -match 'Reachability is NOT an open problem')
Test-Id 'D655' 'and records the retraction and its cause' `
    ($torFlat -match 'without its .onion suffix')
Test-Id 'D656' 'and states that there is NO Tor-only mode in the node' `
    ($torFlat -cmatch 'THERE IS NO TOR-ONLY MODE IN THE VELTRIS NODE')
Test-Id 'D657' 'and names the checker that refuses a leaky configuration' `
    ($tor -match 'Invoke-VeltrisTorSafetyCheck\.ps1')
Test-Id 'D658' 'and says to re-run it after an upgrade, which is the other way it breaks' `
    ($torFlat -match 'AFTER EVERY UPGRADE')
Test-Id 'D614' 'and that refusing is correct behaviour' ($tor -match 'correct behaviour')

$ready = [System.IO.File]::ReadAllText((Join-Path $pkgA 'MAINNET-READINESS.txt'))
$readyFlat = $ready -replace '\s+', ' '
Test-Id 'D615' 'the readiness list marks review as NOT established' ($ready -match '\[ \] independent review')
Test-Id 'D616' 'and GPU mining as not validated' ($readyFlat -match 'has mined nothing')
Test-Id 'D617' 'and records that real transactions HAVE been signed and relayed' `
    ($readyFlat -match 'RELAYS TO ANOTHER NODE')
Test-Id 'D659' 'and leads with the one thing that blocks mainnet' `
    ($readyFlat -cmatch 'MAINNET HAS NO GENESIS, AND CANNOT BE STARTED')
Test-Id 'D660' 'and quotes the real refusal, so a reader can check it' `
    ($ready -match 'There is no genesis to print')
Test-Id 'D661' 'and marks Windows wallet encryption as available but not through the launcher' `
    (($readyFlat -cmatch 'WALLET ENCRYPTION ON WINDOWS. Available, and NOT through this launcher') -and
     ($readyFlat -cmatch 'A WALLET IT CREATES IS PLAINTEXT'))
Test-Id 'D670' 'and marks build provenance as ESTABLISHED by rebuild, with what is still missing' `
    (($readyFlat -match 'build provenance. ESTABLISHED by rebuild') -and
     ($readyFlat -match 'Still missing: a PUBLIC commit'))
Test-Id 'D671' 'and says the upstream snapshot is REFUSED by the same comparison, so the check discriminates' `
    ($readyFlat -match 'upstream snapshot built the same way is REFUSED')
Test-Id 'D662' 'and marks the absence of a JSON-RPC service' `
    ($readyFlat -match 'a JSON-RPC service')
Test-Id 'D618' 'and the 40,000,000 cap is stated as PROVEN, not asserted' `
    ($readyFlat -match 'summing the real reward function')

$rel = [System.IO.File]::ReadAllText((Join-Path $pkgA 'RELEASE-AUTHENTICATION.txt'))
Test-Id 'D619' 'the signing document contains no key' (
    ($rel -notmatch 'BEGIN PGP PRIVATE') -and ($rel -notmatch 'untrusted comment: minisign secret'))
Test-Id 'D620' 'and says custody is unsettled' ($rel -match 'custody and')
Test-Id 'D621' 'and that the public key must not come from the download page' ($rel -match 'NOT the download page')

$install = [System.IO.File]::ReadAllText((Join-Path $pkgA 'INSTALL.txt'))
Test-Id 'D622' 'INSTALL warns against C:\tmp with the measured reason' ($install -match 'C:\\tmp')
Test-Id 'D623' 'and says the launcher never asks for the passphrase' ($install -match 'ask you for your passphrase')
Test-Id 'D624' 'and that it never stops the node for you' ($install -match 'stop the node for you')
Test-Id 'D625' 'and lists the menu steps in order' ($install -match 'WORK THROUGH THE MENU IN ORDER')
Test-Id 'D626' 'and warns that option 9 will refuse' ($install -match 'Option 9 \(Start Tor\) will refuse')

# ---------------------------------------------------------------------------
# D63x THE ORDER OF THE TWO CHECKS (cycle 10, phase D)
#
# D505 established that SHA256SUMS.txt now covers the verifier. That is only
# half of what matters. The other half is ORDER: a digest that covers the
# verifier is worth nothing if the participant is told to RUN the verifier
# first, because by then the unauthenticated code has already executed. So
# these assert the sequence in the document itself, by position in the text,
# not by whether the right words appear somewhere in it.
#
# THE NEGATIVE CONTROL IS THE POSITION COMPARISON ITSELF. Both strings exist
# in the file either way; only their order can fail, and it would have failed
# before 2026-12-01, when STEP 2 was "CHECK THE PACKAGE -- powershell -File
# Verify-VeltrisPackage.ps1" and the external digest was not a step at all.
$iExternal = $install.IndexOf('Get-FileHash .\SHA256SUMS.txt')
$iRunScript = $install.IndexOf('Verify-VeltrisPackage.ps1')
$iLauncher = $install.IndexOf('Veltris Launcher.cmd')
Test-Id 'D630' 'INSTALL gives the external digest check a step of its own' ($iExternal -ge 0)
Test-Id 'D631' 'and it comes BEFORE the participant is told to run the verifier' (
    $iExternal -ge 0 -and $iRunScript -ge 0 -and $iExternal -lt $iRunScript
) "external at $iExternal, verifier at $iRunScript"
Test-Id 'D632' 'and before anything else from the package is executed' (
    $iExternal -ge 0 -and $iLauncher -ge 0 -and $iExternal -lt $iLauncher
) "external at $iExternal, launcher at $iLauncher"
# AND IT MUST NOT POINT AT A VALUE INSIDE THE PACKAGE. A checksum bundled
# beside its own verifier is not publisher authentication, and the document
# has to say which value to compare against or a participant will use the one
# that is to hand.
Test-Id 'D633' 'the digest is compared with a value published out of band' (
    $install -match 'published out of band')
Test-Id 'D634' 'and the document rules out comparing it with anything in the folder' (
    $install -match 'not with anything in this folder')
Test-Id 'D635' 'and does not claim the sums establish who published the package' (
    $install -match 'still no signature')
# READ-THIS-FIRST is the file whose name tells a participant to read it first,
# so the same ordering has to hold there.
$rtf = [System.IO.File]::ReadAllText((Join-Path $pkgA 'READ-THIS-FIRST.txt'))
$rExternal = $rtf.IndexOf('Get-FileHash .\SHA256SUMS.txt')
$rRunScript = $rtf.IndexOf('Verify-VeltrisPackage.ps1')
Test-Id 'D636' 'READ-THIS-FIRST also leads with the out-of-band digest' (
    $rExternal -ge 0 -and $rRunScript -ge 0 -and $rExternal -lt $rRunScript
) "external at $rExternal, verifier at $rRunScript"
# The manifest must not overstate the sums either -- it is read by tooling,
# and a machine-readable claim of authenticity is the one most likely to be
# repeated without the caveat.
Test-Id 'D637' 'the manifest says the sums are NOT proof of who made the package' (
    $mf.WhatTheSumsProve -match 'NOT that this is the package its authors made')

$client = [System.IO.File]::ReadAllText((Join-Path $pkgA 'CLIENT-REFERENCE.txt'))
Test-Id 'D627' 'the client reference gives the digest and the size' (
    ($client -match '7a239e5abcd03e0b8692a4604e626f3b2e3dfd0a07575474cf984941ec8bb854') -and
    ($client -match '3341312'))
Test-Id 'D628' 'and says provenance is an open problem' ($client -match 'BUILD PROVENANCE IS AN OPEN PROBLEM')
Test-Id 'D629' 'and that a digest from the same source proves nothing' ($client -match 'got the digest from the same place')

# --- D7xx the package carries its own review state -----------------------
# The two pin files must travel with it, or the launcher refuses to start and
# a participant cannot see what is unreviewed.
Test-Id 'D701' 'accepted-pins.json travelled with the package' (
    [System.IO.File]::Exists((Join-Path $pkgA 'launcher\policy\accepted-pins.json')))
Test-Id 'D702' 'accepted-policy-pins.json travelled too' (
    [System.IO.File]::Exists((Join-Path $pkgA 'launcher\policy\accepted-policy-pins.json')))
$pins = [System.IO.File]::ReadAllText((Join-Path $pkgA 'launcher\policy\accepted-pins.json'))
Test-Id 'D703' 'the new components still carry an all-zero sentinel' (
    $pins -match '"VeltrisPayout\.ps1":\s*"0{64}"')
Test-Id 'D704' 'and so does the chain view' (
    $pins -match '"VeltrisChainView\.ps1":\s*"0{64}"')
$polPins = [System.IO.File]::ReadAllText((Join-Path $pkgA 'launcher\policy\accepted-policy-pins.json'))
Test-Id 'D705' 'and every package-level file is still a sentinel' (
    @([regex]::Matches($polPins, '"0{64}"')).Count -ge 6)
Test-Id 'D706' 'the pin file says a composer cannot promote anything' (
    $pins -match 'cannot promote anything')

# --- D8xx THE DESTINATION IS NEVER DELETED -------------------------------
#
# The finding: the builder recursively deleted its -OutDir when -Force was
# passed, and what authorised the deletion was the PRESENCE OF A FILENAME
# (DISTRIBUTION-MANIFEST.json). A filename is not ownership. A mistyped
# -OutDir pointed at a folder containing that name -- which anyone can
# create -- destroyed the folder.
#
# D801 is the one that matters: a directory with the marker planted in it,
# full of files that are not ours, must come out untouched.
Write-Host ''
Write-Host '-- D8xx  an existing destination is refused, never deleted --'

$trap = Join-Path $fixRoot 'looks-like-ours'
[void][System.IO.Directory]::CreateDirectory($trap)
# The marker that used to authorise deletion...
[System.IO.File]::WriteAllText((Join-Path $trap 'DISTRIBUTION-MANIFEST.json'), '{"planted":true}')
# ...and the files a mistyped path would have cost someone.
$precious = @('my-notes.txt', 'tax-return.pdf', 'wallet-backup-phrase.txt')
foreach ($p in $precious) {
    [System.IO.File]::WriteAllText((Join-Path $trap $p), ('do not delete ' + $p))
}
$sub = Join-Path $trap 'subfolder'
[void][System.IO.Directory]::CreateDirectory($sub)
[System.IO.File]::WriteAllText((Join-Path $sub 'deep.txt'), 'deep')
$trapBefore = @(Get-ChildItem -LiteralPath $trap -Recurse -Force | ForEach-Object { $_.Name }) -join ','

$rt = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $trap, '-DevelopmentPackage')
Test-Id 'D801' 'a destination with the marker planted in it is REFUSED' ($rt.Exit -ne 0) ("exit $($rt.Exit)")
$trapAfter = @(Get-ChildItem -LiteralPath $trap -Recurse -Force | ForEach-Object { $_.Name }) -join ','
Test-Id 'D802' 'and every file in it survives, marker or no marker' ($trapBefore -ceq $trapAfter) (
    "before [$trapBefore] after [$trapAfter]")
foreach ($p in $precious) {
    Test-Id ('D803-' + $p) ("{0} still exists" -f $p) (Test-Path -LiteralPath (Join-Path $trap $p) -PathType Leaf)
}
Test-Id 'D804' 'the subfolder survives too' (Test-Path -LiteralPath (Join-Path $sub 'deep.txt') -PathType Leaf)
Test-Id 'D805' 'and the refusal says it will not touch the destination' (
    ($rt.Text -replace '\s+', ' ') -match 'will not touch it')
Test-Id 'D806' 'and tells the operator to choose a new path or remove it themselves' (
    ($rt.Text -replace '\s+', ' ') -match 'choose a new -OutDir, or remove')

# -Force is gone and says why, rather than being silently ignored.
$rf = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', (Join-Path $fixRoot 'forced'), '-Force')
Test-Id 'D810' '-Force is refused' ($rf.Exit -ne 0) ("exit $($rf.Exit)")
$ff = $rf.Text -replace '\s+', ' '
Test-Id 'D811' 'and says it has been removed' ($ff -match 'Force has been removed and does nothing')
Test-Id 'D812' 'and names the defect it used to carry' ($ff -match 'A filename is not ownership')
Test-Id 'D813' 'and nothing was created for the forced run' (
    -not (Test-Path -LiteralPath (Join-Path $fixRoot 'forced')))

# A destination whose parent does not exist is refused, so a mistyped path
# cannot create a tree of new directories.
$deep = Join-Path $fixRoot 'no\such\parent\pkg'
$rd = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $deep, '-DevelopmentPackage')
Test-Id 'D820' 'a destination whose parent does not exist is refused' ($rd.Exit -ne 0) ("exit $($rd.Exit)")
Test-Id 'D821' 'and no part of that path was created' (-not (Test-Path -LiteralPath (Join-Path $fixRoot 'no')))

# A successful build leaves no staging directory behind.
$pkgC = Join-Path $fixRoot 'c'
$rc = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $pkgC, '-DevelopmentPackage')
Test-Eq 'D830' 'a fresh destination builds' $rc.Exit 0
Test-Id 'D831' 'and says it was moved into place' (($rc.Text -replace '\s+', ' ') -match 'MOVED into place')
Test-Id 'D832' 'and no staging directory is left behind' (
    @(Get-ChildItem -LiteralPath $fixRoot -Directory -Filter '*.partial-*' -ErrorAction SilentlyContinue).Count -eq 0) (
    (@(Get-ChildItem -LiteralPath $fixRoot -Directory -Filter '*.partial-*' -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })) -join ',')
Test-Id 'D833' 'and the package verifies' ((Invoke-Child -ScriptPath (Join-Path $pkgC 'Verify-VeltrisPackage.ps1') -ChildArgs @('-IntegrityOnly')).Exit -eq 0)

# ===========================================================================
# D9xx  THE MODE GATE  (added 2026-11-29)
#
# The review asked that any development bypass be explicit and unavailable in
# the participant entry point. The launcher's mode lives in
# policy\release-policy.json, which TRAVELS WITH THE PACKAGE -- so this
# builder would turn a development candidate into something called a
# participant distribution, and the only thing between a participant and
# unreviewed code was a banner.
#
# The switch is on the BUILDER, which the operator runs, not in the package,
# which the participant runs. That is what "unavailable in the participant
# entry point" has to mean.
# ===========================================================================
Write-Host ''
Write-Host '-- D9xx  the mode gate --'

$modeRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-dist-mode-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10))
[void][System.IO.Directory]::CreateDirectory($modeRoot)

# The candidate under test is in development mode; confirm that first, so the
# rest of this block is testing what it thinks it is.
$srcMode = ([string]((Get-Content -LiteralPath (Join-Path $LauncherCandidate 'policy\release-policy.json') -Raw) | ConvertFrom-Json).Mode).Trim().ToLowerInvariant()
Test-Eq 'D901' 'the candidate under test declares development mode' $srcMode 'development'

# a) no switch, development candidate -> refused, and nothing created
$noSwitch = Join-Path $modeRoot 'no-switch'
$r9 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $noSwitch)
$f9 = ($r9.Text -replace '\s+', ' ')
Test-Id 'D902' 'building a development candidate without the switch fails' ($r9.Exit -ne 0) ("exit $($r9.Exit)")
Test-Id 'D903' 'and says so in those words' ($f9 -match 'THIS CANDIDATE IS IN DEVELOPMENT MODE AND NO PARTICIPANT PACKAGE WAS BUILT')
Test-Id 'D904' 'and offers the two honest ways forward' ($f9 -match 'Review the files, record real digests' -and $f9 -match 'pass -DevelopmentPackage')
Test-Id 'D905' 'and no destination was created' (-not (Test-Path -LiteralPath $noSwitch))
Test-Id 'D906' 'and no staging directory was left behind' (
    @(Get-ChildItem -LiteralPath $modeRoot -Directory -Filter '*.partial-*' -ErrorAction SilentlyContinue).Count -eq 0)

# b) with the switch -> builds, and the package SAYS what it is
$stamped = Join-Path $modeRoot 'stamped'
$r9b = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $stamped, '-DevelopmentPackage')
Test-Eq 'D910' 'with -DevelopmentPackage it builds' $r9b.Exit 0
if ($r9b.Exit -eq 0) {
    $dm = (Get-Content -LiteralPath (Join-Path $stamped 'DISTRIBUTION-MANIFEST.json') -Raw) | ConvertFrom-Json
    Test-Eq 'D911' 'and the manifest records the launcher mode' ([string]$dm.LauncherMode) 'development'
    Test-Id 'D912' 'and the note says unreviewed code may load' (([string]$dm.LauncherModeNote) -match 'UNREVIEWED')
    Test-Id 'D913' 'and the note says not to hand it to a participant' (([string]$dm.LauncherModeNote) -match 'Do not hand it to a participant')
    $readme = Get-Content -LiteralPath (Join-Path $stamped 'READ-THIS-FIRST.txt') -Raw
    Test-Id 'D914' 'and the README leads with a development banner' (
        ($readme.Substring(0, [Math]::Min(700, $readme.Length))) -match 'DEVELOPMENT PACKAGE -- NOT FOR PARTICIPANTS')
    Test-Id 'D915' 'and says the switch had to be typed deliberately' ($readme -match 'had to be')
    Test-Id 'D916' 'and the stamped package still verifies' (
        (Invoke-Child -ScriptPath (Join-Path $stamped 'Verify-VeltrisPackage.ps1') -ChildArgs @('-IntegrityOnly')).Exit -eq 0)
    # The stamp is in the package's own records, so a reader of the package
    # does not have to open the launcher's policy directory to find it.
    $sums = Get-Content -LiteralPath (Join-Path $stamped 'SHA256SUMS.txt') -Raw
    Test-Id 'D917' 'and the manifest carrying the stamp is itself in the sums' ($sums -match 'DISTRIBUTION-MANIFEST\.json')
}

# c) the switch and a release candidate are contradictory, and that is refused
#    rather than resolved. Built on a COPY: the candidate is not modified.
$relCopy = Join-Path $modeRoot 'release-candidate-copy'
[void][System.IO.Directory]::CreateDirectory($relCopy)
foreach ($f in (Get-ChildItem -LiteralPath $LauncherCandidate -Recurse -File)) {
    $rel = $f.FullName.Substring(([System.IO.Path]::GetFullPath($LauncherCandidate)).Length).TrimStart('\')
    $t = Join-Path $relCopy $rel
    $td = [System.IO.Path]::GetDirectoryName($t)
    if (-not (Test-Path -LiteralPath $td -PathType Container)) { [void][System.IO.Directory]::CreateDirectory($td) }
    Copy-Item -LiteralPath $f.FullName -Destination $t
}
$rpP = Join-Path $relCopy 'policy\release-policy.json'
$rpD = (Get-Content -LiteralPath $rpP -Raw) | ConvertFrom-Json
$rpD.Mode = 'release'
[System.IO.File]::WriteAllText($rpP, (($rpD | ConvertTo-Json -Depth 8) + "`r`n"), (New-Object System.Text.UTF8Encoding($false)))

$contra = Join-Path $modeRoot 'contradiction'
$r9c = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $relCopy, '-OutDir', $contra, '-DevelopmentPackage')
Test-Id 'D920' '-DevelopmentPackage over a release candidate fails' ($r9c.Exit -ne 0) ("exit $($r9c.Exit)")
Test-Id 'D921' 'and says the two are contradictory' (($r9c.Text -replace '\s+', ' ') -match 'contradictory, and this builder will not pick one')
Test-Id 'D922' 'and nothing was created' (-not (Test-Path -LiteralPath $contra))

# d) a release candidate with no switch builds, and says it is release mode
#
# -ClientSha256 IS NOW PASSED EXPLICITLY, and that is not a weakening of this
# test. Since 2026-12-02 a RELEASE package may not take the referenced
# executable's digest from a builder default (Codex finding F2), so without
# it this build is refused for a reason that has nothing to do with what
# D930-D934 are about: the handling of -DevelopmentPackage and the release
# mode stamp. The refusal itself is asserted by D972-D973, which is where it
# belongs. Asserting it here as well would make this block fail for two
# reasons and distinguish neither.
$relOut = Join-Path $modeRoot 'release-out'
# AND THE LAUNCHER'S PINS ARE MADE TO AGREE WITH THAT DIGEST, for the same
# reason -ClientSha256 is passed at all. Since 2026-12-02 a RELEASE package is
# also refused when the client it names is not the client its launcher will
# start (Codex Cycle 12 on the launcher pinning the historical executable), so
# without this the build is refused for a reason that has nothing to do with
# what D930-D934 are about. That refusal is asserted by D980-D984, which is
# where it belongs.
$null = Set-VeltrisTestPins -CandidateDir $relCopy -Digest ('c' * 64)
$r9d = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
    '-LauncherCandidate', $relCopy, '-OutDir', $relOut, '-ClientSha256', ('c' * 64))
Test-Eq 'D930' 'a release candidate builds with no switch' $r9d.Exit 0
if ($r9d.Exit -eq 0) {
    $dm2 = (Get-Content -LiteralPath (Join-Path $relOut 'DISTRIBUTION-MANIFEST.json') -Raw) | ConvertFrom-Json
    Test-Eq 'D931' 'and the manifest records release mode' ([string]$dm2.LauncherMode) 'release'
    Test-Id 'D932' 'and the note names the package-identity requirement' (([string]$dm2.LauncherModeNote) -match 'PackageIdentity')
    $readme2 = Get-Content -LiteralPath (Join-Path $relOut 'READ-THIS-FIRST.txt') -Raw
    Test-Id 'D933' 'and the README has no development banner' (-not ($readme2 -match 'DEVELOPMENT PACKAGE -- NOT FOR PARTICIPANTS'))
    Test-Id 'D934' 'and tells the reader where the identity value comes from' ($readme2 -match 'package identity')
}

# e) a missing or unrecognised mode is refused, not defaulted
$noMode = Join-Path $modeRoot 'no-mode-copy'
[void][System.IO.Directory]::CreateDirectory($noMode)
foreach ($f in (Get-ChildItem -LiteralPath $relCopy -Recurse -File)) {
    $rel = $f.FullName.Substring(([System.IO.Path]::GetFullPath($relCopy)).Length).TrimStart('\')
    $t = Join-Path $noMode $rel
    $td = [System.IO.Path]::GetDirectoryName($t)
    if (-not (Test-Path -LiteralPath $td -PathType Container)) { [void][System.IO.Directory]::CreateDirectory($td) }
    Copy-Item -LiteralPath $f.FullName -Destination $t
}
Remove-Item -LiteralPath (Join-Path $noMode 'policy\release-policy.json') -Force
$r9e = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $noMode, '-OutDir', (Join-Path $modeRoot 'no-mode-out'))
Test-Id 'D940' 'a candidate with no release policy is refused' ($r9e.Exit -ne 0) ("exit $($r9e.Exit)")
Test-Id 'D941' 'and the builder says it will not decide that on its own' (
    ($r9e.Text -replace '\s+', ' ') -match 'will not decide that on its own')

$badMode = Join-Path $noMode 'policy\release-policy.json'
[System.IO.File]::WriteAllText($badMode, "{ `"Mode`": `"whenever`" }`r`n", (New-Object System.Text.UTF8Encoding($false)))
$r9f = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $noMode, '-OutDir', (Join-Path $modeRoot 'bad-mode-out'))
Test-Id 'D942' 'an unrecognised mode is refused, not guessed' ($r9f.Exit -ne 0) ("exit $($r9f.Exit)")
Test-Id 'D943' 'and the refusal names the only two values' (($r9f.Text -replace '\s+', ' ') -match "only values are 'release' and 'development'")

try { [System.IO.Directory]::Delete($modeRoot, $true) } catch { }
try { [System.IO.Directory]::Delete($fixRoot, $true) } catch { }

# ===========================================================================
# D95x  CYCLE 12: THE EXTERNAL AUTHENTICATION CHECK IS ENFORCED, NOT ADVISED
# (Codex finding F1)
#
# Every document in the package already told a participant to hash
# SHA256SUMS.txt with Windows' own Get-FileHash, compare it out of band, and
# only THEN run the packaged verifier. Nothing enforced it. The verifier took
# one parameter, -Quiet, and exited 0 with "Every file matches the sums in
# this package" for a package whose identity had never been established.
#
# The three negative controls the review asked for are here: a verifier run
# with no external digest, a TAMPERED verifier, and a TAMPERED executable.
# ===========================================================================
Write-Host ''
Write-Host '=== D95x  the external check is enforced ==='
$authRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("vltr-dist-auth-" + [System.Guid]::NewGuid().ToString('N').Substring(0, 8))
[void][System.IO.Directory]::CreateDirectory($authRoot)
$authPkg = Join-Path $authRoot 'pkg'
$ra = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $LauncherCandidate, '-OutDir', $authPkg, '-DevelopmentPackage')
Test-Eq 'D950' 'a package builds for the authentication controls' $ra.Exit 0
$authVerifier = Join-Path $authPkg 'Verify-VeltrisPackage.ps1'
$authSums = Join-Path $authPkg 'SHA256SUMS.txt'

# a) NO EXTERNAL DIGEST: the verifier refuses to report anything.
$vn = Invoke-Child -ScriptPath $authVerifier -ChildArgs @()
Test-Id 'D951' 'run with NO external digest, the verifier REFUSES rather than reporting a clean package' (
    $vn.Exit -eq 3) ("exit $($vn.Exit)")
Test-Id 'D952' 'and it does NOT say the package matches' (
    -not ($vn.Text -match 'Every file matches'))
Test-Id 'D953' 'and it names the command that needs nothing from the package' (
    ($vn.Text -replace '\s+', ' ') -match 'Get-FileHash \.\\SHA256SUMS\.txt -Algorithm SHA256')
Test-Id 'D954' 'and it says nothing was checked' (($vn.Text -replace '\s+', ' ') -match 'Nothing was checked')

# b) THE RIGHT DIGEST: it authenticates the sums first, then passes.
$realSums = (Get-FileHash -LiteralPath $authSums -Algorithm SHA256).Hash.ToLowerInvariant()
$vg = Invoke-Child -ScriptPath $authVerifier -ChildArgs @('-ExpectedSumsSha256', $realSums)
Test-Eq 'D955' 'with the correct external digest the package verifies' $vg.Exit 0
Test-Id 'D956' 'and it says the identity holds only as far as that digest is good' (
    ($vg.Text -replace '\s+', ' ') -match 'is the one that digest identifies')
Test-Id 'D957' 'and still says there is no signature behind the digest' (
    ($vg.Text -replace '\s+', ' ') -match 'no signature over it')

# c) A WRONG DIGEST: refused, and nothing else is checked.
$vb = Invoke-Child -ScriptPath $authVerifier -ChildArgs @('-ExpectedSumsSha256', ('a' * 64))
Test-Eq 'D958' 'a digest that does not match SHA256SUMS.txt is REFUSED' $vb.Exit 1
Test-Id 'D959' 'and the refusal says this is not the package the digest names' (
    $vb.Text -match 'NOT THE PACKAGE WHOSE DIGEST YOU WERE GIVEN')
Test-Id 'D960' 'and it does not go on to check the files against a list it has refused' (
    -not ($vb.Text -match 'Every file matches'))
$vm = Invoke-Child -ScriptPath $authVerifier -ChildArgs @('-ExpectedSumsSha256', 'not-a-digest')
Test-Eq 'D961' 'a malformed digest is refused as malformed' $vm.Exit 2

# d) -IntegrityOnly: permitted, and every line says what it did not establish.
$vi = Invoke-Child -ScriptPath $authVerifier -ChildArgs @('-IntegrityOnly')
Test-Eq 'D962' '-IntegrityOnly runs the damage check' $vi.Exit 0
Test-Id 'D963' 'and states plainly that NO IDENTITY WAS ESTABLISHED' (
    $vi.Text -match 'NO IDENTITY WAS ESTABLISHED')
Test-Id 'D964' 'and records that the caller asked for it that way' (
    ($vi.Text -replace '\s+', ' ') -match 'you asked for it this way')

# e) THE TAMPERED VERIFIER CONTROL. The sums cover the verifier (cycle 10), so
#    an edited verifier is caught -- by the EXTERNAL digest, which changes
#    because SHA256SUMS.txt is unchanged while the file it describes is not.
$tamperedVerifier = [System.IO.File]::ReadAllText($authVerifier) + "`n# tampered`n"
[System.IO.File]::WriteAllText($authVerifier, $tamperedVerifier, (New-Object System.Text.UTF8Encoding($false)))
$vt = Invoke-Child -ScriptPath $authVerifier -ChildArgs @('-ExpectedSumsSha256', $realSums)
Test-Id 'D965' 'A TAMPERED VERIFIER is caught: the sums still cover it and it no longer matches' (
    $vt.Exit -eq 1 -and $vt.Text -match 'Verify-VeltrisPackage\.ps1') ("exit $($vt.Exit)")
Test-Id 'D966' 'and the package is reported as NOT INTACT' ($vt.Text -match 'NOT INTACT')
# Restore it so the executable control below tests one thing at a time.
[System.IO.File]::WriteAllText($authVerifier,
    ($tamperedVerifier -replace "`n# tampered`n$", ''), (New-Object System.Text.UTF8Encoding($false)))

# f) THE TAMPERED PACKAGED FILE CONTROL. The client executable is referenced
#    rather than included, so the nearest equivalent inside the package is the
#    launcher component the participant actually executes.
$victim = Get-ChildItem -LiteralPath $authPkg -Recurse -File |
    Where-Object { $_.Name -ne 'SHA256SUMS.txt' -and $_.Name -ne 'Verify-VeltrisPackage.ps1' -and $_.Extension -eq '.ps1' } |
    Select-Object -First 1
if ($null -eq $victim) {
    Test-Id 'D967' 'a packaged script exists to tamper with' $false 'no .ps1 found in the package'
} else {
    $orig = [System.IO.File]::ReadAllBytes($victim.FullName)
    [System.IO.File]::WriteAllText($victim.FullName,
        ([System.Text.Encoding]::UTF8.GetString($orig) + "`n# tampered`n"),
        (New-Object System.Text.UTF8Encoding($false)))
    $vx = Invoke-Child -ScriptPath $authVerifier -ChildArgs @('-ExpectedSumsSha256', $realSums)
    Test-Id 'D967' 'A TAMPERED PACKAGED EXECUTABLE SCRIPT is caught, and named' (
        $vx.Exit -eq 1 -and $vx.Text -match [regex]::Escape($victim.Name)) ("exit $($vx.Exit)")
    Test-Id 'D968' 'and the external digest still matched, so it was the per-file check that caught it' (
        $vx.Text -match 'matches the digest you supplied')
    [System.IO.File]::WriteAllBytes($victim.FullName, $orig)
}

# g) THE DEVELOPMENT-MODE CONTROL, at the verifier rather than the builder:
#    a development package verifies, and says what it is.
$devManifest = Get-Content -LiteralPath (Join-Path $authPkg 'DISTRIBUTION-MANIFEST.json') -Raw | ConvertFrom-Json
Test-Id 'D969' 'the development package stamps its mode in the manifest' (
    "$($devManifest.LauncherMode)" -eq 'development') "$($devManifest.LauncherMode)"

# ---------------------------------------------------------------------------
# D97x  the client digest is measured or deliberately asserted (finding F2)
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '=== D97x  the referenced client executable-s identity ==='
Test-Id 'D970' 'the manifest records WHERE the client digest came from' (
    ($devManifest.ClientReference.IdentitySource -ne $null) -and
    ("$($devManifest.ClientReference.IdentitySource)" -ne '')) "$($devManifest.ClientReference.IdentitySource)"
Test-Id 'D971' 'and for a development build with no digest given it says so, rather than implying it was measured' (
    "$($devManifest.ClientReference.IdentitySource)" -match 'NOT MEASURED AND NOT ASSERTED')

# A RELEASE package may not take the digest from a builder default. The
# release-mode candidate built for the mode tests is gone by now, so this uses
# a fresh copy with Mode set to release.
$f2Root = Join-Path $authRoot 'f2'
[void][System.IO.Directory]::CreateDirectory($f2Root)
$relSrc = Join-Path $f2Root 'rel'
foreach ($f in (Get-ChildItem -LiteralPath $LauncherCandidate -Recurse -File)) {
    $rel = $f.FullName.Substring(([System.IO.Path]::GetFullPath($LauncherCandidate)).Length).TrimStart('\')
    $t = Join-Path $relSrc $rel
    $td = [System.IO.Path]::GetDirectoryName($t)
    if (-not (Test-Path -LiteralPath $td -PathType Container)) { [void][System.IO.Directory]::CreateDirectory($td) }
    Copy-Item -LiteralPath $f.FullName -Destination $t
}
$pol = Join-Path $relSrc 'policy\release-policy.json'
if (Test-Path -LiteralPath $pol) {
    $polText = [System.IO.File]::ReadAllText($pol)
    [System.IO.File]::WriteAllText($pol, ($polText -replace '"development"', '"release"'),
        (New-Object System.Text.UTF8Encoding($false)))
    $rf2 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @('-LauncherCandidate', $relSrc, '-OutDir', (Join-Path $f2Root 'out-default'))
    Test-Id 'D972' 'a RELEASE package with neither -ClientSha256 nor -ClientBinary is REFUSED' (
        $rf2.Exit -ne 0) ("exit $($rf2.Exit)")
    Test-Id 'D973' 'and the refusal says the digest would have come from a builder default' (
        ($rf2.Text -replace '\s+', ' ') -match 'WOULD HAVE COME FROM A BUILDER DEFAULT')

    # -ClientBinary MEASURES it, and a disagreeing -ClientSha256 is refused.
    $fakeClient = Join-Path $f2Root 'veltris-node.exe'
    [System.IO.File]::WriteAllBytes($fakeClient, [byte[]](1, 2, 3, 4, 5))
    $measured = (Get-FileHash -LiteralPath $fakeClient -Algorithm SHA256).Hash.ToLowerInvariant()

    # THE RELEASE FIXTURE'S LAUNCHER PINS ARE MADE TO AGREE WITH THE FAKE
    # CLIENT (cycle 13). D974 below expects the build to succeed, and from
    # 2026-12-02 a release package is refused when the client it names is not
    # the client its launcher will start -- see D980. So the fixture has to be
    # internally consistent to test anything else, which is the property being
    # enforced rather than an accommodation of it.
    $null = Set-VeltrisTestPins -CandidateDir $relSrc -Digest $measured

    $rf3 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
        '-LauncherCandidate', $relSrc, '-OutDir', (Join-Path $f2Root 'out-measured'), '-ClientBinary', $fakeClient)
    Test-Eq 'D974' 'with -ClientBinary the release package builds' $rf3.Exit 0
    if ($rf3.Exit -eq 0) {
        $m3 = Get-Content -LiteralPath (Join-Path $f2Root 'out-measured\DISTRIBUTION-MANIFEST.json') -Raw | ConvertFrom-Json
        Test-Eq 'D975' 'and the digest in the manifest is the one MEASURED from the file' `
            "$($m3.ClientReference.Sha256)" $measured
        Test-Eq 'D976' 'and the size is measured too' "$($m3.ClientReference.Bytes)" '5'
        Test-Id 'D977' 'and the manifest says it was measured at build time' (
            "$($m3.ClientReference.IdentitySource)" -match 'measured from')
    }
    $rf4 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
        '-LauncherCandidate', $relSrc, '-OutDir', (Join-Path $f2Root 'out-contra'),
        '-ClientBinary', $fakeClient, '-ClientSha256', ('b' * 64))
    Test-Id 'D978' 'a -ClientSha256 that DISAGREES with -ClientBinary is refused; the builder does not choose' (
        $rf4.Exit -ne 0 -and $rf4.Text -match 'DISAGREE') ("exit $($rf4.Exit)")
}

# ---------------------------------------------------------------------------
# D98x  CYCLE 13: the package's client and the launcher's client are one
# client, and the verifier's own bytes are authenticated before it runs
# ---------------------------------------------------------------------------
#
# Codex, Cycle 12:
#   * "the quick start still hashes only SHA256SUMS.txt before executing the
#     package's verifier ... D630-D637 check instruction ordering and wording,
#     which does not establish that execution is blocked."
#   * "VeltrisNode.ps1::Test-VeltrisNodeAuthorization still pins the historical
#     executable, so an updated ClientReference alone does not bind the
#     launcher to the reviewed candidate."
Write-Host ''
Write-Host '=== D98x  cycle 13: the client the package names is the client the launcher starts ==='

$c13 = Join-Path $authRoot 'c13'
[void][System.IO.Directory]::CreateDirectory($c13)

function Copy-VeltrisCandidate {
    param([string]$From, [string]$To)
    foreach ($f in (Get-ChildItem -LiteralPath $From -Recurse -File)) {
        $rel = $f.FullName.Substring(([System.IO.Path]::GetFullPath($From)).Length).TrimStart('\')
        $t = Join-Path $To $rel
        $td = [System.IO.Path]::GetDirectoryName($t)
        if (-not (Test-Path -LiteralPath $td -PathType Container)) { [void][System.IO.Directory]::CreateDirectory($td) }
        Copy-Item -LiteralPath $f.FullName -Destination $t
    }
}

$fake13 = Join-Path $c13 'veltris-node.exe'
[System.IO.File]::WriteAllBytes($fake13, [byte[]](9, 9, 9))
$fake13Sha = (Get-FileHash -LiteralPath $fake13 -Algorithm SHA256).Hash.ToLowerInvariant()

# A RELEASE candidate whose pins are left alone: they name the historical
# executable, and -ClientBinary names something else. This is exactly the
# situation Codex described.
$relStale = Join-Path $c13 'rel-stale'
Copy-VeltrisCandidate -From $LauncherCandidate -To $relStale
$polStale = Join-Path $relStale 'policy\release-policy.json'
[System.IO.File]::WriteAllText($polStale,
    ([System.IO.File]::ReadAllText($polStale) -replace '"development"', '"release"'),
    (New-Object System.Text.UTF8Encoding($false)))

$r80 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
    '-LauncherCandidate', $relStale, '-OutDir', (Join-Path $c13 'out-stale'), '-ClientBinary', $fake13)
Test-Id 'D980' 'a RELEASE package whose named client is not the client its launcher starts is REFUSED' (
    $r80.Exit -ne 0) ("exit $($r80.Exit)")
$t80 = ($r80.Text -replace '\s+', ' ')
Test-Id 'D981' 'and the refusal names the component file that pins the other digest' (
    $t80 -match 'VeltrisNode\.ps1' -and $t80 -match '7a239e5abcd03e0b8692a4604e626f3b2e3dfd0a07575474cf984941ec8bb854') $t80.Substring(0, [Math]::Min(200, $t80.Length))
Test-Id 'D982' 'and says it will not edit the pins, because promoting a client is a review decision' (
    $t80 -match 'WILL NOT EDIT THE PINS' -and $t80 -match 'review decision') ''
Test-Id 'D983' 'and says the pinned binary predates the remediation' (
    $t80 -match 'predates') ''
Test-Id 'D984' 'and nothing was created' (
    -not (Test-Path -LiteralPath (Join-Path $c13 'out-stale'))) ''

# THE SAME MISMATCH IN A DEVELOPMENT PACKAGE PROCEEDS, STAMPED. Refusing it
# would block the offline testing that is how this was found, and the stamp is
# where that difference belongs.
$devStale = Join-Path $c13 'dev-stale'
Copy-VeltrisCandidate -From $LauncherCandidate -To $devStale
$r85 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
    '-LauncherCandidate', $devStale, '-OutDir', (Join-Path $c13 'out-dev-stale'),
    '-ClientBinary', $fake13, '-DevelopmentPackage')
Test-Eq 'D985' 'a DEVELOPMENT package with the same mismatch still builds' $r85.Exit 0
Test-Id 'D986' 'and it warns, rather than passing in silence' (
    ($r85.Text -replace '\s+', ' ') -match 'CLIENT PIN MISMATCH') ''
if ($r85.Exit -eq 0) {
    $m85 = Get-Content -LiteralPath (Join-Path $c13 'out-dev-stale\DISTRIBUTION-MANIFEST.json') -Raw | ConvertFrom-Json
    Test-Id 'D987' 'and the manifest records that the launcher pins do NOT agree' (
        $m85.ClientReference.LauncherPinsAgree -eq $false) "$($m85.ClientReference.LauncherPinsAgree)"
    Test-Id 'D988' 'and lists each pin that disagrees, with its file and line' (
        @($m85.ClientReference.LauncherPinMismatch).Count -gt 0 -and
        "$(@($m85.ClientReference.LauncherPinMismatch)[0].File)" -ne '') (
        "$(@($m85.ClientReference.LauncherPinMismatch).Count) entries")
}

# THE CONTROL. Pins made to agree with the client -- the package builds as a
# RELEASE package and records that they agree. Without this, D980 could be
# passing because release builds never work.
$relOk = Join-Path $c13 'rel-ok'
Copy-VeltrisCandidate -From $LauncherCandidate -To $relOk
$polOk = Join-Path $relOk 'policy\release-policy.json'
[System.IO.File]::WriteAllText($polOk,
    ([System.IO.File]::ReadAllText($polOk) -replace '"development"', '"release"'),
    (New-Object System.Text.UTF8Encoding($false)))
$pinCount = Set-VeltrisTestPins -CandidateDir $relOk -Digest $fake13Sha
Test-Id 'D989' 'the candidate really does pin a client digest somewhere, or the check above proves nothing' (
    $pinCount -gt 0) "$pinCount file(s) rewritten"
$r90 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
    '-LauncherCandidate', $relOk, '-OutDir', (Join-Path $c13 'out-ok'), '-ClientBinary', $fake13)
Test-Eq 'D990' 'CONTROL: with the pins agreeing, the RELEASE package builds' $r90.Exit 0
if ($r90.Exit -eq 0) {
    $m90 = Get-Content -LiteralPath (Join-Path $c13 'out-ok\DISTRIBUTION-MANIFEST.json') -Raw | ConvertFrom-Json
    Test-Id 'D991' 'and the manifest records that the launcher pins DO agree' (
        $m90.ClientReference.LauncherPinsAgree -eq $true) "$($m90.ClientReference.LauncherPinsAgree)"
}

# A CANDIDATE WITH NO PIN AT ALL IS REFUSED, not passed. A check that matches
# nothing must fail: Cycle 12 shipped a rewrite anchored to a spelling that
# moved, and the guard that should have caught it returned no verdict.
$noPins = Join-Path $c13 'no-pins'
Copy-VeltrisCandidate -From $LauncherCandidate -To $noPins
foreach ($f in (Get-ChildItem -LiteralPath $noPins -Recurse -File -Filter *.ps1)) {
    $txt = [System.IO.File]::ReadAllText($f.FullName)
    $new = [System.Text.RegularExpressions.Regex]::Replace($txt, '(?i)exe_?sha256', 'EXE_DIGEST_RENAMED')
    if ($new -cne $txt) {
        [System.IO.File]::WriteAllText($f.FullName, $new, (New-Object System.Text.UTF8Encoding($false)))
    }
}
$r95 = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
    '-LauncherCandidate', $noPins, '-OutDir', (Join-Path $c13 'out-nopins'),
    '-ClientBinary', $fake13, '-DevelopmentPackage')
Test-Id 'D992' 'a candidate in which no client digest is pinned at all is REFUSED, not passed' (
    $r95.Exit -ne 0 -and ($r95.Text -replace '\s+', ' ') -match 'NO CLIENT DIGEST IS PINNED') ("exit $($r95.Exit)")
Test-Id 'D993' 'and the refusal says a check that matches nothing must fail' (
    ($r95.Text -replace '\s+', ' ') -match 'must fail, not pass') ''

# ---------------------------------------------------------------------------
# D99x  the verifier's own bytes, authenticated BEFORE it is executed
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '=== D99x  cycle 13: the documented path catches a changed verifier before it runs ==='

$vp = Join-Path $c13 'vpkg'
$rv = Invoke-Child -ScriptPath $BuilderPath -ChildArgs @(
    '-LauncherCandidate', $LauncherCandidate, '-OutDir', $vp, '-DevelopmentPackage')
if ($rv.Exit -ne 0) {
    Test-Id 'D994' 'a package could be built for the verifier-ordering tests' $false "exit $($rv.Exit)"
} else {
    $vScript = Join-Path $vp 'Verify-VeltrisPackage.ps1'
    $vSums = Join-Path $vp 'SHA256SUMS.txt'
    Test-Id 'D994' 'the instructions tell the operator to hash the VERIFIER itself before running it' (
        ((Get-Content -LiteralPath (Join-Path $vp 'INSTALL.txt') -Raw) -replace '\s+', ' ') -match
            'Get-FileHash \.\\Verify-VeltrisPackage\.ps1') ''
    Test-Id 'D995' 'and the documented invocation carries -ExpectedSumsSha256, matching the gate the verifier enforces' (
        ((Get-Content -LiteralPath (Join-Path $vp 'INSTALL.txt') -Raw) -replace '\s+', ' ') -match
            'Verify-VeltrisPackage\.ps1 -ExpectedSumsSha256') ''
    Test-Id 'D996' 'and no longer claims that hashing the sums file covers the whole package' (
        -not (((Get-Content -LiteralPath (Join-Path $vp 'INSTALL.txt') -Raw) -replace '\s+', ' ') -match
            'one comparison covers the whole package')) ''

    # THE DOCUMENTED PATH, PERFORMED. This is the part Codex said the old
    # D63x tests did not establish: not that the instructions say the right
    # thing, but that following them CATCHES a changed verifier -- and catches
    # it without executing a single instruction of it.
    $sumsLine = (Select-String -Path $vSums -Pattern 'Verify-VeltrisPackage' |
        Select-Object -First 1).Line
    $listed = ''
    if ($sumsLine -match '([0-9a-fA-F]{64})') { $listed = $matches[1].ToLowerInvariant() }
    $beforeHash = (Get-FileHash -LiteralPath $vScript -Algorithm SHA256).Hash.ToLowerInvariant()
    Test-Id 'D997' 'CONTROL: an untouched verifier-s own digest matches its line in the authenticated list' (
        $listed -ne '' -and $beforeHash -ceq $listed) ("listed $listed / got $beforeHash")

    # SUBSTITUTE IT, which is what an attacker does: a script that reports
    # success and checks nothing.
    #
    # The first version of this test APPENDED the fake success to the real
    # script, which proved nothing: the real script exits before reaching the
    # end, and it exits NON-zero because the package now contains a modified
    # file -- itself. So the append was caught by the very check it was meant
    # to bypass, and the test recorded a pass for the wrong reason. A
    # replacement is the honest fixture.
    $fakeVerifier = @'
[CmdletBinding()]
param([string]$ExpectedSumsSha256, [switch]$IntegrityOnly, [switch]$Quiet)
Write-Host 'Every file matches the sums in this package, this script included.'
exit 0
'@
    [System.IO.File]::WriteAllText($vScript, $fakeVerifier, (New-Object System.Text.UTF8Encoding($false)))
    $afterHash = (Get-FileHash -LiteralPath $vScript -Algorithm SHA256).Hash.ToLowerInvariant()
    Test-Id 'D998' 'a CHANGED verifier is caught by the documented comparison, before it is executed' (
        $afterHash -cne $listed) ("listed $listed / got $afterHash")

    # And for contrast: the tampered verifier, if it WERE run, reports success.
    # That is what the comparison above is standing in front of.
    $rvt = Invoke-Child -ScriptPath $vScript -ChildArgs @('-IntegrityOnly')
    Test-Id 'D999' 'and running it instead would have reported success -- which is what the comparison prevents' (
        $rvt.Exit -eq 0) ("exit $($rvt.Exit)")
}

try { [System.IO.Directory]::Delete($authRoot, $true) } catch { }

# ---------------------------------------------------------------------------
# CYCLE 14 -- the reviewed client's identity, recorded and NOT promoted
# ---------------------------------------------------------------------------
#
# Codex Cycle 13 held client promotion: "A matching historical digest is not
# proof that the client contains Cycle 13, and
# integrated-candidate/components/VeltrisNode.ps1::Test-VeltrisNodeAuthorization
# still uses the historical pin."
#
# The directive's answer is to PREPARE the evidence and leave the promotion to
# the operator: "Do not promote, sign or publish the executable without
# operator authorization." So this cycle builds the executable from the
# reviewed source, records its identity in a file of its own, and changes no
# pin. These tests assert BOTH halves -- that the evidence exists and that
# nothing was promoted -- because either one alone is misleading.
Write-Host ''
Write-Host '--- the reviewed client candidate (cycle 14) ---'
$repoRoot = Split-Path -Parent (Split-Path -Parent $BuilderPath)
if (-not (Test-Path -LiteralPath (Join-Path $repoRoot 'CLIENT-CANDIDATE-PIN-CYCLE14.json'))) {
    $repoRoot = Split-Path -Parent $BuilderPath
}
$pinFile = Join-Path $repoRoot 'CLIENT-CANDIDATE-PIN-CYCLE14.json'
Test-Id 'D1000' 'the reviewed client candidate records its own identity' (
    Test-Path -LiteralPath $pinFile) $pinFile
if (Test-Path -LiteralPath $pinFile) {
    $pin = Get-Content -LiteralPath $pinFile -Raw | ConvertFrom-Json
    $candidateDigest = [string]$pin.Executable.Sha256
    $historical = [string]$pin.HistoricalPin.Sha256
    Test-Id 'D1001' 'it names a 64-character digest for the executable it built' (
        $candidateDigest -match '^[0-9a-f]{64}$') $candidateDigest
    Test-Id 'D1002' 'and that digest is NOT the historical one' (
        $candidateDigest -ne $historical) ("candidate $candidateDigest vs historical $historical")

    # NOTHING WAS PROMOTED. This is the assertion that keeps the cycle honest:
    # the launcher's pin must still be the historical digest, because promoting
    # it is the operator's decision. A cycle that quietly updated this line
    # would have shipped an unreviewed client behind a passing test suite.
    $nodeComponent = Join-Path $LauncherCandidate 'components\VeltrisNode.ps1'
    # THE PIN IS READ HERE, NOT THROUGH THE BUILDER'S FUNCTION.
    #
    # `Get-VeltrisLauncherClientPins` lives in New-VeltrisDistribution.ps1, and
    # this suite deliberately does NOT dot-source the builder -- see the note at
    # the top of this file: the builder has top-level `exit` statements, so
    # dot-sourcing it ENDS THE CALLER. Calling an undefined function under
    # `$ErrorActionPreference = 'Stop'` would have thrown
    # CommandNotFoundException and taken the whole suite down with it.
    #
    # Caught by reading the file rather than by the run: the first authoritative
    # attempt was STOPPED at eighteen suites when this was noticed, before the
    # distribution suite was reached. evidence/51 records that.
    #
    # The builder's own version of this extraction is tested by D981 and D992.
    # What is needed here is one fact -- what digest the launcher pins -- and
    # the same name pattern finds it.
    $exePins = New-Object System.Collections.Generic.List[object]
    foreach ($f in @(Get-ChildItem -LiteralPath $LauncherCandidate -Recurse -File -Filter *.ps1 -ErrorAction SilentlyContinue)) {
        $n = 0
        foreach ($line in (Get-Content -LiteralPath $f.FullName)) {
            $n++
            if ($line -match "(?i)([A-Za-z_:]*VNODE_EXE_SHA256)\s*=\s*'([0-9a-f]{64})'") {
                $exePins.Add([pscustomobject]@{
                    File   = $f.FullName.Substring($LauncherCandidate.Length).TrimStart('\', '/')
                    Line   = $n
                    Digest = $matches[2].ToLowerInvariant()
                })
            }
        }
    }
    $exePins = @($exePins.ToArray())
    Test-Id 'D1003' 'the launcher still carries exactly one client pin' (
        $exePins.Count -eq 1) ("$($exePins.Count) found")
    if ($exePins.Count -eq 1) {
        Test-Id 'D1004' 'and it is still the HISTORICAL digest -- nothing was promoted' (
            $exePins[0].Digest -eq $historical) ("launcher $($exePins[0].Digest)")
        Test-Id 'D1005' 'and specifically NOT the candidate this cycle built' (
            $exePins[0].Digest -ne $candidateDigest) ("launcher $($exePins[0].Digest)")
    }
    Test-Id 'D1006' 'the record says in words that it is not a promotion' (
        ([string]$pin.NotPromoted) -match 'NOT a promotion|still names the HISTORICAL|does not take it') (
        [string]$pin.NotPromoted).Substring(0, [Math]::Min(60, ([string]$pin.NotPromoted).Length))
    Test-Id 'D1007' 'and records the toolchain and the exact build command' (
        ([string]$pin.Toolchain.Rustc) -match 'rustc' -and
        ([string]$pin.Recipe.Command) -match 'cargo build .*--release .*--features experimental-ap1') (
        [string]$pin.Recipe.Command)
    Test-Id 'D1008' 'and says plainly what it does NOT establish' (
        @($pin.WhatThisDoesNotEstablish).Count -ge 3) (
        "$(@($pin.WhatThisDoesNotEstablish).Count) items")
    Test-Id 'D1009' 'the historical pin is recorded with WHY it must not ship' (
        ([string]$pin.HistoricalPin.Status) -match 'lock race' -and
        ([string]$pin.HistoricalPin.Status) -match 'ACL') (
        [string]$pin.HistoricalPin.Status).Substring(0, [Math]::Min(60, ([string]$pin.HistoricalPin.Status).Length))
    $_ = $nodeComponent
}

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ('  unique test ids : ' + $script:Ids.Count)
Write-Host ('  passed          : ' + $script:Pass)
Write-Host ('  failed          : ' + $script:Fail)
Write-Host ''
if ($script:Fail -gt 0) { exit 1 }
exit 0
