# Wallet

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Canonical entry for wallets. Full integration details:
[Wallet-Integration-Guide.md](Wallet-Integration-Guide.md).

- **Create:** `wallet_gen --out wallet.json` — holds your private key; back it up,
  never commit or share it.
- **Units:** 1 VLTR = 100,000,000 Stardust (8 decimals). Amounts are integer Stardust.
- **Addresses:** 64 hex chars = SHA-256 of the Ed25519 public key.
- **Balances/history:** `GET /balance/<address>`, `GET /address/<address>/history`.
- **Send:** node-assisted (`POST /wallet/send`, local only) or client-side signing
  (`POST /tx`). See the guide and [RPC.md](RPC.md).

Wallet format and cryptography are frozen — see [../GOVERNANCE.md](../GOVERNANCE.md).
