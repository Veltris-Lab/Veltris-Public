# Evidence available, and access the auditor will still need

The point of this file is that an auditor can plan an engagement from it. Column
one is what ships inside the audit candidate and needs nothing from us. Column
two is what does not exist yet, who has to produce it, and whether we can.

---

## 1. Available now, inside the package

| area | evidence | form |
|---|---|---|
| 1 Consensus | the twelve frozen modules; the v1.1 spec with errata; test vectors; constants; lockdown and freeze reports; 17 per-component status documents; the frozen wire formats | source + documents |
| 1 Consensus | **two independent reimplementations** of the consensus rules and ASERT, in JavaScript and Python, with recorded results (`ratification/`) | runnable, differential-testable |
| 2 Emission | the subsidy schedule and its cap test (`total_emission_equals_the_supply_cap_exactly`); ASERT shock validation report | source + test + document |
| 2 Mining | GPU known-answer vectors, 9/9 | recorded results |
| 3 Cryptography | wallet format, Argon2/XChaCha20-Poly1305, ed25519 usage, Windows owner-only ACL enforcement verified from the handle | source + tests |
| 4 Signing | sighash construction, three chain ids, mempool admission | source + tests |
| 5 Storage | commit protocol, durability audit, 72-hour soak certification | source + documents |
| 6 P2P | the three wire modules, static bootstrap policy, resource-exhaustion audit | source + documents |
| 7 HTTP | **measured** `tiny_http` denial-of-service results with reproduction steps; the full exposure matrix for every service; the bounded transport with 59 tests | source + measurements + reproduction |
| 8 IPC | the named-pipe implementation and its 30 tests | source + tests |
| 9 Provenance | the PE-structure comparator, both harness manifests, the divergence ledger, the fail-closed packager, the receipt writer, reproducible-build instructions, two full build logs with 23 binaries each and the comparator's 23 verdicts | source + tooling + recorded results |
| 10 Operations | the known-issues register, the mainnet criteria, the readiness documents, governance | documents |
| all | the accepted regression: 2,128 library tests and 92 integration targets with exit codes, **plus the preserved failing runs** | recorded results |

**Also available on request, not in the package.** Seven documents are excluded
by `scripts/public-snapshot.exclude` because they carry host-specific checksums,
environment details or closed-beta operational records — `RC-STATUS-REPORT.md`,
`Release-Candidate-Report.md`, `PRIVATE-BETA-READINESS.md`,
`BETA-OPERATIONS-READY.md`, `docs/BETA-TRACKER.md`,
`docs/release/M13-Local-Validation-Report.md`,
`docs/release/Release-Checklist-Run-2026-09-28.md`. They are not withheld for
content reasons and we will supply any of them under the engagement's terms.
They are listed by name in the snapshot manifest, so their absence is visible.

---

## 2. Not available — and we cannot produce it

These are the gaps we want the audit to close *because* we cannot.

| what is missing | why we cannot | what the auditor needs |
|---|---|---|
| **Live two-account Windows IPC verification** (register §5) | needs administrator elevation and two disposable local accounts; this environment is not elevated | a Windows host they control, with admin. Procedure is written: `docs/release/Two-Account-IPC-Setup-2026-12-15.md`. **The question to settle is whether the server reads the caller's identity or its own.** |
| **Power-loss durability** (register §6) | needs ~8 GB of sacrificial storage and admin rights to disable host I/O caching; we have ~40 GB free with six preserved VM images on the same disk | a host where real torn writes can be produced. We have rejected snapshot reversion as a substitute and ask them to as well |
| **Any Linux execution at all** (register §4) | ~10 GB free space, and there is no Linux CI | a Linux host. **24 tests in this repository have never executed on any machine we control**, covering wallet passphrase handling, wallet migration, encrypted send and multi-host control |
| **The block-1 tip hash** (register §7) | the chain store has been unreadable since the node was shut down 2026-12-05 | nothing from them — this is ours to recover. Classified awaiting verification, not disproved |
| **The onion service secret** (register §7) | the 96-byte secret region at offset 1,340,346,368 has not been read; recovery needs removable NTFS/exFAT media not present here | nothing from them; noted so they do not assume the advertised onion is reachable. It is not — it returns SOCKS5 `0x04` even from the bootstrap host |
| **`feature-matrix` FM002** | the control requires `.github/workflows/open6-windows.yml`, which does not exist | nothing; recorded as NOT EXECUTED rather than counted |

---

## 3. Not available — and only third parties can produce it

No audit changes these. They are listed so nobody mistakes a clean audit report
for mainnet readiness.

| requirement | needs |
|---|---|
| **M-22** — ≥90 consecutive days, ≥10 independent operators, surviving a reorg, an upgrade and a seed outage | **ten other people**, for three months. Currently zero on all five obligations |
| **independent seed operators** | parties other than the project running seed nodes. `DEFAULT_SEEDS` is empty, and that emptiness is the whole bootstrap guarantee |
| **governance exercised once** | a real decision run through the published process. Never exercised |
| **M-16** — coordinated disclosure processed end to end | one report received and handled; a drill counts |

---

## 4. What we will give an auditor on day one

1. The frozen source archive and its manifest, after terms are agreed — **not
   attached to a first email** (see [`05-Auditor-Inquiry.md`](05-Auditor-Inquiry.md)).
2. The full known-issues register, unedited.
3. Both build logs, both binary sets, and the comparator, so they can reproduce
   the 23 provenance verdicts rather than take ours.
4. The preserved failing runs, with their logs.
5. A named technical contact who will answer "is this intended or a bug?"
   without arguing, and who will say "we do not know" when that is the answer.

## 5. What we will not do

* Represent any internal review as an independent audit. `SECURITY-AUDIT.md`
  refuses that in its own text at `:11`.
* Ask for redactions beyond live key material and infrastructure addresses.
* Launch mainnet with M-11, M-12 or M-30 open.
* Present a passing test suite as a security result. Several times this cycle our
  tests passed while the thing they claimed to check was not running at all.
