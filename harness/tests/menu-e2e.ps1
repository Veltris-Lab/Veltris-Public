# ===========================================================================
# menu-e2e.ps1 -- DRIVE THE ACTUAL LAUNCHER ENTRY POINT, NOT ITS FUNCTIONS
#
# Every previous payout test called the action layer directly. That proves the
# functions work and proves NOTHING about whether a participant can reach
# them: the 2026-11-24 review's central finding was exactly that -- the
# fixtures exercised code the .cmd never reached.
#
# So this suite starts launcher.ps1 as a child process, with keystrokes on
# standard input, and asserts on what the launcher PRINTS. It never dot-
# sources anything from the candidate. If a menu key is wired to nothing, or
# wired to the wrong action, or the launcher refuses to start at all, these
# tests fail -- a function-level test cannot fail for any of those reasons.
#
# Standard input is redirected, which the launcher handles with
# [Console]::In.ReadLine() on purpose (see Read-GuardedInput). The cost of
# that is stated in the launcher: the Read-Host branch an operator uses is
# not the branch these tests drive. What IS driven is every decision, every
# guard and every verdict, because none of those sit on either side of the
# reader.
#
# NO REAL WALLET, NO REAL CLIENT, NO NODE, NO TOR. The fixture directory is
# created fresh under the system temp directory and removed at the end. It
# holds a node.toml and nothing else: there is no wallet.vwlt in it, so every
# wallet option correctly reports that there is no wallet, and the validated
# executable is not in the fixture, so every client option correctly reports
# that it is missing. Those refusals are the assertions.
# ===========================================================================

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$CandidateDir,
    [string]$OutFile = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

# The one Windows command-line encoder, shared with the regression runner.
# Dot-sourced rather than copied: this suite starts ~45 child processes and
# the paths it passes them are exactly the case the hand-rolled quoting below
# used to get subtly wrong.
$script:ArgvLib = Join-Path (Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)) 'VeltrisArgv.ps1'
if (-not (Test-Path -LiteralPath $script:ArgvLib -PathType Leaf)) {
    Write-Host ("  FAIL  E000  VeltrisArgv.ps1 not found at {0}" -f $script:ArgvLib)
    Write-Host 'assertions: 0'
    exit 1
}
. $script:ArgvLib

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object System.Collections.Generic.List[string]

function Get-Flat {
    <#
      The launcher's text with every run of whitespace collapsed to one space.

      WHY THIS EXISTS. Write-GuardedResult wraps a reason at 66 characters
      before printing it, so a sentence the component produced as one string
      arrives on the screen split across lines. A regex written against the
      sentence then fails -- not because the launcher said the wrong thing,
      but because the assertion spanned a line wrap. Two tests failed that way
      on the first run of this suite and both were defects in the test.

      Matching against the flattened text asserts WHAT WAS SAID rather than
      how it was laid out. Assertions about layout -- the menu rows, the
      padding -- use $r.Text directly and must keep doing so.
    #>
    param([string]$Text)
    return (($Text -replace '\s+', ' '))
}

function Test-Id {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [string]$Detail = ''
    )
    if ($script:Ids -contains $Id) { throw "duplicate test id $Id -- the totals would double-count it" }
    [void]$script:Ids.Add($Id)
    if ($Ok) {
        $script:Pass++
        Write-Host ('  PASS  {0}  {1}' -f $Id, $What)
    } else {
        $script:Fail++
        Write-Host ('  FAIL  {0}  {1}' -f $Id, $What)
        if ($Detail -ne '') { Write-Host ('          ' + $Detail) }
    }
}

# --- the launcher, driven as a child process ------------------------------
function Invoke-Launcher {
    <#
      Starts launcher.ps1 in a child powershell.exe with $Keys on standard
      input and returns everything it printed plus its native exit code.

      A CHILD PROCESS, deliberately. Dot-sourcing the launcher into this
      session would skip the .cmd's execution path, inherit this session's
      strict-mode and loaded functions, and could not observe an exit code at
      all. It would also be the same mistake the review found.
    #>
    param(
        [Parameter(Mandatory = $true)][string]$LauncherPath,
        [string[]]$Keys = @(),
        [string[]]$ExtraArgs = @()
    )
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = (Join-Path $env:SystemRoot 'System32\WindowsPowerShell\v1.0\powershell.exe')
    $argList = New-Object System.Collections.Generic.List[string]
    foreach ($a in @('-NoProfile', '-NonInteractive', '-ExecutionPolicy', 'Bypass', '-File', $LauncherPath)) {
        [void]$argList.Add($a)
    }
    # -Development for a development package. Required alongside the mode
    # since 2026-11-29 cycle 5, so without it every start here would be the
    # new refusal instead of the menu. Derived from the package's own
    # release-policy.json, not assumed.
    $rpPath = Join-Path (Split-Path -Parent $LauncherPath) 'policy\release-policy.json'
    if (Test-Path -LiteralPath $rpPath -PathType Leaf) {
        $modeNow = ''
        try {
            $modeNow = ([string](((Get-Content -LiteralPath $rpPath -Raw) | ConvertFrom-Json).Mode)).Trim().ToLowerInvariant()
        } catch { $modeNow = '' }
        if ($modeNow -eq 'development' -and -not (@($ExtraArgs) -contains '-Development')) {
            [void]$argList.Add('-Development')
        }
    }
    foreach ($a in @($ExtraArgs)) { [void]$argList.Add($a) }
    # ENCODED BY VeltrisArgv.ps1, not quoted by hand.
    #
    # This used to be `@($args | ForEach-Object { '"' + $_ + '"' }) -join ' '`,
    # which is right for a path with a space and wrong for a value containing
    # a double quote or ending in a backslash: the first escapes the closing
    # quote and swallows the next argument. The correct encoding is the
    # inverse of CommandLineToArgvW and it now lives in one place, tested
    # against a native argv by tests\argument-encoding.tests.ps1.
    $psi.Arguments = (Get-VeltrisWin32CommandLine -Arguments ([string[]]$argList.ToArray()))
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.WorkingDirectory = (Split-Path -Parent $LauncherPath)

    $p = [System.Diagnostics.Process]::Start($psi)
    foreach ($k in @($Keys)) { $p.StandardInput.WriteLine($k) }
    $p.StandardInput.Close()
    # BOTH STREAMS ARE DRAINED CONCURRENTLY. This used to be
    #
    #     $out = $p.StandardOutput.ReadToEnd()
    #     $err = $p.StandardError.ReadToEnd()
    #
    # which is the classic pipe deadlock, and it HAPPENED: on 2026-11-30 this
    # suite stalled twice inside the regression runner, ten minutes each time,
    # with no output and no error.
    #
    # Why: stdout and stderr are separate pipes with separate buffers. While
    # the parent is blocked in StandardOutput.ReadToEnd(), nothing is reading
    # stderr. A child that fills the stderr buffer then blocks on its next
    # write, so it never exits and never closes stdout -- and the parent's
    # ReadToEnd() never returns.
    #
    # AND THE 120-SECOND TIMEOUT BELOW COULD NEVER FIRE, because the deadlock
    # happens on the line BEFORE it. A bounded wait placed after an unbounded
    # read is not a bound. That is why the stall looked like an infinite hang
    # rather than a failed assertion.
    #
    # Reading both asynchronously removes the ordering entirely. The
    # parameterless WaitForExit() afterwards is also required: the timeout
    # overload does not wait for the readers to finish, so without it the
    # text can be short.
    $tOut = $p.StandardOutput.ReadToEndAsync()
    $tErr = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(120000)) {
        try { $p.Kill() } catch { }
        $null = $p.WaitForExit(10000)
        $partial = ''
        try { $partial = $tOut.Result + $tErr.Result } catch { }
        return [pscustomobject]@{ Text = $partial; Exit = -999; TimedOut = $true }
    }
    $p.WaitForExit()
    $out = $tOut.Result
    $err = $tErr.Result
    $code = $p.ExitCode
    $p.Dispose()
    return [pscustomobject]@{ Text = ($out + $err); Exit = $code; TimedOut = $false }
}

# ---------------------------------------------------------------------------
# Fixture
# ---------------------------------------------------------------------------
$cand = [System.IO.Path]::GetFullPath($CandidateDir)
$launcher = Join-Path $cand 'launcher.ps1'
if (-not [System.IO.File]::Exists($launcher)) { throw "no launcher.ps1 in $cand" }

# Rust-generated, from the authoritative crate. Not hand-written.
$GOOD1 = 'pvltr1qq2yvuzaveflxpdrw8tl6zrdq40see2zchkhz9wxpzrg8g4q3t77ftfm9feq'
$GOOD2 = 'pvltr1qpy04996a2yd2lr30rzyzzt4tmszmekmwtf66w88pv7dmtergwn6qsllkzpq'
$MAINNET = 'vltr1qq2yvuzaveflxpdrw8tl6zrdq40see2zchkhz9wxpzrg8g4q3t77ftgyky0s'
# One character of GOOD1 changed: a checksum failure, not a shape failure.
$TYPO = $GOOD1.Substring(0, $GOOD1.Length - 2) + $(if ($GOOD1[$GOOD1.Length - 2] -eq 'e') { 'q' } else { 'e' }) + $GOOD1.Substring($GOOD1.Length - 1)

$fixRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-menu-e2e-' + [guid]::NewGuid().ToString('N').Substring(0, 12))
[void][System.IO.Directory]::CreateDirectory($fixRoot)
$fixWith = Join-Path $fixRoot 'with-payout'
$fixNone = Join-Path $fixRoot 'no-config'
[void][System.IO.Directory]::CreateDirectory($fixWith)
[void][System.IO.Directory]::CreateDirectory($fixNone)

# A node.toml whose [mining] carries a payout and mining = false, and whose
# [hardening] carries enabled = true. The second table is there on purpose: a
# whole-file regex for "enabled = true" matches it and reports mining ON. The
# component must scope the lookup to [mining].
$toml = @(
    '[network]',
    'name = "veltris-public-testnet-1"',
    '',
    '[hardening]',
    'enabled = true',
    '',
    '[mining]',
    'enabled = false',
    ('payout_address = "' + $GOOD1 + '"'),
    ''
) -join "`r`n"
[System.IO.File]::WriteAllText((Join-Path $fixWith 'node.toml'), $toml, (New-Object System.Text.UTF8Encoding($false)))

# --- fixtures for the chain and mining screens ----------------------------
# Full node.toml texts, with a [services] table so the status address can be
# derived, and a [hardening] enabled = true in every one of them so the
# table-blind regex trap is exercised on every path rather than one.
$fixChain = Join-Path $fixRoot 'chain'
$fixObsOff = Join-Path $fixRoot 'observe-off'
$fixMiningOn = Join-Path $fixRoot 'mining-on'
$fixMiningJunk = Join-Path $fixRoot 'mining-junk'
foreach ($d in @($fixChain, $fixObsOff, $fixMiningOn, $fixMiningJunk)) {
    [void][System.IO.Directory]::CreateDirectory($d)
}

$chainToml = @(
    'network = "veltris-public-testnet-1"',
    '',
    '[services]',
    'observe_enabled = true',
    'observe_port = 29446',
    'observe_bind = "127.0.0.1"',
    '',
    '[hardening]',
    'enabled = true',
    'max_connections = 128',
    '',
    # The payment calculator READS the fee rate from here. Without this table
    # it refuses rather than assuming a rate, which is the right behaviour but
    # makes the quote path untestable -- so the fixture states one, as a real
    # node.toml does. The key name appears in no other table in this text, and
    # EA09 asserts the quote really did come from here.
    '[mempool]',
    'min_relay_fee_rate = 1',
    'max_txs = 100000',
    '',
    '[mining]',
    'enabled = false',
    ('payout_address = "' + $GOOD1 + '"'),
    'max_hashes_per_round = 31',
    'coinbase_tag = "veltris-node/1"',
    ''
) -join "`r`n"
[System.IO.File]::WriteAllText((Join-Path $fixChain 'node.toml'), $chainToml, (New-Object System.Text.UTF8Encoding($false)))
$chainTomlHash = (Get-FileHash -LiteralPath (Join-Path $fixChain 'node.toml') -Algorithm SHA256).Hash.ToLowerInvariant()

[System.IO.File]::WriteAllText((Join-Path $fixObsOff 'node.toml'),
    ($chainToml -replace 'observe_enabled = true', 'observe_enabled = false'),
    (New-Object System.Text.UTF8Encoding($false)))

# '\r?$', NOT '$'. These texts are joined with CRLF, and a $-anchored regex
# NEVER matches a CRLF line: $ matches before the \n, and the \r is still in
# the way. The first version used '(?m)^enabled = false$' and matched nothing,
# so BOTH fixtures below were silently identical to the mining-off one --
# which made six assertions fail as though the component could not read a
# mining setting it had never been given.
#
# 'enabled = false' appears only in [mining] in this text, so the replace
# cannot reach [hardening]. That is asserted, not assumed, immediately after.
$onToml = ($chainToml -replace '(?m)^enabled = false\r?$', 'enabled = true')
$junkToml = ($chainToml -replace '(?m)^enabled = false\r?$', 'enabled = maybe')
[System.IO.File]::WriteAllText((Join-Path $fixMiningOn 'node.toml'), $onToml,
    (New-Object System.Text.UTF8Encoding($false)))
[System.IO.File]::WriteAllText((Join-Path $fixMiningJunk 'node.toml'), $junkToml,
    (New-Object System.Text.UTF8Encoding($false)))
# The fixtures must actually differ from the base, or the tests that use them
# measure nothing. Checked here so a silent no-op replace fails loudly.
if ($onToml -ceq $chainToml) { throw 'the mining-on fixture is identical to the base; the replace matched nothing' }
if ($junkToml -ceq $chainToml) { throw 'the mining-junk fixture is identical to the base; the replace matched nothing' }
if ($onToml -notmatch 'enabled = true[\s\S]*enabled = true') { throw 'the mining-on fixture should carry enabled = true in both [hardening] and [mining]' }

Write-Host ''
Write-Host '=== VELTRIS LAUNCHER MENU -- END TO END THROUGH THE REAL ENTRY POINT ==='
Write-Host ('candidate : ' + $cand)
Write-Host ('fixture   : ' + $fixRoot)
Write-Host ''

# ---------------------------------------------------------------------------
# E1xx  the entry point starts at all
# ---------------------------------------------------------------------------
Write-Host '-- E1xx  the entry point --'
$r = Invoke-Launcher -LauncherPath $launcher -ExtraArgs @('-CheckOnly')
Test-Id 'E101' 'launcher.ps1 -CheckOnly exits 0' ($r.Exit -eq 0) ("exit $($r.Exit)")
Test-Id 'E102' 'it verified its policy files against LAUNCHER-MANIFEST.json' ($r.Text -match 'file\(s\) verified against LAUNCHER-MANIFEST\.json')
# THE COUNTS ARE DERIVED FROM THE MANIFESTS, NOT TYPED.
#
# This suite first hard-coded 17 components and 17 probes. Adding an
# eighteenth made both assertions fail against a launcher that was working
# correctly -- the test was out of date, not the code. The expected numbers
# now come from SET-MANIFEST.json, LAUNCHER-MANIFEST.json and the two pin
# files, which are the same files the loader reads, so adding a component
# cannot make this stale again.
$setManifest = [System.IO.File]::ReadAllText((Join-Path $cand 'components\SET-MANIFEST.json')) | ConvertFrom-Json
$expectComponents = @($setManifest.Components).Count
$expectProbes = @($setManifest.Reachability).Count
$expectCandidates = @($setManifest.DeclaredCandidates).Count
$launcherMf = [System.IO.File]::ReadAllText((Join-Path $cand 'LAUNCHER-MANIFEST.json')) | ConvertFrom-Json
$expectPinnedFiles = @($launcherMf.Files).Count
$expectUnreviewedPolicy = @($launcherMf.UnreviewedPolicy).Count
# Recorded now so E823 can prove the suite left the candidate as it found it.
$manifestHashAtStart = (Get-FileHash -LiteralPath (Join-Path $cand 'LAUNCHER-MANIFEST.json') -Algorithm SHA256).Hash.ToLowerInvariant()

Test-Id 'E103' "it reports $expectUnreviewedPolicy of $expectPinnedFiles package files UNREVIEWED" (
    $r.Text -match ('{0} of {1} package file\(s\) are UNREVIEWED candidates' -f $expectUnreviewedPolicy, $expectPinnedFiles))
Test-Id 'E104' "it loaded $expectComponents components, all hash-verified" (
    $r.Text -match ("{0}, all present, all hash-verified" -f $expectComponents))
Test-Id 'E104b' 'and the manifest really declares more than a handful' ($expectComponents -ge 18)
Test-Id 'E105' 'it names the three new components as candidates' (
    ($r.Text -match 'Candidate\s+VeltrisBlake3\.ps1') -and
    ($r.Text -match 'Candidate\s+VeltrisAddressCodec\.ps1') -and
    ($r.Text -match 'Candidate\s+VeltrisPayout\.ps1'))
Test-Id 'E106' 'no component replaced a function' ($r.Text -match '0 replaced during loading')
Test-Id 'E107' 'every component probe is callable' (
    $r.Text -match ("{0} of {1} component probes callable" -f $expectProbes, $expectProbes))
Test-Id 'E107b' 'and there is one probe per component' ($expectProbes -eq $expectComponents)
Test-Id 'E108' 'it drew no menu under -CheckOnly' ($r.Text -match 'No menu was drawn and nothing was run')

# ---------------------------------------------------------------------------
# E2xx  the menu is drawn and the new rows are on it
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E2xx  the menu --'
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('Q')
Test-Id 'E201' 'the menu is drawn and Q quits with 0' ($r.Exit -eq 0) ("exit $($r.Exit)")
Test-Id 'E202' 'row 13 shows the wallet address' ($r.Text -match '13\.\s+Show your wallet address')
Test-Id 'E203' 'row 14 checks an address' ($r.Text -match '14\.\s+Check an address')
Test-Id 'E204' 'row 15 chooses the payout' ($r.Text -match '15\.\s+Choose where mining rewards are paid')
Test-Id 'E205' 'row 19 is the composition screen' ($r.Text -match '19\.\s+Show exactly what this launcher is made of')
Test-Id 'E205b' 'row 16 is the chain view' ($r.Text -match '16\.\s+Show the chain')
Test-Id 'E205c' 'row 17 is the mining view' ($r.Text -match '17\.\s+Show the mining settings')
Test-Id 'E205d' 'row 18 is the payment calculator' ($r.Text -match '18\.\s+Work out what a payment would cost')
# Row 13 reports the MISSING CLIENT, not the missing folder, and that is the
# correct order: Get-VeltrisIntegratedCapabilities tests $client.Matches
# before $dir.Given for every wallet action, because an absent
# veltris-node.exe is the more fundamental blocker and choosing a folder would
# not fix it. This suite first asserted "choose a folder first" here and
# failed; the launcher was right. The assertion now checks the ordering
# against the row the accepted OpenWallet action produces, so the two cannot
# drift apart without this failing.
Test-Id 'E206' 'row 13 reports the missing client, as the wallet rows do' (
    ($r.Text -match '13\.\s+Show your wallet address\s+-- there is no veltris-node\.exe') -and
    ($r.Text -match '6\.\s+Open an existing wallet\s+-- there is no veltris-node\.exe'))
Test-Id 'E207' 'row 15 says to choose a folder first, with no folder given' ($r.Text -match '15\.\s+Choose where mining rewards are paid\s+-- choose a folder first')
Test-Id 'E208' 'row 14 needs no folder and is offered' ($r.Text -notmatch '14\.\s+Check an address[^\r\n]*choose a folder first')

# ---------------------------------------------------------------------------
# E3xx  option 14 -- checking an address, through the menu
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E3xx  option 14, check an address --'
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14', $GOOD1, 'Q')
Test-Id 'E301' 'a Rust-generated public-testnet address is accepted' ($r.Text -match 'ValidatePayout : Pass')
Test-Id 'E302' 'the verdict came from the payout component' ($r.Text -match 'decided by: VeltrisPayout')
Test-Id 'E303' 'the accept says it is NOT proof of ownership' ($r.Text -match 'does not prove the')
Test-Id 'E304' 'and names the private key explicitly' ($r.Text -match 'holds its private key')

$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14', $TYPO, 'Q')
Test-Id 'E305' 'a one-character typo is refused' ($r.Text -match 'ValidatePayout : Refused')
Test-Id 'E306' 'the refusal explains the built-in check' ((Get-Flat $r.Text) -match 'failed its built-in check')
Test-Id 'E307' 'the ownership sentence is NOT printed on a refusal' ($r.Text -notmatch 'holds its private key')

$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14', $MAINNET, 'Q')
Test-Id 'E308' 'a mainnet address is refused on public-testnet' ($r.Text -match 'ValidatePayout : Refused')
Test-Id 'E309' 'the refusal names the required prefix' ((Get-Flat $r.Text) -match 'must start with "pvltr1"')

$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14', ($GOOD1.ToUpperInvariant()), 'Q')
Test-Id 'E310' 'an uppercased address is refused' ($r.Text -match 'ValidatePayout : Refused')
Test-Id 'E311' 'the refusal says addresses are lowercase' ((Get-Flat $r.Text) -match 'all lowercase')

$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14', '', 'Q')
Test-Id 'E312' 'pressing Enter at option 14 checks nothing' ($r.Text -match 'Nothing was entered, so nothing was checked')
Test-Id 'E313' 'and no verdict is printed for it' ($r.Text -notmatch 'ValidatePayout :')

# ---------------------------------------------------------------------------
# E4xx  option 15 -- choosing the payout, through the menu
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E4xx  option 15, choose the payout --'

# 15 with no folder chosen: the guard, not a binding error.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('15', 'Q')
Test-Id 'E401' 'option 15 with no folder says to choose one' ($r.Text -match 'Choose the Veltris folder first, with option 2')
Test-Id 'E402' 'and reads, creates and starts nothing' ($r.Text -match 'Nothing was read, created or started')

# Keep: Enter at the address prompt, with a payout already recorded.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '15', '', 'Q')
Test-Id 'E403' 'the recorded payout is read from the folder''s node.toml' ($r.Text -match 'ReadPayout : Pass')
Test-Id 'E404' 'it prints the address that is recorded now' ($r.Text -match ('Recorded now : ' + [regex]::Escape($GOOD1)))
# Flattened: this sentence is 36 characters into a reason the launcher wraps
# at 66, so it arrives split across two lines. The component produced it as
# one string and that is what is being asserted.
Test-Id 'E405' 'mining is reported OFF despite [hardening] enabled = true' ((Get-Flat $r.Text) -match 'Mining is off, which is the default')
Test-Id 'E405b' 'and the payout was read from the [mining] table' ((Get-Flat $r.Text) -match 'Payout address read from the configuration')
Test-Id 'E406' 'pressing Enter keeps the existing payout' ($r.Text -match 'PlanPayout : Pass')
Test-Id 'E407' 'and says nothing needs changing' ($r.Text -match 'Nothing needs changing, and nothing was changed')

# Replace without confirming: refused.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '15', $GOOD2, 'no', 'Q')
Test-Id 'E408' 'a replacement is refused before it is confirmed' ($r.Text -match 'PlanPayout : Refused')
Test-Id 'E409' 'and it says what would change' ((Get-Flat $r.Text) -match 'change where your mining rewards are paid')
Test-Id 'E410' 'answering anything but YES cancels' ($r.Text -match 'The recorded payout address was not changed')

# Replace WITH the typed YES: planned, and still not written.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '15', $GOOD2, 'YES', 'Q')
Test-Id 'E411' 'a confirmed replacement is planned' ($r.Text -match 'PlanPayout : Planned')
Test-Id 'E412' 'and the launcher says nothing was written' ($r.Text -match 'NOTHING HAS BEEN WRITTEN')
$after = [System.IO.File]::ReadAllText((Join-Path $fixWith 'node.toml'))
Test-Id 'E413' 'node.toml still holds the ORIGINAL payout on disk' ($after -match [regex]::Escape($GOOD1))
Test-Id 'E414' 'and does not hold the requested one' ($after -notmatch [regex]::Escape($GOOD2))

# Wrong network, confirmed: still refused. Confirming is not validating.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '15', $MAINNET, 'YES', 'Q')
Test-Id 'E415' 'a wrong-network address is refused at option 15' ($r.Text -match 'PlanPayout : Refused')
Test-Id 'E416' 'no confirmation is offered for it' ($r.Text -notmatch 'Type YES to change where your mining rewards are paid')
Test-Id 'E417' 'the refusal names the required prefix' ((Get-Flat $r.Text) -match 'must start with "pvltr1"')
$after = [System.IO.File]::ReadAllText((Join-Path $fixWith 'node.toml'))
Test-Id 'E418' 'the recorded payout is untouched after a refusal' ($after -match [regex]::Escape($GOOD1))

# A typo, confirmed: refused for the checksum, not offered a confirmation.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '15', $TYPO, 'YES', 'Q')
Test-Id 'E419' 'a mistyped address is refused at option 15' ($r.Text -match 'PlanPayout : Refused')
Test-Id 'E420' 'the refusal is about the built-in check' ((Get-Flat $r.Text) -match 'failed its built-in check')

# No node.toml: the empty-payout path is an answer, not an error.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixNone, '15', '', 'Q')
Test-Id 'E421' 'with no node.toml the launcher says nothing is recorded' ($r.Text -match 'There is no node.toml in that folder, so nothing is recorded yet')
Test-Id 'E422' 'Enter then means the wallet''s own address is used' ($r.Text -match 'PlanPayout : Pass')
Test-Id 'E423' 'and it says so in words' ((Get-Flat $r.Text) -match 'own address will be used')

# A first address where none was recorded: planned, nothing written.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixNone, '15', $GOOD1, 'Q')
Test-Id 'E424' 'setting a first payout is planned without a confirmation' ($r.Text -match 'PlanPayout : Planned')
Test-Id 'E425' 'and the launcher says nothing was written' ($r.Text -match 'NOTHING HAS BEEN WRITTEN')
Test-Id 'E426' 'no node.toml was created by option 15' (-not [System.IO.File]::Exists((Join-Path $fixNone 'node.toml')))

# ---------------------------------------------------------------------------
# E5xx  option 13 -- the wallet address, and the refusals around it
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E5xx  option 13, the wallet address --'
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '13', 'Q')
Test-Id 'E501' 'option 13 refuses with no wallet in the folder' ($r.Text -match 'OpenWallet : (Refused|Failed)')
Test-Id 'E502' 'the menu row says why before it is pressed' ($r.Text -match '13\.\s+Show your wallet address\s+--')
Test-Id 'E503' 'nothing was run' ($r.Text -notmatch 'the wallet boundary reports Opened')

$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixNone, '13', 'Q')
Test-Id 'E504' 'and with an empty folder too' ($r.Text -match 'OpenWallet : (Refused|Failed)')

# ---------------------------------------------------------------------------
# E6xx  option 16 -- the composition screen reports both review states
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E6xx  option 16, the composition --'
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('19', 'Q')
Test-Id 'E601' 'the composition screen lists the component set' ($r.Text -match 'WHAT THIS LAUNCHER IS MADE OF')
Test-Id 'E602' 'it names the payout component and its digest' ($r.Text -match 'VeltrisPayout\.ps1\s+e4e85fb0')
# Both counts derived, for the reason given at E104. The screen prints the
# same sentence twice -- once for the components, once for the package files
# -- so each is matched with its own expected number rather than with a
# pattern that would be satisfied by either.
Test-Id 'E603' "it reports $expectCandidates unreviewed components" (
    $r.Text -match ("{0} of these have NOT been independently reviewed" -f $expectCandidates))
Test-Id 'E604' 'it lists the package-level files separately' ($r.Text -match 'THE PACKAGE-LEVEL FILES')
Test-Id 'E605' 'the action layer is shown as a Candidate' ($r.Text -match 'Candidate\s+policy\\VeltrisLauncherActions\.ps1')
Test-Id 'E606' 'launcher.ps1 itself is shown as a Candidate' ($r.Text -match 'Candidate\s+launcher\.ps1')
Test-Id 'E607' 'it says the manifest cannot answer the review question' ($r.Text -match 'cannot answer whether')
Test-Id 'E608' "it reports $expectUnreviewedPolicy unreviewed package files" (
    $r.Text -match ("{0} of these have NOT been independently reviewed" -f $expectUnreviewedPolicy))
Test-Id 'E608b' 'and every pinned package file is unreviewed, which is the truth today' (
    $expectUnreviewedPolicy -eq $expectPinnedFiles)
Test-Id 'E608c' 'the policy pin file carries a sentinel for each of them' (
    @([regex]::Matches(([System.IO.File]::ReadAllText((Join-Path $cand 'policy\accepted-policy-pins.json'))), '"0{64}"')).Count -ge $expectPinnedFiles)

# ---------------------------------------------------------------------------
# E7xx  input handling at the new rows
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E7xx  input handling --'
# Input ending INSIDE option 14's prompt must stop, not loop or crash.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14')
# EXIT_NOINPUT is 2 (launcher.ps1 $script:EXIT_NOINPUT). The first run of this
# suite asserted 3 and failed twice; the launcher was right and the test was
# wrong. Taken from the launcher's own constant, not from memory.
Test-Id 'E701' 'input ending at the address prompt exits cleanly' ($r.Exit -eq 2) ("exit $($r.Exit)")
Test-Id 'E702' 'and says the input ended' ($r.Text -match '\(input ended\)')
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixWith, '15')
Test-Id 'E703' 'input ending at the payout prompt exits cleanly' ($r.Exit -eq 2) ("exit $($r.Exit)")
# '20', not '19': the menu grew a row (18, the payment calculator), so 19 is
# now the composition screen and a real key. A past-the-end test has to move
# when the menu does, and this one failed loudly rather than silently passing
# against a row that exists -- which is the right way round.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('20', 'Q')
Test-Id 'E704' 'a key past the end of the menu is rejected by name' ($r.Text -match '"20" is not one of the choices')

# The padded address is built in a VARIABLE first, and that is not a style
# choice. In PowerShell the comma operator binds TIGHTER than '+', so
#     @('14', '  ' + $GOOD1 + '  ', 'Q')
# is a FIVE-element array -- '14', '  ', $GOOD1, '  ', 'Q' -- and the launcher
# received a blank line where the address was meant to go. That produced a
# failure that read like a trimming defect in the component and was entirely
# in this test.
$padded = ('   ' + $GOOD1 + '   ')
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('14', $padded, 'Q')
Test-Id 'E705' 'surrounding whitespace on a pasted address is forgiven' ($r.Text -match 'ValidatePayout : Pass')
Test-Id 'E706' 'the padded key really was one argument' ($padded.Length -eq ($GOOD1.Length + 6))

# ---------------------------------------------------------------------------
# E8xx  NEGATIVE CONTROLS -- the integrity checks must still bite
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E8xx  negative controls --'

# 1. Tamper with the payout component: the component loader must refuse.
$payoutPath = Join-Path $cand 'components\VeltrisPayout.ps1'
$payoutBytes = [System.IO.File]::ReadAllBytes($payoutPath)
try {
    [System.IO.File]::AppendAllText($payoutPath, "`r`n# one added comment`r`n")
    $r = Invoke-Launcher -LauncherPath $launcher -Keys @('Q') -ExtraArgs @('-CheckOnly')
    Test-Id 'E801' 'one added comment in VeltrisPayout.ps1 refuses the whole load' ($r.Exit -ne 0) ("exit $($r.Exit)")
    Test-Id 'E802' 'and nothing was loaded' ($r.Text -match 'nothing was loaded')
    Test-Id 'E803' 'and the pinned digest is named' ($r.Text -match 'e4e85fb0')
} finally {
    [System.IO.File]::WriteAllBytes($payoutPath, $payoutBytes)
}
$r = Invoke-Launcher -LauncherPath $launcher -ExtraArgs @('-CheckOnly')
Test-Id 'E804' 'restoring the byte restores the load' ($r.Exit -eq 0) ("exit $($r.Exit)")

# 2. Tamper with the ACTION LAYER: LAUNCHER-MANIFEST.json must refuse it.
#    This is the check the previous cycle never exercised, because it never
#    ran launcher.ps1 at all.
$actPath = Join-Path $cand 'policy\VeltrisLauncherActions.ps1'
$actBytes = [System.IO.File]::ReadAllBytes($actPath)
try {
    [System.IO.File]::AppendAllText($actPath, "`r`n# one added comment`r`n")
    $r = Invoke-Launcher -LauncherPath $launcher -ExtraArgs @('-CheckOnly')
    Test-Id 'E805' 'one added comment in the action layer refuses the launcher' ($r.Exit -ne 0) ("exit $($r.Exit)")
    Test-Id 'E806' 'and the refusal names the action layer' ((Get-Flat $r.Text) -match 'VeltrisLauncherActions\.ps1 is')
    Test-Id 'E807' 'and says what the manifest pins' ((Get-Flat $r.Text) -match 'the manifest pins')
    Test-Id 'E808' 'no menu was drawn' ($r.Text -notmatch 'Type a number and press Enter')
} finally {
    [System.IO.File]::WriteAllBytes($actPath, $actBytes)
}

# 3. Remove the policy review file: the launcher must refuse, not shrug.
$polPinPath = Join-Path $cand 'policy\accepted-policy-pins.json'
$polPinBytes = [System.IO.File]::ReadAllBytes($polPinPath)
try {
    [System.IO.File]::Delete($polPinPath)
    $r = Invoke-Launcher -LauncherPath $launcher -ExtraArgs @('-CheckOnly')
    Test-Id 'E809' 'a missing accepted-policy-pins.json refuses the launcher' ($r.Exit -ne 0) ("exit $($r.Exit)")
    # E810 USED TO REQUIRE the phrase 'unreviewed candidates', which is the
    # wording of section 3b's missing-pin-file refusal. Since this cycle the
    # file is also in the REQUIRED INVENTORY, so section 3's digest check
    # catches its absence FIRST and says "is required by this launcher and is
    # not in the package" instead. Both refusals are correct; the old
    # assertion was pinning which LAYER fired rather than the property.
    #
    # The property is: the launcher refuses, names the file, and loads nothing.
    $flat810 = Get-Flat $r.Text
    Test-Id 'E810' 'and names the file that is missing' ($flat810 -match 'accepted-policy-pins\.json')
    Test-Id 'E810b' 'and explains it either as required-and-absent or as leaving the review state unestablished' (
        $flat810 -match 'is required by this launcher and is not in the package' -or
        $flat810 -match 'unreviewed candidates')
    Test-Id 'E810c' 'and no component was loaded' ($flat810 -notmatch 'all present, all hash-verified')
} finally {
    [System.IO.File]::WriteAllBytes($polPinPath, $polPinBytes)
}

# 4. THE ONE THAT MATTERS MOST: writing the ACTUAL digest of the unreviewed
#    action layer into accepted-policy-pins.json makes the launcher call it
#    Accepted. That is the promotion path, and it must require editing THAT
#    file -- not a manifest, not a composer. Proving the mechanism works in
#    both directions is what makes "a composer cannot promote" a measurement
#    rather than a claim.
# THE PIN FILE IS ITSELF PINNED NOW, which changes this test.
#
# accepted-policy-pins.json used to be excluded from LAUNCHER-MANIFEST.json --
# that was the second half of the manifest-omission defect, since the file that
# decides every review state was in no manifest at all. It is pinned now, so
# editing it changes a pinned file and the launcher REFUSES TO START on the
# digest check before it can report any promotion.
#
# That refusal is correct and is asserted first (E811b). The promotion can then
# only be observed by updating the manifest entry too -- which is exactly what
# a real promotion involves: edit the pin file by hand, then regenerate. The
# regeneration still promotes nothing on its own; E817-E819 prove that
# separately.
$mfPathForPin = Join-Path $cand 'LAUNCHER-MANIFEST.json'
$mfKeepForPin = [System.IO.File]::ReadAllBytes($mfPathForPin)
try {
    $realDigest = (Get-FileHash -LiteralPath $actPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $doc = [System.IO.File]::ReadAllText($polPinPath)
    $patched = $doc.Replace(
        '"policy\\VeltrisLauncherActions.ps1": "0000000000000000000000000000000000000000000000000000000000000000"',
        ('"policy\\VeltrisLauncherActions.ps1": "' + $realDigest + '"'))
    Test-Id 'E811' 'the sentinel line was found and replaced in the pin file' ($patched -ne $doc)
    [System.IO.File]::WriteAllText($polPinPath, $patched, (New-Object System.Text.UTF8Encoding($false)))

    # Editing a pinned file without updating the manifest is refused.
    $rRefuse = Invoke-Launcher -LauncherPath $launcher -Keys @('19', 'Q')
    Test-Id 'E811b' 'editing the pin file without regenerating the manifest is REFUSED' (
        $rRefuse.Exit -eq 3) ("exit $($rRefuse.Exit)")
    Test-Id 'E811c' 'and the refusal names the pin file' (
        (Get-Flat $rRefuse.Text) -match 'accepted-policy-pins\.json')

    # Now bring the manifest into line, as a real promotion would.
    $mfDoc = (Get-Content -LiteralPath $mfPathForPin -Raw) | ConvertFrom-Json
    $newPinHash = (Get-FileHash -LiteralPath $polPinPath -Algorithm SHA256).Hash.ToLowerInvariant()
    foreach ($f in @($mfDoc.Files)) {
        if ([string]$f.Path -eq 'policy\accepted-policy-pins.json') { $f.Sha256 = $newPinHash }
    }
    [System.IO.File]::WriteAllText($mfPathForPin, (($mfDoc | ConvertTo-Json -Depth 8) + "`r`n"),
        (New-Object System.Text.UTF8Encoding($false)))

    $r = Invoke-Launcher -LauncherPath $launcher -Keys @('19', 'Q')
    Test-Id 'E812' 'with its real digest pinned, the action layer reads Accepted' ($r.Text -match 'Accepted\s+policy\\VeltrisLauncherActions\.ps1')
    # One promotion, so the count drops by exactly one -- derived, not typed.
    Test-Id 'E813' "and the unreviewed package count drops to $($expectUnreviewedPolicy - 1)" (
        $r.Text -match ('{0} of {1} package file\(s\) are UNREVIEWED candidates' -f ($expectUnreviewedPolicy - 1), $expectPinnedFiles))
    Test-Id 'E814' 'launcher.ps1 is still a Candidate -- one promotion is not all of them' ($r.Text -match 'Candidate\s+launcher\.ps1')
} finally {
    [System.IO.File]::WriteAllBytes($polPinPath, $polPinBytes)
    [System.IO.File]::WriteAllBytes($mfPathForPin, $mfKeepForPin)
}
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('19', 'Q')
Test-Id 'E815' "restoring the sentinel puts it back to $expectUnreviewedPolicy unreviewed" (
    $r.Text -match ('{0} of these have NOT been independently reviewed' -f $expectUnreviewedPolicy))
Test-Id 'E816' 'and the action layer is a Candidate again' ($r.Text -match 'Candidate\s+policy\\VeltrisLauncherActions\.ps1')

# 5. Regenerating the manifest does NOT promote anything. Run the composer
#    again right now and re-check the counts.
#
#    THE MANIFEST IS SAVED AND RESTORED AROUND THIS. It is the one thing in
#    this suite that permanently changed the candidate: the composer writes a
#    fresh StagedUtc, so running the suite left LAUNCHER-MANIFEST.json (and
#    SHA256SUMS.txt) different from the files the distribution package had
#    already been built from -- and the package then failed its own verifier
#    for a reason that was a test's side effect, not a defect.
#
#    A test that alters the artifact it tests is a defect in the test. Every
#    other thing this suite touches is restored in a finally block; this one
#    was not, and now is.
$composer = Join-Path (Split-Path -Parent $cand) 'New-VeltrisLauncherManifest.ps1'
if ([System.IO.File]::Exists($composer)) {
    $mfPath = Join-Path $cand 'LAUNCHER-MANIFEST.json'
    $sumsPath = Join-Path $cand 'SHA256SUMS.txt'
    $mfKeep = [System.IO.File]::ReadAllBytes($mfPath)
    $sumsKeep = $(if ([System.IO.File]::Exists($sumsPath)) { [System.IO.File]::ReadAllBytes($sumsPath) } else { $null })
    try {
        # TEN files as of 2026-11-29. accepted-policy-pins.json and
        # release-policy.json were added in the previous cycle -- the first had
        # been in no manifest at all, which was the second half of the omission
        # defect. components\SET-MANIFEST.json and the configuration template
        # were added this cycle: the launcher reads both to make a security
        # decision and nothing covered either, so editing SET-MANIFEST.json was
        # enough to get an arbitrary node.toml template accepted.
        #
        # The composer refuses a set that differs from -Expect either way, so a
        # stale list here makes it throw, which is how both were caught.
        & $composer -CandidateDir $cand -Expect @(
            'launcher.ps1', 'Veltris Launcher.cmd', 'policy\VeltrisComponentSet.ps1',
            'policy\Import-VeltrisComponentSet.ps1', 'policy\VeltrisLauncherActions.ps1',
            'policy\accepted-pins.json', 'policy\accepted-policy-pins.json',
            'policy\release-policy.json',
            'components\SET-MANIFEST.json',
            'components\node.toml.public-testnet-tor-template') | Out-Null
        $r = Invoke-Launcher -LauncherPath $launcher -Keys @('19', 'Q')
        Test-Id 'E817' 'after regenerating the manifest the launcher still starts' ($r.Exit -eq 0) ("exit $($r.Exit)")
        Test-Id 'E818' "and the package files are STILL $expectUnreviewedPolicy unreviewed candidates" (
            $r.Text -match ('{0} of {1} package file\(s\) are UNREVIEWED candidates' -f $expectUnreviewedPolicy, $expectPinnedFiles))
        Test-Id 'E819' "and the components are STILL $expectCandidates unreviewed candidates" (
            $r.Text -match ('{0} of {1} selected components are UNREVIEWED candidates' -f $expectCandidates, $expectComponents))
        $mf = [System.IO.File]::ReadAllText($mfPath)
        Test-Id 'E820' 'the regenerated manifest records the unreviewed policy list' ($mf -match 'UnreviewedPolicy')
        Test-Id 'E821' 'and it names the action layer in it' ($mf -match 'VeltrisLauncherActions\.ps1')
        # The regenerated one must pin the SAME digests as the one it replaced;
        # only the timestamp may differ. That is the actual claim.
        $before = [System.Text.Encoding]::UTF8.GetString($mfKeep)
        $strip = { param($t) ($t -replace '"StagedUtc":\s*"[^"]*"', '"StagedUtc": "<stripped>"') }
        Test-Id 'E822' 'and apart from its timestamp it is byte-identical to the one it replaced' (
            (& $strip $before) -ceq (& $strip $mf))
    } finally {
        [System.IO.File]::WriteAllBytes($mfPath, $mfKeep)
        if ($null -ne $sumsKeep) { [System.IO.File]::WriteAllBytes($sumsPath, $sumsKeep) }
    }
    # And the candidate is back exactly as this suite found it.
    Test-Id 'E823' 'the suite left LAUNCHER-MANIFEST.json exactly as it found it' (
        ((Get-FileHash -LiteralPath $mfPath -Algorithm SHA256).Hash.ToLowerInvariant()) -ceq $manifestHashAtStart)
} else {
    Test-Id 'E817' 'the launcher-manifest composer is present' $false "not at $composer"
}


# ---------------------------------------------------------------------------
# E9xx  options 16 and 17 -- the chain and the mining settings
#
# No node is running and none may be started, so the chain view's job here is
# to derive the right address and then REFUSE HONESTLY when nothing answers.
# "Not running" is the correct answer and the one a participant will see most
# often; a view that showed numbers anyway would be the defect.
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- E9xx  options 16 and 17 --'

# 16 with no folder: the guard, not a binding error.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('16', 'Q')
Test-Id 'E901' 'option 16 with no folder says to choose one' ($r.Text -match 'Choose the Veltris folder first, with option 2')

# 16 with a folder that has no node.toml: no address is guessed.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixNone, '16', 'Q')
Test-Id 'E902' 'with no node.toml there is no status address' ((Get-Flat $r.Text) -match 'no status address')
Test-Id 'E903' 'and none is invented' ($r.Text -notmatch 'http://')

# 16 with a node.toml: the address is DERIVED from [services], then read.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '16', 'Q')
Test-Id 'E904' 'the status address is derived from the configuration' ($r.Text -match 'StatusAddress : Pass')
Test-Id 'E905' 'and it is the bind address and port from [services]' ($r.Text -match 'http://127\.0\.0\.1:29446/status')
Test-Id 'E906' 'the derivation is owned by the chain-view component' ((Get-Flat $r.Text) -match 'decided by: VeltrisChainView')
# Nothing is listening, so the read must refuse rather than report numbers.
#
# The verdict is 'NotRunning', which is VeltrisMonitor's own precise status and
# is the right answer here. The chain view PASSES IT THROUGH UNCHANGED -- it
# does not restate it in its own words, and the owner stays VeltrisMonitor --
# which is what the three assertions below actually check. This suite first
# expected Refused|Failed|Pass and missed NotRunning, which is a better answer
# than any of them.
Test-Id 'E907' 'with nothing listening the chain view does not report a height' ($r.Text -notmatch 'height         :')
Test-Id 'E908' 'and reports the reader''s own NotRunning verdict' ($r.Text -match 'ChainView : NotRunning')
# EITHER of VeltrisMonitor's two precise wordings. Which one appears depends
# on the TCP failure mode -- "nothing is listening" when the connection is
# refused outright, "nothing answered" when it connects and then gets no
# reply -- and that is not something this test controls. Pinning one of them
# made the assertion depend on host timing, which is how a flaky test gets
# written. Both say the node is not running, which is the claim under test.
Test-Id 'E908b' 'in plain words, in whichever of the two refusal wordings applies' (
    (Get-Flat $r.Text) -match 'nothing (answered on|is listening on) that port, so the node is not running')
# The reason line ends without a full stop, so the adjacency is
# "...is not running decided by: VeltrisMonitor" once flattened. Taken from the
# launcher's actual output, not from how I assumed it would read -- the first
# version of this assertion expected a period and failed on a correct launcher.
# Matching the ADJACENCY, not the two facts separately, is the point: it proves
# the owner belongs to THIS verdict rather than to some other line on screen.
Test-Id 'E908c' 'and the verdict stays owned by the component that measured it' (
    (Get-Flat $r.Text) -match 'is not running decided by: VeltrisMonitor')
Test-Id 'E908d' 'no issuance figure is printed either' ($r.Text -notmatch 'issued so far')

# A configuration with the status surface switched off: a refusal naming it.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixObsOff, '16', 'Q')
Test-Id 'E909' 'a switched-off status surface is refused' ($r.Text -match 'StatusAddress : Refused')
Test-Id 'E910' 'and the reason says it is switched off' ((Get-Flat $r.Text) -match 'switched off')
Test-Id 'E911' 'and no address is printed' ($r.Text -notmatch 'http://127\.0\.0\.1:29446')

# Option 17: the mining settings, read from [mining] and nothing else.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '17', 'Q')
Test-Id 'E912' 'the mining settings are read' ($r.Text -match 'MiningView : Pass')
Test-Id 'E913' 'mining is OFF despite [hardening] enabled = true' ((Get-Flat $r.Text) -match 'Mining is off, which is the default')
Test-Id 'E914' 'the state is printed as Off' ($r.Text -match 'setting        : Off')
Test-Id 'E915' 'the hashes-per-round value is read' ($r.Text -match 'hashes/round   : 31')
Test-Id 'E916' 'the backend is the CPU one' ($r.Text -match 'backend        : cpu')
# E917/E918 CORRECTED 2026-11-28, with the component they test. They used to
# assert the screen said "No GPU backend has been compiled or validated" and
# that it named "cl.exe". The first half of that claim was FALSE: cl.exe is
# installed (MSVC 19.44 under VS 2022 Community, measured compiling and
# running a program) and nvcc 13.3 is installed, so with vcvars64.bat loaded
# the CUDA backend compiles. The tests were pinning a measurement of the shell
# as though it were a property of the project.
#
# What must still be asserted, because it is what a participant acts on: the
# backend is NOT VALIDATED, and the screen must not let "it compiles" be read
# as "it works".
Test-Id 'E917' 'the screen says the GPU backend is NOT VALIDATED' ((Get-Flat $r.Text) -match 'NOT been validated')
Test-Id 'E917b' 'and does not claim it failed to compile' ((Get-Flat $r.Text) -notmatch 'not been compiled')
Test-Id 'E918' 'GPU mining is still not claimed to work' ((Get-Flat $r.Text) -match 'do not believe any claim that GPU mining works')
Test-Id 'E918b' 'and the screen still says to treat mining as CPU only' ((Get-Flat $r.Text) -match 'CPU only')
Test-Id 'E919' 'the screen says it only reads' ((Get-Flat $r.Text) -match 'This screen only reads')
Test-Id 'E920' 'and that no key here turns mining on' ((Get-Flat $r.Text) -match 'no key here turns it on')
Test-Id 'E921' 'the payout address recorded in [mining] is shown' ($r.Text -match [regex]::Escape($GOOD1))

# Mining switched ON is reported plainly -- it is a configuration, not a fault.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixMiningOn, '17', 'Q')
Test-Id 'E922' 'mining switched on is reported' ($r.Text -match 'setting        : On')
Test-Id 'E923' 'and still as a Pass, not a failure' ($r.Text -match 'MiningView : Pass')
Test-Id 'E924' 'and the sentence says it is switched ON' ((Get-Flat $r.Text) -match 'Mining is switched ON')

# A [mining] table that does not say: Refused, and NOT reported as off.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixMiningJunk, '17', 'Q')
Test-Id 'E925' 'an unreadable mining setting is Refused' ($r.Text -match 'MiningView : Refused')
Test-Id 'E926' 'and is not reported as off' ($r.Text -notmatch 'Mining is off')
Test-Id 'E927' 'the state is printed as Unreadable' ($r.Text -match 'setting        : Unreadable')
Test-Id 'E928' 'and the value is quoted back' ((Get-Flat $r.Text) -match "'maybe'")

# 17 with no node.toml: nothing to read, and mining is off until one says so.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixNone, '17', 'Q')
Test-Id 'E929' 'with no node.toml there are no mining settings to read' ((Get-Flat $r.Text) -match 'no mining settings')
Test-Id 'E930' 'and it says mining is off until a configuration switches it on' ((Get-Flat $r.Text) -match 'off until a configuration switches it on')

# The menu rows say why before a key is pressed.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixNone, 'Q')
Test-Id 'E931' 'row 16 says there is no node.toml' ($r.Text -match '16\.\s+Show the chain[^\r\n]*no node\.toml')
Test-Id 'E932' 'row 17 says there is no node.toml' ($r.Text -match '17\.\s+Show the mining settings\s+-- there is no node\.toml')
# And they do NOT report the missing client: neither row starts anything.
Test-Id 'E933' 'row 16 does not demand the client, because it starts nothing' ($r.Text -notmatch '16\.\s+Show the chain[^\r\n]*veltris-node\.exe')
Test-Id 'E934' 'row 17 does not demand the client either' ($r.Text -notmatch '17\.\s+Show the mining[^\r\n]*veltris-node\.exe')

# Nothing in either screen writes to the folder.
$beforeChain = @(Get-ChildItem -LiteralPath $fixChain -Force | ForEach-Object { $_.Name }) -join ','
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '16', '17', 'Q')
$afterChain = @(Get-ChildItem -LiteralPath $fixChain -Force | ForEach-Object { $_.Name }) -join ','
Test-Id 'E935' 'neither screen added or removed a file' ($beforeChain -ceq $afterChain) "before [$beforeChain] after [$afterChain]"
Test-Id 'E936' 'and the node.toml is unchanged byte for byte' (
    (Get-FileHash -LiteralPath (Join-Path $fixChain 'node.toml') -Algorithm SHA256).Hash.ToLowerInvariant() -ceq $chainTomlHash)
# ---------------------------------------------------------------------------
# EAxx  option 18 -- the payment calculator, THROUGH THE REAL ENTRY POINT
#
# The point of driving it here rather than calling Get-VeltrisPaymentPlan
# directly: a calculator nobody can reach from the menu is not a feature of
# the launcher. These keystrokes are what a person types.
#
# The ANSWERS the launcher asks for, in order, with a folder chosen:
#   18 -> address -> amount -> balance
# and with no folder:
#   18 -> fee rate -> address -> amount -> balance
# ---------------------------------------------------------------------------
Write-Host ''
Write-Host '-- EAxx  option 18, what a payment would cost --'

# With a folder whose node.toml sets [mempool] min_relay_fee_rate = 1, so the
# rate is READ and not typed.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', 'pvltr1somewhere', '1.5', '10', 'Q')
$flatA = Get-Flat -Text $r.Text
Test-Id 'EA01' 'the calculator screen appears' ($flatA -match 'WHAT WOULD A PAYMENT COST')
Test-Id 'EA02' 'it says up front that it builds, signs and sends nothing' (
    $flatA -match 'builds nothing, signs nothing and sends nothing')
Test-Id 'EA03' 'it tells the person to use the client for a real payment' ($flatA -match 'use the Veltris client')
Test-Id 'EA04' 'the quote passed' ($flatA -match 'QuotePayment : Pass')
Test-Id 'EA05' 'the amount is shown as 1.5, not rounded to 2.5' ($flatA -match '1\.50000000')
Test-Id 'EA06' 'and 2.50000000 appears nowhere' ($flatA -notmatch '2\.50000000')
Test-Id 'EA07' 'the fee is the 238-byte fee at rate 1' ($flatA -match '0\.00000238')
Test-Id 'EA08' 'the total is amount plus fee' ($flatA -match '1\.50000238')
Test-Id 'EA09' 'the rate came from the folder''s node.toml, and it says so' (
    $flatA -match "fee rate in that folder's node.toml")
Test-Id 'EA10' 'the verdict says nothing was built, signed or sent' (
    $flatA -match 'Nothing was built, signed or sent')
Test-Id 'EA11' 'it is decided by VeltrisTxView' ($flatA -match 'decided by: VeltrisTxView')
Test-Id 'EA12' 'it says the address was NOT checked here' ($flatA -match 'address was NOT checked here')
# EA13 expected 'you supplied', which is the wording of the PLAN OBJECT'S Note
# field -- and Format-VeltrisPaymentLines does not print that field. The
# rendering labels the figure in its own words instead, and the prompt does
# too. Asserting the text the person actually sees, which is the point.
Test-Id 'EA13' 'the balance is labelled as the person''s own figure' (
    $flatA -match 'You said you have' -and $flatA -match 'nothing here checks it')
Test-Id 'EA14' 'it explains the fee is exact rather than estimated' ($flatA -match 'exact, not an estimate')
Test-Id 'EA15' 'the launcher exited cleanly' ($r.Exit -eq 0) ("exit $($r.Exit)")

# A shortfall is a correct answer, not a failure.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', 'pvltr1somewhere', '5', '1', 'Q')
$flatB = Get-Flat -Text $r.Text
Test-Id 'EA20' 'not enough money still Passes: the question was answered' ($flatB -match 'QuotePayment : Pass')
Test-Id 'EA21' 'and says plainly that it is more than you have' ($flatB -match 'more than the')
Test-Id 'EA22' 'the rendering answers the enough question with NO' ($flatB -match 'Enough NO')

# A ninth decimal must be REFUSED, never rounded. This is the one that would
# send a different amount than the person typed.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', 'pvltr1somewhere', '1.123456789', '10', 'Q')
$flatC = Get-Flat -Text $r.Text
Test-Id 'EA30' 'a ninth decimal is refused' ($flatC -match 'QuotePayment : Refused')
Test-Id 'EA31' 'and the refusal names the smallest unit' ($flatC -match '0\.00000001')
Test-Id 'EA32' 'and promises not to round it' ($flatC -match 'not round')
Test-Id 'EA33' 'and no quote figures are printed' ($flatC -notmatch 'Total\s+1\.')

# Words instead of a number.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', 'pvltr1somewhere', 'all of it', '10', 'Q')
Test-Id 'EA40' 'words are refused' ((Get-Flat -Text $r.Text) -match 'QuotePayment : Refused')

# More than the whole supply.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', 'pvltr1somewhere', '40000001', '10', 'Q')
$flatE = Get-Flat -Text $r.Text
Test-Id 'EA41' 'more than the supply is refused' ($flatE -match 'QuotePayment : Refused')
Test-Id 'EA42' 'and the refusal names the 40,000,000 supply' ($flatE -match '40000000')

# Pressing Enter at the address prompt goes back without quoting.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', '', 'Q')
Test-Id 'EA50' 'an empty address quotes nothing' ((Get-Flat -Text $r.Text) -match 'No address given')

# WITH NO FOLDER the rate is not established, so the launcher asks for it
# instead of assuming one.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('18', '1', 'pvltr1somewhere', '1', '10', 'Q')
$flatF = Get-Flat -Text $r.Text
Test-Id 'EA60' 'with no folder it says the fee rate is not established' (
    $flatF -match 'fee rate is not established here')
Test-Id 'EA61' 'and asks for a rate rather than assuming one' ($flatF -match 'Fee rate in Stardust per byte')
Test-Id 'EA62' 'a typed rate produces a quote' ($flatF -match 'QuotePayment : Pass')
Test-Id 'EA63' 'and the verdict says the rate was the one typed' ($flatF -match 'the rate you typed')
Test-Id 'EA64' 'option 18 works with NO folder chosen at all' ($r.Exit -eq 0) ("exit $($r.Exit)")

# A non-numeric fee rate is refused before anything else is asked.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('18', 'cheap', 'Q')
Test-Id 'EA65' 'a non-numeric fee rate is refused' (
    (Get-Flat -Text $r.Text) -match 'is not a whole number of Stardust per byte')

# Pressing Enter at the rate prompt leaves without a quote.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('18', '', 'Q')
Test-Id 'EA66' 'an empty fee rate quotes nothing' ((Get-Flat -Text $r.Text) -match 'Nothing quoted')

# END OF INPUT inside the screen must stop the launcher, not loop.
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18')
Test-Id 'EA70' 'input ending at the address prompt exits EXIT_NOINPUT (2)' ($r.Exit -eq 2) ("exit $($r.Exit)")

# THE SCREEN WRITES NOTHING. It is a calculator, and a calculator that
# touched the folder would be something else.
$beforeTx = @(Get-ChildItem -LiteralPath $fixChain -Force | ForEach-Object { $_.Name }) -join ','
$txTomlHash = (Get-FileHash -LiteralPath (Join-Path $fixChain 'node.toml') -Algorithm SHA256).Hash.ToLowerInvariant()
$r = Invoke-Launcher -LauncherPath $launcher -Keys @('2', $fixChain, '18', 'pvltr1somewhere', '1', '10', 'Q')
$afterTx = @(Get-ChildItem -LiteralPath $fixChain -Force | ForEach-Object { $_.Name }) -join ','
Test-Id 'EA80' 'the calculator added or removed no file' ($beforeTx -ceq $afterTx) "before [$beforeTx] after [$afterTx]"
Test-Id 'EA81' 'and left node.toml unchanged byte for byte' (
    (Get-FileHash -LiteralPath (Join-Path $fixChain 'node.toml') -Algorithm SHA256).Hash.ToLowerInvariant() -ceq $txTomlHash)

# ---------------------------------------------------------------------------
try { [System.IO.Directory]::Delete($fixRoot, $true) } catch { }

Write-Host ''
Write-Host '=== TOTALS ==='
Write-Host ('  unique test ids : ' + $script:Ids.Count)
Write-Host ('  passed          : ' + $script:Pass)
Write-Host ('  failed          : ' + $script:Fail)
Write-Host ''
if ($OutFile -ne '') {
    [System.IO.File]::WriteAllText($OutFile,
        ("menu-e2e ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
