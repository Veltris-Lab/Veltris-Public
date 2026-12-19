# Known-issues register — Cycle 28 audit candidate

**Status of this file.** This is the authoritative defect and non-verification
register for the frozen audit candidate. It is written to be read by somebody
who does not trust us. Every entry carries a status from a fixed vocabulary and
a path or command that lets the reader check it:

| status | meaning |
|---|---|
| **OPEN DEFECT** | we know it is wrong and we have not fixed it |
| **NOT VERIFIED** | the control exists but no evidence establishes it works in the real configuration |
| **NOT EXECUTED** | the test or control exists and has never run on any host |
| **CANNOT REACH ITS ASSERTION** | the test runs and passes, but structurally cannot observe the thing it claims to check |
| **AWAITING VERIFICATION** | a recorded historical fact we currently cannot re-derive; not disproved |
| **NOT STARTED** | required work that has not begun, and why |

**No entry in this file has been promoted from a failing or blocked result to a
pass.** Where an earlier report of ours claimed otherwise, the retraction is
named in the entry.

[KNOWN-LIMITATIONS.md](../../../KNOWN-LIMITATIONS.md) is the older project-wide
limitations document. It predates this cycle and parts of it are stale (it
says Windows wallet encryption does not exist, and that no signing key exists;
both statements have since been overtaken). Where the two disagree, this file
is the current one for the audit candidate.

---

## 1. R3 — the receipt requirement has no negative control

**Status: CANNOT REACH ITS ASSERTION.**

The packager refuses to produce a release package without a build receipt. That
refusal is written at [`src/package.rs:738`](../../../src/package.rs), inside
`run()` (line 675). The fifteen unit tests in the same file exercise
`receipt_refusals()` (line 377) and `parse_receipt()` (line 331) **directly**,
and not one of them calls `run()`:

```
grep -c 'run(&\?args\|run(args' src/package.rs   ->  0
```

So when the requirement itself was deliberately neutralized as a negative
control, the suite reported **15 passed, 0 failed**. The control proved nothing.
It is recorded here rather than counted among the controls that passed.

What the requirement's behaviour does rest on: a manual boundary retest in which
staged artifacts from an earlier commit were given a current timestamp. Without
a receipt the packager exits 1 and says so; with a receipt from the real build
it exits 1 and reports a digest mismatch on **all eleven** inventory binaries,
naming both hashes. That is real evidence, but it is an operator action, not an
automated control, and it will not re-run by itself.

**What an auditor should do:** treat the receipt requirement as unprotected by
the test suite and re-derive it by hand.

**Related, same class:** the observer occupancy control (control L). The
permit-based occupancy bound cannot be reached in a test because `accept_loop`
serves requests inline, so with one worker the occupancy is structurally 1 and
the permit never binds. The worker count is the real bound, not the permit.

---

## 2. Host-specific default paths in the harness

**Status: OPEN DEFECT in the authoritative tree; removed in the sanitized
package. Three of them, all in one file:**

| file | line | what it names |
|---|---|---|
| `harness/tests/build-provenance.test.mjs` | 156 | a backup directory under this account's profile |
| `harness/tests/build-provenance.test.mjs` | 302 | a rebuild output directory under this account's `%TEMP%` |
| `harness/tests/build-provenance.test.mjs` | 304 | a second rebuild output directory, same place |

Each is overridable by an environment variable (`VELTRIS_SIGNED_RELEASE`,
`VELTRIS_REBUILD_COMMIT2`, `VELTRIS_REBUILD_SNAPSHOT`), and the literals were
kept as the defaults so the suite still runs unattended on the host that holds
those inputs.

**This does not close the defect, and we previously said it did.** That claim is
retracted in [`harness/CHANGES-SINCE-IMPORT.md`](../../../harness/CHANGES-SINCE-IMPORT.md).
The guard at [`tests/harness_guard.rs:185`](../../../tests/harness_guard.rs)
still names this file as the one known instance, and its own comment says
"closing the first must shrink this list rather than leave it." The list did not
shrink. An override is not a fix; the path is still in the committed tree.

**Consequence for the frozen candidate, and it was not the one we expected.** We
assumed these three lines would be what made that snapshot's identity scan fail,
and said so in an earlier draft of this file. **They were not. Run against this
file alone the old scan reported it clean, and the file does not appear among
the frozen snapshot's identity-scan findings at all** — while files naming the
same machine in unescaped form do appear. That scan *does* fail, on other files
entirely (§2c); these three simply were not why. §2a is the mechanism, and the
absence of this file from a failing scan's findings is the better of the two
proofs that the mechanism was real.

**What changed on 2026-12-16.** With the corrected scanner the file is found, and
all four of its categories are reported. In the sanitized package the account
component of each of the three paths is replaced with `<account>`; the
`C:\Users\` prefix is kept, so `tests/harness_guard.rs:185` still sees the file
and its assertion is unchanged rather than made vacuous. The change is recorded
in that package's own `harness/CHANGES-SINCE-IMPORT.md`, with both digests, and
in [`08-Sanitization-Ledger.md`](08-Sanitization-Ledger.md).

**Behavioural consequence, now measured on both trees.** An earlier draft of
this section said the line-156 default would make `BP002` report the binary
absent and the dependent block "skipped". That was reasoned from reading the
file and it understated the effect. Measured: the guard is an early `return` out
of the function holding every `BP` id, so the suite stops after `BP002`, prints
no totals, and **42 of its 44 test ids never execute**. With
`VELTRIS_SIGNED_RELEASE` pointing at the preserved freeze, the sanitized tree
reproduces the pristine tree on all 44 ids, verdict for verdict. The other two
defaults already pointed at directories swept from `%TEMP%`, so `BP401` and
`BP411` fail identically on both trees and are nothing to do with sanitization.
An auditor must set those variables either way, since none of the three paths
exists on their machine.

**And the assertion at line 185 was verified by execution, not by reading.** The
sanitized tree initially **failed** `cargo test --test harness_guard` 9/1 while
the pristine tree passed 10/10 — not because the prefix had been stripped, but
because the sanitizer's own change-log prose reproduced that prefix while
explaining that it had been kept, making the change log a second member of the
exact set this assertion pins. The prose was reworded, the sanitizer gained a
post-condition that refuses to emit such a tree, and the corrected tree passes
10 of 10. The assertion was not touched;
[`08-Sanitization-Ledger.md`](08-Sanitization-Ledger.md) §3 has the detail.

The recorded results of the run that did have the inputs are preserved in
[`04-Regression-Results.md`](04-Regression-Results.md) and in the evidence set,
and the unsanitized file is available to a contracted auditor under the access
agreement if byte-exact evidence is wanted.
---
## 2a. The identity scanner could not see an escaped host path

**Status: CLOSED 2026-12-16 — fixed, with controls, in commit `62bc09a`. The
defect and its proof are kept below because what it means for every snapshot
this tool approved before that commit does not go away.**

`scripts/check-artifact-privacy.sh` is the control that stops a snapshot naming
the machine it was built on, and `scripts/public-snapshot.sh` runs it over every
file. Its host-path pattern required, after `[A-Za-z]:`, **one** separator and
then the literal `Users`. A path written with escaped backslashes — which is how
every JavaScript, JSON, C and Rust string literal spells a Windows path —
presents a *second* backslash where `U` must be, and the pattern did not match.
The `username` needle had the same shape and the same blind spot.
`scripts/check-artifact-privacy.ps1` carried the identical pattern, so the gap
was live on both implementations.

**Demonstrated twice, not inferred.**

*First, by probe.* Two one-line JavaScript files assigning the same Windows path
to the same variable, identical in meaning and differing only in whether the
separators are doubled as a string literal requires. The single-separator file
came back **LEAKS — `any-home` 1 occurrence, `username` 1 occurrence, exit 1**.
The doubled-separator file came back **clean, exit 0**. We describe those files
rather than reproduce them, because quoting the single-separator form inside
this register made *this file* leak, which is §2c.

*Second, and better, by the manifest of the frozen candidate.* The identity scan
over that candidate **fails**, naming the files that leak. The three paths of §2
were **not among them**, although all three name this machine's account,
because all three are written in escaped form. A control that reports six files
while missing a seventh it was written to catch is not reporting six findings;
it is reporting an unknown number.

**Why a blind spot is worse than a failure.** A failing check is a defect you
can see. This one would hand back `identity-scan PASS` over a tree containing
the account name of the machine it built on, and the manifest would record that
pass as evidence. **Every snapshot this tool approved before 2026-12-16 was
approved under that gap**, and those approvals say nothing about whether an
escaped path was present. Re-running the corrected scan over each previously
approved snapshot is still **NOT DONE**, and is the one part of this item that
remains open. The read-only procedure for doing it is written —
[`Historical-Privacy-Rescan-Plan.md`](../Historical-Privacy-Rescan-Plan.md) —
and writing it widened the item. Only three tools in the tree invoke either
screen, which bounds the snapshot exposure to three packages all built on
2026-12-16; but the review freezer invokes neither, so **every frozen review
package from cycles 10 through 27 was screened by nothing at all**. Those were
approved against manifests and digests, which establish integrity and are silent
on disclosure. The plan also stops short of one decision deliberately: a
compiled artifact embeds paths that cannot be rewritten without invalidating its
signature and its reproducibility, so the binary pass does not begin until the
operator has chosen between republishing from a remapped build, documenting the
disclosure, and withdrawing the artifact.

### The fix, and what it found

Both implementations now accept, at each separator position, all four spellings
a file can carry: `\`, `\\`, `/` and JSON's escaped solidus `\/`. Three further
defects surfaced while fixing the first:

| defect | consequence |
|---|---|
| Under MSYS the shell screen saw `/c/Users/…` while the artifact carried `C:\Users\…`, so the `home` and `checkout` needles could not match anything on Windows | two of eight categories were dead on the only platform this project releases for |
| The PowerShell screen matched the POSIX branches case-insensitively | an ordinary URL path such as `/users/alice/` was reported as a home directory — a false positive is how a screen earns being switched off |
| `public-snapshot.sh` mapped a finding back to a path with `find -name` | a finding in one `src/…/transport.rs` was attributed to **every** `transport.rs` in the tree, which is §2c's misattribution |

Both screens now label a finding with the path relative to the repository root,
never an absolute one, so a CI log still cannot publish a host path.

**With the screens corrected the tracked tree fails on ten files, not six.**
Five were invisible before: `harness/tests/build-provenance.test.mjs`,
`docs/release/Harness-Dependency-Inventory-2026-12-15.md`,
`docs/release/Harness-Import-Proposal.md`, `src/net_hardening/tests.rs` and
`tests/harness_guard.rs`. The full file-by-file disposition is §2c.

### The controls

`scripts/privacy-scanner-controls.sh`, **57 passed / 0 failed**: eight positive
controls covering every separator spelling, six negative controls, and both
implementations required to return the same verdict on each of the fourteen.
Then the part worth distrusting — see §2b.

---

## 2b. The private-key screen could not be told about a detector's own test vector

**Status: CLOSED 2026-12-16 — fixed, with controls, in commit `62bc09a`.**

`scripts/check-private-keys.sh` reported `pem ./tests/harness_guard.rs`. That
file is the private-key *detector*: line 72 holds the header substring it
searches for, and line 442 is its own positive control — that same header
followed by four letters `A`. There is no key material there, and the finding
was a false positive. We describe the vector rather than quote it: quoting it is
what made two documents of this package trip the same check, which is §2c.

The defect was that there was no way to say so. `scripts/public-snapshot.sh`
consulted `scripts/public-snapshot.reviewed` **only inside the identity-scan
step**; the private-keys check had no exception path at all. So the snapshot
builder returned a FAIL verdict on a tree containing no private key, and the
only way to clear it was to delete a test vector from the control that exists to
catch real ones.

The collision was new. `tests/harness_guard.rs` arrived on 2026-12-14 in commit
`277591e`, during this cycle, so no previously approved snapshot met it.

### The fix: an exception that cannot be made broad

Both screens now take `--exceptions scripts/privacy-exceptions.tsv`. An entry is
`<path>  <check>  <category>  <sha256>  <reason>`, and the design is
deliberately awkward:

| property | why |
|---|---|
| exempts **one line** of **one file** in **one category** | real material added to an exempted file sits on other lines, digests differently, and still fails |
| keyed on the SHA-256 of the matched line | the exemption dies the moment the line changes; editing a fixture means re-reviewing it |
| an entry matching nothing is reported `STALE` | the list cannot outlive the code it was written for |
| a reason is required | an entry without one is a usage error, not a silent pass |
| no directory, extension or whole file is ever exempt | `scripts/public-snapshot.reviewed`, which exempted a whole file in a whole category, is now deliberately empty and its one entry migrated |

Any entry is checkable without trusting either screen:
`sed -n '<line>p' <path> | tr -d '\r\n' | sha256sum`. `--show` prints, per
finding, the category, the line number and that line's digest — which is what
writing an exception deliberately requires — and prints no matched value. The
digest is taken with the trailing carriage return removed, so an entry survives
this repository's CRLF normalization; that was verified against a `git archive`
export, not assumed.

**Seven entries**, each read individually before it was written: the host-path
detector's own predicate; the two private-key vectors above; two lines of the
log-sanitizer fixture in `src/econ_ops/tests.rs` (migrated from the whole-file
mechanism); the redaction fixture in `src/net_hardening/tests.rs`; and the
malformed-onion rejection vector in `src/anonymous_admission/transport.rs`,
which matched only because this account's name also occurs as an ordinary word inside
a deliberately malformed onion address.

### The controls that matter

The ones that test the exception mechanism itself, all passing:

* a host path added to an exempted file **on another line** is still detected;
* **real key material added to an exempted file is still detected** — the
  control builds a full armoured block with a synthetic body and appends it to a
  file whose detector vector is exempt, and requires the screen to fail;
* a stale entry is still reported;
* every one of the seven committed entries still resolves against the file it
  names.

---
## 2c. What the identity scan actually found, file by file

**Status: 8 REAL DISCLOSURES · 3 SYNTHETIC FIXTURES · 1 FALSE POSITIVE ·
1 MISATTRIBUTION (now impossible) · 2 OF MY OWN, FIXED. The eight real ones are
still in the authoritative tree, by design, and are removed in the separate
sanitized package.**

Read this table before reading the manifest's finding list. The findings are not
uniform and must not be taken as a list of equivalent problems. Three facts
about it matter more than any single row:

1. **The corrected scanner finds ten files where the old one found six.** Five
   were invisible: three because they spell Windows paths with escaped
   backslashes (§2a), and two because the `home` and `checkout` needles were
   dead on Windows entirely.
2. **One of the old six was never a finding at all.** The old scan named files
   by base name and `public-snapshot.sh` resolved that with `find -name`, so a
   finding in one `src/…/transport.rs` was attributed to every file of that
   name. Both screens now report a repository-relative path, so this class of
   error is gone rather than documented.
3. **Two of the findings in the frozen candidate were mine**, created that day
   by a document describing leaks.

| file | reported | what it actually is |
|---|---|---|
| `harness/tests/build-provenance.test.mjs` lines 156, 302, 304 | any-home ×3, home ×3, username ×3, checkout | **REAL, AND INVISIBLE UNTIL TODAY.** Three environment-overridable default paths naming this account, all written with escaped backslashes, which is exactly the blind spot of §2a. This is the file whose absence from a *failing* scan proved the gap |
| `src/win_sign_ipc_tests.rs:899` | hostname | **REAL.** This machine's computer name and account as a `MACHINE\account` string literal, one entry in a list of strings a SID parser must refuse |
| `docs/release/mainnet-readiness/05-Local-Verification-Order.md:50` | hostname | **REAL.** The same string, recording that a session was not elevated |
| `docs/release/Two-Account-IPC-Setup-2026-12-15.md` lines 85, 101, 107, 141 | any-home ×4, home ×4, username ×4, checkout ×4 | **REAL.** Four `icacls` and `runas` command lines naming this checkout's absolute path. It is an operator runbook and the literal path is the instruction |
| `docs/release/Onion-Identity-Recovery-2026-12-15.md:10` | any-home, home, username, checkout | **REAL.** One sentence naming the backup directory searched |
| `docs/release/Harness-Dependency-Inventory-2026-12-15.md:87` | home | **REAL, AND INVISIBLE UNTIL TODAY.** A sentence asserting the harness contains no path of this shape — while naming one. Invisible because the `home` needle could not match a Windows path at all |
| `docs/release/Harness-Import-Proposal.md:91` | home | **REAL, AND INVISIBLE UNTIL TODAY.** A table cell, same shape, same reason |
| `tests/harness_guard.rs:454` | any-home, home, username | **REAL, AND INVISIBLE UNTIL TODAY.** The host-path detector's positive control, which used this account's real name where any name would have served |
| `src/econ_ops/tests.rs:134, 137` | any-home ×2 | **SYNTHETIC.** Deliberately fake host paths the log-sanitizer test strips. Reviewed exception, migrated from the whole-file mechanism to two line digests |
| `src/net_hardening/tests.rs:599` | any-home | **SYNTHETIC, AND INVISIBLE UNTIL TODAY.** A dirty string for the redaction test: a fake wallet path, key, system file and token on one line. Reviewed exception |
| `src/anonymous_admission/transport.rs:150` | username | **FALSE POSITIVE.** The line builds a vector for *rejecting* a malformed onion address. It matches only because the scanner folds case and this account is named with an ordinary English word that occurs inside the vector. Writing the literal into this table made the table itself leak, which is why this row is a description. Any project developed under such an account has this everywhere. Reviewed exception |
| `src/econ_rpc/transport.rs` | username | **MISATTRIBUTION, now impossible.** Clean when run against its own path. See fact 2 above |
| `docs/release/audit-candidate/00-Audit-Candidate.md` | private-keys, placeholders | **MINE, FIXED.** It quoted the detector's armour header while explaining §2b, and spelled the repository-URL placeholder in full |
| `docs/release/audit-candidate/03-Known-Issues-Register.md` | any-home, username, private-keys | **MINE, FIXED — three times.** §2a's probe demonstration reproduced a single-separator path; §2b quoted the armour header; and the first draft of the row above reproduced the very false positive it was explaining |

**The ones that were mine were a different kind of mistake.** They were not
findings about the project; they were new disclosures introduced by a document
describing disclosures. The fix is a rule, now followed throughout this package
and in both control scripts: **describe a trigger, never reproduce it, in any
file a screen will read.** It took four violations to learn, the last one while
writing this very section.

### Why the eight are still in the authoritative tree

Redacting them there would make the identity scan pass and the finding
disappear, which is the one thing a freeze must not do. The resolution is two
artifacts, not one edited artifact:

| | |
|---|---|
| the **frozen candidate** | byte-faithful to the accepted commit, carries all eight, scan FAILS, for internal record and for a contracted auditor under an access agreement |
| the **sanitized package** | built from a disposable copy, every changed line listed, scan passes, safe to hand to an auditor who has signed nothing yet |

[`08-Sanitization-Ledger.md`](08-Sanitization-Ledger.md) maps every line the
second changed back to the first. `tests/harness_guard.rs:185` still asserts
that exactly one harness file names a host path, and it still passes in the
sanitized copy — verified by running it, not by reading it, and it did not pass
on the first attempt: see §2. The sanitizer replaces the account component and
keeps the user-profile prefix precisely so that the guard is not quietly made
vacuous.

## 3. Artifact differences requiring separate source-change verification

**Status: 18 ESTABLISHED, 4 ESTABLISHED UNDER AN EXPLICIT NORMALIZATION, 1 REFUSED.**

Two independent builds of the same 23 binaries produced 23 differing SHA-256
digests. The provenance comparator
([`harness/Compare-VeltrisBuild.mjs`](../../../harness/Compare-VeltrisBuild.mjs),
pinned at `933ce83a864ca19c59ab4b9832966a891d454df4a406e5c66390a488bf2768f0`)
parses PE structure rather than comparing digests, and accepts exactly three
source-independent causes. Results:

* **18 binaries: PROVENANCE ESTABLISHED** with no exception of any kind.
* **4 binaries** — `node.exe`, `attack-sim.exe`, `bench.exe`, `fuzz-smoke.exe` —
  differ by **14 bytes each**, at exactly two offsets per binary. The cause is
  [`build.rs:24`](../../../build.rs), which embeds the Git commit as
  `VELTRIS_GIT_COMMIT`; it is read at `src/explorer.rs:193` and `src/rpc.rs:68`,
  which is why only these four link it in. Under a **length-preserving 7→7
  substitution touching only occurrences of the commit string**, all four come
  back PROVENANCE ESTABLISHED. On all four, `.text`, `.data`, `.pdata` and
  `.reloc` each have **zero** differing bytes; only `.rdata` differs.
* **1 binary: `package.exe`, REFUSED, 21,544 unexplained bytes.** This is the
  binary whose source we deliberately changed this cycle. Its difference is
  bound to that change by string presence: every string the change introduced is
  absent from the old binary and present in the new. The refusal stands and we
  are not asking anyone to accept it as established.

**The exception cannot generalize, and we checked.** Applying the identical
normalization to `package.exe` changes **0 bytes** (it contains no occurrence of
the old commit string, because it links neither explorer nor rpc) and the
comparator still refuses with 21,544 bytes, exit 1.

**What an auditor should do:** re-derive the 14-byte claim independently. We
have given the exact offsets. A normalization that an auditor cannot check is
worth nothing, and our first report of these figures was wrong — we published
"4 bytes" and "1,544 bytes", which were artifacts of our own output slicing.

---

## 4. Five Unix-only integration targets never executed

**Status: NOT EXECUTED.** On any platform. Ever.

| target | tests inside |
|---|---|
| `tests/econ_node_send_encrypted.rs` | 1 |
| `tests/multihost_remote_control.rs` | 1 |
| `tests/wallet_decrypt_cli.rs` | 6 |
| `tests/wallet_migrate_cli.rs` | 7 |
| `tests/wallet_pty_cli.rs` | 2 |
| **total** | **17** |

Each carries `#![cfg(unix)]` as a crate-level attribute, so on Windows the
compiled target contains **no tests at all** rather than skipped ones. They are
five of the 27 targets that report zero tests in our regression; the other 22
are 11 binaries with no tests and 11 CUDA-gated targets.

A further **7 whole test functions** are `#[cfg(unix)]`-gated inside four
targets that do otherwise run — `tests/public_release_cli.rs:132`,
`tests/wallet_credential_cli.rs:106,155,177,196`,
`tests/wallet_faucet_cli.rs:167,201` — plus one gated assertion block inside a
running test at `tests/peerless_receiver.rs:258`.

**So 24 tests in this repository have never executed on any host we control,**
and all of them concern wallet passphrase handling, wallet migration, encrypted
send and multi-host control. That is not a peripheral area.

The blocker is capacity, not design: a Linux run needs roughly 10 GB of free
space on a host that currently has about 40 GB and six preserved VM images on
it. There is no Linux CI.

---

## 5. The live two-account IPC boundary is unverified

**Status: NOT VERIFIED.**

The Windows signing isolation is a named-pipe trust boundary with a
caller-identity check. [`src/win_sign_ipc.rs`](../../../src/win_sign_ipc.rs) has
**30 tests** and they all pass.

They would also all pass if the server reported **its own** identity instead of
the caller's. Nothing in the suite runs a client under a second Windows account,
so the one property that matters — that a caller from another account is
refused — is asserted against a value the server could be producing from the
wrong side of the boundary.

The blocker is environmental: the test needs administrator elevation and two
disposable local accounts. This session is not elevated
(`IsInRole(Administrators) = False`). Procedure is written up in
[`docs/release/Two-Account-IPC-Setup-2026-12-15.md`](../Two-Account-IPC-Setup-2026-12-15.md).

**This is the single item on this list we would most want an auditor to attack
first.** A passing test suite over a boundary that was never crossed is exactly
the failure mode this project has hit repeatedly.

---

## 6. No power-loss durability evidence

**Status: NOT STARTED.**

There is no evidence that the chain store survives an abrupt power loss. What
exists: a 72-hour storage-v2 soak
([report](../Storage-v2-72h-Certification-2026-09-22.md)) and atomic file
replacement with data-directory locking. Neither answers the question. A soak
tests sustained operation; atomic replace is a design claim, not a measurement.

We have **explicitly rejected VM snapshot reversion as a substitute**, because
reverting a snapshot restores a consistent disk image and therefore cannot
reproduce a torn write.

What a real test needs: roughly 8 GB of sacrificial storage and administrator
rights to disable the host I/O cache
(`VBoxManage storagectl --hostiocache off`), then repeated hard power cuts
mid-write. Assessment in
[`docs/release/Durability-And-Linux-Readiness-2026-12-15.md`](../Durability-And-Linux-Readiness-2026-12-15.md).

---

## 7. Public-testnet recovery, and the block-1 tip hash

**Status: service down since 2026-12-05. Tip hash AWAITING VERIFICATION.**

Three events share the name `veltris-public-testnet-1` and conflating them has
already produced two errors in our own documents, both corrected:

| event | date | status |
|---|---|---|
| rehearsal, throwaway genesis `00d3be31…` | 2026-10-14 | **never present in `src/econ_node/public_testnet.rs` in any commit** (`git log --all -S` returns nothing) |
| real genesis `005f52bbf8b19404486ab415fa43616e3b496f3f2f0d60f99cb3fccfce05a0ab`, timestamp `1793808250`, nonce `28` | 2026-11-04 | **VERIFIED** in source at `public_testnet.rs:102,105,108` |
| first and only block, founder-mined, 100 VLTR, no premine | 2026-11-12T16:01:29Z (`1794499289`) | **VERIFIED** — chain store decoded at height 1, disclosed in `docs/public/prepared-2026-12-15/01-founder-mining-disclosure.md`, commit `1240b58` |

The **tip hash `00a316c1f3fb42fb…`** exists in the project record and **cannot
currently be reverified**, because the chain has been unreadable since the node
was shut down on 2026-12-05. We classify it as awaiting verification. We are not
calling it disproved and we are not calling it confirmed.

Recovery procedure: [`03-Testnet-Recovery-Plan.md`](../mainnet-readiness/03-Testnet-Recovery-Plan.md).

Also unresolved: the advertised onion service returns SOCKS5 `0x04` even from
the bootstrap host. The onion identity itself has been recovered and verified —
the public key at offset 1,340,350,464 base32s to all 256 bits of the advertised
address — but the 96-byte secret region at offset 1,340,346,368 **has not been
read**, and recovering it needs removable NTFS/exFAT media that is not present.
See [`Onion-Identity-Verified-2026-12-15.md`](../Onion-Identity-Verified-2026-12-15.md).

---

## 8. Independent operator, independent seed and governance requirements

**Status: NOT STARTED — zero on every obligation.**

| criterion | requirement | current |
|---|---|---|
| **M-22** | ≥90 consecutive days with ≥10 independent operators, surviving at least one reorg, one upgrade and one seed outage ([Mainnet-Criteria.md:270](../../Mainnet-Criteria.md)) | **0 days, 0 independent operators, and none of the three survival events** |
| independent seeds | seed nodes run by parties other than the project | **0** — `DEFAULT_SEEDS` is empty, which is the whole of the bootstrap guarantee |
| governance | the published governance process exercised at least once | **never exercised** |
| **M-11** | independent external security audit | **not commissioned** — this package is the attempt to commission it |
| **M-12, M-30** | depend on M-11 | blocked behind it |

M-22 is not a testing problem and no amount of work in this repository moves it.
It needs ten other people to run a node for three months. The earliest honest
date for mainnet eligibility is therefore **six to eight months out**, and that
assumes the audit starts soon. Plan:
[`04-Independent-Operator-Plan.md`](../mainnet-readiness/04-Independent-Operator-Plan.md).

**M-14** is recorded in `Mainnet-Criteria.md:184` as "met (owner scope decision,
2026-10-02)". That is an owner decision, not a verification result, and an
auditor should read it as such.

---

## 9. Residual items carried from earlier cycles

* **Three legacy HTTP services still run on `tiny_http`** — explorer, pool and
  legacy RPC. Measured, not theorized: one connection declaring a 1 GiB body and
  sending nothing is **total denial of service**, and stalled
  `Content-Length: 1024` connections grew process threads from 9 to 69, with
  **70 still held after every attacker had disconnected**. `Server::recv` does
  not parse, so the stall precedes all of our code and is invisible to the
  services' own counters. All three pass a literal `("127.0.0.1", port)` with no
  configuration path, and no deployment unit starts them. **We have not fixed
  them.** Full matrix:
  [`HTTP-Exposure-Final-2026-12-15.md`](../HTTP-Exposure-Final-2026-12-15.md).
* **GPU mining passes 9/9 known-answer vectors and has never mined a real
  block.**
* **No HD wallet derivation.** This blocks third-party wallet interoperability
  outright.
* **All test evidence was produced on Windows.** There is no Linux CI. The
  `feature-matrix` suite's FM002 control needs
  `.github/workflows/open6-windows.yml`, which does not exist, so that control
  is **NOT EXECUTED**.
* **Nothing has been pushed.** The audit candidate exists only on this machine
  and in the frozen snapshot;
  `git ls-remote --heads origin release-candidate/cycle28` returns **0 refs**.
* **Our own instruments have been the defect more often than the product has.**
  Across this cycle, several controls passed while the thing they claimed to
  check was not running: a test that compiled but never executed, two controls
  patched at shifted line numbers, a suite whose 50 passes required three
  undeclared environment variables, and an exit code read through a pipeline so
  that it reported `sed`'s status instead of `node`'s. We mention this because
  it should change how much weight an auditor gives our numbers: treat them as a
  description of coverage, never as a result.
