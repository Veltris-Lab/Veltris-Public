#!/usr/bin/env bash
# Upgrade a Veltris node on Linux, with a rollback prepared before anything is
# changed rather than improvised afterwards.
#
# =============================================================================
#  VALIDATED on Debian 13 / systemd 257 in M3B -- see docs/release/M3B-Linux-Validation-Report.md.
#  Run by scripts/validate-deployment.sh: scenarios 22-24, then two upgrades
#  and two rollbacks with real 0.1.37 and 0.1.38 builds (M3.3), the second
#  rollback across the deny_unknown_fields hazard.
# =============================================================================
#
# Upgrade:
#   1. Ask the new binary what it is. Refuse a different genesis BEFORE
#      stopping anything. The same version is a no-op.
#   2. Back up the binary and node.toml to /var/backups/veltris/<unit>/<stamp>/.
#   3. Stop the node through service-node.sh and confirm nothing serves the
#      data directory.
#   4. Replace the binary atomically (copy beside it, then rename).
#   5. Start it, and wait until the RUNNING node reports the new version.
#   6. If 5 fails, put the old binary back and start it again.
#
# Rollback (--rollback), in the Windows order:
#   1. Refuse if there is no backup, or it does not match its MANIFEST.
#   2. Report the version being restored.
#   3. Stop.  4. Abort unless confirmed stopped.
#   5. Restore the binary AND node.toml; the live node.toml is kept as a .bak.
#   6. Remove the lock files a pre-M3R binary would mistake for contention.
#   7. Start, and say plainly if it did not become healthy.
#
# Rolling back below the wallet-encryption release (M-13): a rollback restores
# a binary and node.toml and never touches wallet.vwlt. A binary from before
# wallet encryption refuses an encrypted wallet (`Encrypted`) without writing
# it, so the node will not start. To go back below that release with an
# encrypted wallet, FIRST, with the current binary and the node stopped, set
# `[wallet] encryption = "none"` and run `veltris-node wallet decrypt
# --write-plaintext` (docs/testnet/Node-Operator-Guide.md section 6.2) --
# then roll back. Or keep the newer binary. This script never decrypts or
# rewrites a wallet itself.
#
# Options:
#   --new-binary PATH   the new veltris-node (or --rollback)
#   --rollback          restore the most recent backup
#   --dir PATH          default /var/lib/veltris
#   --unit NAME         default veltris-node
#   --binary-path PATH  default: the binary in the unit's ExecStart
#   --backup-root PATH  default /var/backups/veltris; backups go in <root>/<unit>/
#   --ready-timeout S   default 60
#   --dry-run           run every check and print the plan; change nothing
#
# Needs root. Exit 0 only for a verified-healthy result or a correct no-op.
# The health gate needs the operator surface: observe_enabled = true.
#
# Backups are never modified or deleted here. Prune old ones by hand.
#
# THE CHAIN IS NOT TOUCHED. A rollback restores a binary and its configuration,
# never data.
#
# Examples:
#   sudo ./upgrade-node.sh --new-binary ./veltris-node --dry-run
#   sudo ./upgrade-node.sh --new-binary ./veltris-node
#   sudo ./upgrade-node.sh --rollback

set -euo pipefail

NEW_BINARY=""
ROLLBACK=0
DIR="/var/lib/veltris"
UNIT="veltris-node"
BIN_PATH=""
BACKUP_ROOT="/var/backups/veltris"
READY_TIMEOUT=60
DRY_RUN=0
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SERVICE="$HERE/service-node.sh"
VERIFY="$HERE/verify-deployment.sh"
LOCK_NAMES=(wallet.vwlt.lock .lock .frozen-lock)
STAMP_RE='^[0-9]{8}T[0-9]{6}\.[0-9]{9}Z$'

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit "${1:-0}"
}

die() { echo "$*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --new-binary|--dir|--unit|--binary-path|--backup-root|--ready-timeout)
            [[ $# -ge 2 ]] || die "$1 needs a value" ;;
    esac
    case "$1" in
        --new-binary)    NEW_BINARY="$2"; shift 2 ;;
        --rollback)      ROLLBACK=1; shift ;;
        --dir)           DIR="$2"; shift 2 ;;
        --unit)          UNIT="$2"; shift 2 ;;
        --binary-path)   BIN_PATH="$2"; shift 2 ;;
        --backup-root)   BACKUP_ROOT="$2"; shift 2 ;;
        --ready-timeout) READY_TIMEOUT="$2"; shift 2 ;;
        --dry-run)       DRY_RUN=1; shift ;;
        -h|--help)       usage 0 ;;
        *) echo "unknown option: $1" >&2; usage 1 ;;
    esac
done

# Same rule as service-node.sh: these reach a unit file, sed and rm-adjacent
# code, so they are held to what needs no quoting.
check_path() {  # check_path <option> <value>
    [[ "$2" == /* ]] || die "$1 must be absolute: $2"
    [[ "$2" =~ [[:space:]\\\|\&] ]] && die "$1 must not contain whitespace or \\ | &: $2"
    return 0
}

if [[ $ROLLBACK -eq 1 && -n "$NEW_BINARY" ]]; then
    die "give --new-binary or --rollback, not both"
elif [[ $ROLLBACK -eq 0 && -z "$NEW_BINARY" ]]; then
    die "--new-binary is required (or use --rollback)"
fi
[[ "$UNIT" =~ ^[A-Za-z0-9_.@-]+$ ]] || die "--unit must match [A-Za-z0-9_.@-]+: $UNIT"
[[ "$READY_TIMEOUT" =~ ^[0-9]+$ ]] || die "--ready-timeout must be a whole number of seconds"
check_path --dir "$DIR"
[[ "$DIR" != "/" ]] && DIR="${DIR%/}"
check_path --backup-root "$BACKUP_ROOT"
[[ -z "$BIN_PATH" ]] || check_path --binary-path "$BIN_PATH"
if [[ -n "$NEW_BINARY" ]]; then
    [[ -f "$NEW_BINARY" ]] || die "no such file: $NEW_BINARY"
    NEW_BINARY="$(realpath -- "$NEW_BINARY")"
fi

[[ $EUID -eq 0 ]] || die "this needs root (the data directory is 0700 and the node is a systemd unit). Re-run with sudo."
[[ -x "$SERVICE" ]] || die "not found or not executable: $SERVICE"
[[ -x "$VERIFY" ]] || die "not found or not executable: $VERIFY"
[[ -d "$DIR" ]] || die "no such directory: $DIR"

UNIT_BACKUPS="$BACKUP_ROOT/$UNIT"

# --- the unit ----------------------------------------------------------------

prop() { systemctl show "$UNIT.service" -p "$1" --value 2>/dev/null || true; }

[[ "$(prop LoadState)" == "loaded" ]] || die "unit $UNIT is not installed. Install it with service-node.sh first."
FRAGMENT="$(prop FragmentPath)"
[[ -n "$FRAGMENT" && -f "$FRAGMENT" ]] || die "cannot find the unit file for $UNIT"

# The unit is the authority on which binary and directory it runs. An upgrade
# that replaces some other file, or checks some other directory, proves nothing.
UNIT_BIN="$(sed -n 's/^ExecStart=\([^ ]*\) .*$/\1/p' "$FRAGMENT" | head -n1)"
UNIT_DIR="$(sed -n 's/^ExecStart=.* --dir \([^ ]*\).*$/\1/p' "$FRAGMENT" | head -n1)"
[[ -n "$UNIT_BIN" ]] || die "cannot read the binary from $FRAGMENT's ExecStart"
[[ -z "$BIN_PATH" ]] && BIN_PATH="$UNIT_BIN"
[[ "$BIN_PATH" == "$UNIT_BIN" ]] || die "--binary-path $BIN_PATH is not what $UNIT runs ($UNIT_BIN). Refusing to replace a file the unit does not use."
[[ "$(realpath -m -- "$UNIT_DIR")" == "$(realpath -m -- "$DIR")" ]] || die "--dir $DIR is not what $UNIT runs against (${UNIT_DIR:-unknown})."

# --- helpers -----------------------------------------------------------------

sha() { sha256sum -- "$1" | cut -d' ' -f1; }

# Ask a binary what it is. Sets ID_RC, ID_VERSION, ID_NETWORK, ID_GENESIS.
# Bounded, because a binary that hangs on `version` is a binary that is broken.
identity() {  # identity <exe>
    local out
    ID_VERSION=""; ID_NETWORK=""; ID_GENESIS=""
    if out="$(timeout 10 "$1" version 2>&1)"; then ID_RC=0; else ID_RC=$?; fi
    ID_TEXT="$out"
    ID_VERSION="$(head -n1 <<< "$out" | tr -d '[:space:]')"
    ID_NETWORK="$(sed -n 's/^network \([^ ]*\).*$/\1/p' <<< "$out" | head -n1)"
    ID_GENESIS="$(sed -n 's/^genesis \([0-9a-f]\{64\}\)[[:space:]]*$/\1/p' <<< "$out" | head -n1)"
}

# True when <pid> is a veltris-node serving exactly <dir>: the same test as
# service-node.sh, --dir followed by a path that resolves to <dir>.
serves_dir() {  # serves_dir <pid> <dir>
    local want arg cwd i
    local -a argv
    want="$(realpath -m -- "$2")"
    mapfile -d '' -t argv 2>/dev/null < "/proc/$1/cmdline" || return 1
    cwd="$(readlink "/proc/$1/cwd" 2>/dev/null || echo /)"
    for (( i = 0; i + 1 < ${#argv[@]}; i++ )); do
        [[ "${argv[i]}" == "--dir" ]] || continue
        arg="${argv[i + 1]}"
        [[ "$arg" == /* ]] || arg="$cwd/$arg"
        [[ "$(realpath -m -- "$arg")" == "$want" ]] && return 0
    done
    return 1
}

# PIDs running <binary> that do NOT serve this data directory. Replacing the
# file under them would leave them reporting a version they are not running.
other_users_of_binary() {  # other_users_of_binary <binary>
    local proc pid exe
    for proc in /proc/[0-9]*; do
        pid="${proc#/proc/}"
        [[ "$pid" == "$$" || "$pid" == "$BASHPID" ]] && continue
        exe="$(readlink "$proc/exe" 2>/dev/null)" || continue
        [[ "$exe" == "$1" || "$exe" == "$1 (deleted)" ]] || continue
        serves_dir "$pid" "$DIR" || echo "$pid"
    done
}

# A backup directory is trusted only if nobody but root could have put anything
# in it: a real directory, owned by root, writable by no one else.
check_root_dir() {  # check_root_dir <path>
    local mode
    [[ -d "$1" && ! -L "$1" ]] || die "not a real directory: $1"
    [[ "$(stat -c %u -- "$1")" == "0" ]] || die "not owned by root: $1 -- refusing to trust backups there"
    mode="$(stat -c %a -- "$1")"
    (( (8#$mode & 8#022) == 0 )) || die "writable by group or others (mode $mode): $1 -- refusing to trust backups there"
}

# Creates <root> and <root>/<unit> at 0700 when missing, and checks every
# level from the parent down. In --dry-run nothing is created.
ensure_backup_dirs() {
    local parent
    parent="$(dirname -- "$BACKUP_ROOT")"
    check_root_dir "$parent"
    local d
    for d in "$BACKUP_ROOT" "$UNIT_BACKUPS"; do
        if [[ ! -e "$d" ]]; then
            if [[ $DRY_RUN -eq 1 ]]; then
                echo "  would create $d (root, 0700)"
                continue
            fi
            install -d -o root -g root -m 0700 -- "$d"
        fi
        check_root_dir "$d"
    done
}

# One directory per upgrade, named to the nanosecond and created with a plain
# mkdir, which fails rather than reuses. Two upgrades in one second get two
# backups -- the Phase 126 D-1 defect, not repeated.
new_backup_dir() {
    local i stamp
    for i in 1 2 3 4 5; do
        stamp="$(date -u +%Y%m%dT%H%M%S.%NZ)"
        if mkdir -m 0700 -- "$UNIT_BACKUPS/$stamp" 2>/dev/null; then
            echo "$UNIT_BACKUPS/$stamp"
            return 0
        fi
    done
    die "could not create a unique backup directory under $UNIT_BACKUPS"
}

latest_backup() {
    [[ -d "$UNIT_BACKUPS" ]] || return 0
    find "$UNIT_BACKUPS" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' \
        | grep -E "$STAMP_RE" | sort | tail -n1
}

manifest_get() {  # manifest_get <backup> <key> -- read, never sourced
    grep -m1 "^$2=" "$1/MANIFEST" 2>/dev/null | cut -d= -f2- || true
}

# A backup is restored only if it is exactly what was written.
verify_backup() {  # verify_backup <backup>
    local b="$1" want
    check_root_dir "$b"
    [[ -f "$b/MANIFEST" ]] || die "backup $b has no MANIFEST -- refusing to restore it"
    [[ -f "$b/veltris-node" && ! -L "$b/veltris-node" ]] || die "backup $b has no veltris-node"
    want="$(manifest_get "$b" binary_sha256)"
    [[ -n "$want" && "$(sha "$b/veltris-node")" == "$want" ]] || die "backup $b: veltris-node does not match its MANIFEST"
    want="$(manifest_get "$b" config_sha256)"
    if [[ -n "$want" ]]; then
        [[ -f "$b/node.toml" && ! -L "$b/node.toml" ]] || die "backup $b: node.toml is missing"
        [[ "$(sha "$b/node.toml")" == "$want" ]] || die "backup $b: node.toml does not match its MANIFEST"
    fi
}

take_lock() {
    exec 9> "$UNIT_BACKUPS/.upgrade.lock"
    flock -n 9 || die "another upgrade or rollback of $UNIT is running"
}

svc_stop()  { "$SERVICE" stop  --unit "$UNIT" --dir "$DIR" | sed 's/^/  | /'; return "${PIPESTATUS[0]}"; }
svc_start() { "$SERVICE" start --unit "$UNIT" --dir "$DIR" | sed 's/^/  | /'; return "${PIPESTATUS[0]}"; }

# Put <src> at the binary path. Never written in place: copied beside it, checked,
# then renamed over it, so the path is never half a binary and a process still
# mapping the old file keeps its own inode. Re-confirms the node is stopped first.
place_binary() {  # place_binary <src> <sha256>
    local src="$1" want="$2" tmp
    svc_stop || die "not confirmed stopped -- the binary was NOT replaced"
    tmp="$BIN_PATH.new.$$"
    install -o root -g root -m 0755 -- "$src" "$tmp"
    if [[ "$(sha "$tmp")" != "$want" ]]; then
        rm -f -- "$tmp"
        die "the copy of $src does not match its checksum -- the binary was NOT replaced"
    fi
    mv -f -- "$tmp" "$BIN_PATH"
    [[ "$(sha "$BIN_PATH")" == "$want" ]] || die "$BIN_PATH does not match after the rename"
    echo "placed    $BIN_PATH"
}

# Safe only while the node is stopped: a lock file removed under a live node
# lets a second process create and lock a fresh one -- two writers on one
# directory, no error from either. So it will not run without the caller's
# word AND its own fresh check.
remove_lock_artifacts() {  # remove_lock_artifacts confirmed-stopped
    [[ "${1:-}" == "confirmed-stopped" ]] || die "refusing to remove lock artifacts: the node was not confirmed stopped."
    svc_stop || die "refusing to remove lock artifacts: $DIR is still being served."
    local removed
    removed="$(find "$DIR" -xdev -type f \( -name "${LOCK_NAMES[0]}" -o -name "${LOCK_NAMES[1]}" -o -name "${LOCK_NAMES[2]}" \) -print -delete)"
    if [[ -n "$removed" ]]; then
        sed 's/^/removed   /' <<< "$removed"
    else
        echo "note      no lock artifacts to remove"
    fi
}

observe_enabled() { grep -qE '^observe_enabled[[:space:]]*=[[:space:]]*true' "$DIR/node.toml" 2>/dev/null; }

# Healthy means the RUNNING node answers and reports the binary on disk.
# verify-deployment.sh exits 0 when the node is down (liveness is only a WARN),
# so its exit status alone would pass a dead node.
wait_healthy() {
    local deadline out rc
    deadline=$(( $(date +%s) + READY_TIMEOUT ))
    while :; do
        if [[ "$(prop ActiveState)" == "active" ]]; then
            if out="$("$VERIFY" --dir "$DIR" --binary "$BIN_PATH" 2>&1)"; then rc=0; else rc=$?; fi
            if [[ $rc -eq 0 ]] && grep -qE '^[[:space:]]*PASS[[:space:]]+liveness' <<< "$out" \
                              && grep -qE '^[[:space:]]*PASS[[:space:]]+running version' <<< "$out"; then
                return 0
            fi
        else
            out="unit $UNIT is $(prop ActiveState)/$(prop SubState)"
        fi
        (( $(date +%s) >= deadline )) && break
        sleep 2
    done
    echo "not healthy after ${READY_TIMEOUT}s. Last check:" >&2
    sed 's/^/    /' <<< "$out" >&2
    return 1
}

refuse_shared_binary() {
    local pids
    pids="$(other_users_of_binary "$BIN_PATH")"
    [[ -z "$pids" ]] || die "$BIN_PATH is also running as pid(s) $(echo $pids), which do not serve $DIR. Replacing it would change their binary underneath them. Nothing was changed."
}

# ---- rollback ---------------------------------------------------------------

if [[ $ROLLBACK -eq 1 ]]; then
    # 1. Nothing destructive has happened yet.
    [[ -d "$UNIT_BACKUPS" ]] || die "nothing to roll back to: $UNIT_BACKUPS does not exist"
    check_root_dir "$(dirname -- "$BACKUP_ROOT")"
    check_root_dir "$BACKUP_ROOT"
    check_root_dir "$UNIT_BACKUPS"
    LATEST="$(latest_backup)"
    [[ -n "$LATEST" ]] || die "nothing to roll back to: $UNIT_BACKUPS has no backups"
    SAVED="$UNIT_BACKUPS/$LATEST"
    verify_backup "$SAVED"

    # 2. The operator is told what they are going back to before it happens.
    identity "$SAVED/veltris-node"
    [[ $ID_RC -eq 0 ]] || die "the backed-up binary does not run: $ID_TEXT"
    echo "rollback  to $LATEST -- version $ID_VERSION (network ${ID_NETWORK:-?}, genesis ${ID_GENESIS:-?})"
    echo "  binary  $BIN_PATH"
    echo "  dir     $DIR"
    [[ -f "$SAVED/node.toml" ]] && echo "  config  node.toml restored with it; the live one kept as a .bak"
    refuse_shared_binary

    if [[ $DRY_RUN -eq 1 ]]; then
        echo "(--dry-run) would stop, confirm stopped, restore the binary and node.toml,"
        echo "            remove lock artifacts, start, and verify. Nothing was changed."
        exit 0
    fi
    take_lock

    # 3 and 4. Everything below depends on the node really being stopped.
    svc_stop || die "aborting rollback: a veltris-node process is still running for $DIR. Stop it, then re-run."

    # 5. Binary and configuration move together: node.toml is deny_unknown_fields,
    # so an older binary refuses a newer file. The live file may carry edits made
    # since the upgrade, so it is kept beside itself, never discarded.
    place_binary "$SAVED/veltris-node" "$(manifest_get "$SAVED" binary_sha256)"
    if [[ -f "$SAVED/node.toml" ]]; then
        if [[ -f "$DIR/node.toml" ]]; then
            base="$DIR/node.toml.$(date +%Y%m%d%H%M%S)"
            keep="$base.bak"; n=1
            while [[ -e "$keep" ]]; do keep="$base-$n.bak"; n=$((n + 1)); done
            cp -p -- "$DIR/node.toml" "$keep"
            echo "kept      $keep"
        fi
        install -o "$(stat -c %U -- "$DIR")" -g "$(stat -c %G -- "$DIR")" -m 0640 -- "$SAVED/node.toml" "$DIR/node.toml"
        echo "restored  $DIR/node.toml"
    fi

    # 6. Last, with the binary and its configuration in place and the node down.
    remove_lock_artifacts confirmed-stopped

    # 7. A rollback that leaves a dead node does not report success.
    svc_start || true
    if ! observe_enabled; then
        die "rolled back to $ID_VERSION, but health cannot be verified: observe_enabled is not true in the restored node.toml. Check it by hand: $VERIFY --dir $DIR"
    fi
    if wait_healthy; then
        echo "rolled back to $ID_VERSION and healthy."
        exit 0
    fi
    die "rolled back to $ID_VERSION, but the node is NOT healthy. Run: $VERIFY --dir $DIR --binary $BIN_PATH"
fi

# ---- upgrade ----------------------------------------------------------------

# Every question is asked while the old node is still up and nothing is at risk.
identity "$NEW_BINARY"
[[ $ID_RC -eq 0 ]] || die "the new binary does not run: $ID_TEXT"
[[ -n "$ID_NETWORK" && -n "$ID_GENESIS" ]] || die "the new binary did not name its network and genesis -- cannot confirm it is this network. Nothing was changed."
NEW_VERSION="$ID_VERSION"; NEW_NETWORK="$ID_NETWORK"; NEW_GENESIS="$ID_GENESIS"

[[ -x "$BIN_PATH" ]] || die "no installed binary at $BIN_PATH -- this is an install, not an upgrade. Use install-node.sh."
identity "$BIN_PATH"
[[ $ID_RC -eq 0 ]] || die "the installed binary does not run, so its network cannot be confirmed: $ID_TEXT"
[[ -n "$ID_NETWORK" && -n "$ID_GENESIS" ]] || die "the installed binary did not name its network and genesis. Nothing was changed."
OLD_VERSION="$ID_VERSION"; OLD_NETWORK="$ID_NETWORK"; OLD_GENESIS="$ID_GENESIS"

# A genesis change is a different network. Swapping the binary would not upgrade
# this node -- it would orphan it from its own chain.
if [[ "$OLD_GENESIS" != "$NEW_GENESIS" || "$OLD_NETWORK" != "$NEW_NETWORK" ]]; then
    die "the new binary serves a different genesis.
  installed: $OLD_NETWORK $OLD_GENESIS
  new:       $NEW_NETWORK $NEW_GENESIS
That is a different network, not an upgrade. Nothing was stopped."
fi

echo "upgrade   $OLD_VERSION -> $NEW_VERSION"
echo "  binary  $BIN_PATH"
echo "  from    $NEW_BINARY"
echo "  dir     $DIR"

if [[ "$OLD_VERSION" == "$NEW_VERSION" ]]; then
    echo "Already at $NEW_VERSION. Nothing to do."
    [[ "$(sha "$BIN_PATH")" != "$(sha "$NEW_BINARY")" ]] && \
        echo "note      the files differ but report the same version; nothing was replaced"
    exit 0
fi

[[ -f "$DIR/node.toml" ]] || die "no node.toml in $DIR"
observe_enabled || die "observe_enabled is not true in $DIR/node.toml, so the upgrade could not be verified. Enable the operator surface first. Nothing was changed."
refuse_shared_binary
ensure_backup_dirs

if [[ $DRY_RUN -eq 1 ]]; then
    echo "(--dry-run) would back up to $UNIT_BACKUPS/<stamp>, stop, confirm stopped,"
    echo "            replace the binary, start, and verify. Nothing was changed."
    exit 0
fi
take_lock

NEW_SHA="$(sha "$NEW_BINARY")"
OLD_SHA="$(sha "$BIN_PATH")"
BACKUP="$(new_backup_dir)"
install -o root -g root -m 0755 -- "$BIN_PATH" "$BACKUP/veltris-node"
CONFIG_SHA=""
if [[ -f "$DIR/node.toml" ]]; then
    install -o root -g root -m 0600 -- "$DIR/node.toml" "$BACKUP/node.toml"
    CONFIG_SHA="$(sha "$DIR/node.toml")"
fi
[[ "$(sha "$BACKUP/veltris-node")" == "$OLD_SHA" ]] || die "the backup of $BIN_PATH does not match -- nothing was stopped"
[[ -z "$CONFIG_SHA" || "$(sha "$BACKUP/node.toml")" == "$CONFIG_SHA" ]] || die "the backup of node.toml does not match -- nothing was stopped"
cat > "$BACKUP/MANIFEST" <<EOF
created=$(date -u +%Y-%m-%dT%H:%M:%SZ)
unit=$UNIT
dir=$DIR
binary_path=$BIN_PATH
binary_version=$OLD_VERSION
binary_network=$OLD_NETWORK
binary_genesis=$OLD_GENESIS
binary_sha256=$OLD_SHA
config_sha256=$CONFIG_SHA
replaced_by_version=$NEW_VERSION
replaced_by_sha256=$NEW_SHA
EOF
chmod 0600 "$BACKUP/MANIFEST"
echo "backup    $BACKUP"

svc_stop || die "could not stop the node. Nothing was changed (the backup is at $BACKUP)."
place_binary "$NEW_BINARY" "$NEW_SHA"
svc_start || true

if wait_healthy; then
    echo
    echo "Upgraded $OLD_VERSION -> $NEW_VERSION and verified healthy."
    echo "Backup kept at $BACKUP. Roll back with:"
    echo "  sudo $0 --rollback --unit $UNIT --dir $DIR"
    exit 0
fi

# The failure path, taken automatically rather than left to an operator reading
# a runbook at the worst possible moment. The configuration was never changed,
# so only the binary goes back -- and the lock files, because an older binary
# from before M3R would read the new one's lock file as contention.
echo "the node did not verify within ${READY_TIMEOUT}s. Rolling back to $OLD_VERSION." >&2
svc_stop || die "could not stop the failed upgrade. $BIN_PATH is $NEW_VERSION; the backup is at $BACKUP."
place_binary "$BACKUP/veltris-node" "$OLD_SHA"
remove_lock_artifacts confirmed-stopped
svc_start || true
if wait_healthy; then
    die "rolled back to $OLD_VERSION, which is healthy. The upgrade to $NEW_VERSION failed."
fi
die "rolled back to $OLD_VERSION and it is ALSO not healthy. This is not an upgrade problem. Run: $VERIFY --dir $DIR --binary $BIN_PATH"
