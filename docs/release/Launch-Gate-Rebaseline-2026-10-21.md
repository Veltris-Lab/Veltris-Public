# Launch-gate re-baseline, 2026-10-21

Why this exists: the blocker list in circulation came from
`docs/Public-Testnet-Scorecard.md`, which predates most of Phase 127. Several
items on it were closed weeks ago, and one assumed infrastructure the founder
has now ruled out. This re-baselines every gate against the repository as it
stands at `6836f21` on `feature/public-testnet`.

Categories: **blocker** (real, must be cleared), **owner decision** (not
engineering), **optional**, **stale** (already closed).

## Closed since the scorecard -- do not re-raise

| Old item | Reality |
|---|---|
| L-17 / M3R, kernel-managed process locking | **Complete 2026-09-26**, closed at `72a1ad7` after live Debian 13 validation (systemd 257). M3R.1-M3R.8, M3R.10, M3R.11 met; M3R.9 and the Windows halves of M3R.3/M3R.4 accepted with rationale |
| T-1 / O-4, Linux deployment validation | **M3B complete 2026-09-27**, reported in `M3B-Linux-Validation-Report.md` (kernel 6.12.107, systemd 257, nftables 1.1.3) |
| R-1, R-2, R-3, R-4 (Linux host, distro, init, firewall) | **Satisfied**; Debian 13 recorded 2026-09-24 |
| M1, M2, M5 | **Accepted** (M1 2026-09-27, M2 `046f06d`, M5 `5fdefda`) |
| G-02, G-03, G-07, G-14 consensus gaps | Resolved in the frozen economic path; see the scorecard section 1 as amended |
| **M10.3**, legacy stack absent from the shipped path | **MET 2026-10-21**, this session -- `M10.3-Shipped-Path-Evidence.md`, commit `6836f21`. R-12 closes with it |

## Real engineering blockers

| # | Blocker | Why it is real | Who can clear it |
|---|---|---|---|
| **E1** | **No reachable node exists.** Veltris has no discovery protocol at launch (`VDP1` is post-launch M9), so a new node can only dial an address it was given | Protocol fact, not a budget item | A volunteer with an already-dialable host. **Not purchasable under the zero-cost decision** |
| **E2** | Linux validation of the **release bundle** (A3 / A11 / C4) has not been run on a real Linux host | The bundle scripts and `install-node.sh --network/--config` are tested only in Git Bash | Can be done on a local Debian 13 VM -- no paid host needed |
| **E3** | Release workflow (A4) has never executed | `.github/workflows/testnet-release.yml` has had no run | Needs the repository to be public or a manual run -- owner decision B7/B8 |

## Owner decisions, not engineering

| # | Decision |
|---|---|
| B3 | Seed addresses -- now "verified volunteer addresses" under the zero-cost model |
| B4 | Genesis timestamp, then the ceremony result |
| B5 | Lift the public-testnet launch lock (`profile.rs` refusal), bundled with B1-B4 |
| B7 | Make the repository public; enable private vulnerability reporting |
| B8 | Commit, tag, run the release workflow, publish |
| A-3 | Production signing-key ceremony (authorized, not executed; prerequisites met) |

B1 (PoW parameters, 16 MiB / 2^19) and B2 (ports 29444/29445/29446) were
approved and applied 2026-10-14; B6 (supply 40,000,000 VLTR) is settled in code,
ADR-12 and the consensus tests.

## Optional -- not blockers

| # | Item | Note |
|---|---|---|
| A13 | Explicit wrong-network error | Consensus is already safe (magic in PoW, chain_id in sighash); this only improves the message |
| A14 | Faucet support for `pvltr` addresses | The faucet is hard-wired to the private testnet. Launch without a faucet is viable -- participants mine. Changing faucet behaviour near launch adds risk for no consensus benefit |
| M9 | `VDP1` discovery | Explicitly post-launch |
| LR-1 / LR-2 | Legacy `stress` / `net-sim` flakes | Now provably outside the shipped path (M10.3). Characterisation optional |

## Removed by the zero-cost decision

| # | Was | Now |
|---|---|---|
| C1 | Three founder-provisioned seed hosts | **Deleted.** Replaced by volunteer-operated reachable nodes |
| C4 | "a seed host will do" for Linux validation | A local Debian 13 VM suffices |
| O-1 / O-6 (scorecard) | Seed hosts plus monitoring deployed against them | Monitoring of volunteer hosts is each volunteer's own concern. No founder-operated monitoring |
| O-7 (scorecard) | Faucet CAPTCHA | Moot if no faucet is run at launch |

## The critical path as it actually stands

```
E1 volunteer found and verified
   -> B3 seed list published
      -> B4 genesis ceremony (witness + verifier)
         -> B5 launch lock lifted, launch commit
            -> B7/B8 repository public, release published
               -> first outside participant joins
```

**E2 runs in parallel** and blocks nothing else; it can be done today on a local
VM. **A-3 signing** also runs in parallel: it affects whether the release is
signed or checksum-only, not whether the network can exist.

The schedule consequence is unavoidable and should be stated rather than
smoothed over: the 2026-10-30/31 target assumed hosts could be bought on demand.
Volunteer recruitment has no purchasable lead time, so the launch date is now
"N days after the first verified volunteer" rather than a fixed date.
