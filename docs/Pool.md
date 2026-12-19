# Mining Pool

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The `pool` binary hands out lower-difficulty share templates and forwards
network-valid shares to a node.

## Run a pool
```bash
pool --rpc 127.0.0.1:9800 --port 8600 --share-difficulty 4
# or with a config:
pool --config pool.toml
```

## Mine against a pool
```bash
gpu-miner --pool 127.0.0.1:8600
```

## Pool endpoints
- `GET /pool/template` — a share-difficulty template.
- `POST /pool/submit_share` — submit a share (network-valid shares are forwarded).
- `GET /pool/stats` — pool statistics (shares, miners).

See [Mining](Mining.md) and [GPU-Miner](GPU-Miner.md).
