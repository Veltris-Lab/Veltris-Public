# What is left before mainnet, sorted by who can close it

The 31 criteria in [Mainnet-Criteria.md](../Mainnet-Criteria.md), plus the
ceremony preconditions and the items this cycle added, grouped by **what kind of
thing would close them**. That grouping is the point: the five groups have wildly
different costs, and three of them cannot be worked on from this computer at all.

A criterion appears in exactly one group — the group of the *last* thing it needs.

---

## Group 1 — technical corrections completable on this computer

Code and test work, by one person, with no external dependency. This is the only
group that responds to effort here.

| | requirement | state |
|---|---|---|
| **M-14** | RPC spending endpoints authenticated | **OPEN, and this cycle found how far open.** `econ_rpc::methods` dispatches from a flat `match` with no caller notion; `sendtoaddress` and `stop` have no per-method gate anywhere in `src/`. The Phase-119 hardening is a per-IP token bucket — it limits how *often* an unauthenticated caller may spend, not *whether*. Latent only because no shipped binary binds the service. See `Harness-Dependency-Inventory-2026-12-15.md` §3. |
| — | HTTP read deadline | **OPEN.** `http_util::read_body_capped` bounds the body in bytes and not in time; a slow sender holds a worker thread, and the pool is bounded. |
| **M-19** | Multi-platform validation | **PARTIAL.** Windows is green at 2,458 tests; the five `cfg(unix)` targets have never run. Plan and measured sizing in `Durability-And-Linux-Readiness-2026-12-15.md`; blocked today only on host memory headroom, which is a setting. |
| **M-27** | Backup and restore verified | **PARTIAL.** `node-lifecycle` proves a wallet restores into a new directory with the same address (NL801) and brings no chain with it (NL802). "From documentation alone, on a clean machine" has not been done. |
| **M-13** | Wallet passphrase encryption | **LIKELY MET, unverified on Linux.** Windows encrypt/decrypt and the plaintext-backup acknowledgement are tested (NL803–NL811, and NL805b now proves a refused encrypt leaves no plaintext key copy). The documented migration exists. |
| **M-20** | Continuous fuzzing | **OPEN.** 14 targets exist; no published clean ≥1 CPU-week run. Needs machine time, not decisions. |
| **M-07** | Difficulty response modelled | **OPEN.** A simulation report, writable here. |
| — | Signing-IPC hardening | **PARTIAL (new this cycle).** `win_sign_ipc` is implemented and 20/20 green. Two known limits: a reply flush blocks until the authorized requester reads it (needs overlapped I/O and a deadline to bound), and the kernel will not name a caller until it has spoken, so a bounded read precedes identification. |

## Group 2 — independent security acceptance

Needs somebody who is not the author. No amount of local work substitutes.

| | requirement | state |
|---|---|---|
| **M-11** | Independent external security audit | **OPEN.** Not started. The single largest unstarted item on the list. |
| **M-12** | All Critical and High findings closed | **BLOCKED on M-11** — there is no audit whose findings could be closed. |
| **M-30** | No privileged keys exist | **BLOCKED on M-11**, which the criterion names as its own verification method. |
| **M-08** | Genesis reproduced by ≥3 independent parties | **BLOCKED on three parties.** |
| **M-26** | Checksums independently verified by ≥2 parties | **BLOCKED on two parties.** |
| — | Authenticated IPC between two Windows principals | **OPEN, and it stays open.** Every `win_sign_ipc` test runs as one account; the rejection path is proved by authorizing a principal other than the test's own, which proves the comparison and the refusal but **not** that the kernel denies a different non-privileged account at the pipe's DACL. Two accounts and an independent run, as instructed. |
| — | Power-loss durability on sacrificial storage | **OPEN, separate requirement.** Plan in `Durability-And-Linux-Readiness-2026-12-15.md` Part 2. A snapshot revert does not count and the plan says why. |

## Group 3 — external operator participation

Needs other people with other hardware. Cannot be simulated, and must not be
misrepresented.

| | requirement | state |
|---|---|---|
| **M-22** | ≥90 consecutive days, ≥10 independent operators, surviving a reorg, an upgrade and a seed outage | **OPEN. Unchanged, and not amended.** A proposal to shorten it to 50 days exists and is **not approved**; it stays unapproved unless a formal governance decision says otherwise. The clock currently reads **zero days**: the testnet ran 31 days, mined one block, and stopped. |
| **M-23** | ≥3 geographically distinct seeds on independent infrastructure, ≥99% availability over ≥30 days | **OPEN.** One seed existed; it was a VM on this desktop, which does not satisfy the independence requirement and never did. |
| **M-03** | Mainnet PoW run on a live multi-node testnet ≥30 consecutive days | **OPEN**, and gated behind the same restart as M-22. |
| **M-04** | One real hard fork executed end-to-end on testnet, abort path included | **OPEN.** Needs a running testnet with participants. |
| **M-05** | Rolling upgrade demonstrated without synchronized restart | **OPEN.** Same. |
| **M-17** | One uninterrupted ≥72 h multi-node soak | **OPEN.** Arguably possible on one host, but a soak across VMs on one computer is not multi-node in the sense that matters and will not be presented as if it were. |
| **M-24** | Monitoring covering every seed, alerts fired in a drill | **OPEN.** Needs seeds. |
| **M-18** | Storage v2 certified, migration verified on ≥100k blocks | **OPEN.** The 100k-block chain does not exist; the public testnet has 1. |

**Group 3 is the real distance to mainnet.** Every other group is work; this one
is other people, and no sequence of cycles on this machine shortens it.

## Group 4 — governance and ceremony authorization

Decisions, not tasks.

| | requirement | state |
|---|---|---|
| **C-6** | Two people present at the ceremony | **OPEN.** The `witness` field must differ from `operator`; a ceremony record with one name is refused. |
| **C-4** | Host clock check | **OPEN.** Procedural, verified by people at the ceremony. |
| **A-3a** | Release signing-key custody | **OPEN.** Key `83ACBAA8E2C3BE91` exists; custody and attachment to releases do not. |
| **M-10** | `mainnet_launchable` flipped in a dedicated reviewed commit | **OPEN by design** — it is the last act, and must never be a side effect. The ceremony is already gated fail-closed in the candidate. |
| **M-16** | Coordinated disclosure live, one report processed end to end | **OPEN.** A published, monitored security contact is a commitment, not a file. |
| **M-25** | Incident response rehearsed with a written postmortem | **OPEN** — and the 2026-12-05 outage was an unrehearsed live drill that produced no postmortem until this cycle wrote one. |
| **M-31** | Launch communications prepared | **PARTIAL.** Five records are drafted in `docs/public/prepared-2026-12-15/` and none is published. |
| — | Whether to restart the public testnet, and at what identity | **OPEN.** The identity is recoverable (`Onion-Identity-Recovery-2026-12-15.md`), so this is now a choice rather than a constraint. |
| — | `rust-oracle` / launcher import | **OPEN, awaiting the decisions in** `Harness-Dependency-Inventory-2026-12-15.md` §4–5. Both change a release trust boundary. |

## Group 5 — unavoidable observation periods

Calendar time that starts only when its precondition is met, and cannot be
compressed.

| requirement | duration | starts when |
|---|---|---|
| **M-22** | **90 days** | the testnet restarts **with ≥10 independent operators** — not when it restarts |
| **M-03** | 30 days | a live multi-node testnet runs the mainnet PoW |
| **M-23** | 30 days | ≥3 independent seeds are measurably up |
| **M-20** | ≥1 CPU-week | fuzzing is set running |
| **M-17** | 72 hours | a genuine multi-node soak begins |

These overlap, so the floor is **M-22's 90 days**, and that clock has not
started. **The earliest possible mainnet is therefore 90 days after the day ten
independent operators are running — a day that is not yet in sight.** No work in
Group 1 moves it.

---

## Where that leaves things

Of 31 criteria, the ones that can be closed here are in Group 1, and most of
Group 1 is partial rather than untouched. The binding constraints are M-11 (an
audit nobody has started) and M-22 (ninety days with nine people who do not yet
exist).

The useful conclusion is not a date. It is that **effort on this computer is now
close to spent** as far as mainnet is concerned: the next real movement comes
from commissioning an audit and from finding operators, and both are decisions
rather than commits.

What this cycle did close is worth separating from that: a launch-critical
control gap (M-14) is now precisely located rather than suspected, the signing
IPC that would replace same-account trust exists and is tested, and the network
identity everyone believed was lost is recoverable.

---

## A3 / L-16 re-run on 2026-12-15, after the tree-wide reformat

A `cargo fmt --all` touching 40 files is exactly the kind of change that could
silently alter a protected consensus module, so A3 was re-run rather than assumed.

The first command is **not empty** — `src/tx_p2p.rs` shows 134 insertions and 20
deletions against `3bba3eb`. That is the expected result, not a failure, and the
checklist says how to tell the difference:

* `git log --format=%H 3bba3eb..HEAD --` over the twelve prints **exactly**
  `58353ac90bf86421f4d145a6068756bb40aba542`, the single reviewed H-3 exception.
* `git diff --stat 58353ac..HEAD --` over the twelve prints **nothing**.

`58353ac` is dated **2026-10-02** — "fix: isolate transaction variant rejections"
— more than two months before this cycle began. So **cycle 28 has not touched any
of the twelve**, the reformat included, and A3 **PASSES** by the recorded
exception rather than by an empty first command.

Worth keeping: the first command alone reads like a failure, and a reviewer in a
hurry could record it as one. It is the second command that decides.

Also checked, and a trap avoided: `src/frozen_chain.rs` and `src/frozen_runtime.rs`
*were* touched this cycle, by the opening reconcile commit. Neither is one of the
twelve — `Lock-Remediation-Plan.md` says `frozen_runtime.rs` is "adjacent in name
only". A grep for `frozen` finds them; the protected-file list does not contain
them. The list is the authority, not the filename.
