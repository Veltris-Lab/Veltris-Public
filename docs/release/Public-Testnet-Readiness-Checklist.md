# Public testnet — release readiness checklist

Goal: anyone can find the repository, download Veltris, verify it, and join the
public testnet **without contacting the maintainers**. Status as of 2026-10-14.

Legend: ✅ done and verified · 🟡 prepared, waiting on a dependency · ⬜ not started

## A. Work that can be completed locally (engineering)

| # | Task | Status | Evidence / note |
|---|---|---|---|
| A1 | Windows reproducible build + privacy check | ✅ | `scripts/build-release.ps1`, 3 binaries, privacy scan clean |
| A2 | Windows bundle | ✅ | `scripts/package-testnet.ps1` — was failing on 10 dead links (missing `M3B-Linux-Validation-Report.md`); fixed; 56 checksums verify |
| A3 | Linux bundle script | ✅ (Windows Git Bash) / ⬜ (real Linux) | `scripts/package-testnet.sh` — same file set as the Windows bundle, 57 checksums verify with `sha256sum -c`; not yet run on Linux |
| A4 | Release workflow (manual, never publishes) | 🟡 | `.github/workflows/testnet-release.yml` — needs a GitHub run |
| A5 | Download verification guide | ✅ | `docs/release/Verifying-Downloads.md` |
| A6 | Beginner quick start | ✅ | `docs/release/Public-Testnet-Quickstart.md` — every command checked against the release binary |
| A7 | Seed deployment guide + 3 draft seed configs | ✅ | `docs/release/Public-Testnet-Seed-Deployment.md`, `deploy/public-testnet/seed-{1,2,3}.toml` — each passes `veltris-node check` (network line swapped for validation) |
| A8 | Release process, draft release notes, issue template | ✅ | `Testnet-Release-Process.md`, `Public-Testnet-Release-Notes-DRAFT.md`, `.github/ISSUE_TEMPLATE/testnet_report.yml` |
| A9 | Isolation audit (mainnet / public / private) | ✅ | Distinct magic, chain_id, HRP + checksum, wallet network tag, per-network chain dir; mainnet and public refused by the shipped binary |
| A10 | Supply audit | ✅ | 40,000,000 VLTR enforced (per-block ceiling, exact schedule, cumulative cap); 25 consensus tests + lockdown test pass |
| A11 | Linux deployment for the public network | 🟡 | `install-node.sh --network/--config` and `firewall-node.sh --network` (+ `veltris-nftables-public.conf`); private-testnet defaults unchanged; argument handling tested in Git Bash; LF guaranteed in bundles. **Not yet run on Linux** — first seed host |
| A12 | Published seeds merged at `start` (rotation reaches existing nodes) | ✅ | `NodeConfig::all_peers` reads the compiled profile seeds; 3 unit tests + 167 node/faucet tests + 2 seed-list integration tests pass; no change while seed lists are empty |
| A13 | Explicit wrong-network error (send `Hello` before `GetHeaders`) | ⬜ optional | Consensus is already safe (magic in PoW, chain_id in sighash); this only gives a clear error |
| A14 | Faucet support for `pvltr` addresses | ⬜ optional | `veltris-faucet` is hard-wired to the private testnet; launch without a faucet (users mine) or adapt it |
| A15 | Prototype-stack banners on legacy docs; fix stale facts | ⬜ | `docs/Run-a-Node.md`, `Wallet.md`, `Public-Mining-Guide.md`, `TESTER-FAQ.md` etc. describe the old SHA-256 stack |
| A16 | Genesis ceremony tool + procedure | ✅ | `veltris-ops genesis` (search / verify, deterministic first nonce); at the approved PoW it finds nonce 78 for the test timestamp in 5.4 s, matching an independent search; procedure in `Public-Testnet-Genesis-Ceremony.md` |

## B. Decisions that need your explicit approval (protected)

| # | Decision | Recommendation |
|---|---|---|
| B1 | **Public-testnet PoW parameters (M4).** Was 256 KiB / 4096 iterations ("temporary"), below the spec's 8 MiB minimum | **Approved and applied 2026-10-14** (16 MiB / 2^19), working tree, not committed: `Public-Testnet-Config-Patch.md` |
| B2 | **Ports** for `veltris-public-testnet-1` | **Approved and applied 2026-10-14**: 29444 / 29445 / 29446 (same patch) |
| B3 | **Seed addresses** (three static IPv4) and their operators | ≥ 2 operators, ≥ 2 providers |
| B4 | **Genesis**: timestamp, then the ceremony result (nonce, hash) | Announce the timestamp; grind with a witness; independent reproduction |
| B5 | **Lift the public-testnet launch lock** (`profile.rs` unconditional refusal) in one reviewed commit together with B1–B4 | — |
| B6 | **Supply figure.** The code, ADR-12 and the consensus tests say **40,000,000 VLTR**; the request said 42,000,000. Changing it is a monetary-rule change | Keep 40M (ADR-12) and correct the stale 42M mentions in old release notes |
| B7 | Make the repository public; enable GitHub private vulnerability reporting; update `SECURITY.md` | Required for "download without contacting me" and for safe bug intake |
| B8 | Commit, tag, run the release workflow, publish the GitHub Release | — |
| B9 | Public-testnet genesis-hash validation accepts uppercase hex (mainnet requires exact lowercase) | Approve the L5 patch (make it exact lowercase) |

## C. External infrastructure and independent participants

| # | Need | Duration |
|---|---|---|
| C1 | Three seed hosts provisioned (static IPv4, 2 vCPU / 2 GB / 20 GB, ports open) | 1–3 days |
| C2 | Seeds in sync and stable before listing | 24 h |
| C3 | Genesis ceremony witness and ≥ 1 independent verifier | 1 day |
| C4 | Linux validation of the bundle on a real host (a seed host will do) | 1 day |
| C5 | Second builder reproduces the release SHA-256 | 1 day |
| C6 | 24-hour soak of the deployed seed network before announcing | 24 h |
| C7 | First outside participant joins using only the quick start | at launch |

## Launch plan for 2026-10-30 / 31

Target set by the owner on 2026-10-14. It holds only if every dated step below
happens on time; each depends on the one before.

| By | Step | Depends on |
|---|---|---|
| ~~Oct 16~~ done Oct 14 | Owner approved the configuration patch; applied to the working tree (B1/B2) | owner |
| Oct 20 | Three seed hosts provisioned; addresses sent ([Seed-Host-Checklist.md](Seed-Host-Checklist.md) §1) | owner, providers |
| Oct 21 | First seed host: Linux validation of the bundle, installer `--network/--config`, firewall `--network` (checks 1–5) | a seed host |
| Oct 22 | Patch committed; CI green on Linux and Windows; repository public; private vulnerability reporting enabled (B7) | owner |
| Oct 26 | Genesis timestamp announced; witness and independent verifier confirmed | owner, 2 people |
| Oct 27–28 | Ceremony ([Public-Testnet-Genesis-Ceremony.md](Public-Testnet-Genesis-Ceremony.md)); launch commit (genesis, seeds, lock lifted); release built; second builder reproduces it | witness, verifier, second builder |
| Oct 28–29 | Seeds started on the real genesis; 24 h soak; checks 6–8 | seeds |
| Oct 30–31 | Release published; announcement; first outside participant joins using only the quick start | owner |

Slip in any row moves the launch. If seed hosts are not available by Oct 20, the
realistic date is about ten days after they are.
