# Sanitization ledger — every difference, and why

There are **two** audit artifacts and they are not interchangeable.

| | frozen candidate | sanitized package |
|---|---|---|
| built from | commit `c94809c` accepted, snapshot taken at `219610b` | a later commit on the same branch, named in `AUDIT-SANITIZED.txt` beside the tree |
| faithful to its commit | **byte for byte** | **no** — 13 lines in 8 files differ, all listed below |
| names this machine | yes, in 8 files | no |
| identity scan | **FAILS** | passes |
| who it is for | internal record, and a contracted auditor under an access agreement | an auditor who has signed nothing yet, and anyone evaluating scope |
| may be edited | **never** | rebuilt from source at will |

The frozen candidate is unchanged by any of this. Its tree digest, its manifest
digest and all 2,143 of its files are the same bytes as when it was frozen, and
§6 below records the verification of that, run after the sanitized package was
built.

---

## 1. What was replaced, and by what

Two rules, applied by [`scripts/sanitize-audit-tree.sh`](../../../scripts/sanitize-audit-tree.sh)
to an exported copy. The script derives both needles from the environment at run
time, so the script itself names no machine:

| rule | from | to |
|---|---|---|
| 1 | the machine name, wherever it appears | `<host>` |
| 2 | this account's name, **only** where it is a path component directly after `Users/` or `home/`, in any of the four separator spellings | `<account>` |

**Two things it deliberately does not do**, each for a reason that would be a
defect if ignored:

* **It does not replace the account name as a bare word.** On this host the
  account is named with an ordinary English word. A blind substitution would
  rewrite prose, identifiers and environment-variable names across the whole
  tree. Path context is the entire safeguard, and it is why rule 2 is written
  as narrowly as it is.
* **It does not replace the `C:\Users\` or `/home/` prefix.** Those prefixes
  name nobody, and `tests/harness_guard.rs` detects a host path by exactly
  those prefixes. Removing them would leave the guard passing over a tree it
  could no longer see into — a vacuous assertion, which is the failure mode
  this project treats as worse than a failing one. Keeping them means the
  guard's known-defect assertion still holds in the sanitized copy, unchanged.

The replacements are spelled with angle brackets so that they read as
placeholders to a person **and** cannot match the `any-home` pattern. A
sanitized tree therefore passes the identity scan on its own merits, rather than
by an exception written to excuse it. An earlier draft used `exampleuser` and
`EXAMPLE-HOST`, which the pattern matches as readily as a real account, and
would have needed eight exceptions to go green — exactly the shape of evasion
this package exists to avoid.

---

## 2. Every changed line

13 lines in 8 files. The SHA-256 of each line before and after the change is in
the package manifest under `SANITIZATION`, written by the build itself; this
table says what each one is and why it is safe.

| file | line(s) | rule | what it was | behaviour |
|---|---|---|---|---|
| `harness/tests/build-provenance.test.mjs` | 156, 302, 304 | 2 | three environment-overridable default paths | **changes on one machine only** — see §3 |
| `src/win_sign_ipc_tests.rs` | 899 | 1 | the machine name in a `MACHINE\account` string, one entry in a list of strings a SID parser must refuse | none: the assertion is that the parse **fails**, and it fails for any non-SID string |
| `tests/harness_guard.rs` | 454 | 2 | the host-path detector's positive control, using this account's real name where any name would serve | none: the predicate tests for the `C:\Users\` prefix, which is kept |
| `docs/release/mainnet-readiness/05-Local-Verification-Order.md` | 50 | 1 | the machine name, recording that a session was not elevated | none: prose |
| `docs/release/Two-Account-IPC-Setup-2026-12-15.md` | 85, 101, 107, 141 | 2 | four `icacls` / `runas` command lines naming this checkout | none: prose, but an operator must substitute their own path — see §4 |
| `docs/release/Onion-Identity-Recovery-2026-12-15.md` | 10 | 2 | the backup directory searched | none: prose |
| `docs/release/Harness-Dependency-Inventory-2026-12-15.md` | 87 | 2 | a sentence asserting the harness holds no path of this shape, while naming one | none: prose |
| `docs/release/Harness-Import-Proposal.md` | 91 | 2 | a table cell, same shape | none: prose |

**Nothing else in the tree differs.** The first dry run proved that claim needs
proving: `sed -i` on this host writes its output in text mode and strips the
CRLF line endings this repository commits, so the first attempt was about to
rewrite every text file in the tree while reporting that it had touched eight.
The run said so — it listed every line of `SECURITY-AUDIT.md` as changed with
identical before and after digests — and `sed -b` fixes it. Line counts and byte
counts before and after each changed file were checked, not assumed: line counts
are identical and the byte deltas are exactly the lengths of the substitutions.

---

## 3. Behavioural effect, measured rather than reasoned

Five of the thirteen changed lines are in code: three in the Node harness
suite, one in a Rust unit-test module, and one in a Rust integration test. The
other eight are prose. We ran the affected targets on the sanitized tree **and
on a pristine export of the same commit**, in two disposable extractions, and
compared them. A sanitized tree passing on its own proves nothing; only the
difference does.

| target | pristine | sanitized | verdict |
|---|---|---|---|
| `cargo test --lib win_sign_ipc` | 30 passed, 0 failed | 30 passed, 0 failed | no difference |
| `cargo test --test harness_guard` | 10 passed, 0 failed | **9 passed, 1 FAILED** | **sanitization broke it — fixed, see below** |
| `node harness/tests/build-provenance.test.mjs` | 44 ids, 42 passed, 2 failed | **aborts after 2 ids** | **recoverable by the documented variable** |
| the same, with `VELTRIS_SIGNED_RELEASE` set | 44 ids, 42 passed, 2 failed | 44 ids, 42 passed, 2 failed, **identical id for id** | no difference |

The two pristine failures are `BP401` and `BP411`, which name rebuild outputs
long since swept from `%TEMP%`. They fail the same way on the unmodified tree
and are nothing to do with sanitization.

### The one it broke, and what we did about it

`tests/harness_guard.rs` inventories the harness files that name a machine's
home directory and asserts — `assert_eq!` on the **exact** set — that the set is
the one known defect and nothing more. The sanitizer appends a section to
`harness/CHANGES-SINCE-IMPORT.md` explaining each line it changed, and that
prose reproduced the drive-and-profile prefix while explaining that the prefix
was deliberately kept. The change log thereby became a **second** member of the
set, and the sanitized tree failed a test the source tree passes:

```
left:  ["harness/CHANGES-SINCE-IMPORT.md", "harness/tests/build-provenance.test.mjs"]
right: ["harness/tests/build-provenance.test.mjs"]
```

The authorizing instruction forbids modifying a security assertion to obtain a
passing result, and that is the wrong fix here anyway: the assertion was right
and the document was wrong. **The prose was reworded to describe the prefix
without reproducing it**, and the sanitizer now carries a post-condition that
re-derives the inventory itself and refuses to emit a tree where it has grown —
exit 4, naming the offending files. Both directions are verified: the corrected
tree passes 10 of 10, and a planted second instance is refused.

This is the fourth time this cycle that a document of ours has tripped the check
it was describing. The rule it keeps teaching is in §5: **describe a trigger,
never reproduce it, in any file a check will read.**

### The one it changes, which the reader must know about

`harness/tests/build-provenance.test.mjs` line 156 is the default path to the
signed release binary when `VELTRIS_SIGNED_RELEASE` is unset. On the originating
machine that path exists, so `BP002` passes there. In the sanitized copy it
points nowhere — and the consequence is larger than an earlier draft of this file
claimed. We wrote that the dependent block would be "skipped". It is not skipped:
the guard is `if (!existsSync(TOOL) || !existsSync(signed)) return;`, an early
return out of the function that holds **every** `BP` id. The suite stops after
`BP002`, prints no totals, and **42 of its 44 test ids never execute**.

Setting `VELTRIS_SIGNED_RELEASE` restores it completely: with the variable
pointing at the preserved freeze, the sanitized tree reproduces the pristine
tree on all 44 ids, verdict for verdict. Lines 302 and 304 point at the already
swept `%TEMP%` rebuilds and change nothing either way.

On **any other machine, including an auditor's**, none of the three paths exists
on either tree, so the sanitization costs them nothing: the variables must be
set regardless. The cost falls entirely on this host, and only until the
variable is exported.

### What is not claimed

**The sanitized tree has not been through the full regression.** Its source came
from an accepted candidate, and that is not the same thing and is not offered as
if it were. What has been established is the above: four targeted runs, each
compared against the same target on an unmodified export of the same commit.
Everything outside those targets is unmeasured on this tree.

The change is also **not silent**: it is here, in the package manifest's
`SANITIZATION` section, in that package's `harness/CHANGES-SINCE-IMPORT.md` with
both digests, and in register §2. The **unsanitized file** is available to a
contracted auditor under the access agreement if byte-exact evidence of the
original is wanted, and the **recorded results** of the run that did have those
inputs — 18 of 23 artifacts PROVENANCE ESTABLISHED, 5 REFUSED, `.text`
byte-identical on the four explained by the embedded commit — are preserved in
[`04-Regression-Results.md`](04-Regression-Results.md) and in the evidence set
that accompanies the frozen candidate.

---

## 4. What a reader of the sanitized package must substitute

The sanitized runbooks are still correct instructions; they are no longer
copy-pasteable on a machine that is not this one, and they were never
copy-pasteable on a machine that is not this one. Anywhere `<account>` or
`<host>` appears, substitute your own. The affected documents are
`Two-Account-IPC-Setup-2026-12-15.md`, `Onion-Identity-Recovery-2026-12-15.md`,
`05-Local-Verification-Order.md`, `Harness-Dependency-Inventory-2026-12-15.md`
and `Harness-Import-Proposal.md`.

---

## 5. Reviewed exceptions carried by both trees

Seven entries in `scripts/privacy-exceptions.tsv`, each exempting **one line of
one file in one category**, keyed on the SHA-256 of that line. These are not
sanitization: the lines are unchanged in both trees, and the exceptions say why
a finding on them is not a disclosure.

| file | category | what the line is |
|---|---|---|
| `tests/harness_guard.rs` ×2 | pem | the private-key detector's own armour predicate, and its positive control: a four-character body |
| `src/econ_ops/tests.rs` ×2 | any-home | deliberately fake host paths the log-sanitizer test strips; migrated from the whole-file mechanism |
| `src/net_hardening/tests.rs` | any-home | a synthetic dirty string for the redaction test |
| `src/anonymous_admission/transport.rs` | username | a vector for *rejecting* a malformed onion address, matching only because this account is named with an ordinary English word |
| `docs/release/Onion-Identity-Recovery-2026-12-15.md` | any-home | the home directory of the service account the public testnet ran under: a role on a deployment host, not a person, left in place because a reviewer needs it |

Check any of them without trusting the screens:

```bash
sed -n '<line>p' <path> | tr -d '\r\n' | sha256sum
```

An eighth entry was in the first draft and is **removed**: it claimed an
`any-home` finding on the host-path detector's predicate, and that line never
produced one. It was written from a guess about the category rather than from
the scanner's output. Control `x8` now requires the `STALE` report to be silent
when every file the list names is scanned together, which is the check that
would have caught it.

---

## 6. Identity, and proof the original is untouched

A document cannot carry the SHA-256 of the archive that contains it, so the
sanitized package's identity is recorded in **`AUDIT-SANITIZED.txt`**, written
beside the tree, not inside it. It carries:

* the commit the package was built from;
* the tree digest and the manifest's own SHA-256;
* the file and byte counts;
* the result of each of the five checks;
* the frozen candidate's manifest SHA-256 and a content digest over every
  one of its files, **re-derived after this package was built**, so that the
  claim "the original is unchanged" is arithmetic rather than assertion. The
  writer refuses to emit the sidecar at all if that digest does not match the
  one recorded before this work began.

Verify the sanitized package the same way as the frozen one, from inside its
tree, with nothing taken on trust:

```
sha256sum -c <the FILES section of PUBLIC-SNAPSHOT-MANIFEST.txt>
grep '^channel' rust-toolchain.toml                 # -> 1.97.0
sha256sum harness/Compare-VeltrisBuild.mjs
#   -> 933ce83a864ca19c59ab4b9832966a891d454df4a406e5c66390a488bf2768f0
```

The comparator digest is the same in both packages: the sanitizer did not touch
it, and a test in the tree pins it independently.

**`harness/MANIFEST.sha256` is byte-identical in both packages**, deliberately.
It records the harness *as imported* and is never edited to agree with a later
change. In the sanitized package one of the files it covers no longer matches
it, which is exactly the state
`tests/harness_guard.rs::every_divergence_from_the_import_is_explained` is
written to detect — and that test passes, because
`harness/CHANGES-SINCE-IMPORT.md` in that package names the file and **both**
digests. That is the mechanism working, not a discrepancy.

## 7. Related

* [`00-Audit-Candidate.md`](00-Audit-Candidate.md) — the frozen candidate's identity
* [`03-Known-Issues-Register.md`](03-Known-Issues-Register.md) §2, §2a, §2b, §2c
* [`../Historical-Privacy-Rescan-Plan.md`](../Historical-Privacy-Rescan-Plan.md) — the read-only plan for re-screening what the old scanners approved
* [`../Reproducible-Builds.md`](../Reproducible-Builds.md) §3.2 — the screens, their separator spellings, their exceptions and their controls
