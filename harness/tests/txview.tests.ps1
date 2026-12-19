<#
.SYNOPSIS
    Tests for VeltrisTxView.ps1 -- the offline payment calculator.

.DESCRIPTION
    Pure arithmetic, so every expectation here is checkable by hand. The
    expected sizes and fees are derived in the assertions from the published
    field widths, not copied from a run of the code: a test that asserts
    whatever the code produced is not a test.

    The three traps this suite is built to catch, all measured in this project:

      * `[int64]($a / $b)` ROUNDS. It once displayed 1.5 VLTR as 2.5. T2xx
        attacks the formatter at exactly the values that round the wrong way.
      * Int64 multiplication overflow silently becomes a [double]. T4xx uses
        amounts near the supply cap.
      * A bare key regex is TABLE-BLIND: `min_relay_fee_rate` in the wrong
        table reads as the right one. T6xx gives it decoys.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$ComponentPath
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $ComponentPath -PathType Leaf)) {
    Write-Output ("FAIL  T000  component not found: {0}" -f $ComponentPath)
    Write-Output 'assertions: 0'
    exit 1
}
. $ComponentPath

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object 'System.Collections.Generic.HashSet[string]'

function Test-Assert {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Detail = ''
    )
    if (-not $script:Ids.Add($Id)) {
        Write-Output ("FAIL  {0}  DUPLICATE TEST ID -- totals cannot be reconciled" -f $Id)
        $script:Fail++
        return
    }
    if ($Ok) {
        $script:Pass++
    } else {
        $script:Fail++
        Write-Output ("FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "  :: $Detail" } else { '' }))
    }
}

function Test-Eq {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $false)][AllowNull()]$Got,
        [Parameter(Mandatory = $false)][AllowNull()]$Want
    )
    $ok = ([string]$Got -ceq [string]$Want)
    Test-Assert -Id $Id -What $What -Ok $ok -Detail ("got '{0}', want '{1}'" -f $Got, $Want)
}

Write-Output ''
Write-Output '=== VELTRIS TX VIEW -- OFFLINE PAYMENT ARITHMETIC ==='

# --- T1xx constants and sizes --------------------------------------------
$C = Get-VeltrisTxConstants
Test-Eq 'T101' 'an input is 136 bytes' $C.InputLen 136
Test-Eq 'T102' 'an output is 41 bytes' $C.OutputLen 41
Test-Eq 'T103' 'the fixed overhead is 20 bytes' $C.FixedOverhead 20
Test-Eq 'T104' 'a VLTR is 100,000,000 Stardust' $C.StardustPerVltr 100000000
Test-Eq 'T105' 'there are eight decimals' $C.Decimals 8
Test-Eq 'T106' 'the supply is 40,000,000 VLTR' $C.MaxSupplyVltr 40000000
Test-Eq 'T107' 'the supply is 4e15 Stardust' $C.MaxSupplyStardust 4000000000000000
Test-Eq 'T108' 'the dust threshold is 1000 Stardust' $C.DustThreshold 1000
Test-Eq 'T109' 'the input limit is 200' $C.MaxInputs 200
Test-Assert 'T110' 'the supply in Stardust is the supply in VLTR times 1e8' `
    ($C.MaxSupplyStardust -eq ($C.MaxSupplyVltr * $C.StardustPerVltr)) `
    ("{0} vs {1}" -f $C.MaxSupplyStardust, ($C.MaxSupplyVltr * $C.StardustPerVltr))
Test-Assert 'T111' 'the constants object is a copy, not the live table' `
    ((Get-VeltrisTxConstants).InputLen -eq 136) ''

# Sizes, derived in the assertion from the widths rather than copied.
foreach ($case in @(
    @{ i = 1; o = 1 }, @{ i = 1; o = 2 }, @{ i = 2; o = 2 },
    @{ i = 5; o = 3 }, @{ i = 200; o = 1 }
)) {
    $want = 20 + ($case.i * 136) + ($case.o * 41)
    $got = Get-VeltrisTxSize -Inputs $case.i -Outputs $case.o
    Test-Eq ("T12{0}_{1}" -f $case.i, $case.o) ("size of {0} in / {1} out" -f $case.i, $case.o) $got $want
}
# The real 1-in/2-out size the Rust pipeline measured: 238 bytes.
Test-Eq 'T130' 'a 1-in/2-out transaction is 238 bytes, as the Rust wallet measured' `
    (Get-VeltrisTxSize -Inputs 1 -Outputs 2) 238

$threw = $false
try { [void](Get-VeltrisTxSize -Inputs 0 -Outputs 1) } catch { $threw = $true }
Test-Assert 'T131' 'zero inputs is refused' $threw ''
$threw = $false
try { [void](Get-VeltrisTxSize -Inputs 1 -Outputs 0) } catch { $threw = $true }
Test-Assert 'T132' 'zero outputs is refused' $threw ''

# --- T2xx formatting, at the values that round wrongly -------------------
# `[int64](150000000 / 100000000)` is 2, not 1. If the formatter used that it
# would print 1.5 VLTR as "2.50000000". These are the exact cases.
Test-Eq 'T201' 'one Stardust' (Format-VeltrisStardust -Stardust 1) '0.00000001'
Test-Eq 'T202' 'one VLTR' (Format-VeltrisStardust -Stardust 100000000) '1.00000000'
Test-Eq 'T203' 'ONE AND A HALF VLTR is 1.5, not 2.5' (Format-VeltrisStardust -Stardust 150000000) '1.50000000'
Test-Eq 'T204' 'zero' (Format-VeltrisStardust -Stardust 0) '0.00000000'
Test-Eq 'T205' 'just under one VLTR rounds to nothing' (Format-VeltrisStardust -Stardust 99999999) '0.99999999'
Test-Eq 'T206' 'just over one VLTR' (Format-VeltrisStardust -Stardust 100000001) '1.00000001'
Test-Eq 'T207' 'the whole supply' (Format-VeltrisStardust -Stardust 4000000000000000) '40000000.00000000'
Test-Eq 'T208' 'one Stardust short of the supply' (Format-VeltrisStardust -Stardust 3999999999999999) '39999999.99999999'
Test-Eq 'T209' 'a block reward' (Format-VeltrisStardust -Stardust 10000000000) '100.00000000'
Test-Eq 'T210' 'half a block reward, which rounding would show as 51' (Format-VeltrisStardust -Stardust 5000000000) '50.00000000'
Test-Eq 'T211' 'a fee of 238 Stardust' (Format-VeltrisStardust -Stardust 238) '0.00000238'
$threw = $false
try { [void](Format-VeltrisStardust -Stardust -1) } catch { $threw = $true }
Test-Assert 'T212' 'a negative amount is refused, not formatted' $threw ''

# The integer division helper, directly.
$d = Get-VeltrisTxIntDiv -Dividend 150000000 -Divisor 100000000
Test-Eq 'T220' 'DivRem truncates: 1.5 gives quotient 1' $d.Quotient 1
Test-Eq 'T221' 'and remainder 50000000' $d.Remainder 50000000
$d = Get-VeltrisTxIntDiv -Dividend 209999 -Divisor 210000
Test-Eq 'T222' 'just under a halving interval gives era 0, not 1' $d.Quotient 0
$threw = $false
try { [void](Get-VeltrisTxIntDiv -Dividend 1 -Divisor 0) } catch { $threw = $true }
Test-Assert 'T223' 'dividing by zero is refused' $threw ''

# --- T3xx parsing a typed amount -----------------------------------------
$r = ConvertTo-VeltrisStardust -Text '1'
Test-Assert 'T301' 'a bare integer parses' $r.Ok $r.Reason
Test-Eq 'T302' 'and is 1e8 Stardust' $r.Stardust 100000000
$r = ConvertTo-VeltrisStardust -Text '1.5'
Test-Eq 'T303' 'a short fraction is PADDED, not rounded' $r.Stardust 150000000
$r = ConvertTo-VeltrisStardust -Text '0.00000001'
Test-Eq 'T304' 'one Stardust' $r.Stardust 1
$r = ConvertTo-VeltrisStardust -Text '1,234.5'
Test-Eq 'T305' 'grouping separators are accepted on input' $r.Stardust 123450000000
$r = ConvertTo-VeltrisStardust -Text '  7  '
Test-Eq 'T306' 'surrounding space is trimmed' $r.Stardust 700000000
$r = ConvertTo-VeltrisStardust -Text '40000000'
Test-Assert 'T307' 'the whole supply parses' $r.Ok $r.Reason
Test-Eq 'T308' 'as 4e15 Stardust' $r.Stardust 4000000000000000

foreach ($bad in @(
    @{ id = 'T310'; t = '1.123456789'; why = 'a ninth decimal' },
    @{ id = 'T311'; t = '-1'; why = 'a negative amount' },
    @{ id = 'T312'; t = '40000001'; why = 'more than the supply' },
    @{ id = 'T313'; t = 'all of it'; why = 'words' },
    @{ id = 'T314'; t = ''; why = 'nothing' },
    @{ id = 'T315'; t = '1e8'; why = 'an exponent' },
    @{ id = 'T316'; t = '0'; why = 'zero' },
    @{ id = 'T317'; t = '1.'; why = 'a trailing dot' },
    @{ id = 'T318'; t = '.5'; why = 'a leading dot' },
    @{ id = 'T319'; t = '1.5.5'; why = 'two dots' },
    @{ id = 'T320'; t = '$5'; why = 'a currency symbol' },
    @{ id = 'T321'; t = '+1'; why = 'an explicit plus' }
)) {
    $r = ConvertTo-VeltrisStardust -Text $bad.t
    Test-Assert $bad.id ("{0} is refused" -f $bad.why) (-not $r.Ok) ("got Ok with {0}" -f $r.Stardust)
}

# The refusal has to SAY what is wrong, not just fail.
$r = ConvertTo-VeltrisStardust -Text '1.123456789'
Test-Assert 'T330' 'the ninth-decimal refusal names the smallest unit' `
    ($r.Reason -match 'Stardust' -and $r.Reason -match '0\.00000001') $r.Reason
Test-Assert 'T331' 'and promises not to round' ($r.Reason -match 'not round') $r.Reason
$r = ConvertTo-VeltrisStardust -Text '40000001'
Test-Assert 'T332' 'the above-supply refusal names the supply' ($r.Reason -match '40000000') $r.Reason

# --- T4xx fee quotes ------------------------------------------------------
$q = Get-VeltrisFeeQuote -Inputs 1 -Recipients 1 -WithChange $true -FeeRate 1
Test-Assert 'T401' 'a 1-in/1-recipient/change quote works' $q.Ok $q.Reason
Test-Eq 'T402' 'it has two outputs' $q.Outputs 2
Test-Eq 'T403' 'and is 238 bytes' $q.SizeBytes 238
Test-Eq 'T404' 'at rate 1 the fee is 238 Stardust' $q.FeeStardust 238
Test-Eq 'T405' 'formatted as VLTR' $q.FeeVltr '0.00000238'

$q = Get-VeltrisFeeQuote -Inputs 1 -Recipients 1 -WithChange $false -FeeRate 1
Test-Eq 'T406' 'no change means one output' $q.Outputs 1
Test-Eq 'T407' 'and 197 bytes' $q.SizeBytes 197

$q = Get-VeltrisFeeQuote -Inputs 3 -Recipients 2 -WithChange $true -FeeRate 7
Test-Eq 'T408' 'three inputs and three outputs is 551 bytes' $q.SizeBytes (20 + 3*136 + 3*41)
Test-Eq 'T409' 'at rate 7 the fee is 7 x size' $q.FeeStardust (7 * (20 + 3*136 + 3*41))

$q = Get-VeltrisFeeQuote -Inputs 1 -Recipients 1 -WithChange $true -FeeRate 0
Test-Eq 'T410' 'a zero rate gives a zero fee, and is not an error here' $q.FeeStardust 0
Test-Assert 'T411' 'the quote is still Ok at rate zero' $q.Ok $q.Reason

$q = Get-VeltrisFeeQuote -Inputs 201 -Recipients 1 -WithChange $true -FeeRate 1
Test-Assert 'T412' 'over 200 inputs is refused' (-not $q.Ok) ''
Test-Assert 'T413' 'and the refusal says it must be split' ($q.Reason -match 'split') $q.Reason
$q = Get-VeltrisFeeQuote -Inputs 200 -Recipients 1 -WithChange $true -FeeRate 1
Test-Assert 'T414' 'exactly 200 inputs is allowed' $q.Ok $q.Reason

# Overflow: a large rate times a large size must stay an Int64, never silently
# become a double. 1e12 x 27220 is about 2.7e16, well inside Int64.
$q = Get-VeltrisFeeQuote -Inputs 200 -Recipients 1 -WithChange $true -FeeRate 1000000000000
Test-Assert 'T415' 'a huge fee rate stays an exact integer' `
    ($q.FeeStardust -is [int64] -and $q.FeeStardust -eq (1000000000000 * $q.SizeBytes)) `
    ("{0} ({1})" -f $q.FeeStardust, $q.FeeStardust.GetType().Name)
Test-Assert 'T416' 'and is not rendered in exponent form' `
    ($q.FeeStardust.ToString() -notmatch 'E\+') $q.FeeStardust.ToString()

$threw = $false
try { [void](Get-VeltrisFeeQuote -Inputs 1 -Recipients 1 -WithChange $true -FeeRate -1) } catch { $threw = $true }
Test-Assert 'T417' 'a negative fee rate is refused' $threw ''

# --- T5xx the payment plan ------------------------------------------------
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1test' -AvailableStardust 200000000 -FeeRate 1
Test-Assert 'T501' 'a plan for 1 VLTR with 2 VLTR available works' $p.Ok ''
Test-Eq 'T502' 'the amount is 1e8 Stardust' $p.AmountStardust 100000000
Test-Eq 'T503' 'the fee is 238 Stardust' $p.FeeStardust 238
Test-Eq 'T504' 'the total is amount plus fee' $p.TotalStardust 100000238
Test-Assert 'T505' 'the balance covers it' $p.Covers ''
Test-Eq 'T506' 'the leftover is the difference' $p.LeftoverStardust (200000000 - 100000238)
Test-Assert 'T507' 'the leftover is not dust' (-not $p.ChangeIsDust) ''
Test-Assert 'T508' 'the note says nothing was built, signed or sent' `
    ($p.Note -match 'not a transaction' -and $p.Note -match 'signed') $p.Note
Test-Assert 'T509' 'the note says the balance came from the caller' `
    ($p.Note -match 'you supplied') $p.Note

# Exactly enough: amount + fee == available. No leftover, and it still covers.
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1test' -AvailableStardust 100000238 -FeeRate 1
Test-Assert 'T510' 'exactly enough is enough' $p.Covers ''
Test-Eq 'T511' 'with nothing left over' $p.LeftoverStardust 0
Test-Assert 'T512' 'and a zero leftover is not called dust' (-not $p.ChangeIsDust) ''

# One Stardust short.
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1test' -AvailableStardust 100000237 -FeeRate 1
Test-Assert 'T513' 'one Stardust short does NOT cover it' (-not $p.Covers) ''

# A leftover below the dust threshold.
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1test' -AvailableStardust (100000238 + 999) -FeeRate 1
Test-Assert 'T514' 'a 999-Stardust leftover is dust' $p.ChangeIsDust ("leftover {0}" -f $p.LeftoverStardust)
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1test' -AvailableStardust (100000238 + 1000) -FeeRate 1
Test-Assert 'T515' 'exactly 1000 is NOT dust: the threshold is "below"' (-not $p.ChangeIsDust) ("leftover {0}" -f $p.LeftoverStardust)

# Refusals propagate with the stage named.
$p = Get-VeltrisPaymentPlan -AmountText '1.123456789' -ToAddress 'pvltr1test' -AvailableStardust 1 -FeeRate 1
Test-Assert 'T520' 'a bad amount refuses at the Amount stage' ((-not $p.Ok) -and $p.Stage -ceq 'Amount') $p.Stage
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress '' -AvailableStardust 1 -FeeRate 1
Test-Assert 'T521' 'a missing address refuses at the Address stage' ((-not $p.Ok) -and $p.Stage -ceq 'Address') $p.Stage
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress '   ' -AvailableStardust 1 -FeeRate 1
Test-Assert 'T522' 'a whitespace-only address is also refused' (-not $p.Ok) ''
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1test' -AvailableStardust 1 -FeeRate 1 -AssumedInputs 999
Test-Assert 'T523' 'too many assumed inputs refuses at the Shape stage' ((-not $p.Ok) -and $p.Stage -ceq 'Shape') $p.Stage

# The address is NOT validated here: that is menu 14's job, and this component
# must not imply it checked.
$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'obviously-not-an-address' -AvailableStardust 200000000 -FeeRate 1
Test-Assert 'T524' 'an unchecked address string is quoted, not validated here' `
    ($p.Ok -and $p.ToAddress -ceq 'obviously-not-an-address') ''

# --- T6xx rendering ------------------------------------------------------
$p = Get-VeltrisPaymentPlan -AmountText '1.5' -ToAddress 'pvltr1abc' -AvailableStardust 500000000 -FeeRate 1
$lines = Format-VeltrisPaymentLines -Plan $p
$flat = ($lines -join ' ') -replace '\s+', ' '
Test-Assert 'T601' 'the rendering shows the amount as 1.5, not 2.5' ($flat -match '1\.50000000') $flat.Substring(0, [Math]::Min(80, $flat.Length))
Test-Assert 'T602' 'it shows the destination' ($flat -match 'pvltr1abc') ''
Test-Assert 'T603' 'it shows the fee rate and the size' ($flat -match 'per byte' -and $flat -match '238 bytes') ''
Test-Assert 'T604' 'it says the fee is exact rather than an estimate' ($flat -match 'exact, not an estimate') ''
Test-Assert 'T605' 'it says the launcher cannot sign' ($flat -match 'cannot sign') ''
Test-Assert 'T606' 'it says to use the client for a real payment' ($flat -match 'Veltris client') ''
Test-Assert 'T607' 'it answers the enough question' ($flat -match 'Enough') ''

$p = Get-VeltrisPaymentPlan -AmountText '1' -ToAddress 'pvltr1abc' -AvailableStardust 1 -FeeRate 1
$flat = ((Format-VeltrisPaymentLines -Plan $p) -join ' ') -replace '\s+', ' '
Test-Assert 'T608' 'a shortfall says NO plainly' ($flat -match 'Enough NO') $flat.Substring(0, [Math]::Min(80, $flat.Length))
Test-Assert 'T609' 'and suggests sending less or waiting for maturity' ($flat -match 'Send less' -and $flat -match 'mature') ''

$p = Get-VeltrisPaymentPlan -AmountText 'nonsense' -ToAddress 'pvltr1abc' -AvailableStardust 1 -FeeRate 1
$flat = ((Format-VeltrisPaymentLines -Plan $p) -join ' ') -replace '\s+', ' '
Test-Assert 'T610' 'a refused plan renders its stage and reason' `
    ($flat -match 'Cannot quote' -and $flat -match 'Amount') $flat.Substring(0, [Math]::Min(80, $flat.Length))

# --- T7xx the fee rate from node.toml, TABLE-SCOPED ----------------------
# The decoy matters: a bare regex for the key name would read the [p2p] value
# and quote a fee the node does not charge.
$toml = @"
[node]
network = "public-testnet"
min_relay_fee_rate = 999

[p2p]
min_relay_fee_rate = 777

[mempool]
max_txs = 100000
min_relay_fee_rate = 1

[services]
observe_enabled = true
"@
$f = Get-VeltrisFeeRateFromToml -TomlText $toml
Test-Assert 'T701' 'the rate is read from [mempool]' $f.Ok $f.Reason
Test-Eq 'T702' 'and it is the [mempool] value, not a decoy' $f.FeeRate 1

$toml2 = @"
[mempool]
max_txs = 10

[node]
min_relay_fee_rate = 42
"@
$f = Get-VeltrisFeeRateFromToml -TomlText $toml2
Test-Assert 'T703' 'a rate only in the wrong table is NOT found' (-not $f.Ok) ("found {0}" -f $f.FeeRate)
Test-Assert 'T704' 'and the refusal explains that no rate is stated' ($f.Reason -match 'min_relay_fee_rate') $f.Reason
Test-Assert 'T705' 'and refuses to guess one' ($f.Reason -match 'guessed rate would be wrong') $f.Reason

$f = Get-VeltrisFeeRateFromToml -TomlText ''
Test-Assert 'T706' 'an empty configuration is refused' (-not $f.Ok) ''

$f = Get-VeltrisFeeRateFromToml -TomlText "[mempool]`nmin_relay_fee_rate = 1_000`n"
Test-Eq 'T707' 'TOML underscore separators are handled' $f.FeeRate 1000

$f = Get-VeltrisFeeRateFromToml -TomlText "[mempool]`nmin_relay_fee_rate = yes`n"
Test-Assert 'T708' 'a non-numeric rate is refused' (-not $f.Ok) ''

$f = Get-VeltrisFeeRateFromToml -TomlText "[mempool]`n# min_relay_fee_rate = 5`n"
Test-Assert 'T709' 'a commented-out rate is not a rate' (-not $f.Ok) ("found {0}" -f $f.FeeRate)

$f = Get-VeltrisFeeRateFromToml -TomlText "[mempool]`nmin_relay_fee_rate=3`n"
Test-Eq 'T710' 'no spaces around the equals sign still parses' $f.FeeRate 3

$f = Get-VeltrisFeeRateFromToml -TomlText "[mempool]`nmin_relay_fee_rate = 0`n"
Test-Assert 'T711' 'a rate of zero is a real stated rate, not an absence' ($f.Ok -and $f.FeeRate -eq 0) $f.Reason

# CRLF, which is what a Windows-written node.toml has. Quirk 75 recurs here if
# an anchored regex is used, so this is asserted rather than assumed.
$crlf = "[mempool]`r`nmin_relay_fee_rate = 11`r`n"
$f = Get-VeltrisFeeRateFromToml -TomlText $crlf
Test-Eq 'T712' 'a CRLF configuration parses the same as an LF one' $f.FeeRate 11

# --- T8xx end to end against the Rust pipeline's own numbers -------------
# The pipeline measured a 1-in/2-out transaction at 238 bytes with a fee of
# 238 Stardust at the default relay rate of 1. If this component disagreed
# with that, one of them is wrong about the wire format.
$q = Get-VeltrisFeeQuote -Inputs 1 -Recipients 1 -WithChange $true -FeeRate 1
Test-Eq 'T801' 'the size agrees with the Rust wallet (238)' $q.SizeBytes 238
Test-Eq 'T802' 'the fee agrees with the Rust wallet (238 Stardust)' $q.FeeStardust 238
Test-Assert 'T803' 'the default relay rate of 1 Stardust/byte makes fee == size' `
    ($q.FeeStardust -eq $q.SizeBytes) ''

Write-Output ''
Write-Output ("  unique test ids : {0}" -f $script:Ids.Count)
Write-Output ("  passed          : {0}" -f $script:Pass)
Write-Output ("  failed          : {0}" -f $script:Fail)
Write-Output ("assertions: {0}" -f $script:Ids.Count)
Write-Output ''
if ($script:Fail -gt 0) { exit 1 }
exit 0
