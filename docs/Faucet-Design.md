# Testnet Faucet — Design

Design and operating reference for the Veltris testnet faucet. A faucet hands out
small amounts of **valueless** testnet VLTR so a developer can try sending
transactions without mining first.

> Testnet VLTR has **no value**. A faucet is a convenience, not an asset
> distributor. This document describes the design of the existing `faucet` binary
> and how to operate it; standing up public distribution infrastructure (hosting,
> DNS, a real CAPTCHA provider) is **out of scope for this phase** — see
> [Remaining work](#remaining-work).

## Overview

The `faucet` binary runs in two modes:

- **one-shot** (default) — fund the local devnet/test wallets once and wait for
  confirmation. Used by `devnet` and `net-sim`.
- **serve** — a hardened HTTP faucet for a public testnet. Each request funds one
  address, subject to a per-address cooldown, a per-IP cooldown, a maximum payout,
  and a daily budget.

The faucet is a thin client of a funding node's RPC: it only spends the funding
node's wallet via `POST /wallet/send` and reads balances via `GET /balance/<addr>`.
It **never** holds or prints private keys, never mines, and never touches
consensus.

```
developer ──HTTP──> faucet (serve) ──RPC /wallet/send──> funding node ──> testnet
```

## Running it

```bash
faucet serve \
  --listen 127.0.0.1:8790 \
  --miner-rpc 127.0.0.1:8745 \        # a funded, synced testnet node's RPC
  --amount 100 --fee 0.01 \
  --max-payout 100 \
  --address-cooldown 3600 \           # 1 h per address
  --ip-cooldown 900 \                 # 15 min per IP
  --daily-budget 1000                 # VLTR handed out per UTC day
```

Defaults: listen `127.0.0.1:8790`, 100 VLTR payout, 0.01 VLTR fee, 1 h per-address
/ 15 min per-IP cooldowns, 1000 VLTR daily budget. Put the faucet behind a TLS
reverse proxy for public use; keep the funding node's RPC bound to localhost.

## HTTP API

| Method | Path | Purpose | Response |
|---|---|---|---|
| `GET` | `/health` | Liveness | `200` JSON `{status, ...}` |
| `GET` | `/` | Human info page (limits, usage) | `200` HTML |
| `GET` | `/status` | Admin/status snapshot | `200` JSON (see below) |
| `POST` \| `GET` | `/request` | Fund an address | `200` on success; `4xx` with a clear reason on rejection |

**Request** names the destination address (and optionally an amount, capped at
`--max-payout`). On success the faucet submits a funding transaction and returns
the txid/amount; the coins confirm when the next block is mined.

**`/status`** returns the operating snapshot: `daily_budget_stardust`,
`budget_remaining_stardust`, `spent_today`, request/rejection counters, the
per-address and per-IP cooldown settings, tracked-key counts, and
`captcha_enabled`. It contains **no addresses or IPs** — only aggregates — so it is
safe to expose to an operator.

## Abuse prevention

Layered controls, each returning a clear rejection reason:

- **Per-address cooldown** — one payout per address per `--address-cooldown`.
- **Per-IP cooldown** — one payout per client IP per `--ip-cooldown` (mitigates
  address cycling from a single host).
- **Maximum payout** — a request can never exceed `--max-payout`, regardless of
  what it asks for.
- **Daily budget** — total handed out per **UTC day** is capped by
  `--daily-budget`; the budget rolls over when the UTC day changes. When exhausted,
  requests are refused until rollover.
- **Rejection accounting** — every refusal increments a counter surfaced on
  `/status` for abuse monitoring.

## Rate limiting

Rate limiting is the combination of the two cooldowns plus the daily budget:
short-term (cooldowns) bounds burst abuse; long-term (budget) bounds total spend.
For a public deployment, add an **edge rate limit** (reverse proxy: requests/min
per IP) in front of the faucet as defense-in-depth, since IP cooldowns alone can
be evaded with many source IPs.

## CAPTCHA options

The faucet defines a pluggable **`CaptchaProvider`** trait and ships a
`NoCaptcha` default (disabled; `captcha_enabled: false`). To require a human
challenge before payout, implement the trait against a provider and verify the
token server-side on `/request`:

- **hCaptcha** — privacy-friendly, no Google dependency.
- **Cloudflare Turnstile** — low-friction, often no visible challenge.
- **reCAPTCHA v2/v3** — widely used; v3 is score-based.

The chosen provider's secret stays server-side; the site key is embedded in the
info page's form. This is a **remaining work** item (the abstraction exists; no
provider is wired).

## Logging

- The faucet logs each request outcome (funded / rejected + reason) for abuse
  review, using the shared logger — so private keys are **redacted** automatically
  and never written.
- Log **outcomes and aggregates**, not personal data: avoid persisting raw client
  IPs beyond the in-memory cooldown window; the `/status` snapshot deliberately
  exposes only counts.
- Rotate the faucet log like any node log (size cap + `logrotate`/scheduled trim).

## Remaining work

Design and controls exist in the `faucet` binary. Before running a **public**
testnet faucet:

1. Provision a funded, always-synced testnet funding node (keep its RPC local).
2. Put the faucet behind a TLS reverse proxy with an edge rate limit.
3. Wire a real `CaptchaProvider` (hCaptcha/Turnstile/reCAPTCHA) and enable it.
4. Set conservative `--daily-budget` / cooldowns for your funding capacity.
5. Monitor `/status` counters and top up the funding wallet by mining as needed.

Do **not** deploy distribution infrastructure until the public testnet is being
opened — see [Public-Testnet-Checklist.md](Public-Testnet-Checklist.md).
