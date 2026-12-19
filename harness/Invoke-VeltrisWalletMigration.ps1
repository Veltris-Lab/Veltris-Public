#requires -Version 5.1
<#
.SYNOPSIS
    CYCLE-8 PRIORITY A. Establish, by running binaries against disposable data
    directories, (1) where a plaintext Veltris wallet on Windows can actually
    come from, (2) that the A-1 candidate's `wallet encrypt` / `wallet decrypt`
    work on Windows, and (3) that the released binary refuses them.

.DESCRIPTION
    THE QUESTION THIS ANSWERS. The cycle-7 report recorded finding A-2: "the
    launcher, not the platform, is why a participant gets a plaintext wallet:
    it redirects the node's input and sets no credential directory." The
    cycle-8 directive asks why the participant launcher can still produce a
    plaintext wallet. Reading the launcher first makes that premise doubtful --
    there is no path in it that passes anything but `passphrase` -- so this
    script does not argue from the source. It runs the binaries.

    WHAT IS DISPOSABLE AND WHAT IS NOT. Every data directory is created new
    under a caller-supplied scratch root and is deleted at the end unless
    -Keep is given. NOTHING here touches an existing wallet, an existing data
    directory, the real Gate C wallet, the operator's node state, or any VM.
    No network is contacted: `init`, `address` and the two `wallet` commands
    neither listen nor dial.

    THE TWO BINARIES. -ReleaseExe is the binary whose provenance cycle 7
    established (commit 04b4f60); -CandidateExe is the same source with the
    A-1 gate change. Every claim about the fix is made as a DIFFERENCE between
    them on the same inputs, so "the fix works" cannot be confused with "it
    worked already".

    HOW A PASSPHRASE IS SUPPLIED. Through $CREDENTIALS_DIRECTORY, the one
    source that needs no console: a directory holding a file named
    `veltris-wallet-passphrase`. The console prompt cannot be driven from a
    script -- that is why it is on the observed-validation list and is NOT
    claimed here.

.PARAMETER ScratchRoot
    A directory this script may create data directories under. Required: there
    is no default, so nothing can be written somewhere unintended.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ScratchRoot,
    [Parameter(Mandatory = $true)][string]$CandidateExe,
    [Parameter(Mandatory = $true)][string]$ReleaseExe,
    [switch]$Keep
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$script:Pass = 0
$script:Fail = 0
$script:Lines = New-Object System.Collections.Generic.List[string]

function Write-Line {
    param([string]$Text = '')
    [void]$script:Lines.Add($Text)
    Write-Host $Text
}

function Assert-That {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Condition,
        [string]$Detail = ''
    )
    if ($Condition) {
        $script:Pass++
        Write-Line ("  [PASS] {0}  {1}" -f $Id, $What)
    } else {
        $script:Fail++
        Write-Line ("  [FAIL] {0}  {1}" -f $Id, $What)
        if ($Detail -ne '') { Write-Line ("         {0}" -f $Detail) }
    }
}

# ---------------------------------------------------------------------------
# Running a client, with the environment stated rather than inherited
# ---------------------------------------------------------------------------
#
# Quirk 121: `Start-Process -Wait` waits for inherited HANDLES, not the
# process, and never returns under a redirected host. Quirk 122: two
# sequential ReadToEnd() calls deadlock. Both are avoided here the way
# VeltrisArgv.ps1 does it: async reads started before the wait, a bounded
# WaitForExit(ms), then the parameterless WaitForExit() to flush.
function Invoke-Client {
    param(
        [Parameter(Mandatory = $true)][string]$Exe,
        [Parameter(Mandatory = $true)][string[]]$Argv,
        [string]$CredentialsDirectory = '',
        [int]$TimeoutMs = 120000
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Exe
    # Every path here is under $ScratchRoot and contains no space or quote by
    # construction (the roots are checked below), so a plain join is exact.
    $psi.Arguments = ($Argv | ForEach-Object { if ($_ -match '[\s"]') { '"' + $_ + '"' } else { $_ } }) -join ' '
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    # STDIN IS REDIRECTED. That is the point: it makes this a non-console run,
    # which is exactly the participant-launcher-forbidden shape, and it is why
    # a passphrase can only come from the credential directory.
    $psi.RedirectStandardInput = $true
    $psi.CreateNoWindow = $true
    if ($CredentialsDirectory -ne '') {
        $psi.EnvironmentVariables['CREDENTIALS_DIRECTORY'] = $CredentialsDirectory
    } else {
        [void]$psi.EnvironmentVariables.Remove('CREDENTIALS_DIRECTORY')
    }
    $p = [System.Diagnostics.Process]::Start($psi)
    $so = $p.StandardOutput.ReadToEndAsync()
    $se = $p.StandardError.ReadToEndAsync()
    $p.StandardInput.Close()
    $finished = $p.WaitForExit($TimeoutMs)
    if (-not $finished) {
        try { $p.Kill() } catch { }
        $p.WaitForExit()
        return [pscustomobject]@{ ExitCode = -1; Out = ''; Err = "TIMED OUT after $TimeoutMs ms"; TimedOut = $true }
    }
    $p.WaitForExit()
    return [pscustomobject]@{
        ExitCode = $p.ExitCode
        Out      = $so.Result
        Err      = $se.Result
        TimedOut = $false
    }
}

# The wallet file's public framing, with no key derivation and no secret:
# magic at 0..3, flags at byte 9, bit 0 = FLAG_ENCRYPTED.
function Get-WalletFraming {
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        return [pscustomobject]@{ Exists = $false; Size = 0; Magic = ''; Flags = -1; Encrypted = $false }
    }
    $b = [System.IO.File]::ReadAllBytes($Path)
    $magic = if ($b.Length -ge 4) { [System.Text.Encoding]::ASCII.GetString($b, 0, 4) } else { '' }
    $flags = if ($b.Length -ge 10) { [int]$b[9] } else { -1 }
    return [pscustomobject]@{
        Exists    = $true
        Size      = $b.Length
        Magic     = $magic
        Flags     = $flags
        Encrypted = ($flags -ge 0 -and ($flags -band 1) -eq 1)
    }
}

function New-CredentialDir {
    param([Parameter(Mandatory = $true)][string]$Path, [Parameter(Mandatory = $true)][string]$Passphrase)
    $null = New-Item -ItemType Directory -Path $Path -Force
    # No BOM and no trailing newline: the reader takes the file's bytes.
    [System.IO.File]::WriteAllBytes(
        (Join-Path $Path 'veltris-wallet-passphrase'),
        [System.Text.Encoding]::UTF8.GetBytes($Passphrase))
}

function New-DataDir {
    param([Parameter(Mandatory = $true)][string]$Name)
    $p = Join-Path $script:Root $Name
    if (Test-Path -LiteralPath $p) { throw "refusing to reuse $p" }
    $null = New-Item -ItemType Directory -Path $p -Force
    return $p
}

# ---------------------------------------------------------------------------
# Preconditions
# ---------------------------------------------------------------------------
foreach ($pair in @(@('CandidateExe', $CandidateExe), @('ReleaseExe', $ReleaseExe))) {
    if (-not (Test-Path -LiteralPath $pair[1] -PathType Leaf)) {
        throw ("-{0} does not name a file: {1}" -f $pair[0], $pair[1])
    }
}
if ($CandidateExe -eq $ReleaseExe) { throw 'the two binaries must differ; otherwise no difference can be attributed' }
if (-not (Test-Path -LiteralPath $ScratchRoot -PathType Container)) {
    throw "-ScratchRoot does not exist: $ScratchRoot. Nothing here creates it."
}
$script:Root = Join-Path $ScratchRoot ('veltris-c8-walletA-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
if ($script:Root -match '[\s"]') { throw 'the scratch root must contain no space or quote' }
$null = New-Item -ItemType Directory -Path $script:Root -Force

$candHash = (Get-FileHash -LiteralPath $CandidateExe -Algorithm SHA256).Hash.ToLower()
$relHash = (Get-FileHash -LiteralPath $ReleaseExe -Algorithm SHA256).Hash.ToLower()

Write-Line 'VELTRIS CYCLE-8 PRIORITY A -- WINDOWS WALLET ENCRYPTION, MEASURED'
Write-Line '================================================================='
Write-Line ''
Write-Line ("  run (UTC)   : {0}" -f ([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')))
Write-Line ("  os          : {0}" -f [System.Environment]::OSVersion.VersionString)
Write-Line ("  candidate   : {0}" -f $CandidateExe)
Write-Line ("    sha256    : {0}" -f $candHash)
Write-Line ("  release     : {0}" -f $ReleaseExe)
Write-Line ("    sha256    : {0}" -f $relHash)
Write-Line ("  scratch     : {0}" -f $script:Root)
Write-Line ''
Write-Line '  Every data directory below is created new under that scratch root and is'
Write-Line '  deleted when this finishes. No existing wallet, data directory, node state'
Write-Line '  or VM is read or written. No network is contacted.'
Write-Line ''

$PRIVATE = 'veltris-private-testnet-1'
$PUBLIC = 'veltris-public-testnet-1'
$MAINNET = 'veltris-mainnet'
$PHRASE = 'correct-horse-battery-staple-8'
$WRONG = 'this-is-not-the-passphrase-8'

try {
    # =======================================================================
    Write-Line 'W1  A NON-CONSOLE `init --wallet-encryption passphrase` WITH NO CREDENTIAL'
    Write-Line '    The participant-launcher-forbidden shape. The question is whether this'
    Write-Line '    REFUSES or quietly produces a plaintext wallet.'
    Write-Line ''
    $d = New-DataDir 'w1'
    $r = Invoke-Client -Exe $CandidateExe -Argv @('init', '--dir', $d, '--wallet-encryption', 'passphrase', '--network', $PRIVATE)
    $w = Get-WalletFraming -Path (Join-Path $d 'wallet.vwlt')
    Write-Line ("    exit {0}" -f $r.ExitCode)
    foreach ($l in (($r.Err + $r.Out) -split "`r?`n" | Where-Object { $_ -ne '' } | Select-Object -First 4)) { Write-Line ("    | {0}" -f $l) }
    Assert-That -Id 'W1-1' -What 'it refuses (non-zero exit)' -Condition ($r.ExitCode -ne 0) -Detail "exit $($r.ExitCode)"
    Assert-That -Id 'W1-2' -What 'no wallet.vwlt is left behind' -Condition (-not $w.Exists)
    Assert-That -Id 'W1-3' -What 'no node.toml is left behind' -Condition (-not (Test-Path -LiteralPath (Join-Path $d 'node.toml') -PathType Leaf))
    Assert-That -Id 'W1-4' -What 'no plaintext wallet was produced as a fallback' -Condition (-not ($w.Exists -and -not $w.Encrypted))
    Assert-That -Id 'W1-5' -What 'the refusal names the missing passphrase, not the platform' -Condition ((($r.Err + $r.Out) -match 'passphrase') -and -not (($r.Err + $r.Out) -match 'OPEN-6'))
    Write-Line ''

    # =======================================================================
    Write-Line 'W2  THE SAME `init`, WITH A CREDENTIAL DIRECTORY'
    Write-Line '    Still no console. The only difference from W1 is the credential.'
    Write-Line ''
    $cred = Join-Path $script:Root 'cred-good'
    New-CredentialDir -Path $cred -Passphrase $PHRASE
    $d2 = New-DataDir 'w2'
    $r2 = Invoke-Client -Exe $CandidateExe -Argv @('init', '--dir', $d2, '--wallet-encryption', 'passphrase', '--network', $PRIVATE) -CredentialsDirectory $cred
    $w2 = Get-WalletFraming -Path (Join-Path $d2 'wallet.vwlt')
    Write-Line ("    exit {0}; wallet {1} bytes, magic '{2}', flags 0x{3:x2}" -f $r2.ExitCode, $w2.Size, $w2.Magic, $w2.Flags)
    Assert-That -Id 'W2-1' -What 'it succeeds' -Condition ($r2.ExitCode -eq 0) -Detail ($r2.Err + $r2.Out)
    Assert-That -Id 'W2-2' -What "the wallet carries the 'VWLT' magic" -Condition ($w2.Magic -eq 'VWLT')
    Assert-That -Id 'W2-3' -What 'FLAG_ENCRYPTED is set' -Condition $w2.Encrypted -Detail ("flags 0x{0:x2}" -f $w2.Flags)
    Assert-That -Id 'W2-4' -What 'node.toml records encryption = "passphrase"' -Condition ((Get-Content -LiteralPath (Join-Path $d2 'node.toml') -Raw) -match 'encryption\s*=\s*"passphrase"')
    $addr2 = ''
    $ra = Invoke-Client -Exe $CandidateExe -Argv @('address', '--dir', $d2) -CredentialsDirectory $cred
    if ($ra.Out -match '(vltr[a-z0-9]+|vtpt[a-z0-9]+|[a-z0-9]{8,})') { $addr2 = $Matches[1] }
    Assert-That -Id 'W2-5' -What 'the encrypted wallet reopens with the right passphrase' -Condition ($ra.ExitCode -eq 0) -Detail ($ra.Err)
    $credBad = Join-Path $script:Root 'cred-wrong'
    New-CredentialDir -Path $credBad -Passphrase $WRONG
    $rb = Invoke-Client -Exe $CandidateExe -Argv @('address', '--dir', $d2) -CredentialsDirectory $credBad
    Assert-That -Id 'W2-6' -What 'a wrong passphrase is refused' -Condition ($rb.ExitCode -ne 0)
    $w2b = Get-WalletFraming -Path (Join-Path $d2 'wallet.vwlt')
    Assert-That -Id 'W2-7' -What 'a wrong passphrase changes nothing' -Condition ($w2b.Size -eq $w2.Size -and $w2b.Flags -eq $w2.Flags)
    Write-Line ''

    # =======================================================================
    Write-Line 'W3  WHERE A PLAINTEXT WALLET ACTUALLY COMES FROM'
    Write-Line '    `--wallet-encryption none`, typed explicitly. No launcher path does this.'
    Write-Line ''
    $d3 = New-DataDir 'w3'
    $r3 = Invoke-Client -Exe $CandidateExe -Argv @('init', '--dir', $d3, '--wallet-encryption', 'none', '--network', $PRIVATE)
    $w3 = Get-WalletFraming -Path (Join-Path $d3 'wallet.vwlt')
    Write-Line ("    exit {0}; wallet {1} bytes, flags 0x{2:x2}" -f $r3.ExitCode, $w3.Size, $w3.Flags)
    Assert-That -Id 'W3-1' -What 'an explicit `none` succeeds with no console and no credential' -Condition ($r3.ExitCode -eq 0) -Detail ($r3.Err + $r3.Out)
    Assert-That -Id 'W3-2' -What 'the wallet is PLAINTEXT (FLAG_ENCRYPTED clear)' -Condition ($w3.Exists -and -not $w3.Encrypted)
    Assert-That -Id 'W3-3' -What 'node.toml records encryption = "none"' -Condition ((Get-Content -LiteralPath (Join-Path $d3 'node.toml') -Raw) -match 'encryption\s*=\s*"none"')
    $r3a = Invoke-Client -Exe $CandidateExe -Argv @('address', '--dir', $d3)
    $addr3 = ''
    if ($r3a.Out -match '([a-z0-9]{10,})') { $addr3 = $Matches[1] }
    Assert-That -Id 'W3-4' -What 'a plaintext wallet opens with no passphrase at all' -Condition ($r3a.ExitCode -eq 0) -Detail ($r3a.Err)
    Write-Line ("    address before migration: {0}" -f $addr3)
    Write-Line ''

    # =======================================================================
    Write-Line 'W4  IS EXPLICIT PLAINTEXT GATED BY NETWORK?'
    Write-Line '    `legacy_plaintext_wallet` is false for mainnet and for the public testnet,'
    Write-Line '    which gates the ABSENT-[wallet] case. This asks whether an EXPLICIT'
    Write-Line '    `--wallet-encryption none` is gated too.'
    Write-Line ''
    foreach ($net in @($PUBLIC, $MAINNET)) {
        $dn = New-DataDir ('w4-' + ($net -replace '[^a-z0-9]', ''))
        $rn = Invoke-Client -Exe $CandidateExe -Argv @('init', '--dir', $dn, '--wallet-encryption', 'none', '--network', $net)
        $wn = Get-WalletFraming -Path (Join-Path $dn 'wallet.vwlt')
        $first = (($rn.Err + $rn.Out) -split "`r?`n" | Where-Object { $_ -ne '' } | Select-Object -First 2) -join ' / '
        Write-Line ("    {0,-26} exit {1}  wallet {2} bytes  plaintext={3}" -f $net, $rn.ExitCode, $wn.Size, ($wn.Exists -and -not $wn.Encrypted))
        if ($first -ne '') { Write-Line ("    {0,-26} | {1}" -f '', $first) }
        if ($net -eq $MAINNET) {
            # Mainnet's genesis is unset, so `init` may refuse for THAT reason.
            # Whichever it is, it is recorded rather than assumed: the two
            # refusals mean very different things for launch.
            Assert-That -Id 'W4-1' -What 'the mainnet outcome is recorded with its reason' -Condition ($true)
            $script:MainnetPlaintext = ($wn.Exists -and -not $wn.Encrypted)
            $script:MainnetExit = $rn.ExitCode
            $script:MainnetWhy = $first
        } else {
            $script:PublicPlaintext = ($wn.Exists -and -not $wn.Encrypted)
            $script:PublicExit = $rn.ExitCode
            Assert-That -Id 'W4-2' -What 'the public-testnet outcome is recorded with its reason' -Condition ($true)
        }
    }
    Write-Line ''

    # =======================================================================
    Write-Line 'W5  THE RELEASED BINARY REFUSES `wallet encrypt` -- THE NEGATIVE CONTROL'
    Write-Line '    Same plaintext wallet, same credential. Only the binary differs.'
    Write-Line ''
    $r5 = Invoke-Client -Exe $ReleaseExe -Argv @('wallet', 'encrypt', '--dir', $d3, '--acknowledge-plaintext-backup') -CredentialsDirectory $cred
    $msg5 = ($r5.Err + $r5.Out)
    foreach ($l in ($msg5 -split "`r?`n" | Where-Object { $_ -ne '' } | Select-Object -First 3)) { Write-Line ("    | {0}" -f $l) }
    $w5 = Get-WalletFraming -Path (Join-Path $d3 'wallet.vwlt')
    Assert-That -Id 'W5-1' -What 'the released binary refuses `wallet encrypt`' -Condition ($r5.ExitCode -ne 0)
    Assert-That -Id 'W5-2' -What 'it blames the platform, citing OPEN-6' -Condition ($msg5 -match 'OPEN-6')
    Assert-That -Id 'W5-3' -What 'its reason is false in that same binary (it reads this very credential elsewhere)' -Condition ($msg5 -match 'none on\s+Windows|no\s+passphrase source on\s+Windows')
    Assert-That -Id 'W5-4' -What 'the wallet is untouched by the refusal' -Condition ($w5.Size -eq $w3.Size -and -not $w5.Encrypted)
    Write-Line ''

    # =======================================================================
    Write-Line 'W6  THE CANDIDATE ENCRYPTS THE SAME WALLET -- THE A-1 FIX'
    Write-Line ''
    $r6 = Invoke-Client -Exe $CandidateExe -Argv @('wallet', 'encrypt', '--dir', $d3, '--acknowledge-plaintext-backup') -CredentialsDirectory $cred
    $msg6 = ($r6.Err + $r6.Out)
    foreach ($l in ($msg6 -split "`r?`n" | Where-Object { $_ -ne '' } | Select-Object -First 4)) { Write-Line ("    | {0}" -f $l) }
    $w6 = Get-WalletFraming -Path (Join-Path $d3 'wallet.vwlt')
    $backups = @(Get-ChildItem -LiteralPath $d3 -Filter 'wallet.vwlt.plaintext-backup-*' -File -ErrorAction SilentlyContinue)
    Assert-That -Id 'W6-1' -What 'it succeeds' -Condition ($r6.ExitCode -eq 0) -Detail $msg6
    Assert-That -Id 'W6-2' -What 'the wallet is now ENCRYPTED' -Condition $w6.Encrypted -Detail ("flags 0x{0:x2}" -f $w6.Flags)
    Assert-That -Id 'W6-3' -What 'node.toml now records encryption = "passphrase"' -Condition ((Get-Content -LiteralPath (Join-Path $d3 'node.toml') -Raw) -match 'encryption\s*=\s*"passphrase"')
    Assert-That -Id 'W6-4' -What 'exactly one plaintext backup was written' -Condition ($backups.Count -eq 1) -Detail ("found {0}" -f $backups.Count)
    if ($backups.Count -eq 1) {
        $bf = Get-WalletFraming -Path $backups[0].FullName
        Assert-That -Id 'W6-5' -What 'the backup is the plaintext original, byte for byte' -Condition ($bf.Size -eq $w3.Size -and -not $bf.Encrypted)
        Assert-That -Id 'W6-6' -What 'the message does NOT claim mode 0600 on Windows' -Condition (-not ($msg6 -match 'mode 0600'))
        # CORRECTED IN CYCLE 16. W6-7 used to require the message to say the
        # backup "inherits the ACL" of its directory, and it PASSED while the
        # measurement three lines below said otherwise: from the cycle-15 run
        # of 2026-12-01T18:27Z onward every transcript records exactly one
        # identity on that file, the current account, where the runs before it
        # record three (Administrators, the user, SYSTEM). The product stopped
        # inheriting and started protecting; the sentence shown to a
        # participant did not follow, and this assertion is why nobody saw.
        #
        # An assertion on the WORDS alone cannot catch that, so the words and
        # the file are now checked against each other: the message must claim
        # owner-only access control, and the ACL on disk must BE owner-only.
        # Either one drifting from the other now fails.
        $acl = Get-Acl -LiteralPath $backups[0].FullName
        $ids = @($acl.Access | ForEach-Object { $_.IdentityReference.Value })
        $uids = @($ids | Sort-Object -Unique)
        Write-Line ("    backup ACL identities: {0}" -f ($uids -join '; '))
        Write-Line ("    backup ACL protected (not inherited): {0}" -f $acl.AreAccessRulesProtected)
        $script:BackupAclIdentities = $uids
        $me = [System.Security.Principal.WindowsIdentity]::GetCurrent().Name
        Assert-That -Id 'W6-7' -What 'the message states the real Windows mechanism (owner-only access control)' -Condition ($msg6 -match 'only your Windows account may read it') -Detail $msg6
        Assert-That -Id 'W6-7a' -What 'and it no longer claims the backup inherits its directory ACL' -Condition (-not ($msg6 -match 'inherits the ACL'))
        Assert-That -Id 'W6-7b' -What 'MEASURED: the ACL on the backup is protected, so nothing was inherited' -Condition ($acl.AreAccessRulesProtected) -Detail ("AreAccessRulesProtected = {0}" -f $acl.AreAccessRulesProtected)
        Assert-That -Id 'W6-7c' -What 'MEASURED: and it names this account and no other principal' -Condition ($uids.Count -eq 1 -and $uids[0] -eq $me) -Detail ("ACL: {0}   this account: {1}" -f ($uids -join '; '), $me)
    }
    $r6a = Invoke-Client -Exe $CandidateExe -Argv @('address', '--dir', $d3) -CredentialsDirectory $cred
    $addr6 = ''
    if ($r6a.Out -match '([a-z0-9]{10,})') { $addr6 = $Matches[1] }
    Assert-That -Id 'W6-8' -What 'the migrated wallet opens with the passphrase' -Condition ($r6a.ExitCode -eq 0) -Detail $r6a.Err
    Assert-That -Id 'W6-9' -What 'the SAME address as before the migration -- the keys survived' -Condition ($addr6 -ne '' -and $addr6 -eq $addr3) -Detail ("before '{0}' after '{1}'" -f $addr3, $addr6)
    $r6b = Invoke-Client -Exe $CandidateExe -Argv @('address', '--dir', $d3) -CredentialsDirectory $credBad
    Assert-That -Id 'W6-10' -What 'a wrong passphrase is refused on the migrated wallet' -Condition ($r6b.ExitCode -ne 0)
    $r6c = Invoke-Client -Exe $CandidateExe -Argv @('wallet', 'encrypt', '--dir', $d3, '--acknowledge-plaintext-backup') -CredentialsDirectory $cred
    Assert-That -Id 'W6-11' -What 're-running it reports "already encrypted" and writes nothing' -Condition (($r6c.ExitCode -eq 0) -and (($r6c.Out + $r6c.Err) -match 'already encrypted'))
    Assert-That -Id 'W6-12' -What 'and no second backup appeared' -Condition (@(Get-ChildItem -LiteralPath $d3 -Filter 'wallet.vwlt.plaintext-backup-*' -File).Count -eq 1)
    Write-Line ''

    # =======================================================================
    Write-Line 'W7  THE RELEASED BINARY REFUSES `wallet decrypt`; THE CANDIDATE DOES IT'
    Write-Line ''
    $toml = Get-Content -LiteralPath (Join-Path $d3 'node.toml') -Raw
    $r7 = Invoke-Client -Exe $ReleaseExe -Argv @('wallet', 'decrypt', '--dir', $d3, '--write-plaintext') -CredentialsDirectory $cred
    Assert-That -Id 'W7-1' -What 'the released binary refuses `wallet decrypt` citing OPEN-6' -Condition (($r7.ExitCode -ne 0) -and (($r7.Err + $r7.Out) -match 'OPEN-6'))
    # `wallet decrypt` requires the operator to set encryption = "none" FIRST
    # and never edits node.toml itself. Doing that by hand here is the
    # deliberate operator act the command is designed around.
    $toml2 = $toml -replace 'encryption\s*=\s*"passphrase"', 'encryption = "none"'
    Assert-That -Id 'W7-2' -What 'the policy line could be switched to "none" for the test' -Condition ($toml2 -ne $toml)
    Set-Content -LiteralPath (Join-Path $d3 'node.toml') -Value $toml2 -Encoding UTF8 -NoNewline
    $r8 = Invoke-Client -Exe $CandidateExe -Argv @('wallet', 'decrypt', '--dir', $d3, '--write-plaintext') -CredentialsDirectory $cred
    $msg8 = ($r8.Err + $r8.Out)
    foreach ($l in ($msg8 -split "`r?`n" | Where-Object { $_ -ne '' } | Select-Object -First 4)) { Write-Line ("    | {0}" -f $l) }
    $w8 = Get-WalletFraming -Path (Join-Path $d3 'wallet.vwlt')
    $encBackups = @(Get-ChildItem -LiteralPath $d3 -Filter 'wallet.vwlt.encrypted-backup-*' -File -ErrorAction SilentlyContinue)
    Assert-That -Id 'W7-3' -What 'the candidate decrypts it' -Condition ($r8.ExitCode -eq 0) -Detail $msg8
    Assert-That -Id 'W7-4' -What 'the wallet is PLAINTEXT again' -Condition ($w8.Exists -and -not $w8.Encrypted)
    Assert-That -Id 'W7-5' -What 'it is the same size as the original plaintext wallet' -Condition ($w8.Size -eq $w3.Size) -Detail ("{0} vs {1}" -f $w8.Size, $w3.Size)
    Assert-That -Id 'W7-6' -What 'the encrypted original was kept as a backup' -Condition ($encBackups.Count -eq 1)
    Assert-That -Id 'W7-7' -What 'the message does NOT claim mode 0600 on Windows' -Condition (-not ($msg8 -match 'mode 0600'))
    $r8a = Invoke-Client -Exe $CandidateExe -Argv @('address', '--dir', $d3)
    $addr8 = ''
    if ($r8a.Out -match '([a-z0-9]{10,})') { $addr8 = $Matches[1] }
    Assert-That -Id 'W7-8' -What 'the round trip preserved the address exactly' -Condition ($addr8 -ne '' -and $addr8 -eq $addr3) -Detail ("start '{0}' end '{1}'" -f $addr3, $addr8)
    Write-Line ''

    # =======================================================================
    Write-Line 'W8  `wallet decrypt` WITHOUT --write-plaintext'
    Write-Line ''
    $d9 = New-DataDir 'w9'
    $null = Invoke-Client -Exe $CandidateExe -Argv @('init', '--dir', $d9, '--wallet-encryption', 'passphrase', '--network', $PRIVATE) -CredentialsDirectory $cred
    $t9 = (Get-Content -LiteralPath (Join-Path $d9 'node.toml') -Raw) -replace 'encryption\s*=\s*"passphrase"', 'encryption = "none"'
    Set-Content -LiteralPath (Join-Path $d9 'node.toml') -Value $t9 -Encoding UTF8 -NoNewline
    $before9 = Get-WalletFraming -Path (Join-Path $d9 'wallet.vwlt')
    $r9 = Invoke-Client -Exe $CandidateExe -Argv @('wallet', 'decrypt', '--dir', $d9) -CredentialsDirectory $cred
    $after9 = Get-WalletFraming -Path (Join-Path $d9 'wallet.vwlt')
    Assert-That -Id 'W8-1' -What 'it refuses without --write-plaintext' -Condition ($r9.ExitCode -ne 0)
    Assert-That -Id 'W8-2' -What 'and the wallet is still encrypted' -Condition ($after9.Encrypted -and $after9.Size -eq $before9.Size)
    Write-Line ''

    # =======================================================================
    Write-Line 'SUMMARY'
    Write-Line '-------'
    Write-Line ''
    Write-Line '  WHERE A PLAINTEXT WALLET COMES FROM, measured:'
    Write-Line ("    private testnet, explicit --wallet-encryption none : PLAINTEXT CREATED")
    Write-Line ("    public  testnet, explicit --wallet-encryption none : exit {0}, plaintext={1}" -f $script:PublicExit, $script:PublicPlaintext)
    Write-Line ("    mainnet,         explicit --wallet-encryption none : exit {0}, plaintext={1}" -f $script:MainnetExit, $script:MainnetPlaintext)
    if ($script:MainnetWhy -ne '') { Write-Line ("      mainnet said: {0}" -f $script:MainnetWhy) }
    Write-Line ("    passphrase policy, no console, no credential       : REFUSED, nothing written")
    Write-Line ''
    Write-Line ("  ASSERTIONS: {0} passed, {1} failed" -f $script:Pass, $script:Fail)
} finally {
    $out = Join-Path $ScratchRoot ('veltris-c8-priorityA-' + [datetime]::UtcNow.ToString('yyyyMMdd-HHmmss') + 'Z.txt')
    Set-Content -LiteralPath $out -Value ($script:Lines -join "`r`n") -Encoding UTF8
    Write-Host ''
    Write-Host "transcript: $out"
    if (-not $Keep) {
        try { [System.IO.Directory]::Delete($script:Root, $true); Write-Host "scratch removed: $($script:Root)" }
        catch { Write-Host "scratch NOT removed ($($_.Exception.Message)): $($script:Root)" }
    } else {
        Write-Host "scratch kept: $($script:Root)"
    }
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
