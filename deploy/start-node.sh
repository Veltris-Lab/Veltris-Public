#!/usr/bin/env bash
# LEGACY — not the public mining release. This file belongs to the earlier prototype
# stack or the closed private beta, not to veltris-node and the public testnet.
# To mine VLTR, see docs/testnet/Mine-VLTR.md.
# Start a Veltris testnet node (Linux/macOS). Generates a wallet on first run.
set -euo pipefail

DATA="${VELTRIS_DATA:-./data}"
NETWORK="${VELTRIS_NETWORK:-testnet}"
SEEDS="${VELTRIS_SEEDS:-seed1.testnet.example:9700,seed2.testnet.example:9700}"
BIN="${VELTRIS_BIN:-./node}"
WALLETGEN="${VELTRIS_WALLETGEN:-./wallet_gen}"

mkdir -p "$DATA"
if [[ ! -f "$DATA/wallet.json" ]]; then
  echo "generating wallet at $DATA/wallet.json"
  "$WALLETGEN" --out "$DATA/wallet.json"
fi

exec "$BIN" \
  --network "$NETWORK" \
  --data "$DATA" \
  --wallet "$DATA/wallet.json" \
  --port 9700 --rpc-port 9800 --explorer-port 9801 \
  --headless \
  --seeds "$SEEDS" \
  --log-level info --log-file "$DATA/node.log"
