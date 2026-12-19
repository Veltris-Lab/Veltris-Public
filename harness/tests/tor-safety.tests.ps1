#requires -Version 5.1
<#
.SYNOPSIS
    The Tor-only safety check, driven in BOTH directions.

.DESCRIPTION
    Workstream D, 2026-11-30. Every rule in Invoke-VeltrisTorSafetyCheck.ps1
    gets two tests: one configuration it must accept and one it must refuse,
    by a named finding id.

    WHY BOTH DIRECTIONS, EVERY TIME. A refusal-only suite passes identically
    whether the gate is strict or broken. This project has paid for that shape
    twice -- once on the chain id, once on the release gate -- and the safe
    configuration here is the control that makes the refusals mean something.

    The configurations are built from ONE base template by targeted
    replacement, so a test that claims to change one thing changes one thing.
    Each mutation asserts BOTH that the expected finding appeared AND that the
    base configuration did not already produce it, which is the check that
    catches a mutation that silently did nothing.

.PARAMETER ScriptPath
    Invoke-VeltrisTorSafetyCheck.ps1.

.PARAMETER SnapshotDir
    The approved source tree, for the profile files the seed check reads.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ScriptPath,
    [Parameter(Mandatory = $true)][string]$SnapshotDir,
    [Parameter(Mandatory = $false)][string]$OutFile = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object 'System.Collections.Generic.HashSet[string]'

function Test-Id {
    param([Parameter(Mandatory = $true)][string]$Id,
          [Parameter(Mandatory = $true)][string]$What,
          [Parameter(Mandatory = $true)][bool]$Ok,
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Detail = '')
    if (-not $script:Ids.Add($Id)) { Write-Host ("  FAIL  {0}  DUPLICATE TEST ID" -f $Id); $script:Fail++; return }
    if ($Ok) { $script:Pass++; Write-Host ("  PASS  {0}  {1}" -f $Id, $What) }
    else { $script:Fail++; Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "`n          $Detail" } else { '' })) }
}

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$argvModule = Join-Path (Split-Path -Parent $here) 'VeltrisArgv.ps1'
if (-not (Test-Path -LiteralPath $argvModule -PathType Leaf)) {
    Write-Host '  FAIL  TS000  VeltrisArgv.ps1 is missing'
    Write-Host ''
    Write-Host '=== TOTALS ==='
    Write-Host '  unique test ids : 1'
    Write-Host '  passed          : 0'
    Write-Host '  failed          : 1'
    exit 1
}
. $argvModule

$work = Join-Path $env:TEMP ('veltris-tor-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10))
$null = New-Item -ItemType Directory -Path $work -Force

$ONION = 'vltrbootstrapexampleonionaddressnotrealaaaaaaaaaaaaaaaaaaaaaa.onion'

$BASE = @'
network = "veltris-public-testnet-1"
data_dir = "C:/veltris/data"
peers = ["ONION_HOST:29444"]
relay_peers = ["ONION_HOST:29445"]
seeds = []
log_level = "info"

[services]
p2p_enabled = true
p2p_port = 29444
relay_enabled = true
relay_port = 29445
bind_address = "127.0.0.1"
explorer_enabled = true
observe_enabled = false
observe_port = 29446
observe_bind = "127.0.0.1"

[mining]
enabled = false
payout_address = ""
max_hashes_per_round = 200000
coinbase_tag = "veltris-node/1"

[hardening]
enabled = true
max_connections = 128

[wallet]
encryption = "none"

[tor.dial]
socks5 = "127.0.0.1:9050"
max_difficulty = 20
max_attempts = 64
timeout_seconds = 30
'@
$BASE = $BASE.Replace('ONION_HOST', $ONION)
# NORMALISE TO CRLF. The here-string above carries whatever line endings this
# file has, and the multi-line mutations below are written with CRLF. On the
# first run four of them silently matched nothing -- and were caught by the
# "THE MUTATION DID NOT APPLY" guard rather than by a passing test, which is
# the whole reason that guard exists. Without it, TS207 and TS212 would have
# run the UNMUTATED base configuration, found no refusal, and reported a
# failure whose cause was invisible; worse, a mutation expecting a PASS would
# have reported one.
$BASE = $BASE -replace "`r`n", "`n"
$BASE = $BASE -replace "`n", "`r`n"

$script:Seq = 0

function Invoke-Check {
    <# Run the checker and return its exit code and output. #>
    param(
        [Parameter(Mandatory = $true)][string]$Config,
        [Parameter(Mandatory = $false)][string]$Bootstrap = '',
        [Parameter(Mandatory = $false)][string]$Seeds = ''
    )
    $script:Seq++
    $cfgPath = Join-Path $work ('cfg-{0:d3}.toml' -f $script:Seq)
    # NO BOM, and LF-agnostic. Set-Content -Encoding utf8 writes a BOM in
    # 5.1, which puts three bytes before the first key and made the reader
    # miss it.
    [System.IO.File]::WriteAllText($cfgPath, $Config, (New-Object System.Text.UTF8Encoding($false)))
    $out = Join-Path $work ('out-{0:d3}.txt' -f $script:Seq)
    $err = $out + '.err'
    $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath,
        '-ConfigPath', $cfgPath)
    if ($Bootstrap -ne '') { $argList += @('-BootstrapPath', $Bootstrap) }
    if ($Seeds -ne '') { $argList += @('-SeedsFrom', $Seeds) }
    # Bounded wait, never -Wait: see Start-VeltrisChildAndWait.
    $sp = @{
        FilePath = $ps; NoNewWindow = $true
        RedirectStandardOutput = $out; RedirectStandardError = $err
    }
    $w = Start-VeltrisChildAndWait -Splat $sp -Arguments ([string[]]$argList)
    $p = $w.Process
    $text = ''
    if (Test-Path -LiteralPath $out) { $text = [System.IO.File]::ReadAllText($out) }
    if (Test-Path -LiteralPath $err) { $text += [System.IO.File]::ReadAllText($err) }
    return [pscustomobject]@{ Exit = $p.ExitCode; Text = $text }
}

function Get-Verdicts {
    <# Map of finding id -> verdict, from the checker's output. #>
    param([Parameter(Mandatory = $true)][string]$Text)
    $m = @{}
    foreach ($line in ($Text -split "`r?`n")) {
        if ($line -cmatch '^\s{2}(OK|WARN|REFUSE|UNKNOWN)\s+(T[0-9A-Z]+)\s') {
            $m[$Matches[2]] = $Matches[1]
        }
    }
    return $m
}

$pubProfile = Join-Path $SnapshotDir 'src\econ_node\public_testnet.rs'
$mainProfile = Join-Path $SnapshotDir 'src\econ_node\mainnet.rs'
$privProfile = Join-Path $SnapshotDir 'src\econ_node\testnet.rs'

try {
    Write-Host ''
    Write-Host '=== VELTRIS TOR-ONLY SAFETY CHECK -- BOTH DIRECTIONS ==='
    Write-Host ''

    # -- TS1xx  the positive control ----------------------------------------
    Write-Host '-- TS1xx  the configuration that must PASS --'
    $safe = Invoke-Check -Config $BASE -Seeds $pubProfile
    $safeV = Get-Verdicts -Text $safe.Text
    Test-Id 'TS101' 'a Tor-only configuration is accepted, exit 0' ($safe.Exit -eq 0) ("exit {0}" -f $safe.Exit)
    Test-Id 'TS102' 'and the verdict says no clearnet dial was found' `
        ($safe.Text -cmatch 'VERDICT: NO CLEARNET DIAL FOUND') ''
    Test-Id 'TS103' 'and NOTHING was refused' `
        (@($safeV.Values | Where-Object { $_ -eq 'REFUSE' }).Count -eq 0) ''
    Test-Id 'TS104' 'and nothing was left unknown, because the profile was given' `
        (@($safeV.Values | Where-Object { $_ -eq 'UNKNOWN' }).Count -eq 0) ''
    Test-Id 'TS105' 'the onion peer is reported as dialled through SOCKS' `
        ($safeV.ContainsKey('T2P01') -and $safeV['T2P01'] -eq 'OK') ''
    Test-Id 'TS106' 'an EMPTY seeds list is distinguished from an ABSENT one' `
        ($safeV.ContainsKey('T2S01') -and $safeV['T2S01'] -eq 'OK') `
        'T2S01 is the empty-list finding; T2S00 would be the absent-list one'
    Test-Id 'TS107' 'and the empty compiled-in seed list is recognised' `
        ($safeV.ContainsKey('T404') -and $safeV['T404'] -eq 'OK') ''
    Test-Id 'TS108' 'the verdict says plainly that the node does NOT enforce any of it' `
        ($safe.Text -cmatch 'It does NOT mean the node enforces' -and
         $safe.Text -cmatch 'no Tor-only\s+mode') 'a literal "no Tor-only mode" cannot match: the phrase is printed across two lines'

    # -- TS2xx  one mutation at a time, each refused -----------------------
    Write-Host ''
    Write-Host '-- TS2xx  each leak, on its own --'
    $mutations = @(
        @{ Id = 'TS201'; Find = 'T101'; What = 'a configuration with no [tor.dial] table is refused'
           From = "`r`n[tor.dial]`r`nsocks5 = `"127.0.0.1:9050`"`r`nmax_difficulty = 20`r`nmax_attempts = 64`r`ntimeout_seconds = 30"; To = "" },
        @{ Id = 'TS202'; Find = 'T102'; What = 'an INCOMPLETE [tor.dial] table is refused'
           From = 'timeout_seconds = 30'; To = '' },
        @{ Id = 'TS203'; Find = 'T104'; What = 'a non-loopback SOCKS address is refused'
           From = 'socks5 = "127.0.0.1:9050"'; To = 'socks5 = "10.1.2.3:9050"' },
        @{ Id = 'TS204'; Find = 'T107'; What = 'max_difficulty above 24 is refused'
           From = 'max_difficulty = 20'; To = 'max_difficulty = 25' },
        @{ Id = 'TS205'; Find = 'T109'; What = 'max_attempts of 0 is refused'
           From = 'max_attempts = 64'; To = 'max_attempts = 0' },
        @{ Id = 'TS206'; Find = 'T111'; What = 'timeout_seconds above 30 is refused'
           From = 'timeout_seconds = 30'; To = 'timeout_seconds = 31' },
        @{ Id = 'TS207'; Find = 'T113'; What = 'Tor without hardening is refused'
           From = "[hardening]`r`nenabled = true"; To = "[hardening]`r`nenabled = false" },
        @{ Id = 'TS208'; Find = 'T2P02'; What = 'an IPv4 peer is refused, whatever [tor.dial] says'
           From = ('peers = ["' + $ONION + ':29444"]')
           To = ('peers = ["' + $ONION + ':29444", "203.0.113.9:29444"]') },
        @{ Id = 'TS209'; Find = 'T2P02'; What = 'a bracketed IPv6 peer is refused too'
           From = ('peers = ["' + $ONION + ':29444"]')
           To = ('peers = ["' + $ONION + ':29444", "[2001:db8::1]:29444"]') },
        @{ Id = 'TS210'; Find = 'T2S01'; What = 'a DNS seed is refused, because the LOOKUP leaves on the clearnet'
           From = 'seeds = []'; To = 'seeds = ["seed.example.org:29444"]' },
        @{ Id = 'TS211'; Find = 'T303'; What = 'a routable bind_address is refused'
           From = 'bind_address = "127.0.0.1"'; To = 'bind_address = "0.0.0.0"' },
        @{ Id = 'TS212'; Find = 'T305'; What = 'an observer bound off loopback is refused'
           From = "observe_enabled = false`r`nobserve_port = 29446`r`nobserve_bind = `"127.0.0.1`""
           To = "observe_enabled = true`r`nobserve_port = 29446`r`nobserve_bind = `"0.0.0.0`"" },
        @{ Id = 'TS213'; Find = 'T2P01'; What = 'a peer with no port and no .onion suffix is refused'
           From = ('peers = ["' + $ONION + ':29444"]'); To = 'peers = ["someserver"]' }
    )
    foreach ($mu in $mutations) {
        if (-not $BASE.Contains($mu.From)) {
            Test-Id $mu.Id ($mu.What + ' -- THE MUTATION DID NOT APPLY') $false `
                ("the base template does not contain: " + $mu.From)
            continue
        }
        $cfg = $BASE.Replace($mu.From, $mu.To)
        # THE MUTATION MUST ACTUALLY CHANGE THE FILE. A replacement that
        # matched nothing would leave the base configuration, which PASSES,
        # and the assertion below would then be testing the wrong thing. This
        # project reported a finding that did not exist exactly that way.
        if ($cfg -ceq $BASE) {
            Test-Id $mu.Id ($mu.What + ' -- THE MUTATION CHANGED NOTHING') $false 'the text was identical afterwards'
            continue
        }
        $r = Invoke-Check -Config $cfg -Seeds $pubProfile
        $v = Get-Verdicts -Text $r.Text
        $found = $v.ContainsKey($mu.Find) -and $v[$mu.Find] -eq 'REFUSE'
        # AND the base must NOT have produced this finding, or the test says
        # nothing about the mutation.
        $baseHad = $safeV.ContainsKey($mu.Find) -and $safeV[$mu.Find] -eq 'REFUSE'
        Test-Id $mu.Id $mu.What ($found -and -not $baseHad -and $r.Exit -eq 2) `
            ("exit {0}; {1} = {2}; base had it: {3}" -f $r.Exit, $mu.Find,
                $(if ($v.ContainsKey($mu.Find)) { $v[$mu.Find] } else { '(absent)' }), $baseHad)
    }

    # -- TS3xx  the compiled-in seed list ----------------------------------
    Write-Host ''
    Write-Host '-- TS3xx  the seeds node.toml cannot override --'
    $noSeeds = Invoke-Check -Config $BASE
    $noSeedsV = Get-Verdicts -Text $noSeeds.Text
    Test-Id 'TS301' 'with no profile given, the seed question is UNKNOWN' `
        ($noSeedsV.ContainsKey('T401') -and $noSeedsV['T401'] -eq 'UNKNOWN') ''
    Test-Id 'TS302' 'and UNKNOWN is NOT reported as a pass' `
        ($noSeeds.Exit -eq 3 -and $noSeeds.Text -cmatch 'This is NOT a pass') ("exit {0}" -f $noSeeds.Exit)
    Test-Id 'TS303' 'and the verdict is UNKNOWN, not SAFE' `
        ($noSeeds.Text -cmatch 'VERDICT: UNKNOWN') ''

    # The three declaration shapes in the approved source are not the same
    # text, and the first version of the reader understood only one of them.
    $priv = Invoke-Check -Config $BASE -Seeds $privProfile
    $privV = Get-Verdicts -Text $priv.Text
    Test-Id 'TS304' 'the private testnet profile (`&[&str] = &[]`) is read as empty' `
        ($privV.ContainsKey('T404') -and $privV['T404'] -eq 'OK') ''
    $pub = Invoke-Check -Config $BASE -Seeds $pubProfile
    $pubV = Get-Verdicts -Text $pub.Text
    Test-Id 'TS305' 'the public testnet profile (`Option<..> = Some(&[])`) is read as empty' `
        ($pubV.ContainsKey('T404') -and $pubV['T404'] -eq 'OK') ''
    $main = Invoke-Check -Config $BASE -Seeds $mainProfile
    $mainV = Get-Verdicts -Text $main.Text
    Test-Id 'TS306' 'the mainnet profile (`seeds: None`, no constant) is read as NO list at all' `
        ($mainV.ContainsKey('T407') -and $mainV['T407'] -eq 'OK') ''
    Test-Id 'TS307' 'and that is not silently reported as an empty list' `
        (-not $mainV.ContainsKey('T404')) ''

    # A FABRICATED profile with a clearnet seed: the check that cannot be
    # fixed in node.toml. This is the whole point of the T4xx rules, so it
    # needs a positive demonstration and not only the empty case.
    $fakeProfile = Join-Path $work 'fake_profile.rs'
    [System.IO.File]::WriteAllText($fakeProfile,
        "// A FABRICATED profile, for this test only. Not a Veltris source file.`r`n" +
        "pub const DEFAULT_SEEDS: Option<&[&str]> = Some(&[`"198.51.100.7:29444`", `"seed2.example.net:29444`"]);`r`n")
    $leakySeeds = Invoke-Check -Config $BASE -Seeds $fakeProfile
    $leakyV = Get-Verdicts -Text $leakySeeds.Text
    Test-Id 'TS308' 'a profile publishing clearnet seeds is REFUSED' `
        ($leakyV.ContainsKey('T405') -and $leakyV['T405'] -eq 'REFUSE' -and $leakySeeds.Exit -eq 2) `
        ("exit {0}" -f $leakySeeds.Exit)
    Test-Id 'TS309' 'and the refusal says node.toml cannot fix it' `
        ($leakySeeds.Text -cmatch 'CANNOT BE FIXED IN node.toml') ''
    $onionProfile = Join-Path $work 'onion_profile.rs'
    [System.IO.File]::WriteAllText($onionProfile,
        "pub const DEFAULT_SEEDS: Option<&[&str]> = Some(&[`"$ONION`:29444`"]);`r`n")
    $onionSeeds = Invoke-Check -Config $BASE -Seeds $onionProfile
    $onionV = Get-Verdicts -Text $onionSeeds.Text
    Test-Id 'TS310' 'while a profile publishing ONION seeds is accepted' `
        ($onionV.ContainsKey('T406') -and $onionV['T406'] -eq 'OK' -and $onionSeeds.Exit -eq 0) `
        ("exit {0}" -f $onionSeeds.Exit)

    # -- TS4xx  the bootstrap list -----------------------------------------
    Write-Host ''
    Write-Host '-- TS4xx  a bootstrap peer list --'
    $bsOk = Join-Path $work 'bootstrap-ok.toml'
    [System.IO.File]::WriteAllText($bsOk,
        "# a bootstrap list, onion only`r`nendpoints = [`"$ONION`:29444`"]`r`n")
    $r1 = Invoke-Check -Config $BASE -Seeds $pubProfile -Bootstrap $bsOk
    $v1 = Get-Verdicts -Text $r1.Text
    Test-Id 'TS401' 'an onion-only bootstrap list is accepted' `
        ($v1.ContainsKey('T505') -and $v1['T505'] -eq 'OK' -and $r1.Exit -eq 0) ("exit {0}" -f $r1.Exit)
    Test-Id 'TS402' 'and no unresolved template marker is reported' `
        ($v1.ContainsKey('T503') -and $v1['T503'] -eq 'OK') ''

    $bsTmpl = Join-Path $work 'bootstrap-template.toml'
    [System.IO.File]::WriteAllText($bsTmpl,
        "#~ TEMPLATE replace with the public address`r`nendpoints = [`"$ONION`:29444`"]`r`n")
    $r2 = Invoke-Check -Config $BASE -Seeds $pubProfile -Bootstrap $bsTmpl
    $v2 = Get-Verdicts -Text $r2.Text
    Test-Id 'TS403' 'an unresolved "#~ TEMPLATE" marker is REFUSED' `
        ($v2.ContainsKey('T502') -and $v2['T502'] -eq 'REFUSE' -and $r2.Exit -eq 2) ("exit {0}" -f $r2.Exit)
    Test-Id 'TS404' 'and the refusal explains that the marker inserts a public IPv4' `
        ($r2.Text -cmatch 'replaced with a public IPv4') ''

    $bsIp = Join-Path $work 'bootstrap-ip.toml'
    [System.IO.File]::WriteAllText($bsIp, "endpoints = [`"198.51.100.7:29444`"]`r`n")
    $r3 = Invoke-Check -Config $BASE -Seeds $pubProfile -Bootstrap $bsIp
    $v3 = Get-Verdicts -Text $r3.Text
    Test-Id 'TS405' 'a bootstrap list naming an IPv4 endpoint is REFUSED' `
        ($v3.ContainsKey('T504') -and $v3['T504'] -eq 'REFUSE') ''
    $r4 = Invoke-Check -Config $BASE -Seeds $pubProfile -Bootstrap (Join-Path $work 'absent.toml')
    Test-Id 'TS406' 'a bootstrap path that does not exist is refused, not ignored' `
        ($r4.Text -cmatch 'T501' -and $r4.Exit -eq 2) ("exit {0}" -f $r4.Exit)

    # -- TS5xx  the reader itself ------------------------------------------
    Write-Host ''
    Write-Host '-- TS5xx  the reader: table scoping and encodings --'
    # TABLE SCOPING. `enabled` appears under [services], [mining] AND
    # [hardening]. A table-blind reader would answer the hardening question
    # with the mining value. The base has mining.enabled = false and
    # hardening.enabled = true, so if scoping were broken T113 would fire.
    Test-Id 'TS501' 'the reader is table-scoped: mining.enabled=false does not break hardening' `
        ($safeV.ContainsKey('T114') -and $safeV['T114'] -eq 'OK') `
        'the base has mining.enabled = false and hardening.enabled = true'
    # A BOM must not hide the first key.
    $bomPath = Join-Path $work 'bom.toml'
    [System.IO.File]::WriteAllText($bomPath, $BASE, (New-Object System.Text.UTF8Encoding($true)))
    $ps = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
    $bomOut = Join-Path $work 'bom.out'
    # Bounded wait, never -Wait: see Start-VeltrisChildAndWait.
    $sp = @{
        FilePath = $ps; NoNewWindow = $true
        RedirectStandardOutput = $bomOut; RedirectStandardError = ($bomOut + '.err')
    }
    $bw = Start-VeltrisChildAndWait -Splat $sp -Arguments ([string[]]@(
            '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath,
            '-ConfigPath', $bomPath, '-SeedsFrom', $pubProfile))
    $bp = $bw.Process
    $bomText = ''
    if (Test-Path -LiteralPath $bomOut) { $bomText = [System.IO.File]::ReadAllText($bomOut) }
    Test-Id 'TS502' 'a UTF-8 BOM does not change the verdict' `
        ($bp.ExitCode -eq 0 -and $bomText -cmatch 'NO CLEARNET DIAL FOUND') ("exit {0}" -f $bp.ExitCode)
    # A '#' inside a quoted path must not be treated as a comment.
    $hashCfg = $BASE.Replace('data_dir = "C:/veltris/data"', 'data_dir = "C:/veltris/da#ta"')
    $r5 = Invoke-Check -Config $hashCfg -Seeds $pubProfile
    Test-Id 'TS503' 'a # inside a quoted value does not truncate the file' `
        ($r5.Exit -eq 0) ("exit {0}" -f $r5.Exit)
    # A missing config is refused, and says so.
    $r6 = Invoke-Check -Config $BASE -Seeds (Join-Path $work 'no-such-profile.rs')
    $v6 = Get-Verdicts -Text $r6.Text
    Test-Id 'TS504' 'a profile path that does not exist is UNKNOWN, not OK' `
        ($v6.ContainsKey('T402') -and $v6['T402'] -eq 'UNKNOWN' -and $r6.Exit -eq 3) ("exit {0}" -f $r6.Exit)

    # -- TS9xx  it sends nothing -------------------------------------------
    Write-Host ''
    Write-Host '-- TS9xx  the script has no way to send anything --'
    $src = [System.IO.File]::ReadAllText($ScriptPath)
    $senders = @(
        'Invoke-WebRequest', 'Invoke-RestMethod', 'System.Net.Sockets',
        'TcpClient', 'System.Net.WebClient', 'Net.Http', 'Test-NetConnection',
        'Test-Connection', 'Resolve-DnsName', 'System.Net.Dns'
    )
    $found = @()
    foreach ($s in $senders) {
        # Matched case-sensitively and outside comments, so the word appearing
        # in a sentence does not count. A '#' before it on the same line means
        # it is prose.
        foreach ($line in ($src -split "`r?`n")) {
            $code = $line
            $h = $code.IndexOf('#')
            if ($h -ge 0) { $code = $code.Substring(0, $h) }
            if ($code -cmatch [regex]::Escape($s)) { $found += ($s + ': ' + $line.Trim()); break }
        }
    }
    Test-Id 'TS901' 'no network call of any kind appears in the script code' `
        ($found.Count -eq 0) ($found -join ' | ')
    # And the one thing it DOES read from the network stack is a parser.
    Test-Id 'TS902' 'it uses IPAddress::TryParse, which resolves nothing' `
        ($src -cmatch 'IPAddress\]::TryParse') ''
    Test-Id 'TS903' 'and it states in its own documentation that it sends nothing' `
        ($src -cmatch 'sends NOTHING' -or $src -cmatch 'sends nothing') ''

} finally {
    try { [System.IO.Directory]::Delete($work, $true) } catch { }
}

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ("  unique test ids : {0}" -f $script:Ids.Count)
Write-Host ("  passed          : {0}" -f $script:Pass)
Write-Host ("  failed          : {0}" -f $script:Fail)
Write-Host ("assertions: {0}" -f $script:Ids.Count)
Write-Host ''
if ($OutFile -ne '') {
    [System.IO.File]::WriteAllText($OutFile,
        ("tor-safety ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
