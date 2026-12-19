# ===========================================================================
# wallet-backup.tests.ps1 -- `veltris-node wallet verify-backup`, on the real
# binary, with disposable wallets only.
#
# WHY THIS VERB EXISTS. A Veltris wallet has no HD derivation, no seed phrase
# and no recovery code: the key is 32 random bytes in one file and THE FILE IS
# THE ONLY COPY. The backup is therefore the whole of recovery, and the one
# thing nobody discovers until it is too late is whether their backup is any
# good. The participant documentation already states the correct test -- "the
# test of a backup is a DIFFERENT folder giving the same address" -- as a
# manual procedure. This verb is that procedure, mechanised.
#
# WHAT THIS SUITE IS CAREFUL ABOUT. Every positive assertion has a negative
# twin, because a checker that cannot fail is worse than no checker: it
# manufactures confidence. So a good backup must open AND a one-byte change
# must be refused AND a different wallet must come back with a different
# address. WB5xx is the twin set.
#
# NO REAL WALLET IS INVOLVED. Every wallet here is created by this suite in
# its own scratch directory and deleted afterwards. The real Gate C wallet is
# never named, and the suite asserts positively that it touched nothing it was
# not pointed at (WB4xx).
# ===========================================================================

param(
    [string]$CandidateExe = '',
    [string]$ClientSourceDir = '',
    [string]$ScratchRoot = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$root = Split-Path -Parent $PSScriptRoot
if ($ClientSourceDir -eq '') { $ClientSourceDir = Join-Path $root 'client-source-candidate' }
if ($ScratchRoot -eq '') { $ScratchRoot = $env:TEMP }
$buildDir = Join-Path $ScratchRoot 'veltris-wallet-backup-build'
if ($CandidateExe -eq '') {
    $CandidateExe = Join-Path $buildDir 'x86_64-pc-windows-msvc\release\veltris-node.exe'
}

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
    if (-not $script:Ids.Add($Id)) { throw ("duplicate test id {0}" -f $Id) }
    if ($Ok) {
        $script:Pass++
        Write-Host ("  PASS  {0}  {1}{2}" -f $Id, $What, $(if ($Detail -ne '') { "  [$Detail]" } else { '' }))
    } else {
        $script:Fail++
        Write-Host ("  FAIL  {0}  {1}" -f $Id, $What)
        if ($Detail -ne '') { Write-Host ("          {0}" -f $Detail) }
    }
}

# CARGO IS THE FRESHNESS CHECK. "The binary exists" is not "the binary is
# current" (BI314), so the build runs every time and is a no-op when nothing
# changed. No `2>&1`, and ErrorActionPreference lowered for this call only:
# cargo writes progress to stderr, and in PowerShell 5.1 redirecting a native
# command's stderr wraps each line in an ErrorRecord which THROWS under
# 'Stop'. Only the exit code says whether cargo worked.
if (Test-Path -LiteralPath $ClientSourceDir -PathType Container) {
    Write-Host 'building the client candidate (offline, release) ...'
    $env:CARGO_TARGET_DIR = $buildDir
    Push-Location $ClientSourceDir
    $saved = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & cargo build --locked --release --offline --target x86_64-pc-windows-msvc `
            --features experimental-ap1 --bin veltris-node | Out-Host
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $saved
        Pop-Location
    }
    Write-Host ("cargo exit {0}" -f $code)
    if ($code -ne 0) {
        Write-Host 'assertions: 1'
        Write-Host 'failed: 1'
        Write-Host ''
        Write-Host ("  FAIL  WB000  the client candidate did not build (cargo exit {0})" -f $code)
        exit 1
    }
}
if (-not (Test-Path -LiteralPath $CandidateExe -PathType Leaf)) {
    Write-Host 'assertions: 1'
    Write-Host 'failed: 1'
    Write-Host ''
    Write-Host ("  FAIL  WB001  the candidate binary is not there: {0}" -f $CandidateExe)
    exit 1
}

$work = Join-Path $ScratchRoot ("veltris-wb-" + [guid]::NewGuid().ToString('N').Substring(0, 10))
[void](New-Item -ItemType Directory -Path $work -Force)

function Invoke-Node {
    param(
        [Parameter(Mandatory = $true)][AllowEmptyCollection()][string[]]$Argv,
        [Parameter(Mandatory = $false)][string]$CredDir = ''
    )
    $out = Join-Path $work ("run-" + [guid]::NewGuid().ToString('N').Substring(0, 8) + '.out')
    $saved = $env:CREDENTIALS_DIRECTORY
    if ($CredDir -ne '') { $env:CREDENTIALS_DIRECTORY = $CredDir } else { Remove-Item Env:\CREDENTIALS_DIRECTORY -ErrorAction SilentlyContinue }
    try {
        # AN EMPTY -ArgumentList MAKES Start-Process REFUSE THE WHOLE CALL
        # ("the argument is null, empty, or an element ... contains a null
        # value"), so the no-argument case -- which is how the usage text is
        # read -- must omit the parameter rather than pass an empty array.
        # This suite's first run died on exactly that, after 24 assertions.
        $sp = @{ FilePath = $CandidateExe; NoNewWindow = $true; PassThru = $true
                 RedirectStandardOutput = $out; RedirectStandardError = ($out + '.err') }
        if (@($Argv).Count -gt 0) { $sp['ArgumentList'] = $Argv }
        $p = Start-Process @sp
        # Touching .Handle keeps the Win32 handle open; without it PowerShell
        # disposes it and .ExitCode reads back EMPTY for ever (measured).
        $null = $p.Handle
        if (-not $p.WaitForExit(120000)) { try { $p.Kill() } catch { }; return [pscustomobject]@{ Exit = -999; Text = 'TIMED OUT' } }
        $t = ''
        foreach ($f in @($out, ($out + '.err'))) {
            if (Test-Path -LiteralPath $f) {
                $fs = New-Object System.IO.FileStream($f, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
                $sr = New-Object System.IO.StreamReader($fs)
                $t += $sr.ReadToEnd(); $sr.Close(); $fs.Close()
            }
        }
        return [pscustomobject]@{ Exit = $p.ExitCode; Text = $t }
    } finally {
        if ($null -ne $saved) { $env:CREDENTIALS_DIRECTORY = $saved } else { Remove-Item Env:\CREDENTIALS_DIRECTORY -ErrorAction SilentlyContinue }
    }
}

function One-Line { param([AllowEmptyString()][string]$t)
    return ((($t -split "`r?`n") | Where-Object { $_.Trim() -ne '' }) -join ' | ') }

function Address-Of { param([string]$Text)
    $m = [regex]::Match($Text, '(?m)^address\s+(\S+)')
    if ($m.Success) { return $m.Groups[1].Value }
    $m2 = [regex]::Match($Text, '(?m)^(tvltr1\S+|vltr1\S+)')
    if ($m2.Success) { return $m2.Groups[1].Value }
    return ''
}

$NET = 'veltris-private-testnet-1'
$noBom = New-Object System.Text.UTF8Encoding $false

try {
    Write-Host ''
    Write-Host '-- WB1xx  a good PLAINTEXT backup --'
    $d = Join-Path $work 'plain'
    $r = Invoke-Node -Argv @('init', '--dir', $d, '--network', $NET, '--wallet-encryption', 'none')
    Test-Id 'WB101' 'a disposable plaintext wallet is created' ($r.Exit -eq 0) (One-Line $r.Text)
    $liveText = Invoke-Node -Argv @('address', '--dir', $d)
    $live = Address-Of $liveText.Text
    Test-Id 'WB102' 'and its address can be read' ($live -ne '') $live

    $backup = Join-Path $work 'good.vwlt'
    Copy-Item (Join-Path $d 'wallet.vwlt') $backup
    # CAPTURED BEFORE ANYTHING INSPECTS THEM, so WB4xx can assert the bytes
    # DIRECTLY rather than inferring it from the two still agreeing — which
    # would also hold if both had changed.
    $script:BackupDigestBefore = (Get-FileHash -LiteralPath $backup -Algorithm SHA256).Hash.ToLowerInvariant()
    $script:LiveDigestBefore = (Get-FileHash -LiteralPath (Join-Path $d 'wallet.vwlt') -Algorithm SHA256).Hash.ToLowerInvariant()
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d, '--file', $backup)
    Test-Id 'WB103' 'verify-backup accepts a good backup' ($v.Exit -eq 0) ("exit {0}" -f $v.Exit)
    Test-Id 'WB104' 'and reports THE SAME ADDRESS as the live wallet' `
        ((Address-Of $v.Text) -eq $live) ("backup {0} vs live {1}" -f (Address-Of $v.Text), $live)
    Test-Id 'WB105' 'and says the file is plaintext, in those words' `
        ($v.Text -cmatch 'PLAINTEXT') (One-Line $v.Text)
    Test-Id 'WB106' 'and states that the live wallet was not opened' `
        ($v.Text -cmatch 'live wallet was not opened') ''

    Write-Host ''
    Write-Host '-- WB2xx  an ENCRYPTED backup, right and wrong passphrase --'
    $enc = Join-Path $work 'enc'
    $cred = Join-Path $work 'cred'
    [void](New-Item -ItemType Directory -Path $cred -Force)
    # No BOM: PowerShell 5.1's `-Encoding utf8` writes one, and a passphrase
    # with a byte-order mark in front of it is a different passphrase.
    [System.IO.File]::WriteAllText((Join-Path $cred 'veltris-wallet-passphrase'), 'a disposable passphrase 12345', $noBom)
    $r = Invoke-Node -Argv @('init', '--dir', $enc, '--network', $NET, '--wallet-encryption', 'passphrase') -CredDir $cred
    Test-Id 'WB201' 'a disposable encrypted wallet is created' ($r.Exit -eq 0) (One-Line $r.Text)
    $encLive = Address-Of (Invoke-Node -Argv @('address', '--dir', $enc) -CredDir $cred).Text
    $encBackup = Join-Path $work 'enc.vwlt'
    Copy-Item (Join-Path $enc 'wallet.vwlt') $encBackup
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $enc, '--file', $encBackup) -CredDir $cred
    Test-Id 'WB202' 'the RIGHT passphrase opens the encrypted backup' ($v.Exit -eq 0) ("exit {0}" -f $v.Exit)
    Test-Id 'WB203' 'and reproduces the encrypted wallet-s address' `
        ((Address-Of $v.Text) -eq $encLive -and $encLive -ne '') ("backup {0} vs live {1}" -f (Address-Of $v.Text), $encLive)
    Test-Id 'WB204' 'and says the file is encrypted' ($v.Text -cmatch '(?m)^kind\s+encrypted') ''

    # THE ANSWER THE CHECK EXISTS TO GIVE.
    $wrong = Join-Path $work 'cred-wrong'
    [void](New-Item -ItemType Directory -Path $wrong -Force)
    [System.IO.File]::WriteAllText((Join-Path $wrong 'veltris-wallet-passphrase'), 'the one written down wrongly', $noBom)
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $enc, '--file', $encBackup) -CredDir $wrong
    Test-Id 'WB205' 'the WRONG passphrase is REFUSED, not accepted quietly' ($v.Exit -ne 0) ("exit {0}" -f $v.Exit)
    Test-Id 'WB206' 'and the refusal says this backup cannot be recovered with it' `
        ($v.Text -cmatch 'cannot be recovered with it') (One-Line $v.Text)
    Test-Id 'WB207' 'and it prints no address, so nothing can be misread as success' `
        ((Address-Of $v.Text) -eq '') (One-Line $v.Text)

    # NOTHING SECRET IN THE OUTPUT, ASSERTED RATHER THAN ASSUMED.
    #
    # This verb takes a passphrase and opens a file full of private keys, and
    # its whole output is meant to be safe to paste into a support thread by
    # someone who has just lost a wallet. So the passphrase must not appear in
    # it, on the success path or the failure path, and neither must any key
    # material.
    $secret = 'a disposable passphrase 12345'
    $okText = (Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $enc, '--file', $encBackup) -CredDir $cred).Text
    $badText = (Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $enc, '--file', $encBackup) -CredDir $wrong).Text
    Test-Id 'WB208' 'the passphrase never appears in the output, on success or failure' `
        ((-not $okText.Contains($secret)) -and (-not $badText.Contains('the one written down wrongly'))) ''
    # The private key is 32 bytes; a hex rendering of one would be 64 hex
    # characters. The only long hex strings this verb may print are addresses,
    # which are bech32 and begin with the network prefix.
    $longHex = @([regex]::Matches($okText, '(?i)\b[0-9a-f]{64}\b'))
    Test-Id 'WB209' 'and no 64-character hex blob is printed, so no raw key or seed is shown' `
        ($longHex.Count -eq 0) ("{0} long hex string(s)" -f $longHex.Count)
    Test-Id 'WB210' 'the only identifier it prints is a bech32 address for this network' `
        ((Address-Of $okText) -like 'tvltr1*') (Address-Of $okText)

    Write-Host ''
    Write-Host '-- WB3xx  the file itself --'
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d, '--file', (Join-Path $work 'absent.vwlt'))
    Test-Id 'WB301' 'a file that is not there is refused, saying nothing was checked' `
        ($v.Exit -ne 0 -and $v.Text -cmatch 'Nothing was checked') (One-Line $v.Text)
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d)
    Test-Id 'WB302' 'and --file is required' ($v.Exit -ne 0 -and $v.Text -cmatch '--file') (One-Line $v.Text)

    Write-Host ''
    Write-Host '-- WB5xx  THE NEGATIVE TWINS: the checker must be able to fail --'
    # One flipped byte, in the middle of the file.
    $bytes = [System.IO.File]::ReadAllBytes($backup)
    $mid = [int]($bytes.Length / 2)
    $bytes[$mid] = $bytes[$mid] -bxor 0xFF
    $corrupt = Join-Path $work 'corrupt.vwlt'
    [System.IO.File]::WriteAllBytes($corrupt, $bytes)
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d, '--file', $corrupt)
    Test-Id 'WB501' 'ONE FLIPPED BYTE is refused' ($v.Exit -ne 0) (One-Line $v.Text)
    Test-Id 'WB502' 'and the reason names the integrity check, not a guess' `
        ($v.Text -cmatch 'integrity|Corrupt') (One-Line $v.Text)

    $short = Join-Path $work 'short.vwlt'
    [System.IO.File]::WriteAllBytes($short, $bytes[0..([int]($bytes.Length / 3))])
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d, '--file', $short)
    Test-Id 'WB503' 'a TRUNCATED file is refused' ($v.Exit -ne 0) (One-Line $v.Text)
    Test-Id 'WB504' 'and the reason says how much was missing' `
        ($v.Text -cmatch 'Truncated|needed') (One-Line $v.Text)

    # IT MUST DISCRIMINATE. A checker that accepts any wallet file would pass
    # every assertion above while telling a participant nothing.
    $other = Join-Path $work 'other'
    $r = Invoke-Node -Argv @('init', '--dir', $other, '--network', $NET, '--wallet-encryption', 'none')
    $v = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d, '--file', (Join-Path $other 'wallet.vwlt'))
    Test-Id 'WB505' 'a DIFFERENT wallet-s backup opens but reports a DIFFERENT address' `
        ($r.Exit -eq 0 -and $v.Exit -eq 0 -and (Address-Of $v.Text) -ne '' -and (Address-Of $v.Text) -ne $live) `
        ("other {0} vs live {1}" -f (Address-Of $v.Text), $live)

    Write-Host ''
    Write-Host '-- WB4xx  it touched nothing it was not pointed at --'
    $walletPath = Join-Path $d 'wallet.vwlt'
    $digestNow = (Get-FileHash -LiteralPath $walletPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $digestBackup = (Get-FileHash -LiteralPath $backup -Algorithm SHA256).Hash.ToLowerInvariant()
    # DIRECT, against the digest taken before anything read these files.
    Test-Id 'WB401' 'the BACKUP bytes are unchanged by every inspection of them' `
        ($digestBackup -eq $script:BackupDigestBefore) `
        ("before {0} / after {1}" -f $script:BackupDigestBefore.Substring(0, 16), $digestBackup.Substring(0, 16))
    Test-Id 'WB404' 'and the ACTIVE wallet is unchanged, having never been opened' `
        ($digestNow -eq $script:LiveDigestBefore) `
        ("before {0} / after {1}" -f $script:LiveDigestBefore.Substring(0, 16), $digestNow.Substring(0, 16))
    # A TEMPORARY FILE IS AS BAD AS A LOCK on read-only or removable media.
    #
    # MEASURED AROUND ONE CALL, not across the whole suite: this suite itself
    # creates enc.vwlt, corrupt.vwlt and short.vwlt in the same directory, so a
    # snapshot taken at the start would be comparing the suite's own work. The
    # question is what ONE verify-backup leaves behind.
    $isolated = Join-Path $work 'isolated'
    [void](New-Item -ItemType Directory -Path $isolated -Force)
    $lone = Join-Path $isolated 'only.vwlt'
    Copy-Item $backup $lone
    $beforeOne = @(Get-ChildItem -LiteralPath $isolated -Force | ForEach-Object { $_.Name })
    $one = Invoke-Node -Argv @('wallet', 'verify-backup', '--dir', $d, '--file', $lone)
    $afterOne = @(Get-ChildItem -LiteralPath $isolated -Force | ForEach-Object { $_.Name })
    $added = @($afterOne | Where-Object { $beforeOne -notcontains $_ })
    Test-Id 'WB405' 'one verify-backup leaves the directory holding the backup exactly as it was' `
        ($one.Exit -eq 0 -and $added.Count -eq 0) `
        ("exit {0}; added: {1}" -f $one.Exit, $(if ($added.Count) { $added -join ', ' } else { 'nothing' }))
    # CORRECTED ON THIS SUITE'S FIRST RUN. The assertion searched the WHOLE
    # scratch tree and found three lock files -- one per data directory, left
    # by the `init` and `address` calls that legitimately open those wallets.
    # Those are the wallets' own locks and have nothing to do with this verb.
    #
    # The property that was meant, and that matters: `verify-backup` takes no
    # lock on the FILE IT INSPECTS. A backup is often on removable or
    # read-only media, and a checker that writes a lock beside it is a checker
    # that can fail for a reason having nothing to do with the backup.
    $beside = @(Get-ChildItem -LiteralPath $work -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like '*.lock' })
    Test-Id 'WB402' 'verify-backup left NO lock beside any backup file it was given' `
        ($beside.Count -eq 0) ("{0} lock file(s) beside the backups" -f $beside.Count)
    Test-Id 'WB403' 'every directory this suite made is under its own scratch folder' `
        ($d.StartsWith($work) -and $enc.StartsWith($work)) $work

    Write-Host ''
    Write-Host '-- WB6xx  the verb is discoverable --'
    $u = Invoke-Node -Argv @()
    Test-Id 'WB601' 'the usage text lists verify-backup' ($u.Text -cmatch 'wallet verify-backup') ''
    Test-Id 'WB602' 'and says the file is the only copy, which is why it matters' `
        ($u.Text -cmatch 'no seed phrase|only copy') ''
    $w = Invoke-Node -Argv @('wallet')
    Test-Id 'WB603' '`wallet` with no sub-command names it' ($w.Text -cmatch 'verify-backup') (One-Line $w.Text)

} catch {
    Test-Id 'WB999' 'the suite ran to completion' $false ("{0}`n{1}" -f $_.Exception.Message, $_.ScriptStackTrace)
} finally {
    try { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue } catch { }
}

Write-Host ''
Write-Host ("assertions: {0}" -f ($script:Pass + $script:Fail))
Write-Host ("failed: {0}" -f $script:Fail)
Write-Host ''
Write-Host ("  passed          : {0}" -f $script:Pass)
Write-Host ("  failed          : {0}" -f $script:Fail)
if ($script:Fail -gt 0) { exit 1 }
exit 0
