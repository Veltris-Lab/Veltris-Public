# Node RPC

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

The node exposes a local HTTP JSON API (binds `127.0.0.1`, no auth). The complete,
authoritative reference — every endpoint, request/response, status codes, and
curl/PowerShell examples — is in **[API-Reference.md](API-Reference.md)**.

Common endpoints: `/health`, `/ready`, `/tip`, `/network`, `/balance/<a>`,
`/block/<h>`, `/tx/<id>`, `/blocks/recent`, `/mempool`, `/peers`, `/mining/template`
(+ `POST /mining/submit`), `POST /tx`, and `/metrics` (see
[Metrics-Reference.md](Metrics-Reference.md)).

> RPC semantics are stable; never expose `POST /wallet/send` publicly (it spends
> the node wallet). See [Security-Model.md](Security-Model.md).
