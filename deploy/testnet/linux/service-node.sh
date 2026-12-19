#!/usr/bin/env bash
# Run a Veltris node unattended on Linux, as a systemd unit.
#
# =============================================================================
#  VALIDATED on Debian 13 / systemd 257 in M3B -- see docs/release/M3B-Linux-Validation-Report.md.
#  Run by scripts/validate-deployment.sh (scenario 20, every systemd scenario,
#  L1-L6) and by the L3 reboot test; `install` also installed this host's own
#  node. F-B3-8 was found and fixed there.
# =============================================================================
#
# Actions:
#   install    install and enable the unit. Refuses a configuration that
#              `veltris-node check` refuses, and a unit `systemd-analyze verify`
#              rejects. Does not start the node. Safe to re-run.
#   uninstall  stop, disable and remove the unit. Never touches the data
#              directory. Safe to re-run.
#   start      start the unit.
#   stop       stop the unit, then confirm no veltris-node process is still
#              serving the data directory. Exit 1 if one is.
#   status     report the unit's state. Needs no root.
#   render     print the unit that install would write. Needs no root, changes
#              nothing, writes no files.
#
# Options:
#   --unit NAME          default veltris-node
#   --dir PATH           default /var/lib/veltris; stop and status read it from
#                        the installed unit when omitted
#   --user NAME          default veltris
#   --binary PATH        default /usr/local/bin/veltris-node
#   --stop-timeout SECS  default 30; how long stop waits for the last process
#
# Two differences from Windows, both deliberate:
#   - stop is CLEAN. systemd sends the unit's KillSignal (SIGINT), the node runs
#     its shutdown and releases the data directory. The Windows Stop is abrupt.
#   - output goes to the journal (journalctl -u <unit>), not to a log file.
#
# With the default --dir, --user and --binary the shipped veltris-node.service
# is installed byte for byte. Otherwise exactly five lines are rewritten: User=,
# Group=, ExecStart=, WorkingDirectory= and ReadWritePaths=.
#
# Examples:
#   sudo ./service-node.sh install
#   sudo ./service-node.sh start
#   ./service-node.sh status
#   sudo ./service-node.sh stop
#   ./service-node.sh render --unit veltris-vd --dir /var/lib/veltris-vd --user veltris-vd

set -euo pipefail

UNIT="veltris-node"
DIR=""
USER_NAME="veltris"
BINARY="/usr/local/bin/veltris-node"
STOP_TIMEOUT=30
INSTALL_TMP=""
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SHIPPED_UNIT="$HERE/veltris-node.service"

DEFAULT_DIR="/var/lib/veltris"
DEFAULT_USER="veltris"
DEFAULT_BINARY="/usr/local/bin/veltris-node"

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit "${1:-0}"
}

die() { echo "$*" >&2; exit 1; }

[[ $# -gt 0 ]] || usage 1
case "$1" in
    -h|--help) usage 0 ;;
    install|uninstall|start|stop|status|render) ACTION="$1"; shift ;;
    *) echo "unknown action: $1" >&2; usage 1 ;;
esac

while [[ $# -gt 0 ]]; do
    case "$1" in
        --unit|--dir|--user|--binary|--stop-timeout)
            [[ $# -ge 2 ]] || die "$1 needs a value" ;;
    esac
    case "$1" in
        --unit)         UNIT="$2"; shift 2 ;;
        --dir)          DIR="$2"; shift 2 ;;
        --user)         USER_NAME="$2"; shift 2 ;;
        --binary)       BINARY="$2"; shift 2 ;;
        --stop-timeout) STOP_TIMEOUT="$2"; shift 2 ;;
        -h|--help)      usage 0 ;;
        *) echo "unknown option: $1" >&2; usage 1 ;;
    esac
done

# A path goes into ExecStart= and into a sed replacement, so it is held to what
# both can carry without quoting: absolute, no whitespace, none of \ | &.
check_path() {  # check_path <option> <value>
    [[ "$2" == /* ]] || die "$1 must be absolute: $2"
    [[ "$2" =~ [[:space:]\\\|\&] ]] && die "$1 must not contain whitespace or \\ | &: $2"
    return 0
}

[[ "$UNIT" =~ ^[A-Za-z0-9_.@-]+$ ]] || die "--unit must match [A-Za-z0-9_.@-]+: $UNIT"
[[ "$USER_NAME" =~ ^[a-z_][a-z0-9_-]*$ ]] || die "--user is not a valid user name: $USER_NAME"
[[ "$STOP_TIMEOUT" =~ ^[0-9]+$ ]] || die "--stop-timeout must be a whole number of seconds"
check_path --binary "$BINARY"
if [[ -n "$DIR" ]]; then
    check_path --dir "$DIR"
    [[ "$DIR" != "/" ]] && DIR="${DIR%/}"
fi

UNIT_FILE="/etc/systemd/system/$UNIT.service"

need_root() {
    [[ $EUID -eq 0 ]] || die "$ACTION needs root (it changes systemd state). Re-run with sudo."
}

prop() {  # prop <property> -- one unit property, empty if systemd has none
    systemctl show "$UNIT.service" -p "$1" --value 2>/dev/null || true
}

is_loaded() { [[ "$(prop LoadState)" == "loaded" ]]; }

# The data directory an installed unit runs against, read from its ExecStart.
# The unit is the authority on what it was installed to run.
unit_dir() {
    local fragment
    fragment="$(prop FragmentPath)"
    [[ -n "$fragment" && -f "$fragment" ]] || return 0
    sed -n 's/^ExecStart=.* --dir \([^ ]*\).*$/\1/p' "$fragment" | head -n1
}

# --- rendering ---------------------------------------------------------------

# Writes the unit to stdout and nothing anywhere else. Every line it rewrites
# must appear exactly once in the shipped unit, so a change to that file cannot
# leave a half-rendered unit that still names the defaults.
render_unit() {
    [[ -f "$SHIPPED_UNIT" ]] || die "shipped unit not found: $SHIPPED_UNIT"
    local dir="${DIR:-$DEFAULT_DIR}"

    if [[ "$dir" == "$DEFAULT_DIR" && "$USER_NAME" == "$DEFAULT_USER" && "$BINARY" == "$DEFAULT_BINARY" ]]; then
        cat "$SHIPPED_UNIT"
        return 0
    fi

    local group
    if group="$(id -gn "$USER_NAME" 2>/dev/null)"; then :; else
        # useradd on Debian gives a system user a group of the same name, which
        # is what install-node.sh relies on. install refuses a missing user.
        group="$USER_NAME"
        echo "note: user $USER_NAME does not exist; assuming group $group" >&2
    fi

    local line n
    for line in \
        "User=$DEFAULT_USER" \
        "Group=$DEFAULT_USER" \
        "ExecStart=$DEFAULT_BINARY start --dir $DEFAULT_DIR" \
        "WorkingDirectory=$DEFAULT_DIR" \
        "ReadWritePaths=$DEFAULT_DIR"; do
        n="$(grep -cxF -- "$line" "$SHIPPED_UNIT" || true)"
        [[ "$n" == "1" ]] || die "shipped unit has $n lines equal to '$line', expected 1 -- refusing to render"
    done

    sed -e "s|^User=$DEFAULT_USER\$|User=$USER_NAME|" \
        -e "s|^Group=$DEFAULT_USER\$|Group=$group|" \
        -e "s|^ExecStart=$DEFAULT_BINARY start --dir $DEFAULT_DIR\$|ExecStart=$BINARY start --dir $dir|" \
        -e "s|^WorkingDirectory=$DEFAULT_DIR\$|WorkingDirectory=$dir|" \
        -e "s|^ReadWritePaths=$DEFAULT_DIR\$|ReadWritePaths=$dir|" \
        "$SHIPPED_UNIT"
}

# --- processes ---------------------------------------------------------------

# PIDs of veltris-node processes serving exactly <dir>, one per line.
#
# Scoped three ways, so it catches neither itself nor a neighbour:
#   - the process name must be veltris-node, which this script (bash) and any
#     grep or pgrep it could have spawned are not;
#   - its own PID is skipped regardless;
#   - --dir must be followed by an argument that resolves to exactly <dir>,
#     compared as a whole canonical path, so /var/lib/veltris does not match
#     /var/lib/veltris-vd. A relative argument is resolved against that
#     process's own working directory.
node_pids() {  # node_pids <dir>
    local want proc pid comm cwd arg i
    local -a argv
    want="$(realpath -m -- "$1")"
    for proc in /proc/[0-9]*; do
        pid="${proc#/proc/}"
        [[ "$pid" == "$$" || "$pid" == "$BASHPID" ]] && continue
        comm="$(cat "$proc/comm" 2>/dev/null)" || continue
        [[ "$comm" == "veltris-node" ]] || continue
        mapfile -d '' -t argv 2>/dev/null < "$proc/cmdline" || continue
        cwd="$(readlink "$proc/cwd" 2>/dev/null || echo /)"
        for (( i = 0; i + 1 < ${#argv[@]}; i++ )); do
            [[ "${argv[i]}" == "--dir" ]] || continue
            arg="${argv[i + 1]}"
            [[ "$arg" == /* ]] || arg="$cwd/$arg"
            if [[ "$(realpath -m -- "$arg")" == "$want" ]]; then
                echo "$pid"
                break
            fi
        done
    done
}

# --- actions -----------------------------------------------------------------

do_render() {
    render_unit
}

do_install() {
    need_root
    local dir="${DIR:-$DEFAULT_DIR}"
    [[ -d "$dir" ]] || die "no such directory: $dir. Run install-node.sh first."
    id -u "$USER_NAME" >/dev/null 2>&1 || die "no such user: $USER_NAME. Run install-node.sh first."
    [[ -x "$BINARY" ]] || die "not executable: $BINARY. Run install-node.sh first."

    # A unit that fails at every boot is worse than no unit: it looks installed.
    local out
    if ! out="$(sudo -u "$USER_NAME" "$BINARY" check --dir "$dir" 2>&1)"; then
        echo "$out" >&2
        die "the configuration in $dir is not valid. Nothing was installed."
    fi

    # Global, not local: the EXIT trap runs after this function has returned,
    # when a local would be out of scope -- under set -u an "unbound variable"
    # error that turned a successful install into exit 1 and left the
    # directory behind.
    INSTALL_TMP="$(mktemp -d)"
    trap 'rm -rf -- "$INSTALL_TMP"' EXIT
    local tmp="$INSTALL_TMP"
    render_unit > "$tmp/$UNIT.service"
    # Judged by what verify says about THIS unit, not by its exit status: verify
    # also loads units already on the host and fails for their problems, which
    # are not this install's to refuse over. Those are shown as notes.
    local own other
    out="$(systemd-analyze verify "$tmp/$UNIT.service" 2>&1 || true)"
    own="$(grep -E "^($tmp/)?$UNIT\.service[:]" <<< "$out" || true)"
    other="$(grep -vE "^($tmp/)?$UNIT\.service[:]" <<< "$out" | grep -v '^$' || true)"
    [[ -n "$other" ]] && sed 's/^/note (another unit): /' <<< "$other" >&2
    if [[ -n "$own" ]]; then
        echo "$own" >&2
        die "systemd-analyze verify rejected the unit. Nothing was installed."
    fi

    local state
    if [[ -f "$UNIT_FILE" ]] && cmp -s "$tmp/$UNIT.service" "$UNIT_FILE"; then
        state="unchanged"
    else
        [[ -f "$UNIT_FILE" ]] && state="updated" || state="installed"
        install -m 0644 "$tmp/$UNIT.service" "$UNIT_FILE"
        systemctl daemon-reload
    fi
    systemctl enable --quiet "$UNIT.service"

    echo "$state unit  $UNIT_FILE"
    echo "  binary        $BINARY"
    echo "  directory     $dir"
    echo "  user          $USER_NAME"
    echo "  enabled       $(prop UnitFileState)"
    if [[ "$state" == "updated" && "$(prop ActiveState)" == "active" ]]; then
        echo "The unit is running the previous definition. Restart it to apply:"
        echo "  sudo $0 stop --unit $UNIT && sudo $0 start --unit $UNIT"
    else
        echo "Not started. To start it now: sudo $0 start --unit $UNIT"
    fi
}

do_stop() {
    need_root
    local dir="${DIR:-$(unit_dir)}"

    if ! is_loaded; then
        echo "not installed   $UNIT"
        if [[ -z "$dir" ]]; then
            echo "note            no --dir given, so no process scan was made"
            return 0
        fi
    else
        local was since result
        was="$(prop ActiveState)"
        since="$(date +%s)"
        systemctl stop "$UNIT.service"
        result="$(prop Result)"
        if [[ "$was" == "active" || "$was" == "activating" || "$was" == "deactivating" ]]; then
            echo "stopped         $UNIT (result: ${result:-unknown})"
            if journalctl -u "$UNIT.service" --since "@$since" -o cat 2>/dev/null | grep -q 'stopped cleanly'; then
                echo "                the node reported a clean shutdown"
            else
                echo "                no clean-shutdown line in the journal -- check: journalctl -u $UNIT"
            fi
        else
            echo "already stopped $UNIT"
        fi
    fi

    [[ -n "$dir" ]] || { echo "warning: cannot tell which data directory $UNIT uses; no process scan" >&2; return 0; }

    # systemctl stop returns once the unit's own process is gone. What matters
    # for the lock is that NOTHING serves the directory, including a node an
    # operator started by hand.
    local deadline pids
    deadline=$(( $(date +%s) + STOP_TIMEOUT ))
    while :; do
        pids="$(node_pids "$dir")"
        [[ -z "$pids" ]] && break
        (( $(date +%s) >= deadline )) && break
        sleep 1
    done
    if [[ -n "$pids" ]]; then
        echo "still running   veltris-node for $dir: pid(s) $(echo $pids)" >&2
        echo "Not confirmed stopped. Stop it, then re-run." >&2
        return 1
    fi
    echo "confirmed       no veltris-node process is serving $dir"
}

do_start() {
    need_root
    is_loaded || die "not installed: $UNIT. Run: sudo $0 install"
    systemctl start "$UNIT.service"
    # Type=simple is active as soon as the process exists, so give a node that
    # refuses its configuration a moment to say so before reporting.
    sleep 2
    local active sub
    active="$(prop ActiveState)"
    sub="$(prop SubState)"
    if [[ "$active" == "active" ]]; then
        echo "started         $UNIT ($active/$sub)"
        echo "Active is not healthy. Ask the node: sudo $HERE/verify-deployment.sh --dir ${DIR:-$(unit_dir)}"
    else
        echo "not running     $UNIT ($active/$sub) -- see: journalctl -u $UNIT -n 50" >&2
        return 1
    fi
}

do_uninstall() {
    need_root
    if [[ ! -f "$UNIT_FILE" ]]; then
        if is_loaded; then
            die "$UNIT is defined by $(prop FragmentPath), not by this script. Not touching it."
        fi
        echo "not installed   $UNIT"
        return 0
    fi
    # Stopped and confirmed before the unit disappears, while its ExecStart can
    # still say which directory to check.
    do_stop || die "not uninstalled: $UNIT is not confirmed stopped."
    systemctl disable --quiet "$UNIT.service"
    rm -f "$UNIT_FILE"
    systemctl daemon-reload
    systemctl reset-failed "$UNIT.service" 2>/dev/null || true
    echo "removed unit    $UNIT_FILE"
    echo "The data directory was NOT touched. Delete it by hand if that is what you meant."
}

do_status() {
    if ! is_loaded; then
        echo "not installed   $UNIT"
        return 0
    fi
    local pid user dir
    pid="$(prop MainPID)"
    user="-"
    [[ -n "$pid" && "$pid" != "0" ]] && user="$(ps -o user= -p "$pid" 2>/dev/null | tr -d ' ' || true)"
    dir="${DIR:-$(unit_dir)}"
    echo "unit            $UNIT"
    echo "  file          $(prop FragmentPath)"
    echo "  enabled       $(prop UnitFileState)"
    echo "  state         $(prop ActiveState)/$(prop SubState)"
    echo "  main pid      ${pid:-0} (user: ${user:--})"
    echo "  restarts      $(prop NRestarts)"
    echo "  last result   $(prop Result) (exit status $(prop ExecMainStatus))"
    echo "  directory     ${dir:-unknown}"
    echo
    echo "Unit state is not node health. A unit can be active with a node that cannot"
    echo "reach a peer. Ask the node: sudo $HERE/verify-deployment.sh --dir ${dir:-<dir>}"
}

case "$ACTION" in
    install)   do_install ;;
    uninstall) do_uninstall ;;
    start)     do_start ;;
    stop)      do_stop ;;
    status)    do_status ;;
    render)    do_render ;;
esac
