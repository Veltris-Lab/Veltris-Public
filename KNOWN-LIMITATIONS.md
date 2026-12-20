# Veltris — Known Limitations

## Scope
- **No mainnet.** Testnet VLTR is test currency: it does not carry over to any
  mainnet, and test networks can be reset.
- **The public testnet launched and is currently suspended, pending
  restoration.** Its genesis exists and its chain is recovered; see
  [Restoration status](#restoration-status-2026-12-20) below. The earlier text
  here — that the network "has not launched" and that "its genesis and seed list
  do not exist yet" — was left behind by events and is corrected.
- **No independent external security audit** has taken place. The invitation in
  [SECURITY.md](SECURITY.md) is open and remains open: nothing in this file, and
  nothing in the restoration work, is an independent review.

## Restoration status (2026-12-20)

The public testnet `veltris-public-testnet-1` ran, was suspended, and its chain
has been recovered and verified. **It has not been restarted.** What is
established, and what is not:

**Established by measurement.**
- The recovered chain is the historical one: genesis
  `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`, height 1,
  tip `00a316c1f3fb42fbef3b8514dbcf2eda35450648721418597c5843bd66a8e5d0`,
  recorded issuance 10,000,000,000 stardust (100 VLTR), no premine.
- Every block body verifies against its header, and replaying the economic
  branch from genesis reproduces the persisted UTXO state and issuance
  (`veltris-node verify-chain`, added for exactly this purpose).
- A restored node starts, stops and restarts on a copy of that chain without
  changing a byte of it, with mining off and peers empty.

**Not established, and not claimed.**
- No independent acceptance of any of the above. One operator measured it.
- No mainnet readiness. Mainnet is not authorized and has no date.
- Public onion reachability: unrun. The procedure exists; the service does not.
- A feature-enabled (`experimental-ap1`) build has **no acceptance run of its
  own**; the project's own guard test `this_test_run_itself_has_ap1_off` fails
  by design when the feature is on, precisely to say that a feature-enabled
  build is **not** the release configuration.

**Corrections this work produced**, both of which are in this repository:
- The block-body store treated corruption of a committed record as a torn tail
  and **truncated the file, destroying that body and every body after it**,
  silently. One flipped byte reduced a 349-byte store to a 12-byte file header
  while the node started and reported the correct height and tip. Corrected;
  three regression controls added.
- On Unix, `init` created its data directory at 0755, and the volatile-backup
  warning never fired at all because it only recognised Windows' temporary
  directory. Both corrected.

## Continuous integration

CI runs on this repository (Linux and Windows). **It is not green.** It was
enabled for the first time on 2026-12-20, having never run before, and the
first run failed five of eight jobs. The source did not compile on Linux at all
until then, so no Rust test had ever executed on that platform. Current state
and the remaining failures are visible in the Actions tab; they are being worked
through and are not hidden. A reviewer should assume any job not currently
passing is a real, open item.

## The current node stack (`veltris-node`, `veltris-faucet`, `veltris-ops`)

The authoritative list is
[docs/testnet/Public-Testnet-Guide.md](docs/testnet/Public-Testnet-Guide.md)
§9. In short:

- `veltris-public-testnet-1` (fair launch: no premine, no faucet or creator
  allocation) **has its genesis and is the default network**; the node no longer
  refuses it. It still has no independent seed operators — the seed list ships
  empty and peers must be supplied explicitly.
- `veltris-private-testnet-1` is a closed test network: its faucet key is
  published, its difficulty is trivial, and it has no seed nodes.
- No automatic peer discovery: nodes use the seed list the release carries and
  the peers they are given
  ([Static-Bootstrap-Policy](docs/testnet/Static-Bootstrap-Policy.md)).
- Mining is built-in CPU mining on one core; no GPU or pool mining interface.
- The wallet lives in the node: one key, no HD derivation. It can be encrypted
  at rest with a passphrase, **on Windows as well as Unix** — the earlier "not
  yet on Windows" is out of date. A Veltris wallet has **no seed phrase**: the
  wallet file is the only copy, which is why `wallet verify-backup` exists.
  Deterministic (HD) derivation exists only on an isolated branch that has not
  been reviewed, is not in this repository, and is not what a restored node
  runs.
- The passphrase is never read from an argument, an environment variable,
  `node.toml`, or the network: only `--passphrase-fd`, the systemd credential
  `veltris-wallet-passphrase`, or a no-echo terminal prompt.
- Linux x86_64 is the only platform of the initial public release. Windows
  builds and runs, and is the platform most of the test evidence comes from.
- Every P2P protocol is plaintext. Onion transport is available for OUTBOUND
  dialling (`[tor.dial]`). **Inbound onion admission in-process
  (`[tor.ingress]`) is EXPERIMENTAL and every reviewed build refuses it**, by
  design: "a configuration key is not how an unreviewed network surface gets
  turned on." Accepting inbound onion peers requires the Tor daemon's own
  hidden-service mapping onto the node's loopback port, which is the supported
  route and is not the same thing as enabling the ingress.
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
