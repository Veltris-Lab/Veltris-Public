<#
  ===========================================================================
  VeltrisArgv.ps1 -- Windows command-line encoding, in ONE place.

  WHY THIS FILE EXISTS. `Start-Process -ArgumentList @('a', 'b c')` does not
  pass two arguments. Windows PowerShell 5.1 JOINS the array with single
  spaces and hands the result to CreateProcess as a raw command line, so the
  child's own startup code re-splits it on whitespace. Measured, against a
  native process that printed its argv:

      sent 4:  -NoProfile  -File  "C:\Program Files\...\menu e2e.ps1"  -X
      received 6: ... <C:\Program> <Files\Veltris\tests\menu> <e2e.ps1> ...

  Three more measured consequences of the same cause:

      * an argument the caller already quoted arrives with its quotes
        STRIPPED, so pre-quoting does not work either;
      * an EMPTY argument makes Start-Process reject the entire call
        ("the argument is null or empty"), so the suite never starts;
      * a trailing backslash before the next argument splits as well.

  THE FIX IS NOT TO QUOTE MORE CAREFULLY BY HAND. There is one correct
  encoding -- the inverse of CommandLineToArgvW, which is what every child
  built on the C runtime or on .NET uses to re-split that line -- and it is
  implemented once, here, and used by both the regression runner and the
  suite that tests it. Two implementations of an escaping rule is two
  escaping rules.

  THE RULE (the inverse of CommandLineToArgvW):
    * an argument with no space, tab, newline, vertical tab or double quote
      is appended as it stands;
    * anything else is wrapped in double quotes, and inside those quotes a
      run of N backslashes immediately before a double quote becomes 2N+1
      backslashes and an escaped quote, a run of N backslashes at the very
      end becomes 2N, and backslashes anywhere else are left alone;
    * an empty argument becomes "" -- which is why passing one through this
      function works and passing one in an array does not.

  Windows PowerShell 5.1 compatible. Pure ASCII. Dot-source it; it defines
  functions and runs nothing.
  ===========================================================================
#>

function Get-VeltrisWin32CommandLine {
    <#
    .SYNOPSIS
        Encode an argument vector as one Windows command-line string.

    .DESCRIPTION
        The returned string is what Start-Process -ArgumentList must be given
        so the child receives exactly these arguments. Pass it as a SINGLE
        string: with one element there is nothing for Start-Process to join,
        so the string reaches CreateProcess unchanged.

        Do not pass the result anywhere that would quote it again.

    .PARAMETER Arguments
        The arguments, in order. An element may be empty. The attributes are
        load-bearing: a MANDATORY [string[]] parameter rejects an array that
        contains an empty string unless AllowEmptyString is declared, which is
        the same defect this function exists to remove, one level up.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)]
        [AllowNull()]
        [AllowEmptyCollection()]
        [AllowEmptyString()]
        [string[]]$Arguments
    )

    if ($null -eq $Arguments) { return '' }
    $special = [char[]]@(' ', "`t", "`n", "`v", '"')
    $sb = New-Object System.Text.StringBuilder
    for ($i = 0; $i -lt $Arguments.Length; $i++) {
        if ($i -gt 0) { [void]$sb.Append(' ') }
        $a = $Arguments[$i]
        if ($null -eq $a) { $a = '' }

        # The common case: nothing that needs quoting. Appended as it stands,
        # so a normal command line still reads like one in a transcript.
        if ($a.Length -gt 0 -and $a.IndexOfAny($special) -lt 0) {
            [void]$sb.Append($a)
            continue
        }

        [void]$sb.Append('"')
        $slashes = 0
        for ($j = 0; $j -lt $a.Length; $j++) {
            $c = $a[$j]
            if ($c -eq '\') { $slashes++; continue }
            if ($c -eq '"') {
                # 2N+1 backslashes: the 2N become N literal backslashes and
                # the one left over escapes the quote.
                [void]$sb.Append('\', ($slashes * 2) + 1)
                $slashes = 0
                [void]$sb.Append('"')
                continue
            }
            if ($slashes -gt 0) {
                # Backslashes not before a quote are literal.
                [void]$sb.Append('\', $slashes)
                $slashes = 0
            }
            [void]$sb.Append($c)
        }
        # A run at the end sits immediately before the closing quote, so it
        # must be doubled or it would escape that quote and swallow the next
        # argument. This is the trailing-backslash case.
        if ($slashes -gt 0) { [void]$sb.Append('\', $slashes * 2) }
        [void]$sb.Append('"')
    }
    return $sb.ToString()
}

function Add-VeltrisArgumentList {
    <#
    .SYNOPSIS
        Put a correctly encoded ArgumentList into a Start-Process splat.

    .DESCRIPTION
        The one supported way to give Start-Process arguments in this
        codebase. It is a function rather than a line at each call site so
        that a future caller cannot reintroduce the array form by writing the
        obvious thing.

        An EMPTY argument vector adds no key at all: Start-Process rejects an
        empty ArgumentList, and a process with no arguments must be started
        without the parameter rather than with an empty one.

    .PARAMETER Splat
        The hashtable that will be splatted to Start-Process. Modified in
        place and also returned.

    .PARAMETER Arguments
        The argument vector.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)][hashtable]$Splat,
        [Parameter(Mandatory = $true)]
        [AllowNull()][AllowEmptyCollection()][AllowEmptyString()]
        [string[]]$Arguments
    )
    if ($null -eq $Arguments -or $Arguments.Length -eq 0) { return $Splat }
    $Splat['ArgumentList'] = (Get-VeltrisWin32CommandLine -Arguments $Arguments)
    return $Splat
}

function Start-VeltrisChildAndWait {
    <#
    .SYNOPSIS
        Start a child process and wait for it, with a bound.

    .DESCRIPTION
        THE ONE SUPPORTED WAY TO WAIT FOR A CHILD IN THIS CODEBASE, and the
        reason it exists is a measured hang.

        `Start-Process -Wait` does not wait for the process; it waits for the
        process AND for the inherited stream handles to close. When the
        waiting script is itself a grandchild of a process started with
        `-NoNewWindow` and redirected streams -- which is how the regression
        runner starts every suite -- those handles belong to the whole chain
        and never close. The child finishes, and the wait does not return.

        On 2026-11-30 that stopped `security-blockers.tests.ps1` dead after
        S701, for twenty minutes, with no output and no timeout. The composer
        it was waiting for had already exited; running the same command
        standalone took two seconds. FOUR OTHER CALL SITES in two suites had
        the same shape and had simply not been unlucky yet.

        This waits on the PROCESS, with a timeout, kills it if the timeout
        passes, and then calls the parameterless `WaitForExit()` -- which is
        required, because `WaitForExit(int)` does not flush the redirected
        streams and the output files can still be short without it.

        A hang now produces a FAILING assertion instead of a run that never
        finishes. That difference is the whole point: a suite that stops is
        indistinguishable from a suite that is slow, and neither can be read.

    .PARAMETER Splat
        The Start-Process splat, with its redirections already set. Must NOT
        contain `Wait`; it is removed if present, because passing both is the
        defect this function exists to remove.

    .PARAMETER Arguments
        The argument vector, encoded by Add-VeltrisArgumentList.

    .PARAMETER TimeoutMs
        How long to wait before killing the child. Default three minutes.

    .OUTPUTS
        An object with Exit (-999 on a timeout), TimedOut, and Process.
    #>
    [CmdletBinding()]
    param(
        [Parameter(Mandatory = $true)][hashtable]$Splat,
        [Parameter(Mandatory = $false)]
        [AllowNull()][AllowEmptyCollection()][AllowEmptyString()]
        [string[]]$Arguments = @(),
        [Parameter(Mandatory = $false)][int]$TimeoutMs = 180000
    )
    $sp = @{}
    foreach ($k in $Splat.Keys) { $sp[$k] = $Splat[$k] }
    # Passing -Wait alongside this would reintroduce exactly the hang.
    [void]$sp.Remove('Wait')
    $sp['PassThru'] = $true
    if ($null -ne $Arguments -and $Arguments.Length -gt 0) {
        $sp = Add-VeltrisArgumentList -Splat $sp -Arguments $Arguments
    }
    $p = Start-Process @sp
    # Quirk: .ExitCode stays $null unless the Handle is read before exit.
    $null = $p.Handle
    if (-not $p.WaitForExit($TimeoutMs)) {
        try { $p.Kill() } catch { }
        $null = $p.WaitForExit(10000)
        return [pscustomobject]@{ Exit = -999; TimedOut = $true; Process = $p }
    }
    $p.WaitForExit()
    return [pscustomobject]@{ Exit = $p.ExitCode; TimedOut = $false; Process = $p }
}
