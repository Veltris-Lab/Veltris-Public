#!/usr/bin/env bash
# Deployment validation for a Veltris node on Linux (Phase 127 M3B, C-11).
#
# The Linux counterpart of scripts/validate-deployment.ps1, per
# docs/testnet/Linux-Validation-Design.md: the 24 Windows-parity scenarios, the
# Linux-specific ones, and -- with --upgrade-binary -- the M3.3 upgrade and
# rollback cycles. Each scenario is PASS or FAIL; a scenario that could not
# run is a FAIL. Everything goes to stdout, so `> report.txt` is the record.
# Timings are recorded, never asserted.
#
# Modes:
#   (default)          full run: 29 scenarios, plus 4 with --upgrade-binary.
#                      Needs root. L3 (reboot) is not in it -- see below.
#   --reboot-prepare   L3, phase 1: install a persistent instance and record
#                      the boot. Then reboot the host.
#   --after-reboot     L3, phase 2: prove the instance came back by itself.
#                      Reports 1 scenario. M3.2 = main run + this.
#   --cleanup          remove everything a kept (failed) run left behind.
#   --only-core        scenarios 1-11 and 13-17, as any user. PARTIAL RUN --
#                      NOT M3B EVIDENCE. Always exits 3, never 0.
#   --m13              M-13 (wallet encryption) deployment scenarios, ADR §19:
#                      an encrypted wallet under the shipped unit with an
#                      ImportCredential= host-key credential; restart; missing
#                      and wrong credential; both migrations; and, with
#                      --old-binary, upgrade and rollback across the change
#                      on a legacy directory. Needs root. Each scenario is
#                      PASS, FAIL or NOT RUN; exits 0 only if every one passed.
#   --m13-reboot-prepare / --m13-after-reboot
#                      the encrypted counterpart of L3: an encrypted wallet
#                      unlocked by its credential after a host reboot.
#
# Options:
#   --bin-dir DIR          default: target/release in this repository
#   --upgrade-binary PATH  a build reporting a different version, same genesis
#   --old-binary PATH      with --m13: a pre-wallet-encryption veltris-node
#                          (e.g. built from aeb6204, the last commit before M-13)
#   --keep-root            keep the scratch root even when everything passed
#
# Isolation: the run never touches this host's own veltris-node. It uses its
# own unit and user (veltris-vd), its own binary path and data directory under
# /var/lib/veltris-vd.XXXXXX, and ports 38444-38479. It records the host
# node's state first and fails the run if that state changed.
#
# Examples:
#   sudo scripts/validate-deployment.sh > m3b-report.txt
#   sudo scripts/validate-deployment.sh --upgrade-binary /root/veltris-node-0.1.38 > m3b-report.txt
#   sudo scripts/validate-deployment.sh --reboot-prepare >> m3b-report.txt; sudo reboot
#   sudo scripts/validate-deployment.sh --after-reboot >> m3b-report.txt
#   sudo scripts/validate-deployment.sh --m13 --old-binary /root/veltris-node-aeb6204 > m13-report.txt
#   sudo scripts/validate-deployment.sh --m13-reboot-prepare >> m13-report.txt; sudo reboot
#   sudo scripts/validate-deployment.sh --m13-after-reboot >> m13-report.txt
#   scripts/validate-deployment.sh --only-core

set -uo pipefail   # deliberately not -e: a failing check is recorded, not fatal

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$REPO/target/release"
UPGRADE_BINARY=""
OLD_BINARY=""
KEEP_ROOT=0
MODE="full"

VD_UNIT="veltris-vd"
VD_USER="veltris-vd"
VDR_UNIT="veltris-vdr"
VDR_USER="veltris-vdr"
VDR_ROOT="/var/lib/veltris-vdr.root"
BACKUPS_PARENT="/var/backups/veltris"
HOST_UNIT="veltris-node"

# Ports: core scenarios, the trace scenario, the deployed instance, the reboot
# instance, and two peer addresses nothing listens on.
CORE_P2P=38444; CORE_RELAY=38445; CORE_OBS=38446
TRACE_P2P=38474; TRACE_RELAY=38475; TRACE_PEER=38479
VD_P2P=38454; VD_RELAY=38455; VD_OBS=38456
VDR_P2P=38484; VDR_RELAY=38485; VDR_OBS=38486
PEER_A="127.0.0.1:38464"; PEER_B="127.0.0.1:38465"
HARNESS_PORTS="38444 38445 38446 38454 38455 38456 38464 38465 38474 38475 38479 38484 38485 38486"

# M-13: an encrypted instance, a legacy upgrade instance, an encrypted reboot
# instance. Each has its own unit, user and ports, and its own wallet credential
# name -- never the shipped `veltris-wallet-passphrase`, so nothing this harness
# stores in the credential store can be imported by this host's own node. The
# staged unit imports that scratch name *as* veltris-wallet-passphrase.
VDE_UNIT="veltris-vde"; VDE_USER="veltris-vde"; VDE_CRED="veltris-vde-wallet-passphrase"
VDU_UNIT="veltris-vdu"; VDU_USER="veltris-vdu"
VDER_UNIT="veltris-vder"; VDER_USER="veltris-vder"; VDER_CRED="veltris-vder-wallet-passphrase"
VDER_ROOT="/var/lib/veltris-vder.root"
CREDSTORE="/etc/credstore.encrypted"
SHIPPED_CRED="veltris-wallet-passphrase"
VDE_P2P=38494; VDE_RELAY=38495; VDE_OBS=38496
VDU_P2P=38504; VDU_RELAY=38505; VDU_OBS=38506
VDER_P2P=38514; VDER_RELAY=38515; VDER_OBS=38516
M13_PORTS="38494 38495 38496 38504 38505 38506 38514 38515 38516"
readonly VDE_UNIT VDE_USER VDE_CRED VDU_UNIT VDU_USER VDER_UNIT VDER_USER VDER_CRED VDER_ROOT CREDSTORE SHIPPED_CRED

usage() {
    awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "$0"
    exit "${1:-0}"
}

die() { echo "$*" >&2; exit 2; }

set_mode() {
    [[ "$MODE" == "full" ]] || die "choose one of --reboot-prepare, --after-reboot, --cleanup, --only-core, --m13, --m13-reboot-prepare, --m13-after-reboot"
    MODE="$1"
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --bin-dir|--upgrade-binary|--old-binary) [[ $# -ge 2 ]] || die "$1 needs a value" ;;
    esac
    case "$1" in
        --bin-dir)         BIN_DIR="$2"; shift 2 ;;
        --upgrade-binary)  UPGRADE_BINARY="$2"; shift 2 ;;
        --old-binary)      OLD_BINARY="$2"; shift 2 ;;
        --keep-root)       KEEP_ROOT=1; shift ;;
        --reboot-prepare)  set_mode reboot-prepare; shift ;;
        --after-reboot)    set_mode after-reboot; shift ;;
        --cleanup)         set_mode cleanup; shift ;;
        --only-core)       set_mode only-core; shift ;;
        --m13)             set_mode m13; shift ;;
        --m13-reboot-prepare) set_mode m13-reboot-prepare; shift ;;
        --m13-after-reboot)   set_mode m13-after-reboot; shift ;;
        -h|--help)         usage 0 ;;
        *) echo "unknown option: $1" >&2; usage 2 ;;
    esac
done

[[ -z "$UPGRADE_BINARY" || "$MODE" == "full" ]] || die "--upgrade-binary only applies to the full run"
[[ -z "$OLD_BINARY" || "$MODE" == "m13" ]] || die "--old-binary only applies to --m13"
[[ -z "$OLD_BINARY" || "$OLD_BINARY" == /* ]] || die "--old-binary must be absolute: $OLD_BINARY"
[[ -z "$OLD_BINARY" || -f "$OLD_BINARY" ]] || die "no such file: $OLD_BINARY"
[[ -z "$UPGRADE_BINARY" || "$UPGRADE_BINARY" == /* ]] || die "--upgrade-binary must be absolute: $UPGRADE_BINARY"
[[ -z "$UPGRADE_BINARY" || -f "$UPGRADE_BINARY" ]] || die "no such file: $UPGRADE_BINARY"
[[ -d "$BIN_DIR" ]] || die "no such directory: $BIN_DIR"
BIN_DIR="$(cd "$BIN_DIR" && pwd)"
NODE="$BIN_DIR/veltris-node"
OPS="$BIN_DIR/veltris-ops"
FAUCET="$BIN_DIR/veltris-faucet"
DEPLOY_SRC="$REPO/deploy/testnet"

if [[ "$MODE" != "only-core" ]]; then
    [[ $EUID -eq 0 ]] || die "this mode needs root: it installs a unit, creates a user and reads nftables. (--only-core runs as any user, and is not evidence.)"
fi

# --- results -----------------------------------------------------------------

PASSED=0
FAILED=0
NOT_RUN=0

# A scenario that could not run for a reason outside it (a missing optional
# input): reported and counted as NOT RUN -- never as PASS.
not_run() {  # not_run <name> <reason>
    NOT_RUN=$((NOT_RUN + 1))
    printf '  NOT RUN  %-55s %s\n' "$1" "$2"
}

# Run a scenario body in a subshell. Its LAST line of stdout is the detail;
# `fail` ends it. Anything it starts in the background it must clean up itself.
scenario() {  # scenario <name> <function>
    local name="$1" fn="$2" out rc t0 t1
    t0="$(date +%s%N)"
    out="$("$fn")"; rc=$?
    t1="$(date +%s%N)"
    local secs; secs="$(awk -v a="$t0" -v b="$t1" 'BEGIN { printf "%.1f", (b - a) / 1e9 }')"
    local detail="${out##*$'\n'}"
    if [[ $rc -eq 0 ]]; then
        PASSED=$((PASSED + 1))
        printf '  PASS  %-58s %s  [%ss]\n' "$name" "$detail" "$secs"
    else
        FAILED=$((FAILED + 1))
        printf '  FAIL  %-58s %s  [%ss]\n' "$name" "${detail:-(no detail; exit $rc)}" "$secs"
    fi
}

fail() { echo "$*"; exit 1; }

section() { echo; echo "$*"; }

# --- helpers -----------------------------------------------------------------

first_line() { head -n1 | tr -d '[:space:]'; }

# A top-level or [services] key; every key used this way is unique in node.toml.
set_field() {  # set_field <file> <key> <value>
    sed -i "s|^$2 = .*\$|$2 = $3|" "$1"
}

# A key inside one [section]; `enabled` is in both [mining] and [hardening],
# and a line-oriented rewrite would quietly change both.
set_section_field() {  # set_section_field <file> <section> <key> <value>
    local tmp; tmp="$(mktemp "$1.XXXXXX")"
    awk -v s="[$2]" -v k="$3" -v v="$4" '
        /^\[/ { in_s = ($0 == s) }
        in_s && $0 ~ ("^" k " = ") { $0 = k " = " v }
        { print }' "$1" > "$tmp" && cat "$tmp" > "$1"
    rm -f "$tmp"
}

set_ports() {  # set_ports <node.toml> <p2p> <relay> <observe>
    set_field "$1" p2p_port "$2"
    set_field "$1" relay_port "$3"
    set_field "$1" observe_port "$4"
}

new_node_dir() {  # new_node_dir <name> -> path
    local dir="$ROOT/core/$1"
    # Disposable validation nodes: plaintext, chosen explicitly (M-13 OPEN-2).
    "$NODE" init --dir "$dir" --wallet-encryption none >/dev/null 2>&1 || return 1
    set_ports "$dir/node.toml" "$CORE_P2P" "$CORE_RELAY" "$CORE_OBS"
    echo "$dir"
}

# Run the node to completion. Bounded by `timeout -s INT`, so a hang is a
# failure with a clean shutdown attempt rather than a harness that never ends.
# Sets RUN_RC, RUN_OUT, RUN_ERR (file paths).
run_node() {  # run_node <dir> [args...]
    local dir="$1"; shift
    RUN_OUT="$(mktemp -p "$ROOT" run.XXXXXX)"; RUN_ERR="$RUN_OUT.err"
    timeout -s INT -k 10 180 "$NODE" start --dir "$dir" "$@" > "$RUN_OUT" 2> "$RUN_ERR"
    RUN_RC=$?
}

height_of() {  # height_of <dir> [binary] [as-user] -- a STOPPED node
    local bin="${2:-$NODE}" out
    if [[ -n "${3:-}" ]]; then out="$(sudo -u "$3" "$bin" status --dir "$1" 2>&1)"
    else out="$("$bin" status --dir "$1" 2>&1)"; fi
    sed -n 's/^height[[:space:]]\+\([0-9]\+\)$/\1/p' <<< "$out" | head -n1
}

tip_of() {  # tip_of <dir> [binary] [as-user]
    local bin="${2:-$NODE}" out
    if [[ -n "${3:-}" ]]; then out="$(sudo -u "$3" "$bin" status --dir "$1" 2>&1)"
    else out="$("$bin" status --dir "$1" 2>&1)"; fi
    sed -n 's/^tip[[:space:]]\+\([0-9a-f]\{64\}\)$/\1/p' <<< "$out" | head -n1
}

http_code() { curl -s -o /dev/null -w '%{http_code}' --max-time 3 "$1" 2>/dev/null || echo 000; }
json_field() {  # json_field <json> <key> -- flat string or number field
    sed -n "s/.*\"$2\":\"\{0,1\}\([^\",}]*\)\"\{0,1\}[,}].*/\1/p" <<< "$1" | head -n1
}

# Polls five times a second. Slower polling lets a background miner run on
# for dozens of blocks, and proof-of-work difficulty rises to match -- which
# makes every later scenario that waits for a block slower for no reason.
wait_until() {  # wait_until <seconds> <command...>
    local deadline=$(( $(date +%s) + $1 )); shift
    while :; do
        "$@" && return 0
        (( $(date +%s) >= deadline )) && return 1
        sleep 0.2
    done
}

health_ok() { [[ "$(http_code "http://127.0.0.1:$1/health")" == "200" ]]; }

sha() { sha256sum -- "$1" 2>/dev/null | cut -d' ' -f1; }

free_locks() {  # free_locks <dir> -- every lock file in <dir> can be taken
    local f n=0
    while IFS= read -r f; do
        [[ -n "$f" ]] || continue
        flock -n "$f" true || { echo "held: $f"; return 1; }
        n=$((n + 1))
    done < <(find "$1" -xdev -type f \( -name wallet.vwlt.lock -o -name .lock -o -name .frozen-lock \))
    echo "$n"
}

# --- host state: recorded first, compared last --------------------------------

host_state() {
    local s=""
    s+="unit:$(systemctl show "$HOST_UNIT.service" -p LoadState,ActiveState,MainPID,UnitFileState --value 2>/dev/null | tr '\n' ' ')"
    s+=" unitfile:$(sha /etc/systemd/system/$HOST_UNIT.service)"
    s+=" binary:$(sha /usr/local/bin/veltris-node)"
    s+=" dir:$(stat -c '%U:%G:%a' /var/lib/veltris 2>/dev/null)"
    echo "$s"
}

header() {
    # Root without SUDO_UID (systemd-run) fails git's ownership check on this user-owned
    # repo, so trust it for these calls only; no optional locks, so root never rewrites
    # .git/index. If git still cannot read it, say so rather than report "modified" (F-B3-6).
    # A source snapshot has no git history at all: that is not an error, and
    # the run says so instead of failing.
    local g=(git --no-optional-locks -c safe.directory="$REPO" -C "$REPO") head="" commit
    if ! command -v git >/dev/null || [[ ! -e "$REPO/.git" ]]; then
        commit="unknown (no git metadata: a source snapshot)"
    else head="$("${g[@]}" rev-parse HEAD 2>/dev/null)"; fi
    if [[ -n "${commit:-}" ]]; then :
    elif [[ -z "$head" ]]; then commit="unknown (git cannot read $REPO)"
    elif "${g[@]}" diff --quiet HEAD 2>/dev/null; then commit="$head"
    else commit="$head (working tree modified)"
    fi
    echo "Veltris Linux deployment validation ($MODE)"
    echo "  date      $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "  host      $(hostname)"
    echo "  distro    $(. /etc/os-release 2>/dev/null && echo "$PRETTY_NAME")"
    echo "  kernel    $(uname -r)"
    echo "  systemd   $(systemctl --version 2>/dev/null | head -n1)"
    echo "  commit    $commit"
    echo "  binary    $NODE"
    echo "  version   $("$NODE" version 2>/dev/null | head -n1)  sha256 $(sha "$NODE")"
    [[ -n "$UPGRADE_BINARY" ]] && echo "  upgrade   $UPGRADE_BINARY  $("$UPGRADE_BINARY" version 2>/dev/null | head -n1)  sha256 $(sha "$UPGRADE_BINARY")"
    [[ -n "${ROOT:-}" ]] && echo "  scratch   $ROOT"
    echo "  user      $(id -un) (uid $EUID)"
}

partial_banner() {
    echo "=============================================================================="
    echo " PARTIAL RUN — not M3B evidence."
    echo " --only-core runs scenarios 1-11 and 13-17 only, as $(id -un). No systemd, no"
    echo " install, no firewall, no upgrade, no Linux-specific scenarios. This report"
    echo " cannot be counted toward M3.1 or M3.2, and the run exits 3 even if all passed."
    echo "=============================================================================="
}

# =============================================================================
# Core scenarios (1-11, 13-17): the node binary against scratch directories.
# =============================================================================

s_versions() {
    local n o f
    n="$("$NODE" version 2>/dev/null | first_line)"
    o="$("$OPS" version 2>/dev/null | first_line)"
    f="$("$FAUCET" version 2>/dev/null | first_line)"
    [[ "$n" =~ ^[0-9]+\.[0-9]+\.[0-9]+ ]] || fail "veltris-node version is '$n'"
    [[ "$n" == "$o" && "$n" == "$f" ]] || fail "the binaries disagree: node $n, ops $o, faucet $f"
    echo "all three report $n"
}

s_network() {
    local out; out="$("$NODE" version 2>&1)"
    grep -q 'veltris-private-testnet-1' <<< "$out" || fail "no network in: $out"
    grep -qE '^genesis [0-9a-f]{64}[[:space:]]*$' <<< "$out" || fail "no genesis hash in: $out"
    echo "version, network, and genesis in one answer"
}

bad_config() {  # bad_config <case> <key> <value> <expected word>
    local dir out
    dir="$(new_node_dir "bad-${1// /-}")" || fail "init failed"
    set_field "$dir/node.toml" "$2" "$3"
    grep -qxF "$2 = $3" "$dir/node.toml" || fail "fixture: could not set $2"
    if out="$("$NODE" check --dir "$dir" 2>&1)"; then fail "check accepted it: $(tail -n1 <<< "$out")"; fi
    grep -q -- "$4" <<< "$out" || fail "refused, but without naming '$4': $(tail -n1 <<< "$out")"
    run_node "$dir" --blocks 1
    [[ $RUN_RC -ne 0 ]] || fail "start accepted a configuration check refused"
    echo "check and start both refuse it"
}
s_bad_network() { bad_config "foreign network"   network      '"veltris-mainnet"'   network; }
s_bad_bind()    { bad_config "unusable bind"     bind_address '"not-an-address"'    bind_address; }
s_bad_level()   { bad_config "unknown log level" log_level    '"chatty"'            log_level; }
s_bad_peer()    { bad_config "unparseable peer"  peers        '["not a host:::"]'   peers; }
s_bad_tag()     { bad_config "oversized tag"     coinbase_tag '"012345678901234567890123456789"' coinbase_tag; }

s_port_collision() {
    local dir out
    dir="$(new_node_dir bad-port-collision)" || fail "init failed"
    set_field "$dir/node.toml" observe_enabled true
    set_field "$dir/node.toml" observe_port "$CORE_P2P"
    if out="$("$NODE" check --dir "$dir" 2>&1)"; then fail "a port collision was accepted"; fi
    grep -q observe_port <<< "$out" || fail "refused without naming it: $(tail -n1 <<< "$out")"
    echo "observe_port colliding with p2p_port is named"
}

s_valid() {
    local dir out
    dir="$(new_node_dir good)" || fail "init failed"
    out="$("$NODE" check --dir "$dir" 2>&1)" || fail "a default configuration was refused: $(tail -n1 <<< "$out")"
    grep -q warning <<< "$out" || fail "no advisory for a loopback node with no peers"
    echo "valid, and the advisories are still reported"
}

s_start_stop() {
    run_node "$LIVE" --mine --blocks 2
    [[ $RUN_RC -eq 0 ]] || fail "exit $RUN_RC: $(tail -n1 "$RUN_ERR")"
    grep -q listening "$RUN_OUT" || fail "no listener was reported"
    grep -q mined "$RUN_OUT" || fail "no block was mined"
    grep -q 'stopped cleanly' "$RUN_OUT" || fail "shutdown did not report clean"
    grep -q 'a worker still held the chain' "$RUN_OUT" && fail "a worker outlived shutdown"

    # Linux: the same through SIGTERM, which systemd and `kill` send, and the
    # lock must be free afterwards -- the M3R property, observed here.
    local out="$ROOT/sigterm.out" pid rc n
    "$NODE" start --dir "$LIVE" --no-mine > "$out" 2> "$out.err" & pid=$!
    wait_until 30 grep -q listening "$out" || { kill -KILL "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; fail "the background node never started listening"; }
    kill -TERM "$pid"
    wait "$pid"; rc=$?
    [[ $rc -eq 0 ]] || fail "SIGTERM: exit $rc"
    grep -q 'stopped cleanly' "$out" || fail "SIGTERM: shutdown did not report clean"
    n="$(free_locks "$LIVE")" || fail "SIGTERM: lock still held after exit: $n"
    echo "clean shutdown via --blocks and via SIGTERM; $n lock file(s) free afterwards"
}

s_observe() {
    local out="$ROOT/observe.out" pid status version metrics
    "$NODE" start --dir "$LIVE" --no-mine > "$out" 2> "$out.err" & pid=$!
    if ! wait_until 30 health_ok "$CORE_OBS"; then
        kill -INT "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
        fail "/health never answered within 30s"
    fi
    status="$(curl -s --max-time 5 "http://127.0.0.1:$CORE_OBS/status")"
    metrics="$(curl -s --max-time 5 "http://127.0.0.1:$CORE_OBS/metrics")"
    kill -INT "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
    version="$("$NODE" version | first_line)"
    [[ "$(json_field "$status" version)" == "$version" ]] || fail "the surface reports $(json_field "$status" version), the binary is $version"
    grep -q 'veltris_build_info{version="' <<< "$metrics" || fail "no build_info in /metrics"
    grep -q 'veltris_chain_height' <<< "$metrics" || fail "no height in /metrics"
    echo "health, status, and metrics all agree the build is $version"
}

s_index_rebuild() {
    local before after
    [[ -f "$LIVE/explorer.vexi" ]] || fail "there is no index to lose at $LIVE/explorer.vexi"
    before="$(height_of "$LIVE")"
    [[ -n "$before" ]] || fail "could not read a height"
    rm -f "$LIVE/explorer.vexi"
    after="$(height_of "$LIVE")"
    [[ "$after" == "$before" ]] || fail "height changed while rebuilding: $before -> $after"
    [[ -f "$LIVE/explorer.vexi" ]] || fail "the index was not rebuilt"
    echo "index deleted and rebuilt at height $after, chain untouched"
}

s_kill() {
    local out="$ROOT/kill.out" pid h after
    "$NODE" start --dir "$LIVE" --mine > "$out" 2> "$out.err" & pid=$!
    wait_until 30 grep -q mined "$out" || { kill -KILL "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; fail "the node never mined"; }
    kill -KILL "$pid"; wait "$pid" 2>/dev/null
    h="$(height_of "$LIVE")"
    [[ -n "$h" ]] || fail "status could not open the directory after SIGKILL"
    run_node "$LIVE" --mine --blocks 1
    [[ $RUN_RC -eq 0 ]] || fail "the node would not reopen after SIGKILL: $(tail -n1 "$RUN_ERR")"
    after="$(height_of "$LIVE")"
    (( after > h )) || fail "it reopened but could not extend: $h -> $after"
    echo "SIGKILL at $h, reopened and extended to $after"
}

s_log_level() {
    local cfg="$LIVE/node.toml" level
    declare -A seen
    for level in error warn info debug; do
        set_field "$cfg" log_level "\"$level\""
        run_node "$LIVE" --mine --blocks 1
        [[ $RUN_RC -eq 0 ]] || { set_field "$cfg" log_level '"info"'; fail "the node failed at log_level = $level"; }
        seen[$level]="$(grep -c '[^[:space:]]' "$RUN_OUT")"
    done
    set_field "$cfg" log_level '"info"'
    [[ "${seen[error]}" -eq 0 ]] || fail "log_level = error still wrote ${seen[error]} lines"
    [[ "${seen[warn]}" -eq 0 ]] || fail "log_level = warn wrote ${seen[warn]} lines to stdout"
    (( seen[info] > seen[warn] )) || fail "info is not louder than warn"
    echo "error ${seen[error]}, warn ${seen[warn]}, info ${seen[info]}, debug ${seen[debug]} lines"
}

# The trace is rate-limited to one line per TRACE_EVERY_SECS (1 s), so a run
# bounded by a block count proves nothing: a release build mines four blocks
# on a fresh chain in well under a second. Both runs are bounded by time
# instead -- the debug run until the trace appears, the info run for several
# trace intervals, so its silence is a real negative.
s_debug_trace() {
    local dir cfg out pid traces
    dir="$(new_node_dir trace)" || fail "init failed"
    cfg="$dir/node.toml"
    set_field "$cfg" p2p_port "$TRACE_P2P"
    set_field "$cfg" relay_port "$TRACE_RELAY"
    set_field "$cfg" peers "[\"127.0.0.1:$TRACE_PEER\"]"

    set_field "$cfg" log_level '"debug"'
    out="$ROOT/trace-debug.out"
    "$NODE" start --dir "$dir" > "$out" 2> "$out.err" & pid=$!
    wait_until 15 grep -q 'debug   round' "$out"; local seen=$?
    kill -INT "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
    [[ $seen -eq 0 ]] || fail "no round trace at log_level = debug within 15s"
    traces="$(grep -c 'debug   round' "$out")"

    set_field "$cfg" log_level '"info"'
    out="$ROOT/trace-info.out"
    "$NODE" start --dir "$dir" > "$out" 2> "$out.err" & pid=$!
    sleep 4
    kill -INT "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
    grep -q 'listening' "$out" || fail "the info run never started"
    grep -q 'debug   round' "$out" && fail "the round trace leaked into log_level = info"
    echo "$traces trace line(s) at debug, none in 4s at info"
}

s_stderr() {
    local cfg="$LIVE/node.toml"
    set_field "$cfg" log_level '"warn"'
    run_node "$LIVE" --mine --blocks 1
    set_field "$cfg" log_level '"info"'
    grep -q warning "$RUN_ERR" || fail "no advisory reached stderr"
    grep -q warning "$RUN_OUT" && fail "an advisory reached stdout as well"
    echo "advisories on stderr only"
}

run_core() {
    section "build identity"
    scenario "every binary reports a version" s_versions
    scenario "the node names its network alongside its version" s_network

    section "configuration errors"
    scenario "refused by name: foreign network" s_bad_network
    scenario "refused by name: unusable bind" s_bad_bind
    scenario "refused by name: unknown log level" s_bad_level
    scenario "refused by name: unparseable peer" s_bad_peer
    scenario "refused by name: oversized tag" s_bad_tag
    scenario "refused by name: two listeners on one port" s_port_collision
    scenario "a valid configuration is accepted with its advisories" s_valid

    LIVE="$(new_node_dir live)" || LIVE="$ROOT/core/live-init-failed"
    set_field "$LIVE/node.toml" observe_enabled true 2>/dev/null

    section "startup and shutdown"
    scenario "starts, mines, and stops cleanly (incl. SIGTERM)" s_start_stop
    scenario "the operator surface answers while it runs" s_observe

    section "recovery"
    scenario "a lost explorer index is rebuilt" s_index_rebuild
    scenario "an abrupt kill (SIGKILL) leaves a recoverable directory" s_kill

    section "logging"
    scenario "log_level changes what a running node writes" s_log_level
    scenario "debug adds the per-round trace, and info does not" s_debug_trace
    scenario "warnings go to stderr, not stdout" s_stderr
}

# =============================================================================
# Deployment scenarios: the real scripts, a real unit, a real service user.
# =============================================================================

VD_DIR=""; VD_BIN=""; STAGE=""; VD_BACKUPS=""
CREATED_BACKUPS_PARENT=0

vd_prop() { systemctl show "$VD_UNIT.service" -p "$1" --value 2>/dev/null; }
vd_journal_since() { journalctl -u "$VD_UNIT.service" --since "@$1" -o cat 2>/dev/null; }
# Reads all of it rather than `grep -q`: under pipefail, grep leaving at the
# first match can kill journalctl with SIGPIPE and turn a match into a failure.
vd_journal_has() { vd_journal_since "$1" | grep -- "$2" >/dev/null; }
vd_status() { curl -s --max-time 3 "http://127.0.0.1:$VD_OBS/status"; }
vd_height() { json_field "$(vd_status)" height; }
vd_healthy() {
    local out
    out="$("$STAGE/linux/verify-deployment.sh" --dir "$VD_DIR" --binary "$VD_BIN" 2>&1)" || return 1
    grep -qE '^[[:space:]]*PASS[[:space:]]+liveness' <<< "$out" && grep -qE '^[[:space:]]*PASS[[:space:]]+running version' <<< "$out"
}
backup_count() { find "$VD_BACKUPS" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | wc -l; }

# One install-node.sh run against the deployed directory. The profile puts
# the default 2844x ports back every time, so the harness ports are restored
# after -- having first kept the file exactly as the installer wrote it.
vd_install() {  # vd_install <snapshot file> [--peers X]
    local snap="$1"; shift
    "$STAGE/linux/install-node.sh" --binary "$NODE" --install-path "$VD_BIN" \
        --user "$VD_USER" --dir "$VD_DIR" --profile community --wallet-encryption none "$@" > "$snap.log" 2>&1 || return 1
    cp "$VD_DIR/node.toml" "$snap"
    set_ports "$VD_DIR/node.toml" "$VD_P2P" "$VD_RELAY" "$VD_OBS"
}

svc() { "$STAGE/linux/service-node.sh" "$1" --unit "$VD_UNIT" --dir "$VD_DIR" --user "$VD_USER" --binary "$VD_BIN"; }
upg() { "$STAGE/linux/upgrade-node.sh" --unit "$VD_UNIT" --dir "$VD_DIR" "$@"; }

s_install_idempotent() {
    local peers=("$PEER_A" "$PEER_A" "$PEER_B" "$PEER_A") i baks names a b
    for i in 0 1 2 3; do
        vd_install "$ROOT/install-$i.toml" --peers "${peers[$i]}" || fail "run $i failed: $(tail -n1 "$ROOT/install-$i.toml.log")"
    done
    cmp -s "$ROOT/install-0.toml" "$ROOT/install-1.toml" || fail "node.toml changed when the same install was repeated"
    baks="$(find "$VD_DIR" -maxdepth 1 -name 'node.toml.*.bak' | wc -l)"
    names="$(find "$VD_DIR" -maxdepth 1 -name 'node.toml.*.bak' -printf '%f\n' | sort -u | wc -l)"
    [[ "$baks" -eq 3 ]] || fail "expected 3 backups after 4 back-to-back runs, found $baks -- a backup was overwritten"
    [[ "$names" -eq 3 ]] || fail "backup names are not distinct"
    a="$(grep -l -F "$PEER_A" "$VD_DIR"/node.toml.*.bak | wc -l)"
    b="$(grep -l -F "$PEER_B" "$VD_DIR"/node.toml.*.bak | wc -l)"
    [[ "$a" -eq 2 ]] || fail "expected 2 backups holding the original peer, found $a"
    [[ "$b" -eq 1 ]] || fail "expected 1 backup holding the changed peer, found $b"
    grep -q -F "$PEER_A" "$VD_DIR/node.toml" || fail "live node.toml is not the last configuration installed"
    echo "4 back-to-back runs, 3 distinct backups, both prior configurations readable"
}

s_install_preserves() {
    local addr_b addr_a w_b w_a h_b h_a out
    addr_b="$(sudo -u "$VD_USER" "$VD_BIN" address --dir "$VD_DIR" 2>&1 | tr -d '[:space:]')"
    w_b="$(sha "$VD_DIR/wallet.vwlt")"
    out="$(sudo -u "$VD_USER" timeout -s INT 180 "$VD_BIN" start --dir "$VD_DIR" --mine --blocks 2 2>&1)" || fail "could not mine: $(tail -n1 <<< "$out")"
    h_b="$(height_of "$VD_DIR" "$VD_BIN" "$VD_USER")"
    vd_install "$ROOT/install-4.toml" || fail "re-install failed: $(tail -n1 "$ROOT/install-4.toml.log")"
    addr_a="$(sudo -u "$VD_USER" "$VD_BIN" address --dir "$VD_DIR" 2>&1 | tr -d '[:space:]')"
    w_a="$(sha "$VD_DIR/wallet.vwlt")"
    h_a="$(height_of "$VD_DIR" "$VD_BIN" "$VD_USER")"
    [[ -n "$addr_b" && "$addr_a" == "$addr_b" ]] || fail "the payout address changed"
    [[ "$w_a" == "$w_b" ]] || fail "wallet.vwlt was rewritten"
    [[ -n "$h_b" && "$h_a" == "$h_b" ]] || fail "height changed: $h_b -> $h_a"
    [[ "$(stat -c '%U %a' "$VD_DIR")" == "$VD_USER 700" ]] || fail "data directory is $(stat -c '%U %a' "$VD_DIR"), expected $VD_USER 700"
    [[ "$(stat -c '%U %a' "$VD_DIR/wallet.vwlt")" == "$VD_USER 600" ]] || fail "wallet is $(stat -c '%U %a' "$VD_DIR/wallet.vwlt"), expected $VD_USER 600"
    echo "wallet, chain, ownership and modes untouched across a re-install at height $h_a"
}

s_service_idempotent() {
    local out i
    out="$(svc install 2>&1)" || fail "install 1 failed: $(tail -n1 <<< "$out")"
    grep -q '^installed unit' <<< "$out" || fail "install 1 did not report installed: $(head -n1 <<< "$out")"
    out="$(svc install 2>&1)" || fail "install 2 failed: $(tail -n1 <<< "$out")"
    grep -q '^unchanged unit' <<< "$out" || fail "install 2 did not report unchanged: $(head -n1 <<< "$out")"
    [[ "$(systemctl list-unit-files "$VD_UNIT.service" --no-legend 2>/dev/null | wc -l)" -eq 1 ]] || fail "expected 1 unit file"
    [[ "$(vd_prop UnitFileState)" == "enabled" ]] || fail "unit is $(vd_prop UnitFileState), expected enabled"
    [[ "$(vd_prop ActiveState)" != "active" ]] || fail "install started the unit"
    out="$(svc stop 2>&1)" || fail "stopping an idle unit failed: $(tail -n1 <<< "$out")"
    for i in 1 2; do
        out="$(svc uninstall 2>&1)" || fail "uninstall $i failed: $(tail -n1 <<< "$out")"
    done
    grep -q 'not installed' <<< "$out" || fail "the second uninstall did not report not installed"
    [[ "$(vd_prop LoadState)" == "not-found" ]] || fail "the unit survived uninstall ($(vd_prop LoadState))"
    [[ -f "$VD_DIR/wallet.vwlt" ]] || fail "uninstall deleted the wallet"
    [[ -d "$VD_DIR/chain" ]] || fail "uninstall deleted the chain"
    echo "2 installs -> 1 unit (unchanged on re-run); 2 uninstalls -> none; data directory intact"
}

# Not a scenario: the running unit the rest depend on. Mining stays off; only
# the restart scenario turns it on, briefly, so difficulty stays low.
vd_bring_up() {
    svc install >/dev/null 2>&1 || { echo "service install failed"; return 1; }
    svc start >/dev/null 2>&1 || { echo "service start failed: $(journalctl -u "$VD_UNIT" -n 3 -o cat 2>/dev/null | tr '\n' ' ')"; return 1; }
    wait_until 60 vd_healthy || { echo "never became healthy"; return 1; }
}

s_restart_systemd() {
    local h tip since
    svc stop >/dev/null 2>&1 || fail "service-node.sh stop did not confirm stopped"
    h="$(height_of "$VD_DIR" "$VD_BIN" "$VD_USER")"; tip="$(tip_of "$VD_DIR" "$VD_BIN" "$VD_USER")"
    [[ -n "$h" && -n "$tip" ]] || fail "could not read height and tip from the stopped node"
    set_section_field "$VD_DIR/node.toml" mining enabled true
    since="$(date +%s)"; sleep 1
    # From here every outcome is recorded rather than returned, so mining is
    # turned back off whatever happens: in run 1 a failure here left it on for
    # every later scenario.
    local problem=""
    svc start >/dev/null 2>&1 || problem="service-node.sh start failed"
    [[ -n "$problem" ]] || wait_until 60 vd_healthy || problem="not healthy after restart"
    # Polled, not read once: /health can answer before journald has written the
    # banner the node printed a moment earlier (F-B3-2, confirmed from the journal).
    [[ -n "$problem" ]] || wait_until 15 vd_journal_has "$since" "^chain     height $h tip $tip" \
        || problem="the journal does not show it resuming at height $h"
    [[ -n "$problem" ]] || wait_until 60 bash -c "[[ \$(curl -s --max-time 3 http://127.0.0.1:$VD_OBS/status | sed -n 's/.*\"height\":\([0-9]*\).*/\1/p') -gt $h ]]" \
        || problem="height did not advance past $h"
    local advanced; advanced="$(vd_height)"
    # Mining back off, so later scenarios see a chain that stays put.
    svc stop >/dev/null 2>&1 || fail "${problem:+$problem; }could not stop to turn mining off"
    set_section_field "$VD_DIR/node.toml" mining enabled false
    svc start >/dev/null 2>&1 || fail "${problem:+$problem; }could not restart with mining off"
    wait_until 60 vd_healthy || fail "${problem:+$problem; }not healthy with mining off"
    [[ -z "$problem" ]] || fail "$problem"
    echo "stopped at $h, restarted by systemd, resumed at $h and advanced to $advanced"
}

s_runs_as_user() {
    local pid user uid
    pid="$(vd_prop MainPID)"
    [[ -n "$pid" && "$pid" != "0" ]] || fail "the unit has no main process"
    user="$(ps -o user= -p "$pid" | tr -d ' ')"; uid="$(ps -o uid= -p "$pid" | tr -d ' ')"
    [[ "$user" == "$VD_USER" ]] || fail "main process $pid runs as $user"
    [[ "$uid" != "0" ]] || fail "main process $pid runs as root"
    echo "main process $pid runs as $user (uid $uid)"
}

s_modes() {
    local d w
    d="$(stat -c '%U:%G %a' "$VD_DIR")"; w="$(stat -c '%U:%G %a' "$VD_DIR/wallet.vwlt")"
    [[ "$d" == "$VD_USER:$VD_USER 700" ]] || fail "data directory is $d"
    [[ "$w" == "$VD_USER:$VD_USER 600" ]] || fail "wallet is $w"
    echo "directory $d, wallet $w"
}

s_journal_logrotate() {
    local out
    journalctl -u "$VD_UNIT.service" -t veltris-node -o cat 2>/dev/null | grep -- '^listening' >/dev/null || fail "no 'listening' line from identifier veltris-node in the journal"
    # Parsed as an operator installs it: root-owned, 0644. logrotate running as
    # root ignores a group-writable file, and a checkout made under umask 002 has
    # this one at 0664 (F-B3-3) -- the file is fine, the working-tree mode is not.
    install -o root -g root -m 0644 "$STAGE/linux/veltris-node.logrotate" "$ROOT/veltris-node.logrotate" \
        || fail "could not install a root-owned copy of the logrotate file"
    out="$(logrotate -d "$ROOT/veltris-node.logrotate" 2>&1)" || fail "logrotate -d exited non-zero: $(tail -n1 <<< "$out")"
    grep -qiE '(^|[^a-z])error' <<< "$out" && fail "logrotate -d reported: $(grep -iE '(^|[^a-z])error' <<< "$out" | head -n1)"
    grep -q '^Handling 1 logs' <<< "$out" || fail "logrotate -d did not take up the file: $(grep -m1 -i '^Handling' <<< "$out")"
    echo "node output in the journal under veltris-node; shipped logrotate file parses cleanly"
}

s_clean_stop_lock() {
    local out since n
    since="$(date +%s)"; sleep 1
    out="$(svc stop 2>&1)" || fail "stop did not confirm: $(tail -n1 <<< "$out")"
    grep -q '^confirmed' <<< "$out" || fail "stop printed no confirmation"
    vd_journal_has "$since" 'stopped cleanly' || fail "no 'stopped cleanly' in the journal"
    n="$(free_locks "$VD_DIR")" || fail "a lock is still held after a clean stop: $n"
    since="$(date +%s)"; sleep 1
    svc start >/dev/null 2>&1 || fail "restart after a clean stop failed"
    wait_until 60 vd_healthy || fail "not healthy after restart"
    vd_journal_has "$since" LockContention && fail "LockContention on restart"
    echo "clean stop confirmed, $n lock file(s) free, restart healthy with no contention"
}

s_firewall_audit() {
    local fw="$STAGE/linux/firewall-node.sh" before after a b
    before="$(nft list ruleset 2>/dev/null | sha256sum)"
    a="$("$fw" audit 2>&1)" || fail "audit exited non-zero: $(tail -n1 <<< "$a")"
    b="$("$fw" audit 2>&1)" || fail "second audit exited non-zero"
    after="$(nft list ruleset 2>/dev/null | sha256sum)"
    [[ "$a" == "$b" ]] || fail "two audits disagreed, so one of them changed something"
    [[ "$before" == "$after" ]] || fail "the ruleset changed during the audit"
    grep -q 28446 <<< "$a" || fail "the audit does not mention the operator surface port"
    echo "identical across two runs, ruleset unchanged, and it reports on 28446"
}

s_upgrade_same() {
    local pid before out
    pid="$(vd_prop MainPID)"; before="$(backup_count)"
    out="$(upg --new-binary "$NODE" 2>&1)" || fail "exited non-zero: $(tail -n1 <<< "$out")"
    grep -q 'Nothing to do' <<< "$out" || fail "it did not recognise the same version: $(tail -n1 <<< "$out")"
    [[ "$(backup_count)" -eq "$before" ]] || fail "a no-op upgrade created a backup directory"
    [[ "$(vd_prop MainPID)" == "$pid" && "$(vd_prop ActiveState)" == "active" ]] || fail "the node was restarted"
    echo "recognised as a no-op; no backup, no stop, same main pid $pid"
}

s_genesis_refused() {
    local fake="$ROOT/fake-node" pid before sha_b out
    printf '#!/bin/sh\necho 9.9.9\necho network veltris-other-network\necho genesis 0000000000000000000000000000000000000000000000000000000000000000\n' > "$fake"
    chmod 0755 "$fake"
    pid="$(vd_prop MainPID)"; before="$(backup_count)"; sha_b="$(sha "$VD_BIN")"
    if out="$(upg --new-binary "$fake" 2>&1)"; then fail "a different genesis was accepted"; fi
    grep -q 'different genesis' <<< "$out" || fail "refused for the wrong reason: $(tail -n1 <<< "$out")"
    [[ "$(vd_prop ActiveState)" == "active" && "$(vd_prop MainPID)" == "$pid" ]] || fail "the node was stopped or restarted"
    [[ "$(sha "$VD_BIN")" == "$sha_b" ]] || fail "the installed binary was replaced anyway"
    [[ "$(backup_count)" -eq "$before" ]] || fail "a backup was taken for a refused upgrade"
    echo "refused by genesis; unit still running as pid $pid, binary untouched, no backup"
}

# The fixture a real upgrade would have left: binary, a node.toml from before
# the operator's edit, and a MANIFEST that matches both.
make_backup_fixture() {  # make_backup_fixture <stamp> <tag>
    local slot="$VD_BACKUPS/$1"
    [[ -d "$BACKUPS_PARENT" ]] || { install -d -o root -g root -m 0700 "$BACKUPS_PARENT"; CREATED_BACKUPS_PARENT=1; }
    install -d -o root -g root -m 0700 "$VD_BACKUPS" "$slot"
    install -o root -g root -m 0755 "$VD_BIN" "$slot/veltris-node"
    sed "s|^coinbase_tag = .*|coinbase_tag = \"$2\"|" "$VD_DIR/node.toml" > "$slot/node.toml"
    chmod 0600 "$slot/node.toml"
    printf 'binary_sha256=%s\nconfig_sha256=%s\n' "$(sha "$slot/veltris-node")" "$(sha "$slot/node.toml")" > "$slot/MANIFEST"
    chmod 0600 "$slot/MANIFEST"
}

s_rollback_keeps_edits() {
    local w_b h_b out kept
    make_backup_fixture 19700101T000000.000000000Z "before-edit/1" || fail "could not build the backup fixture"
    set_field "$VD_DIR/node.toml" coinbase_tag '"operator-edit/1"'
    w_b="$(sha "$VD_DIR/wallet.vwlt")"; h_b="$(vd_height)"
    out="$(upg --rollback 2>&1)" || fail "rollback exited non-zero: $(tail -n1 <<< "$out")"
    grep -q 'healthy' <<< "$out" || fail "rollback did not report healthy"
    grep -q 'before-edit/1' "$VD_DIR/node.toml" || fail "the backed-up node.toml was not restored"
    kept="$(grep -l 'operator-edit/1' "$VD_DIR"/node.toml.*.bak 2>/dev/null | wc -l)"
    [[ "$kept" -ge 1 ]] || fail "the operator's edit was discarded, not kept as a .bak"
    [[ "$(sha "$VD_BIN")" == "$(sha "$VD_BACKUPS/19700101T000000.000000000Z/veltris-node")" ]] || fail "the binary was not restored with the configuration"
    [[ "$(sha "$VD_DIR/wallet.vwlt")" == "$w_b" ]] || fail "rollback rewrote the wallet"
    (( $(vd_height) >= h_b )) || fail "the chain went backwards: $h_b -> $(vd_height)"
    echo "binary and node.toml restored together, operator edit kept as .bak, wallet untouched, healthy"
}

s_restart_limit() {
    local restarts burst since problem="" later
    burst="$(vd_prop StartLimitBurst)"
    svc stop >/dev/null 2>&1 || fail "could not stop before breaking the config"
    # Start from an empty budget. The start limit counts every start in its
    # window, and in run 1 the starts of earlier scenarios let it trip at
    # restart 6 instead of 10 (F-B3-5). reset-failed flushes that counter.
    systemctl reset-failed "$VD_UNIT.service" 2>/dev/null
    set_field "$VD_DIR/node.toml" log_level '"chatty"'
    since="$(date +%s)"; sleep 1
    systemctl start "$VD_UNIT.service" 2>/dev/null
    # systemd 257 reports Result=exit-code, not start-limit-hit, when the limit
    # refuses an automatic restart; the refusal itself is in the journal
    # (confirmed from run 1). Either signal is accepted, with the unit failed.
    limit_hit() {
        [[ "$(vd_prop ActiveState)" == failed ]] || return 1
        [[ "$(vd_prop Result)" == start-limit-hit ]] && return 0
        vd_journal_has "$since" 'Start request repeated too quickly'
    }
    wait_until 180 limit_hit || problem="never hit the start limit (now $(vd_prop ActiveState)/$(vd_prop Result), $(vd_prop NRestarts) restarts)"
    if [[ -z "$problem" ]]; then
        restarts="$(vd_prop NRestarts)"
        sleep 10
        later="$(vd_prop NRestarts)"
        [[ "$(vd_prop ActiveState)" == failed && "$later" == "$restarts" ]] \
            || problem="it did not stay down: $(vd_prop ActiveState), restarts $restarts -> $later"
        [[ -n "$problem" || "$restarts" == "$burst" ]] \
            || problem="the limit tripped after $restarts restarts, expected StartLimitBurst=$burst"
    fi
    # Restored whatever happened above, so a failure here cannot leave the
    # unit broken for M3.3.
    set_field "$VD_DIR/node.toml" log_level '"info"'
    systemctl reset-failed "$VD_UNIT.service"
    svc start >/dev/null 2>&1 || fail "${problem:+$problem; }could not start after restoring the config"
    wait_until 60 vd_healthy || fail "${problem:+$problem; }not healthy after restoring the config"
    [[ -z "$problem" ]] || fail "$problem"
    echo "bad config: $restarts restarts, then the start limit (burst $burst) kept it down; healthy once fixed"
}

# --- M3.3 --------------------------------------------------------------------

m33_upgrade() {  # m33_upgrade <n>
    local out v
    out="$(upg --new-binary "$UPGRADE_BINARY" 2>&1)" || fail "upgrade $1 exited non-zero: $(tail -n2 <<< "$out" | tr '\n' ' ')"
    grep -q 'verified healthy' <<< "$out" || fail "upgrade $1 did not verify"
    v="$(json_field "$(vd_status)" version)"
    [[ "$v" == "$NEW_V" ]] || fail "the running node reports $v, expected $NEW_V"
    echo "$OLD_V -> $NEW_V, the running node reports $v; backup $(sed -n 's/^backup *//p' <<< "$out")"
}

m33_rollback() {  # m33_rollback <n>
    local out v
    out="$(upg --rollback 2>&1)" || fail "rollback $1 exited non-zero: $(tail -n2 <<< "$out" | tr '\n' ' ')"
    v="$(json_field "$(vd_status)" version)"
    [[ "$v" == "$OLD_V" ]] || fail "the running node reports $v, expected $OLD_V"
    echo "$NEW_V -> $OLD_V, the running node reports $v"
}

s_m33_u1() { m33_upgrade 1; }
s_m33_r1() { m33_rollback 1; }
s_m33_u2() { m33_upgrade 2; }

# The deny_unknown_fields hazard: a field the backed-up configuration does not
# have. Restoring the binary alone would leave a node that refuses to start,
# naming the field; restoring both together is what makes rollback work.
s_m33_r2_hazard() {
    local latest saved out v
    latest="$(find "$VD_BACKUPS" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' | sort | tail -n1)"
    saved="$VD_BACKUPS/$latest"
    sed -i '/^\[services\]/a m3_hazard_probe = true' "$VD_DIR/node.toml"
    grep -q '^m3_hazard_probe = true' "$VD_DIR/node.toml" || fail "fixture: could not add the probe field"
    # The backup directory is root-only (0700), so the service user cannot run
    # the saved binary from there. A copy it can reach is the same binary.
    install -d -m 0755 "$ROOT/hazard-bin"
    install -m 0755 "$saved/veltris-node" "$ROOT/hazard-bin/veltris-node"
    [[ "$(sha "$ROOT/hazard-bin/veltris-node")" == "$(sha "$saved/veltris-node")" ]] || fail "fixture: the copy of the saved binary does not match"
    if out="$(sudo -u "$VD_USER" "$ROOT/hazard-bin/veltris-node" check --dir "$VD_DIR" 2>&1)"; then
        fail "negative control: the older binary accepted the newer node.toml"
    fi
    grep -q 'm3_hazard_probe' <<< "$out" || fail "negative control refused without naming the field"
    out="$(upg --rollback 2>&1)" || fail "rollback 2 exited non-zero: $(tail -n2 <<< "$out" | tr '\n' ' ')"
    grep -q 'm3_hazard_probe' "$VD_DIR/node.toml" && fail "node.toml was not restored with the binary"
    grep -lq 'm3_hazard_probe' "$VD_DIR"/node.toml.*.bak || fail "the probe configuration was not kept as a .bak"
    v="$(json_field "$(vd_status)" version)"
    [[ "$v" == "$OLD_V" ]] || fail "the running node reports $v, expected $OLD_V"
    echo "binary alone would refuse (names m3_hazard_probe); rollback restored both, running $v"
}

# =============================================================================
# M-13: wallet encryption under the shipped unit (ADR §19, deployment).
# =============================================================================
#
# Synthetic passphrases only, generated per run into root-only files under the
# scratch root and passed on stdin; never on a command line, in the
# environment, in node.toml, or in this report. Every path this section writes
# is under the scratch root, the M-13 reboot root, or is the scratch credential
# file $CREDSTORE/<scratch name> -- checked before each write.

VDE_DIR=""; VDE_BIN=""; VDU_DIR=""; VDU_BIN=""; M13_STAGE=""
VDE_SECRET=""; VDE_WRONG=""

# Refuse anything that is not one of this harness's own paths or names.
m13_scratch_path() {  # m13_scratch_path <path>
    case "$1" in
        /var/lib/veltris|/var/lib/veltris/*) return 1 ;;
        /var/lib/veltris-vd.??????/*|"$VDER_ROOT"/*) return 0 ;;
        *) return 1 ;;
    esac
}
m13_scratch_cred() {  # m13_scratch_cred <name>
    [[ "$1" != "$SHIPPED_CRED" ]] && [[ "$1" == "$VDE_CRED" || "$1" == "$VDER_CRED" ]]
}

# The one file a scratch credential <name> may be: fails closed on anything else
# (an unexpected store, an empty or foreign name).
m13_cred_file() {  # m13_cred_file <name> -> path
    [[ "${CREDSTORE:-}" == "/etc/credstore.encrypted" ]] || return 1
    m13_scratch_cred "${1:-}" || return 1
    echo "/etc/credstore.encrypted/$1"
}

# The live service, observed only through systemd's metadata for its unit --
# never its data directory. For the M-13 modes.
m13_host_state() {
    systemctl show "$HOST_UNIT.service" \
        -p LoadState,ActiveState,SubState,MainPID,UnitFileState,ExecMainStartTimestampMonotonic,NRestarts \
        --value 2>/dev/null | tr '\n' ' '
}

# Remove one of this harness's own units: disabled and stopped through systemd,
# the unit file deleted, never through service-node.sh -- its stop scans every
# running veltris-node and resolves each one's --dir, the live node's included.
m13_remove_unit() {  # m13_remove_unit <unit>
    case "${1:-}" in
        "$VDE_UNIT"|"$VDU_UNIT"|"$VDER_UNIT") ;;
        *) echo "refusing to remove unit '${1:-}': not an M-13 scratch unit" >&2; return 1 ;;
    esac
    systemctl disable --now "$1.service" 2>/dev/null
    systemctl reset-failed "$1.service" 2>/dev/null
    if [[ -f "/etc/systemd/system/$1.service" ]]; then
        rm -f -- "/etc/systemd/system/${1:?}.service"
        systemctl daemon-reload
    fi
    return 0
}

# Remove a scratch tree only if it is exactly one of this harness's roots.
m13_rm_root() {  # m13_rm_root <path>
    case "${1:-}" in
        /var/lib/veltris-vd.??????|"$VDER_ROOT") rm -rf -- "$1" ;;
        *) echo "refusing to remove '${1:-}': not an M-13 scratch root" >&2; return 1 ;;
    esac
}

# The wallet file's flags byte (§4.2: offset 9; bit 0 = encrypted).
m13_flags() { od -An -tu1 -j9 -N1 -- "$1" 2>/dev/null | tr -d '[:space:]'; }
m13_encrypted() { [[ "$(m13_flags "$1")" == "1" ]]; }
m13_plaintext() { [[ "$(m13_flags "$1")" == "0" ]]; }

# Whether <text> contains the secret held in <file> -- the secret is read here
# and never printed.
m13_leaks() {  # m13_leaks <secret file> <text>
    local s; s="$(cat -- "$1")"
    [[ -n "$s" ]] && grep -qF -- "$s" <<< "$2"
}

# Whether the file <file> contains the secret held in <secret file>. The file is
# searched as bytes (-a), never loaded into a shell string: a wallet is binary,
# and a command substitution would drop its NUL bytes.
m13_leaks_file() {  # m13_leaks_file <secret file> <file>
    local s; s="$(cat -- "$1")"
    [[ -n "$s" ]] && grep -qaF -- "$s" "$2"
}

m13_new_secret() {  # m13_new_secret <file>
    m13_scratch_path "$1" || return 1
    ( umask 077; head -c 24 /dev/urandom | base64 | tr -dc 'A-Za-z0-9' | head -c 28 > "$1" )
    [[ "$(wc -c < "$1")" -ge 20 ]]
}

# Store <secret file> as the host-key-encrypted scratch credential <name>. The
# embedded credential name is left empty (`--name=`): the staged unit imports
# the scratch name under the name the node reads, and an empty embedded name is
# the documented way to skip only the name check -- the credential is still
# sealed with the host key and authenticated on import.
m13_cred_put() {  # m13_cred_put <name> <secret file>
    m13_scratch_cred "$1" || return 1
    m13_scratch_path "$2" || return 1
    if [[ ! -d "$CREDSTORE" ]]; then
        install -d -o root -g root -m 0700 "$CREDSTORE" || return 1
        # A marker, not a variable: this runs inside a scenario's subshell.
        : > "$(dirname "$2")/m13.created-credstore"
    fi
    local file; file="$(m13_cred_file "$1")" || return 1
    rm -f -- "${file:?}"
    systemd-creds encrypt --with-key=host --name= "$2" "$file" >/dev/null 2>&1 || return 1
    chmod 0600 "$file"
}
m13_cred_drop() {  # m13_cred_drop <name>
    local file; file="$(m13_cred_file "${1:-}")" || return 1
    rm -f -- "${file:?}"
}

# Stage the deployment files with the unit importing <cred> as the name the node
# reads. Exactly one shipped directive, exactly one rewritten.
m13_stage() {  # m13_stage <dest> <cred>
    m13_scratch_path "$1/x" || return 1
    m13_scratch_cred "$2" || return 1
    cp -a "$DEPLOY_SRC" "$1" || return 1
    local unit="$1/linux/veltris-node.service"
    [[ "$(grep -cx "ImportCredential=$SHIPPED_CRED" "$unit")" == "1" ]] || { echo "shipped unit lacks exactly one ImportCredential=$SHIPPED_CRED"; return 1; }
    sed -i "s|^ImportCredential=$SHIPPED_CRED\$|ImportCredential=$2:$SHIPPED_CRED|" "$unit"
    [[ "$(grep -cx "ImportCredential=$2:$SHIPPED_CRED" "$unit")" == "1" ]] || return 1
    ! grep -qE '^(LoadCredentialEncrypted|DeviceAllow|SetCredential)' "$unit"
}

vde_svc() { "$M13_STAGE/linux/service-node.sh" "$1" --unit "$VDE_UNIT" --dir "$VDE_DIR" --user "$VDE_USER" --binary "$VDE_BIN"; }
vde_prop() { systemctl show "$VDE_UNIT.service" -p "$1" --value 2>/dev/null; }
vde_journal_since() { journalctl -u "$VDE_UNIT.service" --since "@$1" -o cat 2>/dev/null; }
vde_healthy() { health_ok "$VDE_OBS"; }
vde_node() { sudo -u "$VDE_USER" "$VDE_BIN" "$@"; }

# Stop the unit and clear any failed state, so the next start is a fresh one.
vde_halt() {
    systemctl stop "$VDE_UNIT.service" 2>/dev/null
    systemctl reset-failed "$VDE_UNIT.service" 2>/dev/null
    wait_until 30 bash -c "[[ \$(systemctl show $VDE_UNIT.service -p ActiveState --value) != active ]]"
}

# A start that must be refused: started, then watched until the unit has failed
# or is auto-restarting, without /health ever answering.
vde_refused_start() {  # vde_refused_start <since>
    systemctl start "$VDE_UNIT.service" 2>/dev/null
    refused() {
        local s; s="$(vde_prop ActiveState)"
        [[ "$s" == failed || "$s" == activating ]] && [[ "$(vde_prop NRestarts)" -ge 1 || "$s" == failed ]]
    }
    wait_until 60 refused || return 1
    ! vde_healthy
}

s_m13_create() {
    m13_new_secret "$VDE_SECRET" || fail "could not create the synthetic passphrase"
    m13_new_secret "$VDE_WRONG" || fail "could not create the wrong passphrase"
    cmp -s "$VDE_SECRET" "$VDE_WRONG" && fail "the two synthetic passphrases are equal"
    useradd --system --home "$VDE_DIR" --shell /usr/sbin/nologin "$VDE_USER" || fail "useradd failed"
    install -d -o "$VDE_USER" -g "$VDE_USER" -m 0700 "$VDE_DIR" || fail "could not create the data directory"
    install -D -m 0755 "$NODE" "$VDE_BIN" || fail "could not install the binary"
    local out
    out="$(vde_node init --dir "$VDE_DIR" --wallet-encryption passphrase --passphrase-fd 0 < "$VDE_SECRET" 2>&1)" \
        || fail "init failed: $(tail -n1 <<< "$out")"
    m13_leaks "$VDE_SECRET" "$out" && fail "init printed the passphrase"
    set_ports "$VDE_DIR/node.toml" "$VDE_P2P" "$VDE_RELAY" "$VDE_OBS"
    set_field "$VDE_DIR/node.toml" observe_enabled true
    m13_encrypted "$VDE_DIR/wallet.vwlt" || fail "the new wallet is not encrypted (flags $(m13_flags "$VDE_DIR/wallet.vwlt"))"
    grep -qx 'encryption = "passphrase"' "$VDE_DIR/node.toml" || fail "node.toml does not record encryption = \"passphrase\""
    m13_leaks_file "$VDE_SECRET" "$VDE_DIR/node.toml" && fail "the passphrase is in node.toml"
    m13_leaks_file "$VDE_SECRET" "$VDE_DIR/wallet.vwlt" && fail "the passphrase is in the wallet file"
    [[ "$(stat -c '%U %a' "$VDE_DIR/wallet.vwlt")" == "$VDE_USER 600" ]] || fail "wallet is $(stat -c '%U %a' "$VDE_DIR/wallet.vwlt")"
    # Scenarios run in subshells: what a later one needs is kept in a file.
    vde_node address --dir "$VDE_DIR" --passphrase-fd 0 < "$VDE_SECRET" 2>/dev/null | tr -d '[:space:]' > "$ROOT/m13.address"
    [[ -s "$ROOT/m13.address" ]] || fail "could not read the address with the passphrase"
    echo "encrypted wallet (flags 1, $VDE_USER 600), policy passphrase, no secret in node.toml or the wallet; wallet sha256 $(sha "$VDE_DIR/wallet.vwlt" | cut -c1-16)"
}

s_m13_service_start() {
    local since pid out w0
    vde_svc install >/dev/null 2>&1 || fail "service-node.sh install failed"
    grep -qx "ImportCredential=$VDE_CRED:$SHIPPED_CRED" "/etc/systemd/system/$VDE_UNIT.service" \
        || fail "the installed unit does not import the credential"
    m13_cred_put "$VDE_CRED" "$VDE_SECRET" || fail "could not store the host-key credential"
    w0="$(sha "$VDE_DIR/wallet.vwlt")"
    since="$(date +%s)"; sleep 1
    vde_svc start >/dev/null 2>&1 || fail "service start failed: $(vde_journal_since "$since" | tail -n2 | tr '\n' ' ')"
    wait_until 60 vde_healthy || fail "never became healthy: $(vde_journal_since "$since" | tail -n2 | tr '\n' ' ')"
    pid="$(vde_prop MainPID)"
    [[ "$(ps -o user= -p "$pid" | tr -d ' ')" == "$VDE_USER" ]] || fail "main process is not $VDE_USER"
    m13_leaks "$VDE_SECRET" "$(tr '\0' ' ' < "/proc/$pid/cmdline")" && fail "the passphrase is in the process arguments"
    m13_leaks "$VDE_SECRET" "$(tr '\0' '\n' < "/proc/$pid/environ")" && fail "the passphrase is in the process environment"
    tr '\0' '\n' < "/proc/$pid/environ" | grep -q '^CREDENTIALS_DIRECTORY=' || fail "no CREDENTIALS_DIRECTORY in the service environment"
    out="$(vde_journal_since "$since")"
    m13_leaks "$VDE_SECRET" "$out" && fail "the passphrase is in the journal"
    m13_encrypted "$VDE_DIR/wallet.vwlt" || fail "the wallet is no longer encrypted"
    m13_leaks_file "$VDE_SECRET" "$VDE_DIR/node.toml" && fail "the passphrase is in node.toml"
    echo "unit imports $VDE_CRED as $SHIPPED_CRED (host key); healthy as $VDE_USER pid $pid; no secret in argv, environment, journal or node.toml; wallet still encrypted"
}

s_m13_restart() {
    local w0 since h
    vde_healthy || fail "not running before the restart"
    h="$(json_field "$(curl -s --max-time 3 "http://127.0.0.1:$VDE_OBS/status")" height)"
    w0="$(sha "$VDE_DIR/wallet.vwlt")"
    since="$(date +%s)"; sleep 1
    systemctl restart "$VDE_UNIT.service" || fail "systemctl restart failed"
    wait_until 60 vde_healthy || fail "not healthy after the restart: $(vde_journal_since "$since" | tail -n2 | tr '\n' ' ')"
    vde_journal_since "$since" | grep -q 'stopped cleanly' || fail "the restart did not stop cleanly first"
    [[ "$(sha "$VDE_DIR/wallet.vwlt")" == "$w0" ]] || fail "the restart rewrote the wallet"
    m13_encrypted "$VDE_DIR/wallet.vwlt" || fail "the wallet is no longer encrypted"
    m13_leaks "$VDE_SECRET" "$(vde_journal_since "$since")" && fail "the passphrase is in the journal"
    echo "restart-equivalent (systemctl restart; not a host reboot): unlocked again from the credential, healthy, wallet byte-identical, from height $h"
}

m13_refusal() {  # m13_refusal <what> <expected journal text> [secret file that must not appear]
    local w0 t0 since out
    vde_halt || fail "could not stop the unit"
    w0="$(sha "$VDE_DIR/wallet.vwlt")"; t0="$(sha "$VDE_DIR/node.toml")"
    since="$(date +%s)"; sleep 1
    vde_refused_start "$since" || { vde_halt; fail "$1: the unit was not refused (state $(vde_prop ActiveState))"; }
    out="$(vde_journal_since "$since")"
    vde_halt
    grep -qF -- "$2" <<< "$out" || fail "$1: the journal does not say '$2'"
    [[ "$(sha "$VDE_DIR/wallet.vwlt")" == "$w0" ]] || fail "$1: the wallet changed"
    [[ "$(sha "$VDE_DIR/node.toml")" == "$t0" ]] || fail "$1: node.toml changed"
    m13_encrypted "$VDE_DIR/wallet.vwlt" || fail "$1: the wallet is no longer encrypted"
    [[ -z "${3:-}" ]] || ! m13_leaks "$3" "$out" || fail "$1: the passphrase is in the journal"
    m13_leaks "$VDE_SECRET" "$out" && fail "$1: the real passphrase is in the journal"
    echo "$1: refused ('$2'), never healthy; wallet and node.toml byte-identical, still encrypted"
}

s_m13_missing() {
    m13_cred_drop "$VDE_CRED" || fail "could not remove the scratch credential"
    m13_refusal "no credential" "veltris-wallet-passphrase"
}

s_m13_wrong() {
    m13_cred_put "$VDE_CRED" "$VDE_WRONG" || fail "could not store the wrong credential"
    m13_refusal "wrong credential" "did not open the wallet" "$VDE_WRONG"
}

s_m13_decrypt() {
    local w0 t1 out backup
    vde_halt || fail "could not stop the unit"
    m13_cred_drop "$VDE_CRED"
    w0="$(sha "$VDE_DIR/wallet.vwlt")"
    # The operator records the opt-out first (ADR §9.3); decrypt never edits it.
    set_section_field "$VDE_DIR/node.toml" wallet encryption '"none"'
    grep -qx 'encryption = "none"' "$VDE_DIR/node.toml" || fail "fixture: could not set encryption = none"
    t1="$(sha "$VDE_DIR/node.toml")"
    out="$(vde_node wallet decrypt --dir "$VDE_DIR" --passphrase-fd 0 < "$VDE_SECRET" 2>&1)" && fail "decrypt ran without --write-plaintext"
    grep -q -- '--write-plaintext' <<< "$out" || fail "refused without naming --write-plaintext"
    [[ "$(sha "$VDE_DIR/wallet.vwlt")" == "$w0" ]] || fail "a refused decrypt changed the wallet"
    out="$(vde_node wallet decrypt --dir "$VDE_DIR" --write-plaintext --passphrase-fd 0 < "$VDE_SECRET" 2>&1)" \
        || fail "decrypt failed: $(tail -n1 <<< "$out")"
    m13_leaks "$VDE_SECRET" "$out" && fail "decrypt printed the passphrase"
    backup="$(find "$VDE_DIR" -maxdepth 1 -name 'wallet.vwlt.encrypted-backup-*' | head -n1)"
    [[ -n "$backup" ]] || fail "no encrypted backup"
    [[ "$(sha "$backup")" == "$w0" ]] || fail "the backup is not the encrypted original byte for byte"
    [[ "$(stat -c '%U %a' "$backup")" == "$VDE_USER 600" ]] || fail "backup is $(stat -c '%U %a' "$backup")"
    m13_plaintext "$VDE_DIR/wallet.vwlt" || fail "the wallet is not plaintext"
    [[ "$(stat -c '%U %a' "$VDE_DIR/wallet.vwlt")" == "$VDE_USER 600" ]] || fail "wallet is $(stat -c '%U %a' "$VDE_DIR/wallet.vwlt")"
    [[ "$(sha "$VDE_DIR/node.toml")" == "$t1" ]] || fail "decrypt rewrote node.toml"
    [[ "$(vde_node address --dir "$VDE_DIR" 2>/dev/null | tr -d '[:space:]')" == "$(cat "$ROOT/m13.address")" ]] || fail "the address changed"
    # A credential left for a plaintext wallet is refused, not silently ignored.
    m13_cred_put "$VDE_CRED" "$VDE_SECRET" || fail "could not store the credential"
    local since; since="$(date +%s)"; sleep 1
    vde_refused_start "$since" || { vde_halt; fail "a plaintext wallet started with a credential supplied"; }
    vde_journal_since "$since" | grep -q 'not open an encrypted wallet' || { vde_halt; fail "refused, but not for the supplied credential"; }
    vde_halt
    m13_cred_drop "$VDE_CRED"
    since="$(date +%s)"; sleep 1
    vde_svc start >/dev/null 2>&1 || fail "the plaintext wallet's service did not start"
    wait_until 60 vde_healthy || fail "the plaintext wallet's service never became healthy"
    vde_halt
    m13_plaintext "$VDE_DIR/wallet.vwlt" || fail "running the node re-encrypted the wallet"
    echo "none set first; flag required; encrypted backup = original ($VDE_USER 600); plaintext wallet ($VDE_USER 600), same address, node.toml untouched; a leftover credential refused; runs plaintext, not re-encrypted"
}

s_m13_encrypt() {
    local w0 t0 out backup expected
    vde_halt || fail "could not stop the unit"
    m13_plaintext "$VDE_DIR/wallet.vwlt" || fail "fixture: the wallet is not plaintext"
    w0="$(sha "$VDE_DIR/wallet.vwlt")"; t0="$(cat "$VDE_DIR/node.toml")"
    out="$(vde_node wallet encrypt --dir "$VDE_DIR" --passphrase-fd 0 < "$VDE_SECRET" 2>&1)" && fail "encrypt ran without an acknowledgement"
    grep -q -- '--acknowledge-plaintext-backup' <<< "$out" || fail "refused without naming --acknowledge-plaintext-backup"
    [[ "$(sha "$VDE_DIR/wallet.vwlt")" == "$w0" ]] || fail "a refused encrypt changed the wallet"
    out="$(vde_node wallet encrypt --dir "$VDE_DIR" --acknowledge-plaintext-backup --passphrase-fd 0 < "$VDE_SECRET" 2>&1)" \
        || fail "encrypt failed: $(tail -n1 <<< "$out")"
    m13_leaks "$VDE_SECRET" "$out" && fail "encrypt printed the passphrase"
    backup="$(find "$VDE_DIR" -maxdepth 1 -name 'wallet.vwlt.plaintext-backup-*' | head -n1)"
    [[ -n "$backup" ]] || fail "no plaintext backup"
    [[ "$(sha "$backup")" == "$w0" ]] || fail "the plaintext backup is not the original byte for byte"
    [[ "$(stat -c '%U %a' "$backup")" == "$VDE_USER 600" ]] || fail "backup is $(stat -c '%U %a' "$backup")"
    m13_encrypted "$VDE_DIR/wallet.vwlt" || fail "the wallet is not encrypted"
    [[ "$(stat -c '%U %a' "$VDE_DIR/wallet.vwlt")" == "$VDE_USER 600" ]] || fail "wallet is $(stat -c '%U %a' "$VDE_DIR/wallet.vwlt")"
    expected="${t0//encryption = \"none\"/encryption = \"passphrase\"}"
    [[ "$(cat "$VDE_DIR/node.toml")" == "$expected" ]] || fail "node.toml changed beyond the one policy value"
    [[ "$(vde_node address --dir "$VDE_DIR" --passphrase-fd 0 < "$VDE_SECRET" 2>/dev/null | tr -d '[:space:]')" == "$(cat "$ROOT/m13.address")" ]] || fail "the address changed"
    m13_leaks_file "$VDE_SECRET" "$VDE_DIR/node.toml" && fail "the passphrase is in node.toml"
    m13_cred_put "$VDE_CRED" "$VDE_SECRET" || fail "could not store the credential"
    local since; since="$(date +%s)"; sleep 1
    vde_svc start >/dev/null 2>&1 || fail "the encrypted service did not start"
    wait_until 60 vde_healthy || fail "the encrypted service never became healthy"
    vde_halt
    m13_cred_drop "$VDE_CRED"
    echo "acknowledgement required; plaintext backup = original ($VDE_USER 600); wallet encrypted ($VDE_USER 600); node.toml changed only none -> passphrase; same address; starts from the credential"
}

vdu_svc() { "$M13_STAGE/linux/service-node.sh" "$1" --unit "$VDU_UNIT" --dir "$VDU_DIR" --user "$VDU_USER" --binary "$VDU_BIN"; }
vdu_version() { json_field "$(curl -s --max-time 3 "http://127.0.0.1:$VDU_OBS/status")" version; }

s_m13_upgrade() {
    local old_v new_v w0 t0 out since
    old_v="$("$OLD_BINARY" version 2>/dev/null | first_line)"; new_v="$("$NODE" version 2>/dev/null | first_line)"
    [[ "$("$OLD_BINARY" version | grep '^genesis')" == "$("$NODE" version | grep '^genesis')" ]] || fail "--old-binary serves a different genesis"
    "$OLD_BINARY" --help 2>&1 | grep -q -- '--wallet-encryption' && fail "--old-binary knows --wallet-encryption: it is not a pre-M-13 build"
    # The staged unit imports the scratch credential: none may be stored for a
    # plaintext node, which would refuse it.
    m13_cred_drop "$VDE_CRED"
    [[ ! -e "$CREDSTORE/$VDE_CRED" ]] || fail "fixture: the scratch credential is still stored"
    useradd --system --home "$VDU_DIR" --shell /usr/sbin/nologin "$VDU_USER" || fail "useradd failed"
    install -d -o "$VDU_USER" -g "$VDU_USER" -m 0700 "$VDU_DIR" || fail "could not create the data directory"
    install -D -m 0755 "$OLD_BINARY" "$VDU_BIN" || fail "could not install the old binary"
    out="$(sudo -u "$VDU_USER" "$VDU_BIN" init --dir "$VDU_DIR" 2>&1)" || fail "the old binary's init failed: $(tail -n1 <<< "$out")"
    set_ports "$VDU_DIR/node.toml" "$VDU_P2P" "$VDU_RELAY" "$VDU_OBS"
    set_field "$VDU_DIR/node.toml" observe_enabled true
    grep -q '^\[wallet\]' "$VDU_DIR/node.toml" && fail "fixture: the old binary wrote a [wallet] table"
    m13_plaintext "$VDU_DIR/wallet.vwlt" || fail "fixture: the legacy wallet is not plaintext"
    w0="$(sha "$VDU_DIR/wallet.vwlt")"; t0="$(sha "$VDU_DIR/node.toml")"
    vdu_svc install >/dev/null 2>&1 || fail "service install failed"
    vdu_svc start >/dev/null 2>&1 || fail "the old binary did not start"
    wait_until 60 health_ok "$VDU_OBS" || fail "the old binary never became healthy"
    [[ "$(vdu_version)" == "$old_v" ]] || fail "running $(vdu_version), expected $old_v"
    since="$(date +%s)"; sleep 1
    out="$("$M13_STAGE/linux/upgrade-node.sh" --unit "$VDU_UNIT" --dir "$VDU_DIR" --new-binary "$NODE" 2>&1)" \
        || fail "upgrade failed: $(tail -n2 <<< "$out" | tr '\n' ' ')"
    [[ "$(vdu_version)" == "$new_v" ]] || fail "after upgrade running $(vdu_version), expected $new_v"
    [[ "$(sha "$VDU_DIR/wallet.vwlt")" == "$w0" ]] || fail "the upgrade changed the wallet"
    [[ "$(sha "$VDU_DIR/node.toml")" == "$t0" ]] || fail "the upgrade changed node.toml"
    grep -q '^\[wallet\]' "$VDU_DIR/node.toml" && fail "the upgrade added a [wallet] table"
    m13_plaintext "$VDU_DIR/wallet.vwlt" || fail "the upgrade encrypted the wallet"
    wait_until 15 bash -c "journalctl -u $VDU_UNIT.service --since @$since -o cat 2>/dev/null | grep -q 'no explicit wallet encryption policy'" \
        || fail "the legacy directory ran without its warning"
    out="$("$M13_STAGE/linux/upgrade-node.sh" --unit "$VDU_UNIT" --dir "$VDU_DIR" --rollback 2>&1)" \
        || fail "rollback failed: $(tail -n2 <<< "$out" | tr '\n' ' ')"
    [[ "$(vdu_version)" == "$old_v" ]] || fail "after rollback running $(vdu_version), expected $old_v"
    [[ "$(sha "$VDU_DIR/wallet.vwlt")" == "$w0" ]] || fail "the rollback changed the wallet"
    [[ "$(sha "$VDU_DIR/node.toml")" == "$t0" ]] || fail "the rollback did not restore node.toml as it was"
    systemctl stop "$VDU_UNIT.service" 2>/dev/null
    echo "legacy plaintext directory: $old_v -> $new_v -> $old_v; wallet and node.toml byte-identical throughout, no [wallet] added, legacy warning shown, never encrypted"
}

run_m13() {
    M13_STAGE="$ROOT/stage-m13"
    VDE_DIR="$ROOT/m13/data"; VDE_BIN="$ROOT/bin-m13/veltris-node"
    VDE_SECRET="$ROOT/m13.secret"; VDE_WRONG="$ROOT/m13.wrong"
    VDU_DIR="$ROOT/m13-upgrade/data"; VDU_BIN="$ROOT/bin-m13-upgrade/veltris-node"
    m13_scratch_path "$VDE_DIR" && m13_scratch_path "$VDU_DIR" || { echo "  (setup) refusing: a path is not under the scratch root" >&2; exit 2; }
    install -d -m 0711 "$ROOT/m13" "$ROOT/m13-upgrade"
    local stage_err
    stage_err="$(m13_stage "$M13_STAGE" "$VDE_CRED" 2>&1)" || echo "  (setup) staging failed: $stage_err"

    section "M-13 encrypted wallet under the shipped unit"
    scenario "M13-1 init creates an encrypted wallet for a service user" s_m13_create
    VDE_UP=0; [[ -f "$VDE_DIR/wallet.vwlt" ]] && VDE_UP=1
    need_vde() { [[ $VDE_UP -eq 1 ]] || fail "not run: M13-1 did not create the encrypted directory"; }
    m1() { need_vde; s_m13_service_start; }; scenario "M13-2 the service starts from an ImportCredential= host-key credential" m1
    m2() { need_vde; s_m13_restart; };       scenario "M13-3 a restart unlocks it again (restart, not reboot)" m2
    m3() { need_vde; s_m13_missing; };       scenario "M13-4 no credential: refused, nothing changed" m3
    m4() { need_vde; s_m13_wrong; };         scenario "M13-5 a wrong credential: refused, nothing changed" m4
    m5() { need_vde; s_m13_decrypt; };       scenario "M13-6 encrypted -> plaintext (wallet decrypt)" m5
    m6() { need_vde; s_m13_encrypt; };       scenario "M13-7 plaintext -> encrypted (wallet encrypt)" m6

    section "M-13 upgrade and rollback across the change"
    local old_v="" new_v
    new_v="$("$NODE" version 2>/dev/null | first_line)"
    [[ -n "$OLD_BINARY" ]] && old_v="$("$OLD_BINARY" version 2>/dev/null | first_line)"
    if [[ -z "$OLD_BINARY" ]]; then
        not_run "M13-8 a legacy directory: upgrade and rollback" "needs --old-binary (a pre-M-13 veltris-node)"
    elif pgrep -x veltris-node >/dev/null 2>&1; then
        # upgrade-node.sh (through service-node.sh stop, and its own check)
        # scans every running veltris-node and resolves each one's --dir with
        # realpath -- on this host, the live node's data directory. The M-13
        # boundary forbids touching it, so this scenario needs a host where no
        # other veltris-node runs, or an owner decision.
        not_run "M13-8 a legacy directory: upgrade and rollback" "another veltris-node is running; upgrade-node.sh would resolve its --dir (the live data directory)"
    elif [[ "$old_v" == "$new_v" ]]; then
        # upgrade-node.sh treats the same version as a no-op, so nothing would be
        # upgraded: the tested build must report another version (as M3.3's did).
        not_run "M13-8 a legacy directory: upgrade and rollback" "old and tested binaries both report $new_v; pass a tested build with a bumped version via --bin-dir"
    else
        [[ -d "$BACKUPS_PARENT" ]] || CREATED_BACKUPS_PARENT=1
        scenario "M13-8 a legacy directory: upgrade and rollback leave the wallet alone" s_m13_upgrade
    fi
    echo "  (L3) the reboot half is --m13-reboot-prepare / --m13-after-reboot"
}

cleanup_m13() {  # only the names and paths this section creates
    local u
    for u in "$VDE_UNIT" "$VDU_UNIT"; do m13_remove_unit "$u"; done
    for u in "$VDE_USER" "$VDU_USER"; do id -u "$u" >/dev/null 2>&1 && userdel "$u" 2>/dev/null; done
    m13_cred_drop "$VDE_CRED"
    [[ "$BACKUPS_PARENT" == /var/backups/veltris ]] && rm -rf -- "/var/backups/veltris/${VDU_UNIT:?}"
    [[ $CREATED_BACKUPS_PARENT -eq 1 ]] && rmdir -- /var/backups/veltris 2>/dev/null
    # Only a credential store this run created, and only if it is empty
    # (rmdir never removes contents).
    [[ -n "${ROOT:-}" && -f "$ROOT/m13.created-credstore" ]] && rmdir -- /etc/credstore.encrypted 2>/dev/null
    return 0
}

preflight_m13() {
    local t missing="" busy=""
    for t in "$NODE"; do [[ -x "$t" ]] || missing="$missing $t"; done
    for t in curl flock ss timeout sha256sum awk sed od systemctl journalctl systemd-creds useradd userdel sudo; do
        command -v "$t" >/dev/null 2>&1 || missing="$missing $t"
    done
    [[ -z "$missing" ]] || die "preflight: missing:$missing"
    for t in $M13_PORTS; do ss -Htln "sport = :$t" 2>/dev/null | grep -q . && busy="$busy $t"; done
    [[ -z "$busy" ]] || die "preflight: M-13 ports already in use:$busy"
    local u
    for u in "$VDE_UNIT" "$VDU_UNIT" "$VDER_UNIT"; do
        [[ "$(systemctl show "$u.service" -p LoadState --value 2>/dev/null)" == "not-found" ]] \
            || die "preflight: unit $u already exists -- a kept run? Run --cleanup first."
    done
    for u in "$VDE_USER" "$VDU_USER" "$VDER_USER"; do
        ! id -u "$u" >/dev/null 2>&1 || die "preflight: user $u already exists -- a kept run? Run --cleanup first."
    done
    for u in "$VDE_CRED" "$VDER_CRED"; do
        [[ ! -e "$CREDSTORE/$u" ]] || die "preflight: $CREDSTORE/$u exists -- a kept run? Run --cleanup first."
    done
    [[ ! -e "$BACKUPS_PARENT/$VDU_UNIT" ]] || die "preflight: $BACKUPS_PARENT/$VDU_UNIT exists -- run --cleanup first."
}

mode_m13() {
    preflight_m13
    ROOT="$(mktemp -d -p /var/lib veltris-vd.XXXXXX)" || die "could not create the scratch root"
    chmod 0711 "$ROOT"
    header
    echo "  old       ${OLD_BINARY:-(none: M13-8 will be NOT RUN)}${OLD_BINARY:+  $("$OLD_BINARY" version 2>/dev/null | head -n1)  sha256 $(sha "$OLD_BINARY")}"
    # The live service through systemd metadata only: never its data directory.
    local host_before; host_before="$(m13_host_state)"
    echo "  host node $host_before"
    run_m13
    echo
    echo "$((PASSED + FAILED + NOT_RUN)) M-13 scenarios: $PASSED passed, $FAILED failed, $NOT_RUN not run"
    local host_after; host_after="$(m13_host_state)"
    if [[ "$host_after" != "$host_before" ]]; then
        echo "HOST NODE CHANGED during the run -- this run is invalid."
        echo "  before $host_before"
        echo "  after  $host_after"
        FAILED=$((FAILED + 1))
    else
        echo "host node untouched ($HOST_UNIT: systemd state, main PID and start time unchanged)"
    fi
    if [[ $FAILED -eq 0 && $KEEP_ROOT -eq 0 ]]; then
        cleanup_m13
        m13_rm_root "$ROOT"
    else
        systemctl stop "$VDE_UNIT.service" "$VDU_UNIT.service" 2>/dev/null
        echo "kept for inspection: $ROOT, units $VDE_UNIT/$VDU_UNIT (stopped). Remove with: sudo $0 --cleanup"
    fi
    [[ $FAILED -eq 0 ]] || exit 1
    [[ $NOT_RUN -eq 0 ]] || exit 3
    exit 0
}

# --- M-13 reboot: an encrypted wallet unlocked by its credential after a reboot

mode_m13_reboot_prepare() {
    preflight_m13
    [[ ! -e "$VDER_ROOT" ]] || die "$VDER_ROOT exists: a prepared run is pending. Reboot and run --m13-after-reboot, or --cleanup."
    ROOT="$VDER_ROOT"
    header
    install -d -o root -g root -m 0711 "$VDER_ROOT"
    local dir="$VDER_ROOT/data" bin="$VDER_ROOT/bin/veltris-node" secret="$VDER_ROOT/m13.secret" stage="$VDER_ROOT/stage"
    local log="$VDER_ROOT/prepare.log" h
    m13_new_secret "$secret" || die "could not create the synthetic passphrase"
    m13_stage "$stage" "$VDER_CRED" || die "could not stage the unit"
    {
        useradd --system --home "$dir" --shell /usr/sbin/nologin "$VDER_USER" &&
        install -d -o "$VDER_USER" -g "$VDER_USER" -m 0700 "$dir" &&
        install -D -m 0755 "$NODE" "$bin" &&
        sudo -u "$VDER_USER" "$bin" init --dir "$dir" --wallet-encryption passphrase --passphrase-fd 0 < "$secret" &&
        set_ports "$dir/node.toml" "$VDER_P2P" "$VDER_RELAY" "$VDER_OBS" &&
        set_field "$dir/node.toml" observe_enabled true &&
        m13_cred_put "$VDER_CRED" "$secret" &&
        "$stage/linux/service-node.sh" install --unit "$VDER_UNIT" --dir "$dir" --user "$VDER_USER" --binary "$bin" &&
        "$stage/linux/service-node.sh" start --unit "$VDER_UNIT" --dir "$dir"
    } > "$log" 2>&1 || die "prepare failed; see $log"
    m13_leaks_file "$secret" "$log" && die "the passphrase reached the prepare log"
    wait_until 60 health_ok "$VDER_OBS" || die "the encrypted reboot instance never became healthy; see journalctl -u $VDER_UNIT"
    m13_encrypted "$dir/wallet.vwlt" || die "the reboot instance's wallet is not encrypted"
    h="$(json_field "$(curl -s --max-time 3 "http://127.0.0.1:$VDER_OBS/status")" height)"
    {
        echo "boot_id=$(cat /proc/sys/kernel/random/boot_id)"
        echo "height=$h"
        echo "wallet_sha256=$(sha "$dir/wallet.vwlt")"
        echo "prepared=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    } > "$VDER_ROOT/reboot-state"
    echo
    echo "M-13 L3 prepared: unit $VDER_UNIT enabled, encrypted wallet unlocked from its host-key credential, height $h."
    echo "Reboot this host now, then run:  sudo $0 --m13-after-reboot"
    exit 0
}

s_m13_after_reboot() {
    local state="$VDER_ROOT/reboot-state" boot w0 pid user dir="$VDER_ROOT/data"
    [[ -f "$state" ]] || fail "no $state: --m13-reboot-prepare was not run"
    boot="$(sed -n 's/^boot_id=//p' "$state")"; w0="$(sed -n 's/^wallet_sha256=//p' "$state")"
    [[ "$(cat /proc/sys/kernel/random/boot_id)" != "$boot" ]] || fail "the boot id is unchanged: the host has not rebooted since --m13-reboot-prepare"
    wait_until 90 bash -c "[[ \$(systemctl show $VDER_UNIT.service -p ActiveState --value) == active ]]" || fail "unit $VDER_UNIT did not come up after the reboot"
    pid="$(systemctl show "$VDER_UNIT.service" -p MainPID --value)"; user="$(ps -o user= -p "$pid" | tr -d ' ')"
    [[ "$user" == "$VDER_USER" ]] || fail "main process runs as $user"
    wait_until 90 health_ok "$VDER_OBS" || fail "/health did not answer after the reboot: the wallet was not unlocked"
    m13_encrypted "$dir/wallet.vwlt" || fail "the wallet is no longer encrypted"
    [[ "$(sha "$dir/wallet.vwlt")" == "$w0" ]] || fail "the wallet changed across the reboot"
    m13_leaks "$VDER_ROOT/m13.secret" "$(journalctl -u "$VDER_UNIT.service" -b -o cat 2>/dev/null)" && fail "the passphrase is in the journal"
    echo "rebooted (new boot id); $VDER_UNIT came back by itself as $user and unlocked its encrypted wallet from the credential; wallet byte-identical"
}

cleanup_m13_reboot_instance() {
    m13_remove_unit "$VDER_UNIT"
    id -u "$VDER_USER" >/dev/null 2>&1 && userdel "$VDER_USER" 2>/dev/null
    m13_cred_drop "$VDER_CRED"
    [[ -f "$VDER_ROOT/m13.created-credstore" ]] && rmdir -- /etc/credstore.encrypted 2>/dev/null
    [[ -e "$VDER_ROOT" ]] && m13_rm_root "$VDER_ROOT"
    return 0
}

mode_m13_after_reboot() {
    ROOT="$VDER_ROOT"
    header
    section "M-13 L3 reboot"
    scenario "M13-9 an encrypted wallet is unlocked from its credential after a host reboot" s_m13_after_reboot
    echo
    echo "$((PASSED + FAILED)) scenario(s), $PASSED passed, $FAILED failed"
    if [[ $FAILED -eq 0 && $KEEP_ROOT -eq 0 ]]; then
        cleanup_m13_reboot_instance
    else
        echo "kept for inspection: $VDER_ROOT, unit $VDER_UNIT, user $VDER_USER. Remove with: sudo $0 --cleanup"
    fi
    [[ $FAILED -eq 0 ]] && exit 0
    exit 1
}

# --- orchestration -----------------------------------------------------------

run_deploy() {
    section "deployment procedures"
    STAGE="$ROOT/stage"
    VD_DIR="$ROOT/deployed"
    VD_BIN="$ROOT/bin/veltris-node"
    VD_BACKUPS="$BACKUPS_PARENT/$VD_UNIT"
    cp -a "$DEPLOY_SRC" "$STAGE" || { echo "could not stage $DEPLOY_SRC" >&2; }
    local needed
    for needed in linux/install-node.sh linux/service-node.sh linux/upgrade-node.sh linux/firewall-node.sh \
                  linux/verify-deployment.sh linux/veltris-node.service linux/veltris-node.logrotate config/node.community.toml; do
        [[ -f "$STAGE/$needed" ]] || { echo "  staging incomplete: $needed missing -- every deployment scenario below will fail"; }
    done

    scenario "install is idempotent and never overwrites a backup" s_install_idempotent
    scenario "install preserves the wallet and the chain (+ owner, modes)" s_install_preserves
    scenario "service install and uninstall are idempotent" s_service_idempotent

    local up_err
    if up_err="$(vd_bring_up)"; then VD_UP=1; else VD_UP=0; echo "  (setup) the deployed unit did not come up: $up_err"; fi
    need_up() { [[ $VD_UP -eq 1 ]] || fail "not run: the deployed unit never came up ($up_err)"; }

    s12()  { need_up; s_restart_systemd; };    scenario "a restart resumes the same chain (systemd)" s12
    sL1()  { need_up; s_runs_as_user; };       scenario "L1 the node runs as $VD_USER, never as root" sL1
    sL2()  { need_up; s_modes; };              scenario "L2 the data directory is 0700 and the wallet 0600" sL2
    sL5()  { need_up; s_journal_logrotate; };  scenario "L5 output reaches journald; logrotate file parses" sL5
    sL6()  { need_up; s_clean_stop_lock; };    scenario "L6 a clean stop releases the data-directory lock" sL6
    scenario "firewall audit is read-only and repeatable" s_firewall_audit
    s22()  { need_up; s_upgrade_same; };       scenario "upgrading to the version already installed does nothing" s22
    s23()  { need_up; s_genesis_refused; };    scenario "a genesis mismatch is refused before anything is stopped" s23
    s24()  { need_up; s_rollback_keeps_edits; }; scenario "rollback keeps operator edits and restores node.toml with the binary" s24
    sL4()  { need_up; s_restart_limit; };      scenario "L4 Restart=on-failure does not mask a bad configuration" sL4

    if [[ -n "$UPGRADE_BINARY" ]]; then
        section "M3.3 upgrade and rollback"
        OLD_V="$("$NODE" version 2>/dev/null | first_line)"
        NEW_V="$("$UPGRADE_BINARY" version 2>/dev/null | first_line)"
        m33_pre() {
            need_up
            [[ "$NEW_V" != "$OLD_V" ]] || fail "--upgrade-binary reports $NEW_V, the same version as the tested binary"
            [[ "$("$UPGRADE_BINARY" version | grep '^genesis')" == "$("$NODE" version | grep '^genesis')" ]] || fail "--upgrade-binary serves a different genesis"
        }
        su1() { m33_pre; s_m33_u1; };  scenario "M3.3 upgrade 1" su1
        sr1() { m33_pre; s_m33_r1; };  scenario "M3.3 rollback 1" sr1
        su2() { m33_pre; s_m33_u2; };  scenario "M3.3 upgrade 2" su2
        sr2() { m33_pre; s_m33_r2_hazard; }; scenario "M3.3 rollback 2, across the deny_unknown_fields hazard" sr2
    fi
}

cleanup_deploy() {  # removes the veltris-vd unit, user and backups
    if [[ -f "/etc/systemd/system/$VD_UNIT.service" ]]; then
        "$DEPLOY_SRC/linux/service-node.sh" uninstall --unit "$VD_UNIT" >/dev/null 2>&1 \
            || { systemctl disable --now "$VD_UNIT.service" 2>/dev/null; rm -f "/etc/systemd/system/$VD_UNIT.service"; systemctl daemon-reload; }
    fi
    id -u "$VD_USER" >/dev/null 2>&1 && userdel "$VD_USER" 2>/dev/null
    rm -rf -- "$BACKUPS_PARENT/$VD_UNIT"
    [[ $CREATED_BACKUPS_PARENT -eq 1 ]] && rmdir -- "$BACKUPS_PARENT" 2>/dev/null
    return 0
}

preflight() {
    local t missing="" busy=""
    for t in "$NODE" "$OPS" "$FAUCET"; do [[ -x "$t" ]] || missing="$missing $t"; done
    local tools=(curl flock ss timeout sha256sum awk sed)
    [[ "$MODE" == "only-core" ]] || tools+=(systemctl journalctl nft logrotate useradd userdel sudo)
    for t in "${tools[@]}"; do command -v "$t" >/dev/null 2>&1 || missing="$missing $t"; done
    [[ -z "$missing" ]] || die "preflight: missing:$missing"
    for t in $HARNESS_PORTS; do
        ss -Htln "sport = :$t" 2>/dev/null | grep -q . && busy="$busy $t"
    done
    [[ -z "$busy" ]] || die "preflight: harness ports already in use:$busy"
    if [[ "$MODE" == "full" ]]; then
        [[ "$(systemctl show "$VD_UNIT.service" -p LoadState --value 2>/dev/null)" == "not-found" ]] \
            || die "preflight: unit $VD_UNIT already exists -- a kept run? Run --cleanup first."
        ! id -u "$VD_USER" >/dev/null 2>&1 || die "preflight: user $VD_USER already exists -- a kept run? Run --cleanup first."
        [[ ! -e "$BACKUPS_PARENT/$VD_UNIT" ]] || die "preflight: $BACKUPS_PARENT/$VD_UNIT exists -- a kept run? Run --cleanup first."
    fi
}

summary() {  # summary <total note>
    echo
    echo "$((PASSED + FAILED)) scenarios, $PASSED passed, $FAILED failed${1:+ -- $1}"
}

# ---- modes ------------------------------------------------------------------

mode_only_core() {
    preflight
    ROOT="$(mktemp -d -t veltris-core.XXXXXX)"
    partial_banner
    header
    local host_before; host_before="$(host_state)"
    run_core
    summary "16 of the 29 main-run scenarios; the other 13 need root"
    [[ "$(host_state)" == "$host_before" ]] || echo "WARNING: the host's $HOST_UNIT state changed during the run"
    if [[ $FAILED -eq 0 && $KEEP_ROOT -eq 0 ]]; then rm -rf -- "$ROOT"; else echo "scratch kept at $ROOT"; fi
    partial_banner
    exit 3
}

mode_full() {
    preflight
    ROOT="$(mktemp -d -p /var/lib veltris-vd.XXXXXX)" || die "could not create the scratch root"
    chmod 0711 "$ROOT"   # the service user must traverse it to reach its own 0700 directory
    header
    local host_before; host_before="$(host_state)"
    echo "  host node $host_before"
    run_core
    run_deploy
    summary "L3 (reboot) is measured separately: --reboot-prepare, reboot, --after-reboot"

    local host_after; host_after="$(host_state)"
    if [[ "$host_after" != "$host_before" ]]; then
        echo "HOST NODE CHANGED during the run -- this run is invalid."
        echo "  before $host_before"
        echo "  after  $host_after"
        FAILED=$((FAILED + 1))
    else
        echo "host node untouched ($HOST_UNIT)"
    fi

    if [[ $FAILED -eq 0 && $KEEP_ROOT -eq 0 ]]; then
        cleanup_deploy
        rm -rf -- "$ROOT"
    else
        systemctl stop "$VD_UNIT.service" 2>/dev/null
        echo "kept for inspection: $ROOT, unit $VD_UNIT (stopped), user $VD_USER, $BACKUPS_PARENT/$VD_UNIT"
        echo "remove with: sudo $0 --cleanup"
    fi
    [[ $FAILED -eq 0 ]] && exit 0
    exit 1
}

mode_reboot_prepare() {
    preflight
    [[ ! -e "$VDR_ROOT" ]] || die "$VDR_ROOT exists: a prepared run is pending. Reboot and run --after-reboot, or --cleanup."
    id -u "$VDR_USER" >/dev/null 2>&1 && die "user $VDR_USER already exists. Run --cleanup first."
    ROOT="$VDR_ROOT"
    header
    install -d -o root -g root -m 0711 "$VDR_ROOT"
    local dir="$VDR_ROOT/data" bin="$VDR_ROOT/bin/veltris-node" lin="$DEPLOY_SRC/linux"
    local log="$VDR_ROOT/prepare.log" h
    {
        "$lin/install-node.sh" --binary "$NODE" --install-path "$bin" --user "$VDR_USER" --dir "$dir" --profile community --wallet-encryption none &&
        set_ports "$dir/node.toml" "$VDR_P2P" "$VDR_RELAY" "$VDR_OBS" &&
        sudo -u "$VDR_USER" timeout -s INT 180 "$bin" start --dir "$dir" --mine --blocks 3 &&
        "$lin/service-node.sh" install --unit "$VDR_UNIT" --dir "$dir" --user "$VDR_USER" --binary "$bin" &&
        "$lin/service-node.sh" start --unit "$VDR_UNIT" --dir "$dir"
    } > "$log" 2>&1 || die "prepare failed; see $log"
    wait_until 60 health_ok "$VDR_OBS" || die "the reboot instance never became healthy; see journalctl -u $VDR_UNIT"
    wait_until 60 bash -c "h=\$(curl -s --max-time 3 http://127.0.0.1:$VDR_OBS/status | sed -n 's/.*\"height\":\([0-9]*\).*/\1/p'); [[ -n \"\$h\" && \$h -ge 3 ]]" || die "the reboot instance never reached height 3"
    h="$(json_field "$(curl -s --max-time 3 "http://127.0.0.1:$VDR_OBS/status")" height)"
    {
        echo "boot_id=$(cat /proc/sys/kernel/random/boot_id)"
        echo "height=$h"
        echo "pid=$(systemctl show "$VDR_UNIT.service" -p MainPID --value)"
        echo "prepared=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    } > "$VDR_ROOT/reboot-state"
    echo
    echo "L3 prepared: unit $VDR_UNIT enabled and running at height $h."
    echo "Reboot this host now, then run:  sudo $0 --after-reboot"
    exit 0
}

s_after_reboot() {
    local state="$VDR_ROOT/reboot-state" boot h0 h pid user
    [[ -f "$state" ]] || fail "no $state: --reboot-prepare was not run"
    boot="$(sed -n 's/^boot_id=//p' "$state")"; h0="$(sed -n 's/^height=//p' "$state")"
    [[ "$(cat /proc/sys/kernel/random/boot_id)" != "$boot" ]] || fail "the boot id is unchanged: the host has not rebooted since --reboot-prepare"
    [[ "$(systemctl show "$VDR_UNIT.service" -p UnitFileState --value)" == "enabled" ]] || fail "unit $VDR_UNIT is not enabled"
    wait_until 90 bash -c "[[ \$(systemctl show $VDR_UNIT.service -p ActiveState --value) == active ]]" || fail "unit $VDR_UNIT did not come up after the reboot ($(systemctl show "$VDR_UNIT.service" -p ActiveState --value))"
    pid="$(systemctl show "$VDR_UNIT.service" -p MainPID --value)"; user="$(ps -o user= -p "$pid" | tr -d ' ')"
    [[ "$user" == "$VDR_USER" ]] || fail "main process runs as $user"
    wait_until 90 health_ok "$VDR_OBS" || fail "/health did not answer after the reboot"
    h="$(json_field "$(curl -s --max-time 3 "http://127.0.0.1:$VDR_OBS/status")" height)"
    [[ -n "$h" ]] && (( h >= h0 )) || fail "height $h is below the $h0 recorded before the reboot"
    echo "rebooted (new boot id); $VDR_UNIT came back by itself as $user, healthy at height $h (was $h0)"
}

cleanup_reboot_instance() {
    if [[ -f "/etc/systemd/system/$VDR_UNIT.service" ]]; then
        "$DEPLOY_SRC/linux/service-node.sh" uninstall --unit "$VDR_UNIT" >/dev/null 2>&1 \
            || { systemctl disable --now "$VDR_UNIT.service" 2>/dev/null; rm -f "/etc/systemd/system/$VDR_UNIT.service"; systemctl daemon-reload; }
    fi
    id -u "$VDR_USER" >/dev/null 2>&1 && userdel "$VDR_USER" 2>/dev/null
    rm -rf -- "$VDR_ROOT"
    return 0
}

mode_after_reboot() {
    ROOT="$VDR_ROOT"
    header
    section "L3 reboot"
    scenario "L3 the unit survives a host reboot" s_after_reboot
    summary "the L3 half of M3.2; add it to the main run's count"
    if [[ $FAILED -eq 0 && $KEEP_ROOT -eq 0 ]]; then
        cleanup_reboot_instance
    else
        echo "kept for inspection: $VDR_ROOT, unit $VDR_UNIT, user $VDR_USER. Remove with: sudo $0 --cleanup"
    fi
    [[ $FAILED -eq 0 ]] && exit 0
    exit 1
}

mode_cleanup() {
    # Only names this harness creates. Never veltris-node, never /var/lib/veltris.
    local r
    cleanup_deploy
    cleanup_reboot_instance
    cleanup_m13
    cleanup_m13_reboot_instance
    for r in /var/lib/veltris-vd.??????; do
        [[ -d "$r" ]] && rm -rf -- "$r" && echo "removed $r"
    done
    rmdir -- "$BACKUPS_PARENT" 2>/dev/null
    echo "cleanup done: units $VD_UNIT/$VDR_UNIT/$VDE_UNIT/$VDU_UNIT/$VDER_UNIT, users likewise, scratch credentials $VDE_CRED/$VDER_CRED, $BACKUPS_PARENT/$VD_UNIT and /$VDU_UNIT, scratch roots"
    exit 0
}

case "$MODE" in
    full)           mode_full ;;
    only-core)      mode_only_core ;;
    reboot-prepare) mode_reboot_prepare ;;
    after-reboot)   mode_after_reboot ;;
    cleanup)        mode_cleanup ;;
    m13)            mode_m13 ;;
    m13-reboot-prepare) mode_m13_reboot_prepare ;;
    m13-after-reboot)   mode_m13_after_reboot ;;
esac
