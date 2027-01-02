# Mainnet Launch Criteria

Every requirement that must be satisfied before Veltris mainnet genesis. Each item
is stated so that it can be objectively marked done or not done — **no vague
criteria**.

**Mainnet is not launched, has no date, and cannot be launched by any current
build** (`mainnet_launchable: false`; `--network mainnet` is refused). This
document defines the bar, not a schedule.

Cross-references: [Protocol-Governance.md](Protocol-Governance.md) (G-xx) ·
[Technical-Debt.md](Technical-Debt.md) · [Fair-Launch-Policy.md](Fair-Launch-Policy.md)

---

## A note on ordering

Several items are **free before genesis and extremely expensive after**. They are
marked **⚑ PRE-GENESIS** and should be decided first, because after genesis each
requires a flag-day hard fork:

- **M-03** mainnet PoW algorithm (G-01)
- **M-06** signature domain separation (G-04)
- **M-04** fork-activation mechanism (G-14)
- **M-05** protocol version negotiation (G-16)

---

## MANDATORY

### Consensus and protocol

| ID | Requirement | Done when |
|---|---|---|
| **M-01** | **Block-size and/or transaction-count limit decided and implemented** (G-02) | A consensus rule exists with a specific value; tests C-39 assert at-limit accepted and over-limit rejected; `MAX_RECORD_BYTES` ≥ the chosen limit so no v1/v2 divergence remains |
| **M-02** | **Block-timestamp policy decided and implemented** (G-03) | A specific rule (e.g. median-time-past monotonicity) is in `Consensus.md`, implemented, and test C-12 asserts boundary accept/reject |
| **M-03 ⚑** | **Mainnet proof-of-work algorithm decided** (G-01) | The mainnet profile explicitly names its PoW algorithm and parameters, is documented, and a live multi-node testnet has run that exact algorithm for ≥ 30 consecutive days |
| **M-04 ⚑** | **Hard-fork activation mechanism implemented** (G-14) | Height-activated (or equivalent) consensus rules exist in code, and **one real fork has been executed end-to-end on testnet**, including the abort path |
| **M-05 ⚑** | **Protocol version negotiation** (G-16) | Two nodes with different protocol versions inside the supported range peer successfully; a rolling upgrade is demonstrated on testnet without a synchronized restart |
| **M-06 ⚑** | **Signature domain separation decided** (G-04) | Either a chain-id is included in `signable_bytes` (and tested), or a written decision records why it is not |
| **M-07** | **Difficulty response modelled** (G-07) | A written simulation report covers ≥10× influx, ≥90% exodus, and whether `MAX_DIFFICULTY=12` is reachable; any resulting change is implemented and tested |
| **M-08** | **Genesis parameters finalized and published** | Mainnet chain id, magic, genesis hash, timestamp, difficulty, ports and PoW are fixed, published, and reproduced identically by ≥3 independent parties |
| **M-09** | **Consensus rules fully documented** | `Consensus.md` states every rule in [Consensus-Surface.md](Consensus-Surface.md), including the coinbase-maturity rule (D-5), with no rule enforced only implicitly |
| **M-10** | **`mainnet_launchable` gate deliberately flipped** | The flag flips in a dedicated, reviewed commit that references the completed criteria — never as a side effect |

**M-01 status: met.** The frozen economic consensus limits a block's canonical
serialized body to `MAX_BLOCK_BODY_BYTES` = 1,000,000 bytes, and
`validate_economic_block` rejects a larger body before any economic processing.
The C-39 boundary tests in `src/econ_block.rs` show a fully valid body of exactly
1,000,000 bytes accepted and one 41-byte output over (1,000,041 bytes) rejected
as `BodyTooLarge`. `MAX_RECORD_BYTES` (32 MiB = 33,554,432 bytes) exceeds the
limit, so no v1/v2 storability divergence remains for a valid block. M-01 asks
for a block-size *and/or* transaction-count limit, so no separate consensus
transaction-count rule is needed; template and mempool transaction-count caps
remain policy.

**M-02 status: met (reconciled 2026-10-02).** For the shipped `veltris-node`
stack:

- **Rule:** `docs/Consensus.md`, "Timestamps (G-03)": a non-genesis block's
  timestamp must be strictly greater than the median time past (MTP) of up to 11
  ancestors; a timestamp beyond `now + 1800` s is deferred, not invalid.
- **Implementation:** the frozen header pipeline, `validate_header` in
  `src/block_validation.rs` (rejection `TimestampTooOld`), which
  `FrozenChain::append_at` (`src/frozen_chain.rs`) runs for every header the
  node accepts; `median_time_past` and `check_timestamp` in `src/types.rs`.
- **Test C-12, boundary accept/reject:** `tests/timestamp_consensus.rs` —
  `published_timestamp_validation_vectors` (equal to MTP rejected, one second
  above accepted, one second below rejected) and `r1_strict_greater_than_mtp`;
  through the pipeline, `timestamp_at_or_below_mtp_is_rejected` in
  `src/block_validation.rs`. [Consensus-Test-Matrix](Consensus-Test-Matrix.md)
  C-12 now points to them; it previously recorded C-12 as having no rule, which
  predated the rule.
- **Execution:** nothing was run separately for this reconciliation. These
  tests are part of the complete suite, which passed in both serialized B1 runs
  of 2026-09-29 (1,799 passed, 0 failed;
  `docs/release/Release-Checklist-Run-2026-09-28.md` §6.4, a private development
  record). None of the files
  named above has changed since.

The legacy prototype chain wires the same functions through an activation rule
that is unscheduled on every network, so it does not enforce them. M-02 is met
for the shipped stack, not for the prototype.

**M-05 status: not met (corrected 2026-10-02).** The negotiation this paragraph
previously credited — protocol v2, supported range `2..=2`, highest common
version wins (`src/network.rs`) — belongs to the legacy prototype networking
stack. The shipped `veltris-node` protocols do not negotiate: the VFP1 handshake
(`FrozenIdentity::check`, `src/frozen_p2p.rs`) rejects a peer whose protocol
version differs from its own, and Phase-127 constraint C-1 freezes VFP1, VBP1 and
VTP1 for the phase. The current stack therefore has no version-negotiation
mechanism, and no rolling upgrade between nodes with different protocol versions
has been demonstrated on any testnet. Both halves of M-05 are outstanding.

**M-06 status: met (owner scope decision, 2026-10-02).** *Decision, approved by
the project owner:* M-06's reference to `signable_bytes` means the consensus
transaction-signature preimage of the stack being launched, not the legacy Rust
function `Tx::signable_bytes`. M-06 was written in Phase 79, before the shipped
economic transaction architecture existed, and its linked objective — G-04, audit
finding L-2 — is chain/network domain separation of the signed transaction
payload, against cross-network replay. This maps the requirement onto the
replacement architecture; it does not amend or weaken it.

For the shipped `veltris-node` stack:

- **Preimage:** `sighash` in `src/authorization.rs` (Economic-Consensus-v1 §4.4)
  is `BLAKE3("Veltris/sighash/1" ‖ chain_id ‖ …)` — a versioned domain tag, then
  the network's `chain_id` (its network magic, distinct per network) as the first
  committed field.
- **Verification:** `verify_input_authorization` recomputes that sighash with the
  validating node's own `chain_id` and verifies the Ed25519 signature strictly.
  Every path that accepts a value-bearing transaction — block connection,
  reorganization, startup replay and mempool admission — reaches it through
  `apply_block_authorized` (`src/utxo.rs`). The wallet signs with the same
  `sighash` and its own `chain_id`; no shipped signing or validation path
  bypasses it.
- **Tests:** `modified_chain_id_breaks_signature` (`src/authorization.rs`) — a
  signature made under one chain id fails under another; and
  `authorized_wrong_chain_id_is_rejected_as_replay` (`src/utxo.rs`) — a block
  whose spend was signed under one chain id is rejected when applied under
  another.
- **Execution:** part of the complete suite in both serialized B1 runs of
  2026-09-29, as for M-02; none of the files named here has changed since.

The legacy prototype's `Tx::signable_bytes` (`src/types.rs`) still binds no
network identifier. It is not the basis for this status, and it does not satisfy
M-06.

**M-07 status: met (owner scope decision and acceptance, 2026-10-02).** M-07 was
written against the retired legacy difficulty ladder — a ±1 step per window with
a hard ceiling of `MAX_DIFFICULTY=12`. The launched stack uses integer ASERT
instead, and the project owner has approved mapping the ceiling question onto
ASERT's own bounds: whether `MIN_TARGET` and the network `pow_limit` are reachable,
and how the chain behaves at them. This maps the requirement onto the replacement
architecture; it does not amend or weaken it.

The evidence is a deterministic simulation that runs the required ≥10× influx and
≥90% exodus through the production `asert_next_target`, with production median
time past, compact-target encoding and timestamp rules
([report](release/M-07-ASERT-Shock-Validation-2026-10-02.md);
`tests/asert_shock_validation.rs`). Only block discovery is simulated.

- **Response:** with the equilibrium inside the target bounds, production ASERT
  reproduces the historical Phase 84B seed-5 recovery of 130 blocks for both
  shocks, and across seeds 1–20 every run of both shocks recovers (influx 94–179
  blocks, exodus 11–130).
- **`MIN_TARGET`** was not reached in any scenario and is effectively unreachable:
  it needs about 10^70 H/s, or a schedule lead of about 9.5 days with the required
  work doubling every hour.
- **`pow_limit`** is reachable by design: it is the easiest target the chain may
  have (on mainnet, the genesis target, 2^243). Below the hashrate that sustains
  the 150 s interval at `pow_limit` — 54.6 H/s on mainnet — block intervals stretch
  in proportion until hashrate returns. The report shows this explicitly: from
  Phase 84B's base of 250.8 H/s, a −90% exodus on mainnet falls below that level
  and does not return to 150 s blocks while the hashrate stays there (about 2.2×
  the target interval).
- The project owner accepts that bounded behaviour for M-07. No production ASERT
  defect was found.

### Security

| ID | Requirement | Done when |
|---|---|---|
| **M-11** | **Independent external security audit completed** (O-2) | A third party has audited consensus, storage, cryptography and networking; the report is published; all Critical and High findings are fixed and regression-tested |
| **M-12** | **All Critical and High findings closed** | `SECURITY-AUDIT.md`, [Core-Code-Audit.md](Core-Code-Audit.md), [Consensus-Lockdown-Report.md](Consensus-Lockdown-Report.md) and [Adversarial-Robustness-Report.md](Adversarial-Robustness-Report.md) show zero open Critical/High items |
| **M-13** | **Wallet passphrase encryption** (W-1) | Wallet files can be encrypted with a user passphrase; an unencrypted wallet is a deliberate opt-out; a documented migration exists |
| **M-14** | **RPC spending endpoints authenticated** (G-09) | `POST /wallet/send` requires authentication (token or unix socket) or is disabled by default; a misconfigured bind cannot expose unauthenticated spending |
| **M-15** | **Connection rate limiting** (G-11) | Either in-process accept rate limiting exists, or seed-operator documentation mandates it and reference firewall configs ship |
| **M-16** | **Coordinated disclosure process live** | A security contact is published and monitored; a report has been received and processed end-to-end at least once (a drill counts) |

**M-12 status: met (2026-10-02).** `SECURITY-AUDIT.md`,
[Core-Code-Audit.md](Core-Code-Audit.md),
[Consensus-Lockdown-Report.md](Consensus-Lockdown-Report.md) and
[Adversarial-Robustness-Report.md](Adversarial-Robustness-Report.md) record no
open Critical or High item. The focused review of the shipped `veltris-node`
stack found two Critical findings (C-1, C-2) and seven High findings
(H-1 to H-7); each is fixed with regression tests and accepted as closed by the
project owner — C-1 in `0988bde`, C-2 in `37d4cfb`, H-1 in `0140c51`, H-2 in
`9768cf4`, H-3 in `58353ac`, H-4 in `eed5fe6`, H-5 in `148b83c`, H-6 in
`f42af0b` and H-7 in `cd9c681`. No Critical or High finding is open. This is
not M-11: no independent external audit has been performed, and M-12 remains
open to any Critical or High finding such an audit, or later review, reports.

**M-14 status: met (owner scope decision, 2026-10-02).** *Decision, approved by
the project owner:* M-14 applies to the spending interfaces of the stack being
launched. Its reference to `POST /wallet/send` names the concrete unauthenticated
spending interface that existed when M-14, G-09 and audit finding L-1 were
written; it does not require that retired endpoint to exist, or to be repaired,
in a replacement architecture that does not ship it. For the shipped stack, the
absence of any network-accessible wallet-spending RPC meets M-14's security
objective, and the local `veltris-node send` queue — whose trust boundary is OS
filesystem access control — is accepted as equivalent in role to the Unix-socket,
OS-permission authorization the criterion names. This maps the requirement onto
the replacement architecture; it does not amend or weaken it.

For the shipped `veltris-node` stack:

- **No network spending interface.** `Node::start` (`src/econ_node/mod.rs`) binds
  three listeners — block bodies and headers, transaction relay, and the operator
  surface. The relay and body listeners accept already-signed transactions and
  blocks for validation; none of them signs anything. The operator surface
  (`src/econ_node/observe.rs`) answers only GET and HEAD (`/health`, `/status`,
  `/metrics`; anything else is 405), holds no reference to the wallet, and is off
  by default and bound to loopback when on. No shipped binary serves a wallet
  JSON-RPC.
- **Local spending only.** `veltris-node send` writes a request file into the data
  directory's `send/`; the running node, the only process holding the wallet, plans,
  signs and admits the transaction and writes a result file. Private keys never
  leave the node process (`src/econ_node/send.rs`).
- **The OS boundary.** The node creates `send/` at 0700 and writes request files
  0600, created exclusively. The service installer creates the data directory at
  0700 for the node's account (`deploy/testnet/linux/install-node.sh`). A `send/`
  that already exists is used as found and not re-restricted, so a manually
  created data directory must be protected by its operator, as the unencrypted
  wallet file already requires. Symlinks and non-regular files are refused;
  requests are size-bounded, strictly parsed, must name this network, carry an id
  matching their file name, and expire after 600 s; an id already answered or
  claimed is never executed twice.
- **Tests:** `routing_is_decided_without_a_node` (`src/econ_node/tests.rs`;
  `POST` is refused with 405); `a_request_is_written_atomically_exclusively_and_privately`,
  `symlinks_and_non_regular_files_are_never_followed`,
  `malformed_unknown_versioned_and_oversized_requests_are_refused_by_class` and
  `an_id_already_used_by_a_journal_or_a_result_cannot_be_queued_again`
  (`src/econ_node/send_tests.rs`). No test asserts the absence of a spending route;
  that rests on the listener structure above. These tests ran as part of the
  complete suite in both serialized B1 runs of 2026-09-29; none of the files
  named here has changed since.
- **Other shipped components.** The faucet's `POST /request` is its intended
  public interface — a fixed, policy-limited payout from the faucet's own key,
  under budget, cooldown, rate limits and a kill switch — not an administrative
  wallet RPC. `econ_rpc` (whose `sendtoaddress` is unauthenticated) is not part of
  `veltris-node`; it is reached only by `veltris-ops bench`, which binds it to
  `127.0.0.1` on an ephemeral port for one measurement, over a throwaway chain
  and wallet. No unauthenticated remote spending path was found.

The legacy prototype's `POST /wallet/send` (`src/rpc.rs`, and the explorer's
`/wallet` form in `src/explorer.rs`) is still unauthenticated. It is not part of
the shipped stack, it is not the basis for this status, and it does not satisfy
M-14.

**M-15 status: met (reconciled 2026-10-02),** by its first alternative,
in-process accept rate limiting, for the shipped `veltris-node` stack:

- **Implementation:** `Node::start` (`src/econ_node/mod.rs`) binds every listener
  through a hardened constructor with a `net_hardening` context, which admits each
  inbound connection through a global accept token bucket before the service
  handles it (`src/net_hardening/mod.rs`).
- **Enabled by default:** `[hardening] enabled` defaults to `true`
  (`src/econ_node/config.rs`), with the default limits of a 64-connection burst and
  32 accepts per second (`src/net_hardening/limits.rs`). The bounds are
  configurable in `node.toml` and refused if zero. Setting `enabled = false`
  widens them (to 4,096) rather than removing the gate.
- **Test:** `the_accept_throttle_refuses_a_connection_flood` in
  `src/net_hardening/tests.rs`.
- **Execution:** part of the complete suite in both serialized B1 runs of
  2026-09-29, as for M-02; none of the files named here has changed since.

The legacy prototype `node` is not part of the shipped stack and is not assessed
here.

### Testing and assurance

| ID | Requirement | Done when |
|---|---|---|
| **M-17** | **72-hour certification soak passed** (T-7) | A single uninterrupted ≥72 h multi-node soak completes with zero data loss, zero divergence, zero crashes, zero unexplained recovery failures, and a published report |
| **M-18** | **Storage v2 certified and default** (G-12 / S-1) | v2 passes its certification soak, is the default format, and v1→v2 migration plus rollback are verified on a real chain of ≥100k blocks |
| **M-19** | **Multi-platform validation** (T-1) | Linux x86_64 is maintainer-validated: build, full test suite, and a multi-day live node. Any unsupported platform is stated explicitly |
| **M-20** | **Continuous fuzzing** (T-3) | `cargo-fuzz` runs continuously against the 14 targets; findings are triaged; a published run of ≥1 CPU-week is clean |
| **M-21** | **Consensus regression suite green and enforced** | `tests/consensus_lockdown.rs` passes in CI, and CI **fails the build** on any change to it without a governance reference |
| **M-22** | **Public testnet run at scale** | The public testnet has run ≥90 consecutive days with ≥10 independent operators, surviving at least one reorg, one upgrade, and one seed outage |

M-20's published CPU-week run is
[M-20: the qualifying fuzz run, 2027-01-01](release/M-20-Fuzz-Week-Evidence-2027-01-01.md),
with the accounting it turns on preserved at
[release/evidence/M-20-RUN-ACCOUNTING-53078924441.txt](release/evidence/M-20-RUN-ACCOUNTING-53078924441.txt).
How much of the criterion each instrument actually satisfies, and why
`fuzz-smoke` contributes none of it, is in
[M-20 — how much of the CPU-week is already satisfied](release/M-20-Fuzzing-Accounting-2026-12-31.md).
These are pointers to evidence. The requirement above is unchanged, and the
"14 targets" it names is the stale figure the accounting document explains; the
run covers 23.

### Operations

| ID | Requirement | Done when |
|---|---|---|
| **M-23** | **Production seed infrastructure** (O-1) | ≥3 geographically distinct seeds on independent infrastructure, each at an externally reachable address; a seed list of those addresses that is published, authenticated by the release artifact-authentication method, retrievable by a party with no prior contact, and accepted by the shipping `veltris-node` ([Static-Bootstrap-Policy](testnet/Static-Bootstrap-Policy.md) §1.2, §1.4); ≥99% measured availability over ≥30 days |
| **M-24** | **Monitoring and alerting live** (O-6) | Prometheus + alerting covers every seed; node-down / no-peers / chain-stalled alerts have fired and been actioned in a drill |
| **M-25** | **Incident response rehearsed** | The [Testnet-Operations](Testnet-Operations.md) incident procedure has been exercised in a live drill with a written postmortem |
| **M-26** | **Release integrity** | Binaries are published with checksums; checksums are independently verified by ≥2 parties; release artifacts are signed |
| **M-27** | **Backup and restore verified** | Wallet and node-data restore has been demonstrated on a clean machine from documentation alone |

> **M-23 note (2026-09-28).** M-23 previously required "DNS seeds live". That
> wording came from the prototype architecture, whose `node` resolved DNS seed
> names. The shipping `veltris-node` accepts only IP addresses and refuses
> hostnames when its configuration loads. The Phase 127 G5 decision
> ([Static-Bootstrap-Policy](testnet/Static-Bootstrap-Policy.md) §1.2) made
> address-only bootstrap deliberate. M-23 now names the published,
> authenticated address list instead. **This does not relax any other part of
> M-23**: seed count, geographic distinction, independent infrastructure,
> external reachability, publication, authentication, and ≥99% availability
> over ≥30 days are all required as before. DNS seed names would need a change
> to the node software and are not a launch dependency. Recorded in
> [Phase-127-Plan](release/Phase-127-Plan.md) §12.

### Legal, economic and fairness

| ID | Requirement | Done when |
|---|---|---|
| **M-28** | **Fair launch verifiable** | Genesis is empty (no premine), reproducible by third parties, and [Fair-Launch-Policy.md](Fair-Launch-Policy.md) is honored: no conversion or airdrop of beta/testnet coins |
| **M-29** | **Emission verified against the cap** | The schedule's terminal emission is documented as exactly **4,000,000,000,000,000 Stardust** — the full 40,000,000 VLTR cap, reached at height 940,000 (`FINAL_SUBSIDY_HEIGHT`) with a subsidy of 0 afterwards — and is test-locked (`total_emission_equals_the_supply_cap_exactly`) |
| **M-30** | **No privileged keys exist** | No key can mint, freeze, censor, or upgrade; verified by audit (M-11) |
| **M-31** | **Launch communications prepared** | Genesis parameters, checksums, seed list, and the "no value promised" disclaimer are published before genesis |

**M-29 status: met (reconciled 2026-10-02).**

- **Documented:** `docs/Consensus.md`, "Supply & rewards", and the README: a cap of
  40,000,000 VLTR (4,000,000,000,000,000 Stardust), the last subsidy at height
  940,000 (`FINAL_SUBSIDY_HEIGHT`, `src/types.rs`), 0 afterwards, and scheduled
  issuance equal to the cap exactly.
- **Test-locked:** `total_emission_equals_the_supply_cap_exactly`
  (`tests/consensus_lockdown.rs`) sums the schedule over heights 1 to 940,000 to
  exactly 4,000,000,000,000,000 Stardust and checks a subsidy of 0 at 940,001.
- **Current economic stack:** `block_subsidy` (`src/econ_block.rs`), the subsidy
  economic block validation uses, has its own
  `total_scheduled_issuance_is_exactly_the_cap`, which sums it over every height
  1 to 940,000 to exactly the cap and checks 0 for the following 420,000 heights;
  and `subsidy_is_identical_to_frozen_block_reward` checks it equals the locked
  schedule at 19 boundary heights.
- **Execution:** part of the complete suite in both serialized B1 runs of
  2026-09-29, as for M-02; none of the files named here has changed since.

---

## RECOMMENDED

| ID | Requirement | Rationale |
|---|---|---|
| **R-01** | Bug bounty program live (O-9) | Sustained external scrutiny beyond a one-off audit |
| **R-02** | Reorg depth / finality decision (G-06) | A young chain with low hashpower is reorg-vulnerable; decide deliberately rather than by default |
| **R-03** | Mnemonic / HD wallet backup (W-2) | Human-transcribable recovery; file-only backup is a real user-loss vector |
| **R-04** | Reproducible builds (O-3) | Bit-for-bit reproducibility lets third parties verify binaries match source |
| **R-05** | Read-only / spending RPC separation (R-2) | Makes safe public read-only deployment structurally easy |
| **R-06** | Orphan and reorg metrics (O-8) | Fork anomalies are currently only detectable indirectly |
| **R-07** | Parallel signature verification (M-4) | Reduces validation cost as blocks fill |
| **R-08** | Public block explorer deployed | Community expectation for a live chain |
| **R-09** | Soft-fork mechanism (G-15) | Lets restricting changes ship without maximal disruption |
| **R-10** | Documentation consolidation (D-1) | ~90 docs with overlap raises the chance operators read a stale page |
| **R-11** | Process-level fault injection (T-6) | Covers the fatal-persistence path and kill-during-append |
| **R-12** | Peer-book size cap (N-4) | Routine hardening |

---

## FUTURE (explicitly not required for mainnet)

| ID | Item |
|---|---|
| **F-01** | Stratum support for third-party pools (M-1) |
| **F-02** | Non-NVIDIA GPU backends (AMD/Intel) (M-3) |
| **F-03** | Transport encryption / authenticated peer links (N-3) |
| **F-04** | JSON-RPC 2.0 dialect (R-3) |
| **F-05** | Light-client / SPV wallet product (Merkle proofs already exist) |
| **F-06** | Verified snapshot sync to avoid O(height) startup (S-3) |
| **F-07** | Multi-signature and key rotation (W-3) |
| **F-08** | Smart-contract or scripting layer |
| **F-09** | Cross-chain bridges |
| **F-10** | Mutation testing (T-5) |

---

## Summary

| Category | Mandatory items |
|---|---|
| Consensus and protocol | 10 (**4 are ⚑ pre-genesis**) |
| Security | 6 |
| Testing and assurance | 6 |
| Operations | 5 |
| Legal / economic / fairness | 4 |
| **Total mandatory** | **31** |
| Recommended | 12 |
| Future | 10 |

**Current status: 9 of 31 mandatory criteria are met — M-01, M-02, M-06, M-07,
M-12, M-14, M-15, M-18 and M-29; the other 22 are unmet, pending, or unverified**
(M-02, M-15 and M-29 were recorded on 2026-10-02 from evidence that already
existed; M-06 and M-14 on the same date, each by an owner scope decision recorded
in its status; M-07 on the same date, from a new production-ASERT simulation and
an owner scope decision and acceptance recorded in its status; M-12 on the same
date, once the last current-stack High finding was closed, as recorded in its
status). That is the expected
position for a project that has not launched a public testnet — it is stated
plainly so no one mistakes private-beta readiness for mainnet readiness.

**What M-17 and M-18 do and do not cover (2026-09-28).**

- **M-18 is met** on its recorded evidence: the Round 2 72-hour certification soak
  ([report](release/Storage-v2-72h-Certification-2026-09-22.md)), Storage v2 as
  the default, and v1→v2 migration plus rollback through the production path on a
  100,001-block devnet chain with valid proof of work, revalidated after each
  step ([Storage-Migration-Plan](Storage-Migration-Plan.md)).
- That certification covers the **Storage v2 engine of the prototype stack**,
  which the evidence exercised. It is **not** a certification of the current
  `veltris-node` or of any value-bearing configuration. Soak and validation of
  the current stack are governed separately by
  [Phase-127-Plan](release/Phase-127-Plan.md) (M6, M10 and §7.1). No Phase 127
  soak, duration, topology, independence or evidence requirement is satisfied
  because M-18 is met.
- **M-17 is pending publication.** Its technical requirements passed in the same
  Round 2 run: ≥72 h uninterrupted, multi-node, zero data loss, divergence,
  crashes and unexplained recovery failures. The criterion also requires a
  published report. The report exists only in the private development
  repository, which does not count as published. M-17 is met once that report is
  published through the project's public release surface.

The **four ⚑ pre-genesis items (M-03, M-04, M-05, M-06)** deserve attention first:
they are inexpensive now and become flag-day hard forks the moment genesis exists.
