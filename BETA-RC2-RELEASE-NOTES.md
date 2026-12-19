# Veltris — Private Beta RC2 Release Notes

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

**Version:** `v0.1.37-beta-rc2`
**Source commit:** the exact build commit is pinned in `manifest.json` →
`git_commit` (the docs/package-only successor of the M-1 hardening commit
`0c63175`); the annotated tag `v0.1.37-beta-rc2` points to it.
**Build date:** 2026-07-15
**Platform:** Windows x86_64
**Network:** `beta` (isolated, invitation-only) · PoW: VeltrisHash · Protocol version 1
**Distribution:** private, invitation-only

---

## ⚠️ Read this first

- **This is an experimental, invitation-only private beta.** Do not redistribute
  the binaries, the seed list, or the invitation.
- **Mainnet is NOT released and cannot be launched by this build.**
- **Beta coins have no value** and **no guaranteed value, ever.**
- **Beta balances will NOT transfer to mainnet.** Per the
  [Fair-Launch-Policy](docs/Fair-Launch-Policy.md), mainnet will launch from a fresh,
  fair genesis with **no premine and no conversion/airdrop** of beta or testnet
  coins.
- The beta network is isolated and may be **reset at any time**; its data is
  disposable.

## What's new in RC2

### 🔒 Security hardening — audit finding **M-1 fixed** (P2P connection exhaustion)

RC2's headline change closes the one Medium networking finding from the
independent security review ([SECURITY-AUDIT.md](SECURITY-AUDIT.md)):

- **Before (RC1):** the P2P listener spawned one OS thread per inbound
  connection with **no cap** on concurrent connections — a connection/resource
  exhaustion DoS vector.
- **Now (RC2):** the accept loop enforces a **total** and a **per-IP** inbound
  connection cap *before* committing any resources. A connection over either cap
  is **closed immediately without spawning a worker thread**. Connection slots
  are released by RAII on every exit path (clean close, rejected handshake,
  malformed message, timeout, or a panic while serving), so a slot can never
  leak. Hitting a cap is **not** misbehavior and does **not** ban the peer.
  Outbound dials are accounted separately (counted, not capped).

**New defaults:**

| Limit | Default | Config key | CLI flag |
|---|---|---|---|
| Total inbound connections | **128** | `max_inbound_connections` | `--max-inbound` |
| Inbound connections per IP | **8** | `max_inbound_connections_per_ip` | `--max-inbound-per-ip` |

Both are validated at startup (each must be nonzero; per-IP ≤ total). Aggregate
counters are exposed on `GET /health` (`connections` object) and `GET /metrics`
(`veltris_p2p_*`) — **aggregates only, never a peer address**. See
[Metrics-Reference.md](docs/Metrics-Reference.md).

> **Local multi-node note:** because all loopback peers share `127.0.0.1`, the
> per-IP default of 8 can limit *local* dev clusters of more than 8 nodes on one
> host. Raise `max_inbound_connections_per_ip` for such setups. Real deployments
> (distinct IPs) are unaffected.

No consensus, PoW, difficulty, timestamp, wallet, storage, serialization, or
protocol-message behavior changed in RC2. RC2 is protocol-compatible with RC1 on
the beta network.

## Known remaining issues

- **M-2 (Medium, open): no block-timestamp bounds.** A miner can nudge the
  difficulty retarget within a bounded window (clamped to ±1 step per window).
  It **cannot** forge coins, PoW, or signatures. This is deferred to a
  coordinated consensus upgrade (it is not a beta hotfix) and is acceptable for
  an isolated, invitation-only beta. See [SECURITY-AUDIT.md](SECURITY-AUDIT.md).
- Low/Informational items (localhost-only unauthenticated RPC by design, no
  transaction chain-id domain separator, faucet has cooldowns/budget but no
  CAPTCHA, etc.) are tracked in [Known-Issues.md](docs/Known-Issues.md).
- **Residual for M-1:** the caps bound the connection *count*, not the connection
  *attempt rate*. A front-of-node firewall / rate-limiter is still recommended
  for any internet-exposed deployment.

## Certification soak status (honest disclosure)

- **The 72-hour certification soak has NOT been completed.** The prior official
  RC soak was stopped by the operator at **~12.74 hours** due to an operational
  constraint — **not a software failure**.
- The partial run was clean under heavy chaos: **292 fault injections
  (34 forced kills), 254 restarts, 0 crashes, 0 consensus violations, 0
  data-loss, GPU 100% participation / 0 deaths.**
- RC2 has passed the full pre-release validation battery (unit/integration tests,
  adversarial attack-sim including the new connection-limit scenarios, fuzz
  smoke, multi-node net-sim, and a live 3-node beta smoke) but a full 72-hour
  soak remains a pre-mainnet gate, not a private-beta gate.

## Platform status

- **Windows x86_64: validated** (this build).
- **Linux / Docker: NOT validated.** `deploy/` Linux assets are provided but have
  not been exercised on those OSes in-house. Validate on your target OS before
  relying on them.
- **CUDA GPU mining:** the GPU backend is proven bit-for-bit against the CPU
  reference and validated on an RTX 4060, but **CUDA correctness is
  hardware-dependent** — run `gpu-miner --verify-gpu` on your own hardware and it
  must print a `CUDA GPU ...` banner and `all vectors match` before you mine.
  Beta PoW is VeltrisHash; without a CUDA GPU, use the CPU `miner`.

## Upgrading from RC1

Prior RC1 users must **replace all binaries with RC2** (do not mix RC1 and RC2
binaries). Config and data directories are preserved. Follow
[BETA-RC2-UPGRADE-NOTES.md](BETA-RC2-UPGRADE-NOTES.md).

## Verifying your download

1. From the release directory, confirm every binary checksum:
   ```
   sha256sum -c SHA256SUMS.txt        # or: CertUtil -hashfile <file> SHA256
   ```
   Every line must report `OK`.
2. Verify the ZIP itself against the published `.sha256`:
   ```
   sha256sum -c veltris-v0.1.37-beta-rc2-windows-x86_64.zip.sha256
   ```
3. Cross-check `manifest.json` → `git_commit` matches the tagged commit,
   `version` is `v0.1.37-beta-rc2`, `mainnet_launchable` is `false`, and
   `connection_limits` shows `max_inbound_default: 128` / `max_inbound_per_ip_default: 8`.
4. After starting a node, confirm you are on the right chain:
   `GET /health` → `network` = `beta`, `chain_id` = `veltris-beta`.

## Reporting security issues

Report suspected security problems **privately** to the coordinator using the
process in [SECURITY-AUDIT.md](SECURITY-AUDIT.md) / the private beta channel —
**do not** open a public issue and **never** include a private key, wallet file,
or IP address in a report. Functional bugs go through
[BUG-REPORT-TEMPLATE.md](BUG-REPORT-TEMPLATE.md).
