# Release Process

> **For the current node stack (`veltris-node`, `veltris-ops`,
> `veltris-faucet`), the authoritative procedure is
> [release/Release-Checklist.md](release/Release-Checklist.md).** This page
> describes the prototype stack's release (`package` binary, `dist/<version>/`).

How Veltris testnet releases are cut. Non-consensus changes ship in ordinary
releases; consensus-affecting changes additionally follow
[GOVERNANCE.md](../GOVERNANCE.md).

## Versioning

- Format: **`vMAJOR.MINOR.PATCH-testnet`** (e.g. `v0.2.0-testnet`).
- Pre-1.0: interfaces may change; increment MINOR for features, PATCH for fixes.
- The `Cargo.toml` version tracks the release number.
- **There is no mainnet release.**

## Artifact naming

- Per-platform directory: `dist/<version>/<platform>/`
  (e.g. `dist/0.2.0/windows-x86_64/`). Linux artifacts, once validated, use
  `linux-x86_64`.
- Each release attaches: the binaries, `SHA256SUMS.txt`, `manifest.json`,
  release notes, upgrade notes, known limitations, relevant example configs, and
  the `docs/` set (the `package` binary assembles these).

## Cutting a release

1. Ensure `main` is green in CI and the [CHANGELOG](../CHANGELOG.md) `Unreleased`
   section is complete.
2. Bump the version in `Cargo.toml`; move `Unreleased` → the new version in the
   changelog.
3. Build and package:
   ```bash
   cargo build --release
   cargo run --release --bin package -- --out dist
   ```
4. **Verify checksums** locally (see [Release-Verification](Release-Verification.md)).
5. Write the **release notes** (from `.github/RELEASE_TEMPLATE/release-notes.md`)
   and **upgrade notes** (from `.github/RELEASE_TEMPLATE/upgrade-notes.md`).
6. Tag `vX.Y.Z-testnet` and create the GitHub Release, attaching the packaged
   artifacts and notes. GitHub auto-generates categorized notes per
   [`.github/release.yml`](../.github/release.yml).

## What a release must include

- binaries + `SHA256SUMS.txt` + `manifest.json`
- release notes + upgrade instructions
- known limitations ([KNOWN-LIMITATIONS.md](../KNOWN-LIMITATIONS.md))
- relevant configs and docs

## Release maintainer

For each release, one maintainer owns the changelog, version, build, checksums,
notes, and publication (see [Community](Community.md) and [Governance](../GOVERNANCE.md)).
