# Veltris (VLTR) — Testnet Release Notes

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

**Version:** 0.1.37 · **Platform:** windows-x86_64 · **Protocol version:** 1
**Network:** `veltris-testnet` · **Genesis:** `0007b6aa3ef570a50f6058ebb987d8e2faa487192e5e5f37f171723980f043ce`

This is the first **public testnet release candidate**. Testnet coins have **no
value**. **Mainnet is not launchable** in this build.

---

## Features

- **Full node** — P2P networking, header-first sync, Merkle/SPV proofs,
  persistent O(1) balance/history indexes, mempool with anti-spam policy
  (min relay fee, per-address and global caps, fee eviction), peer misbehavior
  scoring with temporary bans, and inventory-based gossip.
- **Local block explorer** (HTML, no JS) with a node-status strip: software /
  build / protocol version, network, tip, chain work, uptime, peers, mempool,
  and readiness.
- **Mining**: CPU `miner`, a `pool` (share submission), and a CUDA `gpu-miner`
  for VeltrisHash, plus mining-template RPC for external miners.
- **Hardened testnet faucet** (`faucet serve`): per-address cooldown, per-IP
  cooldown, configurable max payout, and a daily budget, with clear rejection
  messages. (No CAPTCHA yet.)
- **Operations**: seed-node bootstrap, structured leveled logging with key
  redaction and file rotation, `GET /health` + `GET /ready`, startup safety
  refusals, and automatic index rebuild after an unclean shutdown.
- **Tooling**: `devnet` (local multi-node), `net-sim` (distributed resilience
  harness), `stress` (load), `veltrishash` (reference vectors/benchmark), and
  `package` (reproducible release assembly with checksums + manifest).

## Consensus

- **PoW (testnet):** SHA-256. Genesis/initial difficulty **3**, target block
  time **150 s**, retarget every **100 blocks**.
- **Supply:** max **42,000,000 VLTR**; **0 at genesis** (no premine); block
  reward **100 VLTR**. 1 VLTR = 100,000,000 Stardust.
  *(Superseded: builds after the later 40M exact-emission consensus change
  enforce a 40,000,000 VLTR cap, with the block subsidy ending after height
  940,000.)*
- **VeltrisHash** (memory-hard) runs on **devnet** only; it is **not** a testnet
  consensus rule in this release.
- **No consensus, PoW, difficulty, wallet-format, or protocol change** was made
  in this release relative to 0.1.36 — it is deployment, documentation,
  configuration, and operational hardening only.

## Known limitations

- **Windows x86-64 only** in this release. No Linux/macOS binaries yet.
- **Seed infrastructure is not provisioned** — the shipped seed configs contain
  **placeholder** hostnames. A public launch needs ≥3 real, geographically
  separated seeds before outside miners are invited.
- **GPU mining is VeltrisHash-only** (devnet today). On the SHA-256 testnet the
  `gpu-miner` intentionally refuses; use the CPU `miner` or `pool`.
- **GPU backend is host-dependent.** The CUDA backend was hardware-validated on
  an RTX 4060 (Phase 47); on a host without the CUDA toolkit, `gpu-miner` runs
  the (correct, slow) CPU fallback. Each operator should run `gpu-miner
  --verify-gpu` on their own hardware.
- **Reproducible builds are toolchain-pinned, not bit-for-bit** — the MSVC
  linker embeds timestamps/paths. `SHA256SUMS.txt` is authoritative per
  published release.
- **`git_commit` may read `unknown`** when built outside a populated git
  checkout; the `version` field remains authoritative.
- **RPC/explorer are unauthenticated** and bind to localhost by design — do not
  expose them.
- The **faucet has no CAPTCHA**; cooldowns + a daily budget are the only abuse
  controls so far.

## Upgrade notes

- Verify the new binaries against `SHA256SUMS.txt` before running (see
  [docs/Release-Verification.md](docs/Release-Verification.md)).
- `data_dir` and `wallet.json` carry over from 0.1.36: **protocol version (1)
  and the testnet genesis hash are unchanged**, so no resync or wallet migration
  is required.
- New optional flags: `faucet serve …` (hardened faucet); node keeps its
  existing `--seeds` / `--log-level` / `--log-file`.
- Always back up `wallet.json`; never wipe it. `data_dir` can be safely rebuilt
  from the network if needed.

## Testnet expectations

- Testnet is **public and resettable**. Coins are worthless; balances and history
  may be discarded on a future reset (announced in these notes).
- Expect experimental behavior, occasional resets, and breaking changes between
  versions. Do not build anything of value on testnet.
- Help wanted: run a node, mine, move coins, run the faucet, and report anything
  that misbehaves.

## Reporting bugs

Open an issue on the project's repository with:

- the `version` and `git_commit` from `GET /health`,
- your OS and hardware (and GPU/driver/CUDA versions for GPU issues),
- `--log-level debug` output around the problem,
- clear reproduction steps.

**Never** include your `wallet.json`, private key, or seed phrase in a report.

---

*Artifacts and checksums: `dist/0.1.37/windows-x86_64/` with `SHA256SUMS.txt`
and `manifest.json`.*
