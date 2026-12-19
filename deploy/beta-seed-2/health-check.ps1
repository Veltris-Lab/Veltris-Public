# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Health + readiness check for beta seed #2. Exit 0 if ready, 1 otherwise.
param([int]$RpcPort=8955)
try {
  $h = Invoke-RestMethod -Uri "http://127.0.0.1:$RpcPort/health" -TimeoutSec 5
  if ($h.chain_id -ne "veltris-beta") { Write-Host "WARN not beta: $($h.chain_id)"; exit 1 }
  Write-Host ("seed2 ready=" + $h.ready + " height=" + $h.height + " peers=" + $h.peer_count + " fmt=v" + $h.storage_format_version + " uptime=" + $h.uptime_secs + "s")
  if ($h.ready) { exit 0 } else { exit 1 }
} catch { Write-Host "seed2 UNREACHABLE on 127.0.0.1:$RpcPort"; exit 1 }
