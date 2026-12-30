<#
.SYNOPSIS
    Refuse files that carry private-key material. PowerShell, no shell required.

.DESCRIPTION
    THIS FILE EXISTS BECAUSE THE WINDOWS PACKAGING PATH DEPENDED ON A SHELL.
    scripts/check-private-keys.sh is the authoritative scanner and stays so, but
    it is bash. scripts/package-testnet.ps1 called it when `bash` happened to be
    on PATH and, when it was not, printed

        keys       NOT SCREENED here (no shell); the signing step screens ...

    and CARRIED ON, exiting 0 with a complete bundle. The notice was honest and
    the outcome was not: on a Windows host without a shell -- which is the
    ordinary Windows host, and the one this project's own releases are built on
    -- an UNSIGNED bundle was assembled having never been screened for private
    keys at all. The sentence about the signing step is true only when a key is
    passed; the unsigned path it was printed on has no signing step.

    The screens below are the ones scripts/sign-release.ps1 has run on the
    signing path since 2026-12-27, moved here unchanged so that both Windows
    paths use one implementation and neither needs a shell. sign-release.ps1
    dot-sources this file; its behaviour is unaltered.

    NOT A REPLACEMENT for scripts/check-private-keys.sh: that script also reads
    signify secret keys and supports reviewed exceptions. Where a shell IS
    present the packager runs both, and the absence of either is a refusal
    rather than a pass.

.PARAMETER Path
    Files to screen.

    WITH NONE, THIS FILE DEFINES ITS FUNCTIONS AND RETURNS, so that it can be
    dot-sourced:  . scripts/check-private-keys.ps1

    That is deliberate, and it puts an obligation on every caller: an empty file
    list is NOT a clean verdict, and this script cannot tell an empty list from
    a dot-source. A caller that enumerates a directory must refuse an empty
    enumeration itself, exactly as scripts/sign-release.sh does ("the release
    directory holds no files at all, so nothing was screened"). Both callers
    here do.

.OUTPUTS
    Exit status, matching scripts/check-private-keys.sh where they overlap:
      0  no file carries private-key material
      1  at least one does
      2  usage error
      3  at least one file COULD NOT BE SCREENED, which is not a pass
#>
[CmdletBinding()]
param(
    # ValueFromRemainingArguments, OR THIS SCREENS ONE FILE OUT OF HOWEVER MANY
    # IT WAS GIVEN. With a plain [string[]] positional parameter,
    #
    #     powershell -File check-private-keys.ps1 a.txt b.txt
    #
    # binds a.txt and then fails on b.txt with "A positional parameter cannot be
    # found" -- and PowerShell's own failure exits 1, which every caller here
    # reads as "carries private-key material". So a screen handed two files
    # reported a key in a release that had none, and a screen handed one file
    # reported a pass having read only that one. Measured locally 2026-12-30,
    # before this file was wired to anything.
    [Parameter(Position = 0, ValueFromRemainingArguments = $true)]
    [string[]]$Path
)

# ---- the key screens, shared by the packaging and signing paths -------------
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
    # A MINISIGN SECRET KEY, AND NOT A MINISIGN SIGNATURE. Measured with
    # minisign 2.0.1 on 2026-12-26:
    #
    #   secret key   untrusted comment: minisign2 encrypted secret key
    #   SIGNATURE    untrusted comment: signature from minisign2 secret key
    #
    # Both end in "secret key", so the obvious pattern matches a signature as
    # well -- and the first run of this script with a real key proved it.
    # Having signed SHA256SUMS.txt and verified the result, the closing rescan
    # found SHA256SUMS.txt.minisig, called it a secret key, and WITHDREW THE
    # SIGNATURE IT HAD JUST MADE. Signing could never succeed. The stub used
    # for the earlier refusal checks never produces a signature, so nothing
    # short of a real key could have shown this.
    #
    # So a signature is excluded two ways: by its "signature from" wording, and
    # by the `trusted comment:` line that every minisign signature carries and
    # a secret key never does. Either would do; both are here because getting
    # this wrong either blocks every release or lets a secret key through.
    $secret = '^untrusted comment:.*[s]ecret key\s*$'

    # ONE read. A file that cannot be read is NOT clean: it is reported as
    # unscreened and refused by every caller, because a verdict nobody could
    # reach must never read as a pass.
    try {
        $b = [IO.File]::ReadAllBytes($path)
    }
    catch {
        # The inner exception names the real fault (IOException,
        # UnauthorizedAccessException); PowerShell's own wrapper does not.
        $e = $_.Exception
        if ($e.InnerException) { $e = $e.InnerException }
        return "could not be read, so it was never screened ($($e.GetType().Name))"
    }

    # A Veltris wallet store with plaintext secret keys. Reads the magic, the
    # version and the flag -- never a secret byte.
    if ($b.Length -ge 8) {
        if ([Text.Encoding]::ASCII.GetString($b, 0, 4) -eq 'VWLT') {
            if (($b[6] -band 1) -eq 0) {
                return 'a Veltris wallet store that is not encrypted'
            }
        }
    }

    # A BINARY PRIVATE-KEY CONTAINER, JUDGED BY ITS BYTES.
    #
    # This sits HERE, above the text categories, because below them a binary
    # file returns $null and that is the whole gap: the owner asked on
    # 2026-12-30 whether the `container-bytes-under-a-neutral-name -- signed`
    # control used real key material or synthetic bytes. It used 512 bytes of
    # /dev/urandom. Measured with openssl-generated material the same day, the
    # real answer was worse than the record said -- a genuine PKCS#12 renamed to
    # notes.bin, and a genuine encrypted PKCS#8 under its own .der extension,
    # BOTH passed both screens. A name screen cannot fix that; only content can.
    #
    # NOT AN ASN.1 PARSER, and it does not claim to recognise every encoding --
    # only the ones openssl and keytool actually emit. And it must not refuse
    # PUBLIC material: a certificate and an SPKI public key are DER SEQUENCEs
    # too, and carry rsaEncryption (2A864886F70D010101), which is deliberately
    # absent below. Verified against a real certificate and a real public key.
    if ($b.Length -ge 8) {
        $n = [Math]::Min($b.Length, 8192)
        $hex = [BitConverter]::ToString($b, 0, $n).Replace('-', '')
        $fmt = $null
        if ($hex.StartsWith('FEEDFEED')) { $fmt = 'a Java keystore (JKS)' }
        elseif ($hex.StartsWith('CECECECE')) { $fmt = 'a Java keystore (JCEKS)' }
        elseif ($hex.StartsWith('30')) {
            # An encryption algorithm from the PKCS#5 / PKCS#12 family. No
            # certificate and no public key carries one.
            # Three separate literals, not one alternation: the focused job
            # compares the hex markers in this file with the ones in
            # check-private-keys.sh, and an alternation here would make the two
            # sets differ textually while agreeing in behaviour -- so the drift
            # control would fail on a correct pair, or be loosened until it
            # could not see real drift.
            if ($hex.Contains('2A864886F70D01050D') -or
                $hex.Contains('2A864886F70D010C01') -or
                $hex.Contains('2A864886F70D010503')) {
                $fmt = 'an encrypted private-key container (PKCS#5/PKCS#12)'
            }
            else {
                # Strip the SEQUENCE header: 0x30, then a short length, or 0x8N
                # followed by N length bytes.
                $skip = switch -Regex ($hex.Substring(0, 4)) {
                    '^3081' { 6 }; '^3082' { 8 }; '^3083' { 10 }; '^3084' { 12 }
                    default { 4 }
                }
                $body = if ($hex.Length -gt $skip) { $hex.Substring($skip) } else { '' }
                if ($body -match '^020103.*2A864886F70D010701') { $fmt = 'a PKCS#12 container' }
                elseif ($body.StartsWith('020100300D06092A864886F70D010101')) { $fmt = 'a PKCS#8 private key' }
                elseif ($body.StartsWith('0201000282')) { $fmt = 'a PKCS#1 RSA private key' }
                elseif ($body.StartsWith('02010104')) { $fmt = 'a SEC1 elliptic-curve private key' }
            }
        }
        if ($fmt) { return $fmt }
    }

    # Text categories. A file that is not valid UTF-8 is not text at all, which
    # is ordinary for the executables in a release and is NOT a screening
    # failure. Any OTHER fault here is one, and is reported as such.
    try {
        $text = (New-Object System.Text.UTF8Encoding($false, $true)).GetString($b)
    }
    catch [System.Text.DecoderFallbackException] {
        return $null
    }
    catch {
        return "could not be decoded, so the text screens never ran ($($_.Exception.GetType().Name))"
    }
    $lines = $text -split "`n"

    # NO PROPERTY ACCESS ON A PIPELINE RESULT. This was
    #
    #     $isSignature = ($lines | Where-Object { $_ -match '^trusted comment:' }).Count -gt 0
    #
    # which THROWS under the Set-StrictMode -Version 2.0 this script sets at the
    # top -- `.Count` is not found on the pipeline's result -- and the catch that
    # used to wrap the whole text block swallowed the exception and returned
    # "clean". EVERY text screen was inert: a minisign secret key, and a PEM
    # private-key block, both passed. Established 2026-12-27 from hosted run
    # 52046570964, where this script signed a release with a secret key sitting
    # in the directory, and reproduced locally in both PowerShell hosts. It was
    # introduced by the fix for the opposite defect (a signature mistaken for a
    # key, which withdrew a good signature), so a repair silently disabled the
    # screen it was repairing. A plain loop has no property to be missing.
    $isSignature = $false
    foreach ($line in $lines) {
        if ($line -match '^trusted comment:') { $isSignature = $true; break }
    }

    foreach ($line in $lines) {
        if ($line -match $pem) { return 'a PEM private-key block' }
        if ((-not $isSignature) -and ($line -notmatch 'signature from') -and
            ($line -match $secret)) {
            return 'a minisign secret key'
        }
    }

    return $null
}

# DEFENCE IN DEPTH, NOT A REPLACEMENT for the content screen above. Renaming a
# private key to an arbitrary extension defeats this and must not defeat the
# release: the content screen catches it whatever it is called. This catches the
# converse -- a file whose name says key material, whose content this screen
# cannot classify. Nothing in a release bundle legitimately bears these names.
function Test-KeyFileName([string]$name) {
    foreach ($pat in @(
            '*.key', '*.pem', '*.p12', '*.pfx', '*.jks', '*.keystore',
            '*.vwlt', '*.wallet', 'id_rsa*', 'id_dsa*', 'id_ecdsa*', 'id_ed25519*')) {
        if ($name -like $pat) { return $pat }
    }
    return $null
}

# Dot-sourced for the functions alone: define them and return.
if (-not $Path) { return }

# ---- command-line use -------------------------------------------------------
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

$found = @()
$unscreened = @()
foreach ($p in $Path) {
    $name = Split-Path -Leaf $p
    $verdicts = @()
    # BY NAME AND BY CONTENT, INDEPENDENTLY. Neither stands in for the other:
    # the content screen catches a key renamed to anything at all, and the name
    # screen catches a container the content screen cannot classify.
    $byName = Test-KeyFileName $name
    if ($byName) { $verdicts += "named like private-key material ($byName)" }
    $byContent = Find-PrivateKeyMaterial $p
    if ($byContent) { $verdicts += $byContent }

    # PRINTED FOR EVERY FILE, ALWAYS. A screen that says nothing cannot be told
    # from a screen that did not run, which is the whole defect this file
    # closes.
    if ($verdicts.Count -eq 0) {
        Write-Host ("  ok        {0}" -f $p)
    }
    else {
        foreach ($v in $verdicts) { Write-Host ("  REFUSED   {0}: {1}" -f $p, $v) }
        if ($verdicts | Where-Object { $_ -match 'could not be (read|decoded)' }) {
            $unscreened += $p
        }
        else {
            $found += $p
        }
    }
}

if ($found.Count -gt 0) {
    Write-Host ("private-key material in {0} of {1} file(s)" -f $found.Count, $Path.Count)
    exit 1
}
if ($unscreened.Count -gt 0) {
    Write-Host ("{0} of {1} file(s) could not be screened" -f $unscreened.Count, $Path.Count)
    exit 3
}
Write-Host ("{0} file(s) carry no private key" -f $Path.Count)
exit 0