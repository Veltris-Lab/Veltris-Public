# Veltris mainnet readiness — consolidated report

**Candidate:** `release-candidate/cycle28` @ `b5b8c60` · **2026-12-16**
**Overall: the software is substantially complete. Operational readiness is not,
and the gap is measured in months, not weeks.**

---

## 1. Completed launch requirements

Verified on this candidate:

* **Consensus frozen and stable.** Twelve modules unchanged since one reviewed
  exception (`58353ac`, 2026-10-02).
* **Test gate.** 2,128 library tests passing / 0 failed / 4 ignored; 92 integration
  targets, 2,613 assertions, zero failures. Both exit statuses taken from the
  process.
* **HTTP attack surface closed** on all four exposable services, with adversarial
  tests and mutation controls proving each protection load-bearing.
* **Wallet confidentiality.** Argon2 + XChaCha20-Poly1305; owner-only Windows DACL
  verified from the handle.
* **Authenticated IPC implemented**, 30 tests — *with the limitation in §2.*
* **Reproducible build.** Toolchain pinned at `1.97.0`; release provenance
  established previously by rebuild to a byte-identical `.text`.
* **Emission fixed and tested:** 40,000,000 VLTR, 100 VLTR reward, 210,000-block
  halving, 8 decimals.
* **No privileged mint/freeze/censor/upgrade key is known to exist** — but M-30
  requires this **verified by audit**, so it is not closed.

## 2. Unmet launch requirements

| criterion | state | why |
|---|---|---|
| **M-11** external audit | **not started** | no auditor engaged; the project's own audit document states no third-party audit has occurred |
| **M-12** Critical/High closed | **blocked by M-11** | there are no audit findings yet to close |
| **M-30** no privileged keys | **blocked by M-11** | delegated to the audit by name |
| **M-22** testnet at scale | **at zero** | 0 of 90 days, 0 of 10 operators, and none of the three required survival events |
| live two-account IPC | **not demonstrated** | needs elevation and two disposable accounts |
| five `#![cfg(unix)]` targets | **never executed anywhere** | on Windows they contain no tests at all |
| power-loss durability | **no evidence** | needs sacrificial storage with host cache off |
| GPU mining | vectors only | never mined a real block |
| HD wallet derivation | **absent** | blocks third-party wallet interoperability |
| published testnet | **down** | onion unreachable; secret-key recovery unproven |
| candidate distribution | **not pushed** | 98 commits exist only on this host |

## 3. External dependencies — what the project cannot do alone

1. **An audit firm.** M-11 is the root of three criteria. Nothing else on this list
   unblocks as much.
2. **Ten independent operators**, none of them the project's.
3. **90 consecutive days**, which cannot be compressed, parallelized or bought.
4. **Hardware:** a removable NTFS/exFAT volume; ~10 GB freed; 8 GB sacrificial
   virtual storage.

## 4. Local operator actions

| action | needed for | blocker |
|---|---|---|
| Run artifact and provenance verification | release integrity | **none — can run today** |
| Grant elevation | IPC and durability tests | operator decision |
| Create two disposable accounts | IPC criterion 3 | elevation |
| Free ~10 GB | the five Unix targets | disk |
| Provide 8 GB sacrificial storage | durability | storage |
| Provide removable NTFS/exFAT | onion recovery | **hardware the project does not have** |
| Decide on pushing the candidate | giving an auditor the code | operator decision |

## 5. Audit commissioning materials

[01-Audit-Package-Specification.md](01-Audit-Package-Specification.md) — ten
sections including a stated list of known defects and untested areas.
[02-Audit-RFP.md](02-Audit-RFP.md) — ready to send; bracketed placeholders only.

**Both state plainly that no prior review satisfies M-11.** The RFP discloses our own
known weaknesses up front, including the measured `tiny_http` denial, the unverified
IPC caller-identity check, the five never-executed targets, and the absence of
durability evidence. Disclosing these costs nothing and buys a better-targeted audit.

## 6. Original-testnet recovery

[03-Testnet-Recovery-Plan.md](03-Testnet-Recovery-Plan.md).

**The identity is confirmed; recovery is not.** The public key reproduces all 256
bits of the published address. The 96-byte secret region is located but **has not
been read**, so usability is unproven. Route B — the 12.1 GB leaf alone, no mount,
no VirtualBox — fits in current free space and is the recommended first step.
Route A needs 25.3 GB more than exists. `D:` is disqualified three times.

## 7. Independent-operator onboarding

[04-Independent-Operator-Plan.md](04-Independent-Operator-Plan.md).

**M-22 has five obligations, not two.** Beyond 90 days and 10 operators it requires
surviving a **reorg**, an **upgrade**, and a **seed outage** — two of which must be
deliberately caused. The independence test combines clock-skew fingerprinting with
outage correlation, with the decision rule fixed in advance. **The local VMs count
for zero** (six exist, not the seven cited).

## 8. Critical path under the unchanged 90-day requirement

```
TODAY ─┬─ audit RFP out ──── responses ──── engage ──── AUDIT ──── remediate ──── M-11/M-12/M-30
       │   [1-2 wk]          [2-4 wk]      [2-6 wk]   [4-12 wk]    [2-8 wk]
       │
       ├─ recovery storage ── Route B ── verify ── restore ── publish
       │   [operator]         [1 d]      [1 d]    [approval]
       │
       └─ recruit 10 operators ──────── M-22 CLOCK STARTS ──── 90 CONSECUTIVE DAYS ──── M-22
           [4-12 wk, the long pole]     (ten independent, synced)   + reorg + upgrade + seed outage
```

**The binding constraint is M-22, not M-11.** The audit can run concurrently with the
testnet. The 90 days cannot start until ten independent operators are simultaneously
synced, which requires the network restored *and* recruitment done.

| milestone | earliest |
|---|---|
| audit commissioned | **+3 to 6 weeks** |
| testnet restored | **+1 week after storage** (approval-gated) |
| M-22 clock starts | **+5 to 13 weeks** |
| M-22 satisfied | **+18 to 26 weeks** |
| M-11/M-12/M-30 closed | **+11 to 32 weeks** |
| **mainnet eligible** | **+6 to 8 months** |

**Every local item in §4 could complete this week and that estimate would not move.**
The local work is necessary and is not the critical path. The two things that move
the date are **commissioning the audit** and **starting operator recruitment** —
and recruitment cannot begin until the network is restored and founder issuance is
disclosed.

## 9. Scope discipline

Nothing in these documents adds a feature. Each item maps to a named criterion:
audit materials → M-11/M-12/M-30; recovery → M-22's prerequisite; operator plan →
M-22; local verification → release integrity and the open defects in §2.

**One recommendation deliberately not acted on:** moving explorer, pool and legacy
RPC onto the bounded transport. They are loopback-only, hard-coded, and started by
no deploy unit. It is not required by any criterion, so it is recorded for the
auditor rather than done.

## 10. Honest summary

The software is in good shape and the test evidence is real. What is missing is not
code — it is **a third party's judgment and ten strangers' machines running for three
months**, neither of which can be written.

**The most useful thing that can happen next is sending the RFP.** It is the only
action that starts the longest dependency the project does not control.
