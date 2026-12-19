#requires -Version 5.1
<#
.SYNOPSIS
    The bootstrap connectivity diagnostic, tested against a loopback mock.

.DESCRIPTION
    NOTHING HERE TOUCHES ANY NETWORK. Every connection is to 127.0.0.1, to a
    listener this suite started itself, and the suite never passes a real host
    to the diagnostic. The one thing it cannot test is the real bootstrap,
    which is the operator-authorized step the diagnostic exists for.

    WHAT IS WORTH TESTING IN A DIAGNOSTIC. Two things, and the second is the
    one that matters:

      1. that it reports a failure as a failure;
      2. that it does not report a NON-ANSWER as an answer.

    A diagnostic that says "zero peers" when the field was absent, or "right
    chain" when no genesis was named, is worse than no diagnostic: it produces
    a finding nobody can act on and a reassurance nobody should have. B3xx and
    B4xx are about exactly that.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$DiagnosticPath,
    [Parameter(Mandatory = $true)][string]$MockPath,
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

$diag = [System.IO.Path]::GetFullPath($DiagnosticPath)
$mock = [System.IO.Path]::GetFullPath($MockPath)
$ps   = Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe'
$work = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-boot-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 10))
[void][System.IO.Directory]::CreateDirectory($work)

function Get-FreePort {
    $l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Parse('127.0.0.1'), 0)
    $l.Start()
    $p = ([System.Net.IPEndPoint]$l.LocalEndpoint).Port
    $l.Stop()
    return $p
}

function Invoke-Diag {
    param([Parameter(Mandatory = $false)][string[]]$ExtraArgs = @())
    $o = Join-Path $work ('d-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8) + '.txt')
    $e = $o + '.err'
    $a = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $diag) + @($ExtraArgs)
    $p = Start-Process -FilePath $ps -ArgumentList $a -NoNewWindow -Wait -PassThru `
            -RedirectStandardOutput $o -RedirectStandardError $e
    $null = $p.Handle
    $t = ''
    if (Test-Path -LiteralPath $o) { $t += [System.IO.File]::ReadAllText($o) }
    if (Test-Path -LiteralPath $e) { $t += [System.IO.File]::ReadAllText($e) }
    foreach ($x in @($o, $e)) { if (Test-Path -LiteralPath $x) { Remove-Item -LiteralPath $x -Force } }
    return [pscustomobject]@{ Exit = $p.ExitCode; Text = $t; Flat = ($t -replace '\s+', ' ') }
}

function Start-Mock {
    param([Parameter(Mandatory = $true)][int]$P2PPort,
          [Parameter(Mandatory = $true)][int]$ObservePort,
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Reply = '',
          [switch]$NoP2P, [switch]$NoObserver)
    $tag = [System.Guid]::NewGuid().ToString('N').Substring(0, 8)
    $ready = Join-Path $work ('ready-' + $tag + '.txt')
    # The reply goes in a FILE. Start-Process joins its ArgumentList with
    # spaces, so a reply containing CRLF and spaces arrives as several
    # positional arguments: the mock then fails to start, nothing listens, and
    # every test measures a closed port instead of its own subject. That is
    # what the first run of this suite actually did, and the symptom was
    # fourteen failures that all said "connection refused".
    $replyFile = ''
    if ($Reply -ne '') {
        $replyFile = Join-Path $work ('reply-' + $tag + '.txt')
        [System.IO.File]::WriteAllText($replyFile, $Reply, (New-Object System.Text.UTF8Encoding($false)))
    }
    $a = @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $mock,
           '-P2PPort', $P2PPort, '-ObservePort', $ObservePort, '-Seconds', '40', '-ReadyFile', $ready)
    if ($replyFile -ne '') { $a += @('-ReplyFile', $replyFile) }
    if ($NoP2P) { $a += '-NoP2P' }
    if ($NoObserver) { $a += '-NoObserver' }
    $p = Start-Process -FilePath $ps -ArgumentList $a -NoNewWindow -PassThru
    $null = $p.Handle
    $deadline = [datetime]::UtcNow.AddSeconds(20)
    while ([datetime]::UtcNow -lt $deadline) {
        if (Test-Path -LiteralPath $ready) { break }
        if ($p.HasExited) { break }
        Start-Sleep -Milliseconds 50
    }
    if (-not (Test-Path -LiteralPath $ready)) {
        # Fail loudly here rather than letting every later assertion report a
        # closed port. A mock that did not start is a broken test, not a
        # finding about the diagnostic.
        Test-Id ('B000-' + $tag) 'the loopback mock started' $false `
            ("the mock did not signal ready; exited={0}" -f $p.HasExited)
    }
    return $p
}

function Stop-Mock {
    param([Parameter(Mandatory = $true)]$Process)
    # The handle this process owns, never a fresh look-up by pid: a pid can be
    # reused between the look-up and the kill.
    try { if (-not $Process.HasExited) { $Process.Kill() } } catch { }
    try { $Process.WaitForExit(5000) | Out-Null } catch { }
}

$STATUS_OK = '{"network":"veltris-public-testnet-1","genesis":"005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab","height":1200,"peers":3}'
function Reply200 {
    param([Parameter(Mandatory = $true)][string]$Body)
    return ("HTTP/1.1 200 OK`r`nContent-Type: application/json`r`nContent-Length: {0}`r`nConnection: close`r`n`r`n{1}" -f `
            ([System.Text.Encoding]::UTF8.GetByteCount($Body)), $Body)
}

Write-Host ''
Write-Host '=== VELTRIS BOOTSTRAP DIAGNOSTIC (loopback only, no network) ==='
Write-Host ''

try {
    # -----------------------------------------------------------------------
    # B1xx  THE DEFAULT IS TO SEND NOTHING
    # -----------------------------------------------------------------------
    Write-Host '-- B1xx  the default sends nothing --'
    $r = Invoke-Diag
    Test-Id 'B101' 'with no arguments it is a dry run' ($r.Flat -match 'DRY RUN\. NOTHING WAS SENT AND NO SOCKET WAS OPENED')
    Test-Id 'B102' 'and it exits 2, not 0, so a script cannot mistake it for a pass' ($r.Exit -eq 2) ("exit $($r.Exit)")
    Test-Id 'B103' 'and it prints the exact request it would send' ($r.Flat -match 'GET /status HTTP/1\.1')
    Test-Id 'B104' 'and says why no other header is sent' ($r.Flat -match "observer's single Content-Length depends on that")
    Test-Id 'B105' 'and states it sends no transaction, block or mining request' (
        $r.Flat -match 'No transaction, no block, no mining request')
    Test-Id 'B106' 'and no wallet' ($r.Flat -match 'no wallet of any kind')

    # A target with no authorization is still a dry run: naming a host is not
    # the same act as deciding to contact it.
    $r = Invoke-Diag -ExtraArgs @('-Target', '127.0.0.1')
    Test-Id 'B107' 'naming a target without -Authorized is still a dry run' ($r.Exit -eq 2) ("exit $($r.Exit)")
    Test-Id 'B108' 'and the plan names that target' ($r.Flat -match '127\.0\.0\.1:19333')

    # Authorized with no target must refuse rather than pick one.
    $r = Invoke-Diag -ExtraArgs @('-Authorized')
    Test-Id 'B109' '-Authorized with no -Target is refused' ($r.Exit -eq 4) ("exit $($r.Exit)")
    Test-Id 'B110' 'and it says it has no default bootstrap host' ($r.Flat -match 'no default bootstrap host')

    # -----------------------------------------------------------------------
    # B2xx  THE ONION STEPS ARE REFUSED, NOT DEFERRED QUIETLY
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- B2xx  the onion steps are refused --'
    $r = Invoke-Diag -ExtraArgs @('-WithTor')
    Test-Id 'B201' '-WithTor is refused' ($r.Flat -match 'STEPS 4 AND 5 ARE REFUSED')
    Test-Id 'B202' 'and it names the document that settles it' ($r.Flat -match 'OPERATOR-DECISION-TOR-KEY\.md')
    Test-Id 'B203' 'and says the allowlist being empty is the guarantee' ($r.Flat -match 'allowlist is empty')
    Test-Id 'B204' 'and says running them early would be making the decision' (
        $r.Flat -match 'would be making the decision')

    # -----------------------------------------------------------------------
    # B3xx  A HEALTHY HOST
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- B3xx  a healthy host, on this chain, with peers --'
    $p2p = Get-FreePort; $obs = Get-FreePort
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $STATUS_OK)
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B301' 'step 1 connects' ($r.Flat -match 'step 1 \(tcp\)\s+PASS') ($r.Flat)
        Test-Id 'B302' 'step 2 finds this chain' ($r.Flat -match 'step 2 \(status\)\s+PASS') ($r.Flat)
        Test-Id 'B303' 'step 3 finds peers' ($r.Flat -match 'step 3 \(peers\)\s+PASS') ($r.Flat)
        Test-Id 'B304' 'and the whole run exits 0' ($r.Exit -eq 0) ("exit $($r.Exit)")
        Test-Id 'B305' 'and the raw reply is in the transcript verbatim' ($r.Flat -match 'RAW REPLY, verbatim')
        Test-Id 'B306' 'and the genesis it read is printed' ($r.Flat -match '005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab')
        Test-Id 'B307' 'and it says what remains unknown rather than declaring success' (
            $r.Flat -match 'remaining unknowns are the onion layer')
    } finally { Stop-Mock -Process $m }

    # -----------------------------------------------------------------------
    # B4xx  THE READINGS THAT MUST NOT BE REPORTED AS ANSWERS
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- B4xx  a wrong chain is worse than no reply --'
    $p2p = Get-FreePort; $obs = Get-FreePort
    $wrongGen = '{"network":"veltris-public-testnet-1","genesis":"1111111111111111111111111111111111111111111111111111111111111111","peers":5}'
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $wrongGen)
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B401' 'a different genesis is a BLOCKER' ($r.Flat -match 'step 2 \(status\)\s+BLOCKER') ($r.Flat)
        Test-Id 'B402' 'and it is called worse than no reply' ($r.Flat -match 'WORSE THAN NO REPLY')
        Test-Id 'B403' "and it says a participant would sync someone else's history" (
            $r.Flat -match "sync someone else's history")
        Test-Id 'B404' 'and the run does not exit 0' ($r.Exit -ne 0) ("exit $($r.Exit)")
        Test-Id 'B405' 'and the wrong genesis is recorded, not just complained about' (
            $r.Flat -match 'genesis 1111111111111111111111111111111111111111111111111111111111111111, expected 005f52bb')
    } finally { Stop-Mock -Process $m }

    $p2p = Get-FreePort; $obs = Get-FreePort
    $wrongNet = '{"network":"veltris-mainnet","genesis":"005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab","peers":5}'
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $wrongNet)
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B406' 'a different network name is a BLOCKER even with the right genesis' (
            $r.Flat -match 'step 2 \(status\)\s+BLOCKER') ($r.Flat)
    } finally { Stop-Mock -Process $m }

    Write-Host ''
    Write-Host '-- B5xx  an absent field is not a zero --'
    $p2p = Get-FreePort; $obs = Get-FreePort
    $noPeers = '{"network":"veltris-public-testnet-1","genesis":"005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab","height":7}'
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $noPeers)
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B501' 'a missing peer count reads as UNKNOWN' ($r.Flat -match 'step 3 \(peers\)\s+UNKNOWN') ($r.Flat)
        Test-Id 'B502' 'and NOT as zero peers' (-not ($r.Flat -match 'ZERO PEERS')) ($r.Flat)
        Test-Id 'B503' 'and it says why those are different facts' (
            $r.Flat -match 'absent and a field that says zero are different facts')
    } finally { Stop-Mock -Process $m }

    $p2p = Get-FreePort; $obs = Get-FreePort
    $zero = '{"network":"veltris-public-testnet-1","genesis":"005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab","peers":0}'
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $zero)
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B504' 'an explicit zero peer count IS a blocker' ($r.Flat -match 'step 3 \(peers\)\s+BLOCKER') ($r.Flat)
        Test-Id 'B505' 'and it says the distribution advertises a dead end' ($r.Flat -match 'advertises a dead end')
    } finally { Stop-Mock -Process $m }

    $p2p = Get-FreePort; $obs = Get-FreePort
    $noGen = '{"network":"veltris-public-testnet-1","peers":4}'
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $noGen)
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B506' 'a reply with no genesis does not read as the right chain' (
            $r.Flat -match 'step 2 \(status\)\s+FAIL') ($r.Flat)
        Test-Id 'B507' 'and it says so in those terms' (
            $r.Flat -match 'cannot identify its chain is not evidence')
    } finally { Stop-Mock -Process $m }

    # -----------------------------------------------------------------------
    # B6xx  THE FAILURES
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- B6xx  the failures, and what they stop --'
    # Nothing listening at all: step 1 must fail and 2 and 3 must not run.
    $p2p = Get-FreePort; $obs = Get-FreePort
    $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '2000')
    Test-Id 'B601' 'a closed p2p port fails step 1' ($r.Flat -match 'step 1 \(tcp\)\s+FAIL') ($r.Flat)
    Test-Id 'B602' 'and steps 2 and 3 are recorded as NOT RUN' (
        ($r.Flat -match 'step 2 \(status\)\s+NOT RUN') -and ($r.Flat -match 'step 3 \(peers\)\s+NOT RUN')) ($r.Flat)
    Test-Id 'B603' 'and it says this is not a Tor problem' ($r.Flat -match 'not a Tor problem')
    Test-Id 'B604' 'and calls it a launch blocker' ($r.Flat -match 'launch blocker')
    Test-Id 'B605' 'and exits non-zero' ($r.Exit -ne 0) ("exit $($r.Exit)")

    # p2p answers, the observer does not: step 1 passes, step 2 fails.
    $p2p = Get-FreePort; $obs = Get-FreePort
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -NoObserver
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '2000')
        Test-Id 'B606' 'a port that accepts is not a node: step 1 passes' ($r.Flat -match 'step 1 \(tcp\)\s+PASS') ($r.Flat)
        Test-Id 'B607' 'and step 2 fails' ($r.Flat -match 'step 2 \(status\)\s+FAIL') ($r.Flat)
        Test-Id 'B608' 'and step 3 is not guessed at' ($r.Flat -match 'step 3 \(peers\)\s+NOT RUN') ($r.Flat)
    } finally { Stop-Mock -Process $m }

    # A 503, which a captive portal or an error page would produce.
    $p2p = Get-FreePort; $obs = Get-FreePort
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply "HTTP/1.1 503 Service Unavailable`r`nContent-Length: 2`r`n`r`n{}"
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B609' 'a 503 is not read as an answer' ($r.Flat -match 'step 2 \(status\)\s+FAIL') ($r.Flat)
        Test-Id 'B610' 'and the status line is recorded' ($r.Flat -match '503 Service Unavailable')
    } finally { Stop-Mock -Process $m }

    # A 200 whose body is not JSON -- a proxy's interstitial, for instance.
    $p2p = Get-FreePort; $obs = Get-FreePort
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body '<html>sign in to continue</html>')
    try {
        $r = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000')
        Test-Id 'B611' 'a 200 that is not JSON is not read as an answer' ($r.Flat -match 'step 2 \(status\)\s+FAIL') ($r.Flat)
        Test-Id 'B612' 'and the body is recorded so a portal is recognisable' ($r.Flat -match 'sign in to continue')
    } finally { Stop-Mock -Process $m }

    # -----------------------------------------------------------------------
    # B7xx  THE EVIDENCE FILE
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- B7xx  the transcript --'
    $ev = Join-Path $work 'evidence.txt'
    $p2p = Get-FreePort; $obs = Get-FreePort
    $m = Start-Mock -P2PPort $p2p -ObservePort $obs -Reply (Reply200 -Body $STATUS_OK)
    try {
        $null = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000', '-EvidenceFile', $ev)
        Test-Id 'B701' 'the transcript is written' (Test-Path -LiteralPath $ev)
        $first = $(if (Test-Path -LiteralPath $ev) { [System.IO.File]::ReadAllText($ev) } else { '' })
        Test-Id 'B702' 'and it holds the raw reply' ($first -match 'RAW REPLY, verbatim')
        # A second run must APPEND. A diagnostic whose evidence file is
        # overwritten loses the failure that mattered -- which is the one
        # lesson the previous attempt's 0x04 taught.
        $null = Invoke-Diag -ExtraArgs @('-Authorized', '-Target', '127.0.0.1', '-P2PPort', $p2p, '-ObservePort', $obs, '-TimeoutMs', '3000', '-EvidenceFile', $ev)
        $second = [System.IO.File]::ReadAllText($ev)
        Test-Id 'B703' 'and a second run appends rather than replacing' ($second.Length -gt $first.Length) (
            "first $($first.Length) bytes, second $($second.Length)")
        Test-Id 'B704' 'so both runs are in it' (
            @([regex]::Matches($second, 'VELTRIS PUBLIC-BOOTSTRAP DIAGNOSTIC')).Count -ge 2) (
            "$(@([regex]::Matches($second, 'VELTRIS PUBLIC-BOOTSTRAP DIAGNOSTIC')).Count) headers")
    } finally { Stop-Mock -Process $m }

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
        ("bootstrap-diagnostic ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
