# Run a Node

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Canonical entry for running a Veltris node. The step-by-step operator guides:

- [Public-Testnet-Operator-Guide.md](Public-Testnet-Operator-Guide.md) — full
  public-testnet operator walkthrough (wallet, start, verify, seeds, storage, logs).
- [Run-a-Testnet-Node.md](Run-a-Testnet-Node.md) — install, config, ports,
  backups, upgrades, monitoring, recovery, logging.
- [Troubleshooting.md](Troubleshooting.md) · [Networks.md](Networks.md)

Quickest start:
```bash
wallet_gen --out wallet.json
node --network testnet --data ./data --wallet ./wallet.json \
     --port 9700 --rpc-port 9800 --explorer-port 9801 --seeds <seed:port>
node status --rpc 127.0.0.1:9800
```
