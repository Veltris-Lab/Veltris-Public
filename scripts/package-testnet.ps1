<#
.SYNOPSIS
    Assemble a public-testnet release bundle: binaries, docs, config template,
    checksums, and a manifest.

.DESCRIPTION
    Produces a directory that can be zipped and handed to someone who has never
    seen Veltris. The test of this bundle is that a new operator can join the
    testnet from it without opening the source tree.

    It does not build. Run scripts/build-release.ps1 first, so that what gets
    packaged is the reproducible binary whose checksum was already recorded.

.PARAMETER OutDir
    Where the bundle goes. Defaults to dist/veltris-testnet-<version>.

.PARAMETER Force
    Overwrite an existing bundle directory.

.EXAMPLE
    ./scripts/build-release.ps1
    ./scripts/package-testnet.ps1
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [switch]$Force
)

$ErrorActionPreference = 'Stop'

# PowerShell 5.1's `Out-File -Encoding utf8` writes a byte-order mark. A BOM in
# SHA256SUMS.txt breaks `sha256sum -c`, and a BOM in manifest.json breaks strict
# JSON parsers -- both of which are exactly the tools a recipient reaches for.
# Write UTF-8 without one.
function Write-Utf8 {
    param([string]$Path, [string]$Text)
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

# The version comes from Cargo.toml, so the bundle can never claim a version the
# binaries do not have.
$cargoToml = Get-Content (Join-Path $root 'Cargo.toml') -Raw
if ($cargoToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') {
    throw 'could not read version from Cargo.toml'
}
$version = $Matches[1]

if (-not $OutDir) { $OutDir = Join-Path $root "dist/veltris-testnet-$version" }

if (Test-Path $OutDir) {
    if (-not $Force) { throw "$OutDir already exists; pass -Force to replace it" }
    Remove-Item -Recurse -Force $OutDir
}

Write-Host "veltris - public testnet bundle"
Write-Host "version    $version"
Write-Host "out        $OutDir"

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $OutDir 'docs') | Out-Null
# Everything below derives paths inside the bundle from $OutDir, so it must
# be absolute: a relative -OutDir (the release workflow passes one) put a
# wrong prefix on every SHA256SUMS.txt entry and every link-check path.
$OutDir = (Resolve-Path $OutDir).Path

# ---- binaries -------------------------------------------------------------
$binaries = @('veltris-node.exe', 'veltris-ops.exe', 'veltris-faucet.exe')
foreach ($b in $binaries) {
    $src = Join-Path $root "target/release/$b"
    if (-not (Test-Path $src)) {
        throw "$b is not built. Run ./scripts/build-release.ps1 first."
    }
    Copy-Item $src (Join-Path $OutDir $b)
}

# ---- documentation --------------------------------------------------------
# Only what a miner or operator of the public testnet needs, chosen document by
# document (public mining release, Batch B). Planning records, phase reports and
# private operational evidence stay in the source tree; the Linux packager
# rewrites a link to any of them into a link to the public source repository,
# and refuses a link to a file the public snapshot excludes
# (scripts/public-snapshot.exclude).
#
# Paths are preserved rather than flattened. Every one of these documents links
# to the others by repo-relative path; flattening them into one directory turned
# `../release/Reproducible-Builds.md` into a dead link in the shipped bundle,
# which is the one place a dead link cannot be fixed by the reader.
$docs = @(
    'docs/testnet/Mine-VLTR.md',
    'docs/testnet/Public-Testnet-Guide.md',
    'docs/testnet/Node-Operator-Guide.md',
    'docs/testnet/Deployment-Guide.md',
    'docs/testnet/CLI-Reference.md',
    'docs/testnet/Troubleshooting.md',
    'docs/testnet/Runbooks.md',
    'docs/release/Public-Testnet-Quickstart.md',
    'docs/release/Verifying-Downloads.md',
    'docs/release/Public-Testnet-Seed-Deployment.md',
    'docs/release/Seed-Host-Checklist.md',
    'docs/testnet/Static-Bootstrap-Policy.md',
    'docs/testnet/Peer-Discovery-Design.md',
    'docs/testnet/Multi-Host-Validation.md',
    'docs/release/M3B-Linux-Validation-Report.md',
    'docs/release/Release-Authentication.md',
    'docs/release/Reproducible-Builds.md',
    'docs/Fair-Launch-Policy.md',
    'docs/Mainnet-Criteria.md',
    'KNOWN-LIMITATIONS.md',
    'SECURITY.md',
    'LICENSE'
)
foreach ($d in $docs) {
    $src = Join-Path $root $d
    if (Test-Path $src) {
        $dest = Join-Path $OutDir $d
        New-Item -ItemType Directory -Force -Path (Split-Path $dest -Parent) | Out-Null
        Copy-Item $src $dest
    }
    else {
        Write-Warning "missing from the bundle: $d"
    }
}

# ---- deployment artifacts -------------------------------------------------
# Shipped with their directory structure intact, because the scripts locate each
# other and the shared config profiles by relative path: install-node.ps1 reads
# ../config/node.<profile>.toml, and upgrade-node.ps1 calls verify-deployment.ps1
# beside it. Flattening them would break both, quietly.
$deploySrc = Join-Path $root 'deploy/testnet'
if (Test-Path $deploySrc) {
    $deployDest = Join-Path $OutDir 'deploy/testnet'
    Copy-Item $deploySrc $deployDest -Recurse
    Write-Host "deploy     $(@(Get-ChildItem $deployDest -Recurse -File).Count) file(s)"
    # Linux files ship with LF endings whatever the checkout: a Windows checkout
    # can hold them as CRLF, and a CRLF shell script fails on Linux.
    foreach ($lf in (Get-ChildItem (Join-Path $deployDest "linux") -File -ErrorAction SilentlyContinue)) {
        $text = [System.IO.File]::ReadAllText($lf.FullName)
        [System.IO.File]::WriteAllText($lf.FullName, $text.Replace("`r`n", "`n"), (New-Object System.Text.UTF8Encoding($false)))
    }
}
else {
    Write-Warning "missing from the bundle: deploy/testnet"
}

# The public-testnet seed configurations (drafts until launch), read by the
# Linux installer through --config.
$publicSrc = Join-Path $root "deploy/public-testnet"
if (Test-Path $publicSrc) {
    Copy-Item $publicSrc (Join-Path $OutDir "deploy/public-testnet") -Recurse
}

# ---- link check -----------------------------------------------------------
# Resolve every relative link in the bundle. The operator path -- docs/testnet
# and docs/release -- must be closed for reading: a new operator following it has
# no source tree to fall back on, so a document there that links to a document
# not in the bundle fails the build.
#
# Two kinds of dangling link are reported but not fatal. Files carried along for
# reference (SECURITY.md and the like) reach into the repository's governance
# documents by design. And documents that point at repository *source* by path --
# `scripts/build-release.ps1`, for instance -- are correct in the repository,
# where they are also read; rewriting them to satisfy the bundle would break them
# in the place they matter more.
$broken = @()
foreach ($f in (Get-ChildItem -Path $OutDir -Recurse -File -Filter '*.md')) {
    $rel = $f.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
    foreach ($m in ([regex]'\]\(([^)]+)\)').Matches((Get-Content $f.FullName -Raw))) {
        $target = $m.Groups[1].Value
        # Skip absolute URLs and same-document anchors; strip any trailing anchor.
        if ($target -match '^[a-z][a-z0-9+.-]*:' -or $target.StartsWith('#')) { continue }
        $target = ($target -split '#')[0]
        if (-not $target) { continue }
        $resolved = Join-Path (Split-Path $f.FullName -Parent) $target
        if (-not (Test-Path $resolved)) {
            # deploy/ is on the operator path too: it is read by the same person,
            # from the same bundle, with the same absence of a source tree.
            $onOperatorPath = $rel -like 'docs/testnet/*' -or $rel -like 'docs/release/*' `
                -or $rel -like 'docs/performance/*' -or $rel -like 'deploy/*'
            $fatal = $onOperatorPath -and $target.EndsWith('.md')
            $broken += [pscustomobject]@{ From = $rel; Target = $target; Fatal = $fatal }
        }
    }
}
foreach ($b in $broken) {
    if ($b.Fatal) { Write-Host "  BROKEN  $($b.From) -> $($b.Target)" }
    else { Write-Warning "outside the bundle: $($b.From) -> $($b.Target)" }
}
$fatalCount = @($broken | Where-Object { $_.Fatal }).Count
if ($fatalCount -gt 0) {
    throw "$fatalCount dead link(s) on the operator path; the bundle is not shippable"
}

# ---- configuration template ----------------------------------------------
# Generated by the node itself rather than written by hand here, so the template
# can never drift from what the binary actually accepts.
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("veltris-tmpl-" + [Guid]::NewGuid().ToString('N'))
# The wallet policy is chosen explicitly, never defaulted (M-13 OPEN-2).
& (Join-Path $OutDir 'veltris-node.exe') init --dir $tmp --wallet-encryption none | Out-Null
if ($LASTEXITCODE -ne 0) { throw 'could not generate a configuration template' }
$template = Get-Content (Join-Path $tmp 'node.toml') -Raw
# The generated file carries this machine's data_dir and this machine's freshly
# generated payout address. Neither belongs in a template shipped to strangers.
$template = $template -replace "(?m)^data_dir\s*=.*$", 'data_dir = "veltris-testnet"'
$template = $template -replace "(?m)^payout_address\s*=.*$", 'payout_address = ""'
# A literal here-string: an interpolating one would eat the backticks around the
# command names and expand anything that looked like a variable.
$header = @'
# Veltris public testnet - node.toml template
#
# `veltris-node init` writes this file for you; this copy is here so you can see
# every option before you run anything. Values below are the defaults.
#
# The two you are most likely to change:
#   bind_address  127.0.0.1 accepts nobody from the network. Use 0.0.0.0 to be
#                 reachable, and open the ports on your firewall.
#   peers         at least one, or this node has nobody to synchronize with.
#
# Run `veltris-node check --dir <your-dir>` after editing: it validates the file
# and reports anything questionable without starting the node.

'@
Write-Utf8 (Join-Path $OutDir 'node.toml.template') ($header + $template)
Remove-Item -Recurse -Force $tmp

# THE NETWORK IS READ FROM THE TEMPLATE THE BINARY JUST WROTE, never named here.
# The manifest below used to carry the literal 'veltris-private-testnet-1'
# while this template was generated by `init`. After Decision 1 made the public
# testnet the default, `init` began writing `veltris-public-testnet-1`, so a
# bundle titled "public testnet" shipped a manifest declaring the closed
# development network, two files away from a template that said otherwise. The
# template cannot drift from the binary, by construction; the manifest could,
# and did. So it is derived, and the derivation is checked rather than assumed.
$bundleNetwork = ([regex]::Match($template, '(?m)^\s*network\s*=\s*"([^"]+)"')).Groups[1].Value
if (-not $bundleNetwork) {
    throw "could not read the network from the generated template, so the manifest cannot state one"
}

# ---- checksums ------------------------------------------------------------
$sums = foreach ($f in (Get-ChildItem -Path $OutDir -Recurse -File | Sort-Object FullName)) {
    $rel = $f.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
    "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 -Path $f.FullName).Hash.ToLower(), $rel
}
Write-Utf8 (Join-Path $OutDir 'SHA256SUMS.txt') (($sums -join "`n") + "`n")

# ---- manifest -------------------------------------------------------------
$commit = (& git -C $root rev-parse HEAD 2>$null)
if ($LASTEXITCODE -ne 0 -or -not $commit) { $commit = 'unknown' }
$dirty = (& git -C $root status --porcelain 2>$null)
$manifest = [ordered]@{
    name            = 'veltris-testnet'
    version         = $version
    network         = $bundleNetwork
    commit          = $commit.Trim()
    tree_clean      = [string]::IsNullOrWhiteSpace(($dirty -join ''))
    built_by        = "$((& rustc --version) -join '')"
    built_on        = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    host_os         = [System.Environment]::OSVersion.VersionString
    binaries        = $binaries
    reproducible    = 'see docs/release/Reproducible-Builds.md; requires scripts/build-release.ps1'
}
Write-Utf8 (Join-Path $OutDir 'manifest.json') ($manifest | ConvertTo-Json -Depth 4)

Write-Host ""
Get-ChildItem -Path $OutDir -Recurse -File |
    ForEach-Object { Write-Host ("  " + $_.FullName.Substring($OutDir.Length + 1)) }
Write-Host ""
Write-Host "Bundle ready. Start with docs/testnet/Public-Testnet-Guide.md."




