<#
.SYNOPSIS
    The wallet call-time recheck: permissions safe when the plan was made,
    unsafe when the operation runs. It must refuse.

.DESCRIPTION
    This is the regression for a time-of-check-to-time-of-use finding.

    THE SEQUENCE UNDER TEST
      1. Get-VeltrisGuardedWalletPlan checks the folder's permissions -> Pass
      2. the plan is shown to the person, who reads it and confirms
      3. Invoke-VeltrisGuardedWallet runs the operation

    Between 1 and 3 there is real time -- however long someone takes to read a
    prompt. Before the fix, step 3 did not look again, so a folder whose ACL
    was widened in that window would be used after having been declared safe.

    HOW THIS TEST CREATES THE WINDOW. It does the honest thing: make a folder
    that passes, take a plan, then ACTUALLY WIDEN THE ACL, then confirm. No
    mocking of the ACL component, no injected clock. The permission really
    changes, and the real check really has to notice.

    NOTHING REAL IS TOUCHED. Every folder is a fresh disposable directory
    under the temp path, removed afterwards. No wallet is created: the test
    asserts the REFUSAL, which happens before the boundary is invoked. The
    operator's real Gate C wallet is never named, read or opened.

.PARAMETER CandidateDir
    The integrated candidate whose components and action layer are loaded.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)][string]$CandidateDir,
    [Parameter(Mandatory = $false)][string]$OutFile = ''
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$script:Pass = 0
$script:Fail = 0
$script:Ids = New-Object 'System.Collections.Generic.HashSet[string]'

function Test-Id {
    param(
        [Parameter(Mandatory = $true)][string]$Id,
        [Parameter(Mandatory = $true)][string]$What,
        [Parameter(Mandatory = $true)][bool]$Ok,
        [Parameter(Mandatory = $false)][AllowEmptyString()][string]$Detail = ''
    )
    if (-not $script:Ids.Add($Id)) { Write-Host ("  FAIL  {0}  DUPLICATE ID" -f $Id); $script:Fail++; return }
    if ($Ok) { $script:Pass++; Write-Host ("  PASS  {0}  {1}" -f $Id, $What) }
    else { $script:Fail++; Write-Host ("  FAIL  {0}  {1}{2}" -f $Id, $What, $(if ($Detail) { "`n          $Detail" } else { '' })) }
}

$cand = [System.IO.Path]::GetFullPath($CandidateDir)
$compDir = Join-Path $cand 'components'
$polDir = Join-Path $cand 'policy'

Write-Host ''
Write-Host '=== VELTRIS WALLET CALL-TIME RECHECK (time-of-check to time-of-use) ==='

# Load the component set through its own importer, then the action layer --
# the same order the launcher uses, in this process, because this suite drives
# the action functions directly rather than the menu.
try {
    . (Join-Path $polDir 'Import-VeltrisComponentSet.ps1') -SetDir $compDir
    $state = Get-VeltrisComponentSetState
    if ($state.Verdict -ne 'Loaded') {
        Test-Id 'W000' 'the component set loaded' $false ((@($state.Reasons)) -join '; ')
        Write-Host 'assertions: 1'
        exit 1
    }
    . (Join-Path $polDir 'VeltrisLauncherActions.ps1')
    # No state to set: the action layer asks the LOADER
    # (Test-VeltrisComponentSetReady), so loading the set is what makes the
    # actions available. There is deliberately no way to tell the action layer
    # it is ready -- if there were, a test could assert against a readiness it
    # had declared itself.
    if (-not (Test-VeltrisLauncherReady)) {
        throw ('the action layer does not consider the component set ready: ' + (Get-VeltrisLauncherRefusal))
    }
} catch {
    Test-Id 'W000' 'the component set and action layer loaded' $false $_.Exception.Message
    Write-Host 'assertions: 1'
    exit 1
}
Test-Id 'W000' 'the component set and action layer loaded' $true

$work = Join-Path ([System.IO.Path]::GetTempPath()) ('veltris-toctou-' + [System.Guid]::NewGuid().ToString('N').Substring(0, 12))
[void][System.IO.Directory]::CreateDirectory($work)

# THE ACCESS SECTION ONLY, AND THAT IS NOT A STYLE CHOICE.
#
# `Get-Acl` / `Set-Acl` round-trip the AUDIT (SACL) section as well as the
# DACL, and writing a SACL needs SeSecurityPrivilege, which an ordinary user
# does not hold. `Set-Acl` then fails with
#     PrivilegeNotHeldException: SeSecurityPrivilege
# even though the test only wanted to change who has access. Reading and
# writing `AccessControlSections::Access` explicitly touches the DACL and
# nothing else, and needs no privilege beyond WRITE_DAC on a directory the
# test just created.
$script:AccessOnly = [System.Security.AccessControl.AccessControlSections]::Access
$script:InheritBoth = [System.Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit'

function New-SafeWalletDir {
    <#
      A directory that Test-VeltrisWalletPath -Role Child passes: inheritance
      broken, and the current user the only principal with access.

      The owner is NOT set: the directory was just created by this process, so
      the current user is already the owner, and SetOwner would need
      SeTakeOwnershipPrivilege for no gain.
    #>
    param([Parameter(Mandatory = $true)][string]$Name)
    $p = Join-Path $work $Name
    [void][System.IO.Directory]::CreateDirectory($p)
    $me = ([System.Security.Principal.WindowsIdentity]::GetCurrent()).User
    $di = New-Object System.IO.DirectoryInfo($p)
    $acl = $di.GetAccessControl($script:AccessOnly)
    $acl.SetAccessRuleProtection($true, $false)     # break inheritance, drop inherited
    foreach ($r in @($acl.GetAccessRules($true, $false, [System.Security.Principal.SecurityIdentifier]))) {
        [void]$acl.RemoveAccessRuleSpecific($r)
    }
    $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $me, 'FullControl', $script:InheritBoth,
        [System.Security.AccessControl.PropagationFlags]::None,
        [System.Security.AccessControl.AccessControlType]::Allow)
    $acl.AddAccessRule($rule)
    $di.SetAccessControl($acl)
    return $p
}

function Add-WideAce {
    <#
      Widen the ACL: grant a well-known group read access. This is the change
      the recheck has to notice. 'Authenticated Users' is used because it
      exists on every Windows install and is not the current user.
    #>
    param([Parameter(Mandatory = $true)][string]$Path)
    $sid = New-Object System.Security.Principal.SecurityIdentifier(
        [System.Security.Principal.WellKnownSidType]::AuthenticatedUserSid, $null)
    $di = New-Object System.IO.DirectoryInfo($Path)
    $acl = $di.GetAccessControl($script:AccessOnly)
    $rule = New-Object System.Security.AccessControl.FileSystemAccessRule(
        $sid, 'ReadAndExecute', $script:InheritBoth,
        [System.Security.AccessControl.PropagationFlags]::None,
        [System.Security.AccessControl.AccessControlType]::Allow)
    $acl.AddAccessRule($rule)
    $di.SetAccessControl($acl)
}

try {
    # -----------------------------------------------------------------------
    # W1xx  the set-up has to be real: a folder that genuinely passes, and
    #       genuinely stops passing once widened. If either half of that is
    #       not true, the main test below proves nothing.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- W1xx  the fixture really changes state --'
    $dir = New-SafeWalletDir -Name 'wallet-ok'
    $before = Test-VeltrisWalletPath -Path $dir -Role Child
    Test-Id 'W101' 'a freshly locked-down folder passes the permission check' ([string]$before.Verdict -eq 'Pass') ("verdict $($before.Verdict): " + ((@($before.Reasons)) -join '; '))

    Add-WideAce -Path $dir
    $after = Test-VeltrisWalletPath -Path $dir -Role Child
    Test-Id 'W102' 'and stops passing once another account is granted access' ([string]$after.Verdict -ne 'Pass') ("verdict $($after.Verdict)")
    Test-Id 'W103' 'and the reason names the access that was added' (((@($after.Reasons)) -join ' ') -match 'Authenticated Users|S-1-5-11') ((@($after.Reasons)) -join '; ')

    # -----------------------------------------------------------------------
    # W2xx  WHY THE PLAN IS BUILT BY HAND BELOW
    #
    # Get-VeltrisGuardedWalletPlan cannot reach 'Planned' in this fixture: the
    # accepted D3 boundary verifies the Veltris executable's hash first, and
    # there is no veltris-node.exe here. That refusal is correct and is
    # asserted, not worked around -- and a fake executable would not help,
    # because the boundary pins the real client's digest.
    #
    # The recheck under test lives in Invoke-VeltrisGuardedWallet, BEFORE the
    # boundary is invoked. That function's own contract says a plan handed in
    # from anywhere else is still re-judged by the boundary, so driving it
    # with a plan-shaped object is a supported path and not a bypass: the
    # boundary still refuses afterwards, which W3xx asserts.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- W2xx  safe when planned, unsafe when run --'

    $dir2 = New-SafeWalletDir -Name 'wallet-toctou'

    # The real planner refuses here, for the executable and not the folder.
    $realPlan = Get-VeltrisGuardedWalletPlan -PackageDir $cand -DataDir $dir2 -Mode 'Create'
    Test-Id 'W201' 'the real planner refuses without a verified client, and says so' (
        [string]$realPlan.Status -eq 'Refused' -and ([string]$realPlan.Reason) -match 'veltris-node.exe') ("status $($realPlan.Status): $($realPlan.Reason)")
    Test-Id 'W202' 'and the refusal is the wallet boundary''s, not the folder''s' (
        [string]$realPlan.Owner -ne 'VeltrisAcl') ([string]$realPlan.Owner)

    # A plan over the SAFE folder.
    $plan2 = [pscustomobject]@{ Mode = 'Create'; DataDir = $dir2; Status = 'ReadyToCreate' }

    # THE WINDOW: the person is reading the prompt, and the ACL changes.
    Add-WideAce -Path $dir2

    $run = Invoke-VeltrisGuardedWallet -Plan $plan2 -Confirmed
    Test-Id 'W210' 'THE OPERATION IS REFUSED once the folder stops being safe' (
        [string]$run.Status -eq 'Refused') ("status $($run.Status): $($run.Reason)")
    $flat = ([string]$run.Reason) -replace '\s+', ' '
    Test-Id 'W211' 'and the refusal says the permissions are different NOW' ($flat -match 'NOW') $flat
    Test-Id 'W212' 'and that they changed between the check and the use' ($flat -match 'changed between the check and the use') $flat
    Test-Id 'W213' 'and that nothing was run' ($flat -match 'nothing was run') $flat
    Test-Id 'W214' 'and the ACL component owns the refusal' ([string]$run.Owner -eq 'VeltrisAcl') ([string]$run.Owner)
    Test-Id 'W215' 'and the refusal names the account that was granted access' (
        $flat -match 'Authenticated Users|S-1-5-11') $flat
    Test-Id 'W216' 'and no file was created in that folder' (
        @(Get-ChildItem -LiteralPath $dir2 -Force -File).Count -eq 0) (
        (@(Get-ChildItem -LiteralPath $dir2 -Force -File | ForEach-Object { $_.Name })) -join ',')

    # -----------------------------------------------------------------------
    # W3xx  the unchanged case is NOT refused by the recheck
    #
    # Without this, a recheck that simply always refused would pass W2xx. The
    # refusal here must come from the wallet boundary (no executable), which
    # is only reachable after the permission recheck has passed.
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- W3xx  an unchanged folder gets PAST the recheck --'
    $dir3 = New-SafeWalletDir -Name 'wallet-stable'
    $plan3 = [pscustomobject]@{ Mode = 'Create'; DataDir = $dir3; Status = 'ReadyToCreate' }
    $run3 = Invoke-VeltrisGuardedWallet -Plan $plan3 -Confirmed
    Test-Id 'W301' 'an unchanged folder is NOT refused by the permission recheck' (
        [string]$run3.Owner -ne 'VeltrisAcl') ("owner $($run3.Owner): $($run3.Reason)")
    Test-Id 'W302' 'and it is the wallet boundary that stops it instead' (
        [string]$run3.Owner -eq 'VeltrisWallet' -or ([string]$run3.Reason) -match 'veltris-node.exe') ("owner $($run3.Owner): $($run3.Reason)")
    Test-Id 'W303' 'so the recheck is a real gate and not a blanket refusal' (
        [string]$run.Owner -eq 'VeltrisAcl' -and [string]$run3.Owner -ne 'VeltrisAcl') (
        "widened owner=$($run.Owner), unchanged owner=$($run3.Owner)")
    Test-Id 'W304' 'and nothing was created in the unchanged folder either' (
        @(Get-ChildItem -LiteralPath $dir3 -Force -File).Count -eq 0) ''

    # -----------------------------------------------------------------------
    # W4xx  the recheck cannot be skipped
    # -----------------------------------------------------------------------
    Write-Host ''
    Write-Host '-- W4xx  the recheck cannot be bypassed --'

    # A plan with no DataDir must refuse rather than skip the recheck.
    $fake = [pscustomobject]@{ Mode = 'Create'; DataDir = ''; Status = 'ReadyToCreate' }
    $r4 = Invoke-VeltrisGuardedWallet -Plan $fake -Confirmed
    Test-Id 'W401' 'a plan with no wallet directory is refused, not run' (
        [string]$r4.Status -eq 'Refused') ("status $($r4.Status): $($r4.Reason)")
    Test-Id 'W402' 'and says the permissions could not be re-checked' (
        (([string]$r4.Reason) -replace '\s+', ' ') -match 'cannot be re-checked at the moment of use') ([string]$r4.Reason)

    # A directory that has gone away between plan and use must refuse, and the
    # refusal must be the folder's: a missing directory is not a safe one.
    $dir5 = New-SafeWalletDir -Name 'wallet-vanishes'
    $plan5 = [pscustomobject]@{ Mode = 'Create'; DataDir = $dir5; Status = 'ReadyToCreate' }
    [System.IO.Directory]::Delete($dir5, $true)
    $run5 = Invoke-VeltrisGuardedWallet -Plan $plan5 -Confirmed
    Test-Id 'W410' 'a folder that disappears between plan and use is refused' (
        [string]$run5.Status -eq 'Refused' -or [string]$run5.Status -eq 'Failed') ("status $($run5.Status): $($run5.Reason)")
    Test-Id 'W411' 'and the refusal comes from the permission check, not later' (
        [string]$run5.Owner -eq 'VeltrisAcl') ("owner $($run5.Owner): $($run5.Reason)")

    # Without -Confirmed nothing runs, and the refusal comes BEFORE the
    # recheck -- an unconfirmed operation should not even look at the folder.
    $dir6 = New-SafeWalletDir -Name 'wallet-unconfirmed'
    $plan6 = [pscustomobject]@{ Mode = 'Create'; DataDir = $dir6; Status = 'ReadyToCreate' }
    $run6 = Invoke-VeltrisGuardedWallet -Plan $plan6
    Test-Id 'W420' 'an unconfirmed plan is refused before anything else' (
        [string]$run6.Status -eq 'Refused' -and (([string]$run6.Reason) -match 'has not been confirmed')) ([string]$run6.Reason)
    Test-Id 'W421' 'and that refusal is not the ACL''s, because it never looked' (
        [string]$run6.Owner -ne 'VeltrisAcl') ([string]$run6.Owner)

} finally {
    # Remove the ACLs this test set, then the directories. Set-ACL'd
    # directories can resist deletion, so ownership is taken back first.
    try {
        foreach ($d in @(Get-ChildItem -LiteralPath $work -Directory -ErrorAction SilentlyContinue)) {
            try {
                # Access section only, for the same privilege reason as above.
                $di = New-Object System.IO.DirectoryInfo($d.FullName)
                $a = $di.GetAccessControl($script:AccessOnly)
                $a.SetAccessRuleProtection($false, $true)
                $di.SetAccessControl($a)
            } catch { }
        }
        [System.IO.Directory]::Delete($work, $true)
    } catch { }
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
        ("wallet-toctou ids={0} pass={1} fail={2}`r`n" -f $script:Ids.Count, $script:Pass, $script:Fail))
}
if ($script:Fail -gt 0) { exit 1 }
exit 0
