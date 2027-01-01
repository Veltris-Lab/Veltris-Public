#!/usr/bin/env bash
# Verify a Veltris deployment on Linux.
#
# =============================================================================
#  VALIDATED on Debian 13 in M3B -- see docs/release/M3B-Linux-Validation-Report.md.
#  The health gate of scripts/validate-deployment.sh: run as root before and
#  after every restart, upgrade and rollback. Run it as root: the data
#  directory is 0700, and an unprivileged run now says so (F-B3-15).
# =============================================================================
#
# Named checks, each PASS, WARN, or FAIL. Exit 0 when nothing failed, 1 when
# something did. Never writes to the data directory and never takes its lock, so
# it is safe against a running node and against a stopped one.
#
# Usage:
#   ./verify-deployment.sh --dir /var/lib/veltris
#   ./verify-deployment.sh --dir /var/lib/veltris --observe http://127.0.0.1:28446

set -uo pipefail   # deliberately not -e: a failing check must be recorded, not fatal

DIR="/var/lib/veltris"
BINARY="/usr/local/bin/veltris-node"
OBSERVE=""
MIN_FREE_GB=5

FAILED=0
WARNED=0
COUNT=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dir)     DIR="$2"; shift 2 ;;
        --binary)  BINARY="$2"; shift 2 ;;
        --observe) OBSERVE="$2"; shift 2 ;;
        --min-free-gb) MIN_FREE_GB="$2"; shift 2 ;;
        -h|--help) sed -n '2,20p' "$0"; exit 0 ;;
        *) echo "unknown option: $1" >&2; exit 1 ;;
    esac
done

result() {  # result <status> <check> <detail>
    local status="$1" check="$2" detail="$3"
    COUNT=$((COUNT + 1))
    case "$status" in
        FAIL) FAILED=$((FAILED + 1)) ;;
        WARN) WARNED=$((WARNED + 1)) ;;
    esac
    printf '  %-4s %-18s %s\n' "$status" "$check" "$detail"
}

echo

# --- binary ------------------------------------------------------------------

BINARY_VERSION=""
BINARY_NETWORK=""
BINARY_GENESIS=""
if [[ ! -x "$BINARY" ]]; then
    result FAIL "binary" "not executable: $BINARY"
else
    if VERSION_OUT="$("$BINARY" version 2>&1)"; then
        BINARY_VERSION="$(echo "$VERSION_OUT" | head -n1)"
        result PASS "binary" "$BINARY -- version $BINARY_VERSION"
        # CAPTURED HERE, REPORTED WHERE node.toml IS KNOWN.
        #
        # `version` prints the network this BUILD defaults to and that network's
        # genesis. This reported the genesis line as `PASS network` right here,
        # before the data directory had been looked at -- so a directory
        # configured for one network was told, by a passing check, the genesis
        # of another. The Windows twin had the same defect and both are
        # corrected together; the comparison is made in the configuration
        # section below.
        BINARY_NETWORK="$(echo "$VERSION_OUT" | sed -n 's/^network[[:space:]]\+//p' | head -n1)"
        BINARY_GENESIS="$(echo "$VERSION_OUT" | sed -n 's/^genesis[[:space:]]\+//p' | head -n1)"
    else
        result FAIL "binary" "veltris-node version failed: $VERSION_OUT"
    fi
fi

# --- data directory ----------------------------------------------------------

UNREADABLE=0
if [[ ! -d "$DIR" ]]; then
    result FAIL "data directory" "no such directory: $DIR"
elif [[ ! -r "$DIR" || ! -x "$DIR" ]]; then
    # 0700 by design (PE-2): only root and the service account can look inside.
    # Reporting its files as missing would send an operator to reinstall a
    # healthy node (F-B3-15).
    UNREADABLE=1
    result FAIL "data directory" "$DIR is $(stat -c '%a %U:%G' "$DIR") and $(id -un) cannot read it -- run as root: sudo $0 --dir $DIR"
else
    result PASS "data directory" "$DIR"

    for f in node.toml wallet.vwlt; do
        if [[ -f "$DIR/$f" ]]; then
            result PASS "file $f" "$DIR/$f"
        else
            result FAIL "file $f" "missing -- run install-node.sh"
        fi
    done

    # The wallet holds keys and is not encrypted at rest. Anything group- or
    # world-readable is a finding, not a preference.
    if [[ -f "$DIR/wallet.vwlt" ]]; then
        MODE="$(stat -c '%a' "$DIR/wallet.vwlt" 2>/dev/null || echo '?')"
        if [[ "$MODE" =~ ^[0-7]?[0-7][0-7]$ ]] && [[ "${MODE: -2}" != "00" ]]; then
            result WARN "wallet permissions" "wallet.vwlt is mode $MODE -- keys, unencrypted; 0600 is the intent"
        else
            result PASS "wallet permissions" "wallet.vwlt is mode $MODE"
        fi
    fi

    # `wallet encrypt` leaves a plaintext backup of every key, and never
    # deletes it: say so while one is still in the data directory.
    shopt -s nullglob
    PLAINTEXT_BACKUPS=("$DIR"/wallet.vwlt.plaintext-backup-*)
    shopt -u nullglob
    if (( ${#PLAINTEXT_BACKUPS[@]} > 0 )); then
        result WARN "plaintext wallet backup" "${#PLAINTEXT_BACKUPS[@]} plaintext backup(s) in $DIR (every key unencrypted): move offline or destroy under your own policy"
    fi

    if [[ -d "$DIR/chain" ]]; then
        SIZE="$(du -sh "$DIR/chain" 2>/dev/null | cut -f1)"
        result PASS "chain storage" "$SIZE in $DIR/chain"
    else
        result WARN "chain storage" "no chain directory yet -- this node has not started"
    fi

    FREE_GB="$(df -BG --output=avail "$DIR" 2>/dev/null | tail -n1 | tr -dc '0-9')"
    if [[ -n "$FREE_GB" ]]; then
        if (( FREE_GB < MIN_FREE_GB )); then
            result WARN "free space" "${FREE_GB}G free (below --min-free-gb $MIN_FREE_GB)"
        else
            result PASS "free space" "${FREE_GB}G free"
        fi
    else
        result WARN "free space" "could not determine free space"
    fi
fi

# --- configuration -----------------------------------------------------------
#
# `check` is the authority: it is the same loader the node uses. A second
# opinion written in bash could only ever be wrong in a new way.

CONFIG="$DIR/node.toml"
if [[ -x "$BINARY" && -f "$CONFIG" ]]; then
    if CHECK_OUT="$("$BINARY" check --dir "$DIR" 2>&1)"; then
        WARNINGS="$(echo "$CHECK_OUT" | grep -c '^warning' || true)"
        if [[ "$WARNINGS" -gt 0 ]]; then
            SUMMARY="$(echo "$CHECK_OUT" | grep '^warning' | sed 's/^warning *//' | tr '\n' '|')"
            result WARN "configuration" "valid, with $WARNINGS advisory/advisories: $SUMMARY"
        else
            result PASS "configuration" "valid, nothing flagged"
        fi
    else
        result FAIL "configuration" "$(echo "$CHECK_OUT" | tail -n3 | tr '\n' ' ')"
    fi

    # THE NETWORK THIS DIRECTORY IS ON, from its own node.toml.
    #
    # The genesis is shown only when the configured network is the one this
    # build defaults to, because `version` prints that network's genesis and no
    # other. Where they differ the hash is withheld rather than attached to the
    # wrong network, which is how this check was wrong before.
    CONFIG_NETWORK="$(grep -m1 -E '^network' "$CONFIG" | sed -n 's/^network[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p')"
    if [[ -z "$CONFIG_NETWORK" ]]; then
        result FAIL "network" "node.toml names no network"
    elif [[ -z "$BINARY_NETWORK" ]]; then
        # Reachable only if `version` stops printing a network line, since an
        # unreadable binary already failed above. Said plainly rather than
        # rendered as "this build defaults to , so ..." -- a message that names
        # nothing is worse than no message.
        result WARN "network" "$CONFIG_NETWORK (from node.toml); the binary did not report a network, so nothing confirms it"
    elif [[ "$CONFIG_NETWORK" == "$BINARY_NETWORK" ]]; then
        result PASS "network" "$CONFIG_NETWORK, genesis $BINARY_GENESIS"
    else
        result PASS "network" "$CONFIG_NETWORK (from node.toml); this build defaults to $BINARY_NETWORK, so its genesis is not this network's and is not shown"
    fi

    if grep -qE '^peers\s*=\s*\[\s*\]' "$CONFIG" && grep -qE '^seeds\s*=\s*\[\s*\]' "$CONFIG"; then
        result WARN "peers" "no peers and no seeds -- this node will not synchronize with anyone"
    else
        result PASS "peers" "at least one peer or seed is configured"
    fi
fi

# --- the running node --------------------------------------------------------

if [[ -z "$OBSERVE" && -f "$CONFIG" ]]; then
    if grep -qE '^observe_enabled\s*=\s*true' "$CONFIG"; then
        # ANCHORED TO THE FIELD, STOPPING AT ITS VALUE, AND -m1.
        #
        # This read `grep -E '^observe_port' | tr -dc '0-9'`, which strips every
        # non-digit from the WHOLE matched line -- an inline TOML comment
        # included. Every published seed config carries one:
        #
        #     observe_port = 29446    # approved 2026-10-14
        #
        # so the port came out as 2944620261014 and the liveness check probed a
        # port nothing can listen on. Found by run 53202499827, where the node
        # was healthy on 127.0.0.1:29446 and this reported it unhealthy -- on
        # deploy/public-testnet/seed-1.toml, which is the configuration the
        # public testnet actually runs. The health gate is the one operators are
        # told to run as root before and after every restart, upgrade and
        # rollback, so it failed on the configuration it matters most for.
        #
        # The Windows twin was always right: verify-deployment.ps1 matches
        # '^observe_port\s*=\s*(\d+)' and captures the value alone. One more
        # platform asymmetry in the family S-42 belongs to, and this makes the
        # shell read the value the same way rather than the other way round.
        #
        # -m1 because two lines naming one field would otherwise be concatenated
        # as well, and the first is what a TOML parser takes. The bind address
        # gets the same treatment: `.*"\(.*\)".*` is greedy, so a trailing
        # comment containing a quote would have spanned into it.
        OB="$(grep -m1 -E '^observe_bind' "$CONFIG" | sed -n 's/^observe_bind[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p')"
        OP="$(grep -m1 -E '^observe_port' "$CONFIG" | sed -n 's/^observe_port[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p')"
        [[ -z "$OB" || "$OB" == "0.0.0.0" ]] && OB="127.0.0.1"
        [[ -z "$OP" ]] && OP="28446"
        OBSERVE="http://$OB:$OP"
    fi
fi

if [[ -z "$OBSERVE" && $UNREADABLE -eq 1 ]]; then
    result WARN "liveness" "not checked: node.toml is unreadable, so the operator surface is unknown -- run as root, or pass --observe"
elif [[ -z "$OBSERVE" ]]; then
    result WARN "liveness" "the operator surface is off -- liveness cannot be checked"
elif ! command -v curl >/dev/null 2>&1; then
    result WARN "liveness" "curl is not installed; cannot query $OBSERVE"
else
    # CURL PRINTS 000 AND EXITS NON-ZERO WHEN IT CANNOT CONNECT, SO THE FALLBACK
    # APPENDED A SECOND ONE. `|| echo 000` ran in exactly the case it was written
    # for, making CODE "000000" -- which matches neither "200" nor "000", so the
    # "the node may be stopped" WARN below was unreachable by this path and a
    # stopped node was reported as a FAIL carrying a code that does not exist.
    # Run 53202499827 printed `HTTP 000000` and is what exposed it.
    #
    # curl being absent is already handled above, so the only empty case left is
    # curl failing without writing its format string at all.
    CODE="$(curl -s -o /dev/null -w '%{http_code}' --max-time 5 "$OBSERVE/health")"
    [[ -n "$CODE" ]] || CODE=000
    if [[ "$CODE" == "200" ]]; then
        result PASS "liveness" "$OBSERVE/health -- 200"
        STATUS="$(curl -s --max-time 5 "$OBSERVE/status" || echo '')"
        HEIGHT="$(echo "$STATUS" | sed -n 's/.*"height":\([0-9]*\).*/\1/p')"
        RUNNING_VERSION="$(echo "$STATUS" | sed -n 's/.*"version":"\([^"]*\)".*/\1/p')"
        CONNS="$(echo "$STATUS" | sed -n 's/.*"connections":\([0-9]*\).*/\1/p')"
        result PASS "chain state" "height ${HEIGHT:-?}  connections ${CONNS:-?}"

        # The check that gives an upgrade a verdict: the RUNNING process, not
        # the file on disk.
        if [[ -n "$BINARY_VERSION" && -n "$RUNNING_VERSION" ]]; then
            if [[ "$RUNNING_VERSION" == "$BINARY_VERSION" ]]; then
                result PASS "running version" "the running node is $RUNNING_VERSION, matching the binary"
            else
                result FAIL "running version" \
                    "running $RUNNING_VERSION but the binary on disk is $BINARY_VERSION -- replaced without a restart"
            fi
        fi
    elif [[ "$CODE" == "000" ]]; then
        result WARN "liveness" "$OBSERVE is not answering -- the node may be stopped"
    else
        result FAIL "liveness" "$OBSERVE/health -- HTTP $CODE"
    fi
fi

echo
echo "$COUNT checks, $FAILED failed, $WARNED warned"
[[ "$FAILED" -gt 0 ]] && exit 1
exit 0
