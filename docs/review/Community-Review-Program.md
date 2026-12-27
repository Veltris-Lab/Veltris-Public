# The Veltris community security review programme

**Status: OPEN FOR REVIEW.** The source is public at
<https://github.com/Veltris-Lab/Veltris-Public>. **No reviewer has been
approached, no reviewer of record exists, and no finding has been received** —
the programme is open, not populated, and an open programme is not an audit.
Prepared 2026-12-17 under the approved community-first audit strategy
([`Community-Audit-Proposal-2026-12-17.md`](../release/Community-Audit-Proposal-2026-12-17.md)).

**M-11 is unchanged and is not being worked around.** This programme exists to
satisfy it as written — *"A third party has audited consensus, storage,
cryptography and networking; the report is published; all Critical and High
findings are fixed and regression-tested"* — by a volunteer route rather than a
paid one. The [M-11 amendment proposal](../release/M-11-Amendment-Proposal-2026-12-17.md)
remains **NOT ADOPTED**. Nothing here removes the storage, cryptography,
independent-review, public-reporting or verified-remediation requirements.

---

## 1. The four review tracks

Four tracks, matching M-11's four named areas. Each has a reviewer of record, a
written scope, and a section of the final report.

### Track A — Consensus and chain selection

| | |
|---|---|
| **Primary reading** | `src/econ_node/` — block validation, chain selection, reorg handling, timestamp rules, difficulty |
| **Specification** | `docs/consensus/Economic-Consensus-v1.md`, `docs/Consensus-Surface-Shipping.md` (shipping), `docs/Consensus-Surface.md` (retired prototype) and its errata |
| **Threat** | A block that should be rejected is accepted, or two honest nodes disagree about the best chain |
| **A finding looks like** | A concrete block or block sequence that is accepted when it should not be, or that splits two nodes; with a test |
| **Known going in** | Two consensus stacks exist. The **frozen economic path** (`src/econ_node_cli.rs`) is what ships; the legacy `types.rs`/`chain.rs` surface has different rules. Reviewing the wrong one wastes the weekend — read `docs/Public-Testnet-Scorecard.md` §1 first |

### Track B — Persistent storage and recovery

| | |
|---|---|
| **Primary reading** | The chain store, the data-directory lock, atomic file replacement (`fs_atomic`) |
| **Threat** | A crash or power loss leaves a chain that is corrupt, silently truncated, or that the node will not notice is wrong |
| **A finding looks like** | A sequence after which the node starts and serves a chain it should have refused |
| **Known going in, and said plainly** | **Power-loss durability has never been tested.** Not "limited evidence" — none. It needs sacrificial storage with host I/O caching disabled, which the project does not currently have. This is the weakest area in the whole system and the one least likely to attract a volunteer |

### Track C — Cryptography, proof of work and wallet protection

| | |
|---|---|
| **Primary reading** | ed25519 usage and domain separation, the sighash construction, the custom PoW, Argon2 + XChaCha20-Poly1305 wallet encryption, every RNG source, key lifetime in memory |
| **Threat** | A signature valid on one chain replays on another; a wallet passphrase is brute-forceable; the PoW has a shortcut |
| **A finding looks like** | A forged or replayed signature, a key recovered from a file or a dump, a PoW solution found faster than the design intends |
| **Known going in** | The chain-id binding is real and the private testnet id is `0x564C5450` — a wrong id fails closed, so **assert the positive case too**, or a test passes for the wrong reason. PoW **economics** (miner incentives, difficulty gaming) is a specialist question and may need a paid reviewer; the project says so rather than pretending otherwise |

### Track D — P2P networking and protocol handling

| | |
|---|---|
| **Primary reading** | The three wire modules, peer transport, the anonymous-admission path, Tor-only mode, the query protocol, every HTTP surface |
| **Threat** | A remote peer crashes, stalls or partitions a node, or learns something it should not |
| **A finding looks like** | A packet or connection pattern that denies service or leaks |
| **Known going in, measured and published** | All four exposable HTTP services were moved off `tiny_http` because `Server::recv` does not parse incrementally. Measured on the old transport: an oversized declared length is **total denial from one connection**, and `Content-Length: 1024` stalls grew threads 9 → 69 with **70 still held after every client disconnected**. The query protocol is **v2 with a required `subject`** — read the version first. `DEFAULT_SEEDS` is empty, and that emptiness is the whole bootstrap guarantee |

### What is outside M-11's four areas

Windows signing isolation and IPC, and build provenance, are in the project's
own ten-area scope but **not in M-11**. They may be reviewed or not without
affecting the criterion. **M-30 is the exception**: it delegates "no key can
mint, freeze, censor or upgrade" to M-11 by name, so the report must carry that
statement whichever track produces it.

---

## 2. Reviewer of record — the role that makes this count

A track is **reviewed** only when it has a reviewer of record. Anything less is
comments, which are welcome and not the same thing.

A reviewer of record:

1. **Is named.** A real identity, or a stable pseudonymous identity with a
   verifiable history and a signing key. Anonymous findings are triaged and
   credited; an anonymous reviewer **cannot be the reviewer of record**, because
   M-11 needs an attributable "a third party has audited".
2. **Did not write the code.** Anyone who contributed to a track's code is
   ineligible to attest to it. They may comment.
3. **Filed a conflict-of-interest declaration before starting** (§3).
4. **States their scope in advance and their coverage afterwards**, including
   what they did not look at.
5. **Signs their section of the report.**

### Qualification

No credential gate. A reviewer of record is admitted to a track on producing, on
the public testnet or against the published source, **one reproducible finding or
one substantive written analysis of that track, with a committed test**. A CV is
not evidence; a failing test is.

---

## 3. Conflict-of-interest declaration

Filed in writing before review begins, published with the report. Four questions:

1. **Employment or contracting** — by this project, or by a competing project, now or in the last 12 months.
2. **Holdings and expected payment** — any allocation, grant, bounty or payment expected from this project.
   *There is nothing to hold yet: the [Fair-Launch Policy](../Fair-Launch-Policy.md) commits to no premine, no founder allocation and a genesis that mints nothing, so no pre-genesis stake exists for anyone.*
3. **Intent to mine at launch.** This is the real post-genesis conflict: a reviewer who finds a consensus weakness and plans to mine has an incentive not to report it. Declaring it does not disqualify anyone; concealing it does.
4. **Prior involvement** in this codebase, by commit, review or discussion.

---

## 4. Severity methodology — adopted BEFORE any finding is rated

This is the most gameable point in the programme. M-11 turns on "all Critical and
High", so **the severity rating is the gate**, and a project that rates its own
findings controls its own gate. Three rules make that harder:

* **The methodology below is fixed before the first report arrives.** Changing it
  after a finding exists requires an owner decision that says what changed and why.
* **The rater is not the fixer.** Whoever will write the fix does not set the severity.
* **A disputed rating is published as disputed**, with both positions, not silently resolved downward.

| severity | definition | examples |
|---|---|---|
| **Critical** | Funds can be taken or created, or the chain can be made to accept an invalid history, by a remote party without special position | Signature forgery; inflation beyond the emission schedule; a chain split any peer can force; remote code execution |
| **High** | Funds or chain integrity are at risk under a realistic but constrained condition, or a node can be denied service remotely at low cost, or a wallet secret is exposed to a local non-privileged party | Wallet readable by another local account; a remote stall that holds resources after disconnect; a reorg deeper than the stated finality assumption |
| **Medium** | Correctness or availability is damaged under conditions the attacker does not fully control, or a defence can be bypassed but the next one holds | A rate limit that can be evaded; a validation gap caught by a later check |
| **Low** | A real defect with no security consequence on its own | A misleading error that hides a real state; a missing assertion |
| **Informational** | Hardening, clarity, or a latent risk with no present path | Dependency hygiene; an unenforced invariant |

**Two rating rules that exist because this project has been bitten by both:**

* **An unexecuted control is not a passing control.** If a test, check or defence
  does not actually run in the shipped configuration, it is rated as if absent.
  (Two provenance controls, `BP401` and `BP411`, fail on the current build host
  because the rebuild outputs they compare against are gone. They are
  availability preconditions, so the comparisons behind them are never exercised
  and are rated unavailable. A sanitizer once broke a security assertion that
  failed only because it was executed rather than read.)
* **An unreviewed area is not a passing area.** Tracks with no reviewer of record
  are reported as **unreviewed**, never as clean. This is stated here because the
  instruction establishing this programme requires it, and because it is the
  single most likely way a volunteer audit becomes theatre.

---

## 5. Remediation and independent retest

Every **Critical** and **High** finding, without exception:

1. **Fixed**, in a commit that names the finding id.
2. **Regression-tested**, by a test committed with the fix that fails before it
   and passes after. The project already works this way — M-12's record names a
   commit per finding.
3. **Independently retested** by someone who did not write the fix, who records
   **what they ran and what it printed**. An assertion that a test passes is not
   a retest. The retester may be another reviewer of record or a second
   volunteer; it may not be the fix's author.

Medium and below are fixed or accepted with a written reason, published either way.

---

## 6. The final report

One consolidated, publicly reviewable report, not a pile of issues. It contains:

* every finding, with severity, reproduction, and the reviewer who found it;
* **per track: who reviewed it, what they covered, what they did not, and the dates**;
* disputed findings and disputed severities, with both positions;
* per Critical/High: finding id → fix commit → test → independent retest record;
* the **M-30 statement** — whether any key can mint, freeze, censor or upgrade;
* **the tracks with no reviewer of record, named as unreviewed**;
* each reviewer's conflict declaration.

The report is published by the project in full, including findings the project
disputes. A report the project edits for comfort is not an independent report.

---

## 7. What this programme does not claim

* **It is not an audit until it has run.** Publishing source is a precondition,
  not a review. An empty programme with a public repository satisfies nothing.
* **It carries no contractual obligation to finish.** A volunteer may stop at any
  time, and coverage that silently ends halfway looks exactly like coverage that
  completed. The mandatory scope statement in §2.4 is the only thing standing
  between this programme and that failure, which is why it is mandatory.
* **It carries no liability** behind a negative finding, and no professional
  stake. A clean report from this programme means less than a clean report from a
  firm, and the published report says so in those words.
