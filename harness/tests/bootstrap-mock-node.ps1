#requires -Version 5.1
<#
.SYNOPSIS
    A loopback stand-in for a Veltris bootstrap host, for testing the
    connectivity diagnostic without touching any network.

.DESCRIPTION
    Two raw TCP listeners on 127.0.0.1: one that only accepts (the p2p port,
    which the diagnostic connects to and does not write to) and one that
    answers a single HTTP request with whatever this script was told to send
    (the observer port).

    RAW SOCKETS, NOT HttpListener. HttpListener needs a URL reservation for
    anything but the current user's localhost prefix, and -- more to the point
    -- it would write its own headers. The diagnostic's whole reason for
    sending a minimal GET is that the real observer's framing depends on which
    headers arrive, so the mock has to be able to send a malformed or
    unexpected reply on purpose.

    It serves until -Seconds elapses and then exits, so a test that fails
    cannot leave a listener behind.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][int]$P2PPort,
    [Parameter(Mandatory = $true)][int]$ObservePort,
    # A FILE holding the exact bytes to answer the observer request with.
    # A file rather than a string parameter, because Start-Process joins its
    # ArgumentList with spaces: a reply containing CRLF and spaces arrives as
    # a handful of separate positional arguments, the mock fails to start, and
    # every test then measures a closed port instead of what it meant to.
    # (That is exactly what happened on the first run of this suite.)
    # When empty, a 200 with a plausible status body is sent.
    [Parameter(Mandatory = $false)][AllowEmptyString()][string]$ReplyFile = '',
    [switch]$NoP2P,
    [switch]$NoObserver,
    [Parameter(Mandatory = $false)][int]$Seconds = 30,
    [Parameter(Mandatory = $false)][string]$ReadyFile = ''
)

$ErrorActionPreference = 'Stop'
$addr = [System.Net.IPAddress]::Parse('127.0.0.1')

$p2p = $null
$obs = $null
if (-not $NoP2P) {
    $p2p = New-Object System.Net.Sockets.TcpListener($addr, $P2PPort)
    $p2p.Start()
}
if (-not $NoObserver) {
    $obs = New-Object System.Net.Sockets.TcpListener($addr, $ObservePort)
    $obs.Start()
}

$reply = ''
if ($ReplyFile -ne '' -and [System.IO.File]::Exists($ReplyFile)) {
    $reply = [System.IO.File]::ReadAllText($ReplyFile)
}
if ($reply -eq '') {
    $body = '{"network":"veltris-public-testnet-1","genesis":"005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab","height":1200,"peers":3}'
    $reply = ("HTTP/1.1 200 OK`r`nContent-Type: application/json`r`nContent-Length: {0}`r`n`r`n{1}" -f `
              ([System.Text.Encoding]::UTF8.GetByteCount($body)), $body)
}
$replyBytes = [System.Text.Encoding]::UTF8.GetBytes($reply)

if ($ReadyFile -ne '') { [System.IO.File]::WriteAllText($ReadyFile, 'ready') }

$deadline = [datetime]::UtcNow.AddSeconds($Seconds)
try {
    while ([datetime]::UtcNow -lt $deadline) {
        $did = $false
        if ($null -ne $p2p -and $p2p.Pending()) {
            $s = $p2p.AcceptTcpClient()
            try { $s.Close() } catch { }
            $did = $true
        }
        if ($null -ne $obs -and $obs.Pending()) {
            $s = $obs.AcceptTcpClient()
            try {
                $ns = $s.GetStream()
                $ns.ReadTimeout = 2000
                # Read the request headers and discard them: what the
                # diagnostic sends is asserted by the diagnostic's own tests,
                # and this mock's job is only to answer.
                $buf = New-Object byte[] 4096
                try { $null = $ns.Read($buf, 0, $buf.Length) } catch { }
                $ns.Write($replyBytes, 0, $replyBytes.Length)
                $ns.Flush()
            } catch { } finally { try { $s.Close() } catch { } }
            $did = $true
        }
        if (-not $did) { Start-Sleep -Milliseconds 25 }
    }
} finally {
    if ($null -ne $p2p) { try { $p2p.Stop() } catch { } }
    if ($null -ne $obs) { try { $obs.Stop() } catch { } }
}
exit 0
