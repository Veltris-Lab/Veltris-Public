# Veltris — Private Beta RC3 Release Notes

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

**Version:** `v0.1.37-beta-rc3`
**Source commit:** pinned in `manifest.json` → `git_commit` (a docs/package-only
successor of the new-user-launcher commit `c0d8c42`); the annotated tag
`v0.1.37-beta-rc3` points to it.
**Build date:** 2026-07-17
**Platform:** Windows x86_64
**Network:** `beta` (isolated, invitation-only) · PoW: VeltrisHash · Protocol version 1
**Distribution:** private, invitation-only

---

## ⚠️ Read this first

- **This is an experimental, invitation-only private beta.** Do not redistribute
  the binaries, the seed list, or the invitation.
- **Mainnet is NOT released and cannot be launched by this build.**
- **Beta coins are test-only and have no value** — now or later.
- **Beta balances will NOT transfer to mainnet.** Per the
  [Fair-Launch-Policy](docs/Fair-Launch-Policy.md), mainnet launches from a fresh,
  fair genesis with **no premine and no conversion/airdrop** of beta or testnet
  coins.

## What's new in RC3 — the beginner launcher

RC3 makes Veltris usable by someone with zero prior knowledge, via a new
`veltris` command that wraps the existing tools. **No consensus, PoW, difficulty,
timestamp, wallet, storage, serialization, protocol, or networking behavior
changed** — this is a usability layer on top of the same node.

- **One-command startup** — `veltris start` creates the home folder, config, and
  wallet on the first run (explaining each step), then starts the node.
- **Status screen** — sync, height, peers, hashrate, wallet balance, mining
  status, CPU/GPU, uptime, and version, live via `veltris status` (or during
  `veltris start`).
- **Doctor diagnostics** — `veltris doctor` checks config, ports, GPU, wallet,
  storage, network, permissions, disk, and the system clock, printing
  **PASS / WARN / FAIL**.
- **Mining made simple** — `veltris start --mine cpu` (or `--mine gpu`), and a
  first-time guide via `veltris mine`.
- **Recovery guidance** — if the node stops unexpectedly, `veltris` prints exactly
  how to recover (check the log, run doctor, restart).
- **Friendlier output** — colorized logs (respecting `NO_COLOR`/`--no-color`),
  clear one-line errors, and **no stack traces unless `VELTRIS_DEBUG=1`**.

Your **private key is never printed** to the console or logs — only your wallet
address is shown. The generated `wallet.json`/`veltris.toml` stay in your local
home folder and are **not** part of the release package.

Experienced operators can keep using `node`, `miner`, `gpu-miner`, and `pool`
exactly as before — the launcher only adds a friendlier front door.

See [New-User-Guide.md](docs/New-User-Guide.md) for the full walkthrough.

## Security & known issues

- Audit finding **M-1 (unbounded inbound P2P connections) remains fixed** —
  inbound connection caps (default **128** total / **8** per IP) are enforced.
  See [SECURITY-AUDIT.md](SECURITY-AUDIT.md).
- **M-2 (no block-timestamp bounds)** is still open (bounded difficulty
  time-warp; cannot forge coins/PoW/signatures) — deferred to a coordinated
  consensus upgrade, acceptable for an isolated beta.
- Other Low/Informational items are tracked in [Known-Issues.md](docs/Known-Issues.md).

## Certification soak status (honest disclosure)

The **72-hour certification soak has NOT been completed.** The prior official run
was stopped by the operator at ~12.74 hours for an operational reason (not a
software failure), and was clean under heavy chaos. RC3 passed the full
pre-release validation battery (tests, adversarial attack-sim, fuzz smoke,
multi-node net-sim, a live 3-node beta smoke, and stress), but a full 72-hour
soak remains a pre-mainnet gate, not a private-beta gate.

## Platform status

- **Windows x86_64: validated** (this build).
- **Linux / Docker: NOT validated** in-house.
- **CUDA GPU mining** is hardware-dependent — run `gpu-miner --verify-gpu` on your
  own hardware; without a CUDA GPU, mine on CPU.

## Upgrading from RC2

Replace **all** binaries with RC3 (the new `veltris.exe` is added; the rest are
rebuilt at the same commit). Config and data directories are preserved. Follow
[BETA-RC3-UPGRADE-NOTES.md](BETA-RC3-UPGRADE-NOTES.md).

## Verifying your download

1. Verify every binary:
   ```
   sha256sum -c SHA256SUMS.txt        # or: CertUtil -hashfile <file> SHA256
   ```
2. Verify the ZIP itself:
   ```
   sha256sum -c veltris-v0.1.37-beta-rc3-windows-x86_64.zip.sha256
   ```
3. Cross-check `manifest.json`: `version` = `v0.1.37-beta-rc3`,
   `mainnet_launchable` = `false`, `launcher_included` = `true`,
   `shipped_binary_count` = `11`, and `connection_limits` = 128 / 8.
4. After starting, confirm the chain: `GET /health` → `network` = `beta`,
   `chain_id` = `veltris-beta` (or simply run `veltris status`).

## Reporting security issues

Report suspected security problems **privately** to the coordinator — do not open
a public issue, and never include a private key, wallet file, or IP address.
Functional bugs go through [BUG-REPORT-TEMPLATE.md](BUG-REPORT-TEMPLATE.md).
