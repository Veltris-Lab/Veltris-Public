# Veltris (VLTR) Public Testnet Launch Checklist

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

A gate-by-gate checklist for standing up the public testnet. Do not announce a
public testnet until every **MUST** item is checked.

---

## A. Build & release (MUST)

- [ ] `cargo build --release` is clean on the pinned toolchain.
- [ ] `cargo test` is green (all bins + lib).
- [ ] `package` produced `dist/<version>/windows-x86_64/` with all binaries,
      `SHA256SUMS.txt`, and `manifest.json`.
- [ ] Checksums verified on a **second machine** (see
      [`Release-Verification.md`](Release-Verification.md)).
- [ ] `manifest.json` shows the correct `version`, `git_commit`, `build_date`,
      `protocol_version`, and `mainnet_launchable: false`.
- [ ] Release binaries are published where operators can fetch them, with the
      checksums alongside.

## B. Network parameters frozen (MUST)

- [ ] Testnet `chain_id`, `network_magic`, `genesis_hash`, and
      `protocol_version` are final and match `manifest.json`.
- [ ] Testnet genesis block is deterministic and identical across all operators
      (verify `GET /health` `genesis_hash` matches on independent nodes).
- [ ] PoW algorithm and parameters for testnet are documented and stable.
- [ ] Difficulty schedule (`genesis_difficulty`, `target_block_time_secs`,
      `difficulty_window`) is intentional for a public network.

## C. Seed infrastructure (MUST)

- [ ] At least **two** seed nodes are running on stable hosts/DNS.
- [ ] Seed P2P ports are open to the internet; RPC/explorer are **not** exposed.
- [ ] Seed addresses are published and placed in `testnet.example.toml`.
- [ ] A fresh node started with only the seeds reaches
      `seeds: N attempted, ≥1 reachable, ≥1 peer learned` and syncs to tip.
- [ ] `/ready` returns 200 on the seeds.

## D. Safety & operations (MUST)

- [ ] Node refuses: wrong-network data dir, chain-identity/genesis mismatch,
      unsupported protocol version, duplicate local ports, occupied ports — each
      with a clear error.
- [ ] Ctrl+C cleanly stops node / devnet / net-sim / pool / miner / gpu-miner.
- [ ] Forced kill + restart leaves chain/index valid (index rebuilds if corrupt).
- [ ] Logs never contain private keys (redaction verified).
- [ ] `--log-file` rotates at the size cap.

## E. Resilience evidence (MUST)

- [ ] `net-sim --scenario full-suite` passes (normal, restart, partition-heal,
      competing-miners, malicious-peer, mempool-divergence, delayed-network).
- [ ] A multi-node run converges: same tip + chain work, agreeing balances and
      supply, malicious peer banned without partitioning honest nodes.

## F. Documentation (MUST)

- [ ] [`Testnet-Operator-Guide.md`](Testnet-Operator-Guide.md) published.
- [ ] [`Release-Verification.md`](Release-Verification.md) published.
- [ ] Security warnings (never share keys; keep RPC local) are prominent.
- [ ] A bug-reporting channel is documented.

## G. Nice-to-have (SHOULD)

- [ ] A faucet is running for testnet coins.
- [ ] A public explorer instance is available (read-only).
- [ ] Block/height dashboards for the seeds.
- [ ] GPU miner hardware-validated on at least one NVIDIA card (else document it
      as CPU-fallback only).

## H. Explicitly OUT of scope for testnet

- [ ] mainnet remains **not launchable** (`--network mainnet` refused).
- [ ] No real-value coins, exchanges, or bridges.

---

### Known remaining public-testnet blockers (fill in before launch)

1. Real seed-node hosts + DNS are not yet provisioned (placeholders only).
2. GPU miner hardware validation is environment-dependent (BLOCKED unless the
   CUDA backend is compiled and `--verify-gpu` passes on the target host).
3. Reproducible builds are toolchain-pinned, not bit-for-bit (MSVC linker).
