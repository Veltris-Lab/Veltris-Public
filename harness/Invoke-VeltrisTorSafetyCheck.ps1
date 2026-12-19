#requires -Version 5.1
<#
.SYNOPSIS
    Refuse a node.toml that would put a Veltris node on the clearnet while its
    operator believes it is Tor-only.

.DESCRIPTION
    Workstream D, 2026-11-30. Entirely offline: it reads files and sends
    nothing, ever. There is no switch that makes it send anything.

    THE GAP THIS EXISTS FOR, stated precisely, from the approved source.

    There is NO TOR-ONLY MODE in the Veltris node. `[tor.dial]` says how to
    reach an onion; it does not say that onions are the only thing to reach.
    `PeerTarget::Direct` is chosen for any peer entry that parses as a socket
    address, whatever `[tor.dial]` contains, and `merge_peers` puts the
    BINARY'S OWN published seeds first, where node.toml cannot remove them.

    So a Tor-only configuration is not something the node enforces. It is a
    property of the whole arrangement -- the config, the binary's compiled-in
    seed list, and any bootstrap file -- and today it holds for exactly one
    reason: `DEFAULT_SEEDS` is an empty slice. Nothing in a configuration file
    keeps it that way. If a build ever publishes a clearnet seed, every Tor
    user gains clearnet dials on upgrade, silently, and the signed bootstrap
    list's unresolved `#~ TEMPLATE` marker is specified to insert exactly
    that: a public IPv4.

    This script is the check that would catch it. It is not a substitute for
    the node enforcing the rule; it is what can be had without changing
    consensus-adjacent code, and it is a reviewable statement of what the rule
    would be.

    EVERY REFUSAL NAMES WHAT TO CHANGE. A diagnostic that says "unsafe" and
    stops has told a participant nothing they can act on.

.PARAMETER ConfigPath
    The node.toml to check. Required.

.PARAMETER BootstrapPath
    A bootstrap-peers.toml to check as well. Optional; checked if given.

.PARAMETER SeedsFrom
    A file whose text declares the binary's compiled-in seed list -- normally
    the profile source, e.g. the approved snapshot's
    src/econ_node/public_testnet.rs. The seed list CANNOT be overridden by a
    configuration file, so a check that ignored it would pass a configuration
    that cannot be made safe. If this is not given, the seed question is
    reported as UNKNOWN and the overall verdict is UNKNOWN, never SAFE.

.PARAMETER OutFile
    Where to append the transcript. Optional.

.EXAMPLE
    .\Invoke-VeltrisTorSafetyCheck.ps1 -ConfigPath .\node.toml `
        -SeedsFrom ..\snapshot-package-v6.3\snapshot\src\econ_node\public_testnet.rs
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ConfigPath,
    [Parameter(Mandatory = $false)][string]$BootstrapPath = '',
    [Parameter(Mandatory = $false)][string]$SeedsFrom = '',
    [Parameter(Mandatory = $false)][string]$OutFile = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Lines = New-Object 'System.Collections.Generic.List[string]'
$script:Findings = New-Object 'System.Collections.Generic.List[object]'

function Say {
    param([Parameter(Mandatory = $false)][AllowEmptyString()][string]$Text = '')
    Write-Host $Text
    [void]$script:Lines.Add($Text)
}

function Add-Finding {
    param(
        [Parameter(Mandatory = $true)][ValidateSet('REFUSE', 'WARN', 'OK', 'UNKNOWN')][string]$Verdict,
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Fix = ''
    )
    [void]$script:Findings.Add([pscustomobject]@{ Verdict = $Verdict; Id = $Id; What = $What; Fix = $Fix })
    Say ("  {0,-8} {1}  {2}" -f $Verdict, $Id, $What)
    if ($Fix -ne '') { Say ("           -> {0}" -f $Fix) }
}

# ---------------------------------------------------------------------------
# A TABLE-SCOPED TOML READER.
#
# PowerShell 5.1 has no TOML parser and this script will not take a
# dependency on one. It does not need a general parser: it needs to answer
# "what is the value of `key` inside `[table]`", and to do it TABLE-SCOPED.
#
# A bare key regex is table-blind and has produced a false result on this
# project before: `enabled` appears under both [services] and [mining] and
# [hardening], and `port` appears three times. So the reader tracks the
# current table header and keys every value by "table.key".
# ---------------------------------------------------------------------------
function Read-TomlFlat {
    param([Parameter(Mandatory = $true)][string]$Path)
    $flat = @{}
    $table = ''
    foreach ($raw in [System.IO.File]::ReadAllLines($Path)) {
        $line = $raw.Trim()
        if ($line -eq '' -or $line.StartsWith('#')) { continue }
        if ($line -cmatch '^\[([^\]]+)\]\s*(#.*)?$') { $table = $Matches[1].Trim(); continue }
        if ($line -cmatch '^([A-Za-z0-9_\-]+)\s*=\s*(.+?)\s*$') {
            $key = $Matches[1]
            $value = $Matches[2]
            # Strip a trailing comment ONLY when it is outside a string. A
            # Windows path in a TOML literal string can contain a '#', and a
            # naive split on '#' would truncate it.
            $inStr = $false
            $q = [char]0
            $cut = -1
            for ($i = 0; $i -lt $value.Length; $i++) {
                $c = $value[$i]
                if (-not $inStr -and ($c -eq '"' -or $c -eq "'")) { $inStr = $true; $q = $c; continue }
                elseif ($inStr -and $c -eq $q) { $inStr = $false; continue }
                elseif (-not $inStr -and $c -eq '#') { $cut = $i; break }
            }
            if ($cut -ge 0) { $value = $value.Substring(0, $cut).TrimEnd() }
            $full = $(if ($table -eq '') { $key } else { $table + '.' + $key })
            $flat[$full] = $value
        }
    }
    return $flat
}

function Get-TomlString {
    param([Parameter(Mandatory = $true)][hashtable]$Flat,
          [Parameter(Mandatory = $true)][string]$Key)
    if (-not $Flat.ContainsKey($Key)) { return $null }
    $v = [string]$Flat[$Key]
    if ($v.Length -ge 2) {
        $first = $v[0]
        $last = $v[$v.Length - 1]
        if (($first -eq '"' -and $last -eq '"') -or ($first -eq "'" -and $last -eq "'")) {
            return $v.Substring(1, $v.Length - 2)
        }
    }
    return $v
}

function Get-TomlArray {
    <#
      A single-line TOML array of strings.

      `$null` means the key is absent. An EMPTY ARRAY means the key is present
      and empty, and those are different facts: `seeds = []` is a deliberate
      "no seeds" and an absent `seeds` is a file that never mentioned them.

      EVERY RETURN USES THE UNARY COMMA. PowerShell unwraps a collection on
      return, so `return @()` arrives at the call site as `$null` and a
      one-element array arrives as a bare string with no `.Count`. Both
      happened here on the first run: `seeds = []` was reported as "absent",
      and a config with exactly one peer killed the script under
      Set-StrictMode. `return ,([string[]]$x)` survives the unwrapping,
      because what is unwrapped is the wrapper.
    #>
    param([Parameter(Mandatory = $true)][hashtable]$Flat,
          [Parameter(Mandatory = $true)][string]$Key)
    if (-not $Flat.ContainsKey($Key)) { return $null }
    $v = ([string]$Flat[$Key]).Trim()
    if (-not ($v.StartsWith('[') -and $v.EndsWith(']'))) { return $null }
    $inner = $v.Substring(1, $v.Length - 2).Trim()
    if ($inner -eq '') { return , ([string[]]@()) }
    $out = New-Object 'System.Collections.Generic.List[string]'
    foreach ($part in ($inner -split ',')) {
        $p = $part.Trim()
        if ($p -eq '') { continue }
        if ($p.Length -ge 2 -and (($p[0] -eq '"' -and $p[$p.Length - 1] -eq '"') -or
                                  ($p[0] -eq "'" -and $p[$p.Length - 1] -eq "'"))) {
            $p = $p.Substring(1, $p.Length - 2)
        }
        [void]$out.Add($p)
    }
    # @() on a List[object] throws in 5.1; ToArray() does not. The unary
    # comma is for the same reason as above.
    return , ([string[]]$out.ToArray())
}

# ---------------------------------------------------------------------------
# What a peer entry IS, which decides how it is dialled.
# ---------------------------------------------------------------------------
function Get-PeerKind {
    <#
      Classify one peer entry exactly as the node does.

      THE RULE, from the approved source: anything that parses as a socket
      address becomes PeerTarget::Direct. Only a `.onion` name goes through
      SOCKS. So the classification here is not a style judgement -- it decides
      whether a packet leaves on the clearnet.
    #>
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Entry)
    $e = $Entry.Trim()
    if ($e -eq '') { return 'empty' }
    $host_ = $e
    $hasPort = $false
    if ($e.StartsWith('[')) {
        # [::1]:28444 -- a bracketed IPv6 literal.
        $close = $e.IndexOf(']')
        if ($close -gt 0) {
            $host_ = $e.Substring(1, $close - 1)
            $hasPort = ($close + 1 -lt $e.Length -and $e[$close + 1] -eq ':')
        }
    } elseif ($e.LastIndexOf(':') -gt 0) {
        $host_ = $e.Substring(0, $e.LastIndexOf(':'))
        $hasPort = $true
    }
    if ($host_ -cmatch '(?i)\.onion$') { return 'onion' }
    $parsed = [System.Net.IPAddress]::Any
    if ([System.Net.IPAddress]::TryParse($host_, [ref]$parsed)) {
        if ($parsed.AddressFamily -eq 'InterNetworkV6') { return 'ipv6' }
        return 'ipv4'
    }
    if (-not $hasPort) { return 'malformed' }
    return 'dns'
}

function Test-Loopback {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Entry)
    $e = $Entry.Trim()
    $host_ = $e
    if ($e.StartsWith('[')) {
        $close = $e.IndexOf(']')
        if ($close -gt 0) { $host_ = $e.Substring(1, $close - 1) }
    } elseif ($e.LastIndexOf(':') -gt 0) {
        $host_ = $e.Substring(0, $e.LastIndexOf(':'))
    }
    $parsed = [System.Net.IPAddress]::Any
    if (-not [System.Net.IPAddress]::TryParse($host_, [ref]$parsed)) { return $false }
    return [System.Net.IPAddress]::IsLoopback($parsed)
}

function Get-EntryPort {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Entry)
    $e = $Entry.Trim()
    if ($e.StartsWith('[')) {
        $close = $e.IndexOf(']')
        if ($close -gt 0 -and $close + 2 -le $e.Length -and $e[$close + 1] -eq ':') {
            return $e.Substring($close + 2)
        }
        return ''
    }
    $i = $e.LastIndexOf(':')
    if ($i -gt 0) { return $e.Substring($i + 1) }
    return ''
}

# ---------------------------------------------------------------------------
Say ''
Say '=== VELTRIS TOR-ONLY SAFETY CHECK ==='
Say ("    config    : {0}" -f $ConfigPath)
Say ("    bootstrap : {0}" -f $(if ($BootstrapPath -ne '') { $BootstrapPath } else { '(none given)' }))
Say ("    seeds from: {0}" -f $(if ($SeedsFrom -ne '') { $SeedsFrom } else { '(none given)' }))
Say ''
Say '    This script sends NOTHING. It reads files.'
Say ''

if (-not (Test-Path -LiteralPath $ConfigPath -PathType Leaf)) {
    Add-Finding -Verdict 'REFUSE' -Id 'T000' -What "there is no file at $ConfigPath" `
        -Fix 'Give the path of the node.toml you mean to check.'
    Say ''
    Say 'VERDICT: REFUSE'
    exit 2
}

$cfg = Read-TomlFlat -Path $ConfigPath

# -- T1xx  is Tor configured at all? ---------------------------------------
Say '-- T1xx  the [tor.dial] table --'
$socks = Get-TomlString -Flat $cfg -Key 'tor.dial.socks5'
$maxDiff = Get-TomlString -Flat $cfg -Key 'tor.dial.max_difficulty'
$maxAtt = Get-TomlString -Flat $cfg -Key 'tor.dial.max_attempts'
$timeout = Get-TomlString -Flat $cfg -Key 'tor.dial.timeout_seconds'

if ($null -eq $socks -and $null -eq $maxDiff -and $null -eq $maxAtt -and $null -eq $timeout) {
    Add-Finding -Verdict 'REFUSE' -Id 'T101' -What 'there is no [tor.dial] table, so this node uses no Tor at all' `
        -Fix 'Add a [tor.dial] table with socks5, max_difficulty, max_attempts and timeout_seconds. All four are required and none has a default. `init` does not write one and there is no CLI option for it: the table has to be placed in node.toml before `init`, which adopts an existing file rather than overwriting it.'
} else {
    $missing = @()
    if ($null -eq $socks) { $missing += 'socks5' }
    if ($null -eq $maxDiff) { $missing += 'max_difficulty' }
    if ($null -eq $maxAtt) { $missing += 'max_attempts' }
    if ($null -eq $timeout) { $missing += 'timeout_seconds' }
    if ($missing.Count -gt 0) {
        Add-Finding -Verdict 'REFUSE' -Id 'T102' -What ("[tor.dial] is incomplete: " + ($missing -join ', ') + ' missing') `
            -Fix 'TorDial is #[serde(deny_unknown_fields)] with no defaults: all four fields are required, and the node refuses the whole file without them.'
    } else {
        Add-Finding -Verdict 'OK' -Id 'T103' -What 'all four [tor.dial] fields are present'
        # socks5 must be loopback with a non-zero port: TorSettings::valid().
        if (-not (Test-Loopback -Entry $socks)) {
            Add-Finding -Verdict 'REFUSE' -Id 'T104' -What "tor.dial.socks5 is '$socks', which is not a loopback address" `
                -Fix 'TorSettings::valid() requires a loopback SOCKS address. A remote SOCKS proxy would mean trusting a third party with every connection this node makes. Use 127.0.0.1:9050, or 127.0.0.1:9150 for the Tor Browser bundle.'
        } elseif ((Get-EntryPort -Entry $socks) -eq '0' -or (Get-EntryPort -Entry $socks) -eq '') {
            Add-Finding -Verdict 'REFUSE' -Id 'T105' -What "tor.dial.socks5 has no usable port: '$socks'" `
                -Fix 'Give ip:port in full. No default port is appended.'
        } else {
            Add-Finding -Verdict 'OK' -Id 'T106' -What "tor.dial.socks5 is a loopback address with a port: $socks"
        }
        $d = 0
        if ([int]::TryParse($maxDiff, [ref]$d)) {
            if ($d -gt 24) {
                Add-Finding -Verdict 'REFUSE' -Id 'T107' -What "tor.dial.max_difficulty is $d, above the limit of 24" `
                    -Fix 'TorSettings::valid() requires max_difficulty <= 24.'
            } else { Add-Finding -Verdict 'OK' -Id 'T108' -What "max_difficulty $d is within 24" }
        }
        $a = 0L
        if ([long]::TryParse($maxAtt, [ref]$a)) {
            if ($a -lt 1 -or $a -gt 67108864) {
                Add-Finding -Verdict 'REFUSE' -Id 'T109' -What "tor.dial.max_attempts is $a, outside 1..67108864" `
                    -Fix 'TorSettings::valid() requires max_attempts in 1..=1<<26.'
            } else { Add-Finding -Verdict 'OK' -Id 'T110' -What "max_attempts $a is in range" }
        }
        $t = 0
        if ([int]::TryParse($timeout, [ref]$t)) {
            if ($t -lt 1 -or $t -gt 30) {
                Add-Finding -Verdict 'REFUSE' -Id 'T111' -What "tor.dial.timeout_seconds is $t, outside 1..30" `
                    -Fix 'TorSettings::valid() requires timeout_seconds in 1..=30.'
            } else { Add-Finding -Verdict 'OK' -Id 'T112' -What "timeout_seconds $t is in range" }
        }
        # validate() reports tor-without-hardening as ONE error with the budgets.
        $hard = Get-TomlString -Flat $cfg -Key 'hardening.enabled'
        if ($hard -ne 'true') {
            Add-Finding -Verdict 'REFUSE' -Id 'T113' -What "[tor] is configured and hardening.enabled is '$hard'" `
                -Fix 'NodeConfig::validate() requires hardening.enabled = true whenever a [tor] table is present, and reports it as one error together with the connection budgets. Set hardening.enabled = true.'
        } else { Add-Finding -Verdict 'OK' -Id 'T114' -What 'hardening is enabled, as a [tor] configuration requires' }
    }
}

# -- T2xx  THE PEER LISTS. This is where a clearnet dial comes from. -------
Say ''
Say '-- T2xx  peers, relay peers and seeds: every entry, classified --'
$anyClear = $false
foreach ($listName in @('peers', 'relay_peers', 'seeds')) {
    # A TAG, NOT A LENGTH. `peers` and `seeds` are both five characters, so
    # keying assertion ids off the length gave the two lists the same prefix:
    # an empty `peers` and the first `seeds` entry could collide, and a
    # duplicate id is how two results become one.
    $tag = switch ($listName) { 'peers' { 'P' } 'relay_peers' { 'R' } 'seeds' { 'S' } default { 'X' } }
    $entries = Get-TomlArray -Flat $cfg -Key $listName
    # A ONE-ELEMENT ARRAY COMES BACK AS A SCALAR. PowerShell unwraps a
    # single-element collection on return, so `.Count` does not exist on it
    # and under Set-StrictMode 2.0 that is a terminating error -- which is how
    # a config with exactly one peer killed this script rather than reporting
    # on that peer. The null check has to come FIRST, because @($null) is a
    # one-element array containing $null and would then be classified as an
    # empty entry.
    if ($null -ne $entries) { $entries = @($entries) }
    if ($null -eq $entries) {
        Add-Finding -Verdict 'WARN' -Id ("T2" + $tag + "00") -What "$listName is absent from node.toml" `
            -Fix "An absent list is the same as an empty one here, and a node with no peers and no seeds synchronizes with nobody. That is safe and useless."
        continue
    }
    if ($entries.Count -eq 0) {
        Add-Finding -Verdict 'OK' -Id ("T2" + $tag + "01") -What "$listName is empty, so it contributes no dial"
        continue
    }
    $i = 0
    foreach ($e in $entries) {
        $i++
        $kind = Get-PeerKind -Entry $e
        $id = ("T2{0}{1:d2}" -f $tag, $i)
        switch ($kind) {
            'onion' {
                Add-Finding -Verdict 'OK' -Id $id -What "$listName[$i] '$e' is an onion name, so it is dialled through SOCKS"
            }
            'empty' {
                Add-Finding -Verdict 'REFUSE' -Id $id -What "$listName[$i] is an empty string" `
                    -Fix 'Remove it. An empty entry is not a peer.'
            }
            'malformed' {
                Add-Finding -Verdict 'REFUSE' -Id $id -What "$listName[$i] '$e' has no port and is not an onion name" `
                    -Fix 'A peer entry is host:port in full.'
            }
            'dns' {
                $anyClear = $true
                Add-Finding -Verdict 'REFUSE' -Id $id -What "$listName[$i] '$e' is a DNS name, which this node RESOLVES ON THE CLEARNET before dialling" `
                    -Fix 'Use the onion address. A DNS lookup goes out over the ordinary network and tells your resolver, and anyone watching it, which chain you are joining -- before a single Veltris packet is sent.'
            }
            default {
                $anyClear = $true
                Add-Finding -Verdict 'REFUSE' -Id $id -What "$listName[$i] '$e' is an $kind literal, and PeerTarget::Direct is chosen for anything that parses as a socket address -- WHATEVER [tor.dial] SAYS" `
                    -Fix 'Replace it with the peer onion address. There is no Tor-only mode in this node: [tor.dial] describes how to reach an onion, it does not stop a direct dial. This entry will leave on the clearnet.'
            }
        }
    }
}
if (-not $anyClear) {
    Add-Finding -Verdict 'OK' -Id 'T290' -What 'no entry in any list would produce a clearnet dial'
}

# -- T3xx  the inbound side -------------------------------------------------
Say ''
Say '-- T3xx  what this node LISTENS on --'
$bind = Get-TomlString -Flat $cfg -Key 'services.bind_address'
if ($null -eq $bind) {
    Add-Finding -Verdict 'WARN' -Id 'T301' -What 'services.bind_address is absent' -Fix 'Set it explicitly.'
} elseif (Test-Loopback -Entry ($bind + ':1')) {
    Add-Finding -Verdict 'OK' -Id 'T302' -What "listeners bind to $bind, so nothing reaches them from off this host"
} else {
    Add-Finding -Verdict 'REFUSE' -Id 'T303' -What "services.bind_address is '$bind', which accepts connections from off this host" `
        -Fix 'For a Tor-only node set bind_address = "127.0.0.1". Inbound connections should arrive through a Tor onion service that forwards to loopback, not through a socket the whole network can reach -- an open clearnet listener tells everyone who scans it that this address runs a Veltris node, which is the thing Tor was for.'
}
$obsOn = Get-TomlString -Flat $cfg -Key 'services.observe_enabled'
$obsBind = Get-TomlString -Flat $cfg -Key 'services.observe_bind'
if ($obsOn -eq 'true') {
    if ($null -ne $obsBind -and (Test-Loopback -Entry ($obsBind + ':1'))) {
        Add-Finding -Verdict 'OK' -Id 'T304' -What "the operator surface is on and bound to $obsBind"
    } else {
        Add-Finding -Verdict 'REFUSE' -Id 'T305' -What "observe is enabled and observe_bind is '$obsBind'" `
            -Fix 'NodeConfig::validate() requires the observe listener to be loopback. It has no authentication of any kind.'
    }
} else {
    Add-Finding -Verdict 'OK' -Id 'T306' -What 'the operator surface is off'
}

# -- T4xx  the seed list that node.toml CANNOT override --------------------
Say ''
Say '-- T4xx  the seeds compiled into the binary --'
Say '    merge_peers puts the binary own published seeds FIRST and node.toml'
Say '    cannot remove them. So this question is not answerable from a'
Say '    configuration file, and a check that ignored it would pass a'
Say '    configuration that cannot be made safe.'
Say ''
if ($SeedsFrom -eq '') {
    Add-Finding -Verdict 'UNKNOWN' -Id 'T401' -What 'no profile source was given, so the compiled-in seed list is unknown' `
        -Fix 'Pass -SeedsFrom <profile>.rs from the source the shipped binary was built from. Without it this check cannot say whether the binary adds clearnet seeds of its own.'
} elseif (-not (Test-Path -LiteralPath $SeedsFrom -PathType Leaf)) {
    Add-Finding -Verdict 'UNKNOWN' -Id 'T402' -What "there is no file at $SeedsFrom" -Fix 'Give the path of the profile source.'
} else {
    $src = [System.IO.File]::ReadAllText($SeedsFrom)
    # THREE DECLARATION SHAPES, and they are not interchangeable. Measured in
    # the approved snapshot:
    #   testnet.rs        DEFAULT_SEEDS: &[&str] = &[];
    #   public_testnet.rs DEFAULT_SEEDS: Option<&[&str]> = Some(&[]);
    #   mainnet.rs        no constant at all -- profile() has `seeds: None`
    # The first draft matched only the first shape and reported the public
    # testnet as UNKNOWN, which is the right verdict for an unparsed file and
    # the wrong answer about that file.
    $m = [regex]::Match($src,
        'DEFAULT_SEEDS\s*:\s*(?:Option\s*<\s*&\[&str\]\s*>|&\[&str\])\s*=\s*(?:Some\s*\(\s*)?&\[(?<body>[^\]]*)\]')
    $isNone = [regex]::IsMatch($src, 'DEFAULT_SEEDS\s*:\s*Option\s*<\s*&\[&str\]\s*>\s*=\s*None')
    $seedsNoneInProfile = [regex]::IsMatch($src, 'seeds\s*:\s*None')
    if (-not $m.Success -and ($isNone -or $seedsNoneInProfile)) {
        # No seed list AT ALL is not the same as an empty one. It means this
        # network has no bootstrap of its own, so nothing is dialled that the
        # operator did not write down -- which is safe, and also means the
        # network cannot be joined without a peer list.
        Add-Finding -Verdict 'OK' -Id 'T407' -What 'this profile declares NO seed list at all, so the binary adds no dial of its own' `
            -Fix 'Nothing to change. Note that a node on this network reaches nobody until peers are configured by hand.'
    } elseif (-not $m.Success) {
        Add-Finding -Verdict 'UNKNOWN' -Id 'T403' -What 'no DEFAULT_SEEDS declaration was found in that file' `
            -Fix 'Check that this is the profile source for the network named in node.toml. The three shapes this understands are `&[&str] = &[...]`, `Option<&[&str]> = Some(&[...])` and `= None`.'
    } else {
        $body = $m.Groups['body'].Value
        $seedStrings = @()
        foreach ($sm in [regex]::Matches($body, '"([^"]*)"')) { $seedStrings += $sm.Groups[1].Value }
        if ($seedStrings.Count -eq 0) {
            Add-Finding -Verdict 'OK' -Id 'T404' -What 'DEFAULT_SEEDS is EMPTY in that source, which is the whole reason a Tor-only configuration holds today'
        } else {
            $clear = @($seedStrings | Where-Object { (Get-PeerKind -Entry $_) -ne 'onion' })
            if ($clear.Count -gt 0) {
                $anyClear = $true
                Add-Finding -Verdict 'REFUSE' -Id 'T405' -What ("DEFAULT_SEEDS publishes " + $clear.Count + " non-onion seed(s): " + ($clear -join ', ')) `
                    -Fix 'THIS CANNOT BE FIXED IN node.toml. merge_peers puts these first and a configuration file cannot remove them, so every node built from this source dials them, Tor configuration or not. A build that publishes a clearnet seed cannot be made Tor-only by configuration; the seed list has to change, or the build does.'
            } else {
                Add-Finding -Verdict 'OK' -Id 'T406' -What ("DEFAULT_SEEDS publishes " + $seedStrings.Count + " seed(s), all onion names")
            }
        }
    }
}

# -- T5xx  a bootstrap file, if one was given ------------------------------
if ($BootstrapPath -ne '') {
    Say ''
    Say '-- T5xx  the bootstrap peer list --'
    if (-not (Test-Path -LiteralPath $BootstrapPath -PathType Leaf)) {
        Add-Finding -Verdict 'REFUSE' -Id 'T501' -What "there is no file at $BootstrapPath" -Fix 'Give the path of the bootstrap list.'
    } else {
        $btext = [System.IO.File]::ReadAllText($BootstrapPath)
        # THE TEMPLATE MARKER. The signed bootstrap list carries an unresolved
        # `#~ TEMPLATE` marker whose specification is to insert a PUBLIC IPV4.
        # That is the leak this whole script exists for, shipped as a to-do.
        if ($btext -cmatch '#~\s*TEMPLATE') {
            $anyClear = $true
            Add-Finding -Verdict 'REFUSE' -Id 'T502' -What 'the bootstrap list carries an unresolved "#~ TEMPLATE" marker' `
                -Fix 'That marker is specified to be replaced with a public IPv4 address. Resolving it that way gives every Tor user a clearnet dial. Resolve it to an onion address, or remove the entry.'
        } else {
            Add-Finding -Verdict 'OK' -Id 'T503' -What 'no unresolved template marker in the bootstrap list'
        }
        $lits = @()
        foreach ($bm in [regex]::Matches($btext, '"([^"]+)"')) {
            $cand = $bm.Groups[1].Value
            $k = Get-PeerKind -Entry $cand
            if ($k -eq 'ipv4' -or $k -eq 'ipv6' -or $k -eq 'dns') { $lits += ("$cand [$k]") }
        }
        if ($lits.Count -gt 0) {
            $anyClear = $true
            Add-Finding -Verdict 'REFUSE' -Id 'T504' -What ("the bootstrap list names " + $lits.Count + " non-onion endpoint(s): " + ($lits -join ', ')) `
                -Fix 'Every bootstrap endpoint a Tor-only participant uses must be an onion name.'
        } else {
            Add-Finding -Verdict 'OK' -Id 'T505' -What 'every quoted endpoint in the bootstrap list is an onion name or not an endpoint'
        }
    }
}

# -- the verdict ------------------------------------------------------------
$refusals = @($script:Findings | Where-Object { $_.Verdict -eq 'REFUSE' })
$unknowns = @($script:Findings | Where-Object { $_.Verdict -eq 'UNKNOWN' })
$warns = @($script:Findings | Where-Object { $_.Verdict -eq 'WARN' })
$oks = @($script:Findings | Where-Object { $_.Verdict -eq 'OK' })

Say ''
Say '=== VERDICT ==='
Say ("    checks: {0} ok, {1} warn, {2} unknown, {3} refuse" -f $oks.Count, $warns.Count, $unknowns.Count, $refusals.Count)
Say ''
if ($refusals.Count -gt 0) {
    Say 'VERDICT: REFUSE -- this arrangement would put traffic on the clearnet.'
    Say ''
    Say 'Every refusal, with what to change:'
    foreach ($f in $refusals) {
        Say ("  {0}  {1}" -f $f.Id, $f.What)
        if ($f.Fix -ne '') { Say ("      {0}" -f $f.Fix) }
    }
    $code = 2
} elseif ($unknowns.Count -gt 0) {
    # UNKNOWN IS NOT SAFE. An unanswerable question about the compiled-in seed
    # list is exactly the question that decides whether this holds, so it
    # cannot be reported as a pass.
    Say 'VERDICT: UNKNOWN -- nothing refused, and something could not be checked.'
    Say 'This is NOT a pass. The unanswered questions are:'
    foreach ($f in $unknowns) {
        Say ("  {0}  {1}" -f $f.Id, $f.What)
        if ($f.Fix -ne '') { Say ("      {0}" -f $f.Fix) }
    }
    $code = 3
} else {
    Say 'VERDICT: NO CLEARNET DIAL FOUND.'
    Say ''
    Say 'What that does and does not mean:'
    Say '  It means every peer, relay peer and seed in this configuration is an'
    Say '  onion name, the binary publishes no clearnet seed, the listeners are'
    Say '  on loopback, and the [tor.dial] table satisfies TorSettings::valid().'
    Say ''
    Say '  It does NOT mean the node enforces any of that. There is no Tor-only'
    Say '  mode: PeerTarget::Direct is chosen for any entry that parses as a'
    Say '  socket address, so ONE edit to node.toml, or ONE upgrade to a build'
    Say '  that publishes a clearnet seed, undoes it silently. Re-run this check'
    Say '  after either.'
    $code = 0
}
Say ''

if ($OutFile -ne '') {
    $stamp = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    $header = @("", ("=" * 72), ("tor-safety-check  " + $stamp), ("=" * 72))
    [System.IO.File]::AppendAllLines($OutFile,
        [string[]]($header + $script:Lines.ToArray()))
}
exit $code
