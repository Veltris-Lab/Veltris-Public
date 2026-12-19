# Veltris Governance

Veltris is an open-source, community-driven project. This document describes how
decisions are made — especially for a **consensus system**, where changes must be
handled carefully and transparently.

## Principles

- **Transparency:** significant decisions happen in the open (issues, PRs,
  discussions).
- **No private consensus changes:** no individual or small group may alter
  consensus by private decision.
- **Testnet first:** changes are validated on the testnet before any coordinated
  release. **Mainnet is not launched.**

## Roles

- **Contributors** — anyone who opens issues/PRs or participates in discussions.
- **Maintainers** — trusted contributors with merge rights, responsible for
  review, releases, and enforcing the Code of Conduct. (Maintainers are listed in
  the repository; `CODEOWNERS` is added once an accurate maintainer mapping
  exists.)
- **Release maintainer** — for a given release, coordinates the changelog,
  versioning, build, checksums, and release notes (see
  [docs/Release-Process.md](docs/Release-Process.md)).

## Ordinary changes

Docs, tooling, tests, CI, observability, packaging, and non-consensus refactors
follow the normal flow: open an issue/PR, get review from a maintainer, ensure CI
is green, merge.

## Consensus-affecting changes — required process

The following are **consensus-critical** and may change **only** through the full
process below: consensus rules & chain validation, VeltrisHash outputs, PoW rules,
difficulty schedule, supply & rewards, block/transaction serialization, wallet
format & cryptography, P2P protocol behavior, and the protocol version.

1. **Public specification** — a written proposal describing the change, rationale,
   and exact effect, opened for public review.
2. **Review** — technical review by maintainers and the community; a rough
   consensus to proceed.
3. **Testnet validation** — implement behind clear versioning, validate on the
   public testnet (including net-sim/attack-sim/soak as applicable), and
   demonstrate the change is safe and correct.
4. **Coordinated release** — ship in a versioned, coordinated release with upgrade
   notes so operators and miners can update together.

No consensus change is merged or activated by private decision, and none ships
without testnet validation and coordinated release.

## Decision-making

Day-to-day decisions favor **rough consensus** among maintainers and active
contributors. When consensus is unclear, maintainers make a call in the open and
document the reasoning. Disputes are resolved through discussion; the Code of
Conduct applies throughout.

## Adding & removing maintainers

Maintainers are added by agreement of existing maintainers based on sustained,
high-quality contributions and good judgment. Inactive or bad-faith maintainers
may be removed by the same process.

## Amending this document

Changes to governance are themselves proposed via PR and are subject to public
review before merge.

See also: [Community](docs/Community.md) · [Roadmap](ROADMAP.md) ·
[Contributing](CONTRIBUTING.md).
