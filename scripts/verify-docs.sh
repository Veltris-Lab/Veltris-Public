#!/usr/bin/env bash
# Check the operator documentation against the binaries and scripts it
# describes, and regenerate the parts that are generated rather than written.
#
# The Linux counterpart of verify-docs.ps1, for a host with no PowerShell
# (bootstrap-debian13.sh deliberately installs none). It runs the same six
# checks, in the same order, with the same rules and the same output shape:
#
#   1  CLI reference is GENERATED from `--help`, and must match byte for byte.
#   2  Every command in a fenced block that invokes a Veltris binary uses a
#      subcommand and flags that binary actually has.
#   3  Every configuration key shown in a TOML block is a key the node or
#      faucet writes -- node.toml is deny_unknown_fields.
#   4  Every message marked `<!-- emits: ... -->` can be found in src/.
#   5  Every fenced block in the milestone-6 documents carries a valid label.
#   6  Every relative link resolves.
#
# and adds two of its own:
#
#   0  The document lists here are the ones in verify-docs.ps1. They are READ
#      from that file, never copied, so the two scripts cannot check different
#      documents.
#   7  Every invocation of a Linux deployment script in a fenced block uses an
#      action and options that script's own argument parser accepts (M3.6).
#   8  Every documented peer and seed configuration is accepted by
#      `veltris-node check` and is dialled for transaction relay as well as
#      blocks -- judged by the node itself (Phase 127 M4 preparation, G5).
#
# Like the PowerShell version, everything goes to stdout, so
# `verify-docs.sh > check.log` captures the whole record. Exit 0 on PASS, 2 on
# FAIL, 1 if it could not run.
#
# Usage:
#   scripts/verify-docs.sh                 check
#   scripts/verify-docs.sh --update        regenerate docs/testnet/CLI-Reference.md
#   scripts/verify-docs.sh --list-linux    list every Linux command line in the
#                                          operator documents, for the M3.6 ledger
#   --bin-dir DIR   where the binaries are (default target/release, then target/debug)
#   --root DIR      the repository to check (default: this script's repository)
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR=""
MODE=check
while [[ $# -gt 0 ]]; do
    case "$1" in
        --update)     MODE=update; shift ;;
        --list-linux) MODE=list; shift ;;
        --bin-dir)    [[ $# -ge 2 ]] || { echo "--bin-dir needs a value" >&2; exit 1; }; BIN_DIR="$2"; shift 2 ;;
        --root)       [[ $# -ge 2 ]] || { echo "--root needs a value" >&2; exit 1; }; ROOT="$(cd "$2" && pwd)" || exit 1; shift 2 ;;
        -h|--help)    sed -n '2,37p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 1 ;;
    esac
done

die() { echo "error: $*" >&2; exit 1; }
WORK="$(mktemp -d)" || die "mktemp failed"
trap 'rm -rf -- "$WORK"' EXIT
FAILURES="$WORK/failures"; NOTES="$WORK/notes"; : > "$FAILURES"; : > "$NOTES"
add_failure() { printf '  [%s] %s\n' "$1" "$2" >> "$FAILURES"; }

BINARIES=(veltris-node veltris-ops veltris-faucet)
LINUX_SCRIPTS=(deploy/testnet/linux/install-node.sh deploy/testnet/linux/service-node.sh
               deploy/testnet/linux/upgrade-node.sh deploy/testnet/linux/firewall-node.sh
               deploy/testnet/linux/verify-deployment.sh scripts/validate-deployment.sh)
VALID_LABELS=(command output config illustrative source)

# ---------------------------------------------------------------------------
# 0  The document lists, read from verify-docs.ps1
# ---------------------------------------------------------------------------
PS1="$ROOT/scripts/verify-docs.ps1"
[[ -f "$PS1" ]] || die "no $PS1: the document lists live there"
ps1_list() {  # ps1_list <variable name> -> one path per line
    awk -v name="$1" '
        $0 ~ "^\\$" name " = @\\(" { on = 1; next }
        on && /^\)/ { exit }
        on { while (match($0, /'\''[^'\'']+'\''/)) { print substr($0, RSTART + 1, RLENGTH - 2); $0 = substr($0, RSTART + RLENGTH) } }
    ' "$PS1" | tr -d '\r'
}
mapfile -t OPERATOR_DOCS < <(ps1_list operatorDocs)
mapfile -t LABELLED_DOCS < <(ps1_list labelledDocs)
[[ ${#OPERATOR_DOCS[@]} -gt 0 ]] || die "could not read \$operatorDocs from $PS1"
[[ ${#LABELLED_DOCS[@]} -gt 0 ]] || die "could not read \$labelledDocs from $PS1"
for d in "${LABELLED_DOCS[@]}"; do
    printf '%s\n' "${OPERATOR_DOCS[@]}" | grep -qxF -- "$d" \
        || add_failure 'doc-lists' "verify-docs.ps1 labels $d but does not list it as an operator document"
done

# ---------------------------------------------------------------------------
# Parse the documents once: fenced blocks with their language and label.
# One record per body line:  doc TAB fence-line TAB lang TAB label TAB line TAB text
# Fence lines are 1-based, as in verify-docs.ps1; a body line's number is the
# line in the file.
# ---------------------------------------------------------------------------
BLOCKS="$WORK/blocks.tsv"; : > "$BLOCKS"
NBLOCKS=0
for rel in "${OPERATOR_DOCS[@]}"; do
    path="$ROOT/$rel"
    if [[ ! -f "$path" ]]; then
        add_failure 'missing-doc' "$rel is listed as an operator document but does not exist"
        continue
    fi
    n="$(tr -d '\r' < "$path" | awk -v doc="$rel" -v out="$BLOCKS" -v fails="$FAILURES" '
        BEGIN { inb = 0; pending = ""; count = 0 }
        {
            line = $0
            if (!inb && tolower(line) ~ /^[ \t]*<!--[ \t]*label:[ \t]*[a-z]+[ \t]*-->[ \t]*$/) {
                p = line; sub(/^[ \t]*<!--[ \t]*label:[ \t]*/, "", p); sub(/[ \t]*-->[ \t]*$/, "", p)
                pending = p; next
            }
            if (line ~ /^```[^ \t]*[ \t]*$/) {
                if (!inb) {
                    inb = 1; lang = line; sub(/^```/, "", lang); sub(/[ \t]*$/, "", lang)
                    label = pending; pending = ""; start = NR; nbody = 0
                    printf "%s\t%d\t%s\t%s\t%d\t%s\n", doc, start, lang, label, 0, "" >> out   # block marker
                } else { inb = 0; count++ }
                next
            }
            if (inb) { printf "%s\t%d\t%s\t%s\t%d\t%s\n", doc, start, lang, label, NR, line >> out }
            else if (line ~ /[^ \t]/) pending = ""
        }
        END {
            if (inb) printf "  [unclosed-fence] %s has a fenced block opened at line %d that is never closed\n", doc, start >> fails
            print count
        }')"
    NBLOCKS=$((NBLOCKS + n))
done

# ---------------------------------------------------------------------------
# --list-linux: every Linux command line in the operator documents
# ---------------------------------------------------------------------------
LINUX_MARK='\.sh([^a-zA-Z0-9_]|$)|systemctl|journalctl|(^|[^a-z])nft([^a-z]|$)|logrotate|useradd|userdel|(^|[^a-z])sudo([^a-z]|$)|(^|[^a-z])chmod([^a-z]|$)|(^|[^a-z])chown([^a-z]|$)|/etc/|/var/lib/|/usr/local/|systemd-run'
if [[ "$MODE" == list ]]; then
    echo "Linux command lines in the operator documents ($(date -u +%Y-%m-%dT%H:%M:%SZ))"
    echo "fenced: bash/sh/console/unlabelled blocks, not labelled output; inline: backtick spans in prose"
    echo
    awk -F'\t' -v mark="$LINUX_MARK" '
        $5 == 0 { next }
        { l = tolower($3) }
        (l == "bash" || l == "sh" || l == "console" || l == "") && tolower($4) != "output" {
            t = $6; sub(/^[ \t]+/, "", t)
            if (t == "" || t ~ /^#/) next
            if (t ~ mark) printf "%s:%d\tfenced\t%s\n", $1, $5, t
        }' "$BLOCKS"
    for rel in "${OPERATOR_DOCS[@]}"; do
        [[ -f "$ROOT/$rel" ]] || continue
        tr -d '\r' < "$ROOT/$rel" | awk -v doc="$rel" -v mark="$LINUX_MARK" '
            /^```/ { inb = !inb; next }
            inb { next }
            { s = $0
              while (match(s, /`[^`]+`/)) {
                  span = substr(s, RSTART + 1, RLENGTH - 2); s = substr(s, RSTART + RLENGTH)
                  if (span ~ mark && span ~ / /) printf "%s:%d\tinline\t%s\n", doc, NR, span
              } }'
    done
    exit 0
fi

# ---------------------------------------------------------------------------
# Locate the binaries
# ---------------------------------------------------------------------------
if [[ -z "$BIN_DIR" ]]; then
    for c in target/release target/debug; do
        [[ -x "$ROOT/$c/veltris-node" ]] && { BIN_DIR="$ROOT/$c"; break; }
    done
fi
[[ -n "$BIN_DIR" && -d "$BIN_DIR" ]] || die "no binaries found. Run \`cargo build --release\` first, or pass --bin-dir."
BIN_DIR="$(cd "$BIN_DIR" && pwd)"
echo "veltris - documentation verification (Linux)"
echo "binaries   $BIN_DIR"

# Ask each binary what it supports. Everything downstream is derived from this.
declare -A HELP SUBS FLAGS
for b in "${BINARIES[@]}"; do
    exe="$BIN_DIR/$b"
    [[ -x "$exe" ]] || die "$b is not built in $BIN_DIR"
    # Read to the end (no head): `version`/`--help` panic on a closed pipe (F-B3-13).
    text="$("$exe" --help)" || die "$b --help exited $?"
    HELP[$b]="$text"
    # Subcommands: the entries indented four under COMMANDS:, up to the next header.
    SUBS[$b]="$(awk '
        /^[A-Za-z][A-Za-z ]+:$/ { inc = (toupper($0) == "COMMANDS:"); next }
        inc && match($0, /^[ \t][ \t][ \t][ \t][A-Za-z][A-Za-z0-9-]*[ \t]+[^ \t]/) {
            s = substr($0, 5); sub(/[ \t].*/, "", s); print s
        }' <<< "$text" | awk '!seen[$0]++' | tr '\n' ' ')"
    # Flags: every long option the help text mentions anywhere.
    FLAGS[$b]="$(grep -oE -- '--[a-z][a-z0-9-]*' <<< "$text" | awk '!seen[$0]++' | tr '\n' ' ')"
    printf '  %-16s %d subcommand(s), %d flag(s)\n' "$b" "$(wc -w <<< "${SUBS[$b]}")" "$(wc -w <<< "${FLAGS[$b]}")"
done

# ---------------------------------------------------------------------------
# 1  CLI reference, generated from --help
# ---------------------------------------------------------------------------
build_cli_reference() {
    local version b
    version="$("$BIN_DIR/veltris-node" version | sed -n 1p)"
    printf '%s\n' '# CLI reference' '' '**Phase 126, milestone 6. GENERATED -- do not edit.**' '' \
        'Produced by `scripts/verify-docs.ps1 -Update`, which runs `--help` against the' \
        'built binaries and pastes what they say. `scripts/verify-docs.ps1` fails if this' \
        'file and the binaries disagree, so a renamed flag breaks the build rather than' \
        'misleading an operator.' '' \
        'Every block below is `<!-- label: output -->` -- real text from a real run.' '' \
        "Build: \`$version\`." '' '---' ''
    for b in "${BINARIES[@]}"; do
        printf '%s\n' "## \`$b\`" '' '<!-- label: output -->' '```'
        # TrimEnd: no trailing whitespace at the end of the help text.
        printf '%s\n' "$(sed -e :a -e '/^[[:space:]]*$/{$d;N;ba' -e '}' <<< "${HELP[$b]}" | sed '$ s/[[:space:]]*$//')"
        printf '%s\n' '```' ''
    done
    printf '%s\n' '---' '' '## Related' '' \
        '- [Node-Operator-Guide.md](Node-Operator-Guide.md) -- running one node' \
        '- [Deployment-Guide.md](Deployment-Guide.md) -- install, service, upgrade, rollback' \
        '- [Troubleshooting.md](Troubleshooting.md) -- when one of these commands says no' \
        '- [Runbooks.md](Runbooks.md) -- incident procedures built from these commands' \
        '- [Multi-Host-Validation.md](Multi-Host-Validation.md) -- `veltris-ops multihost` in depth'
}
CLI="$ROOT/docs/testnet/CLI-Reference.md"
build_cli_reference > "$WORK/cli.md"
if [[ "$MODE" == update ]]; then
    cp "$WORK/cli.md" "$CLI"
    echo "  [WROTE] docs/testnet/CLI-Reference.md"
elif [[ ! -f "$CLI" ]]; then
    add_failure 'cli-reference' 'docs/testnet/CLI-Reference.md is missing; run with --update'
elif ! cmp -s <(tr -d '\r' < "$CLI") "$WORK/cli.md"; then
    add_failure 'cli-reference' 'CLI-Reference.md does not match `--help`; run with --update'
fi

echo "  parsed     $NBLOCKS fenced block(s) across ${#OPERATOR_DOCS[@]} document(s)"

# ---------------------------------------------------------------------------
# 2  Commands use subcommands and flags the binaries have
# ---------------------------------------------------------------------------
# Same rules as verify-docs.ps1, including its case-insensitive comparisons.
n=0
for b in "${BINARIES[@]}"; do
    out="$(awk -F'\t' -v b="$b" -v subs="${SUBS[$b]}" -v flags="${FLAGS[$b]}" '
        BEGIN {
            ns = split(tolower(subs), S, " "); for (i = 1; i <= ns; i++) sub_ok[S[i]] = 1
            nf = split(tolower(flags), F, " "); for (i = 1; i <= nf; i++) flag_ok[F[i]] = 1
            eb = b; gsub(/-/, "\\-", eb)
            word = "(^|[ \t/\\\\`\"'\''])" eb "(\\.exe)?([ \t`\"'\'']|$)"
        }
        $5 == 0 { next }
        { l = tolower($3) }
        !(l == "bash" || l == "powershell" || l == "sh" || l == "console" || l == "") { next }
        tolower($4) == "output" { next }
        {
            line = $6; gsub(/^[ \t]+|[ \t]+$/, "", line)
            if (line == "" || substr(line, 1, 1) == "#") next
            sub(/^\$[ \t]+/, "", line)
            if (tolower(line) !~ tolower(word)) next
            checked++
            tail = substr(line, index(line, b) + length(b)); sub(/^\.exe/, "", tail)
            nt = split(tail, T, /[ \t]+/); k = 0
            for (i = 1; i <= nt; i++) if (T[i] != "") tok[++k] = T[i]
            first = ""
            for (i = 1; i <= k; i++) if (substr(tok[i], 1, 1) != "-") { first = tok[i]; break }
            if (first != "" && ns > 0 && first !~ /^[<|>&]/ && tolower(first) ~ /^[a-z][a-z0-9-]*$/ \
                && !(tolower(first) in sub_ok) && tok[1] == first)
                printf "FAIL\tunknown-subcommand\t%s:%d -- `%s %s` is not a subcommand of %s\n", $1, $5, b, first, b
            for (i = 1; i <= k; i++)
                if (tolower(tok[i]) ~ /^--[a-z][a-z0-9-]*$/ && !(tolower(tok[i]) in flag_ok))
                    printf "FAIL\tunknown-flag\t%s:%d -- %s has no flag `%s`\n", $1, $5, b, tok[i]
            delete tok
        }
        END { printf "COUNT\t%d\n", checked + 0 }' "$BLOCKS")"
    while IFS=$'\t' read -r kind a c; do
        if [[ "$kind" == FAIL ]]; then add_failure "$a" "$c"; else n=$((n + a)); fi
    done <<< "$out"
done
echo "  checked    $n command invocation(s) against the binaries"

# ---------------------------------------------------------------------------
# 3  Configuration keys are keys the node accepts
# ---------------------------------------------------------------------------
CFG="$WORK/cfg"
# A disposable reference directory; its wallet policy is chosen explicitly (M-13).
"$BIN_DIR/veltris-node" init --dir "$CFG/n" --wallet-encryption none > /dev/null || die "could not generate a reference node.toml"
"$BIN_DIR/veltris-faucet" init --dir "$CFG/n" > /dev/null 2>&1
{
    grep -hoE '^[[:space:]]*[a-z_][a-z0-9_]*[[:space:]]*=' "$CFG/n/node.toml" "$CFG/n/faucet.toml" 2>/dev/null \
        | sed -E 's/^[[:space:]]*//; s/[[:space:]]*=$//'
    # The multi-host inventory is a different schema with its own documented keys.
    printf '%s\n' network name role observe p2p relay dir probe_secs converge_secs restart_secs progress_secs \
        control_secs ssh unit port faucet relay_secs join peer min_height root join_secs
} | sort -u > "$WORK/keys"
out="$(awk -F'\t' '
    NR == FNR { known[tolower($0)] = 1; next }
    $5 == 0 || tolower($3) != "toml" || tolower($4) == "illustrative" { next }
    {
        line = $6; gsub(/^[ \t]+|[ \t]+$/, "", line)
        if (line == "" || substr(line, 1, 1) == "#" || substr(line, 1, 1) == "[") next
        if (match(tolower(line), /^[a-z_][a-z0-9_]*[ \t]*=/)) {
            key = line; sub(/[ \t]*=.*/, "", key); checked++
            if (!(tolower(key) in known))
                printf "FAIL\tunknown-config-key\t%s:%d -- `%s` is not a key the node or faucet writes (node.toml is deny_unknown_fields)\n", $1, $2, key
        }
    }
    END { printf "COUNT\t%d\n", checked + 0 }' "$WORK/keys" "$BLOCKS")"
n=0
while IFS=$'\t' read -r kind a c; do
    if [[ "$kind" == FAIL ]]; then add_failure "$a" "$c"; else n="$a"; fi
done <<< "$out"
echo "  checked    $n configuration key(s) against generated templates"

# ---------------------------------------------------------------------------
# 4  Quoted messages exist in the source
# ---------------------------------------------------------------------------
n=0
for rel in "${OPERATOR_DOCS[@]}"; do
    [[ -f "$ROOT/$rel" ]] || continue
    while IFS=$'\t' read -r ln phrase; do
        n=$((n + 1))
        grep -rqF --include='*.rs' -- "$phrase" "$ROOT/src" \
            || add_failure 'phantom-message' "$rel:$ln -- the source contains no message \`$phrase\`"
    done < <(tr -d '\r' < "$ROOT/$rel" | awk '
        tolower($0) ~ /^[ \t]*<!--[ \t]*emits:[ \t]*.+[ \t]*-->[ \t]*$/ {
            p = $0; sub(/^[ \t]*<!--[ \t]*[Ee][Mm][Ii][Tt][Ss]:[ \t]*/, "", p); sub(/[ \t]*-->[ \t]*$/, "", p)
            printf "%d\t%s\n", NR, p
        }')
done
echo "  checked    $n quoted message(s) against src/"

# ---------------------------------------------------------------------------
# 5  Milestone-6 documents label every block
# ---------------------------------------------------------------------------
# In awk, not `read`: IFS treats a tab as whitespace and would collapse the empty
# language field of a bare ``` fence, shifting the label into its place.
awk -F'\t' -v docs="$(printf '%s\n' "${LABELLED_DOCS[@]}")" -v labels="${VALID_LABELS[*]}" '
    BEGIN { n = split(docs, D, "\n"); for (i = 1; i <= n; i++) labelled[D[i]] = 1
            n = split(labels, L, " "); for (i = 1; i <= n; i++) valid[L[i]] = 1
            shown = labels; gsub(/ /, ", ", shown) }
    $5 != 0 || !($1 in labelled) { next }
    $4 == "" { printf "  [unlabelled-block] %s:%d -- fenced block has no `<!-- label: ... -->`\n", $1, $2; next }
    !(tolower($4) in valid) { printf "  [bad-label] %s:%d -- `%s` is not one of: %s\n", $1, $2, $4, shown }
' "$BLOCKS" >> "$FAILURES"

# ---------------------------------------------------------------------------
# 6  Relative links resolve
# ---------------------------------------------------------------------------
n=0
for rel in "${OPERATOR_DOCS[@]}"; do
    path="$ROOT/$rel"; [[ -f "$path" ]] || continue
    dir="$(dirname "$path")"
    while IFS= read -r target; do
        [[ "${target,,}" =~ ^[a-z][a-z0-9+.-]*: || "$target" == \#* ]] && continue
        target="${target%%#*}"
        [[ -n "$target" ]] || continue
        n=$((n + 1))
        [[ -e "$dir/$target" ]] || add_failure 'dead-link' "$rel -- link to \`$target\` does not resolve"
    done < <(grep -oE '\]\([^)]+\)' "$path" | sed -E 's/^\]\(//; s/\)$//')
done
echo "  checked    $n relative link(s)"

# ---------------------------------------------------------------------------
# 7  Linux deployment scripts are invoked with actions and options they accept
# ---------------------------------------------------------------------------
# The accepted set is read from each script's own argument parser -- the
# top-level `case "$1" in` for its action, and the `case "$1" in` blocks inside
# its `while [[ $# -gt 0 ]]` loop for its options -- never from a list kept here.
declare -A S_ACTIONS S_OPTS
for s in "${LINUX_SCRIPTS[@]}"; do
    [[ -f "$ROOT/$s" ]] || die "$s is missing"
    name="$(basename "$s")"
    S_ACTIONS[$name]="$(awk '
        /^case "\$1" in/ { on = 1; next }  on && /^esac/ { exit }
        on && match($0, /^[ \t]+[a-z][a-z0-9|-]*\)/) {
            p = substr($0, RSTART, RLENGTH - 1); gsub(/[ \t]/, "", p)
            n = split(p, A, "|"); for (i = 1; i <= n; i++) if (A[i] !~ /^-/) print A[i]
        }' "$ROOT/$s" | tr '\n' ' ')"
    S_OPTS[$name]="$(awk '
        /^[ \t]*while \[\[ \$# -gt 0 \]\]/ { loop = 1; next }  loop && /^done/ { loop = 0 }
        loop && /case "\$1" in/ { on = 1; next }  on && /^[ \t]*esac/ { on = 0 }
        /^case "\$1" in/ { top = 1; next }  top && /^esac/ { top = 0 }
        (on || top) && match($0, /^[ \t]+-[a-z0-9|-]*\)/) {
            p = substr($0, RSTART, RLENGTH - 1); gsub(/[ \t]/, "", p)
            n = split(p, A, "|"); for (i = 1; i <= n; i++) print A[i]
        }' "$ROOT/$s" | sort -u | tr '\n' ' ')"
    [[ -n "${S_OPTS[$name]}" ]] || add_failure 'script-parser' "$s -- no options could be read from its argument parser"
done
n=0
out="$(for s in "${LINUX_SCRIPTS[@]}"; do
    name="$(basename "$s")"
    awk -F'\t' -v name="$name" -v acts="${S_ACTIONS[$name]}" -v opts="${S_OPTS[$name]}" '
        BEGIN {
            na = split(acts, A, " "); for (i = 1; i <= na; i++) act_ok[A[i]] = 1
            no = split(opts, O, " "); for (i = 1; i <= no; i++) opt_ok[O[i]] = 1
            en = name; gsub(/\./, "\\.", en); gsub(/-/, "\\-", en)
            word = "(^|[ \t/\"'\''$])" en "([ \t\"'\'']|$)"
        }
        $5 == 0 { cont = ""; next }
        { l = tolower($3) }
        !(l == "bash" || l == "sh" || l == "console" || l == "") || tolower($4) == "output" { cont = ""; next }
        {
            line = $6
            # A trailing backslash continues the command on the next line.
            if (cont != "") { line = cont " " line; lno = clno } else lno = $5
            if (line ~ /\\[ \t]*$/) { sub(/\\[ \t]*$/, "", line); cont = line; clno = lno; next }
            cont = ""
            gsub(/^[ \t]+|[ \t]+$/, "", line)
            if (line == "" || substr(line, 1, 1) == "#") next
            sub(/^\$[ \t]+/, "", line)
            if (line !~ word) next
            checked++
            m = match(line, word); tail = substr(line, RSTART + RLENGTH - 1); sub(/^[\"'\'']/, "", tail)
            nt = split(tail, T, /[ \t]+/); k = 0
            for (i = 1; i <= nt; i++) {
                if (T[i] == "") continue
                if (T[i] ~ /^(\||\|\||&&|;|&)$/ || T[i] ~ /^[<>]/ || T[i] ~ /^[0-9]?>/ || T[i] ~ /^#/) break
                tok[++k] = T[i]
            }
            if (na > 0) {
                if (k == 0) printf "FAIL\tscript-action\t%s:%d -- `%s` needs an action (one of: %s)\n", $1, lno, name, acts
                else if (!(tok[1] in act_ok) && tok[1] != "-h" && tok[1] != "--help")
                    printf "FAIL\tscript-action\t%s:%d -- `%s %s`: %s is not an action of %s\n", $1, lno, name, tok[1], tok[1], name
            }
            for (i = 1; i <= k; i++)
                if (tok[i] ~ /^--?[a-z][a-z0-9-]*$/ && !(tok[i] in opt_ok))
                    printf "FAIL\tscript-option\t%s:%d -- %s has no option `%s`\n", $1, lno, name, tok[i]
            delete tok
        }
        END { printf "COUNT\t%d\n", checked + 0 }' "$BLOCKS"
done)"
while IFS=$'\t' read -r kind a c; do
    if [[ "$kind" == FAIL ]]; then add_failure "$a" "$c"; else n=$((n + a)); fi
done <<< "$out"
echo "  checked    $n Linux script invocation(s) against their argument parsers"

# ---------------------------------------------------------------------------
# 8  Peer and seed configuration the node accepts, and relays through
# ---------------------------------------------------------------------------
# Every `peers`, `seeds` and `relay_peers` value in a TOML block, and every
# `--peers`, `--peer` and `--relay-peer` argument in a command block, is put into
# a scratch node.toml and judged by `veltris-node check` itself -- the node's
# own validator, not a copy of its rules here. A configuration the node refuses
# fails; so does one the node warns is dialled for blocks but never for
# transaction relay, because an operator who copies it synchronizes and silently
# never relays (Static-Bootstrap-Policy.md section 1.2).
PEERDIR="$WORK/peercheck"
"$BIN_DIR/veltris-node" init --dir "$PEERDIR" --wallet-encryption none > /dev/null || die "could not create a scratch node for check 8"
cp "$PEERDIR/node.toml" "$WORK/peer-template.toml"
# One record per documented value: doc TAB fence-line TAB field TAB toml-array.
awk -F'\t' '
    function flush_toml(   k) {
        for (k in acc) if (acc[k] != "") printf "%s\t%d\t%s\t%s\n", doc, fence, k, acc[k]
        delete acc
    }
    function arr(list,   n, i, out, a) {
        n = split(list, a, /,/); out = ""
        for (i = 1; i <= n; i++) { gsub(/^[ \t"]+|[ \t"]+$/, "", a[i]); if (a[i] != "") out = out (out == "" ? "" : ", ") "\"" a[i] "\"" }
        return "[" out "]"
    }
    $5 == 0 {
        if (inb) flush_toml()
        inb = 1; doc = $1; fence = $2; lang = tolower($3); label = tolower($4); open = ""; cont = ""
        next
    }
    label == "output" { next }
    lang == "toml" {
        line = $6; sub(/#.*$/, "", line)
        if (open != "") {
            acc[open] = acc[open] " " line
            if (line ~ /\]/) { sub(/\].*$/, "]", acc[open]); open = "" }
            next
        }
        if (match(line, /^[ \t]*(peers|seeds|relay_peers)[ \t]*=/)) {
            key = line; sub(/^[ \t]*/, "", key); sub(/[ \t]*=.*$/, "", key)
            val = line; sub(/^[^=]*=[ \t]*/, "", val)
            if (val ~ /\]/) { sub(/\].*$/, "]", val); acc[key] = val } else { acc[key] = val; open = key }
        }
        next
    }
    lang == "bash" || lang == "sh" || lang == "console" || lang == "" {
        line = $6
        if (cont != "") line = cont " " line
        if (line ~ /\\[ \t]*$/) { sub(/\\[ \t]*$/, "", line); cont = line; next }
        cont = ""
        sub(/[ \t]#.*$/, "", line)
        # Only a line that runs one of these takes peer arguments: the warning
        # text the node prints mentions --relay-peer too, and is not a command.
        if (line !~ /(veltris-node|veltris-ops|install-node\.sh)/) next
        n = split(line, t, /[ \t]+/)
        for (i = 1; i < n; i++) {
            if (t[i] == "--peers")      printf "%s\t%d\tpeers\t%s\n", $1, $5, arr(t[i+1])
            if (t[i] == "--peer")       printf "%s\t%d\tpeers\t%s\n", $1, $5, arr(t[i+1])
            if (t[i] == "--relay-peer") printf "%s\t%d\trelay_peers\t%s\n", $1, $5, arr(t[i+1])
        }
    }
    END { if (inb) flush_toml() }
' "$BLOCKS" > "$WORK/peer-values.tsv"
n=0
# Judge each documented configuration -- one per block, fields together.
while IFS= read -r key; do
    cp "$WORK/peer-template.toml" "$PEERDIR/node.toml"
    while IFS=$'\t' read -r _doc _line field value; do
        # A value containing a sed metacharacter would be mangled; replace the
        # whole line through awk instead.
        awk -v f="$field" -v v="$value" 'BEGIN { re = "^" f " = " } $0 ~ re { print f " = " v; next } { print }' \
            "$PEERDIR/node.toml" > "$PEERDIR/node.toml.new" && mv "$PEERDIR/node.toml.new" "$PEERDIR/node.toml"
    done < <(awk -F'\t' -v k="$key" '($1 ":" $2) == k' "$WORK/peer-values.tsv")
    n=$((n + 1))
    if ! out="$("$BIN_DIR/veltris-node" check --dir "$PEERDIR" 2>&1)"; then
        add_failure 'peer-config' "$key -- veltris-node rejects it: $(grep -m1 -E '^error' <<< "$out" || tail -n1 <<< "$out")"
    elif grep -q 'dialled for blocks but not for transaction relay' <<< "$out"; then
        add_failure 'peer-relay' "$key -- veltris-node warns it is dialled for blocks but never for transaction relay: an operator copying it would synchronize and never relay"
    fi
done < <(awk -F'\t' '{ print $1 ":" $2 }' "$WORK/peer-values.tsv" | awk '!seen[$0]++')
echo "  checked    $n documented peer/seed configuration(s) with veltris-node check"

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------
echo
if [[ -s "$NOTES" ]]; then sed 's/^/  note   /' "$NOTES"; echo; fi
if [[ ! -s "$FAILURES" ]]; then
    echo 'RESULT: PASS -- the documentation agrees with the binaries.'
    exit 0
fi
cat "$FAILURES"
echo
echo "RESULT: FAIL -- $(wc -l < "$FAILURES") problem(s)."
exit 2
