#!/usr/bin/env bash
# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Start a Veltris testnet faucet in serve mode (Linux/macOS).
# Funds one address per request, subject to per-address / per-IP cooldowns and a
# daily budget. Requires a running node RPC to send from.
set -euo pipefail

LISTEN="${FAUCET_LISTEN:-127.0.0.1:8790}"
MINER_RPC="${FAUCET_MINER_RPC:-127.0.0.1:9800}"
AMOUNT="${FAUCET_AMOUNT:-10}"
ADDR_COOLDOWN="${FAUCET_ADDR_COOLDOWN:-3600}"
IP_COOLDOWN="${FAUCET_IP_COOLDOWN:-900}"
DAILY_BUDGET="${FAUCET_DAILY_BUDGET:-1000}"
BIN="${VELTRIS_FAUCET_BIN:-./faucet}"

exec "$BIN" serve \
  --listen "$LISTEN" \
  --miner-rpc "$MINER_RPC" \
  --amount "$AMOUNT" \
  --address-cooldown "$ADDR_COOLDOWN" \
  --ip-cooldown "$IP_COOLDOWN" \
  --daily-budget "$DAILY_BUDGET"
