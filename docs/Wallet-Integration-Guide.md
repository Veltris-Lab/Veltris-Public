# Veltris Wallet Integration Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

For developers integrating VLTR send/receive into a wallet or app. **No wallet
format or cryptography change is introduced by this guide** — it documents the
existing scheme.

## Key facts

- **Units:** 1 VLTR = 100,000,000 Stardust (8 decimals). All on-chain amounts are
  integer Stardust.
- **Addresses:** 64 hex characters = SHA-256 of the signer's Ed25519 public key.
- **Signatures:** Ed25519 over the transaction's canonical signable bytes.
- **Nonces:** per-account, monotonically increasing; the next nonce is the number
  of transactions the address has already sent on chain.

## Wallet file

Generate: `wallet_gen --out wallet.json`. The file contains the private key
(keep it secret and backed up), public key, and address. Fields are validated on
load; oversized files are rejected.

## Receiving

Give the payer your address. Watch for funds:
```bash
curl -s http://127.0.0.1:9800/balance/<address>
```
`confirmed_stardust` is spendable; `pending_stardust` reflects mempool activity.
Coinbase outputs mature one block after they are mined.

## Sending — two integration paths

### A. Node-assisted (simplest; requires a trusted local node with your wallet)
```bash
curl -s -X POST http://127.0.0.1:9800/wallet/send \
  -H 'Content-Type: application/json' \
  -d '{"to":"<address>","amount_vltr":"1.5","fee_vltr":"0.0001","relay":true}'
```
The node builds, signs (with its wallet), and broadcasts the tx. **Local only** —
never expose this endpoint.

### B. Client-side signing (custody stays in your app)
1. Read the sender's nonce and spendable balance:
   `GET /balance/<address>` → `next_nonce`, `spendable_stardust`.
2. Build an unsigned transaction: `{ from, to, amount, fee, nonce, timestamp }`
   (amount/fee in Stardust; `nonce = next_nonce`).
3. Sign the canonical signable bytes with the sender's Ed25519 key; attach the
   base64 public key and signature.
4. Submit:
   ```bash
   curl -s -X POST http://127.0.0.1:9800/tx -d '<signed-tx-json>'
   ```
   Response: `{ accepted, txid, announced_to }` or `400` with the reason.

> The reference `wallet` module (`veltris::wallet`) and `types::Tx`
> (`Tx::new_unsigned` → `Tx::sign`) show the exact byte layout and signing; port
> that logic to reproduce signatures in another language.

## Confirming a payment

- Pending: `GET /tx/<txid>` → `status: pending`.
- Confirmed: `GET /tx/<txid>` → `status: confirmed` with `height`.
- SPV proof: `GET /tx_proof/<txid>` returns a Merkle proof against the block's
  committed root — verify it without trusting the node.

## Fees & policy

- Minimum relay fee and mempool limits are reported by `GET /mempool` (`policy`).
- A tx with too low a fee, a wrong nonce, or insufficient spendable balance is
  rejected with a clear `400`.

## History

`GET /address/<address>/history` returns confirmed `(height, txid)` entries plus
first-seen/last-activity heights.
