# The Cycle 28 audit candidate

## 1. Identity

| | |
|---|---|
| **Branch** | `release-candidate/cycle28` |
| **Accepted source commit** | `c94809cb865d493cff9aeb292799c0f944beaf9c` (short `c94809c`) |
| **Commit subject** | *fix(harness): the default I wrote pointed nowhere, and I overstated the fix* |
| **Commit the snapshot was taken from** | a documentation-only descendant of `c94809c`, named by hash in `AUDIT-CANDIDATE.txt` beside the tree — see below |
| **Version** | `0.1.37` (`Cargo.toml`) |
| **Toolchain** | `1.97.0`, pinned in `rust-toolchain.toml`; dependencies pinned by the committed `Cargo.lock` |
| **Scale** | 209,001 lines across 193 `.rs` files; 24 `[[bin]]` targets; 1,048 tracked files |
| **Pushed anywhere?** | **No.** `git ls-remote --heads origin release-candidate/cycle28` returns **0 refs**. 105 commits ahead of `main`, none of them published |

**Why two commits, and why this file cannot name the second one.** `c94809c` is
the commit the acceptance was granted on. The documents of this package —
including the register you should read before the code — did not exist at that
commit, and step 1 of the freeze requires them *inside* the snapshot. So the
snapshot is taken from a descendant whose only difference is
`docs/release/audit-candidate/`. A document cannot carry the hash of the commit
that contains it, so that hash is recorded in `AUDIT-CANDIDATE.txt`, written
beside the tree, together with the one command that settles the claim:

```
git diff --name-only c94809c..<snapshot commit>
#   -> only paths under docs/release/audit-candidate/
```

**The source, tests, build configuration, scripts and harness under audit are
byte-identical to the accepted commit.**

**Verify you received the right thing** — from inside the snapshot tree, three
things that do not depend on trusting us:

```
sha256sum -c <the FILES section of PUBLIC-SNAPSHOT-MANIFEST.txt>
grep '^channel' rust-toolchain.toml                 # -> 1.97.0
sha256sum harness/Compare-VeltrisBuild.mjs
#   -> 933ce83a864ca19c59ab4b9832966a891d454df4a406e5c66390a488bf2768f0
```

That last digest is also pinned by a test in the tree
(`tests/harness_guard.rs`, `the_late_imported_comparator_matches_its_frozen_origin`),
so the archive and the suite inside it agree or one of them is wrong.

## 2. What the tested commit is, and what it is not

`c94809c` is the frozen candidate. The full regression was executed on
**`8b7de6a`**, one commit earlier. The difference is three harness and evidence
files, 35 insertions, 5 deletions, and **no file that the Rust suites compile or
run**. [`04-Regression-Results.md`](04-Regression-Results.md) §1 gives the
commands that establish this, and states plainly that no full Cargo regression
has been run on `c94809c` itself.

## 3. What is in the snapshot

Produced by `scripts/public-snapshot.sh`, which exports with `git archive` —
tracked files only, no `.git`, and **nothing from the working tree**, so build
output, node data, wallets and logs cannot come along even when they are lying
around the checkout. They were: this machine's checkout holds `wallet1.json`,
`wallet2.json`, `beta-seed1.log`, a `target/` tree and ten soak directories at
the time of export, and **none of them are tracked, so none of them are in the
archive**. That exclusion is structural, not a filter we remembered to apply.

| | |
|---|---|
| **source** | `src/` (193 files), `tests/` (68), `build.rs`, `fuzz/` (292) |
| **build configuration** | `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.github/` |
| **release scripts** | `scripts/` (19 files), including the release builds, the receipt writer, and the three screens — artifact privacy, private keys, source identity |
| **reviewed harness** | `harness/` (45 files): the comparator, both manifests, the divergence ledger, 22 PowerShell suites and 10 `.mjs` suites |
| **test results** | `docs/release/evidence/` plus [`04-Regression-Results.md`](04-Regression-Results.md) |
| **build instructions** | `docs/release/Reproducible-Builds.md` |
| **known-issues register** | [`03-Known-Issues-Register.md`](03-Known-Issues-Register.md) |
| **independent review records** | `ratification/` — the consensus rules and ASERT reimplemented in JavaScript and Python with recorded results; `docs/Independent-Consensus-Ratification.md`; `docs/Consensus-Spec-Cross-Language-Audit.md` |
| **original manifests** | `harness/MANIFEST.sha256` — the import manifest, **40 entries, untouched all cycle** — alongside `harness/MANIFEST.current.sha256` (44 entries) and `harness/CHANGES-SINCE-IMPORT.md`, which explains every divergence with both digests |

## 4. What is excluded, and why

**Structurally absent**, because they are untracked: plaintext wallets, wallet
files, node data, logs, build output, the Tor onion secret, and every generated
temporary file. No wallet, key, log or onion-secret file is tracked at this
commit — `git ls-tree -r HEAD` matched zero of them.

**Deliberately removed** by `scripts/public-snapshot.exclude`, which is itself in
the tree so the removal is reviewable. Seven entries, all point-in-time records
of runs on the project's own machines or of the closed private beta —
host-specific checksums and environment details:

```
RC-STATUS-REPORT.md                              PRIVATE-BETA-READINESS.md
Release-Candidate-Report.md                      BETA-OPERATIONS-READY.md
docs/BETA-TRACKER.md
docs/release/M13-Local-Validation-Report.md
docs/release/Release-Checklist-Run-2026-09-28.md
```

They are listed by name in the manifest, so their absence is visible rather than
silent, and they are **not withheld for content reasons** — see
[`07-Evidence-And-Access.md`](07-Evidence-And-Access.md) §1.

**Not excluded, and it should have been:** three host paths in
`harness/tests/build-provenance.test.mjs` naming this machine's account. They
survive because the identity scanner cannot see a backslash-escaped path. Read
[`03-Known-Issues-Register.md`](03-Known-Issues-Register.md) §2 and §2a before
publishing any part of this tree.

## 5. The checks, and where their results are

`PUBLIC-SNAPSHOT-MANIFEST.txt`, written **beside** the tree and not inside it,
records every check's result, every exclusion, every reviewed exception, a size
and SHA-256 for each file, and a tree digest over the whole listing. Read it
rather than this file for the outcome: a document that asserts its own
verification is worth nothing.

The five checks are forbidden file names (wallets, keys, node data, logs, build
output), compiled executables by magic bytes whatever the name, private-key
contents (PEM, OpenSSH, OpenPGP, minisign, signify), leftover repository-URL
placeholders, and the identity scan.

**The builder's overall verdict on this tree is FAIL, and we are not hiding
that.** Three of the five checks do not pass. What follows is what each one
means. **Two of the three failures were defects in the screens themselves, and
both were corrected on 2026-12-16, after this candidate was frozen.** This
section records the run that produced *this* manifest; it is not a description
of the current tooling. The separate sanitized package has its own manifest,
produced by the corrected screens.

* **forbidden-files — PASS.** No wallet, key, node-data, log or build-output
  file name anywhere in the tree.
* **executables — PASS.** No ELF, PE or Mach-O file, identified by magic bytes
  rather than by name.
* **private-keys — FAIL, and every finding is a false positive.** The screen
  reports `tests/harness_guard.rs`, which *is* the private-key detector: line 72
  holds the header substring it searches for and line 442 its own positive
  control — that header followed by four letters `A`. No key material. At the
  time of this run the screen had **no exception mechanism at all**, so the tool
  could not approve this tree whatever we did. The collision was new that cycle:
  the guard arrived on 2026-12-14 in commit `277591e`, so no earlier snapshot
  met it. Register §2b, now closed: both screens take a reviewed-exception list
  keyed on the digest of one matched line, and a control proves that real key
  material added to an exempted file is still detected.
* **placeholders — FAIL**, on files naming the repository-URL placeholder (`github.com/OWNER` followed by `/REPO`, spelled in full in the files themselves). That
  check exists to stop a *public* snapshot shipping the placeholder, and it is
  cleared by passing the public repository URL. We did not pass one: this
  candidate goes to a named auditor, and pointing install instructions at a
  repository that does not contain this branch would be worse than leaving the
  placeholder visible. This one is not a defect in the screen; it is a
  deliberate choice, and it is the same choice in the sanitized package.
* **identity-scan — FAIL, and in this run it was also unsound in the other
  direction.** Files in this tree do name this machine. But the scan of that day
  could not see a backslash-escaped Windows path, so three paths naming this
  account were **absent from its findings**; and `public-snapshot.sh` resolved a
  finding back to a path by base name, so one entry names the wrong file of that
  name. Treat this manifest's identity findings as a lower bound in both
  directions. **Register §2a and §2c give the verified, file-by-file truth**: ten
  files, not six, of which eight are real disclosures, three are synthetic
  fixtures, one is a false positive from this account being named with an
  ordinary English word, and one was never a finding at all.

**What does mean what it says, in every run:** the per-file digests and the tree
digest. They are arithmetic over the bytes and are independent of all five
checks. §1 gives both, and the verification command that re-derives them without
trusting the builder.

## 6. Failing runs are preserved on purpose

The run immediately before the accepted one failed on both halves and we kept
it, because a package that shows only green runs is hiding something:

| | |
|---|---|
| library | **exit 101** — 2,127 passed, **1 failed**, 4 ignored, 1647.14 s; the failure is `sd616`, disposition in [`04-Regression-Results.md`](04-Regression-Results.md) §3 |
| integration | **exit 101** — 61 targets `ok`, **1 target FAILED** (three harness-guard tests), so **62 of 92 reached and 30 never executed**, because Cargo stops at the first failing target |

The three guard failures are worth an auditor's attention on their own: they
fired because, while restoring a provenance comparator, we put a file into the
harness without recording it in the ledger. **The provenance control caught its
own author.** That is the behaviour we wanted from it, and it is the only reason
the omission did not ship.

Logs for all six library halves and all six integration halves of this cycle, and
the 23 per-binary comparator verdicts, are preserved beside the snapshot under
`evidence/`.

## 7. What this candidate is for

To be handed to an independent external security auditor under
[`02-Audit-RFP-Final.md`](02-Audit-RFP-Final.md). It is **not** a release, it is
**not** signed, and it has **not** been published.

**M-11 is open.** So are M-12 and M-30, which depend on it. Mainnet is further
away than the audit: M-22 requires ninety consecutive days with ten independent
operators and currently stands at zero on all five of its obligations. The
earliest honest date for mainnet eligibility is six to eight months out, and
that assumes the audit starts soon.

**There are two artifacts, and only one of them is this one.** This document
describes the frozen candidate: byte-faithful to the accepted commit, carrying
every host-identity disclosure the tree contains, with a FAILING identity scan,
and it must never be edited. A separate **sanitized package** was built from a
disposable copy on 2026-12-16 for an auditor who has not yet signed anything;
[`08-Sanitization-Ledger.md`](08-Sanitization-Ledger.md) lists every one of the
thirteen lines that differ between them, states the measured behavioural
effect of each code change on both trees, and records the verification that
the frozen candidate was unchanged by the exercise. That verification found a
real regression the sanitizer had introduced into a security assertion and
reports how it was fixed, which was by correcting the sanitizer rather than
the assertion.
Send the sanitized package first. The frozen one goes only to a contracted
auditor, under the access agreement.
