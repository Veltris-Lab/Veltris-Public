#!/usr/bin/env bash
# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Frozen-testnet three-operator rehearsal / external-operator simulation.
# Uses ONLY documented `veltris-frozen-node` commands. Assumes no repository
# knowledge beyond the operator guide. Loopback only; no public endpoint.
#
#   ./rehearsal.sh /path/to/veltris-frozen-node
#
# Exercises three isolated operators (separate data dirs, locks, ports, stores):
# init -> serve -> connect -> status -> verify-store -> restart -> reconnect.
set -u

BIN="${1:?usage: rehearsal.sh <path-to-veltris-frozen-node>}"
NET=frozen-testnet
ROOT="$(mktemp -d 2>/dev/null || echo "${TMP:-/tmp}/frozen-rehearsal-$$")"
mkdir -p "$ROOT"
A="$ROOT/A"; B="$ROOT/B"; C="$ROOT/C"
APID=""

cleanup() { [ -n "$APID" ] && kill "$APID" 2>/dev/null; rm -rf "$ROOT"; }
trap cleanup EXIT

wait_listen() { # $1 = logfile -> echoes the bound address
  local f="$1" i
  for i in $(seq 1 60); do
    if grep -q '^LISTENING ' "$f" 2>/dev/null; then
      grep '^LISTENING ' "$f" | awk '{print $2}'; return 0
    fi
    sleep 0.5
  done
  return 1
}

echo "== 1. initialize three operators =="
"$BIN" init --network $NET --data-dir "$A" || exit 1
"$BIN" init --network $NET --data-dir "$B" || exit 1
"$BIN" init --network $NET --data-dir "$C" || exit 1

echo "== 2. operator A serves =="
"$BIN" serve --network $NET --data-dir "$A" --listen 127.0.0.1:0 --serve-secs 90 > "$ROOT/a.log" 2>&1 &
APID=$!
ADDR="$(wait_listen "$ROOT/a.log")" || { echo "A never listened"; cat "$ROOT/a.log"; exit 1; }
echo "A listening at $ADDR"

echo "== 3. operators B and C connect + synchronize =="
"$BIN" connect --network $NET --data-dir "$B" --peer "$ADDR" || exit 1
"$BIN" connect --network $NET --data-dir "$C" --peer "$ADDR" || exit 1

echo "== 4. inspect + verify each store =="
for D in "$A" "$B" "$C"; do
  "$BIN" status --network $NET --data-dir "$D" | sed 's/^/   /'
  "$BIN" verify-store --network $NET --data-dir "$D" | sed 's/^/   /'
done

echo "== 5. restart A from its persisted store; B reconnects =="
kill "$APID" 2>/dev/null; wait "$APID" 2>/dev/null; APID=""
"$BIN" serve --network $NET --data-dir "$A" --listen 127.0.0.1:0 --serve-secs 30 > "$ROOT/a2.log" 2>&1 &
APID=$!
ADDR2="$(wait_listen "$ROOT/a2.log")" || { echo "A did not restart"; exit 1; }
"$BIN" connect --network $NET --data-dir "$B" --peer "$ADDR2" || exit 1

echo "REHEARSAL OK"
