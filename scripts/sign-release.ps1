<#
.SYNOPSIS
Sign a release manifest with minisign, verify the signature, and only then mark
the release authenticated.

.DESCRIPTION
The Windows counterpart of scripts/sign-release.sh, step for step. The method is
frozen in docs/release/Release-Authentication.md section 3 and run as
docs/release/Release-Checklist.md F3/F4: one detached minisign signature over
DIR/SHA256SUMS.txt, verified with the public key.

THIS EXISTS BECAUSE THE SIGNING STEP WAS BASH-ONLY. Release-Authentication.md
Section 7 records that the signing identity is the project owner's to generate and that
no key exists yet -- correctly -- but the only script that could use such a key
ran under bash, which is not present on the Windows machine the releases are
built on. The procedure was therefore prepared and unrunnable by the one person
entitled to run it.

What it refuses, before anything is signed:

  1  minisign not on PATH; DIR not a directory; SHA256SUMS.txt missing or a
     reparse point; an existing .minisig without -Force
  2  either key not a regular file; the secret key inside DIR (where it would be
     published) or inside this checkout (where it could be committed) --
     Custody.md section 2 puts it on the signing media, never beside either
  3  a public key that carries private-key material, so a secret key can never
     be passed, printed or published as a public one
  4  a manifest that does not match the files it covers
  5  after signing: private-key material anywhere beside the release, which
     withdraws the signature rather than publishing alongside a leak

THE KEY AND ITS PASSWORD ARE NEVER READ BY THIS SCRIPT. minisign asks for the
password itself, on the console; stdin is not redirected, nothing is captured,
and the secret key is only ever a path handed to minisign. Nothing here
generates a key.

Any failure leaves no .minisig, leaves or writes SHA256SUMS.txt.UNSIGNED, and
exits non-zero: an unsigned release can never look like a signed one.

.PARAMETER Dir
The release directory holding SHA256SUMS.txt, as scripts/package-testnet.ps1
wrote it.

.PARAMETER SecretKey
Path to the minisign secret key, on the signing media. Never read by this
script; handed to minisign as a path.

.PARAMETER PublicKey
Path to the matching minisign public key.

.PARAMETER TrustedComment
Signature comment. Defaults to "veltris <version>" from Cargo.toml: project and
version only, per F3.

.PARAMETER Force
Replace an existing signature.

.EXAMPLE
.\scripts\sign-release.ps1 -Dir .\dist\veltris-testnet -SecretKey E:\keys\veltris.key -PublicKey .\veltris.pub

.NOTES
Exit status: 0 signed and verified; 1 signing or verification failed; 2 usage
error, a refused input, or minisign missing.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$Dir,
    [Parameter(Mandatory = $true)][string]$SecretKey,
    [Parameter(Mandatory = $true)][string]$PublicKey,
    [string]$TrustedComment = '',
    [switch]$Force
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$root = Split-Path -Parent $PSScriptRoot

function Deny([string]$why, [int]$code = 2) {
    Write-Host "error: $why; nothing was signed" -ForegroundColor Red
    exit $code
}

# A file, and not a symbolic link or junction: a link could point the signature,
# or the key check, at something other than what is examined.
function Test-RealFile([string]$p) {
    if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { return $false }
    $i = Get-Item -LiteralPath $p -Force
    return -not ($i.Attributes -band [IO.FileAttributes]::ReparsePoint)
}

# ---- 1 inputs ---------------------------------------------------------------

$minisign = Get-Command minisign -ErrorAction SilentlyContinue
if (-not $minisign) {
    Deny 'minisign is not on PATH (Windows: scoop install minisign, or download from jedisct1.github.io/minisign)'
}
if (-not (Test-Path -LiteralPath $Dir -PathType Container)) { Deny "$Dir is not a directory" }
$Dir = (Resolve-Path -LiteralPath $Dir).ProviderPath

$sums = Join-Path $Dir 'SHA256SUMS.txt'
$sig = "$sums.minisig"
$unsigned = "$sums.UNSIGNED"

if (-not (Test-RealFile $sums)) {
    Deny "$sums is missing (run scripts/package-testnet.ps1 first)"
}
if ((Test-Path -LiteralPath $sig) -and -not $Force) {
    Deny "$sig already exists; pass -Force to replace it"
}
foreach ($k in @($SecretKey, $PublicKey)) {
    if (-not (Test-RealFile $k)) { Deny "$k is not a regular file" }
}
# Absolute from here on. The downloader-equivalent verification below runs from
# inside $Dir, so a key given as a relative path would be looked for in the
# wrong directory and a good signature would be reported as unverifiable.
$PublicKey = (Resolve-Path -LiteralPath $PublicKey).ProviderPath

# The secret key must not live where it would be published or committed.
$secretReal = (Resolve-Path -LiteralPath $SecretKey).ProviderPath
function Test-Inside([string]$child, [string]$parent) {
    $c = $child.TrimEnd('\') + '\'
    $p = $parent.TrimEnd('\') + '\'
    return $c.StartsWith($p, [StringComparison]::OrdinalIgnoreCase)
}
if (Test-Inside $secretReal $Dir) {
    Deny 'the secret key is inside the release directory, where it would be published'
}
if (Test-Inside $secretReal $root) {
    Deny 'the secret key is inside the source checkout, where it could be committed; keep it on the signing media (Custody.md section 2)'
}

# ---- the signing-path key screen --------------------------------------------
#
# MOVED, UNCHANGED, to scripts/check-private-keys.ps1 and dot-sourced from
# there. Find-PrivateKeyMaterial and Test-KeyFileName were defined here and
# nowhere else, so scripts/package-testnet.ps1 could not reach them and fell
# back to the bash screen -- which, on a host with no shell, it skipped while
# reporting that it had skipped it, and then produced the bundle anyway. One
# implementation, reachable from both Windows paths, is the fix; this script's
# behaviour is not altered by the move. The functions' own commentary, which
# records two defects a real signing run found, moved with them.
. (Join-Path $PSScriptRoot 'check-private-keys.ps1')

# A SCREEN THAT DID NOT LOAD IS NOT A SCREEN. Dot-sourcing a file that is
# missing or unparsable would leave the functions undefined, and every call
# below would throw somewhere less legible than here.
foreach ($fn in 'Find-PrivateKeyMaterial', 'Test-KeyFileName') {
    if (-not (Get-Command $fn -CommandType Function -ErrorAction SilentlyContinue)) {
        Deny "the key screens could not be loaded from scripts/check-private-keys.ps1 ($fn is not defined)"
    }
}

$found = Find-PrivateKeyMaterial $PublicKey
if ($found) { Deny "$PublicKey carries private-key material ($found); pass the PUBLIC key file" }
# And by name, independently. Release-Authentication.md section 3 names the
# public key `<name>.pub`; a secret key handed in here is the mistake this
# refuses before minisign is ever invoked.
$namedLikeKey = Test-KeyFileName (Split-Path $PublicKey -Leaf)
if ($namedLikeKey) {
    Deny "$PublicKey is named like private-key material ($namedLikeKey); pass the PUBLIC key file (<name>.pub)"
}

if (-not $TrustedComment) {
    $cargo = [IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
    $m = [regex]::Match($cargo, '(?m)^version\s*=\s*"([^"]*)"')
    $version = if ($m.Success) { $m.Groups[1].Value } else { 'unknown' }
    $TrustedComment = "veltris $version"
}

# Unsigned until proven otherwise.
$utf8 = New-Object System.Text.UTF8Encoding($false)
if (-not (Test-Path -LiteralPath $unsigned)) {
    [IO.File]::WriteAllText(
        $unsigned,
        "This release is NOT authenticated: SHA256SUMS.txt has no verified signature.`n",
        $utf8)
}

# ---- 2 the manifest matches its files ---------------------------------------

$mismatch = @()
foreach ($line in [IO.File]::ReadAllLines($sums)) {
    if ($line -match '^\s*([0-9a-fA-F]{64})\s+(.+)$') {
        $want = $Matches[1].ToLower()
        $rel = $Matches[2].Trim()
        $f = Join-Path $Dir $rel
        if (-not (Test-Path -LiteralPath $f -PathType Leaf)) { $mismatch += "missing $rel"; continue }
        $got = (Get-FileHash -LiteralPath $f -Algorithm SHA256).Hash.ToLower()
        if ($got -ne $want) { $mismatch += "MISMATCH $rel" }
    }
}
if ($mismatch.Count -gt 0) {
    $mismatch | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
    Deny 'the artifacts do not match SHA256SUMS.txt' 1
}

# ---- 3 sign to a temporary file ---------------------------------------------

$tmp = "$sig.tmp.$PID"
if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
Write-Host "signing    $sums"
Write-Host "           minisign asks for the secret key's password itself"
# STDIN IS NOT REDIRECTED. minisign reads the password from the console
# directly; this script never sees it and never stores it.
& minisign -S -s $SecretKey -m $sums -x $tmp -t $TrustedComment
if ($LASTEXITCODE -ne 0) {
    if (Test-Path -LiteralPath $tmp) { Remove-Item -LiteralPath $tmp -Force }
    Deny 'minisign could not sign (wrong password, or not a minisign secret key)' 1
}
if (-not (Test-Path -LiteralPath $tmp) -or (Get-Item -LiteralPath $tmp).Length -eq 0) {
    Deny 'minisign wrote no signature' 1
}

# ---- 4 verify before accepting ----------------------------------------------

& minisign -V -q -p $PublicKey -m $sums -x $tmp
if ($LASTEXITCODE -ne 0) {
    Remove-Item -LiteralPath $tmp -Force
    Deny "the new signature does not verify with $PublicKey (a different key pair?)" 1
}
Move-Item -LiteralPath $tmp -Destination $sig -Force

# AND VERIFY IT THE WAY A DOWNLOADER WILL, which is not the same check. The
# verification above passes `-x`, naming the signature file explicitly; nobody
# downloading a release does that. Verifying-Downloads.md tells them to run
#
#     minisign -V -P <key> -m SHA256SUMS.txt
#
# and minisign finds the signature by NAME. Measured with minisign 2.0.1 on
# 2026-12-26: `minisign -G` now generates an SLH-DSA key by default, whose
# signatures are ~10 KB and are looked for as `SHA256SUMS.txt.minisig2`. Such a
# signature passes the `-x` check above perfectly and is then invisible to the
# published command -- and no minisign 0.x can read it at all. `-G -E` gives an
# Ed25519 key, whose signature is ~280 bytes, is found as `.minisig`, and
# verifies on both. Release-Authentication.md now says `-E` for that reason.
#
# A release that cannot be verified by its own published instructions is worse
# than an unsigned one, because the failure looks like tampering. So this is
# checked here rather than trusted, from inside $Dir so the lookup is the
# downloader's.
Push-Location -LiteralPath $Dir
& minisign -V -q -p $PublicKey -m (Split-Path $sums -Leaf)
$asDownloaded = $LASTEXITCODE
Pop-Location
if ($asDownloaded -ne 0) {
    Remove-Item -LiteralPath $sig -Force
    Deny ("the signature verifies only when named explicitly, not by the published command " +
        "(minisign -V -P <key> -m $(Split-Path $sums -Leaf)). An SLH-DSA key does this: " +
        'generate the release key with `minisign -G -E`. Nothing was signed') 1
}

# ---- 5 no key material beside the release -----------------------------------
#
# THE UNSIGNED NOTICE IS STILL IN PLACE. It used to be removed above, before
# this screen ran, so a screen that failed part-way left a signature on disk
# with no notice beside it -- an apparently authenticated release produced by a
# screening attempt that never finished. It is removed only once this passes.
#
# RECURSIVE AND -Force. The bundle is distributed whole, so a nested directory
# is published with it; and Copy-Item preserves the Hidden attribute, which
# Get-ChildItem omits without -Force -- a hidden key was invisible here. Both
# measured 2026-12-27.
#
# The ledger is printed for every file, always. A screen that says nothing
# cannot be told from a screen that did not run, which is exactly how this one
# went unnoticed while reporting success.

# A FAULT IN THE SCREEN IS A REFUSAL, NOT A PASS. $ErrorActionPreference is
# 'Stop', so without this an unexpected error would abort the script here --
# after the signature was written -- and leave it in place. Written inline
# rather than as a function so that no return-value convention stands between
# a leak and the refusal.
$leaks = @()
try {
    $files = @(Get-ChildItem -LiteralPath $Dir -File -Recurse -Force | Sort-Object FullName)
    Write-Host "screening  $($files.Count) file(s) in $Dir"
    if ($files.Count -eq 0) { $leaks += 'the release directory holds no files at all' }
    foreach ($f in $files) {
        $rel = $f.FullName.Substring($Dir.Length).TrimStart('\')
        $verdicts = @()
        $byName = Test-KeyFileName $f.Name
        if ($byName) { $verdicts += "named like private-key material ($byName)" }
        $byContent = Find-PrivateKeyMaterial $f.FullName
        if ($byContent) { $verdicts += $byContent }
        if ($verdicts.Count -gt 0) {
            foreach ($v in $verdicts) { $leaks += "${rel}: $v" }
            Write-Host ("  {0,-34} {1,10} b  REFUSED: {2}" -f $rel, $f.Length, ($verdicts -join '; ')) -ForegroundColor Red
        }
        else {
            Write-Host ("  {0,-34} {1,10} b  no key material" -f $rel, $f.Length)
        }
    }
}
catch {
    $leaks += "the screen itself failed: $($_.Exception.Message)"
}

if ($leaks.Count -gt 0) {
    $leaks | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
    if (Test-Path -LiteralPath $sig) { Remove-Item -LiteralPath $sig -Force -ErrorAction SilentlyContinue }
    # The two outcomes are not the same thing and must not read the same way.
    # "Carries private-key material" sends a release manager hunting for a key;
    # if the real fault is a file nobody could open, that hunt finds nothing and
    # the actual fault stays hidden. Both still refuse.
    $found = @($leaks | Where-Object { $_ -notmatch 'could not be (read|decoded)|screen itself failed' })
    if ($found.Count -gt 0) {
        $notice = 'private-key material was found beside it'
        $why = 'the release directory carries private-key material'
    }
    else {
        $notice = 'it could not be screened in full'
        $why = 'the release directory could not be screened in full (see above)'
    }
    [IO.File]::WriteAllText($unsigned, "This release is NOT authenticated: $notice.`n", $utf8)
    if (Test-Path -LiteralPath $sig) {
        Write-Host "error: the signature could not be withdrawn; DELETE $sig BY HAND" -ForegroundColor Red
    }
    Deny "$why; the signature was withdrawn" 1
}

# Authenticated only now.
if (Test-Path -LiteralPath $unsigned) { Remove-Item -LiteralPath $unsigned -Force }

$pubkey = ([IO.File]::ReadAllLines($PublicKey))[1]
Write-Host "signed     $sig"
Write-Host "comment    $TrustedComment"
Write-Host ''
Write-Host 'Verify (Release-Checklist.md F4), anywhere, with the published key inline:'
Write-Host "  minisign -V -P $pubkey -m SHA256SUMS.txt"
Write-Host '  sha256sum -c SHA256SUMS.txt'
exit 0
