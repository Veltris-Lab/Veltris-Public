# ===========================================================================
# chainview.tests.ps1 -- VeltrisChainView.ps1, offline, with no node.
#
# Every input is a STRING: a /status body or a node.toml text. Nothing here
# opens a socket, starts a process or touches the operator's folder, which is
# why it needs no authorization and can run on every change.
#
# The expected economics are the approved crate's: 100 VLTR initial reward,
# halving every 210,000 blocks, last reward at height 940,000, 8 decimals,
# 40,000,000 VLTR cap, 100-block coinbase maturity.
# ===========================================================================

[CmdletBinding()]
param([Parameter(Mandatory = $true)][string]$ComponentPath)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

. $ComponentPath

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object System.Collections.Generic.List[string]

function Test-Id {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [string]$Detail = ''
    )
    if ($script:Ids -contains $Id) { throw "duplicate test id $Id" }
    [void]$script:Ids.Add($Id)
    if ($Ok) { $script:Pass++ } else {
        $script:Fail++
        Write-Host ('  FAIL  {0}  {1}' -f $Id, $What)
        if ($Detail -ne '') { Write-Host ('          ' + $Detail) }
    }
}
function Test-Eq {
    param([string]$Id, [string]$What, $Got, $Want)
    Test-Id -Id $Id -What $What -Ok ([string]$Got -ceq [string]$Want) `
        -Detail ("got  [{0}]`r`n          want [{1}]" -f $Got, $Want)
}

Write-Host ''
Write-Host '=== VELTRIS CHAIN VIEW -- OFFLINE, NO NODE, NO NETWORK ==='

# --- C1xx the fixed economics --------------------------------------------
$k = Get-VeltrisChainConstants
Test-Eq 'C101' 'one VLTR is 100,000,000 Stardust' $k.StardustPerVltr 100000000
Test-Eq 'C102' 'the supply cap is 40,000,000 VLTR' $k.MaxSupplyVltr 40000000
Test-Eq 'C103' 'which is 4,000,000,000,000,000 Stardust' $k.MaxSupplyStardust 4000000000000000
Test-Id 'C104' 'and the two agree' ($k.MaxSupplyVltr * $k.StardustPerVltr -eq $k.MaxSupplyStardust)
Test-Eq 'C105' 'the initial reward is 100 VLTR' $k.InitialRewardStardust 10000000000
Test-Eq 'C106' 'halving every 210,000 blocks' $k.HalvingInterval 210000
Test-Eq 'C107' 'the last rewarded height is 940,000' $k.FinalSubsidyHeight 940000
Test-Eq 'C108' 'coinbase maturity is 100 blocks' $k.CoinbaseMaturity 100
Test-Eq 'C109' 'eight decimals' $k.Decimals 8

# --- C2xx amounts, in integer arithmetic ---------------------------------
Test-Eq 'C201' 'one Stardust' (Format-VeltrisAmount -Stardust 1) '0.00000001'
Test-Eq 'C202' 'one VLTR' (Format-VeltrisAmount -Stardust 100000000) '1.00000000'
Test-Eq 'C203' 'zero' (Format-VeltrisAmount -Stardust 0) '0.00000000'
Test-Eq 'C204' 'trailing zeroes are kept' (Format-VeltrisAmount -Stardust 150000000) '1.50000000'
Test-Eq 'C205' 'the whole supply' (Format-VeltrisAmount -Stardust 4000000000000000) '40000000.00000000'
Test-Eq 'C206' 'one Stardust short of the cap' (Format-VeltrisAmount -Stardust 3999999999999999) '39999999.99999999'
Test-Eq 'C207' 'the largest Int64' (Format-VeltrisAmount -Stardust 9223372036854775807) '92233720368.54775807'
Test-Eq 'C208' 'a negative amount keeps its sign' (Format-VeltrisAmount -Stardust -150000000) '-1.50000000'
Test-Eq 'C209' 'text is refused rather than rendered as zero' (Format-VeltrisAmount -Stardust 'soon') '(not a number)'
# THE POINT OF INTEGER ARITHMETIC, STATED CORRECTLY.
#
# This suite first asserted that the supply cap is past 2^53. It is not:
# 4,000,000,000,000,000 is well under 9,007,199,254,740,992, so the cap itself
# is exactly representable as a double. That assertion was wrong and is
# replaced by the two reasons that are true.
Test-Id 'C210' 'the cap itself DOES fit exactly in a double' (
    [int64]$k.MaxSupplyStardust -lt [int64][math]::Pow(2, 53))
# Reason one: a u64 amount in general does not fit, and Int64 is the type the
# fields are read as.
Test-Id 'C210b' 'but the largest Int64 is far past it' (
    [int64]::MaxValue -gt [int64][math]::Pow(2, 53))
# Reason two, and the one that actually bit: [int64] of an integer division
# ROUNDS. This is the defect C204 caught, asserted directly so it cannot come
# back unnoticed.
Test-Id 'C210c' 'and [int64]($a / $b) rounds rather than truncating' (
    [int64](150000000 / 100000000) -eq 2)
Test-Id 'C210d' 'while Get-VeltrisIntDiv truncates, as integer division does' (
    (Get-VeltrisIntDiv -Dividend 150000000 -Divisor 100000000).Quotient -eq 1)
Test-Id 'C210e' 'and the same for the era boundary that halved a reward' (
    ([int64](209999 / 210000) -eq 1) -and
    ((Get-VeltrisIntDiv -Dividend 209999 -Divisor 210000).Quotient -eq 0))
Test-Eq 'C211' 'and the low digits survive' (Format-VeltrisAmount -Stardust 4000000000000001) '40000000.00000001'

# --- C3xx the block reward -----------------------------------------------
Test-Eq 'C301' 'genesis mints nothing' (Get-VeltrisBlockReward -Height 0).RewardStardust 0
Test-Eq 'C302' 'height 1 pays the initial 100 VLTR' (Get-VeltrisBlockReward -Height 1).RewardStardust 10000000000
Test-Eq 'C303' 'and so does the last block of era 0' (Get-VeltrisBlockReward -Height 210000).RewardStardust 10000000000
Test-Eq 'C304' 'the first block of era 1 pays half' (Get-VeltrisBlockReward -Height 210001).RewardStardust 5000000000
Test-Eq 'C305' 'era 1 is reported as era 1' (Get-VeltrisBlockReward -Height 210001).Era 1
Test-Eq 'C306' 'era 2 pays a quarter' (Get-VeltrisBlockReward -Height 420001).RewardStardust 2500000000
Test-Eq 'C307' 'era 4 pays 6.25 VLTR' (Get-VeltrisBlockReward -Height 840001).RewardStardust 625000000
Test-Eq 'C308' 'the last rewarded height still pays' (Get-VeltrisBlockReward -Height 940000).RewardStardust 625000000
Test-Eq 'C309' 'one height past it pays nothing' (Get-VeltrisBlockReward -Height 940001).RewardStardust 0
Test-Id 'C310' 'and says why' ((Get-VeltrisBlockReward -Height 940001).Reason -match 'Block rewards end at height 940000')
Test-Eq 'C311' 'a negative height is not a height' (Get-VeltrisBlockReward -Height -5).RewardStardust 0
Test-Id 'C312' 'the reward is a halving, so era 0 to 4 are exact' (
    (Get-VeltrisBlockReward -Height 1).RewardStardust -eq 16 * (Get-VeltrisBlockReward -Height 840001).RewardStardust)
# A whole-chain sum, which is the only check that ties the reward schedule to
# the 40,000,000 cap rather than asserting them separately.
$total = 0L
for ($era = 0; $era -lt 5; $era++) {
    $h = 1L + $era * 210000L
    $r = (Get-VeltrisBlockReward -Height $h).RewardStardust
    $blocks = 210000L
    if ($era -eq 4) { $blocks = 940000L - 4L * 210000L }   # 100000
    $total += $r * $blocks
}
Test-Eq 'C313' 'the five eras issue exactly 40,000,000 VLTR' $total 4000000000000000
Test-Eq 'C314' 'which is the cap to the Stardust' $total $k.MaxSupplyStardust

# --- C4xx coinbase maturity ----------------------------------------------
# tip + 1 >= height + 100, so a coin at 150 needs tip >= 249.
Test-Eq 'C401' 'at tip 248 a coin from 150 needs one more block' (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 248).BlocksRemaining 1
Test-Id 'C402' 'and is not mature' (-not (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 248).Mature)
Test-Id 'C403' 'at tip 249 it is mature' ((Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 249).Mature)
Test-Eq 'C404' 'with nothing remaining' (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 249).BlocksRemaining 0
Test-Eq 'C405' 'at the paying block itself, 100 blocks remain' (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 149).BlocksRemaining 100
Test-Id 'C406' 'the one-block case reads as a sentence, not a number' (
    (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 248).UserMessage -ceq 'One more block and this coin can be spent.')
Test-Id 'C407' 'a mature coin says it can be spent now' (
    (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 300).UserMessage -match 'can be spent now')
Test-Id 'C408' 'and the waiting case names the 100-block rule' (
    (Get-VeltrisMaturityView -CoinHeight 150 -TipHeight 200).UserMessage -match '100 blocks after the block that paid it')
Test-Eq 'C409' 'remaining never goes negative' (Get-VeltrisMaturityView -CoinHeight 1 -TipHeight 999999).BlocksRemaining 0

# --- C5xx the sync view ---------------------------------------------------
$goodBody = @'
{"synchronized":true,"last_peer_answered_secs":3,"header_pulls_answered":12,
 "relay_sessions_completed":4,"network":"veltris-public-testnet-1",
 "version":"0.1.37","genesis":"005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab",
 "height":1200,"tip":"aabb","issuance":1234500000000,"mempool_txs":2,
 "peers_configured":1,"connections":1,"uptime_secs":3600,
 "p2p":{},"relay":{},"sample_micros":42}
'@
$reading = $goodBody | ConvertFrom-Json
$v = Get-VeltrisSyncView -Reading $reading
Test-Id 'C501' 'a real reading is reported' ($v.Ok)
Test-Eq 'C502' 'the height is carried through' $v.Height 1200
Test-Id 'C503' 'caught up is true' ($v.Synchronized)
Test-Eq 'C504' 'the connected peer count' $v.PeersConnected 1
Test-Eq 'C505' 'the configured peer count' $v.PeersConfigured 1
Test-Eq 'C506' 'the mempool size' $v.MempoolTxs 2
Test-Eq 'C507' 'issuance formats with eight decimals' $v.IssuanceVltr '12345.00000000'
Test-Eq 'C508' 'the supply is the fixed cap' $v.SupplyVltr '40000000.00000000'
# 1,234,500,000,000 Stardust is 12,345 VLTR. 12345 / 40,000,000 = 0.0308...%,
# which truncates to 3 basis points and renders as 0.03%. This suite first
# expected 0.30% -- an arithmetic error of mine, not of the component.
Test-Eq 'C509' 'the issued fraction is exact' $v.IssuedPercentText '0.03%'
Test-Id 'C509b' 'and it really is 12,345 of 40,000,000 VLTR' (
    $v.IssuanceStardust -eq 12345L * 100000000L)
Test-Eq 'C510' 'the next block pays the era-0 reward' $v.NextRewardVltr '100.00000000'
Test-Eq 'C511' 'with a peer and caught up, no warning' @($v.Warnings).Count 0
Test-Id 'C512' 'and the sentence says so' ($v.UserMessage -match 'Caught up at height 1200, with 1 peer')

# Zero peers: "synchronized" is reported AND called out.
$noPeers = ($goodBody -replace '"connections":1', '"connections":0') | ConvertFrom-Json
$v2 = Get-VeltrisSyncView -Reading $noPeers
Test-Id 'C513' 'zero peers produces a warning' (@($v2.Warnings).Count -ge 1)
Test-Id 'C514' 'which says it has caught up with nobody' (
    (@($v2.Warnings) -join ' ') -match 'caught up with nobody')
Test-Id 'C515' 'and the headline no longer claims peers' ($v2.UserMessage -match 'no peers are connected')

# Still catching up, with peers.
$behind = ($goodBody -replace '"synchronized":true', '"synchronized":false') | ConvertFrom-Json
$v3 = Get-VeltrisSyncView -Reading $behind
Test-Id 'C516' 'not caught up is said plainly' ($v3.UserMessage -match 'Still catching up')

# Issuance above the cap is a refusal-grade warning, not a rendered number.
$over = ($goodBody -replace '"issuance":1234500000000', '"issuance":4000000000000001') | ConvertFrom-Json
$v4 = Get-VeltrisSyncView -Reading $over
Test-Id 'C517' 'issuance above the cap is called out' (
    (@($v4.Warnings) -join ' ') -match 'more than the whole supply')
Test-Id 'C518' 'and the cap is described as fixed' (
    (@($v4.Warnings) -join ' ') -match 'supply cap is fixed')

# A missing field warns on its own and does not fail the whole view.
$missing = '{"synchronized":true,"network":"x","genesis":"y","tip":"z","height":5}' | ConvertFrom-Json
$v5 = Get-VeltrisSyncView -Reading $missing
Test-Id 'C519' 'a reading missing optional fields still reports' ($v5.Ok)
Test-Eq 'C520' 'with the absent counts at zero' $v5.MempoolTxs 0
Test-Id 'C521' 'and the zero-peer warning present' ((@($v5.Warnings) -join ' ') -match 'no connected peers')
Test-Id 'C522' 'a null reading reports nothing rather than throwing' (
    -not (Get-VeltrisSyncView -Reading $null).Ok)

# The printed lines come from the view, so they cannot disagree with it.
$lines = @(Format-VeltrisChainLines -View $v)
Test-Id 'C523' 'the lines name the height from the view' (($lines -join "`n") -match 'height         : 1200')
Test-Id 'C524' 'and the issuance from the view' (($lines -join "`n") -match [regex]::Escape($v.IssuanceVltr))
Test-Id 'C525' 'and the next reward from the view' (($lines -join "`n") -match [regex]::Escape($v.NextRewardVltr))
Test-Id 'C526' 'a view that is not Ok prints nothing to read' (
    (@(Format-VeltrisChainLines -View (Get-VeltrisSyncView -Reading $null)) -join ' ') -match 'no reading to show')
Test-Id 'C527' 'the zero-peer warning is printed' (
    (@(Format-VeltrisChainLines -View $v2) -join ' ') -match 'WARNING')

# --- C6xx TOML section scoping -- the table-blind trap -------------------
$toml = @'
network = "veltris-public-testnet-1"

[services]
observe_enabled = true
observe_port = 29446
observe_bind = "127.0.0.1"

[mining]
enabled = false
payout_address = ""
max_hashes_per_round = 31
coinbase_tag = "veltris-node/1"

[hardening]
enabled = true
max_connections = 128
'@
Test-Eq 'C601' 'mining.enabled is read from [mining]' (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'enabled') 'false'
Test-Eq 'C602' 'hardening.enabled is read from [hardening]' (Get-VeltrisTomlValue -Text $toml -Section 'hardening' -Key 'enabled') 'true'
Test-Id 'C603' 'and the two are different values in one file' (
    (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'enabled') -cne
    (Get-VeltrisTomlValue -Text $toml -Section 'hardening' -Key 'enabled'))
Test-Eq 'C604' 'a quoted string loses its quotes' (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'coinbase_tag') 'veltris-node/1'
Test-Eq 'C605' 'an empty quoted string is empty, not absent' (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'payout_address') ''
Test-Id 'C606' 'an absent key is $null, which is not the same as empty' (
    $null -eq (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'nosuchkey'))
Test-Id 'C607' 'an absent table yields nothing' (
    $null -eq (Get-VeltrisTomlValue -Text $toml -Section 'nosuchtable' -Key 'enabled'))
Test-Eq 'C608' 'a key name is matched case-sensitively' `
    ([string]($null -eq (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'Enabled'))) 'True'
# THE TRAP ITSELF: a whole-file regex reports mining ON for this file.
Test-Id 'C609' 'a whole-file regex for "enabled = true" DOES match this file' (
    $toml -match '(?m)^\s*enabled = true\s*$')
Test-Id 'C610' 'and the scoped read still says mining is off' (
    (Get-VeltrisTomlValue -Text $toml -Section 'mining' -Key 'enabled') -ceq 'false')

# --- C7xx the mining view -------------------------------------------------
$m = Test-VeltrisMiningView -NodeTomlText $toml
Test-Eq 'C701' 'mining is Off' $m.State 'Off'
Test-Id 'C702' 'and not enabled' (-not $m.Enabled)
Test-Id 'C703' 'despite [hardening] enabled = true in the same file' ($toml -match '(?m)^enabled = true$')
Test-Eq 'C704' 'max_hashes_per_round is read as a number' $m.MaxHashesPerRound 31
Test-Eq 'C705' 'the coinbase tag is read' $m.CoinbaseTag 'veltris-node/1'
Test-Eq 'C706' 'the backend is the CPU one' $m.Backend 'cpu'
Test-Id 'C707' 'GPU mining is NOT claimed validated' (-not $m.GpuValidated)
# C708/C709 USED TO ASSERT the message named "cl.exe" and "fell back to the
# CPU backend". Both were corrected on 2026-11-28 because the claim behind
# them was wrong: cl.exe IS installed (MSVC 19.44 under VS 2022 Community,
# measured compiling and running a program) and nvcc 13.3 is installed, so
# with vcvars64.bat loaded the CUDA backend COMPILES. The old assertions were
# pinning a measurement of the shell as though it were a property of the
# project.
#
# What must stay asserted is the part that is still true and still matters:
# the GPU backend is NOT VALIDATED, and the message must not let anyone read
# "it compiles" as "it works".
Test-Id 'C708' 'the message says the GPU backend is not validated, not that it does not compile' `
    ($m.GpuMessage -match 'NOT been validated' -and $m.GpuMessage -notmatch 'not been compiled')
Test-Id 'C709' 'and it names what validation would mean: mining, hashrate, a block' `
    ($m.GpuMessage -match 'hashrate' -and $m.GpuMessage -match 'block has been found')
Test-Id 'C709b' 'and it does not claim GPU mining works' `
    ($m.GpuMessage -match 'do not believe any claim that GPU mining works')
Test-Id 'C709c' 'and it still tells a participant to treat mining as CPU only' `
    ($m.GpuMessage -match 'CPU only')

$onToml = $toml -replace '(?m)^enabled = false$', 'enabled = true'
$m2 = Test-VeltrisMiningView -NodeTomlText $onToml
Test-Eq 'C710' 'mining switched on is reported as On' $m2.State 'On'
Test-Id 'C711' 'and that it would pay this wallet with no payout set' ($m2.UserMessage -match 'own address')

$onWithPayout = $onToml -replace 'payout_address = ""', 'payout_address = "pvltr1xyz"'
$m3 = Test-VeltrisMiningView -NodeTomlText $onWithPayout
Test-Eq 'C712' 'a payout address is read' $m3.PayoutAddress 'pvltr1xyz'
Test-Id 'C713' 'and named in the sentence' ($m3.UserMessage -match 'pvltr1xyz')

$noTable = "network = `"x`"`r`n`r`n[hardening]`r`nenabled = true`r`n"
$m4 = Test-VeltrisMiningView -NodeTomlText $noTable
Test-Eq 'C714' 'no [mining] table is Absent, not Off' $m4.State 'Absent'
Test-Id 'C715' 'and says mining is off by the program default' ($m4.UserMessage -match 'off by the program')
Test-Id 'C716' 'without claiming to have read a setting' ($m4.UserMessage -notmatch 'enabled')

$blankEnabled = "[mining]`r`npayout_address = `"`"`r`n"
$m5 = Test-VeltrisMiningView -NodeTomlText $blankEnabled
Test-Eq 'C717' 'a [mining] table with no enabled is Unreadable' $m5.State 'Unreadable'
Test-Id 'C718' 'and is NOT treated as off' (-not $m5.Enabled -and $m5.State -cne 'Off')
Test-Id 'C719' 'and says that is not the same as off' ($m5.UserMessage -match 'not the same as off')

$junkEnabled = "[mining]`r`nenabled = maybe`r`n"
$m6 = Test-VeltrisMiningView -NodeTomlText $junkEnabled
Test-Eq 'C720' 'a non-boolean enabled is Unreadable' $m6.State 'Unreadable'
Test-Id 'C721' 'and the value is quoted back' ($m6.UserMessage -match "'maybe'")
Test-Id 'C722' 'and it is not treated as off' ($m6.UserMessage -match 'Nothing here will treat it as off')
Test-Id 'C722b' 'and the state is not Off either' ($m6.State -cne 'Off' -and -not $m6.Enabled)

$capitalTrue = "[mining]`r`nenabled = True`r`n"
Test-Eq 'C723' 'TOML booleans are lowercase, so True is Unreadable' (Test-VeltrisMiningView -NodeTomlText $capitalTrue).State 'Unreadable'

# --- C8xx deriving the status address ------------------------------------
$u = Get-VeltrisObserveUrlFromToml -NodeTomlText $toml
Test-Id 'C801' 'a status address follows from the configuration' ($u.Ok)
Test-Eq 'C802' 'and it is the bind address and port from [services]' $u.Url 'http://127.0.0.1:29446/status'

$off = $toml -replace 'observe_enabled = true', 'observe_enabled = false'
$u2 = Get-VeltrisObserveUrlFromToml -NodeTomlText $off
Test-Id 'C803' 'a switched-off status surface offers no address' (-not $u2.Ok)
Test-Id 'C804' 'and says it is switched off' ($u2.Reason -match 'switched off')

$noPort = $toml -replace 'observe_port = 29446', 'observe_port = later'
$u3 = Get-VeltrisObserveUrlFromToml -NodeTomlText $noPort
Test-Id 'C805' 'an unreadable port offers no address' (-not $u3.Ok)
Test-Id 'C806' 'and names the field' ($u3.Reason -match 'observe_port')

$badPort = $toml -replace 'observe_port = 29446', 'observe_port = 70000'
$u4 = Get-VeltrisObserveUrlFromToml -NodeTomlText $badPort
Test-Id 'C807' 'a port out of range is refused' (-not $u4.Ok)
Test-Id 'C808' 'with the value quoted' ($u4.Reason -match '70000')

$nameBind = $toml -replace 'observe_bind = "127.0.0.1"', 'observe_bind = "localhost"'
$u5 = Get-VeltrisObserveUrlFromToml -NodeTomlText $nameBind
Test-Id 'C809' 'a hostname bind is refused, as the program refuses it' (-not $u5.Ok)
Test-Id 'C810' 'and says the program itself refuses it' ($u5.Reason -match 'program itself refuses')

$anyBind = $toml -replace 'observe_bind = "127.0.0.1"', 'observe_bind = "0.0.0.0"'
$u6 = Get-VeltrisObserveUrlFromToml -NodeTomlText $anyBind
Test-Id 'C811' 'bound to every interface still gives a readable address' ($u6.Ok)
Test-Eq 'C812' 'on the loopback address' $u6.Url 'http://127.0.0.1:29446/status'
Test-Id 'C813' 'and says why it chose that' ($u6.Reason -match 'bound to every interface')

$v6Bind = $toml -replace 'observe_bind = "127.0.0.1"', 'observe_bind = "::1"'
$u7 = Get-VeltrisObserveUrlFromToml -NodeTomlText $v6Bind
Test-Id 'C814' 'an IPv6 literal is bracketed' ($u7.Ok -and $u7.Url -ceq 'http://[::1]:29446/status')

$noServices = "[mining]`r`nenabled = false`r`n"
$u8 = Get-VeltrisObserveUrlFromToml -NodeTomlText $noServices
Test-Id 'C815' 'no [services] table offers no address' (-not $u8.Ok)
Test-Id 'C816' 'and does not guess one' ($u8.Url -ceq '')

# The template the candidate actually ships must work through this.
$tplPath = Join-Path (Split-Path -Parent (Split-Path -Parent $ComponentPath)) 'components\node.toml.public-testnet-tor-template'
if ([System.IO.File]::Exists($tplPath)) {
    $tpl = [System.IO.File]::ReadAllText($tplPath)
    $ut = Get-VeltrisObserveUrlFromToml -NodeTomlText $tpl
    Test-Id 'C817' 'the shipped template yields a status address' ($ut.Ok) $ut.Reason
    Test-Eq 'C818' 'at the template''s own port' $ut.Url 'http://127.0.0.1:29446/status'
    $mt = Test-VeltrisMiningView -NodeTomlText $tpl
    Test-Eq 'C819' 'and the shipped template has mining OFF' $mt.State 'Off'
    Test-Eq 'C820' 'with no payout address recorded' $mt.PayoutAddress ''
    Test-Eq 'C821' 'and max_hashes_per_round at the profile value' $mt.MaxHashesPerRound 31
} else {
    Test-Id 'C817' 'the shipped template is where it is expected' $false "not at $tplPath"
}

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ('  unique test ids : ' + $script:Ids.Count)
Write-Host ('  passed          : ' + $script:Pass)
Write-Host ('  failed          : ' + $script:Fail)
Write-Host ''
if ($script:Fail -gt 0) { exit 1 }
exit 0
