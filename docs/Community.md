# Community

How the Veltris community is organized on GitHub.

## Discussions
Recommended GitHub Discussions categories:

- **Announcements** — releases and important news (maintainer-posted).
- **General** — anything else.
- **Development** — code, design, PRs.
- **Mining** — CPU mining, difficulty, rewards.
- **GPU Mining** — CUDA, hashrate, tuning.
- **Nodes** — running/operating nodes, seeds.
- **Wallets** — wallet usage and integration.
- **Pools** — running and using pools.
- **Testnet** — testnet status and coordination.
- **Ideas** — proposals and feature brainstorming.

Security vulnerabilities do **not** go in Discussions — use
[../SECURITY.md](../SECURITY.md).

## Label taxonomy
`bug`, `security`, `performance`, `documentation`, `good first issue`,
`help wanted`, `consensus`, `networking`, `wallet`, `mining`, `gpu`, `rpc`,
`explorer`, `storage`, `testnet`, `platform-windows`, `platform-linux`.

## Issue triage policy
1. New issues are labelled by area and type within a few days (best effort).
2. `security` never uses the public tracker — redirect to the private process.
3. `consensus`-labelled changes follow [../GOVERNANCE.md](../GOVERNANCE.md).
4. Duplicates are linked and closed; unreproducible reports ask for details and
   are closed if stale.
5. `good first issue` / `help wanted` are curated for new contributors.

## Contributor recognition
Contributors are credited in release notes and via GitHub's contributor graph.
Sustained, high-quality contributors may be invited as maintainers
([../GOVERNANCE.md](../GOVERNANCE.md)).

## Release maintainer responsibilities
For each release: finalize the changelog, choose the version (`v0.x.y-testnet`),
build binaries, generate `SHA256SUMS.txt` + `manifest.json`, write release + upgrade
notes, attach configs/docs, and publish. See [Release-Process](Release-Process.md).

See also: [Governance](../GOVERNANCE.md) · [Roadmap](../ROADMAP.md) ·
[Contributing](../CONTRIBUTING.md).
