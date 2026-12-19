# Veltris Bug Report

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

> Do **not** include `wallet.json`, private keys, or seed phrases in a report.

## Environment
- OS + version:
- Veltris `build_version` and `git_commit` (from `GET /health`):
- Network (`devnet`/`testnet`):
- Storage format (`v1`/`v2`):
- How installed (release binary / Docker / built from source):

## What happened
A clear description of the problem.

## Expected behavior
What you expected instead.

## Steps to reproduce
1.
2.
3.

## Exact command line
```
node --network testnet --data ... (paste the full command)
```

## Relevant logs
Paste the relevant lines from the node log (`--log-file`), with any addresses
redacted. Never paste key material.

```
(log excerpt)
```

## Diagnostics (if reachable)
- `GET /health`:
- `GET /bootstrap`:
- `GET /metrics` (relevant lines):

## Additional context
Screenshots, frequency, whether it reproduces on a fresh data directory, etc.
