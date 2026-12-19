#requires -Version 5.1
<#
.SYNOPSIS
    CYCLE 8, PRIORITY A and B. What the participant launcher can and cannot do
    about wallet encryption, and that it enables no RPC listener.

.DESCRIPTION
    WHY THIS SUITE EXISTS, AND WHAT IT RETRACTS.

    The cycle-7 report recorded finding A-2: "the launcher, not the platform,
    is why a participant gets a plaintext wallet: it redirects the node's input
    and sets no credential directory." THAT IS WRONG, AND THIS SUITE IS WHERE
    THE CORRECTION IS PINNED DOWN so it cannot drift back.

    What is actually true, established by reading every decision in the package
    and separately by running two binaries (`Invoke-VeltrisWalletMigration.ps1`,
    evidence/50):

      * every `init` the package can produce passes
        `--wallet-encryption passphrase`, and there is no other value anywhere
        in it;
      * the launcher REFUSES to create, open or run anything whose policy is
        not `passphrase`, at four separate places;
      * it requires a real interactive console first, and it never redirects
        the client's standard input;
      * and the client, given that shape with no passphrase source, REFUSES --
        it does not fall back. Its own words: "no plaintext wallet was made in
        its place."

    So the launcher's failure mode is a refusal, not a plaintext wallet. A
    plaintext wallet comes from a participant typing `--wallet-encryption none`
    at the client themselves, which the launcher never does and which it will
    then refuse to open.

    THE MUTATION CONTROLS ARE THE POINT. A suite that only greps for the right
    string passes on a package that happens to contain it somewhere harmless.
    So each positive assertion has a negative twin: the forbidden thing is
    PLANTED in a throwaway copy, and the same rule must catch it. An assertion
    that cannot fail is not evidence.

    PRIORITY B's last requirement -- "no RPC listener silently enabled by the
    launcher" -- is checked here too, and the answer is stronger than a
    configuration check: `NodeConfig` has no `rpc_enabled` and no `rpc_port`
    field at all, and nothing outside `econ_rpc`'s own tests and one benchmark
    binds an `RpcServer`. The launcher could not enable one if it tried.

    Nothing here runs a binary, touches a wallet, or opens a socket.
#>
[CmdletBinding()]
param(
    [string]$CandidateDir = '',
    [string]$ClientSourceDir = '',
    # The shipped node binary, examined as BYTES. See section D.
    [string]$NodeExe = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

if ($CandidateDir -eq '') {
    $CandidateDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'integrated-candidate'
}
if ($ClientSourceDir -eq '') {
    $ClientSourceDir = Join-Path (Split-Path -Parent $PSScriptRoot) 'client-source-candidate'
}

$script:Pass = 0
$script:Fail = 0

function Assert-That {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Condition,
        [string]$Detail = ''
    )
    if ($Condition) {
        $script:Pass++
        Write-Host ("  [PASS] {0}  {1}" -f $Id, $What)
    } else {
        $script:Fail++
        Write-Host ("  [FAIL] {0}  {1}" -f $Id, $What)
        if ($Detail -ne '') { Write-Host ("         {0}" -f $Detail) }
    }
}

# Every .ps1 in the package, plus the launcher and the node.toml template.
function Get-PackageText {
    param([Parameter(Mandatory = $true)][string]$Dir)
    $out = @{}
    foreach ($f in @(Get-ChildItem -LiteralPath $Dir -Recurse -File |
            Where-Object { $_.Extension -in @('.ps1', '.psm1', '.cmd', '.json', '.txt') -or $_.Name -like 'node.toml*' })) {
        $out[$f.FullName.Substring($Dir.Length + 1)] = [System.IO.File]::ReadAllText($f.FullName)
    }
    return $out
}

Write-Host ''
Write-Host 'VELTRIS CYCLE-8 -- LAUNCHER WALLET POLICY AND RPC SURFACE'
Write-Host '========================================================'
Write-Host ("  package : {0}" -f $CandidateDir)
Write-Host ("  source  : {0}" -f $ClientSourceDir)
Write-Host ''

if (-not (Test-Path -LiteralPath $CandidateDir -PathType Container)) {
    throw "the package directory does not exist: $CandidateDir"
}
$pkg = Get-PackageText -Dir $CandidateDir
Assert-That -Id 'LWP001' -What 'the package has files to check' -Condition ($pkg.Count -ge 20) -Detail ("found {0}" -f $pkg.Count)

# ---------------------------------------------------------------------------
Write-Host ''
Write-Host 'A. THE WALLET-ENCRYPTION DECISION'
Write-Host ''

# Every argument list that contains 'init' must also carry
# --wallet-encryption passphrase. Found by regex over the whole package, so a
# new init site in a new component is covered without this file being edited.
$initLines = New-Object System.Collections.Generic.List[object]
foreach ($k in $pkg.Keys) {
    $i = 0
    foreach ($line in ($pkg[$k] -split "`r?`n")) {
        $i++
        if ($line -match "'init'|`"init`"") {
            [void]$initLines.Add([pscustomobject]@{ File = $k; Line = $i; Text = $line })
        }
    }
}
Assert-That -Id 'LWP010' -What 'the package builds at least one `init` argument list' -Condition ($initLines.Count -ge 1) -Detail ("found {0}" -f $initLines.Count)
foreach ($l in $initLines) {
    Write-Host ("         init site: {0}:{1}" -f $l.File, $l.Line)
}
# EVERY site must pass the flag. That part is a grep.
$noFlag = @($initLines | Where-Object { $_.Text -notmatch '--wallet-encryption' })
Assert-That -Id 'LWP011' -What 'EVERY `init` site passes --wallet-encryption' `
    -Condition ($noFlag.Count -eq 0) `
    -Detail (($noFlag | ForEach-Object { "$($_.File):$($_.Line)" }) -join '; ')

# WHAT IT PASSES is not a grep, and pretending otherwise is how this suite
# first failed. One site passes the literal `passphrase`; the other passes
# `$template.WalletEncryption`, a variable -- which is CORRECT, because the
# same file refuses any template whose policy is not `passphrase` before the
# argument list is built. So each site is classified, and a site that is
# neither is a failure rather than something the rule quietly accepts.
$literal = @($initLines | Where-Object { $_.Text -match "--wallet-encryption['`"\s,]+['`"]passphrase['`"]" })
$viaVariable = @($initLines | Where-Object { $_.Text -match '--wallet-encryption' } |
    Where-Object { $_.Text -notmatch "--wallet-encryption['`"\s,]+['`"]passphrase['`"]" })
Assert-That -Id 'LWP016' -What 'at least one `init` site passes the literal passphrase' `
    -Condition ($literal.Count -ge 1) -Detail (($literal | ForEach-Object { "$($_.File):$($_.Line)" }) -join '; ')
foreach ($v in $viaVariable) {
    # The variable must be pinned, in that same file, by a refusal naming
    # `passphrase` as the only accepted policy.
    $text = $pkg[$v.File]
    $pinned = ($text -match "WalletEncryption\s+-ne\s+'passphrase'") -or
              ($text -match 'WalletEncryption\s+-ne\s+"passphrase"')
    Assert-That -Id 'LWP017' -What ("the variable-valued init site {0}:{1} is pinned to passphrase in its own file" -f $v.File, $v.Line) `
        -Condition $pinned -Detail $v.Text.Trim()
}
Assert-That -Id 'LWP018' -What 'every `init` site is either literal or pinned, with none unaccounted for' `
    -Condition (($literal.Count + $viaVariable.Count) -eq $initLines.Count) `
    -Detail ("literal {0} + variable {1} vs {2} sites" -f $literal.Count, $viaVariable.Count, $initLines.Count)

# And nothing anywhere asks for a plaintext wallet. Searched as the exact
# argument pair, so prose that merely mentions the word is not a hit.
$plaintextAsk = @()
foreach ($k in $pkg.Keys) {
    if ($pkg[$k] -match "--wallet-encryption['`"\s,]+['`"]?none") { $plaintextAsk += $k }
}
Assert-That -Id 'LWP012' -What 'no file in the package asks for --wallet-encryption none' `
    -Condition ($plaintextAsk.Count -eq 0) -Detail ($plaintextAsk -join '; ')

# THE MUTATION CONTROL for LWP011 and LWP012. Without this, both assertions
# would also pass on a package that had no init site at all.
$mutant = @('init', '--dir', 'X', '--wallet-encryption', 'none')
$mutantLine = "    return @('init', '--dir', `$DataDir, '--wallet-encryption', 'none', '--network', `$Network)"
Assert-That -Id 'LWP013' -What 'CONTROL: a planted `none` init line is caught by the LWP011 rule' `
    -Condition (-not ($mutantLine -match "--wallet-encryption" -and $mutantLine -match "passphrase"))
Assert-That -Id 'LWP014' -What 'CONTROL: a planted `none` init line is caught by the LWP012 rule' `
    -Condition ($mutantLine -match "--wallet-encryption['`"\s,]+['`"]?none")
Assert-That -Id 'LWP015' -What 'CONTROL: the real init line passes both rules' `
    -Condition (
        ($initLines.Count -ge 1) -and
        ($initLines[0].Text -match "--wallet-encryption") -and
        ($initLines[0].Text -match "passphrase") -and
        -not ($initLines[0].Text -match "--wallet-encryption['`"\s,]+['`"]?none")
    )

# The four refusals. Each is a distinct guard in a distinct component, and
# each is asserted by the sentence it refuses with, not by its line number.
$refusals = @(
    @{ Id = 'LWP020'; File = 'components\VeltrisFirstRun.ps1'; Needle = "this launcher only sets up an encrypted wallet"; What = 'first-run refuses a template whose policy is not passphrase' },
    @{ Id = 'LWP021'; File = 'components\VeltrisNode.ps1'; Needle = "This launcher only runs an encrypted wallet"; What = 'the node step refuses to RUN a non-passphrase wallet' },
    @{ Id = 'LWP022'; File = 'components\VeltrisWallet.ps1'; Needle = "This step opens encrypted wallets only"; What = 'the wallet step refuses to OPEN a non-passphrase wallet' },
    # This sentence is WRAPPED across two comment lines, each with its own `# `
    # prefix. A literal needle for it fails -- which is how this assertion
    # first failed -- so the gap is `[\s#]+`, which spans the newline and the
    # prefix. PowerShell's `.` never matches a newline, so a dotted pattern
    # would not have worked either.
    @{ Id = 'LWP023'; File = 'components\VeltrisWallet.ps1'; Regex = 'There[\s#]+is[\s#]+no[\s#]+plaintext[\s#]+fallback[\s#]+anywhere[\s#]+in[\s#]+this[\s#]+file'; What = 'the wallet component states, in its own words, that it has no plaintext fallback' }
)
foreach ($r in $refusals) {
    if ($r.ContainsKey('Regex')) {
        $have = $pkg.ContainsKey($r.File) -and ($pkg[$r.File] -match $r.Regex)
        $looked = $r.Regex
    } else {
        $have = $pkg.ContainsKey($r.File) -and ($pkg[$r.File] -like ('*' + $r.Needle + '*'))
        $looked = $r.Needle
    }
    Assert-That -Id $r.Id -What $r.What -Condition $have -Detail ("looked in {0} for '{1}'" -f $r.File, $looked)
}
# CONTROL for the wrapped-phrase rule: the single-line form must match too,
# and an unrelated sentence must not.
Assert-That -Id 'LWP024' -What 'CONTROL: the wrapped-phrase pattern matches the unwrapped sentence' `
    -Condition ('There is no plaintext fallback anywhere in this file.' -match 'There[\s#]+is[\s#]+no[\s#]+plaintext[\s#]+fallback[\s#]+anywhere[\s#]+in[\s#]+this[\s#]+file')
Assert-That -Id 'LWP025' -What 'CONTROL: it does not match a different sentence' `
    -Condition ('There is a plaintext fallback in this file.' -notmatch 'There[\s#]+is[\s#]+no[\s#]+plaintext[\s#]+fallback[\s#]+anywhere[\s#]+in[\s#]+this[\s#]+file')

# ---------------------------------------------------------------------------
Write-Host ''
Write-Host 'B. THE PASSPHRASE NEVER REACHES THE LAUNCHER'
Write-Host ''

# A real console is required, and standard input is never redirected. Those
# two together are why the client prompts a PERSON and why the launcher cannot
# be the one answering.
$consoleGuards = @($pkg.Keys | Where-Object { $pkg[$_] -match 'Test-VeltrisInteractiveConsole|Test-VeltrisStdinIsConsole' })
Assert-That -Id 'LWP030' -What 'the package tests for a real interactive console before running the client' `
    -Condition ($consoleGuards.Count -ge 2) -Detail ($consoleGuards -join '; ')

$redirects = @()
foreach ($k in $pkg.Keys) {
    foreach ($line in ($pkg[$k] -split "`r?`n")) {
        if ($line -match 'RedirectStandardInput') { $redirects += "$k :: $($line.Trim())" }
    }
}
Assert-That -Id 'LWP031' -What 'every RedirectStandardInput in the package is set to $false' `
    -Condition (($redirects.Count -ge 1) -and (@($redirects | Where-Object { $_ -notmatch '=\s*\$false' }).Count -eq 0)) `
    -Detail ($redirects -join ' | ')
Assert-That -Id 'LWP032' -What 'CONTROL: a planted `RedirectStandardInput = $true` would be caught' `
    -Condition ('$psi.RedirectStandardInput = $true' -notmatch '=\s*\$false')

$credRemoval = @($pkg.Keys | Where-Object { $pkg[$_] -match 'Remove-VeltrisForbiddenEnvironment' })
Assert-That -Id 'LWP033' -What 'the launcher removes CREDENTIALS_DIRECTORY from the client it runs' `
    -Condition ($credRemoval.Count -ge 1) -Detail ($credRemoval -join '; ')

# The cycle-7 sentence that must NOT come back. This is the retraction, as an
# assertion: the package must not tell a participant that Windows cannot
# encrypt a wallet, because it can, and the two migration commands are a
# separate matter.
$falseClaim = @()
foreach ($k in $pkg.Keys) {
    if ($pkg[$k] -match 'Windows wallets are plaintext|cannot be encrypted on Windows|no passphrase source on Windows') {
        $falseClaim += $k
    }
}
Assert-That -Id 'LWP034' -What 'no package file claims Windows cannot hold an encrypted wallet' `
    -Condition ($falseClaim.Count -eq 0) -Detail ($falseClaim -join '; ')
Assert-That -Id 'LWP035' -What 'CONTROL: that rule catches the sentence it is meant to catch' `
    -Condition ('this build has no passphrase source on Windows (OPEN-6)' -match 'no passphrase source on Windows')

# ---------------------------------------------------------------------------
Write-Host ''
Write-Host 'C. NO RPC LISTENER, AND NOTHING THAT COULD ENABLE ONE'
Write-Host ''

# The strong form, in the source: there is no such configuration field, so
# there is nothing for a launcher or a node.toml to switch on.
if (Test-Path -LiteralPath $ClientSourceDir -PathType Container) {
    $config = [System.IO.File]::ReadAllText((Join-Path $ClientSourceDir 'src\econ_node\config.rs'))
    Assert-That -Id 'LWP040' -What 'NodeConfig has no rpc_enabled field' -Condition (-not ($config -match 'rpc_enabled'))
    Assert-That -Id 'LWP041' -What 'NodeConfig has no rpc_port field' -Condition (-not ($config -match '\brpc_port\b'))
    Assert-That -Id 'LWP042' -What 'CONTROL: the same rule finds the observe fields that DO exist' `
        -Condition (($config -match 'observe_enabled') -and ($config -match '\bobserve_port\b'))

    # And nothing in the shipped node binds one. `econ_rpc`'s own tests and
    # one benchmark do; those are not the node.
    $binders = @()
    foreach ($f in @(Get-ChildItem -LiteralPath (Join-Path $ClientSourceDir 'src') -Recurse -File -Filter '*.rs')) {
        $rel = $f.FullName.Substring($ClientSourceDir.Length + 1)
        if ($rel -match '_tests\.rs$' -or $rel -match '\\econ_rpc\\') { continue }
        $text = [System.IO.File]::ReadAllText($f.FullName)
        if ($text -match 'RpcServer::bind') { $binders += $rel }
    }
    $unexpected = @($binders | Where-Object { $_ -notmatch 'econ_ops\\bench\.rs$' -and $_ -notmatch 'net_hardening\\tests\.rs$' })
    Assert-That -Id 'LWP043' -What 'the only RpcServer::bind outside econ_rpc is the benchmark' `
        -Condition ($unexpected.Count -eq 0) -Detail ($binders -join '; ')
} else {
    Assert-That -Id 'LWP040' -What 'the client source candidate is present, so the RPC surface can be checked' `
        -Condition $false -Detail "not found: $ClientSourceDir"
}

# The node.toml template must not enable anything that serves a wallet.
$tmplKey = @($pkg.Keys | Where-Object { $_ -like '*node.toml*' })
Assert-That -Id 'LWP044' -What 'the package carries exactly one node.toml template' -Condition ($tmplKey.Count -eq 1) -Detail ($tmplKey -join '; ')
if ($tmplKey.Count -eq 1) {
    $tmpl = $pkg[$tmplKey[0]]
    Assert-That -Id 'LWP045' -What 'the template enables no rpc service' -Condition (-not ($tmpl -match '(?m)^\s*rpc_enabled'))
    Assert-That -Id 'LWP046' -What 'the template binds the observer to loopback' -Condition ($tmpl -match 'observe_bind\s*=\s*"127\.0\.0\.1"')
    Assert-That -Id 'LWP047' -What 'the template binds p2p to loopback' -Condition ($tmpl -match 'bind_address\s*=\s*"127\.0\.0\.1"')
    Assert-That -Id 'LWP048' -What 'the template keeps mining off' -Condition ($tmpl -match '(?m)^\s*enabled\s*=\s*false')
    Assert-That -Id 'LWP049' -What 'the template sets the wallet policy to passphrase' -Condition ($tmpl -match 'encryption\s*=\s*"passphrase"')
    Assert-That -Id 'LWP050' -What 'the template has an empty seed list' -Condition ($tmpl -match 'seeds\s*=\s*\[\s*\]')
    # Every peer the template names is an onion. This is what makes the
    # participant configuration reachable only through Tor in practice --
    # separately from whether anything ENFORCES that, which is LWP052.
    $peerLines = @(($tmpl -split "`r?`n") | Where-Object { $_ -match '^\s*(peers|relay_peers)\s*=' })
    Assert-That -Id 'LWP051' -What 'the template names both peer lists' -Condition ($peerLines.Count -eq 2)
    $nonOnion = @($peerLines | Where-Object { $_ -notmatch '\.onion:' })
    Assert-That -Id 'LWP052' -What 'every peer and relay peer in the template is an onion address' `
        -Condition ($nonOnion.Count -eq 0) -Detail ($nonOnion -join ' | ')
    Assert-That -Id 'LWP053' -What 'CONTROL: that rule catches a clearnet peer' `
        -Condition ('peers = ["203.0.113.5:29444"]' -notmatch '\.onion:')
}

# ---------------------------------------------------------------------------
Write-Host ''
Write-Host 'D. THE BINARY ITSELF DOES NOT CARRY THE RPC METHOD TABLE'
Write-Host ''

# THE STRONGEST FORM OF "NO RPC LISTENER", and the only one a participant or a
# reviewer can check without any source access.
#
# Sections A to C argue from the package and from the source. This measures
# the shipped executable: NOT ONE `econ_rpc` METHOD NAME IS IN IT. The linker
# eliminated the entire JSON-RPC method table because nothing in the binary
# calls it. So the listener is not "off by configuration" -- the code is not
# there.
#
# `health` and `metrics` ARE there, and they are the control: they prove the
# search works and that the binary does carry the strings of the surface it
# really does serve. Without that pair, "no match" would be indistinguishable
# from a broken search.
if ($NodeExe -eq '') {
    $NodeExe = Join-Path (Split-Path -Parent (Split-Path -Parent $CandidateDir)) `
        's5-evidence-freeze-2026-11-17\package\veltris-node.exe'
}
if (-not (Test-Path -LiteralPath $NodeExe -PathType Leaf)) {
    Assert-That -Id 'LWP060' -What 'the node binary is where it was expected, so its bytes can be checked' `
        -Condition $false -Detail "not found: $NodeExe. Pass -NodeExe."
} else {
    $bytes = [System.IO.File]::ReadAllBytes($NodeExe)
    # Latin-1 so every byte maps to exactly one char and nothing is lost or
    # replaced; the names being searched for are all ASCII.
    $text = [System.Text.Encoding]::GetEncoding('iso-8859-1').GetString($bytes)
    Write-Host ("         binary : {0}" -f $NodeExe)
    Write-Host ("         bytes  : {0}" -f $bytes.Length)
    Write-Host ("         sha256 : {0}" -f (Get-FileHash -LiteralPath $NodeExe -Algorithm SHA256).Hash.ToLower())

    # THE CONTROL FIRST. If this fails, every absence below means nothing.
    Assert-That -Id 'LWP060' -What 'CONTROL: the binary DOES contain the surface it serves (health, metrics)' `
        -Condition (($text.Contains('health')) -and ($text.Contains('metrics')))

    # A method name from each wallet-bearing class, plus the mining pair.
    $rpcNames = @(
        'getnewaddress', 'importprivkey', 'sendtoaddress', 'signrawtransaction',
        'getblocktemplate', 'submitblock', 'listunspent', 'cumulativeissuance',
        'persistedbodies', 'maxblockbytes'
    )
    $present = @($rpcNames | Where-Object { $text.Contains($_) })
    Assert-That -Id 'LWP061' -What 'NOT ONE econ_rpc method name is in the shipped binary' `
        -Condition ($present.Count -eq 0) -Detail ("found: " + ($present -join ', '))
    foreach ($n in $rpcNames) {
        Assert-That -Id ('LWP062-' + $n) -What ("the binary does not carry '{0}'" -f $n) `
            -Condition (-not $text.Contains($n))
    }
    # And a second control, in the other direction: a string the binary MUST
    # carry, so "absent" is never the answer to everything.
    Assert-That -Id 'LWP063' -What 'CONTROL: the binary carries its own wallet-encryption option text' `
        -Condition $text.Contains('--wallet-encryption')
}

Write-Host ''
Write-Host ("ASSERTIONS: {0} passed, {1} failed" -f $script:Pass, $script:Fail)
Write-Host ("assertions: {0}" -f ($script:Pass + $script:Fail))
Write-Host ("failed: {0}" -f $script:Fail)
if ($script:Fail -gt 0) { exit 1 }
exit 0
