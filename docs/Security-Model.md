# Security Model

What Veltris protects, the trust boundaries, and operator responsibilities. This
describes the **current** posture — it is **not** a claim of completeness, and
there has been **no independent external audit**.

## Trust boundaries
- **Local servers are trusted-local.** The RPC, explorer, and faucet HTTP servers
  bind `127.0.0.1` with **no authentication**. They assume the local machine and
  its users are trusted.
- **Peers are untrusted.** All P2P input is validated; malformed/oversized messages
  are rejected (bounded reads), and misbehaving peers are scored and temporarily
  banned.
- **Blocks/transactions are untrusted** until validated by consensus rules
  ([Consensus](Consensus.md)); this holds on receipt and on every restart.

## Key handling
- Private keys live in `wallet.json`. The node signs with its own wallet only via
  `POST /wallet/send` (**local only**). Client-side signing keeps custody in your
  app (`POST /tx`). Keys never appear in logs, metrics, or the explorer.
- **`POST /wallet/send` must never be exposed publicly** — it spends the node wallet.

## Resource-exhaustion guards
- HTTP bodies are capped (16 MiB); P2P messages are size-capped; the mempool has
  count/per-address/fee anti-spam policy; the wallet-file reader caps input.
- A single-writer lock (Storage v2) prevents two nodes corrupting one data dir.

## Operator responsibilities
- Verify binaries against `SHA256SUMS.txt` before running
  ([Release-Verification](Release-Verification.md)).
- Keep `wallet.json` backed up and offline; never commit it (gitignored).
- Expose only read-only endpoints publicly, behind a **TLS reverse proxy** with
  auth and rate limiting. Firewall the P2P port as desired.
- Run one node per data directory.

## Reporting
Report vulnerabilities privately — see [../SECURITY.md](../SECURITY.md). Related:
[Threat-Model](Threat-Model.md).
