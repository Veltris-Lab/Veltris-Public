# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Veltris - PRIVATE BETA monitoring dashboard (Windows PowerShell).
#
# Lightweight, read-only dashboard for the beta seed/miner fleet. Reads only the
# public /health and /hashrate JSON (and /metrics if present). Prints NO wallet
# information and no raw IPs (nodes are labeled by index).
#
# RPC binds to localhost on seeds; to watch a remote seed, open an SSH tunnel and
# pass the local endpoint (see docs/Seed-Operator-Handbook.md).
#
# Metrics: height, chain work, peers, blocks/hour, est. hashrate, mempool,
# storage format, ready, uptime, restart count (observed via uptime resets),
# RPC latency, and - when run ON a node host with -Local - CPU/RAM/disk.
# P2P latency and fork/orphan counts are best-effort (not exposed by RPC).
#
# Usage:
#   pwsh deploy/beta-monitor.ps1 -Rpcs "127.0.0.1:8945,127.0.0.1:8955" -Once
#   pwsh deploy/beta-monitor.ps1 -Rpcs "..." -IntervalSeconds 15 -Iterations 0   # loop forever
#   pwsh deploy/beta-monitor.ps1 -Rpcs "127.0.0.1:8945" -Local                    # add host CPU/RAM/disk

param(
  [Parameter(Mandatory = $true)][string]$Rpcs,
  [int]$IntervalSeconds = 15,
  [int]$Iterations = 1,
  [switch]$Once,
  [switch]$Local
)
$ErrorActionPreference = "Stop"
if ($Once) { $Iterations = 1 }
$endpoints = $Rpcs.Split(",") | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" }
$prev = @{}   # ep -> @{ height; t; uptime; restarts }

function Get-Json($url) {
  try { return Invoke-RestMethod -Uri $url -TimeoutSec 5 -Method Get } catch { return $null }
}
function Get-RssBytes($ep) {
  try {
    $m = (Invoke-WebRequest -Uri "http://$ep/metrics" -TimeoutSec 5 -UseBasicParsing).Content
    foreach ($ln in $m -split "`n") {
      if ($ln -match '^veltris_process_rss_bytes\s+(\d+)') { return [int64]$Matches[1] }
    }
  } catch {}
  return $null
}
function HumanBytes($b) {
  if ($null -eq $b) { return "n/a" }
  if ($b -ge 1GB) { return ("{0:N1}G" -f ($b/1GB)) }
  if ($b -ge 1MB) { return ("{0:N0}M" -f ($b/1MB)) }
  return ("{0:N0}K" -f ($b/1KB))
}

for ($iter = 0; ($Iterations -le 0) -or ($iter -lt $Iterations); $iter++) {
  if ($iter -gt 0) { Start-Sleep -Seconds $IntervalSeconds }
  $rows = @(); $now = Get-Date; $i = 0
  foreach ($ep in $endpoints) {
    $i++
    $t0 = Get-Date
    $h = Get-Json "http://$ep/health"
    $rpcMs = [math]::Round(((Get-Date) - $t0).TotalMilliseconds, 0)
    $row = [ordered]@{ label = "node$i"; up = ($null -ne $h) }
    if ($h) {
      $hr = Get-Json "http://$ep/hashrate"
      $rss = Get-RssBytes $ep
      # blocks/hour + restart detection from previous sample
      $bph = "n/a"; $restarts = 0
      if ($prev.ContainsKey($ep)) {
        $p = $prev[$ep]
        $dt = ($now - $p.t).TotalSeconds
        if ($dt -gt 0) { $bph = [math]::Round((([int64]$h.height - $p.height) / $dt) * 3600, 1) }
        $restarts = $p.restarts
        if ([int64]$h.uptime_secs -lt [int64]$p.uptime) { $restarts++ }   # uptime reset => restarted
      }
      $prev[$ep] = @{ height = [int64]$h.height; t = $now; uptime = [int64]$h.uptime_secs; restarts = $restarts }
      $row.network   = $h.chain_id
      $row.height    = [int64]$h.height
      $row.work      = "$($h.chain_work)"
      $row.peers     = [int]$h.peer_count
      $row.mempool   = [int]$h.mempool_count
      $row.fmt       = "v$($h.storage_format_version)"
      $row.ready     = [bool]$h.ready
      $row.uptime    = [int64]$h.uptime_secs
      $row.restarts  = $restarts
      $row.bph       = $bph
      $row.hps       = if ($hr) { [math]::Round([double]$hr.estimated_hashrate_hps, 1) } else { "n/a" }
      $row.rpc_ms    = $rpcMs
      $row.rss       = HumanBytes $rss
      if ($h.chain_id -ne "veltris-beta") { $row.warn = "NOT-BETA:$($h.chain_id)" }
    }
    $rows += , $row
  }

  Clear-Host 2>$null
  Write-Host ("=== Veltris beta monitor  " + ($now.ToString("u")) + "  (RPC-only; no wallet data) ===")
  $upRows = @($rows | Where-Object { $_.up })
  $maxH = if ($upRows.Count) { ($upRows | ForEach-Object { $_.height } | Measure-Object -Maximum).Maximum } else { 0 }
  Write-Host ("fleet: {0}/{1} up | tip height {2} | ready {3}/{4}" -f `
    $upRows.Count, $endpoints.Count, $maxH, @($upRows | Where-Object { $_.ready }).Count, $upRows.Count)
  Write-Host ("{0,-6} {1,-7} {2,-9} {3,-5} {4,-5} {5,-4} {6,-5} {7,-8} {8,-6} {9,-8} {10,-7} {11,-6}" -f `
    "node","height","work","peers","mem","fmt","ready","hps","bph","uptime(s)","rpc_ms","rss")
  foreach ($r in $rows) {
    if ($r.up) {
      $w = ""; if ($r.warn) { $w = "  [" + $r.warn + "]" }
      Write-Host ("{0,-6} {1,-7} {2,-9} {3,-5} {4,-5} {5,-4} {6,-5} {7,-8} {8,-6} {9,-8} {10,-7} {11,-6}{12}" -f `
        $r.label,$r.height,$r.work,$r.peers,$r.mempool,$r.fmt,$r.ready,$r.hps,$r.bph,$r.uptime,$r.rpc_ms,$r.rss,$w)
    } else {
      Write-Host ("{0,-6} UNREACHABLE" -f $r.label)
    }
  }
  # Fork/orphan and P2P latency are not exposed by node RPC (best-effort).
  Write-Host "note: fork/orphan counts + P2P latency are best-effort (not exposed by RPC); observed restarts inferred from uptime resets."
  if ($Local) {
    # Host CPU / RAM / disk for the machine running this monitor (a seed host).
    try {
      $cpu = [math]::Round((Get-CimInstance Win32_Processor | Measure-Object -Property LoadPercentage -Average).Average, 0)
      $os  = Get-CimInstance Win32_OperatingSystem
      $ramPct = [math]::Round((1 - ($os.FreePhysicalMemory / $os.TotalVisibleMemorySize)) * 100, 0)
      $disk = Get-PSDrive -PSProvider FileSystem | Where-Object { $_.Used -ne $null } |
        Select-Object -First 1 @{n="pct";e={[math]::Round($_.Used/($_.Used+$_.Free)*100,0)}}
      Write-Host ("host: CPU {0}% | RAM {1}% | disk {2}%" -f $cpu, $ramPct, $disk.pct)
    } catch { Write-Host "host: CPU/RAM/disk unavailable" }
  } else {
    Write-Host "host CPU/RAM/disk: pass -Local when running ON a node host (per-process RSS shown as 'rss')."
  }
}
