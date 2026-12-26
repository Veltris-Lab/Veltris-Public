<#
.SYNOPSIS
    Build the Veltris public-testnet binaries reproducibly and checksum them.

.DESCRIPTION
    Two builds of the same commit, on the same toolchain, produce byte-identical
    binaries - but only with the two flags this script sets. Without them the
    absolute path of the source directory ends up inside the binary, so the same
    source built in two places gives two different files and a checksum proves
    nothing.

      --remap-path-prefix   rewrites this checkout's path, CARGO_HOME and
                            RUSTUP_HOME to fixed virtual ones (/veltris,
                            /cargo, /rustup). CARGO_HOME holds every
                            dependency's source, under the builder's profile
                            directory, so without it the binary names the
                            builder's Windows account
      /Brepro               tells the MSVC linker not to stamp a timestamp

    The binaries are then checked by scripts/check-artifact-privacy.ps1; a
    binary that still contains a local path, the account name, the computer
    name, or a commit author's identity fails the build.

    Verified on Windows 11 / rustc 1.97.0: the same commit built at
    C:\Users\<user>\Veltris and at C:\Users\<user>\AppData\Local\Temp\vltr_repro
    produced identical SHA-256 for both binaries.

    See docs/release/Reproducible-Builds.md for what this does and does not
    guarantee.

.PARAMETER OutDir
    Where to write SHA256SUMS.txt. Defaults to target/release.

.PARAMETER IdentityFile
    Extra strings the privacy check must not find (one per line), such as a
    name. Keep the file outside the repository.

.EXAMPLE
    ./scripts/build-release.ps1
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [string]$IdentityFile
)

$ErrorActionPreference = 'Stop'

# PowerShell 5.1's `Out-File -Encoding utf8` writes a byte-order mark, and its
# default line ending is CRLF. Both break `sha256sum -c SHA256SUMS.txt` -- the
# BOM corrupts the first line, and the CR becomes part of every filename, so a
# recipient following the operator guide sees every file fail to open. Write
# UTF-8 with no BOM and LF endings.
function Write-Utf8Lf {
    param([string]$Path, [string[]]$Lines)
    $text = ($Lines -join "`n") + "`n"
    [System.IO.File]::WriteAllText($Path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

# The repository root is this script's parent directory's parent.
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (-not $OutDir) { $OutDir = Join-Path $root 'target/release' }

Write-Host "veltris - reproducible release build"
Write-Host "root       $root"

# THE ONE PLACE THE SHIPPED SET IS NAMED. The cargo arguments and the checksum
# list are both derived from it below.
#
# `veltris` is the launcher: the front end a newcomer runs. It was absent from
# this list while its own header promised it "makes the project usable by
# someone with zero prior knowledge", which meant the one binary written for a
# beginner was the one binary a beginner could not get. The crate declares 26
# binaries; the other 22 are prototype and development tooling and stay
# unshipped.
$shipped = @('veltris-node', 'veltris-ops', 'veltris-faucet', 'veltris')
$binArgs = $shipped | ForEach-Object { '--bin'; $_ }
Write-Host "binaries   $($shipped -join ', ')"

# The toolchain is pinned in rust-toolchain.toml; report what actually ran, so
# the build log records the compiler rather than the intention.
$rustc = (& rustc --version) -join ''
$cargo = (& cargo --version) -join ''
Write-Host "rustc      $rustc"
Write-Host "cargo      $cargo"

# Determinism and privacy flags. Each remap target is a fixed string, not a path
# on this machine -- that is the whole point. Resolved paths, because rustc
# compares prefixes on the paths it was actually given.
function Resolve-Or([string]$Path) {
    if ($Path -and (Test-Path $Path)) { return (Resolve-Path $Path).Path }
    return $Path
}
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
$cargoHome = Resolve-Or $cargoHome
$rustupHome = Resolve-Or $rustupHome
$env:RUSTFLAGS = "--remap-path-prefix=$root=/veltris " +
    "--remap-path-prefix=$cargoHome=/cargo " +
    "--remap-path-prefix=$rustupHome=/rustup -Clink-arg=/Brepro"
# The real paths stay out of the log too: a build log gets pasted into issues.
Write-Host "rustflags  --remap-path-prefix=<checkout>=/veltris --remap-path-prefix=<cargo home>=/cargo --remap-path-prefix=<rustup home>=/rustup -Clink-arg=/Brepro"

# Windows-specific: Norton and friends occasionally hold a lock on a freshly
# written .exe, and revocation checking can stall the crates.io fetch.
$env:CARGO_HTTP_CHECK_REVOKE = 'false'

Push-Location $root
try {
    # `cargo` writes progress and warnings to stderr. Under $ErrorActionPreference
    # = 'Stop', PowerShell 5.1 promotes a native command's stderr to a
    # terminating NativeCommandError as soon as a caller redirects the stream --
    # so `./scripts/build-release.ps1 2>&1 | tee build.log`, which is what anyone
    # logging a release build actually types, failed on a benign nvcc warning.
    # The exit code is the real signal here, and it is checked immediately.
    $prior = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        # The --bin arguments are derived from $shipped, never written out
        # again. They used to be a second hand-written list beside it, and two
        # hand-written lists of the same thing are a drift waiting to happen --
        # the kind that let a bundle manifest name one network while the config
        # beside it named another.
        & cargo build --release --locked @binArgs
    }
    finally {
        $ErrorActionPreference = $prior
    }
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
}
finally {
    Pop-Location
}

# EVERY SHIPPED BINARY MUST EXIST, NOT AT LEAST ONE OF THEM. This filtered the
# list with Test-Path and then threw only when nothing at all survived, so a
# release missing `veltris-ops.exe` -- cargo reporting success while the
# executable landed somewhere else, which is the cycle-19 location fault -- was
# packaged quietly as a two-binary release. The count was the check, and the
# count could not see which one was gone.
$binaries = foreach ($b in $shipped) {
    $path = Join-Path $root "target/release/$b.exe"
    if (-not (Test-Path $path)) {
        throw "cargo reported success but $b.exe is not at $path. Nothing is packaged from an incomplete build."
    }
    $path
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$sumsPath = Join-Path $OutDir 'SHA256SUMS.txt'
$lines = foreach ($b in $binaries) {
    $hash = (Get-FileHash -Algorithm SHA256 -Path $b).Hash.ToLower()
    "{0}  {1}" -f $hash, (Split-Path $b -Leaf)
}
Write-Utf8Lf -Path $sumsPath -Lines $lines

Write-Host ""
Write-Host "checksums  $sumsPath"
$lines | ForEach-Object { Write-Host "  $_" }
Write-Host ""

# A release that names its builder is not published. The check's exit code is
# the verdict; it prints categories, never the matched values.
$scan = Join-Path $root 'scripts/check-artifact-privacy.ps1'
$scanArgs = @{ Artifact = $binaries }
if ($IdentityFile) { $scanArgs.IdentityFile = $IdentityFile }
& $scan @scanArgs
if ($LASTEXITCODE -ne 0) { throw 'the release binaries are not safe to publish (privacy check failed)' }

Write-Host ""
Write-Host "To verify a second build matches, run this script from a different"
Write-Host "checkout of the same commit and compare SHA256SUMS.txt."
