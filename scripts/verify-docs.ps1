<#
.SYNOPSIS
    Check the operator documentation against the binaries it describes, and
    regenerate the parts that are generated rather than written.

.DESCRIPTION
    Documentation rots silently: a renamed flag, a removed subcommand, or an
    error message that no longer exists costs an operator an hour and costs the
    project its credibility. Nothing in a prose review catches those, because
    the reviewer is reading the same words that were wrong when they were typed.

    So this script does not review prose. It asks the binaries:

      1  CLI reference is GENERATED from `--help`, and must match byte for byte.
      2  Every command in a fenced block that invokes a Veltris binary uses a
         subcommand and flags that binary actually has.
      3  Every configuration key shown in a TOML block is a key the node writes
         or accepts -- `NodeConfig` is deny_unknown_fields, so a key that is
         wrong here is a node that refuses to start.
      4  Every message quoted as something the software emits can be found in
         the source. A troubleshooting guide that quotes an error the code
         cannot produce sends the reader hunting for a ghost.
      5  Every fenced block in the milestone-6 documents carries a label saying
         whether it is a command, real output, configuration, or illustrative.
      6  Every relative link resolves.

    Checks 2, 3 and 6 run against the whole Phase 126 operator path, so they
    cover documents written before this milestone as well.

.PARAMETER Update
    Regenerate the generated documents instead of failing on drift. This is the
    only way CLI-Reference.md should ever be edited.

.PARAMETER BinDir
    Where the binaries are. Defaults to target/release, then target/debug.

.EXAMPLE
    ./scripts/verify-docs.ps1
    ./scripts/verify-docs.ps1 -Update
#>
[CmdletBinding()]
param(
    [switch]$Update,
    [string]$BinDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# Everything this script reports goes to Write-Output, not Write-Host. In
# PowerShell 5.1 Write-Host writes to the host rather than the pipeline, so a
# caller doing `verify-docs.ps1 > check.log` -- or a CI job capturing the output
# -- gets an empty file and a bare exit code. A validation tool whose findings
# cannot be redirected into the record is only half a tool.

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path

# PS 5.1's Out-File/Set-Content write a BOM or the ANSI codepage. Generated docs
# are compared byte for byte, so they must be written exactly one way.
function Write-Utf8NoBom {
    param([string]$Path, [string]$Text)
    [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding($false)))
}

function Read-Text {
    param([string]$Path)
    if (-not (Test-Path $Path)) { return $null }
    return [System.IO.File]::ReadAllText($Path)
}

# ---------------------------------------------------------------------------
# What is checked
# ---------------------------------------------------------------------------

# The Phase 126 operator path. Deliberately a list rather than a wildcard:
# docs/testnet also holds documents for the frozen stack and for earlier
# testnet attempts, which describe different binaries and must not be checked
# against these ones.
$operatorDocs = @(
    'docs/testnet/Public-Testnet-Guide.md',
    'docs/testnet/Node-Operator-Guide.md',
    'docs/testnet/Deployment-Guide.md',
    'docs/testnet/Infrastructure-Requirements.md',
    'docs/testnet/Faucet-Operations.md',
    'docs/testnet/Faucet-Hardening.md',
    'docs/testnet/Multi-Host-Validation.md',
    'docs/testnet/Operational-Validation.md',
    'docs/testnet/Public-Testnet-Architecture.md',
    'docs/testnet/Operational-Correctness.md',
    'docs/testnet/Mining-Concurrency.md',
    'docs/testnet/Peer-Discovery-Design.md',
    'docs/testnet/Static-Bootstrap-Policy.md',
    'docs/testnet/Linux-Deployment-Architecture.md',
    'docs/testnet/Linux-Validation-Design.md',
    'docs/testnet/Linux-Execution-Package.md',
    'docs/testnet/CLI-Reference.md',
    'docs/testnet/Troubleshooting.md',
    'docs/testnet/Runbooks.md',
    'docs/release/Reproducible-Builds.md',
    'docs/release/Testnet-Release-Notes.md',
    'docs/release/Phase-126-Exit-Criteria.md',
    'docs/release/Phase-127-Plan.md',
    'docs/release/Network-Identity.md',
    'docs/release/Genesis-Ceremony.md',
    'docs/release/Release-Authentication.md',
    'docs/release/Custody.md',
    'docs/release/Public-Snapshot.md',
    'docs/Release-Verification.md',
    'README.md',
    'SECURITY.md',
    'docs/release/Release-Checklist.md'
)

# Documents written this milestone, where every block must carry a label.
$labelledDocs = @(
    'docs/testnet/CLI-Reference.md',
    'docs/testnet/Troubleshooting.md',
    'docs/testnet/Runbooks.md',
    'docs/release/Testnet-Release-Notes.md',
    'docs/release/Phase-126-Exit-Criteria.md'
)

$binaries = @('veltris-node', 'veltris-ops', 'veltris-faucet')

# Cargo names executables with .exe on Windows and no suffix elsewhere. Test the
# platform through .NET rather than $IsWindows, which PS 5.1 does not define and
# StrictMode would reject.
$exeSuffix = if ([System.Environment]::OSVersion.Platform -eq 'Win32NT') { '.exe' } else { '' }

$failures = New-Object System.Collections.ArrayList
$notes = New-Object System.Collections.ArrayList
function Add-Failure { param([string]$Check, [string]$Message) [void]$failures.Add([pscustomobject]@{ Check = $Check; Message = $Message }) }
function Add-Note { param([string]$Message) [void]$notes.Add($Message) }

# ---------------------------------------------------------------------------
# Locate the binaries
# ---------------------------------------------------------------------------
if (-not $BinDir) {
    foreach ($candidate in @('target/release', 'target/debug')) {
        $p = Join-Path $root $candidate
        if (Test-Path (Join-Path $p "veltris-node$exeSuffix")) { $BinDir = $p; break }
    }
}
if (-not $BinDir -or -not (Test-Path $BinDir)) {
    throw "no binaries found. Run `cargo build --release` first, or pass -BinDir."
}
$BinDir = (Resolve-Path $BinDir).Path
Write-Output "veltris - documentation verification"
Write-Output "binaries   $BinDir"

# Ask each binary what it supports. Everything downstream is derived from this,
# never from a list maintained by hand.
$help = @{}
$subcommands = @{}
$flags = @{}
foreach ($b in $binaries) {
    $exe = Join-Path $BinDir "$b$exeSuffix"
    if (-not (Test-Path $exe)) { throw "$b is not built in $BinDir" }

    $lines = & $exe --help
    if ($LASTEXITCODE -ne 0) { throw "$b --help exited $LASTEXITCODE" }
    $text = ($lines -join "`n")
    $help[$b] = $text

    # Subcommands: the indented entries under COMMANDS:, up to the next header.
    $subs = New-Object System.Collections.ArrayList
    $inCommands = $false
    foreach ($line in $lines) {
        if ($line -match '^[A-Z][A-Z ]+:$') { $inCommands = ($line -eq 'COMMANDS:'); continue }
        # One space, not two: the COMMANDS column is padded to a fixed width, so
        # the longest name (`multihost`) is followed by a single space. Requiring
        # two silently dropped it, and the check then reported a real subcommand
        # as unknown -- a verifier that invents failures is worse than none.
        if ($inCommands -and $line -match '^\s{4}([a-z][a-z0-9-]*)\s+\S') {
            [void]$subs.Add($Matches[1])
        }
    }
    $subcommands[$b] = @($subs)

    # Flags: every long option the help text mentions anywhere.
    $fl = New-Object System.Collections.ArrayList
    foreach ($m in ([regex]'--[a-z][a-z0-9-]*').Matches($text)) {
        if (-not $fl.Contains($m.Value)) { [void]$fl.Add($m.Value) }
    }
    $flags[$b] = @($fl)

    Write-Output ("  {0,-16} {1} subcommand(s), {2} flag(s)" -f $b, $subcommands[$b].Count, $flags[$b].Count)
}

# ---------------------------------------------------------------------------
# 1  CLI reference, generated from --help
# ---------------------------------------------------------------------------
function Build-CliReference {
    $version = (& (Join-Path $BinDir "veltris-node$exeSuffix") version | Select-Object -First 1)
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine('# CLI reference')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('**Phase 126, milestone 6. GENERATED -- do not edit.**')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('Produced by `scripts/verify-docs.ps1 -Update`, which runs `--help` against the')
    [void]$sb.AppendLine('built binaries and pastes what they say. `scripts/verify-docs.ps1` fails if this')
    [void]$sb.AppendLine('file and the binaries disagree, so a renamed flag breaks the build rather than')
    [void]$sb.AppendLine('misleading an operator.')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('Every block below is `<!-- label: output -->` -- real text from a real run.')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine("Build: ``$version``.")
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('---')
    [void]$sb.AppendLine('')
    foreach ($b in $binaries) {
        [void]$sb.AppendLine("## ``$b``")
        [void]$sb.AppendLine('')
        [void]$sb.AppendLine('<!-- label: output -->')
        [void]$sb.AppendLine('```')
        [void]$sb.AppendLine(($help[$b].TrimEnd()))
        [void]$sb.AppendLine('```')
        [void]$sb.AppendLine('')
    }
    [void]$sb.AppendLine('---')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('## Related')
    [void]$sb.AppendLine('')
    [void]$sb.AppendLine('- [Node-Operator-Guide.md](Node-Operator-Guide.md) -- running one node')
    [void]$sb.AppendLine('- [Deployment-Guide.md](Deployment-Guide.md) -- install, service, upgrade, rollback')
    [void]$sb.AppendLine('- [Troubleshooting.md](Troubleshooting.md) -- when one of these commands says no')
    [void]$sb.AppendLine('- [Runbooks.md](Runbooks.md) -- incident procedures built from these commands')
    [void]$sb.AppendLine('- [Multi-Host-Validation.md](Multi-Host-Validation.md) -- `veltris-ops multihost` in depth')
    return $sb.ToString() -replace "`r`n", "`n"
}

$cliPath = Join-Path $root 'docs/testnet/CLI-Reference.md'
$generated = Build-CliReference
if ($Update) {
    Write-Utf8NoBom $cliPath $generated
    Write-Output "  [WROTE] docs/testnet/CLI-Reference.md"
}
else {
    $onDisk = Read-Text $cliPath
    if ($null -eq $onDisk) {
        Add-Failure 'cli-reference' 'docs/testnet/CLI-Reference.md is missing; run with -Update'
    }
    elseif (($onDisk -replace "`r`n", "`n") -ne $generated) {
        Add-Failure 'cli-reference' 'CLI-Reference.md does not match `--help`; run with -Update'
    }
}

# ---------------------------------------------------------------------------
# Parse the documents once: fenced blocks with their language and label.
# ---------------------------------------------------------------------------
$blocks = New-Object System.Collections.ArrayList
foreach ($rel in $operatorDocs) {
    $path = Join-Path $root $rel
    $text = Read-Text $path
    if ($null -eq $text) {
        Add-Failure 'missing-doc' "$rel is listed as an operator document but does not exist"
        continue
    }
    $lines = ($text -replace "`r`n", "`n") -split "`n"
    $inBlock = $false
    $lang = ''
    $body = New-Object System.Collections.ArrayList
    $label = ''
    $pendingLabel = ''
    $startLine = 0
    for ($i = 0; $i -lt $lines.Count; $i++) {
        $line = $lines[$i]
        if (-not $inBlock -and $line -match '^\s*<!--\s*label:\s*([a-z]+)\s*-->\s*$') {
            $pendingLabel = $Matches[1]
            continue
        }
        if ($line -match '^```(\S*)\s*$') {
            if (-not $inBlock) {
                $inBlock = $true
                $lang = $Matches[1]
                $label = $pendingLabel
                $pendingLabel = ''
                $startLine = $i + 1
                $body.Clear()
            }
            else {
                [void]$blocks.Add([pscustomobject]@{
                        Doc   = $rel
                        Line  = $startLine
                        Lang  = $lang
                        Label = $label
                        Body  = ($body -join "`n")
                    })
                $inBlock = $false
            }
            continue
        }
        if ($inBlock) { [void]$body.Add($line) }
        elseif ($line.Trim() -ne '') { $pendingLabel = '' }
    }
    if ($inBlock) { Add-Failure 'unclosed-fence' "$rel has a fenced block opened at line $startLine that is never closed" }
}
Write-Output ("  parsed     {0} fenced block(s) across {1} document(s)" -f $blocks.Count, $operatorDocs.Count)

# ---------------------------------------------------------------------------
# 2  Commands use subcommands and flags the binaries have
# ---------------------------------------------------------------------------
$commandsChecked = 0
foreach ($blk in $blocks) {
    if ($blk.Lang -notin @('bash', 'powershell', 'sh', 'console', '')) { continue }
    # An `output` block is a transcript, not instructions: it may legitimately
    # contain text that looks like a command.
    if ($blk.Label -eq 'output') { continue }

    $offset = 0
    foreach ($raw in ($blk.Body -split "`n")) {
        $offset++
        # The line in the file, not the line the block started on: an operator
        # fixing a doc needs the exact line, and four findings all pointing at
        # one fence read like a repeated message rather than four problems.
        $lineNo = $blk.Line + $offset
        $line = $raw.Trim()
        if ($line -eq '' -or $line.StartsWith('#')) { continue }
        # Strip a leading shell prompt or path, and any redirection tail.
        $line = $line -replace '^\$\s+', ''
        foreach ($b in $binaries) {
            # Match the binary as a word, however it is spelled on the line.
            if ($line -notmatch "(^|[\s/\\`"'])$([regex]::Escape($b))(\.exe)?([\s`"']|$)") { continue }
            $commandsChecked++

            # Tokens after the binary name.
            $idx = $line.IndexOf($b)
            $tail = $line.Substring($idx + $b.Length)
            $tail = $tail -replace '^\.exe', ''
            $tokens = @($tail -split '\s+' | Where-Object { $_ -ne '' })

            # First non-flag token is the subcommand, when the binary has any.
            $first = $tokens | Where-Object { -not $_.StartsWith('-') } | Select-Object -First 1
            if ($first -and $subcommands[$b].Count -gt 0) {
                # Ignore obvious arguments to a flag, and shell operators.
                if ($first -notmatch '^[<|>&]' -and $first -match '^[a-z][a-z0-9-]*$') {
                    if ($subcommands[$b] -notcontains $first) {
                        # Only complain when it looks like a subcommand slot:
                        # the token immediately after the binary.
                        if ($tokens.Count -gt 0 -and $tokens[0] -eq $first) {
                            Add-Failure 'unknown-subcommand' "$($blk.Doc):$lineNo -- ``$b $first`` is not a subcommand of $b"
                        }
                    }
                }
            }
            foreach ($tok in $tokens) {
                if ($tok -notmatch '^--[a-z][a-z0-9-]*$') { continue }
                if ($flags[$b] -notcontains $tok) {
                    Add-Failure 'unknown-flag' "$($blk.Doc):$lineNo -- $b has no flag ``$tok``"
                }
            }
        }
    }
}
Write-Output "  checked    $commandsChecked command invocation(s) against the binaries"

# ---------------------------------------------------------------------------
# 3  Configuration keys are keys the node accepts
# ---------------------------------------------------------------------------
# The reference set is generated by the node itself, so it cannot drift.
$cfgTmp = Join-Path $root ("target/doc-check-" + $PID)
if (Test-Path $cfgTmp) { Remove-Item -Recurse -Force $cfgTmp }
New-Item -ItemType Directory -Force -Path $cfgTmp | Out-Null
# A disposable reference directory; its wallet policy is chosen explicitly (M-13).
$null = & (Join-Path $BinDir "veltris-node$exeSuffix") init --dir (Join-Path $cfgTmp 'n') --wallet-encryption none
if ($LASTEXITCODE -ne 0) { throw 'could not generate a reference node.toml' }
$refToml = Read-Text (Join-Path $cfgTmp 'n/node.toml')
$knownKeys = New-Object System.Collections.ArrayList
foreach ($line in (($refToml -replace "`r`n", "`n") -split "`n")) {
    if ($line -match '^\s*([a-z_][a-z0-9_]*)\s*=') { if (-not $knownKeys.Contains($Matches[1])) { [void]$knownKeys.Add($Matches[1]) } }
}
# Faucet keys come from the faucet's own template, for the same reason.
$null = & (Join-Path $BinDir "veltris-faucet$exeSuffix") init --dir (Join-Path $cfgTmp 'n') 2>$null
$faucetToml = Read-Text (Join-Path $cfgTmp 'n/faucet.toml')
if ($faucetToml) {
    foreach ($line in (($faucetToml -replace "`r`n", "`n") -split "`n")) {
        if ($line -match '^\s*([a-z_][a-z0-9_]*)\s*=') { if (-not $knownKeys.Contains($Matches[1])) { [void]$knownKeys.Add($Matches[1]) } }
    }
}
# The multi-host inventory is a different schema with its own documented keys.
foreach ($k in @('network', 'name', 'role', 'observe', 'p2p', 'relay', 'dir',
        'probe_secs', 'converge_secs', 'restart_secs', 'progress_secs',
        'control_secs', 'ssh', 'unit', 'port', 'faucet', 'relay_secs',
        'join', 'peer', 'min_height', 'root', 'join_secs')) {
    if (-not $knownKeys.Contains($k)) { [void]$knownKeys.Add($k) }
}
Remove-Item -Recurse -Force $cfgTmp -ErrorAction SilentlyContinue

$keysChecked = 0
foreach ($blk in $blocks) {
    if ($blk.Lang -ne 'toml') { continue }
    if ($blk.Label -eq 'illustrative') { continue }
    foreach ($raw in ($blk.Body -split "`n")) {
        $line = $raw.Trim()
        if ($line -eq '' -or $line.StartsWith('#') -or $line.StartsWith('[')) { continue }
        if ($line -match '^([a-z_][a-z0-9_]*)\s*=') {
            $key = $Matches[1]
            $keysChecked++
            if ($knownKeys -notcontains $key) {
                Add-Failure 'unknown-config-key' "$($blk.Doc):$($blk.Line) -- ``$key`` is not a key the node or faucet writes (node.toml is deny_unknown_fields)"
            }
        }
    }
}
Write-Output "  checked    $keysChecked configuration key(s) against generated templates"

# ---------------------------------------------------------------------------
# 4  Quoted messages exist in the source
# ---------------------------------------------------------------------------
# A message the reader is told to look for must be a message the code can emit.
# Documents mark these with `<!-- emits: ... -->` so the check is explicit
# rather than a guess about which quoted phrase came from the software.
$srcFiles = Get-ChildItem -Path (Join-Path $root 'src') -Recurse -Filter '*.rs'
$srcText = New-Object System.Text.StringBuilder
foreach ($f in $srcFiles) { [void]$srcText.Append([System.IO.File]::ReadAllText($f.FullName)) }
$allSource = $srcText.ToString()

$emitsChecked = 0
foreach ($rel in $operatorDocs) {
    $text = Read-Text (Join-Path $root $rel)
    if ($null -eq $text) { continue }
    $lines = ($text -replace "`r`n", "`n") -split "`n"
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i] -match '^\s*<!--\s*emits:\s*(.+?)\s*-->\s*$') {
            $phrase = $Matches[1]
            $emitsChecked++
            if (-not $allSource.Contains($phrase)) {
                Add-Failure 'phantom-message' "${rel}:$($i+1) -- the source contains no message ``$phrase``"
            }
        }
    }
}
Write-Output "  checked    $emitsChecked quoted message(s) against src/"

# ---------------------------------------------------------------------------
# 5  Milestone-6 documents label every block
# ---------------------------------------------------------------------------
# `source` was added in milestone 7: the exit-criteria document quotes the
# repository's own code when it records a defect, and that is neither a command
# to run, a transcript, nor an illustration -- it is the line the finding is
# about. Forcing it into one of the other four would have made the label lie.
$validLabels = @('command', 'output', 'config', 'illustrative', 'source')
foreach ($blk in $blocks) {
    if ($labelledDocs -notcontains $blk.Doc) { continue }
    if ($blk.Label -eq '') {
        Add-Failure 'unlabelled-block' "$($blk.Doc):$($blk.Line) -- fenced block has no ``<!-- label: ... -->``"
    }
    elseif ($validLabels -notcontains $blk.Label) {
        Add-Failure 'bad-label' "$($blk.Doc):$($blk.Line) -- ``$($blk.Label)`` is not one of: $($validLabels -join ', ')"
    }
}

# ---------------------------------------------------------------------------
# 6  Relative links resolve
# ---------------------------------------------------------------------------
$linksChecked = 0
foreach ($rel in $operatorDocs) {
    $path = Join-Path $root $rel
    $text = Read-Text $path
    if ($null -eq $text) { continue }
    $dir = Split-Path $path -Parent
    foreach ($m in ([regex]'\]\(([^)]+)\)').Matches($text)) {
        $target = $m.Groups[1].Value
        if ($target -match '^[a-z][a-z0-9+.-]*:' -or $target.StartsWith('#')) { continue }
        $target = ($target -split '#')[0]
        if (-not $target) { continue }
        $linksChecked++
        if (-not (Test-Path (Join-Path $dir $target))) {
            Add-Failure 'dead-link' "$rel -- link to ``$target`` does not resolve"
        }
    }
}
Write-Output "  checked    $linksChecked relative link(s)"

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------
Write-Output ''
if (@($notes).Count -gt 0) {
    foreach ($n in $notes) { Write-Output "  note   $n" }
    Write-Output ''
}
if (@($failures).Count -eq 0) {
    Write-Output 'RESULT: PASS -- the documentation agrees with the binaries.'
    exit 0
}
foreach ($f in $failures) {
    Write-Output ("  [{0}] {1}" -f $f.Check, $f.Message)
}
Write-Output ''
Write-Output ("RESULT: FAIL -- {0} problem(s)." -f @($failures).Count)
exit 2
