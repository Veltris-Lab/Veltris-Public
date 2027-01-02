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

.PARAMETER SignKey
    Path to the minisign secret key, on the signing media. Passed straight to
    scripts/sign-release.ps1, which hands it to minisign as a path; neither
    script reads the key or its password. Goes with -SignPubKey.

.PARAMETER SignPubKey
    Path to the matching minisign public key. Goes with -SignKey.

.EXAMPLE
    ./scripts/build-release.ps1
    ./scripts/package-testnet.ps1

.EXAMPLE
    ./scripts/package-testnet.ps1 -SignKey E:\keys\veltris.key -SignPubKey .\veltris.pub
#>
[CmdletBinding()]
param(
    [string]$OutDir,
    [switch]$Force,
    [string]$SignKey,
    [string]$SignPubKey,
    # Passed through to the privacy screen, as --identity-file is on the shell
    # side: extra names and paths this bundle must not contain.
    [string]$IdentityFile
)

$ErrorActionPreference = 'Stop'

# SIGNING IS ALL OR NOTHING, as in scripts/package-testnet.sh. One key without
# the other is a request to sign that cannot be honoured, and the worst outcome
# would be to quietly produce an unsigned bundle from a command that asked for a
# signed one. Checked before anything is built or written.
if ($SignKey -or $SignPubKey) {
    if (-not ($SignKey -and $SignPubKey)) {
        throw '-SignKey and -SignPubKey go together; nothing was packaged.'
    }
    if (-not (Get-Command minisign -ErrorAction SilentlyContinue)) {
        throw 'signing was requested but minisign is not on PATH; nothing was packaged.'
    }
}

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

# ---- what may be packaged, decided BEFORE anything is written ---------------
# THE ORDER HERE IS THE POINT. The deployment allowlist used to be validated
# where the deployment files are copied, about 180 lines below -- by which time
# the binaries and every document had already been written. Focused run
# 52815159377 caught that: the refusal was correct and still left 28 files of a
# half-built bundle in the output directory. A packager that refuses should
# leave nothing behind, so the decision is made here and the copying happens
# later.
$deployList = Join-Path $PSScriptRoot 'deployment-files.txt'
if (-not (Test-Path $deployList)) {
    throw "scripts/deployment-files.txt is missing. It is the allowlist for the deployment trees; without it nothing is packaged, because a recursive copy is what it replaced."
}
$deployWanted = @(
    [System.IO.File]::ReadAllLines($deployList) |
        ForEach-Object { $_.Trim() } |
        Where-Object { $_ -and -not $_.StartsWith('#') }
)
if ($deployWanted.Count -eq 0) {
    throw "scripts/deployment-files.txt lists no files. An empty allowlist would ship an empty deployment tree silently."
}

# Every listed path must exist, so the list cannot rot unnoticed.
$deployMissing = @($deployWanted | Where-Object { -not (Test-Path (Join-Path $root $_) -PathType Leaf) })
if ($deployMissing.Count -gt 0) {
    throw ("deployment-files.txt lists {0} file(s) that are not in the tree: {1}" -f
        $deployMissing.Count, ($deployMissing -join ', '))
}

# And the trees must contain nothing else. An unexpected file FAILS the run
# rather than being quietly skipped: a silent skip hides that somebody put it
# there, which is the whole thing being guarded against.
$deployFound = @()
foreach ($dr in @('deploy/testnet', 'deploy/public-testnet')) {
    $drPath = Join-Path $root $dr
    if (Test-Path $drPath) {
        $deployFound += @(
            Get-ChildItem $drPath -Recurse -File -Force |
                ForEach-Object { $_.FullName.Substring($root.Length).TrimStart('\', '/').Replace('\', '/') }
        )
    }
}
$deployUnexpected = @($deployFound | Where-Object { $deployWanted -notcontains $_ } | Sort-Object)
if ($deployUnexpected.Count -gt 0) {
    throw (@(
        "REFUSED: {0} file(s) in the deployment trees are not on the reviewed allowlist:" -f $deployUnexpected.Count
        $deployUnexpected | ForEach-Object { "  $_" }
        ""
        "Nothing is packaged. Either the file does not belong there -- delete it --"
        "or it is a deliberate addition, in which case add it to"
        "scripts/deployment-files.txt in a reviewed commit that says what a"
        "participant needs it for."
    ) -join "`n")
}
Write-Host "allowlist  $($deployWanted.Count) deployment file(s) named in scripts/deployment-files.txt, and the trees hold nothing else"

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $OutDir 'docs') | Out-Null
# Everything below derives paths inside the bundle from $OutDir, so it must
# be absolute: a relative -OutDir (the release workflow passes one) put a
# wrong prefix on every SHA256SUMS.txt entry and every link-check path.
$OutDir = (Resolve-Path $OutDir).Path

# ---- binaries -------------------------------------------------------------
# `veltris` is the launcher -- the command a newcomer actually types. It must
# match scripts/build-release.ps1's $shipped; the guard below checks that rather
# than trusting two lists to stay in step.
$binaries = @('veltris-node.exe', 'veltris-ops.exe', 'veltris-faucet.exe', 'veltris.exe')

# ALL FOUR LISTS ARE COMPARED, NOT TRUSTED. The shipped set is named in four
# places -- here, scripts/build-release.ps1, scripts/build-release.sh and
# scripts/package-testnet.sh -- because Windows and Linux build and bundle
# through different scripts. A binary added to some and not the others ships a
# bundle that is missing it, or a checksum file that does not cover it, or two
# platform releases that are not the same release.
#
# THIS CHECK RUNS ON WINDOWS AND COVERS THE SHELL SCRIPTS TOO, deliberately:
# `veltris` was added to the Windows pair first and the shell pair still said
# three, so the Linux bundle would have shipped without the launcher while the
# Windows one shipped with it. Nothing would have reported that. Each list is
# read from its own file's text, so none of them can drift unnoticed.
$declaredSets = @{}
foreach ($decl in @(
        @{ File = 'scripts/build-release.ps1';  Pattern = '(?m)^\$shipped\s*=\s*@\(([^)]*)\)'; Quoted = $true },
        @{ File = 'scripts/build-release.sh';   Pattern = '(?m)^bins=\(([^)]*)\)';             Quoted = $false },
        @{ File = 'scripts/package-testnet.sh'; Pattern = '(?m)^bins=\(([^)]*)\)';             Quoted = $false }
    )) {
    $path = Join-Path $root $decl.File
    if (-not (Test-Path $path)) { throw "$($decl.File) is missing; the shipped set cannot be confirmed." }
    $m = [regex]::Match([IO.File]::ReadAllText($path), $decl.Pattern)
    if (-not $m.Success) {
        throw "$($decl.File) no longer declares its binary list where this check looks for it, so the four lists cannot be compared."
    }
    $names = if ($decl.Quoted) {
        [regex]::Matches($m.Groups[1].Value, "'([^']+)'") | ForEach-Object { $_.Groups[1].Value }
    }
    else {
        $m.Groups[1].Value -split '\s+' | Where-Object { $_ }
    }
    $declaredSets[$decl.File] = @($names | Sort-Object)
}
# This bundle's own list is the .exe form of the same set.
$declaredSets['scripts/package-testnet.ps1'] = @($binaries | ForEach-Object { $_ -replace '\.exe$', '' } | Sort-Object)
$reference = $declaredSets['scripts/build-release.ps1']
foreach ($name in $declaredSets.Keys) {
    if (Compare-Object $reference $declaredSets[$name]) {
        throw ("the shipped binaries disagree between scripts/build-release.ps1 [{0}] and {1} [{2}]; all four lists must match." -f
            ($reference -join ', '), $name, ($declaredSets[$name] -join ', '))
    }
}
Write-Host "binaries   $($reference -join ', ') (the same in all four scripts)"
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
    # FIRST, AND AT THE TOP LEVEL ON PURPOSE. An extracted bundle showed a
    # newcomer four executables and a docs/ folder of twenty files, with nothing
    # saying which one to open -- and the obvious guess, veltris-node, is the
    # wrong one. The closing line of this script named a document three
    # directories down, which only helps somebody already reading its output.
    #
    # NO APOSTROPHES IN THIS BLOCK. package-testnet.sh reads this list with awk,
    # matching single-quoted runs line by line, so two apostrophes on one
    # comment line would be extracted as a document path.
    'START-HERE.md',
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
    # The refusal a participant gets when this node will not sign cites this
    # document by name. Before 2026-12-26 it cited CYCLE-18-SIGNING-TRUST.md
    # and CYCLE-19-SIGNING-TRUST.md, neither of which existed anywhere, so
    # the message sent people to a file they could not find.
    'docs/SIGNING-TRUST.md',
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
#
# COPIED FROM A LIST, NOT SWEPT FROM A DIRECTORY. Until 2026-12-30 these two
# trees were taken with `Copy-Item -Recurse`, which ships whatever is on disk.
# That is fail-OPEN, and the bundle-completeness check does not close it: that
# check proves every shipped file is listed in the manifest and screened, which
# an unwanted file would also be. It cannot know the file does not belong.
# Neither can the private-key screens -- they are not universal, and `.ppk`,
# `secring`, `.kdbx` and `.asc` are measured as undetected. A list refuses
# everything it does not name, which is the property wanted here.
# The list was read and the trees were checked at the top of this script, before
# anything was written -- $deployWanted is already populated and already verified.
# A refusal has to happen before the first Copy-Item, not here.
if (-not $deployWanted -or $deployWanted.Count -eq 0) {
    throw 'the deployment allowlist was not validated at the top of this script; the ordering that guarantees a clean refusal has been broken.'
}

# Copy exactly the listed paths.
foreach ($rel in $deployWanted) {
    $src = Join-Path $root $rel
    $dest = Join-Path $OutDir $rel
    New-Item -ItemType Directory -Force -Path (Split-Path $dest -Parent) | Out-Null
    Copy-Item $src $dest
}
Write-Host "deploy     $($deployWanted.Count) file(s), each one named in scripts/deployment-files.txt"
Write-Host "deploy     and the trees hold nothing that is not on that list"

# Linux files ship with LF endings whatever the checkout: a Windows checkout
# can hold them as CRLF, and a CRLF shell script fails on Linux.
$deployLinux = Join-Path $OutDir 'deploy/testnet/linux'
foreach ($lf in (Get-ChildItem $deployLinux -File -ErrorAction SilentlyContinue)) {
    $text = [System.IO.File]::ReadAllText($lf.FullName)
    [System.IO.File]::WriteAllText($lf.FullName, $text.Replace("`r`n", "`n"), (New-Object System.Text.UTF8Encoding($false)))
}

# ---- links ----------------------------------------------------------------
# THIS NOW DOES WHAT scripts/package-testnet.sh DOES, BECAUSE IT DID NOT, AND
# THE WINDOWS BUNDLE COULD NOT BE BUILT AT ALL. The rule here was: a bundled
# operator document linking to a `.md` that is not in the bundle is fatal, full
# stop. There are 44 such links, so `./scripts/package-testnet.ps1` ended in
# "44 dead link(s) on the operator path; the bundle is not shippable" on a clean
# checkout -- the Windows distribution, which is the one a Windows newcomer
# needs, was the one that could not be produced. The Linux packager had always
# handled these by rewriting them.
#
# The old comment also justified leaving source-tree links alone: "rewriting
# them to satisfy the bundle would break them in the place they matter more".
# That reasoning does not hold. The rewrite applies to the *copy inside the
# bundle*; the document in the repository is not touched, and goes on resolving
# by path for a reader who has the tree.
#
# The rule, matching package-testnet.sh line for line:
#   * a link to a file that is in the bundle stays as it is;
#   * a link to a file that exists in the source tree but is not bundled is
#     rewritten to that file in the public repository;
#   * a link to a file the public snapshot excludes, to a file that exists
#     nowhere, or to anything outside the bundle root, is fatal -- it would be
#     dead for every reader.
$publicRepo = 'https://github.com/Veltris-Lab/Veltris-Public'

# scripts/public-snapshot.exclude lists what the public snapshot leaves out. A
# link into it must fail rather than be rewritten: the rewritten URL would 404.
$excluded = New-Object 'System.Collections.Generic.HashSet[string]'
$excludeFile = Join-Path $root 'scripts/public-snapshot.exclude'
if (Test-Path $excludeFile) {
    foreach ($line in (Get-Content $excludeFile)) {
        $entry = ($line -split '#', 2)[0].TrimEnd().TrimEnd('/')
        if ($entry) { [void]$excluded.Add($entry.Replace('\', '/')) }
    }
}
# Matches the shell's is_excluded: an entry excludes a path and everything under
# it, compared by whole path components.
function Test-Excluded([string]$RepoRelative) {
    $p = $RepoRelative
    while ($p) {
        if ($excluded.Contains($p)) { return $true }
        $cut = $p.LastIndexOf('/')
        if ($cut -lt 0) { break }
        $p = $p.Substring(0, $cut)
    }
    return $false
}

$rewritten = 0
# UTF-8 WITHOUT A BOM, EXPLICITLY, FOR BOTH DIRECTIONS. The first version of
# this read with `Get-Content -Raw`, which in PowerShell 5.1 decodes using the
# system ANSI codepage, and wrote back as UTF-8. Every rewritten document came
# out double-encoded: `§12` in the source shipped as `§12`, C2 A7 becoming
# C3 82 C2 A7. The bundle built, the links worked, and the prose was damaged.
# The shell packager never had this problem because `cat` moves bytes.
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
$fatalLinks = @()
foreach ($f in (Get-ChildItem -Path $OutDir -Recurse -File -Filter '*.md' | Sort-Object FullName)) {
    $rel = $f.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
    $content = [IO.File]::ReadAllText($f.FullName, $utf8NoBom)
    $changed = $false
    $targets = [regex]::Matches($content, '\]\(([^) ]+)\)') |
        ForEach-Object { $_.Groups[1].Value } | Sort-Object -Unique
    foreach ($target in $targets) {
        if ($target -match '^[a-zA-Z][a-zA-Z0-9+.-]*:' -or $target.StartsWith('#')) { continue }
        $path = ($target -split '#', 2)[0]
        $frag = if ($path -eq $target) { '' } else { '#' + ($target -split '#', 2)[1] }
        if (-not $path) { continue }
        $dir = Split-Path $f.FullName -Parent
        if (Test-Path (Join-Path $dir $path)) { continue }

        # GetFullPath, not Resolve-Path: the target does not exist, which is the
        # whole reason we are here, and Resolve-Path fails on what is absent.
        $resolved = [IO.Path]::GetFullPath((Join-Path $dir $path))
        if (-not $resolved.StartsWith($OutDir + [IO.Path]::DirectorySeparatorChar, 'OrdinalIgnoreCase')) {
            $fatalLinks += "  BROKEN   $rel -> $target (outside the bundle root)"
            continue
        }
        $src = $resolved.Substring($OutDir.Length + 1).Replace('\', '/')

        if (Test-Excluded $src) {
            $fatalLinks += "  BROKEN   $rel -> $target (excluded from the public snapshot)"
        }
        elseif (Test-Path (Join-Path $root $src)) {
            $content = $content.Replace("]($target)", "]($publicRepo/blob/main/$src$frag)")
            $changed = $true
            $rewritten++
        }
        else {
            $fatalLinks += "  BROKEN   $rel -> $target (no such file in the source tree)"
        }
    }
    if ($changed) {
        # THE NON-ASCII BYTES MUST SURVIVE THE REWRITE UNCHANGED. Replacing a
        # link substitutes ASCII for ASCII, so the number of bytes >= 0x80 in a
        # document cannot change. Double-encoding doubles them, which is how the
        # `§` damage above would be caught if a future edit reintroduces it --
        # and a damaged document is still valid UTF-8, so decoding it proves
        # nothing. Counted before the write, against what is about to be written.
        $before = @([IO.File]::ReadAllBytes($f.FullName) | Where-Object { $_ -ge 0x80 }).Count
        $bytes = $utf8NoBom.GetBytes($content)
        $after = @($bytes | Where-Object { $_ -ge 0x80 }).Count
        if ($before -ne $after) {
            throw ("rewriting links in $rel changed its non-ASCII bytes from $before to $after. " +
                'A link rewrite substitutes ASCII for ASCII, so this is an encoding fault, ' +
                'not a link fault, and the document would ship damaged.')
        }
        [IO.File]::WriteAllBytes($f.FullName, $bytes)
    }
}
$fatalLinks | ForEach-Object { Write-Host $_ }
Write-Host "links      $rewritten link(s) to the source tree rewritten to the public repository"
if ($fatalLinks.Count -gt 0) {
    throw "$($fatalLinks.Count) dead link(s) in the bundled documents; the bundle is not shippable"
}

# ---- configuration template ----------------------------------------------
# Generated by the node itself rather than written by hand here, so the template
# can never drift from what the binary actually accepts.
$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("veltris-tmpl-" + [Guid]::NewGuid().ToString('N'))
# The wallet policy is chosen explicitly, never defaulted (M-13 OPEN-2).
# PRINT WHAT IT SAID. `| Out-Null` discarded the binary's own message, so a
# failure here reported that something went wrong and nothing about what: in
# hosted run 52145838882 this threw and the log contained no reason at all.
# Redirected to a file rather than captured with 2>&1, because in PowerShell 5.1
# redirecting a native command's stderr inline wraps each line in an ErrorRecord
# and can throw before $LASTEXITCODE is ever read.
$initLog = Join-Path ([System.IO.Path]::GetTempPath()) `
    ("veltris-init-" + [Guid]::NewGuid().ToString('N') + ".log")
& (Join-Path $OutDir 'veltris-node.exe') init --dir $tmp --wallet-encryption none *> $initLog
$initCode = $LASTEXITCODE
if ($initCode -ne 0) {
    if (Test-Path -LiteralPath $initLog) {
        Get-Content -LiteralPath $initLog | ForEach-Object { Write-Host "init: $_" }
    }
    Remove-Item -LiteralPath $initLog -Force -ErrorAction SilentlyContinue
    throw "could not generate a configuration template (veltris-node init exited $initCode)"
}
Remove-Item -LiteralPath $initLog -Force -ErrorAction SilentlyContinue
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

# ---- provenance manifest --------------------------------------------------
# MOVED ABOVE THE CHECKSUMS, 2026-12-30, and that is the whole correction.
# manifest.json was written at the END of this script -- after the enumeration,
# after SHA256SUMS.txt, and after both screens. So it shipped inside the bundle
# while being covered by NONE of them: not hashed into the release manifest, not
# privacy-screened, not key-screened. On Windows there is no archive, so
# SHA256SUMS.txt is the only thing a signature covers, and a provenance document
# stating the commit, the network and the toolchain travelled beside it
# unauthenticated -- alter it and `sha256sum -c SHA256SUMS.txt` still passes.
#
# The script already applied this exact reasoning to the UNSIGNED notice a few
# lines below ("otherwise removing the notice leaves the manifest still valid")
# and simply never applied it here. package-testnet.sh does not have the gap:
# its manifest.json sits inside the .tar.gz that the outer SHA256SUMS.txt
# covers, and its screens run after the manifest is written, so it is screened
# there. One more platform asymmetry in the same family as S-42, found by the
# control that asserts the bundle and its manifest hold the same files.
#
# Nothing in the manifest depends on the checksums, so moving it up is safe:
# the Windows manifest records no digest of SHA256SUMS.txt (the shell one does,
# which is why that script must exclude it and this one need not).

# ---- manifest -------------------------------------------------------------
# The pinned channel, read the way package-testnet.sh reads it. 'unknown' only
# if rust-toolchain.toml is missing or unreadable, which is itself a problem --
# so it is said on the console as well as recorded in the manifest, rather than
# appearing as a quiet string a reader could skim past.
$pinnedToolchain = 'unknown'
$pinPath = Join-Path $root 'rust-toolchain.toml'
try {
    $pinText = Get-Content -LiteralPath $pinPath -Raw -ErrorAction Stop
    if ($pinText -match '(?m)^\s*channel\s*=\s*"([^"]+)"') { $pinnedToolchain = $Matches[1] }
}
catch { }
if ($pinnedToolchain -eq 'unknown') {
    Write-Host "TOOLCHAIN  rust-toolchain.toml gave no pinned channel; the manifest will say"
    Write-Host "           'unknown' rather than name a compiler this bundle cannot vouch for."
}
else {
    Write-Host "toolchain  pinned channel $pinnedToolchain, from rust-toolchain.toml"
}

$commit = (& git -C $root rev-parse HEAD 2>$null)
if ($LASTEXITCODE -ne 0 -or -not $commit) { $commit = 'unknown' }
$dirty = (& git -C $root status --porcelain 2>$null)
$manifest = [ordered]@{
    name            = 'veltris-testnet'
    version         = $version
    network         = $bundleNetwork
    commit          = $commit.Trim()
    tree_clean      = [string]::IsNullOrWhiteSpace(($dirty -join ''))
    # THE PIN, NOT WHATEVER RUSTC IS ON THIS PATH -- package-testnet.sh's own
    # reasoning, and this script did not follow it: it ran `rustc --version`,
    # which reports the packager's shell rather than the toolchain the binaries
    # were built with. Those differ whenever PATH does, and a manifest stating a
    # compiler that did not build the binaries is a FALSE provenance claim,
    # which is worse than an absent one. rustup builds with the pin; the pin is
    # in the repository; so the pin is what the manifest records, under the
    # same field name the shell packager uses.
    #
    # The probe also threw outright under the isolated non-elevated packaging
    # account, where rustc is not on PATH because the toolchain lives in
    # another profile -- but that was the symptom, not the defect.
    rust_toolchain_pinned = $pinnedToolchain
    built_on        = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    host_os         = [System.Environment]::OSVersion.VersionString
    binaries        = $binaries
    reproducible    = 'see docs/release/Reproducible-Builds.md; requires scripts/build-release.ps1'
}
Write-Utf8 (Join-Path $OutDir 'manifest.json') ($manifest | ConvertTo-Json -Depth 4)

# ---- checksums ------------------------------------------------------------
# -Force: without it Get-ChildItem omits hidden files, so a hidden file would
# ship inside the bundle with no checksum line and no screening. Copy-Item
# preserves the Hidden attribute, so this is reachable by accident.
$bundleFiles = @(Get-ChildItem -Path $OutDir -Recurse -File -Force | Sort-Object FullName)
$sums = foreach ($f in $bundleFiles) {
    $rel = $f.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
    "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 -Path $f.FullName).Hash.ToLower(), $rel
}
Write-Utf8 (Join-Path $OutDir 'SHA256SUMS.txt') (($sums -join "`n") + "`n")

# ---- privacy --------------------------------------------------------------
# EVERY FILE, the template and the manifest included, as package-testnet.sh has
# always done. build-release.ps1 screens what it BUILDS, but this script copies
# operator documents out of the working tree afterwards and those were never
# screened on Windows at all -- and a document copied in exactly that way is what
# failed the Linux packaging job on 2026-12-27. A bundle screened on one platform
# and not the other is not a screened bundle.
$screenArgs = @{ Artifact = @($bundleFiles | ForEach-Object { $_.FullName }); RelativeTo = $root }
if ($IdentityFile) { $screenArgs['IdentityFile'] = $IdentityFile }
Write-Host ("privacy    screening {0} file(s)" -f $bundleFiles.Count)
& (Join-Path $PSScriptRoot 'check-artifact-privacy.ps1') @screenArgs
switch ($LASTEXITCODE) {
    0 { Write-Host ("privacy    {0} file(s) clean" -f $bundleFiles.Count) }
    1 { throw 'the bundle names this machine or its user; it is not safe to publish' }
    default {
        throw 'the bundle could not be screened for identifying detail (see above); it is not safe to publish'
    }
}
# Private-key material.
#
# THIS USED TO DEPEND ON A SHELL, AND SKIPPED THE SCREEN WHEN THERE WAS NONE.
# The shared screen is scripts/check-private-keys.sh, which is bash, so this
# block ran it when `bash` happened to be on PATH and otherwise printed
#
#     keys       NOT SCREENED here (no shell); the signing step screens ...
#
# and CARRIED ON to write the manifest and exit 0 with a finished bundle. Two
# things were wrong with that. The notice told the truth about itself and
# nothing about the outcome: what came out was a complete, publishable bundle
# that had never been screened for private keys. And the sentence it offered in
# consolation is conditional -- sign-release.ps1 does screen the whole release
# directory, but only when the release is signed, and this notice was printed on
# the unsigned path too, where there is no signing step to cover anything. The
# ordinary Windows host has no shell, so that was the ordinary case, not the
# exotic one.
#
# Now the PowerShell screen ALWAYS runs: same implementation sign-release.ps1
# has used on the signing path since 2026-12-27, moved to
# scripts/check-private-keys.ps1 so both paths share it, and needing no shell.
# Where a shell IS present the bash screen runs as well, because it covers more
# (signify keys, reviewed exceptions). The absence of either is a refusal, never
# a pass, and no path through this block can reach the manifest without a
# recorded verdict on every file.
. (Join-Path $PSScriptRoot 'check-private-keys.ps1')
foreach ($fn in 'Find-PrivateKeyMaterial', 'Test-KeyFileName') {
    if (-not (Get-Command $fn -CommandType Function -ErrorAction SilentlyContinue)) {
        throw "the key screens could not be loaded from scripts/check-private-keys.ps1 ($fn is not defined); the bundle is unscreened and not safe to publish"
    }
}
# AN EMPTY FILE LIST IS NOT A CLEAN VERDICT. check-private-keys.ps1 cannot tell
# an empty list from a dot-source, so the caller refuses it, as
# scripts/sign-release.sh does for the same reason.
if ($bundleFiles.Count -eq 0) {
    throw 'the bundle holds no files at all, so nothing was screened; it is not safe to publish'
}
Write-Host ("keys       screening {0} file(s)" -f $bundleFiles.Count)
$keyFindings = @()
$keyUnscreened = @()
foreach ($f in $bundleFiles) {
    $rel = $f.FullName.Substring($OutDir.Length + 1).Replace('\', '/')
    $byName = Test-KeyFileName $f.Name
    if ($byName) { $keyFindings += "$rel is named like private-key material ($byName)" }
    $byContent = Find-PrivateKeyMaterial $f.FullName
    if ($byContent) {
        if ($byContent -match 'could not be (read|decoded)') { $keyUnscreened += "$rel $byContent" }
        else { $keyFindings += "$rel carries $byContent" }
    }
}
foreach ($m in @($keyFindings) + @($keyUnscreened)) { Write-Host "           $m" }
if ($keyFindings.Count -gt 0) {
    throw 'the bundle carries private-key material; it is not safe to publish'
}
if ($keyUnscreened.Count -gt 0) {
    throw 'the bundle could not be screened for private-key material (see above); it is not safe to publish'
}
Write-Host ("keys       {0} file(s) carry no private key" -f $bundleFiles.Count)
$sh = Get-Command bash -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
if ($sh) {
    $keyScript = (Join-Path $PSScriptRoot 'check-private-keys.sh').Replace('\', '/')
    & $sh.Source $keyScript @($bundleFiles | ForEach-Object { $_.FullName.Replace('\', '/') })
    switch ($LASTEXITCODE) {
        0 { Write-Host ("keys       and the shell screen agrees on {0} file(s)" -f $bundleFiles.Count) }
        1 { throw 'the bundle carries private-key material; it is not safe to publish' }
        default {
            throw 'the bundle could not be screened for private-key material (see above); it is not safe to publish'
        }
    }
}
else {
    Write-Host 'keys       no shell here, so the shell screen did not also run'
}

# A CHECKSUM FILE IS NOT A SIGNATURE, AND THE BUNDLE HAS TO SAY SO ITSELF.
# scripts/package-testnet.sh has always written SHA256SUMS.txt.UNSIGNED beside
# an unsigned manifest; this script wrote none, so the Windows bundle -- the one
# a Windows newcomer unpacks -- shipped a bare SHA256SUMS.txt that looks exactly
# like the authenticated article, while the Linux bundle of the same release
# carried the caveat. Whoever can replace the download can replace the checksum
# file next to it (Release-Authentication.md section 1), so the file alone establishes
# only that the archive arrived intact.
$sumsPath = Join-Path $OutDir 'SHA256SUMS.txt'
$unsignedPath = "$sumsPath.UNSIGNED"
if ($SignKey) {
    Write-Host ''
    & (Join-Path $root 'scripts/sign-release.ps1') -Dir $OutDir -SecretKey $SignKey `
        -PublicKey $SignPubKey -TrustedComment "veltris-testnet $version"
    if ($LASTEXITCODE -ne 0) {
        throw 'signing failed: the release is UNSIGNED and not authenticated (SHA256SUMS.txt.UNSIGNED).'
    }
}
if (Test-Path -LiteralPath "$sumsPath.minisig") {
    if (Test-Path -LiteralPath $unsignedPath) { Remove-Item -LiteralPath $unsignedPath -Force }
}
else {
    Write-Utf8 $unsignedPath @"
SHA256SUMS.txt has no signature yet. Checking it proves only that the archive
arrived intact from wherever it came, not who published it.

An authenticated release has SHA256SUMS.txt.minisig, made with the project's
published key (docs/release/Release-Authentication.md), and no UNSIGNED file.

To sign this one: scripts/sign-release.ps1 on Windows, scripts/sign-release.sh
on Linux (Release-Checklist.md F3). The signing key is the project owner's;
nothing in this repository generates one.
"@
    Write-Host "UNSIGNED   SHA256SUMS.txt: integrity only, not authenticated. Sign it with"
    Write-Host "           scripts/sign-release.ps1 before publishing (Release-Checklist.md F3)."
    # The UNSIGNED notice is itself part of the bundle, so the manifest has to
    # cover it -- otherwise removing the notice leaves the manifest still valid.
    $un = (Get-FileHash -Algorithm SHA256 -Path $unsignedPath).Hash.ToLower()
    # APPENDED WITH AN EXPLICIT LF, AND NOT WITH Add-Content.
    #
    # The body of this manifest is written at the top of this script with
    # (($sums -join "`n") + "`n") through [IO.File]::WriteAllText -- LF. Add-Content
    # appends the PLATFORM newline, which on Windows PowerShell 5.1 is CRLF, so
    # this one line ended CRLF while the other fifty-seven ended LF.
    #
    # Measured in the shipped bundle of run 53207730333: exactly one CR in the
    # whole file, on the last line. On Linux `sha256sum -c SHA256SUMS.txt` then
    # parses the filename as "SHA256SUMS.txt.UNSIGNED\r", finds no such file, and
    # reports a FAILED check on a bundle that is completely intact -- which looks
    # to a participant exactly like tampering.
    #
    # It is the worst possible line for this to happen on. Verifying-Downloads.md
    # section 2 rests on this entry: "The UNSIGNED notice is itself listed in
    # SHA256SUMS.txt, so deleting it to make a bundle look signed leaves the
    # manifest failing its own check." The one entry that protection depends on
    # was the one entry the documented Linux command could not check.
    [System.IO.File]::AppendAllText(
        $sumsPath,
        ("{0}  SHA256SUMS.txt.UNSIGNED`n" -f $un),
        (New-Object System.Text.UTF8Encoding($false)))
}


Write-Host ""
Get-ChildItem -Path $OutDir -Recurse -File |
    ForEach-Object { Write-Host ("  " + $_.FullName.Substring($OutDir.Length + 1)) }
Write-Host ""
Write-Host "Bundle ready. Start with START-HERE.md, at the top of the bundle."




