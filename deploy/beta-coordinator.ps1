# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Veltris - PRIVATE BETA coordinator monitor (Windows PowerShell).
#
# Aggregates non-sensitive operational status across the beta seed nodes (and
# any other beta RPC endpoints you can reach, e.g. via SSH tunnels). Reports:
# reachable nodes, beta height, chain work, peers, mempool, recent block rate,
# estimated hashrate, readiness, and version + storage-format distribution.
#
# It reads ONLY the public /health and /hashrate JSON. It never reads wallet
# files, private keys, balances, or personal identity, and prints no IP
# addresses (endpoints are labeled by index only in the summary).
#
# RPC binds to localhost on seeds; to reach a remote seed, open an SSH tunnel
# first (see docs/Beta-Seed-Deployment.md) and pass the local tunnel endpoint.
#
# Usage:
#   pwsh deploy/beta-coordinator.ps1 -Rpcs "127.0.0.1:8945,127.0.0.1:8955,127.0.0.1:8965"
#   pwsh deploy/beta-coordinator.ps1 -Rpcs "..." -SampleSeconds 30

param(
  [Parameter(Mandatory = $true)][string]$Rpcs,
  [int]$SampleSeconds = 20,
  [switch]$Json
)

$ErrorActionPreference = "Stop"
$endpoints = $Rpcs.Split(",") | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" }

function Get-Health($ep) {
  try {
    return Invoke-RestMethod -Uri "http://$ep/health" -TimeoutSec 5 -Method Get
  } catch {
    return $null
  }
}
function Get-Hashrate($ep) {
  try {
    $h = Invoke-RestMethod -Uri "http://$ep/hashrate" -TimeoutSec 5 -Method Get
    return [double]$h.estimated_hashrate_hps
  } catch {
    return $null
  }
}

# --- First sample ---
$first = @{}
$nodes = @()
$i = 0
foreach ($ep in $endpoints) {
  $i++
  $h = Get-Health $ep
  $node = [ordered]@{ label = "node$i"; reachable = ($null -ne $h) }
  if ($h) {
    $first[$ep] = @{ height = [int64]$h.height; t = (Get-Date) }
    $node.network    = $h.network
    $node.chain_id   = $h.chain_id
    $node.ready      = [bool]$h.ready
    $node.height     = [int64]$h.height
    $node.chain_work = "$($h.chain_work)"
    $node.peers      = [int]$h.peer_count
    $node.mempool    = [int]$h.mempool_count
    $node.version    = "$($h.build_version)+$($h.git_commit)"
    $node.storage_fmt= "v$($h.storage_format_version)"
    $node.hashrate   = Get-Hashrate $ep
    # Warn loudly if a node is NOT on the beta network.
    if ($h.chain_id -ne "veltris-beta") {
      $node.WARNING = "NOT on beta (chain_id=$($h.chain_id))"
    }
  }
  $nodes += ,$node
}

# --- Second sample for block rate ---
if ($SampleSeconds -gt 0) { Start-Sleep -Seconds $SampleSeconds }
$rates = @()
$i = 0
foreach ($ep in $endpoints) {
  $i++
  if (-not $first.ContainsKey($ep)) { continue }
  $h = Get-Health $ep
  if ($h) {
    $dt = ((Get-Date) - $first[$ep].t).TotalSeconds
    $dh = [int64]$h.height - $first[$ep].height
    if ($dt -gt 0) { $rates += ($dh / $dt) }
  }
}

# --- Aggregate ---
$reach     = @($nodes | Where-Object { $_.reachable })
$heights   = @($reach | ForEach-Object { $_.height })
$maxHeight = if ($heights.Count) { ($heights | Measure-Object -Maximum).Maximum } else { 0 }
$works     = @($reach | ForEach-Object { [double]$_.chain_work })
$maxWork   = if ($works.Count) { ($works | Measure-Object -Maximum).Maximum } else { 0 }
$totPeers  = ($reach | ForEach-Object { $_.peers } | Measure-Object -Sum).Sum
$totMem    = ($reach | ForEach-Object { $_.mempool } | Measure-Object -Sum).Sum
$hps       = @($reach | ForEach-Object { $_.hashrate } | Where-Object { $_ -ne $null })
$maxHps    = if ($hps.Count) { ($hps | Measure-Object -Maximum).Maximum } else { 0 }
$blockRate = if ($rates.Count) { ($rates | Measure-Object -Maximum).Maximum } else { 0 }
# Group projected scalars (Group-Object does not read hashtable keys as
# properties in Windows PowerShell 5.1).
$verDist   = @($reach | ForEach-Object { $_.version })     | Group-Object | ForEach-Object { "$($_.Name)=$($_.Count)" }
$fmtDist   = @($reach | ForEach-Object { $_.storage_fmt }) | Group-Object | ForEach-Object { "$($_.Name)=$($_.Count)" }
# "Active miners where observable": nodes advancing height or reporting hashrate.
$miningNodes = @($reach | Where-Object { $_.hashrate -gt 0 }).Count

if ($Json) {
  [pscustomobject]@{
    reachable = $reach.Count; total = $endpoints.Count
    beta_height = $maxHeight; chain_work = "$maxWork"
    total_peers = $totPeers; mempool = $totMem
    block_rate_bps = [math]::Round($blockRate, 4)
    est_hashrate_hps = [math]::Round($maxHps, 2)
    mining_nodes_observable = $miningNodes
    version_distribution = $verDist
    storage_format_distribution = $fmtDist
    nodes = $nodes
  } | ConvertTo-Json -Depth 5
  return
}

Write-Host "=== Veltris private-beta coordinator ($(Get-Date -Format u)) ==="
Write-Host ("reachable seeds:   {0} / {1}" -f $reach.Count, $endpoints.Count)
Write-Host ("beta height:       {0}" -f $maxHeight)
Write-Host ("chain work (max):  {0}" -f $maxWork)
Write-Host ("connected peers:   {0} (sum across nodes)" -f $totPeers)
Write-Host ("mempool size:      {0} tx (sum)" -f $totMem)
Write-Host ("recent block rate: {0:N4} blocks/sec (over {1}s)" -f $blockRate, $SampleSeconds)
Write-Host ("est. hashrate:     {0:N2} H/s (max reported)" -f $maxHps)
Write-Host ("mining nodes:      {0} (observable: hashrate > 0)" -f $miningNodes)
Write-Host ("readiness:         {0}/{1} ready" -f @($reach | Where-Object { $_.ready }).Count, $reach.Count)
Write-Host ("versions:          {0}" -f ($verDist -join ", "))
Write-Host ("storage formats:   {0}" -f ($fmtDist -join ", "))
Write-Host "--- per node ---"
foreach ($n in $nodes) {
  if ($n.reachable) {
    $w = ""
    if ($n.WARNING) { $w = "  [$($n.WARNING)]" }
    Write-Host ("  {0}  h={1,-6} work={2,-8} peers={3} mempool={4} ready={5} {6} {7}{8}" -f `
      $n.label, $n.height, $n.chain_work, $n.peers, $n.mempool, $n.ready, $n.version, $n.storage_fmt, $w)
  } else {
    Write-Host ("  {0}  UNREACHABLE" -f $n.label)
  }
}
if ($reach.Count -eq 0) { Write-Host "no reachable beta nodes - check tunnels/endpoints." }
