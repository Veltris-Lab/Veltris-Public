#!/usr/bin/env bash
# check-artifact-privacy.sh — refuse release artifacts that name the machine or
# the person that built them.
#
#   scripts/check-artifact-privacy.sh [--identity-file FILE] [--exceptions FILE]
#                                     [--relative-to DIR]
#                                     [--show] ARTIFACT...
#
# A binary built without path remapping carries absolute source paths: this
# checkout, and every dependency under the Cargo registry in the builder's home
# directory. Those paths name the account, and a published artifact is public
# forever. This scan looks, byte for byte, for what this machine would leak:
#
#   home         this account's home or profile directory
#   checkout     this repository's absolute path
#   cargo-home   CARGO_HOME (default ~/.cargo)
#   rustup-home  RUSTUP_HOME (default ~/.rustup)
#   username     the account name IN CONTEXT: as a path component in every
#                separator spelling, as name@, as ~name, and in the labelled
#                positions machine-readable output uses (user:, username=,
#                owner:, author:, login:, account:, logname:, "by name").
#                NEVER BARE -- a bare needle is the ordinary English word
#                "runner" on a GitHub runner; see the note at the needles.
#   hostname     the machine name (same length rule; never "localhost")
#   identity     full names ("First Last") and e-mail addresses of this
#                repository's commit authors, plus every line of --identity-file
#                and of $VELTRIS_PRIVACY_IDENTITY (newline-separated). Keep such
#                a file outside the repository.
#   any-home     any /home/<name>/, /Users/<name>/ or <drive>:\Users\<name>\
#                path, whoever's it is — a CI runner's path is not personal,
#                but it still means remapping did not happen
#
# SEPARATOR SPELLINGS. A Windows path is not only written one way, and a scan
# that knows one spelling is a scan that can be walked past. Every path needle
# and the any-home pattern accept, at each separator position:
#
#       \        a plain backslash, as a compiled binary carries it
#       \\       a doubled backslash, as a JSON, JavaScript, C or Rust string
#                literal must spell it
#       /        a forward slash, which Windows accepts everywhere
#       \/       an escaped solidus, which JSON permits
#
# Every path needle is also registered in its Windows form (C:\...) as well as
# the POSIX one, because under MSYS this script sees /c/... while the artifact
# it is scanning carries C:\....
#
# EXCEPTIONS. --exceptions names a file of reviewed exceptions, one per line:
#
#       <path> TAB privacy TAB <category> TAB <sha256> TAB <reason>
#
# where <sha256> is the digest of the exact matched LINE, with its trailing
# newline and any carriage return removed, and <path> is relative to the
# repository root, or to --relative-to when that names an exported tree. An
# exception therefore exempts one
# known piece of synthetic fixture content and nothing else: any other match in
# the same file, on any other line, still fails the scan. No directory, file
# extension or whole file is ever exempt. Entries that match nothing are
# reported as stale, so the list cannot rot unnoticed. Binary files take no
# exceptions at all — a release artifact is never a fixture.
#
# Each artifact is searched as-is and with NUL bytes removed, so UTF-16 strings
# (Windows resources) are found too. Findings are reported by category only; the
# matched value and the digest needed to write an exception are printed only
# with --show, so a CI log does not publish what the scan exists to keep
# private.
#
# Exit status: 0 clean, 1 something found, 2 usage or I/O error.

set -euo pipefail

usage() {
    sed -n '2,64p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
}

show=0
identity_file=""
exceptions_file=""
rel_root=""
artifacts=()
while [ $# -gt 0 ]; do
    case "$1" in
        --show) show=1 ;;
        --identity-file)
            [ $# -ge 2 ] || usage
            identity_file="$2"
            shift
            ;;
        --relative-to)
            [ $# -ge 2 ] || usage
            rel_root="$2"
            shift
            ;;
        --exceptions)
            [ $# -ge 2 ] || usage
            exceptions_file="$2"
            shift
            ;;
        -h | --help) usage ;;
        -*) echo "unknown option: $1" >&2; exit 2 ;;
        *) artifacts+=("$1") ;;
    esac
    shift
done
[ ${#artifacts[@]} -gt 0 ] || usage

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# Paths in the exceptions file are relative to this: the repository root by
# default, or the tree that --relative-to names.
if [ -n "$rel_root" ]; then
    rel_root="$(cd "$rel_root" 2>/dev/null && pwd -P)" || { echo "--relative-to: no such directory" >&2; exit 2; }
else
    rel_root="$root"
fi

# (category, needle, mode) triples. Modes: exact (case-sensitive), fold
# (case-insensitive; Windows paths and names are case-insensitive).
cats=()
needles=()
modes=()
add() {
    local cat="$1" needle="$2" mode="$3"
    [ -n "$needle" ] || return 0
    [ "${#needle}" -ge 3 ] || return 0
    local i
    for i in "${!needles[@]}"; do
        [ "${needles[$i]}" = "$needle" ] && return 0
    done
    cats+=("$cat")
    needles+=("$needle")
    modes+=("$mode")
}

# A path, in every spelling a file might carry it. Windows separators are
# matched case-insensitively whatever the caller asks, because the paths are.
add_path() {
    local cat="$1" p="$2" mode="${3:-fold}"
    [ -n "$p" ] || return 0
    add "$cat" "$p" "$mode"
    case "$p" in
        *\\*)
            add "$cat" "${p//\\/\\\\}" "$mode"   # C:\x    -> C:\\x
            add "$cat" "${p//\\//}" "$mode"      # C:\x    -> C:/x
            add "$cat" "${p//\\/\\/}" "$mode"    # C:\x    -> C:\/x
            ;;
    esac
    case "$p" in
        */*)
            add "$cat" "${p//\//\\/}" "$mode"    # /home/x -> \/home\/x
            ;;
    esac
}

real() { (cd "$1" 2>/dev/null && pwd -P) || printf '%s' "$1"; }
# The Windows spelling of an MSYS path, when this host can produce one.
win() { cygpath -w -- "$1" 2>/dev/null || printf '%s' "$1"; }

if [ -n "${HOME:-}" ] && [ "$HOME" != "/" ]; then
    add_path home "$HOME" exact
    add_path home "$(real "$HOME")" exact
    add_path home "$(win "$HOME")"
fi
[ -n "${USERPROFILE:-}" ] && add_path home "$USERPROFILE"
add_path checkout "$root" exact
add_path checkout "$(win "$root")"
cargo_home="${CARGO_HOME:-${HOME:-}/.cargo}"
rustup_home="${RUSTUP_HOME:-${HOME:-}/.rustup}"
add_path cargo-home "$cargo_home" exact
add_path cargo-home "$(real "$cargo_home")" exact
add_path cargo-home "$(win "$cargo_home")"
add_path rustup-home "$rustup_home" exact
add_path rustup-home "$(real "$rustup_home")" exact
add_path rustup-home "$(win "$rustup_home")"

# THE ACCOUNT NAME IS MATCHED IN CONTEXT, NEVER BARE.
#
# This used to end with
#
#     [ "${#u}" -ge 5 ] && add username "$u" fold
#
# a bare, case-folded needle for the account name. On a GitHub runner the
# account is "runner", so the needle was the ordinary English word, and on
# 2026-12-27 the Linux packaging job refused its own bundle over
# docs/release/Reproducible-Builds.md line 103 -- the sentence that explains
# this screen's any-home category, which says "a CI runner's path is not
# personal". A true positive for the rule as written and a false one for its
# purpose, and a screen that refuses correct releases is a screen that gets
# turned off.
#
# What replaces it keeps every real disclosure and drops only the prose match:
# the name as a PATH COMPONENT in every separator spelling, as ~name, and in
# the labelled positions machine-readable output puts an identity in. A name in
# a home path is unaffected -- /home/<name>/ below, the home and checkout
# categories above, and the any-home pattern all still carry it, which is why
# dropping the bare form loses no path coverage at all.
#
# A quoted form ("$u") was considered and rejected: on an account named "user"
# it would match the JSON key "user" in any artifact, which is the same class of
# false positive one layer down.
for u in "$(id -un 2>/dev/null || true)" "${USER:-}" "${LOGNAME:-}" "${SUDO_USER:-}" "${USERNAME:-}"; do
    [ -n "$u" ] || continue
    add_path username "/home/$u/"
    add_path username "/Users/$u/"
    add_path username "\\Users\\$u\\"
    add_path username "/$u/"
    add username "$u@" fold
    add username "~$u" fold
    # A LABELLED NEEDLE WHOSE VALUE IS ITS OWN LABEL CARRIES NO INFORMATION.
    # On an account named "user", `user=user` is nine bytes that x86-64 emits
    # as CODE: b9 75 73 65 72 is `mov ecx, 'user'` and 3d 75 73 65 72 is
    # `cmp eax, 'user'`, the opcode for `cmp eax, imm32` being 0x3D -- ASCII
    # `=`. On 2026-12-31 the PowerShell counterpart refused a correct release
    # bundle over exactly that, at offset 544239 of veltris-node.exe. Same
    # class as the bare-form fault above, one layer down. The skipped needles
    # are PRINTED as a coverage gap, never dropped in silence, and every path
    # needle still carries the account name.
    for lbl in 'user' 'username' 'owner' 'author' 'login' 'account' 'logname'; do
        if [ "$(printf '%s' "$lbl" | tr 'A-Z' 'a-z')" = "$(printf '%s' "$u" | tr 'A-Z' 'a-z')" ]; then
            label_gaps="${label_gaps:-}${label_gaps:+ }${lbl}=${u}"
            continue
        fi
        add username "$lbl: $u" fold
        add username "$lbl=$u" fold
    done
    add username "by $u" fold
done
if [ -n "${label_gaps:-}" ]; then
    echo "privacy   COVERAGE GAP, named rather than dropped silently: $label_gaps"
    echo "privacy   the value IS the label, so the needle matches generic text and"
    echo "privacy   compiled code alike. Path coverage is untouched."
fi

for h in "$(hostname 2>/dev/null || true)" "$(uname -n 2>/dev/null || true)" "${COMPUTERNAME:-}"; do
    for name in "$h" "${h%%.*}"; do
        [ -n "$name" ] && [ "$name" != localhost ] || continue
        add hostname "@$name" fold
        [ "${#name}" -ge 5 ] && add hostname "$name" fold
    done
done

if git -C "$root" rev-parse --git-dir >/dev/null 2>&1; then
    while IFS= read -r line; do
        case "$line" in
            *@*) add identity "$line" fold ;;
            *" "*) add identity "$line" fold ;; # a full name, not a one-word project name
        esac
    done < <(git -C "$root" log --all --format='%an%n%ae%n%cn%n%ce' 2>/dev/null | sort -u)
fi
if [ -n "$identity_file" ]; then
    [ -r "$identity_file" ] || { echo "cannot read $identity_file" >&2; exit 2; }
    while IFS= read -r line || [ -n "$line" ]; do
        add identity "$line" fold
    done <"$identity_file"
fi
if [ -n "${VELTRIS_PRIVACY_IDENTITY:-}" ]; then
    while IFS= read -r line; do add identity "$line" fold; done <<<"$VELTRIS_PRIVACY_IDENTITY"
fi

# Any account's home path, in every separator spelling. The trailing separator
# keeps documentation such as "/home/<user>" and bare "/home" from matching.
sep='(\\\\|\\/|[\\/])'
any_home='(/home/[A-Za-z0-9._-]+/|/Users/[A-Za-z0-9._-]+/|[A-Za-z]:'"$sep"'[Uu][Ss][Ee][Rr][Ss]'"$sep"'[A-Za-z0-9._ -]+'"$sep"')'

# Reviewed exceptions, keyed on the digest of one matched line.
declare -A exempt=()
declare -A exempt_hit=()
if [ -n "$exceptions_file" ]; then
    [ -r "$exceptions_file" ] || { echo "cannot read $exceptions_file" >&2; exit 2; }
    while IFS=$'\t' read -r e_path e_check e_cat e_digest e_reason || [ -n "${e_path:-}" ]; do
        case "${e_path:-}" in '' | '#'*) continue ;; esac
        [ "${e_check:-}" = privacy ] || continue
        [ -n "${e_digest:-}" ] || { echo "exception for $e_path has no digest" >&2; exit 2; }
        [ -n "${e_reason:-}" ] || { echo "exception for $e_path has no reason" >&2; exit 2; }
        exempt["$e_path|$e_cat|$e_digest"]=1
    done <"$exceptions_file"
fi

# sha256 of one line, trailing CR removed, no trailing newline.
line_digest() { printf '%s' "${1%$'\r'}" | sha256sum | cut -d' ' -f1; }

is_text() { LC_ALL=C grep -qI -e '' -- "$1" 2>/dev/null; }

status=0
for artifact in "${artifacts[@]}"; do
    [ -f "$artifact" ] || { echo "no such file: $artifact" >&2; exit 2; }
    # UNREADABLE IS NOT CLEAN. Every grep below ends in `|| true`, so a file
    # that cannot be opened yields no matches and the artifact is reported
    # clean -- a verdict nobody could reach, reading as a pass. The same fault
    # was found in both key screens on 2026-12-27.
    [ -r "$artifact" ] ||
        { echo "cannot be read, so it was never screened: $artifact" >&2; exit 2; }
    # The path as the exceptions file spells it: relative to the repository root
    # when the artifact is inside it, with forward slashes.
    abs="$(cd "$(dirname "$artifact")" && pwd -P)/$(basename "$artifact")"
    rel="${abs#"$rel_root"/}"
    # What findings are labelled with: the path relative to rel_root when the
    # file is inside it, and otherwise only the base name. An absolute path
    # printed into a CI log would publish the very thing this screen guards.
    case "$rel" in
        /* | [A-Za-z]:*) disp="$(basename "$artifact")" ;;
        *) disp="$rel" ;;
    esac
    textual=0
    [ -n "$exceptions_file" ] && is_text "$artifact" && textual=1

    stripped="$(mktemp)"
    trap 'rm -f "$stripped"' EXIT
    LC_ALL=C tr -d '\000' <"$artifact" >"$stripped"
    found=0
    skipped=0
    declare -A seen=()

    for i in "${!needles[@]}"; do
        # The larger of the two passes: ASCII text matches in both.
        #
        # SC2046 is reported for every `$( ... && printf -- -i )` below and is a
        # false positive here: the word splitting is the point. The command
        # substitution yields "-i" for a fold needle and NOTHING for an exact
        # one, and an unsplit "" would be handed to grep as an extra argument --
        # grep would read it as the pattern or as a file named "", and screen the
        # wrong thing. Quoting it would therefore break the screen, not harden
        # it. Acknowledged per call site rather than disabled for the file, so a
        # genuinely unquoted expansion added later is still reported.
        # shellcheck disable=SC2046
        raw=$(( $( { LC_ALL=C grep -a -F -o $( [ "${modes[$i]}" = fold ] && printf -- -i ) -- "${needles[$i]}" "$artifact" || true; } | wc -l ) ))
        # shellcheck disable=SC2046
        wide=$(( $( { LC_ALL=C grep -a -F -o $( [ "${modes[$i]}" = fold ] && printf -- -i ) -- "${needles[$i]}" "$stripped" || true; } | wc -l ) ))
        n=$(( raw > wide ? raw : wide ))
        [ "$n" -gt 0 ] || continue
        cat="${cats[$i]}"
        if [ "$textual" = 1 ]; then
            ex=0
            # Directive in front of the whole `while`, not in front of `done`:
            # a directive may only precede a complete compound command, and one
            # placed before `done` makes shellcheck fail to parse the loop (it
            # reported SC1073/SC1123/SC1072 and then checked nothing else in
            # this file). It covers the redirection at the bottom of the loop.
            # shellcheck disable=SC2046
            while IFS= read -r l; do
                d="$(line_digest "$l")"
                if [ -n "${exempt["$rel|$cat|$d"]:-}" ]; then
                    # Count occurrences on the line, not lines, so the running
                    # total cannot be driven negative by a line with two.
                    # shellcheck disable=SC2046  # deliberate: see the note above
                    c=$({ printf '%s' "$l" | LC_ALL=C grep -a -F -o $( [ "${modes[$i]}" = fold ] && printf -- -i ) -- "${needles[$i]}" || true; } | wc -l)
                    ex=$(( ex + c ))
                    exempt_hit["$rel|$cat|$d"]=1
                fi
            done < <({ LC_ALL=C grep -a -F $( [ "${modes[$i]}" = fold ] && printf -- -i ) -- "${needles[$i]}" "$artifact" || true; })
            n=$(( n - ex ))
            [ "$n" -lt 0 ] && n=0
            skipped=$(( skipped + ex ))
            [ "$n" -gt 0 ] || continue
        fi
        found=1
        key="$cat"
        if [ "$show" = 1 ]; then key="$cat (${needles[$i]})"; fi
        seen["$key"]=$(( ${seen["$key"]:-0} + n ))
    done

    generic=$({ LC_ALL=C grep -a -E -o -- "$any_home" "$stripped" || true; } | wc -l)
    if [ "$generic" -gt 0 ] && [ "$textual" = 1 ]; then
        ex=0
        while IFS= read -r l; do
            d="$(line_digest "$l")"
            if [ -n "${exempt["$rel|any-home|$d"]:-}" ]; then
                ex=$((ex + $(printf '%s' "$l" | { LC_ALL=C grep -a -E -o -- "$any_home" || true; } | wc -l)))
                exempt_hit["$rel|any-home|$d"]=1
            fi
        done < <({ LC_ALL=C grep -a -E -- "$any_home" "$artifact" || true; })
        generic=$(( generic - ex ))
        skipped=$(( skipped + ex ))
        [ "$generic" -lt 0 ] && generic=0
    fi
    if [ "$generic" -gt 0 ]; then
        found=1
        if [ "$show" = 1 ]; then
            while IFS= read -r m; do
                seen["any-home ($m)"]=$(( ${seen["any-home ($m)"]:-0} + 1 ))
            done < <(LC_ALL=C grep -a -h -E -o -- "$any_home" "$stripped" | sort)
        else
            seen["any-home"]=$generic
        fi
    fi

    if [ "$found" = 0 ]; then
        if [ "$skipped" -gt 0 ]; then
            echo "clean     $disp  ($skipped reviewed exception(s) applied)"
        else
            echo "clean     $disp"
        fi
    else
        status=1
        echo "LEAKS     $disp"
        for k in "${!seen[@]}"; do printf '          %-12s %s occurrence(s)\n' "$k" "${seen[$k]}"; done | sort
        [ "$skipped" -gt 0 ] && printf '          %-12s %s reviewed exception(s) applied\n' "(exempt)" "$skipped"
        if [ "$show" = 1 ] && is_text "$artifact"; then
            # Everything a reviewer needs to write one narrow exception: the
            # category, the line it sits on, and that line's digest. No value.
            echo "          -- line digests, for writing a reviewed exception --"
            hits="$(mktemp)"
            for i in "${!needles[@]}"; do
                # shellcheck disable=SC2046  # in front of the loop, see above
                while IFS= read -r hit; do
                    [ -n "$hit" ] || continue
                    printf '%s\t%s\t%s\n' "${hit%%:*}" "${cats[$i]}" \
                        "$(line_digest "${hit#*:}")" >>"$hits"
                done < <({ LC_ALL=C grep -n -a -F $( [ "${modes[$i]}" = fold ] && printf -- -i ) -- "${needles[$i]}" "$artifact" 2>/dev/null || true; })
            done
            while IFS= read -r hit; do
                [ -n "$hit" ] || continue
                printf '%s\t%s\t%s\n' "${hit%%:*}" any-home "$(line_digest "${hit#*:}")" >>"$hits"
            done < <({ LC_ALL=C grep -n -a -E -- "$any_home" "$artifact" 2>/dev/null || true; })
            sort -u -t"$(printf '\t')" -k1,1n "$hits" | while IFS="$(printf '\t')" read -r ln c d; do
                printf '          %-11s line %-6s %s\n' "$c" "$ln" "$d"
            done
            rm -f "$hits"
        fi
    fi
    unset seen
    rm -f "$stripped"
    trap - EXIT
done

stale=0
for k in "${!exempt[@]}"; do
    [ -n "${exempt_hit[$k]:-}" ] && continue
    [ "$stale" = 0 ] && echo && echo "STALE exception(s) — listed but matched nothing in the files scanned:"
    stale=$((stale + 1))
    echo "  ${k%%|*}  ${k#*|}"
done

echo
if [ "$status" != 0 ]; then
    echo "privacy scan FAILED: the artifacts above name this machine or its user."
    echo "Build them with scripts/build-release.sh (or .ps1), which remaps these paths."
    [ "$show" = 1 ] || echo "Re-run with --show to see the matched values (do not paste them publicly)."
else
    echo "privacy scan passed: ${#artifacts[@]} artifact(s), ${#needles[@]} needle(s) plus any-home paths"
fi
exit "$status"
