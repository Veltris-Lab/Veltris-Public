#requires -Version 5.1
<#
.SYNOPSIS
    The public-bootstrap connectivity diagnostic, steps 1 to 3, as a script.

.DESCRIPTION
    OPERATOR-DECISION-BOOTSTRAP-TEST.md describes six steps. Steps 1 to 3 need
    no Tor decision and may answer the whole question; this script runs exactly
    those three, records the raw bytes of every answer, and refuses the rest.

    THE DEFAULT IS TO SEND NOTHING. Every step here puts real packets on a real
    network, which is outside what may happen without being told to. Run
    without -Authorized it prints the plan -- the exact host, the exact ports,
    the exact bytes it would send -- and exits 2 having opened no socket. That
    is not a safety theatre: an operator authorizing a network test should be
    able to read what it will do first.

    WHAT IT WILL NEVER DO, whatever it is given:
      * send a transaction, mine, submit a block, or ask a node to do any of
        those. It issues one TCP connect and one HTTP GET per step and nothing
        else;
      * open, read or create a wallet, of any kind, anywhere;
      * run or approve tor.exe. Steps 4 and 5 need the Tor key decision, and
        this script refuses them and says which document settles it;
      * change a running host's configuration to make a step pass. A
        configuration that has to be changed for a test to pass is a finding.

    WHY RAW TCP RATHER THAN Invoke-WebRequest. The observer serves /status
    through tiny_http, and a previous cycle established that its single
    Content-Length holds only because no transfer-encoding header is sent.
    Invoke-WebRequest adds headers of its own, so a reading taken through it is
    a reading of a different request than a node's own peers make. This sends
    the minimal GET and records the response bytes verbatim.

.PARAMETER Target
    The bootstrap host: a name or an address. No default, deliberately.

.PARAMETER Authorized
    Required before anything is sent. Without it this is a dry run.

.PARAMETER EvidenceFile
    Where to append the transcript. Every step's raw answer is recorded,
    including the failures -- the 0x04 from the previous attempt is the most
    useful single piece of evidence in this whole area, and only because
    someone wrote it down.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $false)][string]$Target = '',
    [Parameter(Mandatory = $false)][int]$P2PPort = 19333,
    [Parameter(Mandatory = $false)][int]$ObservePort = 19334,
    [Parameter(Mandatory = $false)][string]$ExpectNetwork = 'veltris-public-testnet-1',
    [Parameter(Mandatory = $false)][string]$ExpectGenesis = '005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab',
    [Parameter(Mandatory = $false)][int]$TimeoutMs = 5000,
    [switch]$Authorized,
    [switch]$WithTor,
    [Parameter(Mandatory = $false)][string]$EvidenceFile = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:EXIT_OK        = 0
$script:EXIT_BLOCKER   = 3
$script:EXIT_NOTHING   = 2
$script:EXIT_BADINPUT  = 4

$script:Lines = New-Object System.Collections.Generic.List[string]
function Say { param([Parameter(Mandatory = $false)][AllowEmptyString()][string]$Text = '')
    Write-Host $Text; [void]$script:Lines.Add($Text) }

$script:Steps = New-Object System.Collections.Generic.List[object]
function Record {
    param([Parameter(Mandatory = $true)][string]$Step,
          [Parameter(Mandatory = $true)][string]$Verdict,
          [Parameter(Mandatory = $true)][string]$Detail)
    [void]$script:Steps.Add([pscustomobject]@{ Step = $Step; Verdict = $Verdict; Detail = $Detail })
}

Say ''
Say 'VELTRIS PUBLIC-BOOTSTRAP DIAGNOSTIC -- STEPS 1 TO 3'
Say '==================================================='
Say ("  started          : {0}" -f ([datetime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')))
Say ("  target           : {0}" -f $(if ($Target -eq '') { '(none given)' } else { $Target }))
Say ("  p2p port         : {0}" -f $P2PPort)
Say ("  observer port    : {0}" -f $ObservePort)
Say ("  expected network : {0}" -f $ExpectNetwork)
Say ("  expected genesis : {0}" -f $ExpectGenesis)
Say ''

# ---------------------------------------------------------------------------
# Steps 4 and 5 are refused here, not deferred quietly.
# ---------------------------------------------------------------------------
if ($WithTor) {
    Say '  STEPS 4 AND 5 ARE REFUSED.'
    Say '  They need an approved tor.exe, and this candidate approves no Tor build:'
    Say '  the allowlist is empty and that is the whole guarantee that no unknown'
    Say '  binary gets run. Settle OPERATOR-DECISION-TOR-KEY.md first; running the'
    Say '  onion steps before that decision would be making the decision.'
    Say ''
    Record -Step 'steps 4-5 (onion)' -Verdict 'REFUSED' -Detail 'no approved Tor build; see OPERATOR-DECISION-TOR-KEY.md'
}

# ---------------------------------------------------------------------------
# The dry run, which is the default.
# ---------------------------------------------------------------------------
if (-not $Authorized) {
    Say '  DRY RUN. NOTHING WAS SENT AND NO SOCKET WAS OPENED.'
    Say ''
    Say '  With -Authorized, and a -Target, this would do exactly three things:'
    Say ''
    Say ("    step 1   open a TCP connection to {0}:{1}, then close it." -f `
        $(if ($Target -eq '') { '<target>' } else { $Target }), $P2PPort)
    Say '             Nothing is written to that socket.'
    Say ''
    Say ("    step 2   open a TCP connection to {0}:{1} and write these bytes:" -f `
        $(if ($Target -eq '') { '<target>' } else { $Target }), $ObservePort)
    Say ''
    Say '               GET /status HTTP/1.1'
    Say ("               Host: {0}:{1}" -f $(if ($Target -eq '') { '<target>' } else { $Target }), $ObservePort)
    Say '               Connection: close'
    Say ''
    Say '             and read the reply. No other header is sent, because the'
    Say "             observer's single Content-Length depends on that."
    Say ''
    Say "    step 3   read the peer count out of step 2's reply. No extra request."
    Say ''
    Say '  It sends nothing else. No transaction, no block, no mining request, no'
    Say '  wallet of any kind, and no write to the far end.'
    Say ''
    Say '  Re-run with -Authorized -Target <host> when you have decided to.'
    Say ''
    if ($EvidenceFile -ne '') {
        Add-Content -LiteralPath $EvidenceFile -Value (($script:Lines.ToArray() -join "`r`n") + "`r`n")
        Say ("  plan appended to {0}" -f $EvidenceFile)
    }
    exit $script:EXIT_NOTHING
}

if ($Target -eq '') {
    Say '  REFUSED: -Authorized was given and -Target was not.'
    Say '  There is no default bootstrap host in this script. A diagnostic that'
    Say '  guessed which host to contact would be contacting a host nobody chose.'
    exit $script:EXIT_BADINPUT
}

# ---------------------------------------------------------------------------
# STEP 1 -- is the host up at all?
# ---------------------------------------------------------------------------
Say '-- STEP 1: is the bootstrap host accepting TCP at all? --'
$step1Ok = $false
$c = New-Object System.Net.Sockets.TcpClient
try {
    $iar = $c.BeginConnect($Target, $P2PPort, $null, $null)
    if (-not $iar.AsyncWaitHandle.WaitOne($TimeoutMs, $false)) {
        Say ("  NO ANSWER within {0} ms." -f $TimeoutMs)
        Record -Step 'step 1 (tcp)' -Verdict 'FAIL' -Detail ("no answer within {0} ms" -f $TimeoutMs)
    } else {
        $c.EndConnect($iar)
        $step1Ok = $c.Connected
        if ($step1Ok) {
            Say ("  CONNECTED to {0}:{1}. Nothing was written to the socket." -f $Target, $P2PPort)
            Record -Step 'step 1 (tcp)' -Verdict 'PASS' -Detail ("connected to {0}:{1}" -f $Target, $P2PPort)
        } else {
            Say '  the connection attempt returned without connecting.'
            Record -Step 'step 1 (tcp)' -Verdict 'FAIL' -Detail 'returned without connecting'
        }
    }
} catch {
    Say ("  REFUSED OR UNREACHABLE: {0}" -f $_.Exception.Message)
    Record -Step 'step 1 (tcp)' -Verdict 'FAIL' -Detail $_.Exception.Message
} finally {
    try { $c.Close() } catch { }
}
Say ''
if (-not $step1Ok) {
    Say '  STOPPING HERE, and the result is still worth having.'
    Say '  The advertised bootstrap does not accept a plain TCP connection. That is'
    Say '  not a Tor problem and no Tor decision would change it. It is a launch'
    Say '  blocker: a participant running the distribution would see nothing happen.'
    Say ''
}

# ---------------------------------------------------------------------------
# STEP 2 -- does a NODE answer, and is it THIS chain?
# ---------------------------------------------------------------------------
$status = $null
$rawReply = ''
if ($step1Ok) {
    Say '-- STEP 2: does a node answer, and is it this chain? --'
    $c2 = New-Object System.Net.Sockets.TcpClient
    try {
        $iar2 = $c2.BeginConnect($Target, $ObservePort, $null, $null)
        if (-not $iar2.AsyncWaitHandle.WaitOne($TimeoutMs, $false)) {
            Say ("  the observer port did not answer within {0} ms." -f $TimeoutMs)
            Record -Step 'step 2 (status)' -Verdict 'FAIL' -Detail 'observer port did not answer'
        } else {
            $c2.EndConnect($iar2)
            $ns = $c2.GetStream()
            $ns.ReadTimeout = $TimeoutMs
            $ns.WriteTimeout = $TimeoutMs
            # The minimal request. No Accept, no User-Agent, no TE: anything
            # extra and this is no longer the request a peer makes.
            $req = ("GET /status HTTP/1.1`r`nHost: {0}:{1}`r`nConnection: close`r`n`r`n" -f $Target, $ObservePort)
            $rb = [System.Text.Encoding]::ASCII.GetBytes($req)
            $ns.Write($rb, 0, $rb.Length)
            $ns.Flush()
            $ms = New-Object System.IO.MemoryStream
            $buf = New-Object byte[] 8192
            while ($true) {
                $n = 0
                try { $n = $ns.Read($buf, 0, $buf.Length) } catch { break }
                if ($n -le 0) { break }
                $ms.Write($buf, 0, $n)
                if ($ms.Length -gt 1048576) { break }   # a status page is small
            }
            $rawReply = [System.Text.Encoding]::UTF8.GetString($ms.ToArray())
        }
    } catch {
        Say ("  the observer port could not be read: {0}" -f $_.Exception.Message)
        Record -Step 'step 2 (status)' -Verdict 'FAIL' -Detail $_.Exception.Message
    } finally {
        try { $c2.Close() } catch { }
    }

    if ($rawReply -ne '') {
        Say '  RAW REPLY, verbatim:'
        foreach ($l in ($rawReply -split "`r?`n")) { Say ('    | ' + $l) }
        Say ''
        $body = ''
        $split = $rawReply.IndexOf("`r`n`r`n")
        if ($split -ge 0) { $body = $rawReply.Substring($split + 4) }
        $statusLine = ($rawReply -split "`r?`n")[0]
        if ($statusLine -notmatch '^HTTP/1\.[01] 200') {
            Say ("  the reply is not a 200: {0}" -f $statusLine)
            Record -Step 'step 2 (status)' -Verdict 'FAIL' -Detail ("status line: {0}" -f $statusLine)
        } else {
            try { $status = $body | ConvertFrom-Json } catch { $status = $null }
            if ($null -eq $status) {
                Say '  the reply was a 200 and its body is not JSON this script can read.'
                Record -Step 'step 2 (status)' -Verdict 'FAIL' -Detail 'body did not parse as JSON'
            } else {
                $gotNet = ''
                $gotGen = ''
                try { $gotNet = [string]$status.network } catch { $gotNet = '' }
                try { $gotGen = [string]$status.genesis } catch { $gotGen = '' }
                if ($gotGen -eq '') { try { $gotGen = [string]$status.genesishash } catch { $gotGen = '' } }
                Say ("  network : {0}" -f $(if ($gotNet -eq '') { '(absent)' } else { $gotNet }))
                Say ("  genesis : {0}" -f $(if ($gotGen -eq '') { '(absent)' } else { $gotGen }))
                Say ''
                if ($gotGen -ne '' -and $gotGen -ne $ExpectGenesis) {
                    Say '  WRONG CHAIN. This is WORSE THAN NO REPLY.'
                    Say '  The advertised host is serving a different chain, so a participant'
                    Say "  who connected would sync someone else's history and believe it."
                    Say '  This is an urgent blocker and it is not a connectivity problem.'
                    Record -Step 'step 2 (status)' -Verdict 'BLOCKER' `
                        -Detail ("genesis {0}, expected {1}" -f $gotGen, $ExpectGenesis)
                } elseif ($gotNet -ne '' -and $gotNet -ne $ExpectNetwork) {
                    Say ("  WRONG NETWORK NAME: {0}, expected {1}." -f $gotNet, $ExpectNetwork)
                    Record -Step 'step 2 (status)' -Verdict 'BLOCKER' `
                        -Detail ("network {0}, expected {1}" -f $gotNet, $ExpectNetwork)
                } elseif ($gotGen -eq '') {
                    Say '  the reply names no genesis, so which chain it serves was not established.'
                    Say '  A status reading that cannot identify its chain is not evidence that the'
                    Say '  host is on this one.'
                    Record -Step 'step 2 (status)' -Verdict 'FAIL' -Detail 'no genesis in the reply'
                } else {
                    Say '  A node answered, and it is this chain.'
                    Record -Step 'step 2 (status)' -Verdict 'PASS' `
                        -Detail ("network {0}, genesis {1}" -f $gotNet, $gotGen)
                }
            }
        }
    } elseif (@($script:Steps.ToArray() | Where-Object { $_.Step -eq 'step 2 (status)' }).Count -eq 0) {
        Say '  no bytes came back from the observer port.'
        Record -Step 'step 2 (status)' -Verdict 'FAIL' -Detail 'no bytes returned'
    }
    Say ''
} else {
    Record -Step 'step 2 (status)' -Verdict 'NOT RUN' -Detail 'step 1 did not pass'
    Record -Step 'step 3 (peers)'  -Verdict 'NOT RUN' -Detail 'step 1 did not pass'
}

# ---------------------------------------------------------------------------
# STEP 3 -- does it have peers of its own?
# ---------------------------------------------------------------------------
if ($step1Ok) {
    Say '-- STEP 3: does the bootstrap host have peers of its own? --'
    if ($null -eq $status) {
        Say '  not established: step 2 produced no reading to take a peer count from.'
        Say '  This script does NOT fall back to the RPC port: that needs credentials'
        Say '  it has not been given, and a diagnostic that asked for them would be'
        Say '  a diagnostic that handles secrets.'
        Record -Step 'step 3 (peers)' -Verdict 'NOT RUN' -Detail 'no status reading'
    } else {
        $peers = $null
        foreach ($f in @('peers', 'peercount', 'numpeers', 'connections')) {
            try { if ($null -ne $status.$f) { $peers = $status.$f; break } } catch { }
        }
        if ($null -eq $peers) {
            Say '  the status reply carries no peer count.'
            Say '  UNKNOWN, recorded as unknown. It is not recorded as zero: a field'
            Say '  that is absent and a field that says zero are different facts, and'
            Say '  only one of them is a finding.'
            Record -Step 'step 3 (peers)' -Verdict 'UNKNOWN' -Detail 'no peer count in /status'
        } else {
            $pn = -1
            if ($peers -is [array]) { $pn = @($peers).Count } else { try { $pn = [int]$peers } catch { $pn = -1 } }
            Say ("  peers: {0}" -f $pn)
            if ($pn -eq 0) {
                Say '  ZERO PEERS. A bootstrap host with no peers cannot introduce anyone'
                Say '  to anything. The network is one node and the distribution advertises'
                Say '  a dead end. Not a software blocker; there is nothing to test against.'
                Record -Step 'step 3 (peers)' -Verdict 'BLOCKER' -Detail 'zero peers'
            } elseif ($pn -lt 0) {
                Say '  the peer field could not be read as a number or a list.'
                Record -Step 'step 3 (peers)' -Verdict 'UNKNOWN' -Detail 'unreadable peer field'
            } else {
                Say '  It has peers.'
                Record -Step 'step 3 (peers)' -Verdict 'PASS' -Detail ("{0} peer(s)" -f $pn)
            }
        }
    }
    Say ''
}

# ---------------------------------------------------------------------------
# The verdict table
# ---------------------------------------------------------------------------
Say '-- RESULT --'
foreach ($s in $script:Steps.ToArray()) {
    Say ('  {0,-20} {1,-9} {2}' -f $s.Step, $s.Verdict, $s.Detail)
}
Say ''
$blockers = @($script:Steps.ToArray() | Where-Object { $_.Verdict -eq 'BLOCKER' -or $_.Verdict -eq 'FAIL' })
$code = $script:EXIT_OK
if (@($blockers).Count -gt 0) {
    $code = $script:EXIT_BLOCKER
    Say ("  {0} step(s) did not pass. Steps 4 to 6 are not worth running until they do." -f @($blockers).Count)
} else {
    Say '  Steps 1 to 3 passed. The remaining unknowns are the onion layer (steps 4'
    Say '  and 5, which need the Tor key decision) and the package itself (step 6).'
}
Say ''
Say '  Nothing was sent except one TCP connect per step and one HTTP GET. No'
Say '  transaction, no mining, no block, no wallet, no write to the far end, and'
Say "  no change to anything on the other side."
Say ''

if ($EvidenceFile -ne '') {
    Add-Content -LiteralPath $EvidenceFile -Value (($script:Lines.ToArray() -join "`r`n") + "`r`n")
    Write-Host ("  transcript appended to {0}" -f $EvidenceFile)
}
Write-Host ("diagnostic: steps={0} blockers={1}" -f $script:Steps.Count, @($blockers).Count)
exit $code
