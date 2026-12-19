# E2 — Linux release-bundle validation

**Result: PASS, 12/12 gates.** Executed 2026-10-21 on the local Debian 13 VM
`veltris-m3b-deb13`.

This closes gate **E2** of
[Launch-Gate-Rebaseline-2026-10-21.md](Launch-Gate-Rebaseline-2026-10-21.md):
*"Linux validation of the release bundle (A3 / A11 / C4) has not been run on a
real Linux host."* It has now.

## What exactly was validated

| | |
|---|---|
| Source commit | **`7913a49b8b92b1b22e0f624f443ad6e151a642b3`** (`reconcile/m10.3-launch-docs`) |
| Version produced | **0.1.37** |
| Default network of the bundle | `veltris-private-testnet-1` — the public profile remains launch-locked |
| Toolchain | cargo/rustc **1.97.0**, exactly the pin in `rust-toolchain.toml` |
| Host | `veltris-m3b-deb13`, Debian 13, local VM. No paid host, no cloud |

**This validates commit `7913a49` and nothing else.** See *Scope and what this
does not cover* below before relying on it for any later release candidate.

## Gate-by-gate results

| # | Requirement | Result |
|---|---|---|
| 1 | Source commit, clean checkout | **PASS** — `7913a49b8b92b1b22e0f624f443ad6e151a642b3`, no tracked changes, no submodules |
| 2 | Source archive including build inputs | **PASS** — `git archive` of 7913a49, 1002 entries; `Cargo.lock`, `rust-toolchain.toml`, `build.rs` and the scripts all included |
| 3 | Archive hash and credential scan | **PASS** — `49731923…29e62`. No `.vwlt`, `.key`, `.pem` or `.env`, no tokens. One content hit was `check-release-tooling.sh` generating **fake** minisign fixtures to prove signing fails safe — benign, verified by reading it |
| 4 | Read-only ISO | **PASS** — `veltris-src-7913a49.iso`, 2,842,624 B, `60956275…2d2a` |
| 5 | Independent ISO verification | **PASS** — mounted on Windows, CDFS label `VELTRIS_SRC`, archive hash re-matched |
| 6 | Original medium recorded, then swapped | **PASS** — original medium `485c426a…`, `veltris-preview-0.1.38-preview.1`, recorded with its own SHA-256 **before** the swap |
| 7 | Mount read-only, verify, extract isolated | **PASS** — `sha256sum -c` both **OK**; extracted only to `~/m10-validate/`, 930 files |
| 8 | Approved toolchain, source identity | **PASS** — cargo/rustc 1.97.0; source matches 7913a49 |
| 9 | Packaging, provenance, checksums, compatibility, docs | **PASS** — detail below |
| 10 | Evidence preserved | **PASS** — 210 MB under `~/m10-validate/`: `build.log`, `package.log`, `dist/`, source tree |
| 11 | Original DVD restored | **PASS** — `485c426a…` reattached and verified |
| 12 | Clean shutdown | **PASS** — `systemctl poweroff`, not forced |

## Artifact hashes

```
archive   veltris-testnet-0.1.37-linux-x86_64.tar.gz
          410fcb3f0026ca0f8aafd0b3c124346c38de109ae668e63e49d856c5729f5132

veltris-node        734de53769f4c9aca340e5e584c4de6611fb0e49b406af7e00367a16da237f62
veltris-ops         1462c61abd5fdff467e8b08429bdfee46c5a904e3aceacd86da45a8b1fafcd23
veltris-faucet      224b883e6c6c7afc47a19fed4913633f16d8088cae1171487437ed7213aa81fa

source fingerprint  9087cb0825e4cf6e482dbeaf5f1bb42de12df017b902cdf4c983a890d8a17e57
```

## Gate 9 detail

- **Build**: privacy scan clean — 3 artifacts, 11 needles.
- **Package**: **47 checksummed files, 0 missing documents**; the shipped
  configuration template was accepted by the bundled `veltris-node check`;
  **49 files privacy-clean, 49 carry no private key**.
- **Checksums**: manifest and bundle both verified — `MANIFEST_RC=0`,
  `BUNDLE_RC=0`, all three binaries `OK`.
- **Compatibility**: the binaries are ELF 64-bit PIE x86-64 linking only
  `libc`, `libgcc_s` and `ld-linux`, so they are portable across Debian-family
  hosts without bundled runtime dependencies.

## Provenance notes — stated, not glossed

Two things in the bundle look like defects and are not:

1. **`BUILD-COMMIT.txt` records `commit unknown / tree unknown`.** The tarball
   carries no `.git` directory, by design, so the script cannot read a commit
   and falls back to the source fingerprint
   (`9087cb08…d8a17e57`). That fingerprint is the provenance anchor for this
   bundle.
2. **The bundle is marked UNSIGNED**, with the text *"integrity only, not
   authenticated. Sign it with scripts/sign-release.sh before publishing."*
   That was correct at the time: no production signing key existed on
   2026-10-21. One has since been created and its paper backup verified
   (2026-10-22), but **this bundle was never signed** and the marker stands.

### Version discrepancy — open

The bundle reports **0.1.37**, matching `Cargo.toml` at 7913a49. The transfer
medium already present on the VM was labelled **`veltris-preview-0.1.38-preview.1`**.
So the reconciled branch builds an **older** version string than a preview
produced earlier. This is not a validation failure and does not affect any gate
result, but the version likely wants bumping before a real release.

## Scope and what this does not cover

This is the part that matters for anyone reading it later.

- **It validates commit `7913a49` only.** Any later commit needs its own run.
- **It does not cover `codex/e3-release-readiness`.** That branch is based on
  7913a49 and adds five commits (`e8e18bf`, `3bfda17`, `b220a73`, `cfdeaac`,
  `20e9280`) which **modify the very tooling this gate exercised** — including
  `scripts/build-release.sh`, `scripts/package-testnet.sh`,
  `scripts/build-release.ps1`, `scripts/package-testnet.ps1` and
  `docs/release/Verifying-Downloads.md`. **E2's PASS does not transfer to that
  branch.** A release candidate built from it requires E2 to be re-run.
- **It does not establish authenticity.** The bundle is unsigned; see
  [Release-Authentication.md](Release-Authentication.md). Signing is a separate
  gate and a separate owner authorization.
- **It does not establish reproducibility.** Rebuilding the same commit on the
  same toolchain and comparing hashes is
  [Reproducible-Builds.md](Reproducible-Builds.md), gate M7.4, and was not part
  of this run.
- **It is a single-host result.** One Debian 13 VM. The ELF linkage above is the
  basis for expecting portability across Debian-family hosts; that expectation
  was not itself tested on another distribution.
- **Windows bundle validation is not covered here.** E2 as scoped in the
  re-baseline is the Linux bundle.

## Safeguards observed during the run

Recorded because the run happened on a VM holding earlier milestone state:

- Snapshots `M3B-Before-Preview-20261016` and `M3B-Preview-5Blocks-20261017`
  intact — none restored, none deleted.
- `/usr/local/bin/veltris-node` unchanged (Sep 26 18:19, root-owned).
- `~/veltris-operator-a` (Oct 5) and `~/veltris-release-validation` (Oct 3)
  untouched.
- One pre-existing veltris service left running; it was not stopped.
- Networking unchanged, no credentials installed, no consensus, genesis or
  launch-lock change, nothing published, no key generated.
- The original DVD medium was recorded by hash before the swap and restored and
  re-verified afterwards (gates 6 and 11).

## Evidence sources

Stated plainly so the provenance of this document is auditable:

| Source | What it supports | Status |
|---|---|---|
| Session transcript of the 2026-10-21 run | the gate table, artifact hashes, gate-9 counts, provenance notes | **primary record.** The run was reported in-session and not written to a file at the time; this document is that report, transcribed |
| `~/m10-validate/` on `veltris-m3b-deb13` | `build.log`, `package.log`, `dist/`, extracted source — 210 MB | **on the VM, not re-read for this document.** The VM was not reopened |
| `rust-toolchain.toml` at 7913a49 | toolchain pin `1.97.0` | **re-verified** from the repository while writing this |
| `Cargo.toml` at 7913a49 | version `0.1.37` | **re-verified** |
| `scripts/{build-release,package-testnet,sign-release,check-release-tooling}.sh` at 7913a49 | the scripts exercised all existed at that commit | **re-verified** |
| VirtualBox `VMStateChangeTime` for `veltris-m3b-deb13` | clean shutdown `2026-10-21T19:03:16Z`, still `poweroff` | **re-verified** |

Nothing in this document was reconstructed by inference. Where a figure could
not be re-checked against the repository or the hypervisor, it is reproduced
from the run report as written at the time, and the table above says so.

## Related

- [Launch-Gate-Rebaseline-2026-10-21.md](Launch-Gate-Rebaseline-2026-10-21.md) — E2 as a gate
- [Release-Authentication.md](Release-Authentication.md) — why unsigned is not authenticated
- [Reproducible-Builds.md](Reproducible-Builds.md) — the separate gate this does not cover
- [M3B-Linux-Validation-Report.md](M3B-Linux-Validation-Report.md) — the earlier deployment validation on the same host
