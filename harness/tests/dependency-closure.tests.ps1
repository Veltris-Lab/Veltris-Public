# ===========================================================================
# dependency-closure.tests.ps1 -- the package can be built by someone who has
# only the package.
#
# WHY THIS SUITE EXISTS (cycle 12, phase E).
#
# `rust-oracle/Cargo.toml` declared
#
#     veltris = { path = "../../snapshot-package-v6.3/snapshot" }
#
# two levels up and OUT: a sibling of the review package, not part of it.
# Every build in the developer's workspace found it, because the sibling is
# there. Codex extracted the frozen cycle-10 package to a fresh location and
# got `failed to read .../snapshot-package-v6.3/snapshot/Cargo.toml`, os error
# 3. Nine cycles of green regressions had never noticed, because the
# regression ran in the workspace.
#
# A FULL COLD BUILD IS NOT WHAT THIS SUITE DOES. That takes minutes and is run
# at freeze time, from an extraction with no siblings, and its log is the
# evidence. What this suite checks on EVERY run is the invariant whose
# violation caused the problem -- no path dependency may leave the package --
# plus the digest binding that establishes the vendored copy is the approved
# snapshot and not something else. A fast invariant on every run and the
# expensive proof at the gate.
# ===========================================================================

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Candidate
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

$root = [System.IO.Path]::GetFullPath($Candidate)
Write-Host ''
Write-Host '=== DC1xx  no path dependency leaves the package ==='

if (-not (Test-Path -LiteralPath $root -PathType Container)) {
    Test-Id 'DC100' 'the candidate directory exists' $false $root
} else {
    Test-Id 'DC100' 'the candidate directory exists' $true $root

    # Every Cargo.toml in the package, build output excluded.
    #
    # CYCLE 16: THIS WAS ONE Get-ChildItem -Recurse AND IT KILLED THE SUITE.
    # The consolidated run of 2026-12-03T21:50:51Z recorded this suite as
    # Unreadable with ZERO assertions, because the recursion met a path 262
    # characters long under evidence/ and Windows PowerShell 5.1 threw
    # DirectoryNotFoundException -- an exception that names the DIRECTORY, so
    # it reads as 'that folder is gone' when the fact is 'this instrument
    # cannot reach into it'. The directory was there; it was read, hashed and
    # moved minutes later.
    #
    # A suite that dies reports nothing, and nothing is indistinguishable
    # from nothing wrong. The walk below takes one directory at a time and
    # records the ones it could not read, and DC100a FAILS, by name, if any
    # part of the package could not be examined. An unreadable corner of the
    # package is a finding about the package, not a reason to stop looking.
    $sep = [string][System.IO.Path]::DirectorySeparatorChar
    $targetSeg = [regex]::Escape($sep + 'target' + $sep)
    $unreadable = New-Object System.Collections.Generic.List[string]
    $tomlPaths = New-Object System.Collections.Generic.List[string]
    $stack = New-Object System.Collections.Generic.Stack[string]
    $stack.Push($root)
    while ($stack.Count -gt 0) {
        $d = $stack.Pop()
        if (($d + $sep) -match $targetSeg) { continue }   # trailing separator, so the root target dir itself is excluded too
        try {
            foreach ($f in [System.IO.Directory]::GetFiles($d, 'Cargo.toml')) { [void]$tomlPaths.Add($f) }
            foreach ($s in [System.IO.Directory]::GetDirectories($d)) { $stack.Push($s) }
        } catch {
            [void]$unreadable.Add(('{0}  [{1}: {2}]' -f $d, $_.Exception.GetType().Name, $_.Exception.Message))
        }
    }
    Test-Id 'DC100a' 'every directory in the package could be read' ($unreadable.Count -eq 0) (($unreadable | Select-Object -First 10) -join '; ')
    $tomls = @($tomlPaths | ForEach-Object { Get-Item -LiteralPath $_ })
    Test-Id 'DC101' 'the package carries at least one Cargo.toml' ($tomls.Count -gt 0) "$($tomls.Count)"

    # A path dependency is resolved RELATIVE TO THE MANIFEST'S DIRECTORY. The
    # test is whether the resolved path is still inside the package -- not
    # whether the string contains '..', because `../vendor/...` from
    # rust-oracle IS inside the package and is the fix.
    $escapes = New-Object System.Collections.Generic.List[string]
    $pathDeps = 0
    foreach ($t in $tomls) {
        $dir = $t.DirectoryName
        foreach ($line in [System.IO.File]::ReadAllLines($t.FullName)) {
            # `path = "..."`, anywhere on the line, so an inline table like
            # `veltris = { path = "..." }` is caught too.
            if ($line -match 'path\s*=\s*"([^"]+)"') {
                $p = $matches[1]
                # A [[bin]]/[lib] `path` names a source file in this crate, not
                # a dependency. Those are relative, carry no '..', and point at
                # a file that exists -- which is exactly how they are told
                # apart here.
                $resolved = $null
                try { $resolved = [System.IO.Path]::GetFullPath((Join-Path $dir $p)) } catch { $resolved = $null }
                if ($null -eq $resolved) {
                    $escapes.Add("$($t.FullName): path `"$p`" could not be resolved")
                    continue
                }
                if ($p -notmatch '\.\.') { continue }
                $pathDeps++
                if (-not $resolved.StartsWith($root, [System.StringComparison]::OrdinalIgnoreCase)) {
                    $rel = $t.FullName.Substring($root.Length).TrimStart('\')
                    $escapes.Add("$rel declares path `"$p`" which resolves to $resolved")
                }
            }
        }
    }
    Test-Id 'DC102' 'NO path dependency resolves outside the package' ($escapes.Count -eq 0) (
        ($escapes | Select-Object -First 5) -join "`r`n          ")
    # THE CONTROL: this suite would be vacuous if there were no upward path
    # dependencies left to judge. There is one -- rust-oracle's vendored
    # veltris -- and it must be inside.
    Test-Id 'DC103' 'and there is at least one upward path dependency for DC102 to have judged' (
        $pathDeps -gt 0) "$pathDeps"
}

Write-Host ''
Write-Host '=== DC2xx  the vendored dependency IS the approved snapshot ==='

$idFile = Join-Path $root 'vendor\APPROVED-SNAPSHOT-IDENTITY.json'
$vdir = Join-Path $root 'vendor\snapshot-package-v6.3\snapshot'
Test-Id 'DC200' 'the vendored approved snapshot is in the package' (
    Test-Path -LiteralPath (Join-Path $vdir 'Cargo.toml')) $vdir
Test-Id 'DC201' 'and its identity manifest is too' (Test-Path -LiteralPath $idFile) $idFile

if ((Test-Path -LiteralPath $idFile) -and (Test-Path -LiteralPath $vdir)) {
    $id = Get-Content -LiteralPath $idFile -Raw | ConvertFrom-Json
    $declared = @($id.Files)
    $bad = New-Object System.Collections.Generic.List[string]
    $checked = 0
    foreach ($row in $declared) {
        $f = Join-Path $vdir ($row.Path -replace '/', '\')
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { $bad.Add("MISSING $($row.Path)"); continue }
        $checked++
        $h = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($h -ne $row.Sha256) { $bad.Add("CHANGED $($row.Path)") }
    }
    # And nothing EXTRA: a file added to the vendored copy would not be caught
    # by checking only the declared ones.
    $actual = @(Get-ChildItem -LiteralPath $vdir -Recurse -File -Force |
        Where-Object { $_.FullName -notmatch '\\target\\' } |
        ForEach-Object { $_.FullName.Substring($vdir.Length).TrimStart('\').Replace('\', '/') })
    $declaredSet = @{}
    foreach ($row in $declared) { $declaredSet[$row.Path] = $true }
    $extra = @($actual | Where-Object { -not $declaredSet.ContainsKey($_) })

    Test-Id 'DC202' 'every declared file of the vendored snapshot is present and unchanged' (
        $bad.Count -eq 0) (($bad | Select-Object -First 5) -join '; ')
    Test-Id 'DC203' 'and nothing has been added to it' ($extra.Count -eq 0) (
        ($extra | Select-Object -First 5) -join '; ')
    Test-Id 'DC204' 'and the file count is the declared one' (
        $checked -eq $declared.Count) "checked $checked of $($declared.Count)"

    # The tree digest the identity file records must be reproducible from the
    # files on disk -- otherwise DC202 is checking rows against themselves.
    $rows = @($actual | Sort-Object | ForEach-Object {
        $f = Join-Path $vdir ($_ -replace '/', '\')
        "{0}  {1}" -f (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLowerInvariant(), $_
    })
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $tree = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes(($rows -join "`n")))).Replace('-', '').ToLowerInvariant()
    Test-Id 'DC205' 'the recorded tree digest is reproducible from the vendored files' (
        $tree -eq $id.TreeDigestSha256) ("computed $tree`r`n          recorded $($id.TreeDigestSha256)")

    # AND IT IS NOT THE CANDIDATE. This is the whole reason the dependency was
    # vendored rather than repointed at client-source-candidate: the oracle is
    # the INDEPENDENT authority, and an oracle compiled against the source it
    # judges agrees with it by construction.
    $candSrc = Join-Path $root 'client-source-candidate'
    if (Test-Path -LiteralPath $candSrc) {
        $cRows = @(Get-ChildItem -LiteralPath $candSrc -Recurse -File -Force |
            Where-Object { $_.FullName -notmatch '\\target\\' } | Sort-Object FullName | ForEach-Object {
                "{0}  {1}" -f (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant(),
                    $_.FullName.Substring(([System.IO.Path]::GetFullPath($candSrc)).Length).TrimStart('\').Replace('\', '/')
            })
        $cTree = [BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes(($cRows -join "`n")))).Replace('-', '').ToLowerInvariant()
        Test-Id 'DC206' 'the vendored snapshot is NOT the candidate source; the oracle judges it from outside' (
            $cTree -ne $tree) ("candidate $cTree`r`n          vendored  $tree")
    }

    Test-Id 'DC207' 'the identity file records that target/ was deliberately not vendored' (
        "$($id.ExcludedFromCopy)" -match 'target')
    Test-Id 'DC208' 'and why it is not interchangeable with the candidate' (
        "$($id.NotTheCandidate)" -match 'NOT interchangeable')
}

Write-Host ''
Write-Host '=== DC3xx  each crate is pinned by its own Cargo.lock ==='
foreach ($crate in @('client-source-candidate', 'tw-veltris', 'rust-oracle', 'vendor\snapshot-package-v6.3\snapshot')) {
    $d = Join-Path $root $crate
    if (-not (Test-Path -LiteralPath $d -PathType Container)) { continue }
    $id = 'DC3' + ('{0:00}' -f ($script:Ids.Count))
    Test-Id $id "$crate carries a Cargo.lock" (
        Test-Path -LiteralPath (Join-Path $d 'Cargo.lock') -PathType Leaf) (Join-Path $d 'Cargo.lock')
}

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ('  unique test ids : ' + $script:Ids.Count)
Write-Host ('  passed          : ' + $script:Pass)
Write-Host ('  failed          : ' + $script:Fail)
Write-Host ''
if ($script:Fail -gt 0) { exit 1 }
exit 0
