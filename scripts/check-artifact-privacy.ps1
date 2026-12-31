<#
.SYNOPSIS
    Refuse release artifacts that name the machine or the person that built them.

.DESCRIPTION
    The Windows counterpart of check-artifact-privacy.sh, with the same
    categories and the same rules:

      home         this account's profile directory (USERPROFILE)
      checkout     this repository's absolute path
      cargo-home   CARGO_HOME (default %USERPROFILE%\.cargo)
      rustup-home  RUSTUP_HOME (default %USERPROFILE%\.rustup)
      username     the account name IN CONTEXT: as a path component, as name@,
                   as ~name, and in labelled positions (user:, username=,
                   owner:, author:, login:, account:, logname:, "by name").
                   Never bare -- see the note at the needles themselves.
      hostname     the computer name (same length rule; never "localhost")
      identity     full names ("First Last") and e-mail addresses of this
                   repository's commit authors, plus every line of
                   -IdentityFile and of $env:VELTRIS_PRIVACY_IDENTITY
      any-home     any <drive>:\Users\<name>\, /home/<name>/ or /Users/<name>/

    SEPARATOR SPELLINGS. A Windows path is not only written one way, and a scan
    that knows one spelling is a scan that can be walked past. Every path needle
    and the any-home pattern accept, at each separator position:

        \     a plain backslash, as a compiled binary carries it
        \\    a doubled backslash, as a JSON, JavaScript, C or Rust string
              literal must spell it
        /     a forward slash, which Windows accepts everywhere
        \/    an escaped solidus, which JSON permits

    EXCEPTIONS. -Exceptions names a file of reviewed exceptions, one per line:

        <path> TAB privacy TAB <category> TAB <sha256> TAB <reason>

    where <sha256> is the digest of the exact matched LINE with its trailing
    newline and any carriage return removed. One exception exempts one known
    piece of synthetic fixture content and nothing else: any other match in the
    same file, on any other line, still fails. No directory, file extension or
    whole file is ever exempt. Entries matching nothing are reported as stale.
    Binary files take no exceptions: a release artifact is never a fixture.

    Each artifact is searched as raw bytes and with NUL bytes removed, so UTF-16
    strings are found too. Windows paths are matched case-insensitively and with
    any of the separator spellings above. Findings are reported by category;
    values only with -Show.

    Exit status: 0 clean, 1 something found, 2 usage or I/O error.

.EXAMPLE
    ./scripts/check-artifact-privacy.ps1 target/release/veltris-node.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true, Position = 0, ValueFromRemainingArguments = $true)]
    [string[]]$Artifact,
    [string]$IdentityFile,
    [string]$Exceptions,
    [string]$RelativeTo,
    [switch]$Show
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
# Paths in the exceptions file are relative to this: the repository root by
# default, or the tree that -RelativeTo names.
$relRoot = $root
if ($RelativeTo) {
    if (-not (Test-Path $RelativeTo)) { [Console]::Error.WriteLine('-RelativeTo: no such directory'); exit 2 }
    $relRoot = (Resolve-Path $RelativeTo).Path
}

$needles = New-Object System.Collections.Generic.List[object]
function Add-Needle([string]$Category, [string]$Value) {
    if ([string]::IsNullOrEmpty($Value) -or $Value.Length -lt 3) { return }
    # Every spelling a file might carry: plain, doubled, forward, escaped solidus.
    $forms = New-Object System.Collections.Generic.List[string]
    $forms.Add($Value)
    if ($Value.Contains('\')) {
        $forms.Add($Value.Replace('\', '\\'))
        $forms.Add($Value.Replace('\', '/'))
        $forms.Add($Value.Replace('\', '\/'))
    }
    if ($Value.Contains('/')) {
        $forms.Add($Value.Replace('/', '\/'))
    }
    foreach ($v in ($forms | Select-Object -Unique)) {
        if ($v.Length -lt 3) { continue }
        if (-not ($needles | Where-Object { $_.Value -eq $v })) {
            $needles.Add([pscustomobject]@{ Category = $Category; Value = $v })
        }
    }
}
function Resolve-Or([string]$Path) {
    if (-not $Path) { return $Path }
    # TEST-PATH THROWS ON AN ACCESS-DENIED PATH. Not $false -- an exception,
    # which under $ErrorActionPreference = 'Stop' ends the screen. Run
    # 52197781521 died exactly here: the packager runs under an isolated
    # non-elevated account, CARGO_HOME is inherited from the job and points
    # into another account's profile, and "Access to the path
    # 'C:\Users\runneradmin\.cargo' is denied" came back from what reads like a
    # question that cannot fail.
    #
    # The literal path is a needle in its own right and MUST NOT BE LOST here:
    # a screen that silently drops a needle because it could not canonicalise
    # it would be weakest exactly where it runs with the least privilege, which
    # is the configuration this project asks for. So the failure is reported and
    # the literal form is returned.
    try {
        if (Test-Path -LiteralPath $Path -ErrorAction Stop) {
            return (Resolve-Path -LiteralPath $Path -ErrorAction Stop).Path
        }
    } catch {
        Write-Host ("privacy   could not canonicalise '{0}': {1}" -f $Path, $_.Exception.Message)
        Write-Host  'privacy   the literal form is screened instead; no needle is dropped'
    }
    return $Path
}

$profileDir = $env:USERPROFILE
if (-not $profileDir) { $profileDir = $env:HOME }
Add-Needle 'home' $profileDir
Add-Needle 'home' (Resolve-Or $profileDir)
Add-Needle 'checkout' $root
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path "$profileDir" '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path "$profileDir" '.rustup' }
# BOTH FORMS, as the home category above already does. The canonical form and
# the form the environment actually carries can differ -- in case, in a trailing
# separator, or because one of them could not be resolved at all -- and either
# spelling in a shipped file is a disclosure.
Add-Needle 'cargo-home' $cargoHome
Add-Needle 'cargo-home' (Resolve-Or $cargoHome)
Add-Needle 'rustup-home' $rustupHome
Add-Needle 'rustup-home' (Resolve-Or $rustupHome)

# THE ACCOUNT NAME IS MATCHED IN CONTEXT, NEVER BARE. The shell counterpart
# carries the full account of why; in short, a bare case-folded needle for the
# account name is the ordinary English word "runner" on a GitHub runner, and on
# 2026-12-27 it refused a correct release bundle over a sentence of this
# screen's own documentation. Path coverage is untouched: a name in a home path
# is still carried by /home/<name>/, \Users\<name>\, the home and checkout
# categories, and the any-home pattern.
$labelGaps = @()
foreach ($u in @($env:USERNAME, $env:USER) | Where-Object { $_ } | Select-Object -Unique) {
    Add-Needle 'username' "\Users\$u\"
    Add-Needle 'username' "/home/$u/"
    Add-Needle 'username' "/Users/$u/"
    Add-Needle 'username' "/$u/"
    Add-Needle 'username' "$u@"
    Add-Needle 'username' "~$u"
    # A LABELLED NEEDLE WHOSE VALUE IS ITS OWN LABEL CARRIES NO INFORMATION.
    # On an account named "User", `user=User` case-folds to the nine bytes
    # `user=user` -- and x86-64 emits exactly those bytes as CODE, not as a
    # string: `b9 75 73 65 72` is `mov ecx, 'user'` and `3d 75 73 65 72` is
    # `cmp eax, 'user'`, because the opcode for `cmp eax, imm32` is 0x3D,
    # which is ASCII `=`. On 2026-12-31 that refused a correct release bundle
    # over offset 544239 of veltris-node.exe -- the inlined comparison that
    # matches the word "user" -- while the other three binaries were clean and
    # no path needle matched anywhere. It is the same fault as the bare-needle
    # fault above, one layer down.
    #
    # IT IS NAMED, NOT DROPPED SILENTLY. A screen that quietly stops screening
    # something is worse than one that fails, so the skipped needles are
    # printed as a coverage gap and nobody can read a pass as though they had
    # been applied. PATH COVERAGE IS UNTOUCHED: \Users\<name>\, /home/<name>/,
    # /Users/<name>/, /<name>/, ~<name>, <name>@, "by <name>", the home,
    # checkout, cargo-home and rustup-home categories and the any-home pattern
    # all still carry this account name, and those are the shapes an actual
    # build-path leak takes.
    foreach ($lbl in @('user', 'username', 'owner', 'author', 'login', 'account', 'logname')) {
        if ($lbl -ieq $u) {
            $labelGaps += "${lbl}: $u"
            $labelGaps += "$lbl=$u"
            continue
        }
        Add-Needle 'username' "${lbl}: $u"
        Add-Needle 'username' "$lbl=$u"
    }
    Add-Needle 'username' "by $u"
}
if ($labelGaps.Count -gt 0) {
    Write-Host 'privacy   COVERAGE GAP, named rather than dropped silently:'
    foreach ($g in $labelGaps) {
        Write-Host "privacy     [$g] not screened -- the value IS the label, so the"
        Write-Host "privacy     needle matches generic text and compiled code alike"
    }
    Write-Host 'privacy   path coverage is untouched; see the note above this block'
}
foreach ($h in @($env:COMPUTERNAME, [System.Net.Dns]::GetHostName()) | Where-Object { $_ } | Select-Object -Unique) {
    if ($h -eq 'localhost') { continue }
    Add-Needle 'hostname' "@$h"
    if ($h.Length -ge 5) { Add-Needle 'hostname' $h }
}

$git = Get-Command git -ErrorAction SilentlyContinue
if ($git) {
    $people = & git -C $root log --all --format='%an%n%ae%n%cn%n%ce' 2>$null | Sort-Object -Unique
    foreach ($p in $people) {
        if ($p -match '@' -or $p -match ' ') { Add-Needle 'identity' $p }
    }
}
if ($IdentityFile) {
    if (-not (Test-Path $IdentityFile)) { [Console]::Error.WriteLine("cannot read $IdentityFile"); exit 2 }
    Get-Content $IdentityFile | ForEach-Object { Add-Needle 'identity' $_ }
}
if ($env:VELTRIS_PRIVACY_IDENTITY) {
    $env:VELTRIS_PRIVACY_IDENTITY -split "`n" | ForEach-Object { Add-Needle 'identity' $_.Trim() }
}

# A separator in any of the four spellings. Longest alternative first so that a
# doubled backslash is consumed as one separator rather than half of one.
$sep = '(\\\\|\\/|[\\/])'
# Matched case-SENSITIVELY, as the shell screen does. The POSIX branches are
# case-sensitive on purpose: a URL path such as /users/alice/ is not a home
# directory, and flagging one is how a screen earns being switched off. The
# Windows branch spells its own case classes, so a drive path still matches
# either way.
$anyHome = '(/home/[A-Za-z0-9._-]+/|/Users/[A-Za-z0-9._-]+/|[A-Za-z]:' + $sep + '[Uu][Ss][Ee][Rr][Ss]' + $sep + '[A-Za-z0-9._ -]+' + $sep + ')'
$latin1 = [System.Text.Encoding]::GetEncoding(28591)

# Reviewed exceptions, keyed path|category|digest-of-the-matched-line.
$exempt = @{}
$exemptHit = @{}
if ($Exceptions) {
    if (-not (Test-Path $Exceptions)) { [Console]::Error.WriteLine("cannot read $Exceptions"); exit 2 }
    foreach ($line in (Get-Content $Exceptions)) {
        if (-not $line -or $line.StartsWith('#')) { continue }
        $f = $line -split "`t"
        if ($f.Count -lt 5) { continue }
        if ($f[1] -ne 'privacy') { continue }
        if (-not $f[3] -or -not $f[4]) {
            [Console]::Error.WriteLine("exception for $($f[0]) has no digest or no reason"); exit 2
        }
        $exempt["$($f[0])|$($f[2])|$($f[3])"] = $true
    }
}
$sha = [System.Security.Cryptography.SHA256]::Create()
function Get-LineDigest([string]$Line) {
    # Hash the line's bytes, trailing CR removed — byte-identical to the shell's
    # printf '%s' "$line" | sha256sum, because the text was decoded as latin1.
    $t = $Line.TrimEnd([char]13)
    $b = $latin1.GetBytes($t)
    return -join ($sha.ComputeHash($b) | ForEach-Object { $_.ToString('x2') })
}

function Count-Of([string]$Text, [string]$Needle) {
    $n = 0; $i = 0
    while (($i = $Text.IndexOf($Needle, $i, [System.StringComparison]::OrdinalIgnoreCase)) -ge 0) {
        $n++; $i += $Needle.Length
    }
    return $n
}

$status = 0
foreach ($a in $Artifact) {
    # "Does this file exist" must not be the thing that fails. Test-Path throws
    # on an access-denied path, so on a file the account may not read this line
    # used to end the script HERE, before the read below whose catch says, in
    # the shell screen's own words, that the artifact was never screened. The
    # exit code was the same, which is why this is a narrow correction and not a
    # verdict change: an unreadable artifact has always been refused. What it
    # could not do was SAY SO. So a denial here falls through to the read, which
    # reports it properly; only a genuinely absent file is reported as absent.
    $exists = $true
    try { $exists = Test-Path -LiteralPath $a -PathType Leaf -ErrorAction Stop }
    catch { $exists = $true }
    if (-not $exists) { [Console]::Error.WriteLine("no such file: $a"); exit 2 }
    $full = $a
    try { $full = (Resolve-Path -LiteralPath $a -ErrorAction Stop).Path } catch { }
    # UNREADABLE IS NOT CLEAN, and it is not an unexplained stack trace either.
    # An unhandled ReadAllBytes throw already stops this script rather than
    # reporting a pass, which is the right outcome; this says why, with the
    # same words and the same exit code as the shell screen.
    try {
        $bytes = [System.IO.File]::ReadAllBytes($full)
    }
    catch {
        $e = $_.Exception; if ($e.InnerException) { $e = $e.InnerException }
        [Console]::Error.WriteLine(
            "cannot be read, so it was never screened: $a ($($e.GetType().Name))")
        exit 2
    }
    $raw = $latin1.GetString($bytes)
    $wide = $raw.Replace([string][char]0, '')

    # Path as the exceptions file spells it: repository-relative, forward slashes.
    $rel = $full
    if ($full.StartsWith($relRoot, [System.StringComparison]::OrdinalIgnoreCase)) {
        $rel = $full.Substring($relRoot.Length).TrimStart("\", "/")
    }
    $rel = $rel.Replace('\', '/')

    # What findings are labelled with: the path relative to $relRoot when the
    # file is inside it, and otherwise only the leaf. An absolute path printed
    # into a CI log would publish the very thing this screen guards.
    $disp = Split-Path $a -Leaf
    if ($rel -notmatch '^([A-Za-z]:|[\\/])') { $disp = $rel }
    # A NUL byte means binary: no exception applies to a compiled artifact.
    $textual = $false
    if ($Exceptions -and ($bytes -notcontains [byte]0)) { $textual = $true }
    $lines = @()
    if ($textual) { $lines = $raw -split "`n" }

    $seen = [ordered]@{}
    $skipped = 0
    foreach ($n in $needles) {
        $c = [Math]::Max((Count-Of $raw $n.Value), (Count-Of $wide $n.Value))
        if ($c -le 0) { continue }
        if ($textual) {
            $ex = 0
            foreach ($l in $lines) {
                if ((Count-Of $l $n.Value) -le 0) { continue }
                $d = Get-LineDigest $l
                $k = "$rel|$($n.Category)|$d"
                if ($exempt.ContainsKey($k)) { $ex += (Count-Of $l $n.Value); $exemptHit[$k] = $true }
            }
            $c -= $ex
            $skipped += $ex
            if ($c -le 0) { continue }
        }
        $key = if ($Show) { "$($n.Category) ($($n.Value))" } else { $n.Category }
        $seen[$key] = [int]$seen[$key] + $c
    }

    $generic = [regex]::Matches($wide, $anyHome)
    $genericCount = $generic.Count
    if ($genericCount -gt 0 -and $textual) {
        $ex = 0
        foreach ($l in $lines) {
            $m = [regex]::Matches($l, $anyHome)
            if ($m.Count -le 0) { continue }
            $d = Get-LineDigest $l
            $k = "$rel|any-home|$d"
            if ($exempt.ContainsKey($k)) { $ex += $m.Count; $exemptHit[$k] = $true }
        }
        $genericCount -= $ex
        $skipped += $ex
        if ($genericCount -lt 0) { $genericCount = 0 }
    }
    if ($genericCount -gt 0) {
        if ($Show) {
            foreach ($m in $generic) { $seen["any-home ($($m.Value))"] = [int]$seen["any-home ($($m.Value))"] + 1 }
        }
        else { $seen['any-home'] = $genericCount }
    }

    $name = $disp
    if ($seen.Count -eq 0) {
        if ($skipped -gt 0) { Write-Host "clean     $name  ($skipped reviewed exception(s) applied)" }
        else { Write-Host "clean     $name" }
    }
    else {
        $status = 1
        Write-Host "LEAKS     $name"
        foreach ($k in ($seen.Keys | Sort-Object)) { Write-Host ("          {0,-12} {1} occurrence(s)" -f $k, $seen[$k]) }
        if ($skipped -gt 0) { Write-Host ("          {0,-12} {1} reviewed exception(s) applied" -f '(exempt)', $skipped) }
        if ($Show -and $textual) {
            Write-Host '          -- line digests, for writing a reviewed exception --'
            for ($i = 0; $i -lt $lines.Count; $i++) {
                if ([regex]::Matches($lines[$i], $anyHome).Count -gt 0) {
                    Write-Host ("          any-home  line {0,-6} {1}" -f ($i + 1), (Get-LineDigest $lines[$i]))
                }
            }
        }
    }
}

$stale = 0
foreach ($k in $exempt.Keys) {
    if ($exemptHit.ContainsKey($k)) { continue }
    if ($stale -eq 0) { Write-Host ''; Write-Host 'STALE exception(s) - listed but matched nothing in the files scanned:' }
    $stale++
    Write-Host "  $k"
}

Write-Host ''
if ($status -ne 0) {
    Write-Host 'privacy scan FAILED: the artifacts above name this machine or its user.'
    Write-Host 'Build them with scripts/build-release.ps1, which remaps these paths.'
    if (-not $Show) { Write-Host 'Re-run with -Show to see the matched values (do not paste them publicly).' }
}
else {
    Write-Host "privacy scan passed: $($Artifact.Count) artifact(s), $($needles.Count) needle(s) plus any-home paths"
}
exit $status
