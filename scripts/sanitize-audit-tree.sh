#!/usr/bin/env bash
# sanitize-audit-tree.sh — replace this machine's identity in an EXPORTED tree.
#
#   cd <exported tree> && /path/to/scripts/sanitize-audit-tree.sh
#
# Run by scripts/public-snapshot.sh --sanitize, between the export and the
# checks. It must never be run inside a working checkout: it refuses if the
# current directory is a Git repository, because its whole purpose is to edit
# a disposable copy and leave the authoritative source alone.
#
# WHAT IT REPLACES, and nothing else:
#
#   1. The machine name, wherever it appears      -> <host>
#   2. This account's name -> <account>, ONLY where it is a path component
#      directly after Users/ or home/, in any of the four separator
#      spellings (\ \\ / \/).
#      The replacements are spelled with angle brackets on purpose: they read as
#      placeholders to a person, and the any-home pattern cannot match them, so
#      a sanitized tree passes the identity scan on its own merits instead of
#      needing an exception written for it.
#
# WHAT IT DELIBERATELY DOES NOT DO:
#
#   * It does not replace the account name as a bare word. On this host the
#     account is named with an ordinary English word, and a blind substitution
#     would rewrite prose, identifiers and environment-variable names across
#     the tree. Path context is the whole safeguard.
#   * It does not replace the `C:\Users\` or `/home/` prefix itself. Those
#     prefixes are generic and name nobody, and tests/harness_guard.rs detects
#     host paths by exactly those prefixes: removing them would silently turn
#     a passing guard into a vacuous one. Keeping them means the guard still
#     sees what it is meant to see, and the account is still gone.
#   * It does not touch harness/MANIFEST.sha256. That file records the harness
#     AS IMPORTED and is never edited to agree with a later change; the change
#     is explained in harness/CHANGES-SINCE-IMPORT.md instead, which is what
#     this script appends to.
#
# It prints a ledger line for every change — path, line number, and the SHA-256
# of that line before and after — and a summary. Its stdout is recorded in the
# snapshot manifest, so every edit in a sanitized package is accounted for.
#
# Exit status: 0 done (possibly with no changes), 1 refused or failed.

set -uo pipefail

# Refuse to run on a working checkout. The test is deliberately narrow: `git
# rev-parse` walks UP the directory tree, and on this host the account's own
# home directory is itself a repository, so a bare rev-parse would refuse
# everywhere. What matters is whether THIS directory is the top of a checkout.
here="$(pwd -P)"
top="$(git rev-parse --show-toplevel 2>/dev/null || true)"
if [ -e .git ] || { [ -n "$top" ] && [ "$(cd "$top" 2>/dev/null && pwd -P)" = "$here" ]; }; then
    echo "REFUSED: this is a Git working tree. Sanitize an exported copy, never the source." >&2
    exit 1
fi

acct="$(id -un 2>/dev/null || true)"
[ -n "$acct" ] || acct="${USERNAME:-${USER:-}}"
host="$(hostname 2>/dev/null || true)"
[ -n "$host" ] || host="${COMPUTERNAME:-}"
host="${host%%.*}"

if [ "${#acct}" -lt 3 ]; then
    echo "REFUSED: cannot determine this account's name (got '${acct}')." >&2
    exit 1
fi
if [ -z "$host" ] || [ "$host" = localhost ]; then
    echo "REFUSED: cannot determine this machine's name." >&2
    exit 1
fi

ACCT_REPL="<account>"
HOST_REPL="<host>"

# One separator, in any of the four spellings a file can carry.
SEP='(\\\\|\\/|[\\/])'
# A character that ends a path component. The end-of-line case is a second
# expression, because an anchor inside an alternation is not portable.
BOUND='[^A-Za-z0-9._-]'

digest() { printf '%s' "${1%$'\r'}" | sha256sum | cut -d' ' -f1; }

changed_files=()
changes=0

echo "SANITIZATION LEDGER"
echo
printf '  rule 1  machine name            -> %s\n' "$HOST_REPL"
printf '  rule 2  account in a Users/ or home/ path component -> %s\n' "$ACCT_REPL"
echo
printf '  %-52s %-5s %s\n' file line 'line digest before -> after'

# One pass to find the files that carry this machine's identity at all, so the
# copy-substitute-compare below runs on a handful of files and not on a
# thousand. The pattern is a superset of what the substitutions match: it does
# not require the trailing boundary they do, so it cannot miss a file.
cands="$(mktemp)"
LC_ALL=C grep -rlI -E -i \
    -e "$host" \
    -e "(Users${SEP}|home${SEP})${acct}" \
    . >"$cands" 2>/dev/null || true

while IFS= read -r f; do
    f="${f#./}"
    [ -n "$f" ] && [ -f "$f" ] || continue
    case "$f" in harness/MANIFEST.sha256) continue ;; esac

    before="$(mktemp)"
    cp -- "$f" "$before"
    # -b is essential, not cosmetic: without it GNU sed on this host writes the
    # output in text mode and strips the CRLF line endings this repository
    # commits, which would silently rewrite every text file in the tree.
    LC_ALL=C sed -b -E -i \
        -e "s@${host}@${HOST_REPL}@gI" \
        -e "s@(Users${SEP})${acct}(${BOUND})@\1${ACCT_REPL}\3@gI" \
        -e "s@(Users${SEP})${acct}(\r?)\$@\1${ACCT_REPL}\3@gI" \
        -e "s@(home${SEP})${acct}(${BOUND})@\1${ACCT_REPL}\3@gI" \
        -e "s@(home${SEP})${acct}(\r?)\$@\1${ACCT_REPL}\3@gI" \
        -- "$f"

    if cmp -s -- "$before" "$f"; then
        rm -f "$before"
        continue
    fi
    changed_files+=("$f")
    n=0
    while IFS= read -r old && IFS= read -r new <&3; do
        n=$((n + 1))
        [ "$old" = "$new" ] && continue
        changes=$((changes + 1))
        printf '  %-52s %-5s %s -> %s\n' "$f" "$n" \
            "$(digest "$old")" "$(digest "$new")"
    done <"$before" 3<"$f"
    rm -f "$before"
done <"$cands"
rm -f "$cands"

echo
echo "  $changes line(s) in ${#changed_files[@]} file(s)"

# --- harness bookkeeping -----------------------------------------------------
# A changed harness file must be accounted for by the two manifests the harness
# guard checks, in the way that guard insists on.
harness_changed=()
for f in ${changed_files[@]+"${changed_files[@]}"}; do
    case "$f" in harness/*) harness_changed+=("$f") ;; esac
done

if [ "${#harness_changed[@]}" -gt 0 ]; then
    echo
    echo "HARNESS BOOKKEEPING"
    ledger=harness/CHANGES-SINCE-IMPORT.md
    {
        echo
        echo "---"
        echo
        echo "## Sanitization for the independent-audit package"
        echo
        echo "Applied by \`scripts/sanitize-audit-tree.sh\` to an exported copy, not to"
        echo "the source. The authoritative tree still carries the original bytes; this"
        echo "package does not, and that is the only difference."
        echo
        for f in "${harness_changed[@]}"; do
            origin="$(LC_ALL=C awk -v p="$f" '$2 == p { print $1 }' harness/MANIFEST.sha256 2>/dev/null | head -1)"
            now="$(sha256sum -- "$f" | cut -d' ' -f1)"
            echo "### \`$f\`"
            echo
            echo "* origin  \`${origin:-not in the origin manifest}\`"
            echo "* now     \`$now\`"
            echo "* commit  cycle 28, audit-package sanitization (exported copy only)"
            echo
            echo "**Why.** The file carried this machine's account name inside a default"
            # Do NOT write the drive-and-profile prefix literally here. This file
            # lives under harness/, and tests/harness_guard.rs inventories harness
            # files that name a home directory with an assert_eq! on the EXACT set.
            # Quoting the prefix in prose about keeping the prefix made this file a
            # second member of that set, and the sanitized tree failed a test the
            # source tree passes. Describe it; never reproduce it.
            echo "path. The account component is replaced; the Windows user-profile"
            echo "prefix is kept deliberately, so \`tests/harness_guard.rs::finds_host_path\`"
            echo "still sees the file and its known-defect assertion is unchanged rather"
            echo "than made vacuous."
            echo "The defaults are overridable by environment variable, so an auditor's run"
            echo "is unaffected; on the originating machine one of them pointed at a file"
            echo "that exists, and that run would now report it absent unless the variable"
            echo "is set. The recorded result is preserved in the evidence set."
            echo
        done
    } >>"$ledger"
    echo "  appended a section to $ledger for ${#harness_changed[@]} file(s)"

    cur=harness/MANIFEST.current.sha256
    if [ -f "$cur" ]; then
        for f in "${harness_changed[@]}" "$ledger"; do
            [ -f "$f" ] || continue
            new="$(sha256sum -- "$f" | cut -d' ' -f1)"
            tmp="$(mktemp)"
            LC_ALL=C awk -v p="$f" -v d="$new" \
                '$2 == p { print d "  " p; done = 1; next } { print } END { if (!done) print d "  " p }' \
                "$cur" >"$tmp"
            mv "$tmp" "$cur"
            printf '  %-52s %s  (current manifest)\n' "$f" "$new"
        done
        echo "  harness/MANIFEST.sha256 left untouched, as its own header requires"
    fi
fi

# POST-CONDITION. tests/harness_guard.rs inventories the harness files that name
# a machine's home directory and asserts, with assert_eq! on the exact set, that
# the set is the one known defect and nothing more. Writing the drive-and-profile
# prefix into a file under harness/ -- even in prose explaining that the prefix
# was deliberately kept -- adds a member to that set, and the sanitized tree then
# fails a test the source tree passes. That happened. It is caught here now
# instead of an hour later in a test run, and it is fixed by rewording what this
# script writes, never by relaxing the assertion.
hostpat='c:[\\/]+users[\\/]'
offenders=()
while IFS= read -r f; do
    offenders+=("$f")
done < <(find harness -type f 2>/dev/null |
    LC_ALL=C xargs -r grep -liE "$hostpat" 2>/dev/null | sort)
if [ ${#offenders[@]} -gt 1 ] ||
   { [ ${#offenders[@]} -eq 1 ] && [ "${offenders[0]}" != "harness/tests/build-provenance.test.mjs" ]; }; then
    echo
    echo "REFUSED: a file under harness/ names a home directory beyond the one" >&2
    echo "known defect, so tests/harness_guard.rs will fail on this tree:" >&2
    printf '  %s\n' "${offenders[@]}" >&2
    echo "Reword what this script writes. Do not touch the assertion." >&2
    exit 4
fi
echo "post-condition  harness host-path inventory unchanged (${#offenders[@]} file(s), the known defect only)"

echo
echo "SANITIZATION COMPLETE"
exit 0
