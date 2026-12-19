# Open the Veltris p2p ports on Windows Firewall -- and only those.
#
# REQUIRES ADMINISTRATOR. Run it in an elevated PowerShell.
#
# Two ports are public and the third is not, and the difference matters:
#
#   28444  headers and block bodies   PUBLIC   consensus data
#   28445  transaction relay          PUBLIC   mempool traffic
#   28446  operator surface           NEVER    chain state, read-only
#   28450  faucet front door          proxy    only on a faucet host
#
# 28446 serves /health, /status, and /metrics. It is read-only -- no wallet, no
# keys, no control, no shutdown -- so exposing it is not a compromise. It is
# still a mistake: it publishes this node's chain state to anyone who asks and
# adds one more thing to point a flood at. Scrape it through an SSH tunnel or a
# private interface. This script never opens it, and -Action Audit reports it
# if something else has.
#
# Examples:
#   .\firewall-node.ps1 -Action Audit                 (no elevation needed)
#   .\firewall-node.ps1 -Action Allow -WhatIf
#   .\firewall-node.ps1 -Action Allow
#   .\firewall-node.ps1 -Action Allow -RemoteAddress 203.0.113.0/24
#   .\firewall-node.ps1 -Action Remove

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('Allow', 'Remove', 'Audit')]
    [string] $Action,

    # Restrict the rules to these sources. 'Any' is what a public seed needs; a
    # private testnet among known hosts should name them instead.
    [string[]] $RemoteAddress = @('Any'),

    [int] $P2pPort = 28444,
    [int] $RelayPort = 28445,
    [int] $ObservePort = 28446,

    [string] $RuleGroup = 'Veltris'
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$rules = @(
    @{ Name = 'Veltris p2p (blocks)'; Port = $P2pPort },
    @{ Name = 'Veltris relay';        Port = $RelayPort }
)

function Test-Elevated {
    $id = [Security.Principal.WindowsIdentity]::GetCurrent()
    (New-Object Security.Principal.WindowsPrincipal($id)).IsInRole(
        [Security.Principal.WindowsBuiltInRole]::Administrator)
}

switch ($Action) {

    'Allow' {
        if (-not (Test-Elevated)) {
            throw "Allow needs Administrator. Re-run this in an elevated PowerShell."
        }
        foreach ($r in $rules) {
            $existing = Get-NetFirewallRule -DisplayName $r.Name -ErrorAction SilentlyContinue
            if ($existing) {
                Write-Host "exists    $($r.Name)"
                continue
            }
            if ($PSCmdlet.ShouldProcess($r.Name, "allow inbound TCP $($r.Port) from $($RemoteAddress -join ',')")) {
                New-NetFirewallRule -DisplayName $r.Name -Group $RuleGroup `
                    -Direction Inbound -Action Allow -Protocol TCP `
                    -LocalPort $r.Port -RemoteAddress $RemoteAddress `
                    -Profile Any | Out-Null
                Write-Host "allowed   $($r.Name)  TCP $($r.Port)  from $($RemoteAddress -join ',')"
            }
        }
        Write-Host ""
        Write-Host "The operator surface on $ObservePort was deliberately NOT opened."
        Write-Host "A rule is not reachability: bind_address in node.toml must also be"
        Write-Host "0.0.0.0, and anything upstream (router, cloud security group) must"
        Write-Host "agree. Prove it from another host, not from this one."
    }

    'Remove' {
        if (-not (Test-Elevated)) {
            throw "Remove needs Administrator. Re-run this in an elevated PowerShell."
        }
        foreach ($r in $rules) {
            $existing = Get-NetFirewallRule -DisplayName $r.Name -ErrorAction SilentlyContinue
            if (-not $existing) { Write-Host "absent    $($r.Name)"; continue }
            if ($PSCmdlet.ShouldProcess($r.Name, "remove")) {
                Remove-NetFirewallRule -DisplayName $r.Name
                Write-Host "removed   $($r.Name)"
            }
        }
    }

    'Audit' {
        # Read-only, so it needs no elevation -- which is the point: the check
        # that matters most should be the one nobody has an excuse to skip.
        Write-Host "Veltris firewall rules on this host:"
        foreach ($r in $rules) {
            $existing = Get-NetFirewallRule -DisplayName $r.Name -ErrorAction SilentlyContinue
            if ($existing) {
                $f = $existing | Get-NetFirewallPortFilter
                $a = $existing | Get-NetFirewallAddressFilter
                Write-Host ("  present  {0}  TCP {1}  from {2}  ({3})" -f `
                        $r.Name, $f.LocalPort, ($a.RemoteAddress -join ','), $existing.Enabled)
            }
            else {
                Write-Host ("  absent   {0}  TCP {1}" -f $r.Name, $r.Port)
            }
        }
        # The finding worth acting on: anything at all that opens 28446.
        $exposed = Get-NetFirewallRule -Direction Inbound -Action Allow -Enabled True -ErrorAction SilentlyContinue |
            Where-Object {
                $ports = ($_ | Get-NetFirewallPortFilter -ErrorAction SilentlyContinue).LocalPort
                $ports -and ($ports -contains "$ObservePort")
            }
        Write-Host ""
        if ($exposed) {
            Write-Host "WARNING: the operator surface port $ObservePort is opened by:"
            $exposed | ForEach-Object { Write-Host "  $($_.DisplayName)" }
            Write-Host "It is read-only, but it publishes this node's chain state. Prefer"
            Write-Host "loopback with an SSH tunnel."
        }
        else {
            Write-Host "The operator surface port $ObservePort is not opened by any rule. Correct."
        }
    }
}
