# ---------------------------------------------------------------------------
# VeltrisSuiteState.ps1 -- THE ONE PLACE A SUITE'S OUTCOME IS DECIDED
#
# ===== CYCLE 27, PRIORITY 4 =====
#
# This holds the classification that Invoke-VeltrisRegression.ps1 applies to
# every suite it runs. It lives in its own file, and is dot-sourced rather
# than copied, for the same reason VeltrisArgv.ps1 does: so that the suite
# which tests it is testing the code that runs.
#
# That matters more here than it looks. Cycle 26 found that the `Unreadable,
# 0 assertions` path reported a BUILD FAILURE as an unparseable transcript --
# and recorded the defect as DORMANT, not fixed, because nothing exercised it.
# A reporting path that no test can reach is exactly how that happened. While
# this decision sat inline inside Invoke-Suite, no test could call it with a
# controlled transcript and a controlled exit code, so three of its states had
# never been observed to fire at all.
# ---------------------------------------------------------------------------

function Remove-AnsiSequences {
    <#
    .SYNOPSIS
      Strip ANSI SGR/CSI escape sequences from a transcript.
    .DESCRIPTION
      EVERY CLASSIFICATION BELOW IS ANCHORED TO LINE START, and a colourised
      cargo diagnostic does not start with `error` -- it starts with
      `<ESC>[1m<ESC>[91m`. So a suite that failed to build was classified from
      output the patterns could not match.

      This was not hypothetical. The first CI run on 2026-12-20 failed SS001
      and SS003 for exactly this reason: the workflow sets
      `CARGO_TERM_COLOR: always` for every job, cargo therefore emitted
      `<ESC>[1m<ESC>[91merror[E0308]<ESC>[0m...`, and `(?m)^error\[E\d+\]: `
      never matched. Measured both ways on 2026-12-20: with
      CARGO_TERM_COLOR=never the pattern matches, with `always` it does not,
      on identical source and the same exit code 101.

      The classification itself is NOT relaxed to accommodate this -- the
      patterns stay anchored, and Blocked, Failed, NotExecuted and Unreadable
      stay exactly as distinct as they were. Only the assumption that a
      transcript is uncoloured is corrected, by making it true before the
      patterns are applied.
    #>
    param([AllowEmptyString()][string]$Text = '')
    if ([string]::IsNullOrEmpty($Text)) { return $Text }
    # ESC is written as [char]27, NOT as the backtick-e escape: this harness
    # runs under Windows PowerShell 5.1, where `e is not an escape at all and
    # yields the literal letter "e". The first attempt at this function used it
    # and silently stripped nothing, leaving SS001 failing exactly as before.
    $esc = [regex]::Escape([string][char]27)
    # CSI ... final byte, plus the two-character sequences such as ESC ( B.
    return [regex]::Replace($Text, ($esc + '\[[0-9;?]*[ -/]*[@-~]|' + $esc + '[@-Z\\\-_]'), '')
}

function Get-SuiteState {
    <#
    .SYNOPSIS
      Decide a suite's outcome from its transcript and its exit status.
    .DESCRIPTION
      Pure: it reads no disk, no clock and no global state, so a test can put
      it in any situation a real suite could reach. Returns an object with
      State and Reason.
    #>
    param(
        [AllowEmptyString()][string]$Text = '',
        [int]$ExitCode = 0,
        [bool]$GotCount = $false,
        [int]$Ids = 0,
        [int]$Failed = 0
    )

    # Make the uncoloured-transcript assumption true before anything is matched.
    # See Remove-AnsiSequences: the patterns below are all anchored to line
    # start, and CI colourises cargo output.
    $Text = Remove-AnsiSequences -Text $Text

    $state = 'Passed'
    $reason = ''

    # ===== CYCLE 27, PRIORITY 4 requirements 1, 2 and 4 =====
    #
    # THE EXIT STATUS IS CONSULTED BEFORE THE OUTPUT IS PARSED. Until Cycle 27
    # the first question asked was "could a count be read", and the answer for
    # a suite that FAILED TO BUILD is "no" -- so a cargo exit of 101 with
    # "error: could not compile" in its transcript was reported as
    # "Unreadable, 0 assertions, no assertion count could be read from the
    # output". That sentence describes the SYMPTOM and throws away the CAUSE,
    # which was sitting in the exit code and in the transcript the whole time.
    #
    # A SUITE THAT NEVER RAN IS NOT A SUITE THAT RAN AND SAID NOTHING, and the
    # three cases are distinct states instead of one word covering all of them:
    #   NotExecuted  no output at all -- requirement 2, stated explicitly
    #                rather than inferred from a missing count
    #   Blocked      a prerequisite failed, and the reason NAMES it
    #   Unreadable   it ran, exited 0, and its output still cannot be parsed.
    #                That is the only case the old word honestly described.
    $buildBroken = [regex]::Match($Text, '(?m)^error(\[E\d+\])?: .*$')
    # The suite's OWN declaration of how many assertions it did not run.
    # Tolerant of both wordings in the tree: `blocked         : 5  (not
    # executed; ...)` in wallet-encryption and `blocked (not executed) : 103`
    # in node-lifecycle. Anchored to line start so prose cannot match.
    $declaredBlocked = 0
    $bm = [regex]::Match($Text, '(?m)^[ \t]*blocked[^:\r\n]*:[ \t]*([0-9]+)')
    if ($bm.Success) { $declaredBlocked = [int]$bm.Groups[1].Value }

    if ($Text.Trim() -eq '') {
        $state = 'NotExecuted'
        $reason = ('the suite produced NO OUTPUT AT ALL and exited {0}; nothing ran, so nothing is established' -f $ExitCode)
    } elseif (-not $GotCount -and $buildBroken.Success) {
        $state = 'Blocked'
        $reason = ('BLOCKED before testing: {0} (exit {1})' -f $buildBroken.Value.Trim(), $ExitCode)
    } elseif (-not $GotCount -and $ExitCode -ne 0) {
        $state = 'Blocked'
        $reason = ('BLOCKED: the suite exited {0} without reporting an assertion count, so it did not reach its first assertion' -f $ExitCode)
    } elseif (-not $GotCount) {
        # NO COUNT IS A FAILURE, NOT A PASS. It exited 0 and its output still
        # cannot be read, which is a defect in the suite or in this parser.
        $state = 'Unreadable'
        $reason = 'the suite exited 0 but no assertion count could be read from its output'
    } elseif ($Ids -eq 0) {
        # A COUNT OF ZERO IS ALSO NOT A PASS, and this was a real gap: an
        # earlier version required only that a count be FOUND. A suite that
        # printed "unique test ids : 0" -- because its fixture was missing, or
        # it exited before its first assertion -- matched the pattern, got
        # GotCount = true, had 0 failures and exit 0, and was reported Passed.
        # Zero assertions is zero evidence.
        $state = 'ZeroAssertions'
        $reason = 'the suite reported 0 assertions, so it established nothing'
    } elseif ($Failed -gt 0 -or $ExitCode -ne 0) {
        $state = 'Failed'
        $reason = ("{0} assertion(s) failed; exit {1}" -f $Failed, $ExitCode)
    } elseif ($declaredBlocked -gt 0) {
        # ===== CYCLE 27: A DECLARED BLOCK IS NOT A PASS =====================
        #
        # FOUND BY READING THE CONSUMER, NOT BY A FAILURE. Cycle 26 gave
        # `wallet-encryption.tests.ps1` a three-valued WE004 so that a
        # provenance block would stop being reported as a wallet-encryption
        # FAILURE. That half is right and stands. But blocked ids are REMOVED
        # from the assertion count, `$script:Fail` stays 0, and the suite ends
        # `exit 0` -- so with a count present, no failures and exit 0 this
        # function returned Passed, and the gate counted a green suite whose
        # prerequisites were never verified.
        #
        # IN ONE RESPECT THAT IS WORSE THAN WHAT IT REPLACED. Cycle 25 printed
        # `WE004 FAILED`: mislabelled, but visible and not green. The
        # corrected label made the condition INVISIBLE to the gate. Fixing a
        # misleading label and introducing a false green in the same change is
        # the pattern this project keeps meeting, and it is why the four-way
        # distinction has to be enforced where the OUTCOME is decided and not
        # only where the line is printed.
        #
        # A FAILURE STILL OUTRANKS A BLOCK -- the branch above runs first --
        # because a suite that both failed and blocked has a real defect to
        # report, and `Blocked` would bury it.
        #
        # MEASURED AGAINST THE PRESERVED TRANSCRIPTS before shipping, so this
        # changes exactly what it should: `blocked ... : 0` appears in 8
        # node-lifecycle and 3 wallet-encryption runs and is untouched; the
        # two wallet-encryption runs reporting 5 blocked are the provenance
        # case and flip Passed -> Blocked; the three node-lifecycle runs
        # reporting 103 carry failures and stay Failed.
        $state = 'Blocked'
        $reason = ("BLOCKED: the suite ran and reported {0} assertion(s) NOT EXECUTED, so " +
                   "those properties are unverified -- a block is not a pass, even with 0 " +
                   "failures and exit 0") -f $declaredBlocked
    }

    return [pscustomobject]@{ State = $state; Reason = $reason }
}
