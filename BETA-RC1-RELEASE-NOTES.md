# Veltris (VLTR) — Private Beta Release Candidate `v0.1.37-beta-rc1`

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](docs/testnet/Mine-VLTR.md).

**Private, invitation-only. Do not distribute publicly. The GitHub repository
remains private.** This is a pre-release for trusted testers to exercise mining
on the isolated `beta` network. It is **not** a mainnet or public-testnet
launch.

> **Beta coins are test-only** and will never become public-mainnet balances.
> See [docs/Fair-Launch-Policy.md](docs/Fair-Launch-Policy.md).

## Beta network identity

| Field | Value |
|---|---|
| Network | `beta` |
| Chain ID | `veltris-beta` |
| Network magic | `0x564C5442` ("VLTB") |
| Genesis timestamp | `1760000000` (UTC) |
| **Genesis hash** | `00e0a94c27d5771bcbe289e48cc29da8b5f3d865e66ec9fb8dc03a2aad9805f8` |
| Default P2P / RPC / explorer ports | `9633 / 8945 / 8950` |
| PoW algorithm | VeltrisHash v1 (memory-hard) |
| VeltrisHash params | scratchpad 64 KiB, 32 iterations |
| Genesis difficulty / block time / retarget | `2` / `30s` / `20 blocks` |
| Max supply / Stardust | `42,000,000 VLTR` / `100,000,000` per VLTR *(superseded later: 40,000,000 VLTR, subsidy ends after height 940,000)* |

Confirm identity before mining: `node status --rpc 127.0.0.1:8945` must show
`network "beta" (chain_id "veltris-beta")` and the genesis hash above. Beta data
can never load as devnet/testnet/mainnet (verified by `tests/cross_network.rs`).

## Supported platforms

- **Windows x86-64** (this build). CPU mining and NVIDIA/CUDA GPU mining.
- Linux/Docker artifacts are provided in `deploy/` but **not validated** in this
  build. AMD / non-CUDA GPUs run the **CPU fallback** (please report your model).

## Contents (built with `package --beta`)

`node`, `miner`, `gpu-miner`, `pool`, `faucet`, `wallet_gen`, `devnet`,
`stress`, `net-sim`, `veltrishash` + `SHA256SUMS.txt`, `manifest.json`
(`private_beta: true`), `beta.example.toml`, `BETA-SEEDS.example.toml`,
`PRIVATE-BETA-INSTRUCTIONS.md`, `BUG-REPORT-TEMPLATE.md`, `deploy/`, and the full
`docs/` set (tester/coordinator/security/telemetry/exercise/triage guides,
fair-launch policy, seed deployment, genesis-ceremony template).

## Checksum verification

Verify every binary before running (see
[docs/Private-Beta-Tester-Guide.md](docs/Private-Beta-Tester-Guide.md) §1):

```powershell
Get-Content SHA256SUMS.txt | ForEach-Object {
  $p = $_ -split '\s+'
  if ($p.Count -ge 2) {
    $have = (Get-FileHash $p[1] -Algorithm SHA256).Hash.ToLower()
    if ($have -ne $p[0].ToLower()) { "MISMATCH $($p[1])" } else { "ok $($p[1])" }
  }
}
```

The authoritative checksums are in the bundle's `SHA256SUMS.txt`, and the build
version + commit are in `manifest.json` (`version`, `git_commit`).

## Known limitations

- Storage **v1 is the default**; v2 is opt-in and still under certification
  (the 24-hour v2 soak is **not** complete). See
  [docs/Storage-v2.md](docs/Storage-v2.md).
- GPU mining is validated only against the **CPU fallback** here; real CUDA
  hardware validation is a beta exercise (B2).
- Seed endpoints in the shipped templates are **placeholders** — the real
  private seed list is distributed out of band.
- Orphan/reorg rate and active-miner counts are **best-effort estimates** (not
  directly exposed by RPC).

## Rollback / reset

- **Per-node:** stop the node, delete/archive your beta data dir, restart to
  re-sync ([Tester Guide](docs/Private-Beta-Tester-Guide.md) §13).
- **Network-wide (coordinator):** `deploy/beta-reset.ps1` archives chain data,
  preserves logs without secrets, and verifies cross-network rejection. It does
  **not** generate a mainnet genesis.
- **Storage v2:** `node migrate-storage --data <dir> [--dry-run|--rollback]`.

## Fair-launch statement

The public network will launch from a **fresh genesis** with **no premine**, no
founder allocation (unless separately and publicly disclosed), and **no
privileged mining key**. No prior chain — including this beta — is imported; beta
balances do **not** carry over. Everyone receives the same public binaries and
mining rules at launch. Full policy:
[docs/Fair-Launch-Policy.md](docs/Fair-Launch-Policy.md).

## Distribution

Prepare as a **private GitHub pre-release** (tag `v0.1.37-beta-rc1`, repo
private) or distribute out of band to invited testers. Do not publish a public
release or announcement.
