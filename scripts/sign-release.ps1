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
# NOT A REPLACEMENT FOR scripts/check-private-keys.sh, which stays the
# authoritative scanner and covers more. This covers the categories that can
# plausibly appear on this path: PEM private-key blocks, a minisign secret key,
# and a Veltris wallet store holding secret keys in the clear. It is stated as
# that rather than as parity, because claiming a parity nobody has measured is
# how a screen comes to be trusted for something it does not do.
#
# Patterns are built so this file does not match itself.
function Find-PrivateKeyMaterial([string]$path) {
    $pem = 'BEGIN [A-Z ]*PRIVATE [K]EY'
    $secret = '^untrusted comment: .*[s]ecret key\s*$'

    # Text categories first. A file that is not valid text is handled below.
    try {
        $text = [IO.File]::ReadAllText($path, (New-Object System.Text.UTF8Encoding($false, $true)))
        foreach ($line in ($text -split "`n")) {
            if ($line -match $pem) { return 'a PEM private-key block' }
            if ($line -match $secret) { return 'a minisign secret key' }
        }
    }
    catch {
        # Not decodable as UTF-8: fall through to the binary check. The shell
        # scanner's note applies -- a binary file skipped by a text scan is how
        # 18 wallet stores passed this screen in the cycle-26 archive.
    }

    # A Veltris wallet store with plaintext secret keys. Reads the magic, the
    # version, the flag and each record's one-byte kind -- never a secret byte.
    try {
        $b = [IO.File]::ReadAllBytes($path)
        if ($b.Length -ge 8) {
            $magic = [Text.Encoding]::ASCII.GetString($b, 0, 4)
            if ($magic -eq 'VWLT') {
                $encrypted = ($b[6] -band 1) -ne 0
                if (-not $encrypted) {
                    return 'a Veltris wallet store that is not encrypted'
                }
            }
        }
    }
    catch { }

    return $null
}

$found = Find-PrivateKeyMaterial $PublicKey
if ($found) { Deny "$PublicKey carries private-key material ($found); pass the PUBLIC key file" }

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
if (Test-Path -LiteralPath $unsigned) { Remove-Item -LiteralPath $unsigned -Force }

# ---- 5 no key material beside the release -----------------------------------

$leaks = @()
foreach ($f in (Get-ChildItem -LiteralPath $Dir -File | Sort-Object Name)) {
    $what = Find-PrivateKeyMaterial $f.FullName
    if ($what) { $leaks += "$($f.Name): $what" }
}
if ($leaks.Count -gt 0) {
    $leaks | ForEach-Object { Write-Host "  $_" -ForegroundColor Red }
    Remove-Item -LiteralPath $sig -Force
    [IO.File]::WriteAllText(
        $unsigned,
        "This release is NOT authenticated: private-key material was found beside it.`n",
        $utf8)
    Deny 'the release directory carries private-key material; the signature was withdrawn' 1
}

$pubkey = ([IO.File]::ReadAllLines($PublicKey))[1]
Write-Host "signed     $sig"
Write-Host "comment    $TrustedComment"
Write-Host ''
Write-Host 'Verify (Release-Checklist.md F4), anywhere, with the published key inline:'
Write-Host "  minisign -V -P $pubkey -m SHA256SUMS.txt"
Write-Host '  sha256sum -c SHA256SUMS.txt'
exit 0
