#!/usr/bin/env bash
# Open the Veltris p2p ports on nftables -- and only those, in a table of their
# own, leaving every other table on the host as it was.
#
# =============================================================================
#  VALIDATED on Debian 13 / nftables 1.1.3 in M3B -- see docs/release/M3B-Linux-Validation-Report.md.
#  `audit` in scenario 21 of scripts/validate-deployment.sh; `allow`, `allow
#  --yes` and `remove` in F-B3-12, which loaded and removed the table on the
#  validation host and restored its ruleset exactly. One host only: whether
#  the rules admit and drop traffic from elsewhere is M4's to show.
# =============================================================================
#
#   28444  headers and block bodies   PUBLIC
#   28445  transaction relay          PUBLIC
#   28446  operator surface           NEVER -- loopback + SSH tunnel
#
# Actions:
#   audit    read-only and repeatable: what the live rules open, whether 28446
#            is exposed by ANY table, and whether the rules survive a reboot.
#   allow    check the ruleset, preview what loading it would do, and with
#            --yes load it. Replaces the `inet veltris` table only.
#   remove   delete the `inet veltris` table. Nothing else. Safe to re-run.
#
# Options:
#   --ruleset PATH   default: veltris-nftables.conf beside this script
#   --yes            allow: apply. Without it, allow only previews.
#   --network ID     veltris-public-testnet-1: use that network's ports
#                    (29444, 29445; 29446 kept closed) and, unless --ruleset is
#                    given, veltris-nftables-public.conf. Default: the private
#                    testnet (28444, 28445; 28446 closed), as validated. One
#                    network per host: both rulesets own the inet veltris table.
#
# All three need root: on Linux even listing the rules needs CAP_NET_ADMIN.
# (The Windows Audit needs no elevation; this is a platform difference.)
#
# allow never runs a ruleset that flushes, or that names any table other than
# `inet veltris`. It refuses outright if sshd listens on a port the ruleset
# would drop, and it lists every other listening port it would cut off.
# After loading it checks that every other table is byte-for-byte unchanged.
#
# Examples:
#   sudo ./firewall-node.sh audit
#   sudo ./firewall-node.sh allow
#   sudo ./firewall-node.sh allow --yes
#   sudo ./firewall-node.sh remove

set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RULESET="$HERE/veltris-nftables.conf"
YES=0
FAMILY="inet"
TABLE="veltris"
P2P_PORT=28444
RELAY_PORT=28445
OBSERVE_PORT=28446
NETWORK=""

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit "${1:-0}"
}

die() { echo "$*" >&2; exit 1; }

[[ $# -gt 0 ]] || usage 1
case "$1" in
    -h|--help) usage 0 ;;
    audit|allow|remove) ACTION="$1"; shift ;;
    *) echo "unknown action: $1" >&2; usage 1 ;;
esac

while [[ $# -gt 0 ]]; do
    case "$1" in
        --ruleset) [[ $# -ge 2 ]] || die "--ruleset needs a value"; RULESET="$2"; shift 2 ;;
        --yes)     YES=1; shift ;;
        --network) [[ $# -ge 2 ]] || die "--network needs a value"; NETWORK="$2"; shift 2 ;;
        -h|--help) usage 0 ;;
        *) echo "unknown option: $1" >&2; usage 1 ;;
    esac
done

case "$NETWORK" in
    ""|veltris-private-testnet-1) ;;
    veltris-public-testnet-1)
        P2P_PORT=29444
        RELAY_PORT=29445
        OBSERVE_PORT=29446
        [[ "$RULESET" != "$HERE/veltris-nftables.conf" ]] || RULESET="$HERE/veltris-nftables-public.conf"
        ;;
    *) die "unknown --network: $NETWORK (veltris-private-testnet-1 or veltris-public-testnet-1)" ;;
esac

[[ "$RULESET" == /* ]] || die "--ruleset must be absolute: $RULESET"
[[ -f "$RULESET" ]] || die "no such ruleset: $RULESET"
[[ $YES -eq 0 || "$ACTION" == "allow" ]] || die "--yes only applies to allow"

# --- reading rules as text ---------------------------------------------------

# Every port an accept rule's `dport` covers, one "low high" pair per line.
# Handles a single port, a range (a-b) and an anonymous set ({ a, b-c }).
# Negated matches (dport != x) are not openings and are skipped. Reads stdin.
accept_port_ranges() {
    sed 's/#.*//' | awk '
        /dport/ && /accept/ && !/dport[ \t]*!=/ {
            line = $0
            while (match(line, /dport[ \t]+(\{[^}]*\}|[0-9]+(-[0-9]+)?)/)) {
                spec = substr(line, RSTART, RLENGTH)
                line = substr(line, RSTART + RLENGTH)
                sub(/^dport[ \t]+/, "", spec)
                gsub(/[{} \t]/, "", spec)
                n = split(spec, parts, ",")
                for (i = 1; i <= n; i++) {
                    if (parts[i] == "") continue
                    if (split(parts[i], r, "-") == 2) print r[1], r[2]
                    else print parts[i], parts[i]
                }
            }
        }'
}

port_in_ranges() {  # port_in_ranges <port> <<< "$ranges"
    awk -v p="$1" '$1 <= p && p <= $2 { found = 1 } END { exit !found }'
}

# Problems with a ruleset file, one per line; empty when it may be loaded.
#
# The file may touch the `inet veltris` table and nothing else. Rather than
# hunting for forbidden words, everything at the top level -- outside the
# table's braces -- must be one of three statements about this table or a
# `define`. A `flush`, an `include`, a rule added to another table, a second
# table: all of them are top-level statements that are not on that list.
ruleset_problems() {  # ruleset_problems <file>
    sed 's/#.*//' "$1" | awk -v t="$FAMILY $TABLE" '
        {
            line = $0
            gsub(/^[ \t]+|[ \t]+$/, "", line)
            if (line ~ /(^|[^A-Za-z_])flush([^A-Za-z_]|$)/)
                printf "line %d: flush is not allowed: %s\n", NR, line
            if (depth == 0 && line != "") {
                if (line == "table " t || line == "delete table " t) { }
                else if (line ~ ("^table " t "[ \t]*\\{")) opened++
                else if (line ~ /^define[ \t]+[A-Za-z_][A-Za-z0-9_]*[ \t]*=/) { }
                else printf "line %d: not allowed outside the %s table: %s\n", NR, t, line
            }
            depth += gsub(/\{/, "{", line) - gsub(/\}/, "}", line)
            if (depth < 0) { printf "line %d: unbalanced }\n", NR; depth = 0 }
        }
        END {
            if (depth != 0) print "unbalanced braces at end of file"
            if (opened != 1) printf "expected exactly one \"table %s {\" block, found %d\n", t, opened
        }'
}

# TCP ports sshd listens on, from `ss -Htlnp` text on stdin.
sshd_ports() {
    awk '/users:\(\("sshd"/ { a = $4; sub(/.*:/, "", a); print a }' | sort -un
}

# TCP ports listening on something other than loopback, from `ss -Htln` text.
exposed_listen_ports() {
    awk '{ a = $4; p = a; sub(/.*:/, "", p); sub(/:[^:]*$/, "", a)
           if (a ~ /^127\./ || a == "[::1]" || a == "::1") next
           print p }' | sort -un
}

# --- the live system ---------------------------------------------------------

need_root() {
    [[ $EUID -eq 0 ]] || die "$ACTION needs root: on Linux, reading or changing nftables needs CAP_NET_ADMIN. Re-run with sudo."
    command -v nft >/dev/null 2>&1 || die "nft is not installed. Install it: sudo apt-get install nftables"
}

table_exists() { nft list table "$FAMILY" "$TABLE" >/dev/null 2>&1; }

# "family name" for every table except ours, sorted, so two listings compare.
other_tables() {
    nft list tables 2>/dev/null | awk '$1 == "table" { print $2, $3 }' \
        | grep -vx "$FAMILY $TABLE" | sort || true
}

# One hash over every other table's full listing. Equal before and after means
# nothing outside `inet veltris` was touched.
other_tables_digest() {
    local fam name
    while read -r fam name; do
        [[ -n "$fam" ]] || continue
        echo "== $fam $name"
        nft list table "$fam" "$name"
    done <<< "$(other_tables)" | sha256sum | cut -d' ' -f1
}

check_ruleset_file() {
    local problems out
    problems="$(ruleset_problems "$RULESET")"
    if [[ -n "$problems" ]]; then
        echo "$problems" | sed 's/^/  /' >&2
        die "refusing $RULESET: it may only replace the $FAMILY $TABLE table."
    fi
    if ! out="$(nft -c -f "$RULESET" 2>&1)"; then
        echo "$out" | sed 's/^/  /' >&2
        die "refusing $RULESET: nft -c rejected it."
    fi
}

# --- actions -----------------------------------------------------------------

do_audit() {
    need_root
    local ranges live_policy p rule_ranges exposed persisted enabled
    echo "Veltris firewall audit ($(nft --version 2>/dev/null | head -n1))"
    echo

    if table_exists; then
        live_policy="$(nft list chain "$FAMILY" "$TABLE" input 2>/dev/null | sed -n 's/.*policy \([a-z]*\);.*/\1/p' | head -n1)"
        echo "  present  table $FAMILY $TABLE  (input policy: ${live_policy:-no input chain})"
        rule_ranges="$(nft list table "$FAMILY" "$TABLE" | accept_port_ranges)"
        for p in "$P2P_PORT" "$RELAY_PORT"; do
            if port_in_ranges "$p" <<< "$rule_ranges"; then
                echo "  open     TCP $p"
            else
                echo "  closed   TCP $p  -- the node cannot be reached on it"
            fi
        done
        for p in $(ss -Htlnp 2>/dev/null | sshd_ports); do
            if port_in_ranges "$p" <<< "$rule_ranges"; then
                echo "  open     TCP $p  (sshd)"
            else
                echo "  WARNING  TCP $p  (sshd) is not accepted by $FAMILY $TABLE"
            fi
        done
    else
        echo "  absent   table $FAMILY $TABLE  -- the Veltris rules are not loaded"
    fi

    echo
    echo "Other tables (kept, never touched by this script):"
    local others
    others="$(other_tables)"
    if [[ -n "$others" ]]; then
        sed 's/^/  /' <<< "$others"
    else
        echo "  none"
    fi

    # The finding worth acting on: anything, in any table, that opens 28446.
    echo
    exposed="$(nft list ruleset 2>/dev/null | accept_port_ranges | awk -v p="$OBSERVE_PORT" '$1 <= p && p <= $2' || true)"
    if [[ -n "$exposed" ]]; then
        echo "WARNING: the operator surface port $OBSERVE_PORT is opened by an accept rule:"
        nft list ruleset | awk -v p="$OBSERVE_PORT" '/dport/ && /accept/ && index($0, p) { gsub(/^[ \t]+/, ""); print "  " $0 }'
        echo "It is read-only, but it publishes this node's chain state. Prefer"
        echo "loopback with an SSH tunnel."
    else
        echo "The operator surface port $OBSERVE_PORT is not opened by any rule. Correct."
    fi
    if nft list ruleset 2>/dev/null | grep -q 'dport @'; then
        echo "note: some rules match ports through named sets, which this audit does not expand."
    fi

    echo
    enabled="$(systemctl is-enabled nftables 2>/dev/null || true)"
    persisted="no"
    grep -qs "$TABLE" /etc/nftables.conf && persisted="yes"
    echo "Persistence: nftables.service ${enabled:-not-found}; /etc/nftables.conf mentions $TABLE: $persisted"
    if [[ "$persisted" != "yes" || "$enabled" != "enabled" ]]; then
        echo "  The live rules do not survive a reboot or 'systemctl restart nftables'."
    fi
}

do_allow() {
    need_root
    check_ruleset_file
    echo "ruleset   $RULESET  (checked: touches only $FAMILY $TABLE; nft -c passed)"

    local ranges sshd p missing="" exposed dropped=""
    ranges="$(accept_port_ranges < "$RULESET")"
    echo "accepts   TCP $(awk '{ print ($1 == $2 ? $1 : $1 "-" $2) }' <<< "$ranges" | sort -un | tr '\n' ' ')"

    # A lockout is the one outcome --yes does not excuse.
    sshd="$(ss -Htlnp 2>/dev/null | sshd_ports)"
    if [[ -n "$sshd" ]]; then
        for p in $sshd; do
            port_in_ranges "$p" <<< "$ranges" || missing="$missing $p"
        done
        [[ -z "$missing" ]] || die "REFUSING: sshd listens on TCP$missing, which this ruleset would drop. Edit the SSH rule in $RULESET first."
        echo "sshd      TCP $(echo $sshd) -- accepted"
    else
        echo "sshd      none found listening. Loading a drop policy without SSH is only safe with console access."
    fi

    exposed="$(ss -Htln 2>/dev/null | exposed_listen_ports)"
    for p in $exposed; do
        port_in_ranges "$p" <<< "$ranges" || dropped="$dropped $p"
    done
    if [[ -n "$dropped" ]]; then
        echo "WOULD CUT OFF listening TCP$dropped -- the drop policy applies whatever other tables accept"
    fi

    echo "keeps     every other table:"
    local others
    others="$(other_tables)"
    [[ -n "$others" ]] && sed 's/^/            /' <<< "$others" || echo "            (none)"

    if [[ $YES -eq 0 ]]; then
        echo
        echo "(preview) nothing was changed. Re-run with --yes to load it."
        return 0
    fi
    [[ -n "$sshd" ]] || echo "note      proceeding without sshd, as --yes asked"

    local before after
    before="$(other_tables_digest)"
    nft -f "$RULESET"
    after="$(other_tables_digest)"
    table_exists || die "nft -f returned, but table $FAMILY $TABLE is not present"
    [[ "$before" == "$after" ]] || die "ANOTHER TABLE CHANGED while loading $RULESET. That should be impossible; inspect: nft list ruleset"
    echo
    echo "loaded    table $FAMILY $TABLE; every other table unchanged"
    echo "The operator surface on $OBSERVE_PORT was deliberately NOT opened."
    echo "Not persistent: a reboot or 'systemctl restart nftables' removes it (see audit)."
    echo "A rule is not reachability: bind_address in node.toml must also be 0.0.0.0,"
    echo "and anything upstream (router, cloud security group) must agree. Prove it"
    echo "from another host, not from this one."
}

do_remove() {
    need_root
    if ! table_exists; then
        echo "absent    table $FAMILY $TABLE"
        return 0
    fi
    local before after
    before="$(other_tables_digest)"
    nft delete table "$FAMILY" "$TABLE"
    after="$(other_tables_digest)"
    table_exists && die "nft delete returned, but table $FAMILY $TABLE is still present"
    [[ "$before" == "$after" ]] || die "ANOTHER TABLE CHANGED while removing $FAMILY $TABLE. Inspect: nft list ruleset"
    echo "removed   table $FAMILY $TABLE; every other table unchanged"
}

case "$ACTION" in
    audit)  do_audit ;;
    allow)  do_allow ;;
    remove) do_remove ;;
esac
