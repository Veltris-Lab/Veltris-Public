#requires -Version 5.1
<#
.SYNOPSIS
    Re-port a node.toml so several nodes can run on one host -- and REFUSE
    rather than half-do it.

.DESCRIPTION
    WHY THIS FILE EXISTS.

    The two-node synchronization scenario (NL601-NL606) has failed in two
    consolidated regression runs -- 2026-11-30 and 2026-12-01 -- and passed
    standalone afterwards both times. Investigating it turned up a latent
    trap in the harness that wrote the configuration:

        if ($l -cmatch '^peers\s*=') { $l = 'peers = [...]' }

    That rewrites a `peers` line IF ONE ALREADY EXISTS, does nothing at all
    if one does not, and VERIFIES NOTHING AFTERWARDS. A node whose peer list
    never got written prints

        warning   no peers and no seeds are configured

    and sits at height 0 for ever -- which is exactly the observed symptom,
    from a cause that leaves no trace in the transcript. The template has
    carried a root-level `peers` key throughout, so this is not yet shown to
    be the cause of anything; it is a silent no-op waiting for the day `init`
    stops emitting an empty list.

    A harness that cannot tell "I configured a peer" from "I configured
    nothing" cannot be used to judge whether synchronization works.

    THE SECOND DEFECT, found while writing this. The predecessor matched
    `^p2p_port\s*=` with no idea which TOML table it was in. In the node.toml
    `init` actually writes, the ports are NOT root keys:

        peers = []                 <- root
        relay_peers = []           <- root
        log_level = "info"         <- root
        [services]
        p2p_port = 28444           <- services.p2p_port
        relay_port = 28445
        observe_port = 28446

    So "is the key I am about to rewrite present?" could not even be asked:
    the question has no answer without the table. Every key here is
    addressed as table.key, root keys included.

    THREE PROPERTIES, none of which the predecessor had.

      1. FAIL CLOSED ON A MISSING KEY. Every key this function is asked to
         set must be present exactly once, in its own table. A missing key is
         a CHANGED CONFIGURATION TEMPLATE, which is a thing to find out about
         deliberately, not to paper over by inserting a line and guessing
         which table it lands in. A duplicate is refused too: TOML forbids it
         and the node rejects the file.

      2. VERIFY THE FILE AFTER WRITING IT. The text written is read back off
         the disk and parsed again, and every value compared with what was
         asked for. The in-memory list is not evidence: the question is what
         the next process will read.

      3. OPTIONALLY, VERIFY IT WITH THE PROGRAM THAT CONSUMES IT. With
         -VerifyWith <veltris-node.exe>, `check --dir` runs against the
         directory and its own `peers N for blocks, M for relay` line is
         compared with the requested counts. That is the consuming program's
         reading of the file rather than this script's.

    Rewrites are done on the object model of the text, line by line, rather
    than with one broad regex -- `relay_port` contains `p2p_port`'s suffix and
    a loose pattern rewrites the wrong line. That reasoning is inherited from
    the predecessor; it was right as far as it went.

.NOTES
    Dot-source it. It defines Set-VeltrisNodeTomlPorts and
    Get-VeltrisNodeTomlKeys and changes nothing on import.
#>

Set-StrictMode -Version 2.0

# Where each settable key lives, and what kind of value it takes.
#   Table '' is the root section, above the first [header].
$script:VeltrisTomlSpec = @{
    'peers'        = @{ Table = '';         Kind = 'list' }
    'relay_peers'  = @{ Table = '';         Kind = 'list' }
    'log_level'    = @{ Table = '';         Kind = 'string' }
    'p2p_port'     = @{ Table = 'services'; Kind = 'int' }
    'relay_port'   = @{ Table = 'services'; Kind = 'int' }
    'observe_port' = @{ Table = 'services'; Kind = 'int' }
}

function Get-VeltrisNodeTomlKeys {
    <#
      Parse a node.toml into table-qualified keys, returning the value of each
      and how many times each appeared.

      This is NOT a general TOML parser and does not pretend to be one. It
      reads what this file writes and what `init` writes: one `key = value`
      per line, `[table]` headers, `#` comments, integers, quoted strings,
      single-quoted literal strings and arrays of quoted strings. Dotted keys,
      inline tables, arrays of tables and multi-line arrays are not
      understood -- and a file containing one is reported as not containing
      the key, which fails closed rather than guessing.

      The returned names are 'peers' for a root key and 'services.p2p_port'
      for a key in a table, so "present exactly once" is a statement about
      one specific key and not about every line that ends in _port.
    #>
    param([Parameter(Mandatory = $true)][string]$Path)
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        throw ("node.toml not found: {0}" -f $Path)
    }
    $values = @{}
    $counts = @{}
    $table = ''
    foreach ($line in [System.IO.File]::ReadAllLines($Path)) {
        $t = $line.Trim()
        if ($t -eq '' -or $t.StartsWith('#')) { continue }
        $h = [regex]::Match($t, '^\[\s*([A-Za-z_][A-Za-z0-9_.]*)\s*\]$')
        if ($h.Success) { $table = $h.Groups[1].Value; continue }
        if ($t.StartsWith('[')) { $table = '<unparsed>'; continue }
        $m = [regex]::Match($line, '^\s*([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(.*?)\s*$')
        if (-not $m.Success) { continue }
        $name = $m.Groups[1].Value
        $raw = $m.Groups[2].Value
        $qual = $(if ($table -eq '') { $name } else { $table + '.' + $name })
        if (-not $counts.ContainsKey($qual)) { $counts[$qual] = 0 }
        $counts[$qual] = $counts[$qual] + 1
        if ($raw -cmatch '^\[(.*)\]$') {
            $inner = $Matches[1].Trim()
            if ($inner -eq '') {
                $values[$qual] = @()
            } else {
                $values[$qual] = @([regex]::Matches($inner, '"([^"]*)"') |
                    ForEach-Object { $_.Groups[1].Value })
            }
        } elseif ($raw -cmatch '^-?[0-9]+$') {
            $values[$qual] = [int]$raw
        } elseif ($raw -cmatch '^"(.*)"$' -or $raw -cmatch "^'(.*)'$") {
            $values[$qual] = $Matches[1]
        } else {
            $values[$qual] = $raw
        }
    }
    return [pscustomobject]@{ Values = $values; Counts = $counts; Path = $Path }
}

function Set-VeltrisNodeTomlPorts {
    <#
      Set the ports and the peer lists of a data directory's node.toml, and
      refuse unless the file afterwards says exactly that.

      Throws -- never returns a partial success -- when a key it was asked to
      set is absent or duplicated, or when the file read back does not carry
      the requested values. The exception message quotes the file, because the
      one thing the two historical failures lacked was the configuration the
      node had actually been given.
    #>
    param([Parameter(Mandatory = $true)][string]$Dir,
          [Parameter(Mandatory = $true)][int]$P2p,
          [Parameter(Mandatory = $true)][int]$Relay,
          [Parameter(Mandatory = $true)][int]$Observe,
          [Parameter(Mandatory = $false)][AllowEmptyCollection()][string[]]$Peers = @(),
          [Parameter(Mandatory = $false)][AllowEmptyCollection()][string[]]$RelayPeers = @(),
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$LogLevel = '',
          [Parameter(Mandatory = $false)][AllowEmptyString()][string]$VerifyWith = '')
    $path = Join-Path $Dir 'node.toml'
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
        throw ("node.toml not found, so there is nothing to re-port: {0}" -f $path)
    }

    # -- 1. what must be there, checked before anything is written ---------
    $wanted = @{
        'p2p_port'     = $P2p
        'relay_port'   = $Relay
        'observe_port' = $Observe
        'peers'        = @($Peers)
        'relay_peers'  = @($RelayPeers)
    }
    if ($LogLevel -ne '') { $wanted['log_level'] = $LogLevel }
    $qualOf = @{}
    foreach ($k in $wanted.Keys) {
        if (-not $script:VeltrisTomlSpec.ContainsKey($k)) {
            throw ("Set-VeltrisNodeTomlPorts does not know where '{0}' lives" -f $k)
        }
        $tbl = $script:VeltrisTomlSpec[$k].Table
        $qualOf[$k] = $(if ($tbl -eq '') { $k } else { $tbl + '.' + $k })
    }
    $before = Get-VeltrisNodeTomlKeys -Path $path
    $missing = @()
    $dup = @()
    foreach ($k in $wanted.Keys) {
        $q = $qualOf[$k]
        $n = 0
        if ($before.Counts.ContainsKey($q)) { $n = $before.Counts[$q] }
        if ($n -eq 0) { $missing += $q }
        elseif ($n -gt 1) { $dup += ("{0} x{1}" -f $q, $n) }
    }
    if ($missing.Count -gt 0 -or $dup.Count -gt 0) {
        # FAIL CLOSED. The predecessor silently did nothing here.
        throw ((@(
            "node.toml cannot be re-ported: the configuration template is not what this harness expects.",
            ("  file       : {0}" -f $path),
            ("  missing    : {0}" -f $(if ($missing.Count) { ($missing | Sort-Object) -join ', ' } else { '(none)' })),
            ("  duplicated : {0}" -f $(if ($dup.Count) { ($dup | Sort-Object) -join ', ' } else { '(none)' })),
            "  A missing key means 'init' no longer writes it where this harness looks.",
            "  Setting the ports and leaving the peer list unwritten produces a node that",
            "  starts, listens, and never synchronizes with anyone -- indistinguishable in",
            "  a transcript from broken synchronization. Fix the harness against the new",
            "  template deliberately.",
            '',
            '--- node.toml as found ---',
            [System.IO.File]::ReadAllText($path)
        ) -join "`r`n"))
    }

    # -- 2. rewrite, on the object model of the text, line by line ---------
    $lines = [System.IO.File]::ReadAllLines($path)
    $outLines = New-Object 'System.Collections.Generic.List[string]'
    $rendered = @{}
    $table = ''
    foreach ($line in $lines) {
        $l = $line
        $t = $l.Trim()
        $h = [regex]::Match($t, '^\[\s*([A-Za-z_][A-Za-z0-9_.]*)\s*\]$')
        if ($h.Success) {
            $table = $h.Groups[1].Value
        } elseif ($t.StartsWith('[')) {
            $table = '<unparsed>'
        } elseif ($t -ne '' -and -not $t.StartsWith('#')) {
            $m = [regex]::Match($l, '^(\s*)([A-Za-z_][A-Za-z0-9_]*)\s*=')
            if ($m.Success) {
                $name = $m.Groups[2].Value
                $qual = $(if ($table -eq '') { $name } else { $table + '.' + $name })
                $hit = @($wanted.Keys | Where-Object { $qualOf[$_] -ceq $qual })
                if ($hit.Count -eq 1) {
                    $key = $hit[0]
                    $indent = $m.Groups[1].Value
                    $v = $wanted[$key]
                    switch ($script:VeltrisTomlSpec[$key].Kind) {
                        'list' {
                            $l = ("{0}{1} = [{2}]" -f $indent, $key,
                                ((@($v) | ForEach-Object { '"' + $_ + '"' }) -join ', '))
                        }
                        'int' { $l = ("{0}{1} = {2}" -f $indent, $key, [int]$v) }
                        default { $l = ("{0}{1} = `"{2}`"" -f $indent, $key, $v) }
                    }
                    $rendered[$key] = $true
                }
            }
        }
        [void]$outLines.Add($l)
    }
    # Belt and braces: the pre-flight said every key is present exactly once,
    # so the writer must have matched every key. If the two passes disagree
    # about the same file, NOTHING is written.
    $notRendered = @($wanted.Keys | Where-Object { -not $rendered.ContainsKey($_) })
    if ($notRendered.Count -gt 0) {
        throw ("node.toml re-port aborted: {0} found by the reader but not matched by the writer, in {1}. Nothing was written." -f
            (($notRendered | ForEach-Object { $qualOf[$_] } | Sort-Object) -join ', '), $path)
    }
    [System.IO.File]::WriteAllLines($path, $outLines.ToArray())

    # -- 3. verify the FILE, by reading it back off the disk ---------------
    $after = Get-VeltrisNodeTomlKeys -Path $path
    $bad = New-Object 'System.Collections.Generic.List[string]'
    foreach ($k in ($wanted.Keys | Sort-Object)) {
        $q = $qualOf[$k]
        $n = 0
        if ($after.Counts.ContainsKey($q)) { $n = $after.Counts[$q] }
        if ($n -ne 1) {
            [void]$bad.Add(("{0}: appears {1} time(s), expected 1" -f $q, $n))
            continue
        }
        $got = $after.Values[$q]
        $exp = $wanted[$k]
        switch ($script:VeltrisTomlSpec[$k].Kind) {
            'list' {
                $g = (@($got) -join '|')
                $e = (@($exp) -join '|')
                if ($g -cne $e) { [void]$bad.Add(("{0}: file says [{1}], asked for [{2}]" -f $q, $g, $e)) }
            }
            'int' {
                if ([int]$got -ne [int]$exp) { [void]$bad.Add(("{0}: file says {1}, asked for {2}" -f $q, $got, $exp)) }
            }
            default {
                if ([string]$got -cne [string]$exp) { [void]$bad.Add(("{0}: file says {1}, asked for {2}" -f $q, $got, $exp)) }
            }
        }
    }
    if ($bad.Count -gt 0) {
        throw ((@(
            "node.toml was written but does not say what was asked for:",
            ("  file : {0}" -f $path)
        ) + ($bad | ForEach-Object { '  ! ' + $_ }) + @(
            '',
            '--- node.toml as written ---',
            [System.IO.File]::ReadAllText($path)
        )) -join "`r`n")
    }

    # -- 4. optionally, let the consuming program read it ------------------
    # `check` parses node.toml with the node's own serde types and prints its
    # own count of configured peers. It opens no chain, binds no port and
    # touches no wallet, so it is safe on a directory a node is using.
    $checked = ''
    if ($VerifyWith -ne '') {
        if (-not (Test-Path -LiteralPath $VerifyWith -PathType Leaf)) {
            throw ("-VerifyWith names no executable: {0}" -f $VerifyWith)
        }
        $tmp = [System.IO.Path]::GetTempFileName()
        try {
            $p = Start-Process -FilePath $VerifyWith -ArgumentList @('check', '--dir', $Dir) `
                -NoNewWindow -PassThru -RedirectStandardOutput $tmp -RedirectStandardError ($tmp + '.err')
            $null = $p.Handle
            if (-not $p.WaitForExit(60000)) {
                try { $p.Kill() } catch { }
                throw ("check --dir {0} did not finish in 60 s" -f $Dir)
            }
            $txt = ''
            foreach ($f in @($tmp, ($tmp + '.err'))) {
                if (Test-Path -LiteralPath $f) { $txt += [System.IO.File]::ReadAllText($f) }
            }
            if ($p.ExitCode -ne 0) {
                throw ("the node refuses the node.toml this harness just wrote (check exit {0}):`r`n{1}" -f $p.ExitCode, $txt)
            }
            $m = [regex]::Match($txt, '(?m)^peers\s+(\d+) for blocks, (\d+) for relay')
            if (-not $m.Success) {
                throw ("check did not report a peer count for {0}:`r`n{1}" -f $Dir, $txt)
            }
            $gotB = [int]$m.Groups[1].Value
            $gotR = [int]$m.Groups[2].Value
            # The node counts peers_for(Blocks) and peers_for(Relay), which is
            # not simply the length of each list: a block peer with no relay
            # counterpart is not dialled for relay. So this asserts what it
            # can -- the node must see at least as many as were written, and
            # none when none were written.
            if ($gotB -lt @($Peers).Count -or $gotR -lt @($RelayPeers).Count) {
                throw ("the node reads fewer peers than were written to {0}: it says {1} for blocks and {2} for relay; {3} and {4} were written.`r`n{5}" -f
                    $path, $gotB, $gotR, @($Peers).Count, @($RelayPeers).Count, $txt)
            }
            if (@($Peers).Count -eq 0 -and $gotB -ne 0) {
                throw ("no block peers were written to {0} but the node reads {1}" -f $path, $gotB)
            }
            $checked = ("check: {0} for blocks, {1} for relay" -f $gotB, $gotR)
        } finally {
            foreach ($f in @($tmp, ($tmp + '.err'))) {
                if (Test-Path -LiteralPath $f) { Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue }
            }
        }
    }

    return [pscustomobject]@{
        Path        = $path
        P2p         = $P2p
        Relay       = $Relay
        Observe     = $Observe
        Peers       = @($Peers)
        RelayPeers  = @($RelayPeers)
        LogLevel    = $LogLevel
        Verified    = $true
        NodeChecked = $checked
    }
}
