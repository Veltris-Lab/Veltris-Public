#requires -Version 5.1
<#
.SYNOPSIS
    The feature configurations a participant can actually build the client in:
    the default one, and the one the release is built with.

.DESCRIPTION
    THE DEFECT THIS EXISTS FOR. Until cycle 10 the crate did not compile at
    all with DEFAULT features:

        error[E0425]: cannot find type `TorSettings` in module
                      `crate::econ_node::peer_transport`
        note: found an item that was configured out
         --> src\econ_node\peer_transport.rs:87:12

    `Node::peer_target_from` takes `Option<&TorSettings>` and gates every USE
    of it behind `experimental-ap1` -- but a parameter's TYPE cannot be gated
    away. Its one caller already chooses `None` without the feature, so
    nothing was missing except a name for the type. It is now
    `peer_transport::TorConfig`, which without the feature is an UNINHABITED
    enum: `Option<&TorConfig>` then has exactly one possible value.

    WHY IT MATTERS RATHER THAN BEING TIDINESS. A participant who clones the
    source and types `cargo build` -- the first thing anyone does -- got a
    message that reads as a MISSING TYPE, i.e. as broken source, when the
    truth was a missing feature flag. Nothing in the regression ever built
    the crate that way, so nothing noticed for as long as the flag has
    existed.

    WHAT THIS SUITE ASSERTS. That both configurations compile, that the
    feature set the release uses is READ FROM A FILE rather than spelled here,
    that the default build does not quietly contain the experimental surface,
    and -- as the control -- that `--features` is not being ignored.

.PARAMETER CandidateDir
    The source tree to build. Defaults to client-source-candidate beside this
    suite.

.PARAMETER OutFile
    Optional one-line summary for the regression runner.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $false)][string]$CandidateDir = '',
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
    if ($Ok) { $script:Pass++; Write-Host ("  PASS  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "  [$Detail]" } else { '' })) }
    else { $script:Fail++; Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "`n          $Detail" } else { '' })) }
}

$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $here
if ($CandidateDir -eq '') { $CandidateDir = Join-Path $root 'client-source-candidate' }
$work = Join-Path $env:TEMP ('veltris-fm-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 8))
$null = New-Item -ItemType Directory -Path $work -Force

# One target directory PER CONFIGURATION. Two feature sets in one directory
# make cargo rebuild the world each time, and two cargo processes in one
# target directory collide outright (LNK1104).
function Invoke-Check {
    param([Parameter(Mandatory = $true)][string]$Tag,
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Features = '')
    $log = Join-Path $work ("check-{0}.log" -f $Tag)
    # CYCLE 27: out of %TEMP% for the same reason as the bin cache below.
    $target = Join-Path (Join-Path $env:LOCALAPPDATA 'Veltris') ("fmcheck-{0}" -f $Tag)
    $null = New-Item -ItemType Directory -Path $target -Force
    $env:CARGO_TARGET_DIR = $target
    $featureArgs = $(if ($Features -ne '') { "--features $Features " } else { '' })
    Push-Location $CandidateDir
    try {
        cmd /c "cargo check --offline --locked --all-targets $featureArgs> `"$log`" 2>&1"
        $code = $LASTEXITCODE
    } finally {
        Pop-Location
        Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
    }
    $text = ''
    if (Test-Path -LiteralPath $log) { $text = [System.IO.File]::ReadAllText($log) }
    $errorLines = @($text -split "`r?`n" | Where-Object { $_ -cmatch '^error' })
    return [pscustomobject]@{
        Exit = $code; Log = $log; Errors = $errorLines
        First = $(if ($errorLines.Count -gt 0) { $errorLines[0] } else { '' })
    }
}

try {
    Write-Host ''
    Write-Host '=== THE FEATURE CONFIGURATIONS A PARTICIPANT CAN BUILD ==='
    Write-Host ''

    Test-Id 'FM001' 'the candidate source has a Cargo.toml to build' `
        (Test-Path -LiteralPath (Join-Path $CandidateDir 'Cargo.toml') -PathType Leaf) $CandidateDir

    # --- the intended participant set, READ FROM A FILE -----------------
    # Spelling it here would make this suite agree with itself and with
    # nothing else. The workflow that builds the Windows client declares it.
    $wf = Join-Path $CandidateDir '.github\workflows\open6-windows.yml'
    $declared = ''
    if (Test-Path -LiteralPath $wf -PathType Leaf) {
        $m = [regex]::Match([System.IO.File]::ReadAllText($wf), '(?m)^\s*EXPECTED_FEATURES:\s*"([^"]*)"')
        if ($m.Success) { $declared = $m.Groups[1].Value }
    }
    Test-Id 'FM002' 'the build workflow declares the feature set the client is built with' `
        ($declared -ne '') ("{0} -> '{1}'" -f $wf, $declared)
    if ($declared -eq '') { throw 'without the declared feature set there is nothing to test against' }

    # --- 1. DEFAULT FEATURES: the defect's guard ------------------------
    Write-Host '-- FM1xx  cargo check, DEFAULT features --'
    $plain = Invoke-Check -Tag 'default'
    Test-Id 'FM101' 'the crate compiles with DEFAULT features, as `cargo build` alone would' `
        ($plain.Exit -eq 0) ("exit {0}{1}" -f $plain.Exit, $(if ($plain.First) { "; first error: " + $plain.First } else { '' }))
    Test-Id 'FM102' 'and reports no error at all' `
        ($plain.Errors.Count -eq 0) ("{0} error line(s); log {1}" -f $plain.Errors.Count, $plain.Log)
    # The specific message, named so a regression is recognised rather than
    # merely counted.
    $sawTor = @($plain.Errors | Where-Object { $_ -cmatch 'TorSettings' }).Count
    Test-Id 'FM103' 'and in particular not the TorSettings configured-out error' `
        ($sawTor -eq 0) ("{0} occurrence(s)" -f $sawTor)

    # --- 2. THE PARTICIPANT SET ----------------------------------------
    Write-Host ''
    Write-Host ('-- FM2xx  cargo check, --features ' + $declared + ' --')
    $full = Invoke-Check -Tag 'declared' -Features $declared
    Test-Id 'FM201' 'the crate compiles with the feature set the release is built with' `
        ($full.Exit -eq 0) ("exit {0}{1}" -f $full.Exit, $(if ($full.First) { "; first error: " + $full.First } else { '' }))
    Test-Id 'FM202' 'and reports no error at all' `
        ($full.Errors.Count -eq 0) ("{0} error line(s); log {1}" -f $full.Errors.Count, $full.Log)

    # --- 3. THE CONTROL: --features is not being ignored ----------------
    Write-Host ''
    Write-Host '-- FM3xx  controls --'
    $bogus = Invoke-Check -Tag 'bogus' -Features 'this-feature-does-not-exist'
    Test-Id 'FM301' 'CONTROL: an unknown feature is REFUSED, so --features is doing something' `
        ($bogus.Exit -ne 0) ("exit {0}: {1}" -f $bogus.Exit, $bogus.First)

    # --- 4. the default build does not quietly carry the experiment -----
    # A source assertion, because "it compiles" says nothing about what is in
    # it. TorSettings must be gated, TorConfig must have exactly one arm per
    # feature state, and the uninhabited arm must be the one without the
    # feature -- an inhabited stand-in would let a default build construct
    # Tor settings it cannot honour.
    $pt = Join-Path $CandidateDir 'src\econ_node\peer_transport.rs'
    $ptText = ''
    if (Test-Path -LiteralPath $pt -PathType Leaf) { $ptText = [System.IO.File]::ReadAllText($pt) }
    Test-Id 'FM401' 'TorSettings is still behind the feature gate' `
        ($ptText -cmatch '#\[cfg\(feature = "experimental-ap1"\)\][\s\S]{0,400}?pub struct TorSettings') `
        ($pt)
    Test-Id 'FM402' 'TorConfig aliases it under the feature' `
        ($ptText -cmatch '#\[cfg\(feature = "experimental-ap1"\)\]\s*\r?\npub type TorConfig = TorSettings;') ''
    Test-Id 'FM403' 'and without the feature TorConfig is UNINHABITED, so only None exists' `
        ($ptText -cmatch '#\[cfg\(not\(feature = "experimental-ap1"\)\)\][\s\S]{0,200}?pub enum TorConfig \{\}') ''
    $modText = [System.IO.File]::ReadAllText((Join-Path $CandidateDir 'src\econ_node\mod.rs'))
    Test-Id 'FM404' 'and the signature that could not be gated now names TorConfig' `
        ($modText -cmatch 'tor: Option<&crate::econ_node::peer_transport::TorConfig>') ''
    Test-Id 'FM405' 'while the Tor-only guard itself is still compiled only with the feature' `
        ($modText -cmatch '#\[cfg\(feature = "experimental-ap1"\)\]\s*\r?\n\s*if let Some\(tor\) = tor \{') ''

    # -----------------------------------------------------------------
    # FM5xx  CYCLE 13: the admission surface, measured in the EXECUTABLE
    # -----------------------------------------------------------------
    #
    # Codex, Cycle 12: "Admission-layer security -- NOT VERIFIED.
    # `client-source-candidate/src/lib.rs` exposes experimental admission
    # modules, and the oracle has a separate `rpcserve` harness. I found no
    # economic-node CLI wiring for a production economic RPC listener in the
    # paths reviewed. Keep that surface disabled for participant packages and
    # verify it against the final executable and configuration before
    # distribution."
    #
    # WHY FM4xx DOES NOT ANSWER THIS. Every FM4xx assertion above is a pattern
    # match on SOURCE TEXT. Source saying the right thing is the same kind of
    # evidence Codex rejected for the package verifier -- it "does not
    # establish that execution is blocked". What follows builds the binary and
    # looks inside it.
    #
    # HOW: Rust embeds the module path of every panic site, so a module that is
    # linked in leaves its name in the executable and a module that is not
    # leaves nothing. The control below proves the search works on this binary
    # before anything is concluded from a zero.
    Write-Host ''
    Write-Host '-- FM5xx  the admission and economic-RPC surface, in the built binary --'

    function Get-AsciiHitCount {
        param([Parameter(Mandatory = $true)][string]$Path,
              [Parameter(Mandatory = $true)][string]$Needle)
        $bytes = [System.IO.File]::ReadAllBytes($Path)
        # Latin-1 maps every byte to one character, so byte offsets survive and
        # an ASCII needle matches exactly where it occurs.
        $text = [System.Text.Encoding]::GetEncoding(28591).GetString($bytes)
        $n = 0; $i = 0
        while ($true) {
            $i = $text.IndexOf($Needle, $i, [System.StringComparison]::Ordinal)
            if ($i -lt 0) { break }
            $n++; $i += $Needle.Length
        }
        return $n
    }

    # ===== CYCLE 27: A BUILD CACHE MUST NOT LIVE WHERE THE OS DELETES FILES =
    # The Cycle 27 Priority 7 acceptance run failed here, on FM501 and FM505,
    # with nothing but `exit 101` to show for it. The cause was not the code
    # under test: Windows temp cleanup had emptied FIFTEEN build-script output
    # directories across the two target trees -- removing `out/private.rs` and
    # `invoked.timestamp` while leaving the directory and the build script's
    # captured `output` in place. Cargo's fingerprint does not re-check that
    # the files a build script emitted still exist, so cargo called the script
    # fresh and rustc then failed on
    #     include!(concat!(env!("OUT_DIR"), "/private.rs"))
    # The identical source had already compiled and run 2064 library tests
    # green in a target directory outside %TEMP%, which is what established
    # that the directory was the variable and not the source.
    #
    # Two corrections, because the first one alone would only hide the second:
    #   1. the target directory moves OUT of %TEMP% (here: %LOCALAPPDATA%\
    #      Veltris), so the sweep cannot reach it. It must NOT go inside the
    #      package -- Cycle 16 tripped BI506 on a 3.5 GB build directory in
    #      the tree, and Cycle 21 had to move a 4.7 MB one out.
    #   2. the failure becomes DIAGNOSABLE. The build log is written into
    #      $work, which this suite deletes when it ends, so the one artefact
    #      that explains a failure was being destroyed by the suite that
    #      produced it. The error lines are now read out while the file still
    #      exists and travel with the result.
    # Cycle 26 recorded this %TEMP% OUT_DIR mechanism as UNESTABLISHED. It is
    # established now, so the condition is also asserted on directly (FM514),
    # rather than left to show up again as an unexplained exit code.
    function Get-SweptBuildDirs {
        param([Parameter(Mandatory = $true)][string]$Target)
        $bd = Join-Path $Target 'debug\build'
        if (-not (Test-Path -LiteralPath $bd -PathType Container)) { return @() }
        $bad = @()
        foreach ($d in (Get-ChildItem -LiteralPath $bd -Directory -ErrorAction SilentlyContinue)) {
            $hasOutput = Test-Path -LiteralPath (Join-Path $d.FullName 'output') -PathType Leaf
            $hasStamp  = Test-Path -LiteralPath (Join-Path $d.FullName 'invoked.timestamp') -PathType Leaf
            if ($hasOutput -and -not $hasStamp) { $bad += $d.Name }
        }
        return $bad
    }

    function Get-FirstBuildErrors {
        param([Parameter(Mandatory = $true)][string]$Path,
              [Parameter(Mandatory = $false)][int]$Count = 2)
        if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
            return 'NO BUILD LOG WAS WRITTEN -- the build did not get as far as producing output'
        }
        $lines = @(Get-Content -LiteralPath $Path -ErrorAction SilentlyContinue |
                   Where-Object { $_ -match '^error' })
        if ($lines.Count -eq 0) {
            return 'the build log holds no line starting with "error" -- read the log itself'
        }
        return (($lines | Select-Object -First $Count) -join '  ||  ')
    }

    function Invoke-NodeBuild {
        param([Parameter(Mandatory = $true)][string]$Tag,
              [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Features = '')
        $log = Join-Path $work ("build-{0}.log" -f $Tag)
        $target = Join-Path (Join-Path $env:LOCALAPPDATA 'Veltris') ("fmbin-{0}" -f $Tag)
        $null = New-Item -ItemType Directory -Path $target -Force
        $env:CARGO_TARGET_DIR = $target
        $env:VELTRIS_DISABLE_CUDA = '1'
        $featureArgs = $(if ($Features -ne '') { "--features $Features " } else { '' })
        Push-Location $CandidateDir
        try {
            cmd /c "cargo build --offline --locked --bin veltris-node $featureArgs> `"$log`" 2>&1"
            $code = $LASTEXITCODE
        } finally {
            Pop-Location
            Remove-Item Env:\CARGO_TARGET_DIR -ErrorAction SilentlyContinue
        }
        $errs = ''
        if ($code -ne 0) { $errs = Get-FirstBuildErrors -Path $log }
        return [pscustomobject]@{
            Exit   = $code
            Exe    = (Join-Path $target 'debug\veltris-node.exe')
            Log    = $log
            Errors = $errs
            Swept  = @(Get-SweptBuildDirs -Target $target)
            Target = $target
        }
    }

    $bDef = Invoke-NodeBuild -Tag 'def' -Features ''
    Test-Id 'FM501' 'veltris-node builds with DEFAULT features' `
        ($bDef.Exit -eq 0 -and (Test-Path -LiteralPath $bDef.Exe -PathType Leaf)) (("exit {0}{1}{2}" -f $bDef.Exit, $(if ($bDef.Errors) { "; " + $bDef.Errors } else { "" }), $(if ($bDef.Swept.Count -gt 0) { "; SWEPT BUILD DIRS: " + ($bDef.Swept -join ", ") } else { "" })))

    # CYCLE 27: CONTROLS ON THE CONDITION THAT BROKE THE ACCEPTANCE RUN.
    # FM501 above fails on a swept cache, but it fails the same way it would
    # fail for a genuine compile error, and that ambiguity cost a whole
    # acceptance run. These two name the condition itself, so the next
    # occurrence is reported rather than guessed at.
    Test-Id 'FM514' 'no build-script output directory has been swept (its output kept while invoked.timestamp and out/ went)' `
        ($bDef.Swept.Count -eq 0) ("swept: {0}" -f $(if ($bDef.Swept.Count -gt 0) { ($bDef.Swept -join ', ') } else { 'none' }))
    Test-Id 'FM515' 'and this cache does not live under %TEMP%, where the OS deletes files by age' `
        (-not $bDef.Target.ToLowerInvariant().StartsWith($env:TEMP.ToLowerInvariant())) ("target {0}; TEMP {1}" -f $bDef.Target, $env:TEMP)

    if ($bDef.Exit -eq 0 -and (Test-Path -LiteralPath $bDef.Exe -PathType Leaf)) {
        $defEcon  = Get-AsciiHitCount -Path $bDef.Exe -Needle 'econ_node'
        $defAdm   = Get-AsciiHitCount -Path $bDef.Exe -Needle 'anonymous_admission'
        $defRpc   = Get-AsciiHitCount -Path $bDef.Exe -Needle 'econ_rpc'

        # THE CONTROL FIRST, so a zero below means something. A binary that
        # carried no module names at all would produce three zeroes and look
        # like three clean results.
        Test-Id 'FM502' 'CONTROL: the default binary does carry module names, so a zero is a measurement' `
            ($defEcon -gt 0) ("econ_node occurrences: {0}" -f $defEcon)
        Test-Id 'FM503' 'the DEFAULT participant build contains NO anonymous-admission code' `
            ($defAdm -eq 0) ("anonymous_admission occurrences: {0}" -f $defAdm)
        Test-Id 'FM504' 'and NO economic-RPC code' `
            ($defRpc -eq 0) ("econ_rpc occurrences: {0}" -f $defRpc)
    }

    # AND WITH THE FEATURE SET THE RELEASE IS ACTUALLY BUILT WITH, which is the
    # part that matters and the part this suite could not see before.
    #
    # THE RESULT IS NOT THE COMFORTABLE ONE, and it is asserted rather than
    # left out: `experimental-ap1` LINKS THE ADMISSION CODE INTO
    # veltris-node.exe. $declared is read from the build workflow above, and on
    # 2026-12-02 it is "experimental-ap1" -- so the shipped client carries that
    # code. What FM507 and FM508 then establish is that nothing can REACH it:
    # present-in-the-binary and reachable are different facts, and only the
    # second would be an exposure.
    $bRel = Invoke-NodeBuild -Tag 'rel' -Features $declared
    Test-Id 'FM505' ("veltris-node builds with the declared release features ({0})" -f $declared) `
        ($bRel.Exit -eq 0 -and (Test-Path -LiteralPath $bRel.Exe -PathType Leaf)) (("exit {0}{1}{2}" -f $bRel.Exit, $(if ($bRel.Errors) { "; " + $bRel.Errors } else { "" }), $(if ($bRel.Swept.Count -gt 0) { "; SWEPT BUILD DIRS: " + ($bRel.Swept -join ", ") } else { "" })))

    if ($bRel.Exit -eq 0 -and (Test-Path -LiteralPath $bRel.Exe -PathType Leaf)) {
        $relAdm = Get-AsciiHitCount -Path $bRel.Exe -Needle 'anonymous_admission'
        $relRpc = Get-AsciiHitCount -Path $bRel.Exe -Needle 'econ_rpc'
        Test-Id 'FM506' 'CONTROL: the declared release feature set DOES link the admission code in, so FM503 measures the feature and not a broken search' `
            ($relAdm -gt 0) ("anonymous_admission occurrences: {0}" -f $relAdm)
        Test-Id 'FM507' 'and the economic-RPC service is in NEITHER configuration: no shipped binary carries it' `
            ($relRpc -eq 0) ("econ_rpc occurrences: {0}" -f $relRpc)
    }

    # WHY THE LINKED-IN ADMISSION CODE IS UNREACHABLE. The binary's root is
    # econ_node_cli.rs. If it names neither module, no command line can arrive
    # at one, however the crate was compiled -- which is what makes the
    # difference between "present" and "exposed".
    $cliText = [System.IO.File]::ReadAllText((Join-Path $CandidateDir 'src\econ_node_cli.rs'))
    Test-Id 'FM508' 'the node binary-s own source names neither the admission modules nor the economic RPC service' `
        (-not ($cliText -cmatch 'anonymous_admission') -and -not ($cliText -cmatch 'econ_rpc')) ''
    Test-Id 'FM509' 'and it declares no admission or RPC subcommand for one to be reached through' `
        (-not ($cliText -cmatch '(?i)"(admission|ap1|rpc|rpcserve)"')) ''
    # AND THE ONE PLACE A CONFIGURATION COULD REACH IT IS A REFUSAL.
    #
    # THE FIRST VERSION OF THIS ASSERTION WAS WRONG AND IS WORTH RECORDING.
    # It claimed that no file under the node's own module reaches the admission
    # tree, and it FAILED on its first run, naming five: ap1.rs, config.rs,
    # mod.rs, peer_transport.rs and sync.rs. The claim was comfortable and
    # false -- `Node` has `ap1`, `ap1_deferred` and `ap1_ingress` FIELDS, and
    # `econ_node::ap1::start_ap1_local_ingress` calls
    # `LocalIngress::bind`, which binds TCP listeners.
    #
    # Following that failure found the actual exposure: `Node::start` read
    # `config.tor.ingress` and bound those listeners when the key was present.
    # The cargo feature was no protection because the shipped client is built
    # WITH it (FM506 measures that), and a node.toml key is not a deliberate
    # enablement of an unreviewed surface. It is now refused with
    # `NodeError::ExperimentalRefused`, and AX601/AX602 in the Rust suite drive
    # a real node to prove the refusal and the control.
    #
    # What is asserted here is the shape of that gate in the source the binary
    # is built from, so a future change that turns it back into a bind is
    # visible in this suite as well as in the Rust one.
    $modSrc = [System.IO.File]::ReadAllText((Join-Path $CandidateDir 'src\econ_node\mod.rs'))
    # CYCLE 14 -- THE PARAGRAPH ABOVE IS CYCLE 13-S, AND ITS LAST CLAIM ABOUT
    # WHERE THE REFUSAL LIVES IS SUPERSEDED.
    #
    # THIS ASSERTION FAILED IN THE CYCLE 14 RUN OF RECORD, AND IT WAS RIGHT TO
    # FAIL. It read src\econ_node\mod.rs and required the refusal to be THERE
    # -- which is where Cycle 13 put it, and exactly where Codex Cycle 13 said
    # it must not stay: the check ran AFTER the P2P and relay listeners were
    # bound, and after Node::open had opened the chain stores and taken the
    # data-directory lock. A refusal that arrives after the thing it refuses
    # has already happened is a report, not a gate.
    #
    # Cycle 14 moved it into NodeConfig::validate as the FIRST statement, and
    # DELETED the late one rather than keeping it as a backstop, because an
    # unreachable refusal is dead code that reads as protection. The property
    # asserted is unchanged; the place it is asserted at is stricter. The old
    # form was satisfied by a refusal that came after two binds. This one is
    # not.
    $cfgSrc = [System.IO.File]::ReadAllText((Join-Path $CandidateDir 'src\econ_node\config.rs'))
    Test-Id 'FM510' 'the one path from a configuration to the admission ingress is a REFUSAL, not a bind' `
        ($cfgSrc -cmatch 'ingress[\s\S]{0,400}?ConfigError::ExperimentalRefused') ''
    # AND THE POSITION INSIDE validate IS THE POINT. validate is the earliest
    # place every entry point passes through -- Node::open_with_access calls
    # it before resolving the profile, and `check` calls it without opening
    # anything at all -- so a refusal ahead of every other check in it is a
    # refusal ahead of every store, lock and listener in the program.
    $vIdx = $cfgSrc.IndexOf('pub fn validate(')
    $rIdx = $cfgSrc.IndexOf('ConfigError::ExperimentalRefused(', $vIdx)
    $pIdx = $cfgSrc.IndexOf('self.profile()?', $vIdx)
    Test-Id 'FM513' 'and the refusal is the FIRST thing validate does, ahead of every other check' `
        ($vIdx -ge 0 -and $rIdx -gt $vIdx -and $pIdx -gt $rIdx) `
        ("validate at {0}, its refusal at {1}, its first other check at {2}" -f $vIdx, $rIdx, $pIdx)
    Test-Id 'FM511' 'and Node::start no longer calls start_ap1_local_ingress at all' `
        (-not ($modSrc -cmatch '\.start_ap1_local_ingress\(')) ''
    # The entry point itself is KEPT, because a laboratory must still be able
    # to drive the surface deliberately. That is the distinction the whole of
    # FM5xx is about: reachable from a test that calls it, not from a file a
    # participant edits.
    $ap1Src = [System.IO.File]::ReadAllText((Join-Path $CandidateDir 'src\econ_node\ap1.rs'))
    Test-Id 'FM512' 'while the deliberate in-process entry point is still there for the AP-1 tests' `
        ($ap1Src -cmatch 'pub fn start_ap1_local_ingress') ''

} catch {
    Test-Id 'FM000' 'the suite ran to completion' $false ("{0}`n{1}" -f $_.Exception.Message, $_.ScriptStackTrace)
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
        ("feature-matrix ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
