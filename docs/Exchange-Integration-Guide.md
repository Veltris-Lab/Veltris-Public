# Veltris Exchange Integration Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Operational guidance for listing VLTR (testnet) — deposit detection, withdrawal
processing, confirmations, and reorg safety. Nothing here changes consensus.

> Testnet VLTR has no monetary value. Use this to build and test integration
> flows before any mainnet consideration.

## Run a dedicated node

Run your own fully-validating node (see
[Public-Testnet-Operator-Guide.md](Public-Testnet-Operator-Guide.md)); do not
trust a third-party RPC for balances. Monitor it with `/metrics` and
`/health.ready`.

## Units & identifiers

- 1 VLTR = 100,000,000 Stardust. Store balances as integer Stardust.
- Transaction id: `GET /tx/<txid>`. Block id: height and hash from `/tip`,
  `/block/<height>`, `/blocks/recent`.

## Deposit detection

1. Generate a unique deposit address per user (`wallet_gen`), or use a shared
   address with a memo scheme in your own ledger.
2. Poll new blocks: track height via `GET /tip`; for each new block fetch
   `GET /block/<height>` and scan `txs` for outputs to your addresses. Or poll
   `GET /address/<address>/history` per watched address.
3. Credit only **confirmed** transactions.

## Confirmations & reorg safety

- The chain uses cumulative-work fork choice and can reorg. **Require a
  confirmation depth** (e.g. N blocks) before crediting deposits; choose N based
  on your risk tolerance and observed reorg depth on the network.
- Detect reorgs by tracking `(height → hash)`: if a previously seen height maps
  to a new hash, roll back credits at/above the fork point and re-scan.
- `GET /tx_proof/<txid>` gives an SPV Merkle proof for independent verification.

## Withdrawal processing

- Sign withdrawals client-side (custodial key stays in your infrastructure) and
  submit via `POST /tx` — see the client-side path in
  [Wallet-Integration-Guide.md](Wallet-Integration-Guide.md). Do **not** expose
  or rely on `POST /wallet/send` for production withdrawals.
- Manage nonces from `GET /balance/<address>.next_nonce`; serialize withdrawals
  per hot-wallet address to avoid nonce races.
- Set a fee at or above the relay minimum (`GET /mempool.policy`).
- Track submitted txids to `confirmed` before marking a withdrawal complete;
  re-broadcast (`POST /tx`) if a tx is dropped from the mempool.

## Supply & monitoring

- `GET /supply` / `GET /network` report issued vs max (40,000,000 VLTR cap).
- Alert on node health (`/metrics`: `veltris_up`, `veltris_ready`,
  `veltris_chain_height` stall, `veltris_peers_connected == 0`).

## Hot/cold separation

Keep the bulk of funds in cold wallets (offline keys). The node's own wallet
should hold only operational balances, and its RPC must never be reachable
publicly.
