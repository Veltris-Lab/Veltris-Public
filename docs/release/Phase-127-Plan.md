# Phase 127 plan

**Phase 127, milestone 0. This document is the engineering contract for the
phase.**

Phase 126 established that a Veltris node can be deployed, observed, documented,
and measured -- on one physical validation host, on one operating system, by
one person. Phase 127 exists because that is the limit of what one validation
host can prove: single-host, local evidence -- not independent-host evidence,
and not real-NAT or open-Internet evidence; virtual machines or processes on
that host do not count as independent operators. Everything
still unknown about this software is unknown for the same reason: nobody else
has ever run it.

So the objective of Phase 127 is not to add capability. It is to **obtain
evidence that cannot be manufactured locally**: real multi-host behaviour, Linux
behaviour, internet routing, external reproduction, longer-duration operation,
upgrades, recovery, and genuine abuse exposure.

---

## 0. How to read this

This is a contract, not a proposal. It is written so that finishing a milestone
is a question of fact rather than of judgement.

| element | meaning |
|---|---|
| **Milestone (M-n)** | A unit of work ending in one isolated commit and one acceptance decision |
| **Success metric (Mn.k)** | A measurable completion criterion. A milestone is finished when every one of its metrics holds, and not before |
| **Launch gate (L-n)** | Mandatory before the public-testnet genesis is minted. Any red gate blocks the mint |
| **Risk (R-n)** | Registered with likelihood, impact, mitigation, owner, and the milestone at which it is reviewed |
| **Objective (Sec. 7)** | What makes the testnet worth having run, evaluated during operation rather than at launch |

Three rules carried forward from Phase 126, because they are what made its
results trustworthy:

1. **An unmeasurable value is `None`, never `0`.** A check that could not run is
   a failure, not a pass.
2. **No criterion asserts a performance threshold.** Measurements are recorded.
   Where this document does state a number, it is a count of trials, a duration,
   or a rate of success -- never an invented latency bound.
3. **"Checked and true" and "could not check" are different outcomes** and are
   never collapsed into one.

### 0.1 Change control

This document is the contract. Amending it -- adding, removing, reordering, or
weakening a milestone, metric, gate, or constraint -- requires explicit approval
and is recorded as a dated amendment in Sec. 12. Discovering that a metric was
badly chosen is a legitimate reason to amend it; discovering that it is
inconvenient is not.

---

## 1. Objective

Launch and operate a public testnet that produces the evidence this project
cannot generate on one Windows machine, and define in advance what would make
that testnet a success rather than merely a launch.

---

## 2. Binding constraints

**C-1. The three wire protocols are frozen.** `VFP1` (`src/frozen_p2p.rs`),
`VBP1` (`src/body_p2p.rs`), `VTP1` (`src/tx_p2p.rs`): no version bump, no new
message types, no change to framing, identity checks, or unknown-message
handling.

The reason is structural rather than stylistic. `FrozenIdentity::check` compares
`protocol_version` by **strict equality** and rejects a mismatch as
`Incompatible`, so bumping a version splits the network rather than upgrading
it. Every decoder ends by returning `WireError::UnknownMessageType` for an
unrecognised kind, which is treated as a malformed frame, scored as
misbehaviour, and eventually banned -- so adding a message *without* bumping
would cause new nodes to be banned by old ones. Neither route is compatible.
There is no backward-compatible way to extend these protocols as designed.

**C-1a (amendment, 2026-09-27; §12).** One narrow exception, before any public
genesis: a `VTP1` server may accept client-originated `Announcement` and
`Transaction` on a connection the client opened, and answer only with existing
message types. Nothing C-1 lists changes — no version bump, no new message types,
no change to framing, identity checks, or unknown-message handling — and the
twelve L-16 files are untouched. The change lives in the transport and node
layers, and every accepted transaction still passes `Mempool::admit`. Extended
the same way to `VBP1` (P2P-2, §12): a block server may accept a client's
`BodyAnnouncement` and the `BlockBody` it then asks for, and every accepted block
still passes `add_header` and `add_body` — proof-of-work, fork choice and all.

**C-2. Any peer-discovery capability is additive and separately versioned** --
its own frame magic, its own module, its own port, off by default. The
architectural direction is approved. **The wire format and implementation are
not approved** and are re-proposed at M9.

**C-3. Peer discovery is not on the critical path to the initial public
testnet.** The first public testnet uses a documented static-bootstrap policy.

**C-4. Frozen consensus components are unchanged for the entire phase:**
`header.rs`, `block_validation.rs`, `asert.rs`, `chain_work.rs`,
`compact_target.rs`, `u256.rs`, `pow_compare.rs`, `genesis.rs`,
`veltrishash.rs`.

**C-5. Execution discipline.** One milestone at a time; validation before
acceptance; isolated commits; detached-worktree verification; no
protected-component change without explicit prior approval.

---

## 3. Milestone map

| # | Milestone | Status | Depends on | Critical path |
|---|---|---|---|---|
| M0 | This plan, committed | mandatory | -- | yes |
| M1 | Architecture and static-bootstrap freeze | mandatory | M0 | **yes** |
| M2 | Network identity, genesis ceremony, and release-authentication design | mandatory | M1 | no |
| M3 | Linux deployment validation | mandatory | M1 | **yes** |
| M3R | Process lock and termination remediation | mandatory | M3A | **yes** |
| M4 | Real multi-host deployment | mandatory | M3 | **yes** |
| M5 | Public faucet hardening | mandatory | M1 | no |
| M6 | Soak and fault validation | mandatory | M4, M5 | **yes** |
| M7 | Publication and independent reproduction | mandatory | M2, M3 | no |
| M8 | Genesis and controlled launch | mandatory | M1-M7 frozen | **yes** |
| M9 | `VDP1` discovery experiment | **optional**, post-launch | M8 | no |
| M10 | Phase 127 exit criteria | mandatory | all | no |
| LR | Legacy reliability items | **optional**, any time | -- | no |

**Critical path: M1 -> M3A -> M3R -> M3B -> M4 -> M6 -> M8.**

**M3R sits between M3A and M3B by decision (2026-08-01), not by convenience.**
M3B's contract is to validate Linux deployment. Validating it against a known
locking defect would produce a report documenting a workaround rather than a
report validating the product, and every M3B scenario touching stop, restart or
recovery would have to be written twice — once around the defect and once after
it was fixed.

M2, M5, and M7 are mandatory joins that do not lengthen the path if run in
parallel with it. M2 should nonetheless be done early: it now carries the
release-authentication decision, which M3 needs before it produces Linux
artifacts that will have to be authenticated, and it supplies the launch-timing
values M8 depends on.

---

## 4. Milestones

### M1 -- Architecture and static-bootstrap freeze

**Deliverables.**

- **Revision** of [`Public-Testnet-Architecture.md`](../testnet/Public-Testnet-Architecture.md),
  which exists from Phase 126 M1 and describes the target architecture against
  the *private* network. The revision fixes the launch topology: seed count with
  reasoning, failure assumptions, the port and firewall matrix for 28444, 28445,
  28446, 28447 and 28450, operator roles, and custody of each role.
- **New** `docs/testnet/Static-Bootstrap-Policy.md`: seed-list format and
  publication location, manual peer configuration, seed replacement, seed
  outage, seed-operator takeover, and the monitoring that demonstrates joining
  still works with a seed down.
- **Annotation** of [`Peer-Discovery-Design.md`](../testnet/Peer-Discovery-Design.md)
  recording that discovery is deferred to M9 and is not a launch dependency.

**Static-bootstrap sufficiency conditions.** These are the conditions under
which launching without discovery is defensible. Each is stated in M1 as a test
with a pass/fail rule, and each is evaluated at M4:

1. a node configured with only the published seed list reaches the tip from a
   cold start;
2. that remains true with any one seed stopped;
3. a replaced seed is reachable by new joiners within a stated interval of the
   seed list being updated;
4. the seed list is retrievable by a party with no prior contact with the
   project.

**Success metrics.**

| | criterion |
|---|---|
| M1.1 | Seed count fixed at a number N >= 3 with written reasoning; parameters left "TBD": 0 |
| M1.2 | Tolerated simultaneous seed loss stated as a number K >= 1, with the consequence at K+1 stated |
| M1.3 | Port and firewall matrix complete: 5 ports x {inbound, outbound} = 10 cells, unspecified cells: 0 |
| M1.4 | 5 named procedures (publish, join, replace, outage, operator takeover), each a numbered sequence executable without consulting another document |
| M1.5 | Seed-list retrieval location named, and reachable by a party with no prior contact |
| M1.6 | Each of the 4 sufficiency conditions expressed as a test with an explicit pass/fail rule |
| M1.7 | `verify-docs` passes; every command appearing in the new and revised documents verified against `--help` |
| M1.8 | Occurrences of `VDP1` presented as a launch dependency: 0 |
| M1.9 | The independent third party required by L-12 is identified by name, not deferred to M7 |

**Validation.** Document review against the existing architecture and discovery
documents and against observed `NodeConfig` behaviour, plus `verify-docs`. No
execution -- this is a freeze.

---

### M2 -- Network identity, genesis ceremony, and release-authentication design

Design only. **No public-testnet genesis is generated in this milestone.**

**Deliverables.**

- A single **parameter table**: network name, magic, port assignments, PoW
  parameters, ASERT parameters, genesis target, faucet key custody -- each row
  carrying value, rationale, and compatibility consequence.
- `docs/release/Genesis-Ceremony.md`: reproducible procedure, transcript format,
  the exact verification commands a third party runs against the transcript, and
  custody assumptions including what happens if the ceremony operator is
  compromised.
- `docs/release/Release-Authentication.md`: the artifact-authentication method,
  selected from evaluated alternatives; key custody; rotation policy; compromise
  procedure; and the verification command a downloader runs.

The authentication decision sits here rather than in M7 so that the release
process is defined before any artifact is produced that will need
authenticating, and before the publication milestone depends on it.

**Success metrics.**

| | criterion |
|---|---|
| M2.1 | Every network parameter carries value, rationale, and compatibility consequence; rows marked "TBD": 0 |
| M2.2 | Ceremony dry runs on a throwaway network: >= 2; each transcript verifies with the documented command, exit 0 |
| M2.3 | The final dry run is executed by following the document literally; **unwritten steps discovered: 0** |
| M2.4 | Artifact-authentication alternatives evaluated: >= 3, each with custody burden and verifier friction stated |
| M2.5 | The selected method's verification command runs on a machine holding no project artifacts and exits 0 |
| M2.6 | Key rotation and key-compromise procedures each written as numbered steps |
| M2.7 | Public-testnet genesis generated: **0** |
| M2.8 | The launch-timing values `H_launch` and `T_launch` required by M8.4 are emitted, derived from the frozen block-interval and difficulty parameters, with the derivation shown |

**Validation.** Dry runs only. A dry run that requires knowledge absent from the
document is a **failed** dry run; the document is corrected and the run repeated.

---

### M3 -- Linux deployment validation

**Deliverables.** Linux install script and service unit at parity with the
Windows path; a Linux equivalent of `scripts/validate-deployment.ps1`; Linux
sections in the operator documentation; a validation report.

**Coverage required.** Install, start, clean shutdown, abrupt shutdown,
persistence across restart, upgrade, rollback, operator endpoints, bundle
behaviour, documentation accuracy.

**Success metrics.**

| | criterion |
|---|---|
| M3.1 | Scenario count >= 24 (Windows parity), covering all ten areas above |
| M3.2 | Pass rate N/N on a real Linux host; distro and version recorded in the report |
| M3.3 | Upgrade executed >= 2 times and rollback executed >= 2 times, **including one rollback that exercises the `deny_unknown_fields` config-restore hazard described in Sec. 9** |
| M3.4 | Every defect found receives an identifier and is either fixed and revalidated, or recorded as accepted with reasoning; undocumented defects: 0 |
| M3.5 | Scenarios marked passed on Windows evidence, on simulation, or on reasoning about the code: **0** |
| M3.6 | Every Linux command appearing in operator documentation executed at least once; `verify-docs` extended to cover Linux blocks, and passing |

A clean first run on a new platform would itself warrant suspicion. Phase 126
M4 and M7 both found real defects only on first execution, and M7's defect --
a one-second timestamp collision -- had passed 24 of 24 scenarios beforehand
purely because those installs happened to straddle second boundaries. M3.4
exists so that finding defects counts as the milestone working, not as delay.

**Split into M3A and M3B (2026-07-31).** See Sec. 12.

| part | content | status |
|---|---|---|
| **M3A** | Planning, capability parity matrix, Linux deployment architecture, artifact specification, validation harness and scenario design, readiness checklist | **complete**, accepted at `0ddaac8` |
| **M3B** | Writing the four missing scripts, execution on a real Linux host, defect triage, execution-derived documentation, `verify-docs` Linux extension, report | **complete**, accepted by the project owner 2026-09-27 — Debian 13, 2026-09-26/27; M3.1–M3.6 reported individually in [M3B-Linux-Validation-Report.md](M3B-Linux-Validation-Report.md) |

M3.1 to M3.6 are M3B's metrics; none of them can be recorded from M3A. R-2 was
satisfied on 2026-09-24 (Debian 13), M3R was completed on 2026-09-26, and R-1 on
2026-09-26; M3B then ran. As written before it did: M3B
**resumes immediately once R-1 is satisfied**,
without renegotiation and without waiting for whatever other milestone is in
flight -- the specification is written and reviewed, so the only things standing
between execution and beginning are the resources arriving and the remediation
landing.

---

### M3R -- Process lock and termination remediation

**Inserted 2026-08-01. Mandatory, on the critical path, and a public-testnet
launch blocker (L-17).** Sequence: **M3A -> M3R -> M3B -> M4.**

**The defect (PE-5).** On Unix the single-writer lock is a sentinel file created
with `create_new` and removed in `Drop`. The owning PID is written into it and
**never read back**: there is no liveness check, despite a source comment
claiming stale-owner detection. Any termination that does not run destructors --
SIGKILL, the OOM killer that `MemoryMax=2G` makes reachable, power loss, or a
stop escalated past `TimeoutStopSec` -- leaves the file behind, and **the node
then refuses to start** until a human deletes it. `Restart=on-failure` retries
into the same refusal until `StartLimitBurst` trips, so an abruptly killed seed
host stays **down** rather than recovering, and the error points away from the
cause: observed on Linux (M3R validation A7), it says the wallet could not be
opened (`LockContention`) and advises restoring `wallet.vwlt` from a backup.

**Bundled with it (PE-3).** `ctrlc` is declared at default features, so the
handler covers SIGINT only and SIGTERM takes its default disposition. These ship
together because fixing PE-3 alone makes the graceful path clean while SIGKILL
still blocks the next start -- a partial fix that reads as a complete one.

**Approved design**, in full, at [Lock-Remediation-Plan.md](Lock-Remediation-Plan.md):
a shared `src/proc_lock.rs`; `flock` rather than `fcntl`, because POSIX record
locks are per-process and would let an in-process double-acquire pass silently;
`libc` promoted to a direct Unix-only dependency, adding no new supply-chain
surface because it is already in `Cargo.lock`; **Windows behaviour preserved
exactly**; every wrapper type and public error variant unchanged; lock files
never deleted during normal operation; legacy sentinel files treated as inert
metadata; descriptor inheritance prevented across spawned children.

**Success metrics.**

| | criterion |
|---|---|
| M3R.1 | Lock implementations in the tree: **1**. All four call sites delegate to it; copies remaining: **0** |
| M3R.2 | Public error variants changed: **0**. `LockContention` and `RuntimeError::Lock` remain as they are, so no caller outside the lock modules is touched |
| M3R.3 | A second live acquisition is refused, **cross-process and within one process**, on both platforms |
| M3R.4 | Forced termination leaves no permanent startup blockage: SIGKILL on Unix, `TerminateProcess` on Windows, and an unclean host reset -- each followed by a successful start with **no file removed by hand** |
| M3R.5 | Automatic restart after an abrupt kill succeeds **with no operator action**, and `StartLimitBurst` is not tripped. Measured on Linux under systemd |
| M3R.6 | A lock file left by a **pre-fix binary** does not block startup, including one containing the PID of a live unrelated process |
| M3R.7 | Locks are not inherited across spawned children, demonstrated by a process that takes a lock, spawns a child, and exits |
| M3R.8 | SIGTERM handled on Unix, with **every one of the sixteen `ctrlc` call sites revalidated** -- the soak, net-sim and frozen-soak harnesses included, since their fault injection kills child processes |
| M3R.9 | Windows behaviour is **identical to the pre-change baseline**. Any observed difference is a refactoring defect and stops the milestone |
| M3R.10 | The rollback incompatibility in Sec. 9 is documented and **reproduced deliberately**, not merely predicted |
| M3R.11 | Consensus and wire-protocol components modified: **0** (L-16) |

**Windows first, Linux second.** Steps 1 to 5 of the remediation plan -- the
abstraction, the four wrappers, the `ctrlc` feature, the harness regressions and
the full Windows battery -- require no Linux host and are executed first.
**M3R is not complete until the Linux live validation passes**, and M3B does not
begin until M3R is complete.

**Status: complete, 2026-09-26**, closed at `72a1ad737d6993955cafd65a0e9701ea00882612` after the Linux live
validation passed on Debian 13 (checklist A0-A8, plus the M3R.8 sweep).
M3R.1-M3R.8, M3R.10 and M3R.11 are met on evidence. **M3R.9, and the Windows
halves of M3R.3 and M3R.4, are accepted with rationale, not passed**: no Windows
runtime evidence exists, and a Windows battery is required before any release
that depends on Windows behaviour -- see §12, "M3R.9 acceptance with rationale".

---

### M4 -- Real multi-host deployment

**Deliverables.** The M1 topology deployed on genuinely separate hosts; harness
reports; a completed independence table.

**Independence is three separate properties** and this document will not let
them be conflated:

| property | meaning | evidence recorded |
|---|---|---|
| host independence | separate physical machines, separate OS instances. Virtual machines sharing one physical host, separate processes, and separate ports on one host are **not** independent hosts | hostnames, host identity in the harness report |
| provider independence | separate hosting providers or networks | provider names and ASNs |
| geographic distribution | separate regions | region names and measured RTT |

Achieving one does not imply the others. The report states which properties hold
and, explicitly, which do not.

**Success metrics.**

| | criterion |
|---|---|
| M4.1 | Hosts deployed: N, where N is the number fixed by M1.1 |
| M4.2 | Independence table complete: each of the three properties marked yes or no **with the evidence named above**; properties not achieved are stated as not achieved rather than omitted |
| M4.3 | All 9 harness scenarios pass across real hosts |
| M4.4 | Seed loss exercised once **per seed**: N runs, N passes |
| M4.5 | Cold join using only the published seed list: **10 trials from a host never previously in the fleet, 10 successes** |
| M4.6 | A transaction submitted on one host is observed in every other host's mempool; propagation time **recorded, not asserted** |
| M4.7 | Each host restarted at least once and returning to tip |
| M4.8 | Seed replacement executed end to end; new joiners reach tip via the updated list |
| M4.9 | Scenarios run over loopback: **0** |

The harness's `unreachable` / `unhealthy` distinction, built in Phase 126 M5,
becomes load-bearing here for the first time: across the internet a firewalled
port and a sick node are different problems requiring different responses, and
conflating them would send an operator to the wrong runbook.

---

### M5 -- Public faucet hardening

**Evaluate before selecting.** No control is adopted because it is
conventional. Proof-of-work in particular is a candidate, not a premise.

**Tiering.**

| tier | controls | rationale |
|---|---|---|
| **Launch-critical** | hard budget cap per period; per-address cooldown; **operator kill switch** (immediate disable without redeploy); abuse logging and an operator-readable abuse report | The budget cap bounds the worst case absolutely, the kill switch bounds its duration, and logging is what makes any response possible at all. Cooldown and budget already exist from Phase 59 and are re-measured here rather than assumed |
| **Recommended** (adopt on measurement) | per-IP rate limit; per-subnet limit (/24, /64); request queueing and backoff under load; payout tapering as the budget depletes | Each reduces attack *frequency* rather than bounding loss. Each also requires retaining and correlating operator network addresses -- a real privacy cost, documented rather than absorbed silently |
| **Future** | challenge mechanisms (proof-of-work, CAPTCHA); operator reputation or allowlisting; third-party identity attestation | Heavy accessibility cost. Adopted only if measurement shows the tiers above insufficient. Identity attestation is recorded as **rejected on privacy grounds** unless that rejection is explicitly overruled |

**Success metrics.**

| | criterion |
|---|---|
| M5.1 | Alternatives evaluated: >= 6, each with measured effectiveness, accessibility cost, and privacy cost |
| M5.2 | Every launch-critical control implemented and covered by at least one passing attack-simulation scenario; controls shipped without a scenario: **0** |
| M5.3 | Drain rate measured under >= 3 attack profiles and recorded as numbers; thresholds asserted: 0 |
| M5.4 | Kill switch measured: elapsed time from operator action to first refused request, recorded |
| M5.5 | Accessibility measured: the number of attempts a legitimate operator needs to obtain funds under the selected controls |
| M5.6 | Data retained per control enumerated, each with a stated retention period; controls with unstated retention: **0** |
| M5.7 | Rejected alternatives recorded with the reason for rejection |

---

### M6 -- Soak and fault validation

**Deliverables.** A 24-hour pre-launch soak across the real multi-host Linux
deployment, plus a separately defined mainnet soak requirement.

**Sampling intervals**, fixed here so that "sampled throughout" is a
verifiable claim rather than a description:

| series | interval | samples over 24h |
|---|---|---|
| height, tip hash, peer count, per host | **30 s** | 2,880 per host |
| RSS, CPU, disk usage, bandwidth, per host | **60 s** | 1,440 per host |
| faucet budget consumed and requests served | **60 s** | 1,440 |
| harness scenario sweep | **1 h** | 24 |

A sample the harness could not take is recorded as missing, never interpolated.
**More than two consecutive missed samples on any series is itself a recorded
fault**, because a monitoring gap and a healthy period are indistinguishable
afterwards and must not be allowed to look alike.

**Success metrics.**

| | criterion |
|---|---|
| M6.1 | Duration: 24 h continuous; unplanned restarts of the harness itself: 0 |
| M6.2 | Height and tip agreement evaluated at every 30 s sample; **unresolved divergence events: 0** |
| M6.3 | Peer counts sampled at 30 s; unexplained drops to zero: 0 |
| M6.4 | RSS, CPU, disk and bandwidth sampled at 60 s; **RSS slope over 24 h reported with its uncertainty** -- a number, not a verdict |
| M6.5 | Scheduled restarts: >= 3, all recovering to tip |
| M6.6 | Faucet served for the full duration; budget consumption recorded |
| M6.7 | Unresolved faults: 0 |
| M6.8 | Missing-sample runs: recorded per series. Any series with > 2 consecutive gaps is reported as a fault under M6.7 |
| M6.9 | If the run does not complete 24 h it is reported as **incomplete**, never as a shorter passing run |

**24 hours is a testnet pre-launch gate and is not mainnet evidence.** The
mainnet requirement is defined at M10 as a materially longer continuous run
spanning at least one upgrade cycle and one unplanned-fault recovery, on the
deployment that would carry value. This document will not permit the two to be
presented as the same measurement.

---

### M7 -- Publication and independent reproduction

**Deliverables.** Checksums; artifacts authenticated by the method M2 selected;
reproducible-build instructions; a live security-disclosure process; a release
checklist; independent-operator instructions.

**Success metrics.**

| | criterion |
|---|---|
| M7.1 | An independent third party completes all 6 steps -- download, verify, install, join, synchronise, transact: **6/6** |
| M7.2 | Questions asked during the final run that the documents do not answer: **0**. Questions from earlier runs are recorded and folded back into the documents |
| M7.3 | Checksums and authentication verify on >= 2 machines other than the build machine |
| M7.4 | An independent build reproduces the artifact hash. **A hash that does not reproduce is a release blocker.** The release does not proceed until the divergence has been investigated, its cause identified, and both the cause and the reason it is benign documented. An unreproduced hash is never waived on the grounds that it is probably a timestamp |
| M7.5 | A test security report reaches the published contact and is acknowledged within the stated SLA |
| M7.6 | The release checklist is executed end to end at least once before it is relied upon |
| M7.7 | Private assistance given to the third party during the recorded run: **0** |

---

### M8 -- Genesis and controlled launch

**Success metrics.**

| | criterion |
|---|---|
| M8.1 | Launch gates green **before** genesis is minted: 17/17 |
| M8.2 | Genesis generated exactly once; ceremony transcript and all artifact hashes recorded |
| M8.3 | Genesis independently verified by >= 1 party other than the generator, exit 0 |
| M8.4 | The network reaches height `H_launch` within `T_launch` of genesis. **Both values are placeholders until M2 freezes the block-interval and difficulty parameters; M2.8 requires M2 to emit them with their derivation. Arriving at M8 with either value unset is a gate failure, not a detail to settle on the day** |
| M8.5 | Abort procedure dry-run completed **before** launch |
| M8.6 | Rollback drill executed on a live node >= 1 time |
| M8.7 | Named abort decision-maker recorded, together with the public-communication step |

---

### M9 -- `VDP1` discovery experiment (optional, post-launch)

Design review first. **The evaluation criteria below are fixed now, before any
implementation, so that discovery is judged against a standard set in advance
rather than against an impression formed afterwards.**

**Design deliverables.** Framing; version negotiation; port strategy;
address-validity rules; privacy boundaries -- a discovery protocol gossips
operator IP addresses by construction, so the boundary is a deliverable and not
a footnote; anti-amplification limits; **a written adversary model** stating how
many distinct source identities the adversary controls, what network positions
they occupy, and what they can observe; persistence; disablement.

**Predetermined evaluation criteria.**

| | criterion |
|---|---|
| D-1 | **Primary benefit.** With all N published seeds stopped and an address table persisted from a prior session: a discovery node reaches tip in >= 90% of >= 20 trials, and a static-bootstrap node reaches tip in 0% of >= 20 trials. This is the only condition where static bootstrap fails by construction, so it is the only place discovery can demonstrate a real benefit |
| D-2 | **No regression.** With all seeds up, median time-to-first-peer for a discovery node <= 1.2x that of a static node over >= 20 trials |
| D-3 | **Additivity.** `git diff` over `frozen_p2p.rs`, `body_p2p.rs` and `tx_p2p.rs` is **empty**, and a wire capture from a discovery-disabled node is byte-identical to one from a pre-M9 node |
| D-4 | **Adversary measurement.** The written model instantiated with A distinct source identities across S subnets; the fraction of the address table held by the adversary after T insertions is **reported as a number**. No claim of provable resistance is made -- the honest statement is the measured fraction under the stated model, and nothing stronger |
| D-5 | **Anti-amplification.** Response bytes divided by request bytes <= R for every message type, with R fixed in the design document before implementation |
| D-6 | **Default off.** A node with discovery disabled passes the full harness scenario set unchanged |
| D-7 | **Mainnet candidacy** requires D-1 met **on the live public testnet**, not in simulation |

---

### M10 -- Phase 127 exit criteria

Written in the instrument-based format of
[`Phase-126-Exit-Criteria.md`](Phase-126-Exit-Criteria.md): every criterion
names the instrument that measures it and the command that produces the reading.

**Success metrics.**

| | criterion |
|---|---|
| M10.1 | Gates without a named instrument and a runnable command: 0 |
| M10.2 | Three sections kept strictly separate -- public-testnet launch gates, advisory observations, future mainnet gates. Mainnet gates appearing in the launch scorecard: 0 |
| M10.3 | Written confirmation, from evidence rather than assumption, that the legacy stack carrying LR-1 and LR-2 is not in the shipped `veltris-node` path |
| M10.4 | The mainnet soak requirement defined as a duration and a set of events, distinct from M6 |

---

### LR -- Legacy reliability items (tracked, not merged)

| id | item | observed | status |
|---|---|---|---|
| LR-1 | `stress.rs:922` `repeated_runs_on_reused_wallets_are_fully_accepted`, also lines 1127, 1229, 1259 | release batteries, repeatedly; characterised across 38 runs on both sides of commit `290f1c0` | open, characterised |
| LR-2 | `net_sim.rs:1902` `normal_three_node_convergence`, `heights=[8, 8, 1]`; on Linux also `net_sim.rs:2013` `malicious_peer_is_banned_without_partitioning` and `net_sim.rs:2054` `competing_miners_converge_with_staggered_intervals`, same shape (one node left behind) | 1 of 5 worktree debug runs; load-sensitive; 3 isolated re-runs passed. **Linux, M3R validation (Debian 13, release, 2026-09-25/26): the `net-sim` target failed 6 of 21 runs** (~29%, 95% interval roughly 14-50%); in 16 alternating matched runs, 2 of 8 failed on `51642a4` and 2 of 8 with the F-A8-1 fix, so it is independent of M3R. Failing runs take 60-91 s against ~9 s for passing ones (F-A8-2) | **resolved (harness), 2026-09-29.** Root cause, from the failed runs' own node logs: `launch_all` started node 0 and the nodes booting from it back to back; a refused one-shot boot announce left a node reachable only by the legacy 30 s pull loop. `launch_all`, and `partition_and_heal_converges`, which launches by hand, now wait (bounded) for each seed. Afterwards: 30/30 `net-sim` suite runs, 20/20 partition runs, two complete B1 passes (`docs/release/Release-Checklist-Run-2026-09-28.md` §6, a private development record). Legacy `node` harness only; the one-shot boot announce itself is a documented legacy limitation, left unchanged. Not excluded from B1 |
| LR-3 | legacy `Mempool::remove_confirmed` (`mempool.rs:424`) removes confirmed transactions by exact id only. A *different* transaction from the same sender with the same nonce, confirmed elsewhere, leaves the conflicting pooled one behind: nothing else removes it except capacity eviction. The stale entry inflates `pending_sent` and so `next_nonce` (one past the chain's), and the legacy auto-miner builds every candidate with it, which the chain refuses (`NonceMismatch`); the refused candidate leaves the pool untouched, so the node mines nothing until the entry leaves. A restart clears it (the pool is in memory only) | source trace, 2026-09-28, during the RC-4 B1 work (`docs/release/Release-Checklist-Run-2026-09-28.md` §6.3). Reachable in legacy multi-node operation: one wallet on two nodes, a payment resent with a new timestamp and so a new id, or a funded sender double-signing a nonce on purpose. Not reproduced by a test; no existing test covers it | **confirmed, recorded, not repaired**: legacy `node`/miner only. The shipped `veltris-node` uses `econ_mempool`, which revalidates every entry against the new UTXO set on each `update_chain` and is unaffected; the release ships no legacy binary (`build-release.sh`). No consensus, transaction-format or P2P protocol defect. Repairing retired, unshipped code would widen scope without improving the shipped stack |

LR-3 is supporting evidence for M10.3 — one more legacy defect located outside the
shipped path — not the M10.3 confirmation itself.

**No shared root cause is assigned to LR-1 and LR-2.** The available evidence
argues against one: different files, different suites, different build profiles,
different symptoms. Merging them would require applying LR-1's matched-run
methodology to LR-2 first, and a suspicion is not a cause.

**Success metric if undertaken:** LR-2 characterised over >= 30 matched runs,
with an observed failure rate and a stated uncertainty, after which a merge
decision is made on evidence or explicitly declined. Optional, and off the
critical path.

---

## 5. Risk register

Owners: **OP** -- the project owner (resources, custody, decisions).
**IMP** -- implementation. **EXT** -- third parties.

| id | risk | likelihood | impact | mitigation | owner | review at |
|---|---|---|---|---|---|---|
| R-1 | Linux platform defects found late | high | medium | M3 sits early on the critical path with full scenario parity; M3.4 makes finding defects an expected output rather than a delay | IMP | M3 |
| R-2 | Hosts unavailable: not enough independent operators volunteer hosts | medium | high | Independence level and minimum N decided at M1, before the plan depends on them. Under the §10 sourcing rule there is no fallback to project-purchased hosting and none to co-located VMs: M4 and L-2 stay pending until independent operators supply the hosts. Recruitment runs with R-16 | OP | M1 |
| R-3 | No independent third party available for L-12 | medium | high | M1.9 requires the person be identified by name at M1, not discovered to be missing at M7 | OP | M1 |
| R-4 | Genesis minted before parameters are frozen; genesis is one-way | low | **critical** | M8 is last; 17/17 gate before the mint; M2 is dry-run only and M2.7 requires zero genesis generated | OP + IMP | M8 |
| R-5 | Signing-key custody unclear, or the key is compromised | low | high | M2 defines custody, rotation, and compromise procedure before any artifact is signed | OP | M2 |
| R-6 | Faucet drained at launch | high | medium | Budget cap bounds the loss, kill switch bounds its duration, logging enables response -- the M5 launch-critical tier | IMP | M5 |
| R-7 | The `deny_unknown_fields` config trap bites during a live rollback | medium | high | Explicit runbook step (M3.3) and a live drill (M8.6) | IMP | M3, M8 |
| R-8 | A crash or resource exhaustion is found by strangers against a public node | medium | high | Existing hardening and fuzz corpus; disclosure path live before launch; abort criteria agreed in advance | IMP | M7 |
| R-9 | Partition or eclipse over real internet paths | medium | medium | Seed diversity chosen at M1; monitoring at M4; discovery deliberately not relied upon | IMP | M4 |
| R-10 | Seeds share one operator, provider, or region -- a hidden single point of failure | medium-high | medium | M4.2 forces the claim to be stated with evidence rather than implied | OP | M1, M4 |
| R-11 | The 24-hour soak is presented or read as mainnet evidence | low | high (credibility) | M6.9 wording rule and M10.2 separated scorecards | OP + IMP | M6, M10 |
| R-12 | LR-1 or LR-2 masks a defect in the shipped path | low | medium | M10.3 confirms the legacy stack is outside the shipped path from evidence; LR characterisation available if it is not | IMP | M10 |
| R-13 | ~~The repository is 79 commits ahead of `origin/main` and unpushed; publication is blocked~~ **Resolved 2026-09-27:** `main` is pushed (`d6a3e6c`). What remains is whether the repository becomes the public publication channel -- it is not publicly readable today (resource 6). **Decided 2026-09-29:** it stays private; publication goes through a separate sanitized public repository (resource 6), which does not exist yet | medium | medium | Push decision taken at M2 alongside the authentication method | OP | M2 |
| R-14 | Documentation drifts across ten milestones | high | low-medium | `verify-docs` runs in every milestone's validation, not only in documentation milestones | IMP | every |
| R-15 | Scope creep pulls `VDP1` work into the launch path | medium | medium | M9 is gated behind M8; C-3 is contractual | OP + IMP | M8 |
| R-16 | Nobody joins -- the testnet produces no external evidence | medium | high | Recruit participants during M7, before launch; participation is a Sec. 7 objective with a number attached | OP | M7 |
| R-17 | Privacy exposure from IP or subnet controls, or from discovery gossip | medium | medium | M5.6 retention table; M9 privacy boundary as a design deliverable | IMP | M5, M9 |
| R-18 | A defect found after launch requires abandoning the network | low | high | Pre-agreed abort triggers (Sec. 9) and a communication step, decided before they are needed | OP | M8 |
| R-20 | **PE-5 -- the Unix single-writer lock is a sentinel file with no liveness check.** Any termination that skips destructors leaves it behind and the node then refuses to start; `Restart=on-failure` retries into the same refusal until `StartLimitBurst` trips, leaving a seed host down until a human deletes a file. The error message points the diagnosis away from the cause: it says the wallet could not be opened (`LockContention`) and advises restoring `wallet.vwlt` from a backup (observed on Linux, M3R validation A7). The same pattern exists at four lock sites, so one kill may leave several | **high** (certain on any abrupt termination) | **high** | M3R replaces it with kernel-managed `flock`, sequenced *before* M3B so Linux deployment validates the corrected behaviour rather than documenting around it. L-17 gates the launch on it. Rollback to a pre-fix binary is incompatible and is handled in Sec. 9 | IMP | M3R, M3B |
| R-19 | **A seed operator disappears** -- loses interest, loses access, or loses the hardware -- and the seed decays, goes stale, or serves an obsolete tip while remaining on the published list | medium | high | M1.4 requires a written operator-takeover procedure naming who may replace a seed, what credentials that requires, and how the seed list is updated. M1 also fixes a **maximum time a non-responsive seed may remain on the published list** and a seed-operator check-in cadence with a named monitor. The procedure is exercised, not just written: M4.8 executes an end-to-end seed replacement, and Sec. 7's retention objective measures whether operators actually stay | OP | M1, M4, Sec. 7 |

---

## 6. Public-testnet launch gates

All seventeen must be green **before** the genesis is minted.

| gate | condition | instrument |
|---|---|---|
| L-1 | Linux install, start, stop, persistence, upgrade and rollback validated on the supported distro | Linux deployment validation, M3 |
| L-2 | N seed hosts deployed on genuinely separate hosts | multi-host report and independence table |
| L-3 | All seeds agree on tip | harness `Convergence` |
| L-4 | A clean node with only the published seed list synchronises from zero | harness, previously unused host |
| L-5 | The network survives loss of any single seed, exercised once per seed | harness `PeerLossAndCatchUp`, N runs |
| L-6 | Seed replacement executed end to end | runbook plus harness before and after |
| L-7 | Transactions relay across hosts | harness scenario |
| L-8 | Mining works and blocks propagate across hosts | harness `ChainProgress` |
| L-9 | 24-hour soak green on the real deployment | soak report, M6 |
| L-10 | Faucet launch-critical controls implemented; drain rate measured | attack-simulation report, M5 |
| L-11 | Artifacts published with checksums and the M2 authentication method | `verify-docs` plus clean-machine verification |
| L-12 | An independent third party joins and transacts with no private assistance | recorded external run, M7 |
| L-13 | Security disclosure path live and acknowledging | `SECURITY.md` plus a delivered test report |
| L-14 | Ceremony transcript recorded and independently verifiable | documented verification command |
| L-15 | Abort procedure dry-run completed | dry-run record |
| L-16 | Protected components unchanged across the whole phase | `git diff`, below |
| L-17 | **Process locking is kernel-managed on every supported platform**, and an abruptly terminated node restarts without operator intervention | M3R metrics M3R.3 to M3R.7, with the Linux evidence from the live validation |

**L-17 is a launch blocker rather than an operational nicety.** A public testnet
is by definition unattended much of the time. A seed that stays down after a
power cut until somebody logs in and deletes a file is an availability defect
that the launch would discover on behalf of strangers, and the seed list is
published -- so a dead seed is a dead entry in a document other people have
already copied into their configuration.

L-16 is measured across the phase rather than per commit, because a file changed
in one milestone and reverted in another would pass a per-commit check and still
be a consensus change:

<!-- label: command -->
```bash
git diff --stat 3bba3eb..HEAD -- src/header.rs src/block_validation.rs \
  src/asert.rs src/chain_work.rs src/compact_target.rs src/u256.rs \
  src/pow_compare.rs src/genesis.rs src/veltrishash.rs \
  src/frozen_p2p.rs src/body_p2p.rs src/tx_p2p.rs
```

**Passes when the output is empty.** The three wire-protocol modules are
included alongside the consensus components because constraint C-1 makes them
equally frozen for this phase.

**Scope of the list (F-A8-3, recorded 2026-09-26).** L-16 measures these twelve
files and nothing else. Four Phase 127 commits of 2026-09-13 changed consensus
or wire behaviour in files outside it, so L-16 stays empty across them:
`256ea2a` (exact emission schedule: `econ_block.rs`, `chain.rs`, `types.rs`),
`9b67004` (P2P protocol version negotiation: `p2p.rs`, `network.rs`,
`chain.rs`, `rpc.rs`), `1f45c3c` and `8beb16b` (`types.rs`). Disposition:

- **For M3R, M3R.11 is met.** L-16 is empty as defined, and M3R's own commits
  (`4fdabc5`, `ad3302e`, `b218957`) touch only `proc_lock.rs`, the four lock
  sites that delegate to it (`storage_v2.rs`, `frozen_runtime.rs`,
  `econ_wallet_store.rs`, `econ_pool/store.rs`), their tests, the module list in
  `lib.rs`, `Cargo.toml`/`Cargo.lock`, `upgrade-node.ps1` and documentation --
  none of the modules those four commits changed.
- **For the phase, it is open.** Whether C-1 and L-16 are meant to cover the
  economic-consensus and P2P modules those commits changed is a decision for the
  project owner. Until it is made, an empty L-16 shows only that these twelve
  files are unchanged, and should not be quoted as "no consensus change in
  Phase 127".

**Reviewed exception: H-3 (2026-10-02).** The security fix
`58353ac90bf86421f4d145a6068756bb40aba542` ("fix: isolate transaction variant
rejections") changed `src/tx_p2p.rs`, so the command above is no longer empty.
The change is confined to relay state: the rejection cache now records each
rejection under the identity it is true of (`txid`, `wtxid`, or not at all), and
its expiry clock is driven by completed relay rounds. Reviewed against `3bba3eb`,
the wire contract of `src/tx_p2p.rs` is unchanged byte for byte: the `Message`,
`RejectCode` and `WireError` enums, every constant (message tags, frame magic,
size and count limits), and `encode_message`, `decode_message` and
`frame_total_len`. No other protected file differs. The project owner approved
the fix and this disposition.

The exception is that commit and nothing else. L-16 and constraint C-1 keep their
full scope; any later difference in a protected file, including a further change
to `src/tx_p2p.rs`, needs its own review and recorded disposition before L-16 can
pass. Until then L-16 passes when **either** the command above prints nothing,
**or** both of the following hold:

<!-- label: command -->
```bash
git log --format=%H 3bba3eb..HEAD -- src/header.rs src/block_validation.rs \
  src/asert.rs src/chain_work.rs src/compact_target.rs src/u256.rs \
  src/pow_compare.rs src/genesis.rs src/veltrishash.rs \
  src/frozen_p2p.rs src/body_p2p.rs src/tx_p2p.rs
git diff --stat 58353ac90bf86421f4d145a6068756bb40aba542..HEAD -- src/header.rs \
  src/block_validation.rs src/asert.rs src/chain_work.rs src/compact_target.rs \
  src/u256.rs src/pow_compare.rs src/genesis.rs src/veltrishash.rs \
  src/frozen_p2p.rs src/body_p2p.rs src/tx_p2p.rs
```

The first prints exactly `58353ac90bf86421f4d145a6068756bb40aba542`, and the
second prints nothing.

---

## 7. What constitutes a successful public testnet

Launching is not success. These objectives are evaluated during operation and
summarised at M10.

| objective | measurable target |
|---|---|
| **Minimum operating duration** | >= 90 days of continuous *network* liveness -- not the uptime of any single node. The longest chain halt is recorded, against a maximum stated at M1 |
| **Independent node participation** | >= 5 nodes operated by >= 3 people other than the project, sustained >= 30 days. Participation is sampled and plotted, not asserted |
| **Operator retention** | Of independent operators who complete a first synchronisation, **>= 60% are still running a node 30 days later**. Median operator tenure is recorded, and departures are surveyed for cause where the operator is willing. Retention is reported **separately from participation**: a headcount that holds steady while every individual behind it churns is a different network from one with a stable operator set, and the two must not be allowed to produce the same number |
| **Successful upgrades** | >= 2 coordinated releases applied across the fleet with **0 unintended forks**; >= 1 rollback executed on a live node and recovered |
| **Recovery validation** | >= 3 faults, injected or real, each recovered **without manual chain surgery**, each with a written timeline |
| **Transaction propagation** | >= 1,000 transactions; propagation-time distribution recorded; >= 99% reaching every reachable node |
| **Mining stability** | Block-interval distribution over >= 90 days compared against target; ASERT observed through at least one hashrate change of >= 2x upward **and** one of >= 2x downward |
| **Incident response** | >= 1 incident, real or exercised, handled through the disclosure process; time-to-acknowledge and time-to-fix recorded |
| **Operator feedback** | >= 5 structured reports from independent operators; every documentation defect they surface either closed or explicitly declined |
| **Faucet** | Operated for the full duration within budget; drain events and control effectiveness recorded |

### 7.1 Exit criteria for advancing toward mainnet

Meeting the table above is **necessary and not sufficient**. Advancing
additionally requires, and these are formalised as a separate scorecard at M10:

- a materially longer continuous soak on a value-bearing configuration, spanning
  at least one upgrade cycle and one unplanned-fault recovery -- explicitly not
  the 24-hour M6 run;
- an independent security review by someone outside this project;
- an economic-parameter review -- emission, fees, faucet policy -- against
  observed testnet behaviour rather than against intention;
- zero open critical or high findings;
- LR-1 and LR-2 either resolved, or excluded from the shipped path with
  evidence;
- a key-custody model appropriate to real value, distinct from the testnet
  model;
- and an explicit decision by the project owner that the evidence justifies it.

**Mainnet readiness is a judgement made on evidence. It is not produced
automatically by evidence**, and no accumulation of green gates converts itself
into that decision.

---

## 8. Dependencies

**Critical path: M1 -> M3A -> M3R -> M3B -> M4 -> M6 -> M8.**

| milestone | blocked by | blocks |
|---|---|---|
| M1 | M0 | everything |
| M2 | M1 (network identity needs the topology) | M7 (authentication), M8 (launch timing, ceremony) |
| M3A | M1 (what to validate) | M3R, M3B |
| M3R | M3A (the defect was found by M3A's artifact review) | **M3B**, and therefore M4, M6, M8 |
| M3B | M3R, plus R-1 and R-2 | M4, and therefore M6 and M8 |
| M4 | M3B, external hosts from independent operators (§10) | M6, M8 |
| M5 | M1; realistic measurement wants M4 | M6, M8 |
| M6 | M4, M5 | M8 |
| M7 | M2 (authentication method), M3 (Linux artifacts) | M8 |
| M8 | M1-M7 all frozen | M9, M10 |
| M9 | M8 | nothing; optional |
| M10 | all | phase closure |

---

## 9. Abort and rollback

**Pre-genesis abort.** Any launch gate red, or any protected component modified.
The cost of aborting here is time only -- which is precisely why the genesis is
minted last.

**Post-genesis abort.** The genesis is one-way; aborting after launch means
declaring the network dead and starting again with a new one. Triggers:

- consensus divergence or a chain split unresolved within the interval stated at
  M1;
- any defect admitting an invalid block or an invalid transaction;
- a remotely reproducible crash or resource exhaustion against a public node;
- the faucet drained past budget with no effective control;
- compromise of the faucet key or of the artifact-signing identity.

Each trigger requires the named decision-maker from M8.7 and a public
communication step.

**Software rollback** -- routine, and not an abort. Revert to the previous
release. The release checklist carries a known hazard: `NodeConfig` is
`#[serde(deny_unknown_fields)]`, so an older binary **refuses a configuration
file written by a newer one** and will not start unless `node.toml` is restored
alongside the binary. The resulting serde error names only the fields of the
section the unknown key landed in, which makes the cause hard to identify under
pressure. This is drilled at M8.6, before it is needed rather than after.

**Second rollback hazard: lock artifacts across M3R (recorded 2026-08-01).**
Post-M3R the lock file is a permanent fixture of a data directory -- it is
opened and locked rather than created and deleted, so it is **always present**
after the node has run. A **pre-M3R binary** uses `create_new` and treats
presence as contention, so **rolling back across M3R fails to start**. Observed
on Linux (M3R validation A7), the message says the wallet could not be opened
(`LockContention`) and advises restoring `wallet.vwlt` from a backup; the wallet
is intact, and the fix is the lock step below. Every rollback across that boundary
must remove the lock artifacts alongside restoring `node.toml`.

**The ordering requirement, which is not optional:**

> **A rollback script may remove lock artifacts only after the node is confirmed
> stopped** -- not merely asked to stop. Confirmation means the supervisor
> reports the unit inactive and no process holds the directory, checked, not
> assumed.

Removing a lock file under a live node is the one thing the post-M3R design
forbids outright: with a kernel lock the file is a handle to lock rather than a
signal, and unlinking it lets a second process create a fresh file and lock a
different inode -- two writers, two inodes, one directory, and no error from
either. That is a worse outcome than the failed rollback it would be trying to
avoid.

So the sequence is fixed: **stop, confirm stopped, remove lock artifacts,
restore the binary and its `node.toml` together, start.** M3B's `upgrade-node.sh`
implements it, `upgrade-node.ps1` gains it at M3R, and M3.3's required rollback
exercises it in the same run as the `deny_unknown_fields` hazard.

---

## 10. External resources

Resources the plan depends on. Several have been moved earlier than the
milestone that consumes them, so that they stop being surprises.

**Sourcing rule: $0 creator-funded recurring infrastructure.** The project
owner decides, holds authority, and holds custody where this plan says so. The
owner is **not** required to buy, rent, or permanently operate any host, static
address, domain or DNS record, seed, faucet, explorer, pool, public RPC endpoint,
or monitoring. Hosting resources come from **independent operators**: community
volunteers or other participants. Where no independent operator has come
forward, the milestone or gate that depends on the resource stays **pending**.
The requirement is not reduced to match what is available. The owner's own
hardware may serve development and local validation, as it did for resource 1.
It never counts toward independence: virtual machines on one physical validation host,
separate processes, and separate ports are one host (M4).

| # | resource | blocks | needed by |
|---|---|---|---|
| 1 | A real Linux host, and the decision on which distro and version is *supported* | M3 -> M4 -> M6 -> M8 | M3 |
| 2 | >= 3 separate hosts on separate physical machines, supplied by independent operators, meeting the independence levels frozen in [Public-Testnet-Architecture.md](../testnet/Public-Testnet-Architecture.md) §10.2 | M4, L-2 | M4 |
| 3 | A reachable IP address for each of those hosts, and each host operator's authority to open the port matrix. The seed list carries IP addresses, not names ([Static-Bootstrap-Policy.md](../testnet/Static-Bootstrap-Policy.md) §1.2), so no domain or DNS record is required | M4 | M4 |
| 4 | The artifact-authentication decision and custody of any signing key. A signing identity will not be generated or held on the project owner's behalf | M2 -> M7, L-11 | **M2** |
| 5 | A security reporting channel, and who monitors it. The intended channel is GitHub private vulnerability reporting on the public repository ([SECURITY.md](../../SECURITY.md)), which needs no e-mail address, domain or paid service | M7, L-13 | M2 |
| 6 | A publication channel. **Decided 2026-09-29 (§12): a sanitized public GitHub repository, created by the clean-snapshot process of `docs/release/Public-Snapshot.md`, is the primary public publication surface.** It is to carry the sanitized source, the operator documentation, the authenticated seed list ([Static-Bootstrap-Policy.md](../testnet/Static-Bootstrap-Policy.md) §1.4, which M4.4, M4.5 and M4.8 run against), the release-authentication public key, the security reporting channel (resource 5), and release material or its authenticated location. The private development repository stays private as the development archive, and its history is never published. **Not yet true:** the public repository does not exist, has no URL, and publishes nothing | M7 | M2 |
| 7 | An independent third party for L-12 | L-12 | **M1** to identify, M7 to run |
| 8 | Whether seeds must be operated by more than one person, or one operator on separate hosts is acceptable for a testnet | M1, M4, R-19 | M1 |
| 9 | Named abort decision-maker, and the public communication channel | M8 | M1 |
| 10 | Intended testnet duration, and who watches it | Sec. 7, M1 | M1 |

Items 1 to 3 hold the critical path.

---

## 11. Effort

Estimated in the unit this project has actually run at -- roughly one working
session per Phase 126 milestone.

| milestone | sessions | note |
|---|---|---|
| M0 | 0.5 | this document |
| M1 | 1 | document and review cycle |
| M2 | 2 | ceremony and authentication, two dry runs |
| M3 | 2-3 | first execution on a new platform; highest expected defect density |
| M4 | 2 | plus real-world debugging that cannot be predicted in advance |
| M5 | 1-2 | evaluation, then implementation of the selected tier |
| M6 | 1 plus 24 h wall-clock | mostly waiting |
| M7 | 1-2 | the second session driven by third-party feedback |
| M8 | 1 | short, if the gates were honest |
| M9 | 1 design plus 1-2 implementation | optional, post-launch |
| M10 | 1 | |
| LR | 1 | optional |

**Approximately 13 to 16 sessions on the mandatory path**, gated far more by
resource availability than by engineering time. M3 and M4 carry the most
uncertainty because everything about them is a first execution.

---

## 12. Amendments

| date | amendment | approved by |
|---|---|---|
| 2026-07-30 | Document created as the Phase 127 engineering contract | project owner |
| 2026-07-31 | M2 accepted at `046f06d`. **M2.3 materiality determination** recorded below | project owner |
| 2026-07-31 | M3 split into **M3A** (planning, complete) and **M3B** (execution, blocked). M3A accepted at `0ddaac8`. **M3B resumes immediately once R-1 and R-2 are satisfied**; the roadmap is not reordered and M3B is not cancelled or deferred | project owner |
| 2026-08-01 | **M3R inserted** as a mandatory critical-path milestone: **M3A -> M3R -> M3B -> M4**. Recorded as a public-testnet launch blocker (**L-17**); PE-5 entered in the risk register as **R-20**; the rollback incompatibility with pre-M3R binaries and the stop-confirm-then-remove ordering recorded in Sec. 9. Rationale: M3B validates Linux deployment, and it should validate the corrected locking behaviour rather than document around a known defect | project owner |
| 2026-09-24 | **R-2 satisfied.** Debian 13 recorded as the supported Linux validation platform for M3B in [`../testnet/Linux-Execution-Decisions.md`](../testnet/Linux-Execution-Decisions.md); R-3 (systemd) and R-4 (nftables) follow from it and are **unconfirmed on a host until M3B executes**. M3B's remaining blockers are **R-1** and **M3R** (L-17). The platform decision is not Linux validation and M3B is not started | project owner |
| 2026-07-31 | **M5 accepted**, across `1d9c97c..5fdefda` — M5.1 `1d9c97c`, M5.2 `3cc452f`, M5.3 `9004d89`, M5.4 `ace9fac`, closeout M5.5 `5fdefda`. All seven success metrics M5.1 to M5.7 met, M5.6 **after a correction** that completed the retention enumeration during its own conformance check. Measurements are **stage 1 only**; the stage-2 obligations, and what this evidence does not cover, are in §15 of [`../testnet/Faucet-Hardening.md`](../testnet/Faucet-Hardening.md) | project owner |
| 2026-09-26 | **M3R.9, and the Windows halves of M3R.3 and M3R.4, accepted with rationale, not passed.** No Windows host is available for runtime validation and no Windows battery evidence from the M3R Windows stage (`4fdabc5`, 2026-08-01) was found; code review shows the Windows lock path was intentionally left unchanged. A Windows runtime battery is **required** before any release that ships Windows binaries or Windows operator tooling, and no later than the first milestone requiring Windows release validation. Determination and conditions below | project owner |
| 2026-09-26 | **M3R complete** (launch gate L-17), closed at `72a1ad737d6993955cafd65a0e9701ea00882612` after the Linux live validation on Debian 13 (systemd 257). **A0-A8:** A0 PASS (with F-A0-1, a checklist defect); A1-A7 PASS on the F-A8-1 binary `f94afb33` (`b218957`), re-run after that fix -- A6 including a real hard reset, and A7 reproducing the pre-M3R rollback hazard deliberately (M3R.10); A8 PASS on all four gates in one run at `81b9fa6` with the `f393698` script: whole suite 1641 passed / 0 failed, `attack-sim` all-zero columns, L-16 empty, `verify-docs` PASS. **M3R.8 PASS:** SIGTERM handled identically to SIGINT at all 16 `ctrlc` call sites, with no surviving children, against a pre-M3R negative control that died on SIGTERM. **M3R.9, and the Windows halves of M3R.3 and M3R.4: accepted with rationale, not passed** (determination below). M3R.1-M3R.8, M3R.10 and M3R.11 met. Windows/Linux differences: F-A8-1 (a forked child shares the lock until `exec`; Unix only, fixed in `b218957`) and G-7's holder pid, readable only on Unix. Fixed during validation: F-A8-1, F-A8-5 (`f393698`); documented: F-A7-1, G-6, F-A8-2 (LR-2), F-A8-3 (L-16 scope, open for the phase); still open: F-A6-1 (unit `StartLimit*` keys, for M3B B1), F-A7-2, F-A7-3, F-A0-1, F-A8-4. Evidence: `~/m3r-run-20260925T040831Z/` on the validation host, indexed by its `log.txt` -- not in the repository | project owner |
| 2026-09-27 | **M3B complete, accepted.** Executed on Debian 13 (kernel 6.12.107, systemd 257, nftables 1.1.3), reported against M3.1–M3.6 in [M3B-Linux-Validation-Report.md](M3B-Linux-Validation-Report.md). **M3.1** 33 scenarios (the 24 parity cases, L1, L2, L4–L6, four M3.3 cases) plus L3. **M3.2** final run 33/33 and L3 1/1. **M3.3** two upgrades and two rollbacks, the second across the `deny_unknown_fields` hazard. **M3.4** F-B3-1 to F-B3-16 each fixed and revalidated, accepted with reasoning, or recorded as a follow-up (F-B3-13, Rust). **M3.5** zero scenarios passed on Windows evidence, simulation or reasoning. **M3.6** `scripts/verify-docs.sh` (the same checks as `verify-docs.ps1`, plus the Linux scripts' own options) PASS, and every Linux command in the operator documents executed, per the report's ledger. Readiness R-7 satisfied by the project owner's review and approval at acceptance. Launch-gate item T-1/O-4 closed on this evidence (Public-Testnet-Scorecard.md). Evidence: `~/m3b-run-20260927T005251Z/` on the validation host -- not in the repository | project owner |
| 2026-09-27 | **M1 accepted with two open external dependencies.** Delivered at `c094399` (2026-07-31); its acceptance had not been recorded. M1.1–M1.4 and M1.6–M1.8 met: N = 3 seeds and K = 1 tolerated loss, with the consequence of a second loss stated ([Public-Testnet-Architecture.md](../testnet/Public-Testnet-Architecture.md) §10.1); the port and firewall matrix, 10 of 10 cells (§10.5); procedures P-1 to P-5 and sufficiency tests SB-1 to SB-4 ([Static-Bootstrap-Policy.md](../testnet/Static-Bootstrap-Policy.md)); `verify-docs` passing; no `VDP1` launch dependency. **Open:** M1.5, the seed-list publication location (Static-Bootstrap-Policy §1.4), and M1.9, the L-12 third party named -- external resources 6 and 7 (§10). L-4 and L-12 cannot pass until both close. Also corrected: M8.1 and R-4 counted 16 launch gates; §6 has had 17 since L-17 was added on 2026-08-01 | project owner |
| 2026-09-27 | **C-1a: outbound transaction publishing (P2P-1).** Relay ran one way — a node pulled from the peers it dialled and served those that dialled it — so a node nobody dials, which is any ordinary participant behind NAT, could never get its own transaction out. Amended, narrowly and before any public genesis: a `VTP1` server bound with a push inbox answers a client's `Announcement(txid)` with `RequestTx` or declines it with `InventoryTx`, and queues the `Transaction` the client then delivers; a delivery is a **receipt, not an admission** — the node admits it later through `Mempool::admit` and relays it onward only once admitted. **Unchanged:** `protocol_version`, the message set, framing, identity checks, unknown-message handling, consensus, the transaction format, and the twelve L-16 files. Old and new nodes interoperate: an older server answers an offer with the `Reject { Unexpected }` it always sent, which scores nobody, and a new client then stops offering to it for a while. Bounded by an inbox limit on items and bytes, one outstanding request per connection, a per-connection announcement cap, the per-address request allowance, and a per-round admission cap; a pushed transaction no honest node produces (bad signature, non-canonical, coinbase) is scored against its sender. Block publishing (`VBP1`) is not part of this amendment | project owner |
| 2026-09-27 | **C-1a extended to `VBP1`: outbound block publishing (P2P-2).** A block left a node only when another node dialled it, so a miner behind NAT could mine but never publish. Now, on the body connection a node already opens each round, it asks the peer's tip with the existing `VFP1` `Tip`, and offers the blocks of its **active** chain above where the peer's chain meets it — at most 4 per round, walking back at most 64 headers — as `BodyAnnouncement` → `RequestBodies` → `BlockBody`. A delivery is a **receipt**: the announced identity is untrusted and is recomputed before anything is stored, a mismatch is refused, and a block is **validated and accepted** only by the unchanged `add_header` → `add_body` path, exactly as a mined or pulled block is; it becomes **relayable** only if the chain then counts it `Active`, so stale and side-branch blocks are never offered onward, and offers stop once tips agree. **Unchanged:** `protocol_version`, the message set, framing, identity checks, unknown-message handling, consensus, the block format, VeltrisHash, and the twelve L-16 files. Older servers answer an offer with the `Reject { Unexpected }` they always sent — unscored — and pull synchronization with them is unchanged. Bounded by an inbox limit of 8 blocks and 8 MiB across all connections, one outstanding request per connection, 64 announcements per connection, the per-address request allowance, and 2 full block verifications per round; a block that fails the frozen header pipeline, does not match its header, or is economically invalid is scored against its sender and cached | project owner |
| 2026-09-28 | **$0 creator-funded recurring-infrastructure sourcing rule (§10).** Hosting resources are supplied by independent operators, not bought or permanently run by the project owner. Resource 2 no longer asks "how much independence to buy". Resource 3 no longer offers DNS names, which the node refuses (Static-Bootstrap-Policy §1.2). Resource 5 names the no-cost reporting channel. R-2 is restated as a shortfall of volunteer hosts. The M4 independence table states that virtual machines on one physical host, separate processes, and separate ports are not independent hosts. **No milestone, metric, gate, count, duration, or independence level changes.** N = 3, K = 1, the §10.2 independence levels, L-2, L-4 to L-9, L-12, L-13, M4.1 to M4.9, M6, M7, the §7 objectives and §7.1 are as they were. What depends on independent hosts stays pending until independent operators supply them | project owner |
| 2026-09-28 | **Recorded late: static-bootstrap address format (G5, Phase 127 M4 preparation, `cfa3a37`, 2026-09-27).** The M1 freeze (`c094399`) specified bare hostnames and relied on DNS repointing for seed replacement and takeover. The shipping `veltris-node` has refused hostnames since Phase 125 (`3293e7f`), so that list could not be used. G5 changed [Static-Bootstrap-Policy](../testnet/Static-Bootstrap-Policy.md) §1.2 to bare IP addresses, enforced by `tests/multihost_seed_format.rs` and `verify-docs.sh` check 8. It should have been recorded here at the time. **Also reconciled:** [Mainnet-Criteria](../Mainnet-Criteria.md) M-23 ("DNS seeds live"), plus O-1 in [Public-Testnet-Scorecard](../Public-Testnet-Scorecard.md) and [Technical-Debt](../Technical-Debt.md), all inherited from the prototype architecture. They now require the published, authenticated address seed list, which aligns the readiness documents with the shipping node and the frozen policy. The policy states the trade-off: an address cannot be repointed, so configured nodes follow a replacement only when their operators apply the updated list. **No readiness criterion was weakened.** Seed count (N = 3, and ≥3 for M-23), host and provider independence, geographic distinction, external reachability, ≥99% availability over ≥30 days, publication, authentication, O-1's blocker status and severity, L-4, L-6, SB-1 to SB-4, M4.4, M4.5, M4.8 and M-22 are unchanged | project owner |
| 2026-09-29 | **Resource 6 decided; M1.9 met with the name held privately; M1.5 still open.** **Resource 6:** the primary public publication surface is a sanitized public GitHub repository, created from the clean snapshot of `docs/release/Public-Snapshot.md`; the private development repository stays private as the archive, and its history is never published (§10). The public repository is the intended location of the authenticated static seed list. **M1.5 stays open.** It is met only when that list is actually published there and satisfies [Static-Bootstrap-Policy.md](../testnet/Static-Bootstrap-Policy.md) §1.4 conditions 1–5, and L-4 cannot pass before then. **Not yet true:** no public repository and no public URL exist; no seed list, public key or release artifact is published; the signing key does not exist (resource 4), so M2.5 tier 2 is still pending; GitHub private vulnerability reporting is not enabled or tested (resource 5); M-17 is still pending publication. `docs/release/Release-Authentication.md` §2 D's revisit condition, a CI-based channel with federated identity, is not triggered: this decision selects where material is published, not how it is signed. **M1.9:** the independent third party required by L-12 has been identified by name by the project owner. The name is held privately, outside the repository, as the M3R and M3B evidence is, because tracked files are published by the snapshot; no identifying detail is recorded here. Nothing was created, published, generated or enabled by this entry. **No milestone, metric, gate, count, duration or independence level changes** | project owner |
| 2026-10-02 | **L-16 reviewed exception for H-3.** `58353ac` changed only relay state in `src/tx_p2p.rs`; the wire contract is unchanged. That commit alone is excepted, and L-16 and C-1 keep their full scope (§6) | project owner |
| 2026-10-03 | **Artifact-signing custody clarified for shared build and signing hardware.** In [Custody.md](Custody.md) §2, "machine" and "build server" mean the operating environment and its role. The signing key may be generated (F2) and used (F3) on hardware that also runs the build environment only inside a dedicated isolated signing environment: booted from owner-controlled removable media, with the build environment shut down and unmounted, the network disconnected, the encrypted secret and its backups only on dedicated removable media, and only public material crossing. Every earlier custody rule stands. Release commit `96bf645` and its validation are unaffected | project owner |
| 2026-10-03 | **Release-signing tool selected: minisign.** It implements the method M2 already chose -- a SHA-256 manifest, one detached signature over it, the public key published inline ([Release-Authentication.md](Release-Authentication.md) §3). The version that makes the real key is recorded at F2. The command forms are in the checklist's section F. `scripts/check-private-keys.sh` refuses private-key contents, including minisign's encrypted secret keys, in the public snapshot and in release bundles. No key exists, and F2 to F4, M2.5 tier 2 and every gate are unchanged | project owner |

### M2.3 materiality determination (2026-07-31)

M2.3 requires the final run to execute the written procedure literally. The
16/10 literal pair ran *before* §5.7 was corrected, and the standing rule is that
evidence for M2.3 must come from executing the final text. M2.3 was nonetheless
accepted as **MET**, on an explicit materiality finding rather than by
assumption:

- the literal pair executed the documented commands, flags, inputs and ordering
  successfully, with all identity fields reproducing and zero unclassified
  differences;
- the post-run §5.7 changes corrected **operator-visible descriptions** of
  `--progress`;
- they altered **no** executable ceremony step, command, flag, input, ordering
  requirement, artifact requirement, or verification criterion;
- the completed execution is itself what supplied the evidence for those
  corrections;
- a third run would repeat byte-identical executable instructions and would not
  test a materially different procedure.

Recorded so the decision is explicit rather than implied. The general rule is
unchanged: a procedure change that touches an executable step still requires
re-execution.

M2.5 remains **partly met**, blocked solely by the recorded external
signing-identity dependency (§10, resource 4). That dependency is not grounds to
reopen M2.

### M3R.9 acceptance with rationale (2026-09-26)

M3R.9 requires Windows behaviour to be **identical to the pre-change baseline**,
and names the full Windows battery (Lock-Remediation-Plan §9.5) as its evidence.
M3R.3 and M3R.4 each have a Windows half resting on the same battery: a second
live acquisition refused "on both platforms", and a successful start after
`TerminateProcess` on Windows. That evidence does not exist: no Windows host is
available, and a search of the repository history and the validation host found
no battery result from the M3R Windows stage. **M3R.9, and the Windows halves of
M3R.3 and M3R.4, are therefore recorded as accepted with rationale**, not as
passed. They are not met on evidence, and nothing below should be quoted as if
they were.

**Rationale -- what code review establishes.** The Windows lock path was left
unchanged by design (Lock-Remediation-Plan §3), and the source bears that out:

- pre-M3R (`921b306`), all four lock sites opened the lock file with
  `share_mode(0)` and did not remove it on drop (`remove_on_drop: false` on
  Windows); `src/proc_lock.rs` does the same, once, for all four;
- since `4fdabc5`, the only Windows-reachable change to the lock code is
  `b218957` (F-A8-1): `Drop` now calls `platform::release`, which is an empty
  function on Windows, so the handle still closes when the lock is dropped,
  exactly as before. It was compile-checked for `x86_64-pc-windows-gnu`; it has
  not run on Windows;
- `f393698` (F-A8-5) changes `scripts/verify-docs.ps1` to use no `.exe` suffix
  off Windows; on Windows it resolves the same names as before. Not run on
  Windows.

**What this does not establish.** Reasoning cannot show runtime identity. In
particular it does not cover: the Windows battery itself; cross-process
contention and forced termination on Windows (the Windows halves of M3R.3 and
M3R.4); the rollback path `ad3302e` added to `upgrade-node.ps1` (an intended
Windows change, never recorded as executed); `verify-docs.ps1` under Windows
PowerShell 5.1; or Windows-reachable changes made after M3R for other reasons
(storage v2 as the default, `d535d82`), which a battery run today will also
exercise.

**Condition.** A Windows runtime battery is **required before any release that
ships Windows binaries or Windows operator tooling** (`scripts/package-testnet.ps1`
output, `deploy/testnet/windows/`), **and no later than the first milestone
requiring Windows release validation**. It consists of Lock-Remediation-Plan
§9.5 -- full library suite, `attack-sim --scenario all`, `soak`, `net-sim`,
`verify-docs` under both Windows PowerShell 5.1 and pwsh 7, and an
`upgrade-node.ps1 -Rollback` across M3R -- plus, for M3R.3 and M3R.4, a second
node refused on a live data directory and a successful start with no file
removed after `taskkill /F` of a running node. It runs at the then-current
commit, with the lock behaviour compared against `921b306`. Any lock-behaviour
difference is treated as M3R.9 prescribes: a refactoring defect, and a stop for
the release that depends on it. Until it passes, Windows lock behaviour is a
**known unvalidated item** in the release checklist, not a known-good one.

**Scope.** This acceptance covers M3R.9 and the Windows halves of M3R.3 and
M3R.4 only. Every other M3R metric, and the Unix halves of M3R.3 and M3R.4, were
measured on the Linux validation host (its private run directory, A0-A8 and
M3R8).

### M3B resumption condition (2026-07-31, updated 2026-09-26)

*(Historical: all three held on 2026-09-26 and M3B ran; see §12.)* M3B was
**open and blocked**, not deferred and not cancelled. It resumed the moment all
of the following held, and nothing else was required to restart it:

| | requirement | status | who supplies it |
|---|---|---|---|
| **R-1** | a real Linux host with root or sudo, reachable | **MET 2026-09-26** — a Debian 13 VM (hostname withheld) | project owner (external resource 1) |
| **R-2** | supported distro and version decided and recorded | **MET 2026-09-24** — Debian 13, recorded in [`../testnet/Linux-Execution-Decisions.md`](../testnet/Linux-Execution-Decisions.md) | project owner |
| **M3R** | process lock and termination remediation complete (launch gate L-17) | **MET 2026-09-26** — closed at `72a1ad737d6993955cafd65a0e9701ea00882612`; M3R.9 and the Windows halves of M3R.3 and M3R.4 accepted with rationale (§12) | implementation |

R-2 was a decision, not a procurement: it fixed the init system (systemd), the
firewall backend (nftables) and the package layout, none of which could be
written against an unnamed distro without guessing. Deciding it is not Linux
validation — R-3 and R-4 remain unconfirmed on a host until M3B executes.

*(The M3B prerequisite **R-2** and risk-register **R-2**, "Hosts unavailable",
are independent identifiers that happen to collide.)*

Work on other milestones in the interim does not weaken this. If R-1 is
satisfied and M3R is complete while another milestone is in flight, M3B is
scheduled at the next milestone boundary rather than held to the end of the
roadmap -- M4, M6 and M8 all depend on it, so every week it waits is a week the
launch path is blocked behind it.

---

## Related

- [Phase-126-Exit-Criteria.md](Phase-126-Exit-Criteria.md) -- the gate format this
  phase reuses, and the source of prerequisites P-1 to P-10
- [Reproducible-Builds.md](Reproducible-Builds.md) -- what M7.4 measures against
- [Public-Testnet-Architecture.md](../testnet/Public-Testnet-Architecture.md) -- revised at M1
- `docs/testnet/Static-Bootstrap-Policy.md` -- created at M1, so it is named here
  rather than linked; `verify-docs` checks that every link in this document
  resolves, and a contract that ships with a dead link is a contract nobody
  trusts the second time
- [Peer-Discovery-Design.md](../testnet/Peer-Discovery-Design.md) -- deferred to M9
- [Multi-Host-Validation.md](../testnet/Multi-Host-Validation.md) -- the harness M4 runs
- [Runbooks.md](../testnet/Runbooks.md) -- incident procedures extended at M8
