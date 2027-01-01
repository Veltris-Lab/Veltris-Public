# Install a Veltris node on Windows.
#
# Creates a data directory, generates a wallet and key, applies a configuration
# profile, and validates the result. Idempotent: re-running it on an installed
# node re-applies the profile and re-validates, and never touches the chain or
# the wallet.
#
# Requires no elevation. Registering a service and opening the firewall are
# separate, deliberate steps -- see service-node.ps1 and firewall-node.ps1.
#
# Examples:
#   .\install-node.ps1 -Dir C:\veltris\node -WalletEncryption none
#   .\install-node.ps1 -Dir C:\veltris\seed -WalletEncryption none -ConfigProfile seed -Peers "203.0.113.4:28444","203.0.113.5:28444"
#
# -WalletEncryption none|passphrase is how the wallet is stored, and a new
# installation needs it: there is no default. `none` is a plaintext wallet.
# `passphrase` encrypts it, and needs a passphrase source this release does not
# have on Windows (OPEN-6), so a new install that asks for it stops before
# anything is created. It is a policy only and never takes a passphrase.
# On an existing installation
# it may be left out; if given, it must match node.toml, and installing never
# changes an existing wallet policy (M-13 OPEN-2).
#
# The parameter is -ConfigProfile rather than -Profile because $Profile is an
# automatic variable in PowerShell, and a parameter that shadows one is a trap
# for whoever reads the script next.

[CmdletBinding()]
param(
    # Where the node's data directory goes. Created if it does not exist.
    [Parameter(Mandatory = $true)][string] $Dir,

    # Which configuration profile to apply.
    [ValidateSet('community', 'seed', 'miner')][string] $ConfigProfile = 'community',

    # Peer addresses, host:port. At least two, from different operators.
    [string[]] $Peers = @(),

    # Where veltris-node.exe lives. Defaults to the directory holding this
    # script, then to PATH.
    [string] $BinDir = '',

    # Keep an existing node.toml instead of replacing it with the profile.
    [switch] $KeepConfig,

    # How the wallet is stored: required for a new installation, no default.
    # A policy only -- never a passphrase.
    [ValidateSet('none', 'passphrase')][string] $WalletEncryption,

    # Apply FILE instead of the named profile, e.g.
    # ..\..\public-testnet\node.community.toml.
    #
    # install-node.sh has had --config since it was written; this script did
    # not, so the only configurations a Windows participant could apply were
    # deploy/testnet/config/node.<community|seed|miner>.toml -- all three of
    # which name veltris-private-testnet-1. There was no way to apply a
    # public-testnet configuration at all, which is the network this build runs
    # by default. Same parameter, same meaning, same precedence as the shell
    # installer's.
    [string] $Config
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Resolve-NodeBinary {
    param([string] $BinDir)
    $candidates = @()
    if ($BinDir) { $candidates += (Join-Path $BinDir 'veltris-node.exe') }
    $candidates += (Join-Path $PSScriptRoot 'veltris-node.exe')
    $candidates += (Join-Path (Split-Path $PSScriptRoot -Parent) 'veltris-node.exe')
    # Two and three levels up as well, because the release bundle puts the
    # binaries at its root and these scripts under deploy/testnet/windows.
    # Without this an operator who unpacked the bundle and ran the obvious
    # command would be told the binary does not exist while it sits three
    # directories above the script.
    $up2 = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
    if ($up2) {
        $candidates += (Join-Path $up2 'veltris-node.exe')
        $up3 = Split-Path $up2 -Parent
        if ($up3) { $candidates += (Join-Path $up3 'veltris-node.exe') }
    }
    foreach ($c in $candidates) {
        if (Test-Path $c) { return (Resolve-Path $c).Path }
    }
    $onPath = Get-Command veltris-node -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    throw "veltris-node.exe not found. Pass -BinDir, or put it on PATH."
}

# UTF-8 without a BOM, LF line endings. Out-File -Encoding utf8 writes a BOM and
# CRLF on Windows PowerShell; a BOM in a TOML file is read as part of the first
# key name, and the loader refuses it. This is not hypothetical -- the same
# mistake shipped a broken SHA256SUMS.txt in Phase 125.
function Write-Utf8Lf {
    param([string] $Path, [string] $Text)
    $normalized = $Text -replace "`r`n", "`n"
    [System.IO.File]::WriteAllText($Path, $normalized, (New-Object System.Text.UTF8Encoding($false)))
}

# A new installation's wallet policy is explicit (M-13 OPEN-2), and these
# refusals come before anything is created: no directory, no node.toml, no
# wallet.
if (-not (Test-Path (Join-Path $Dir 'node.toml'))) {
    if (-not $WalletEncryption) {
        throw "a new installation needs -WalletEncryption none|passphrase: how the wallet is stored. There is no default."
    }
    if ($WalletEncryption -eq 'passphrase') {
        throw "-WalletEncryption passphrase: an encrypted wallet needs a passphrase source, and this release has none on Windows (OPEN-6: no Windows service credential yet). Nothing was installed; no plaintext wallet was created in its place."
    }
}

$node = Resolve-NodeBinary -BinDir $BinDir
$version = (& $node version | Select-Object -First 1)
Write-Host "veltris-node $version"
Write-Host "binary    $node"

if (-not (Test-Path $Dir)) {
    New-Item -ItemType Directory -Force -Path $Dir | Out-Null
}
$Dir = (Resolve-Path $Dir).Path
Write-Host "directory $Dir"

# `init` is safe to re-run: it reports what is already there and changes
# nothing. It is what creates the wallet and the key.
$initArgs = @('init', '--dir', $Dir)
if ($WalletEncryption) { $initArgs += @('--wallet-encryption', $WalletEncryption) }
$initOut = & $node @initArgs
if ($LASTEXITCODE -ne 0) { throw "veltris-node init failed with exit code $LASTEXITCODE" }
$initOut | ForEach-Object { Write-Host "  $_" }
# Whether this directory already existed. A fresh directory's node.toml is the
# generated default and worth nothing as a backup -- keeping one just litters
# every new install with a .bak nobody will ever read.
$wasExisting = -not (($initOut | Select-Object -First 1) -match '^initialized')

$configPath = Join-Path $Dir 'node.toml'

if ($KeepConfig) {
    Write-Host "config    kept (-KeepConfig)"
}
else {
    $profileName = $ConfigProfile
    $profilePath = Join-Path (Join-Path (Split-Path $PSScriptRoot -Parent) 'config') "node.$ConfigProfile.toml"
    if ($Config) {
        $profilePath = $Config
        $profileName = "custom: $Config"
    }
    if (-not (Test-Path $profilePath)) { throw "profile not found: $profilePath" }

    $text = [System.IO.File]::ReadAllText($profilePath)

    # data_dir is the only host-specific field in a profile. TOML escaping:
    # backslashes in a basic string are escape sequences, so a Windows path must
    # have them doubled or the loader reads C:\veltris\node as a tab.
    $escaped = $Dir -replace '\\', '\\'
    $text = $text -replace '(?m)^data_dir = .*$', "data_dir = `"$escaped`""

    if ($Peers.Count -gt 0) {
        $list = ($Peers | ForEach-Object { '"' + $_ + '"' }) -join ', '
        $text = $text -replace '(?m)^peers = .*$', "peers = [$list]"
    }

    # The wallet policy is not a profile setting: it was chosen at init, or is
    # deliberately absent in a directory that predates it. Carried over as it
    # is; never added, never changed (M-13 OPEN-2).
    if (Test-Path $configPath) {
        $current = [System.IO.File]::ReadAllText($configPath) -replace "`r`n", "`n"
        $wallet = [regex]::Match($current, '(?ms)^\[wallet\][^\n]*\n.*?(?=^\[|\z)')
        if ($wallet.Success) {
            $text = ($text -replace "`r`n", "`n").TrimEnd("`n") + "`n`n" + $wallet.Value.TrimEnd("`n") + "`n"
        }
    }

    # The existing config is kept as a timestamped backup rather than
    # overwritten. An operator who ran this against the wrong directory should
    # be able to get their settings back.
    if ($wasExisting -and (Test-Path $configPath)) {
        # The timestamp is for a person reading the directory later; it is not
        # what makes the name unique. It has one-second resolution, so two
        # installs inside the same second produced the same filename and
        # Copy-Item overwrote the earlier backup without a word -- losing
        # exactly the configuration the backup exists to protect. Found by the
        # milestone-7 exit-criteria evaluation and recorded as D-1.
        #
        # Suffixing until the name is free keeps the timestamp readable and
        # makes overwriting impossible, without depending on the clock.
        $stamp = Get-Date -Format 'yyyyMMddHHmmss'
        $backup = "$configPath.$stamp.bak"
        $seq = 2
        while (Test-Path $backup) {
            $backup = "$configPath.$stamp-$seq.bak"
            $seq++
        }
        Copy-Item $configPath $backup
        Write-Host "backup    $backup"
    }
    Write-Utf8Lf -Path $configPath -Text $text
    Write-Host "config    $configPath (profile: $profileName)"
}

# The install is not finished because files exist. It is finished when the node
# says the configuration is one it can run.
Write-Host ""
& $node check --dir $Dir
if ($LASTEXITCODE -ne 0) {
    throw "the installed configuration is not valid -- see the error above. Nothing was started."
}

Write-Host ""
Write-Host "Installed. Next:"
Write-Host "  1. Add peers to $configPath if you did not pass -Peers."
if ($ConfigProfile -eq 'seed') {
    Write-Host "  2. .\firewall-node.ps1 -Action Allow      (Administrator; opens 28444/28445)"
    Write-Host "  3. .\service-node.ps1  -Action Install -Dir $Dir"
}
else {
    Write-Host "  2. .\service-node.ps1 -Action Install -Dir $Dir"
}
Write-Host "  Or run it in the foreground: $node start --dir $Dir"
