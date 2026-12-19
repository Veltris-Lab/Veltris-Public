# Public testnet — launch plan (bootstrap, change set, checklist)

**Status: for the owner's review, 2026-10-14.** Nothing here is committed, pushed,
published or activated. Supersedes the sequencing in
[Public-Testnet-Next-Engineering-Tasks.md](Public-Testnet-Next-Engineering-Tasks.md)
where they differ.

## 1. Bootstrap hosting: genuinely $0, no billing account

**Owner's rule (2026-10-14): no billing account, no paid service, nothing that
could incur a charge.** Under that rule:

| Option | Verdict |
|---|---|
| Oracle Cloud Always Free (2 × x86-64 micro VMs with public IPv4) | **Excluded**: account verification takes a payment card, which creates a billing account |
| Google Cloud e2-micro, AWS, Azure | Excluded: payment card required; AWS's free tier is time-limited credit |
| "Free VPS, no card" vendor offers | Not used: the only verifiable no-card tiers give a shared IPv4 or are 30-day trials; the rest are unverified marketing claims, and an unknown operator would hold the seed |
| Tunnels (ngrok, Cloudflare) | Excluded: they run on your own machine, and ngrok's TCP tunnels need card verification |
| GitHub Actions / Codespaces | Excluded: no inbound connections |
| **Volunteer-operated seeds** | **$0 to the project.** Independent operators run a seed on servers they already have, and their IPv4s are compiled into the release |
| **No compiled seeds plus a public peer list** | **$0.** `seeds: Some(&[])` passes the profile's checks. Users copy reachable nodes' IPs, which operators volunteered, from a page in the public repository into `peers` |

**Conclusion.** No verified provider offers an always-on host with a public
IPv4 at $0 without a billing account. The network can go live at $0 only when
**at least one independent person runs a reachable node**. Plan:

1. Release with the volunteer seeds that are confirmed by the launch commit;
   if there are none, ship `seeds: Some(&[])` together with
   `docs/testnet/Peers.md` as the peer list, updated by pull request.
2. Recruit seed operators through the public repository before T: the
   Seed-Host-Checklist is already written for an outside operator.
3. Once you lift the no-billing rule, Oracle Always Free remains the cheapest
   verified host ($0 charges, card verification only).

**Identity and privacy**

- Never seed from your own network, and never list your own IP.
- **The development repository must never be made public.** Its history has 138
  commits under a personal name and e-mail address. Publish the source only
  through `scripts/public-snapshot.sh` ([Public-Snapshot.md](Public-Snapshot.md)),
  which exports one commit with no history and runs the identity scan. Releases
  and the public CI run on that snapshot repository.

## 2. Linux binaries and the release workflow, on free CI

`.github/workflows/testnet-release.yml` (changed today, not committed):

- builds Linux on **ubuntu-22.04**, not `ubuntu-latest`, and **fails if the binary
  needs glibc newer than 2.35**. A 24.04 build would not start on the Debian 12
  and Ubuntu 22.04 hosts the quick start promises;
- adds a **Linux install smoke test** on the runner, a real systemd host: every
  `.sh` parses, the binary runs, and the installer, service unit and
  `verify-deployment.sh` work end to end. While the network is locked it
  asserts that the public-testnet `init` is refused and leaves no files, and
  installs the private testnet instead. Once the lock is lifted it installs
  `seed-1.toml` for the public testnet;
- also runs on pull requests that touch deployment, release or node files.
  A PR is enough to trigger it; nothing has to be merged.

GitHub Actions is free for public repositories, and private ones get 2,000
minutes a month free, which is plenty. **It has not run yet:** that needs a
push, which waits for your approval.

## 3. New-user path: evidence and gaps

| Step | Evidence |
|---|---|
| download, verify | `package-testnet.*` writes SHA256SUMS (all 59 entries verified earlier); the workflow re-checks them and archives |
| init | `veltris-node init --network` writes the published seeds into `node.toml`; `merge_peers` tests; the lock-refusal test |
| synchronise | `two_/three_/five_nodes_synchronize`, `a_peer_can_synchronize_from_a_continuously_mining_node` (full suite, passing) |
| mine (outbound-only, behind NAT) | `an_outbound_only_miner_publishes_a_block_that_the_whole_network_adopts` |
| transact | `a_send_from_an_outbound_only_node_propagates_is_mined_and_confirms`, `tests/econ_node_send.rs` |
| no creator contact | the seeds are compiled in, the faucet is not needed (mining), and the issue template and SECURITY.md are the only contact points |

**Rehearsal on the public profile (approved and run 2026-10-14).** It used a
disposable copy of the tree with the §4 edits, a test genesis (T = 1,791,964,800,
nonce 105) and seed `127.0.0.2`, on loopback only, with release binaries at the
real 16 MiB / 2^19 PoW. The repository, the private testnet and the lock were
not touched. Using only the quick-start commands with no config edits:

| Step | Result |
|---|---|
| `init --network veltris-public-testnet-1` | wrote the compiled seed into `node.toml`; `check` valid |
| start, mine, reach the seed | Alice mined from block 1; the seed adopted her blocks |
| mature and send | at height 102, `send` of 12.5 VLTR was accepted (fee 0.00000238 VLTR) |
| late joiner syncs | Bob started at height 0 and got 71 blocks in his first sync round |
| receive | Bob's `status`: 12.5 VLTR confirmed and available, after a forced kill |
| supply | issuance = 112 blocks × 100 VLTR exactly: no premine |
| errors | none in any of the three logs; no listener outside 127.0.0.x |

Observed, not a blocker: blocks went from Alice to the seed at about 0.13 per
second. That only showed because the past-dated test genesis made blocks cheap
(one every ~4 s). At the real 150 s spacing it is about 20× faster than blocks
are produced.

**Gap:**

- A new miner's coins become spendable only after **100 blocks, about 4 hours**
  at 150 s per block. The quick start says "100 more blocks" but gives no time;
  add one line at launch.

## 4. The launch change set (one reviewed commit, made at the ceremony)

Every value marked ⟨…⟩ comes from the ceremony or from the hosts. Nothing else
changes: PoW, ports, network id, magic, supply and allocations (still empty, so
there is no premine) all stay as they are.

**`src/econ_node/public_testnet.rs`**

```rust
// Launch values, published by the genesis ceremony
// (`veltris-ops genesis-grind`, checked with `genesis-verify --first`).
pub const GENESIS_TIMESTAMP: Placeholder<u64> = Placeholder::Set(⟨T⟩);
pub const GENESIS_NONCE: Placeholder<u64> = Placeholder::Set(⟨nonce⟩);
pub const GENESIS_HASH_HEX: Option<&str> = Some("⟨lowercase hash⟩");
/// IPv4 literals; default ports are appended.
pub const DEFAULT_SEEDS: Option<&[&str]> = Some(&["⟨seed-1 IPv4⟩", "⟨seed-2 IPv4⟩"]);
pub const LAUNCH_LOCKED: bool = false;
```

`profile.rs` does not change: with the lock off and every launch value set, the
existing checks make the network available.

**`src/econ_node/tests.rs`**: the lock tests become launch tests:
`public_testnet_is_registered_but_locked_and_cannot_initialize` and
`public_testnet_stays_locked_with_valid_launch_values_and_seeds` must assert that
the network is available and initializes, that `genesis_header()` matches the
published hash, and that it is the default network for `init`. The tests in the
remote public-testnet module that assert "unavailable until the ceremony"
change the same way. Add one test that pins T, nonce, hash and seeds.

**Deployment and docs**: in `deploy/public-testnet/seed-{1,2}.toml`, set each
`peers` entry to the other seed's IP and drop the DRAFT header. Then:

- Quickstart: delete the "not live yet" banner; add the 4-hour maturity line.
- `Public-Testnet-Release-Notes-DRAFT.md`: becomes the release notes, with the
  genesis hash and the seed IPs.
- L5: lowercase-hex genesis validation, if you approve it.

Then the full CPU suite, `cargo fmt --check`, the workflow on the PR, and a
second builder reproducing the binaries.

**Choosing T.** Set T to the **announced launch moment**, announced at least
48 h ahead. Blocks may be stamped up to 30 minutes ahead of the clock, so
mining opens about 30 minutes before T, for everyone at the same time. Do not
pick a T in the past: the difficulty adjustment would make the first blocks
cheap until it catches up, which looks like an instamine.

## 5. Execution checklist

| # | Step | Who | Needs approval |
|---|---|---|---|
| 1 | Review this change set and today's working tree; commit it (formatting, GPU, readiness fixes, config patch, workflow, docs, mempool test fix, `.gitattributes`, `+x` on `scripts/package-testnet.sh`) | owner | **commit** |
| 2 | Push the branch to the private repo and open a PR; CI and the release workflow run on Linux and Windows; fix anything red | owner / me | **push** |
| 3 | Recruit at least one independent seed operator (Seed-Host-Checklist §1); they send back their IPv4. If none, decide on the peer-list fallback (§1) | owner | **seed list** |
| 4 | The volunteer's host: install the private-testnet bundle from step 2 with the checklist's commands; checks 1–5 (ports reachable from outside, 29446 closed) | operator | — |
| 5 | Pick T; announce it ≥ 48 h ahead | owner | **genesis** |
| 6 | Ceremony: `veltris-ops genesis-grind --network veltris-public-testnet-1 --timestamp T` (seconds); witness and verifier run `genesis-verify ... --first` | owner, witness, verifier | — |
| 7 | Launch commit (§4); throw-away public-profile rehearsal on loopback; full suite; PR workflow green with the public install path | me, then owner | **lift lock** |
| 8 | Public snapshot (`public-snapshot.sh`) into the public repository; release workflow there; second builder matches the checksums | owner | **publish** |
| 9 | Volunteer seeds: install the release, start them, checks 6–8 (they see each other, 24 h at the tip, survive a reboot) | operators | **expose services** |
| 10 | Publish the release and announce at T; join from a clean machine using only the quick start | owner | **publish** |

Engineering is not the long pole. Once a seed operator is confirmed (step 3),
the rest takes about **5 days**: 48 h notice for T, a 24 h soak, and the
remaining approvals. Recruiting an operator is easier once the public snapshot
repository exists, so step 8's snapshot may come before step 3.
