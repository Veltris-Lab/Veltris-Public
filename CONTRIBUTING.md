# Contributing to Veltris

Thanks for your interest in Veltris (VLTR)! This is experimental, community-driven
pre-release software. **There is no mainnet.** The public testnet,
`veltris-public-testnet-1`, ran from 2026-11-04 and stopped on 2026-12-05 with a
last recorded height of 1; it is not running now, and its current state cannot be
verified from outside the project. See the
[README](README.md#current-status) and the operational record in
[docs/public/prepared-2026-12-15/](docs/public/prepared-2026-12-15/).

**There has been no independent external security audit.** Contributions of
code, docs, testing, independent review, and operational feedback are all
welcome.

## Ground rules

- Be respectful — see the [Code of Conduct](CODE_OF_CONDUCT.md).
- **Never** commit private keys, wallet files (`wallet.vwlt`, `wallet.json`),
  node data, or logs (they are gitignored — keep it that way).
- **Keep your own identity out of the tree.** No absolute paths from your
  machine, user or host names, or personal e-mail addresses in code, docs, test
  fixtures or logs you paste. Use placeholders such as `/home/<user>`.
- **Do not report security vulnerabilities in public issues or PRs.** Use the
  private process in [SECURITY.md](SECURITY.md).

## What must not change without the governance process

Veltris is a consensus system. The following are **frozen** except via the public
process in [GOVERNANCE.md](GOVERNANCE.md) (specification → review → testnet
validation → coordinated release):

- consensus rules & chain validation
- VeltrisHash outputs / proof-of-work rules
- difficulty schedule
- supply & block rewards
- block or transaction serialization
- wallet format & cryptography
- P2P protocol behavior & protocol version

Docs, tooling, tests, CI, observability, and non-consensus refactors do **not**
require this process.

## Development setup

**Prerequisites:** [Rust](https://rustup.rs) stable (edition 2024). Optional CUDA
toolkit for GPU work. Platform build notes:
[Build-Windows](docs/Build-Windows.md) · [Build-Linux](docs/Build-Linux.md).

```bash
git clone <repository URL> veltris
cd veltris
cargo build --release --locked
cargo test --locked
```

The node stack a release ships (`veltris-node`, `veltris-ops`,
`veltris-faucet`) is built with `./scripts/build-release.sh` (Linux) or
`./scripts/build-release.ps1` (Windows); see
[Reproducible-Builds](docs/release/Reproducible-Builds.md).

## Before you open a pull request

Run these locally (CI runs the same):

```bash
cargo fmt --all                 # format (CI checks with --check)
cargo check --all-targets
cargo test
cargo build --release
target/release/fuzz-smoke       # quick fuzz smoke
target/release/attack-sim       # adversarial checks
```

- Keep changes focused; one logical change per PR.
- Match the **surrounding code style** (comment density, naming, idioms).
- Add or update **tests** for behavior changes.
- Update **docs** when you change a user-facing surface. If you change a
  command or flag of `veltris-node`, `veltris-ops` or `veltris-faucet`, run
  `scripts/verify-docs.sh` (or `.ps1`); it regenerates nothing unless asked and
  fails when the documentation and the binaries disagree.
- Write a clear PR description (the template will guide you). Link related issues.

## Commit & PR conventions

- Small, reviewable commits with descriptive messages.
- PR titles: `area: short summary` (e.g. `rpc: add /mempool/stats`).
- CI must be green. GPU/CUDA validation is manual/self-hosted (see
  [docs/Testing.md](docs/Testing.md)); GitHub-hosted runners have no GPU.
- Contributors may use a pseudonym. Configure the name and e-mail your commits
  carry before your first commit — GitHub offers a `noreply` address for this.

## Labels & good first issues

Look for `good first issue` and `help wanted`. See the label taxonomy in
[docs/Community.md](docs/Community.md).

## Reporting bugs & requesting features

Use the GitHub issue templates (bug / feature / performance regression /
documentation). Include your OS, build version (`veltris-node version`) and commit,
the exact command line, and logs with any addresses redacted.

## License of contributions

By contributing, you agree your contributions are licensed under the project's
[MIT License](LICENSE).
