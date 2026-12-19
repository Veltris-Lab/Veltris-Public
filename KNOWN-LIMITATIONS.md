# Veltris — Known Limitations

## Scope
- **No mainnet, and the public testnet has not launched.** Its genesis and seed
  list do not exist yet. Testnet VLTR is test currency: it does not carry over
  to any mainnet, and test networks can be reset.
- **No independent external security audit** has taken place.

## The current node stack (`veltris-node`, `veltris-faucet`, `veltris-ops`)

The authoritative list is
[docs/testnet/Public-Testnet-Guide.md](docs/testnet/Public-Testnet-Guide.md)
§9. In short:

- `veltris-public-testnet-1` (fair launch: no premine, no faucet or creator
  allocation) waits for its genesis ceremony and its independent seed
  operators; until then the node refuses it.
- `veltris-private-testnet-1` is a closed test network: its faucet key is
  published, its difficulty is trivial, and it has no seed nodes.
- No automatic peer discovery: nodes use the seed list the release carries and
  the peers they are given
  ([Static-Bootstrap-Policy](docs/testnet/Static-Bootstrap-Policy.md)).
- Mining is built-in CPU mining on one core; no GPU or pool mining interface.
- The wallet lives in the node: one key, no HD derivation. It can be encrypted
  at rest with a passphrase (not yet on Windows).
- Linux x86_64 is the only platform of the initial public release.
- Every P2P protocol is plaintext.
- Behaviour across real NAT routers and the open internet is not yet validated.
- No published release and no release-signing key yet
  ([Release-Authentication](docs/release/Release-Authentication.md)).
- Validated on Debian 13 (M3B). Windows 11 was validated in Phase 126, before
  the M3R process-lock change; Windows runtime behaviour since M3R is a known
  unvalidated item until the Windows runtime battery runs
  ([Release-Checklist](docs/release/Release-Checklist.md) §I). Other platforms
  are untested.

## The prototype stack (`node`, `miner`, `gpu-miner`, `pool`, `veltris`)

The rest of this file describes the earlier prototype stack, as of its
Phase 59 testnet package, updated where noted.

## Storage
- **Storage v2 (append-only `blocks.dat`) is the default** since the RC3
  readiness work, and passed its 72-hour certification soak on 2026-09-22
  ([report](docs/release/Storage-v2-72h-Certification-2026-09-22.md)).
- **Storage v1 (`chain.json`)** remains available (`--storage-format v1`). It
  rewrites the whole chain file per accepted block (O(n) disk writes) — fine at
  testnet scale, not intended for very large chains.
- Storage v2 startup reconstructs the active chain from `blocks.dat` (O(n)); a
  chainstate snapshot for O(1) warm start is deferred.

## Networking / RPC
- RPC, explorer, and faucet servers **bind `127.0.0.1` with no authentication**.
  Public exposure requires your own reverse proxy (TLS, auth, rate limiting).
- **IPv6:** seed/peer addresses accept bracketed IPv6 and DNS names; the node's
  own listener binding is OS/config dependent — verify dual-stack on your host.
- Under sustained aggressive external-miner RPC polling, a node's socket handle
  count can rise (CLOSE_WAIT churn). Mitigated (GPU-miner poll throttle + RPC
  worker pool); if you push extreme poll rates, front the RPC with a keep-alive
  reverse proxy.

## Metrics
- `veltris_process_resident_bytes` is emitted only on Linux (via `/proc`). On
  Windows, use a host exporter for process RSS.
- `veltris_chain_work` is a float and loses integer precision past 2⁵³; use
  `/health.chain_work` (decimal string) for exact values.

## Deployment assets
- The prototype's `deploy/` assets (Dockerfile, docker-compose, beta seed
  scripts) were authored and reviewed but **not built or run**. Build and
  smoke-test them on your target platform. (The current node's
  `deploy/testnet/` assets are a different set, validated on Debian 13, and on
  Windows 11 before M3R; see the platform note above.)

## Explorer
- The explorer serves an HTML UI; the richer dashboard/search experience is
  driven by the JSON data endpoints (`/network`, `/blocks/recent`, `/history/*`,
  `/mempool/stats`, `/hashrate`). Some visualizations may be minimal.

## Faucet
- CAPTCHA/anti-abuse is a **disabled-by-default** pluggable abstraction; wire a
  real provider before running a widely-advertised public faucet.
