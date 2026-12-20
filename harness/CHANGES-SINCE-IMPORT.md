# Harness changes since import

`harness/MANIFEST.sha256` records the harness **as imported** from the frozen
review snapshot `codex-rereview-2026-12-11-CYCLE27`. Its own header says a later
change must make its line fail and must be explained by a commit, *not* by
editing the manifest to agree. This file is that explanation, and
`harness/MANIFEST.current.sha256` is the current state CI verifies.

So there are two manifests, deliberately:

| file | answers |
|---|---|
| `MANIFEST.sha256` | "is this byte-for-byte what was reviewed in cycle 27?" |
| `MANIFEST.current.sha256` | "is the working tree what this commit says it is?" |

A file that appears below is expected to fail the first and pass the second. A
file that fails the first and is **absent** below is an unexplained change, and
`tests/harness_guard.rs::every_divergence_from_the_import_is_explained` fails on
exactly that case.

---

## 1. `harness/tests/node-lifecycle.tests.ps1`

* origin  `8f8ecf1444b5f34f8834b0243e971c3d14580aebf401eda5eedca61b94007997`
* now     `5ce90b26f882bef9822e558617eed3ac1aa00f6f33d4b14144e2c3519bff5855`
* commit  cycle 28, "harness: correct node-lifecycle to the verified Git contract"

**Why.** Run against the Git release candidate the suite reported 105 passed /
8 failed. None of the eight was a client defect: three were this suite's own
setup assumption, three asked a read-only command to do the thing it is now
guaranteed not to do, and two matched the text of a refusal the client has since
improved on. The corrections keep every security property and add six
assertions; the suite now reports **119 passed, 0 failed, 0 blocked**.

### What changed, and why it is not a weakening

**NL001b / NL004 / NL005 / NL901 / NL901b — the source-tree contract.**
`-SnapshotDir` used to mean one thing: a frozen snapshot that a build must leave
byte-identical. The Git working tree is not that; cargo writes `target/` inside
it by design. The property being defended — *the build did not modify the source
it was handed* — holds in both worlds, so the suite now detects which tree it has
(`.git` present or not), **asserts that choice as NL001b** so the mode is in the
evidence rather than chosen silently, and applies the strongest check each mode
admits:

* Frozen — unchanged. Nothing under the tree may change, and no `target/` may
  appear. The `Frozen` branch short-circuits every new condition, so a frozen
  run behaves exactly as it did before this commit.
* Live — `target/` is excluded from the file comparison, and NL005 becomes
  `git status --porcelain --untracked-files=no`, captured before the build and
  compared after. That is **stricter** than what it replaced: git compares
  content, so an edit that preserved a file's byte count would pass the old
  file-list-and-size comparison and fail this one.

The positive half of the location boundary is NL003g, which pins `buildRoot` to
`$BuildDir` and the build directory leaf to `^nlb-[0-9a-f]{16}$`. It is untouched
and passes in both modes.

**NL721b / NL721c / NL722 / NL802 / NL802b — the read-only guard.**
`init` writes `node.toml`, the wallet and its lock; it does **not** create the
chain. Since cycle 10/13 a read-only `status` refuses to create a missing chain
rather than quietly initialising one — the fix for the lock race that let a
`status` kill a starting node. The old probes read a `tip` or a `height` out of
`status` before anything had created a chain, so they asked for exactly the
behaviour that was removed on purpose, got an error, parsed no field and failed.

The refusal is now **asserted** (NL721b, NL802b — nothing else in this harness
tested that guard from outside), with NL721c checking that the refusal creates
nothing. NL722 reads the tip once the node has actually created the chain, and
no longer settles for "non-empty": it pins the tip to the public-testnet genesis
re-derived from `genesis --network` in the same run and distinct from the private
one — `005f52bb…a0ab` against `00613eb9…c7df`. NL802 checks the property it was
always after, that a restored wallet brings no chain with it, where that is
actually observable: on disk.

**NL804 / NL805 / NL805b — the wallet-encrypt refusal.**
These matched the strings `needs a passphrase source` and `none on Windows`. The
release candidate refuses earlier, on the missing `--acknowledge-plaintext-backup`,
a stricter gate reached *before* any passphrase source is consulted — so the old
strings never appear and both assertions failed while the client had got better.
This is the same stale-error-text drift the repository's own wallet tests carried
until commit `a877af9` replaced text matching with behaviour, and the fix here is
the same: check what the protection is for.

* NL804 — the refusal names the flag the operator must pass, so it is actionable.
* NL805 — nothing changed, proved from the **bytes** of `wallet.vwlt` and
  `node.toml` captured before the command ran, not from the command's claim about
  itself.
* NL805b — **new, and the one that would have mattered.** `wallet encrypt` warns
  that it writes a plaintext backup of every private key. The whole value of
  refusing early is that it refuses *before* writing it. A refusal that left a
  plaintext key file behind would be worse than no refusal at all, and nothing
  else in this harness would have noticed. Verified by probe and by assertion:
  zero `*plaintext-backup*` files after a refused run, on both the acknowledged
  and unacknowledged paths.

### What was deliberately NOT changed

`harness/tests/build-provenance.test.mjs` still hardcodes two `%TEMP%` build
paths from the cycle-7 provenance work (lines 292-293) and still reports `BP401
NOT PRESENT` as a **failure** rather than a skip when they are absent. That is
the imported behaviour and it stays until the paths are parameterised, which is a
change to what the suite asserts and so is not covered by the authorisation to
correct drift.

---

## Measured suite results, 2026-12-15

Six suites run against this Git tree, 382 assertions, no failures:

| suite | assertions | failures |
|---|---|---|
| `node-lifecycle` | 119 | 0 |
| `argument-encoding` | 118 | 0 |
| `bootstrap-diagnostic` | 50 | 0 |
| `tor-safety` | 44 | 0 |
| `wallet-backup` | 31 | 0 |
| `suite-state` | 20 | 0 |

**Only `node-lifecycle` was modified.** The other five are byte-identical to the
import and pass unaltered, which is the useful fact: the harness as imported
already runs against the candidate tree, and the one suite that needed
correcting needed it for a reason recorded above.

`suite-state` SS017 is the assertion that answers "a blocked suite must not
produce a passing acceptance verdict" — *"a suite declaring 5 blocked assertions
is Blocked, NOT Passed, despite 0 failures and exit 0"* — with SS016 and SS020 as
controls that `Blocked` is not swallowing healthy runs, and SS019 proving a
failure still outranks a block. It passes. The requirement is enforced and
proven, not merely asserted in prose.

### Suites that did not run, and why — measured, not inferred

`feature-matrix` stops at FM002: it refuses to name the shipped feature set
itself ("spelling it here would make this suite agree with itself and with
nothing else") and reads `EXPECTED_FEATURES` from
`.github/workflows/open6-windows.yml`, which **this repository does not have**.
That is a gap in Git, not in the harness.

`node-lock-race` passes LR001 and LR001b — it built `veltris-node` from this tree
and confirmed the build wrote nothing back into the source — and stops at LR002
for want of a second `client-source-candidate` tree to compare against.

`wallet-encryption` and `wallet-migration` require the **signed release binary**,
a published artifact rather than a source file.

`chainview`, `txview` and `verify-codec` require launcher components
(`VeltrisChainView.ps1`, `VeltrisTxView.ps1`, `VeltrisAddressCodec.ps1`). A
static scan had placed all three in the "needs nothing external" column; running
them showed otherwise.

## 2. `harness/Compare-VeltrisBuild.mjs` — imported late, 2026-12-16

Not part of the 40-file import, and so absent from `MANIFEST.sha256`. That manifest
is a record of what the import brought in and is **not** edited to agree with the
tree; the file is instead named in the allow-list in `tests/harness_guard.rs`, and
its bytes are pinned by `the_late_imported_comparator_matches_its_frozen_origin`.
An allow-list entry with nothing checking it would be a hole.

    sha256  933ce83a864ca19c59ab4b9832966a891d454df4a406e5c66390a488bf2768f0
    bytes   30299            source  codex-rereview-2026-12-11-CYCLE27/
    CR bytes 0               byte-for-byte, no adaptation

**Why it was missing.** The import took `suites/` (22 `.ps1` + 10 `.mjs`) plus the
five top-level `Invoke-Veltris*.ps1` runners. The comparator sits at the snapshot's
top level and is neither a suite nor a runner, so it fell between the two
selections. The import commit never mentions it. Without it,
`build-provenance.test.mjs` could not run at all: **0 passed, 2 failed, 49 not
executed**.

It is byte-identical in the CYCLE20, CYCLE24, CYCLE26 and CYCLE27 snapshots, depends
only on `node:fs` and `node:crypto`, and holds no host paths, credentials or onion
addresses (all six checks zero).

**It is not a digest comparison.** It parses PE structure and accepts exactly three
source-independent causes — TimeDateStamp/CheckSum plus the debug directory, the
per-link CodeView `RSDS` GUID, and advisory import `HINTS` — and requires `.text`,
`.data`, `.pdata` and `.reloc` to match exactly. One unexplained byte refuses.
**Never replace it with a hash check.**

## 3. `harness/tests/build-provenance.test.mjs` — three inputs parameterized

    origin   1a5a6c70ed2e7b2b0949de68effb8b2b4a98938a31970496b8076d837b8962bc
    current  64d5ffd628ba93511a39c4e7bbecd4475025c3d19b9b7f791814e27778f6dd60

**What changed.** Three host-specific absolute paths — the signed release and the two
rebuild outputs — became environment overrides `VELTRIS_SIGNED_RELEASE`,
`VELTRIS_REBUILD_COMMIT2` and `VELTRIS_REBUILD_SNAPSHOT`. The former literals remain
as the defaults, so behaviour on the original host is unchanged.

**Why it is not a weakening.** No check was altered, relaxed or removed: BP001–BP050
assert exactly what they asserted before, against the same comparator. Only where
the inputs are named changed. **It does NOT close the host-path defect**, and I overstated that when I first wrote
this section. The literals remain as defaults, so `the_harness_names_no_host_path`
still names this file as the one known instance -- and that guard is explicit that
"closing the first must shrink this list rather than leave it." The list did not
shrink. What changed is that the paths can now be overridden; the defect is still
open.

**Result:** 50 passed, 0 failed, exit 0 — from 0 passed, 2 failed, 49 not executed.

### Correction, 2026-12-16 — the default path was wrong

The first parameterization kept the signed release's default as
`dirname(ROOT)/s5-evidence-freeze-2026-11-17/...`, which resolves inside the
repository. **The freeze is not there.** Run with no overrides, the suite reported
`PASS BP001 / FAIL BP002` and left the other 49 unexecuted — the same blocked state
the comparator was restored to fix.

The real location, matching the digest recorded for it:

    7a239e5abcd03e0b8692a4604e626f3b2e3dfd0a07575474cf984941ec8bb854  3341312 bytes
    veltris-launch-backup/2026-11-03/windows-open6-2026-11-14/
      s5-evidence-freeze-2026-11-17/package/veltris-node.exe

The default now names that path, so the suite runs on this host without environment
setup: **50 passed, 0 failed, node exit 0.**

I had also reported that result from a run whose exit code I read through a
`tail | sed` pipeline, which returns `sed`'s status, not node's. The run was real,
but the exit code I quoted was not measured. It is measured here.

    current digest after the default correction
      d452f31b24560cc291515d406c5d5fa5bb608d604f0fe81bd1f763093cf71df4

### Closure, 2026-12-18 — the host-path defect is closed

The three defaults no longer spell out an account. `VELTRIS_SIGNED_RELEASE`
defaults to `join(homedir(), 'veltris-launch-backup', ...)` and the two rebuild
paths to `join(tmpdir(), 'veltris-c7-...-build-R', ...)`, which resolve to
exactly the files the literals named on the original host — verified: the signed
release still resolves and `os.tmpdir()` returns the same directory the literal
spelled. No check changed, and the overrides still take precedence.

The list in `no_harness_file_carries_credentials_a_host_path_or_a_live_onion` is
therefore **empty**, and the assertion was changed from "exactly the one known
defect" to "must stay empty" — which is the shrink the guard's own comment
demanded and which the 2026-12-16 parameterization did not deliver.

Digests superseded by this change, for the record:

    7a24c317a12bcebb34f0ceed65eaabf774174cd9b84eef8218a18da2dc8cd3eb
    d452f31b24560cc291515d406c5d5fa5bb608d604f0fe81bd1f763093cf71df4

---

## 4. `harness/VeltrisSuiteState.ps1` — ANSI stripped before a suite is classified

* origin  `3a52df04db9b40d188c91f53fe7a8742422524fb367d0c52b33dd0f67c6f6b9d`
* now     `0881202e97ccc259cb3efc01676a239030afcfb568255f7d5e01bfdec815398c`
* commit  cycle 28, "Fix the four defects the first CI run found"

**Why.** The first hosted CI run of this repository, 2026-12-20, failed two of
this library's twenty tests: SS001 and its dependent SS003. The cause was
established before anything was touched. `.github/workflows/ci.yml` sets
`CARGO_TERM_COLOR: always` for every job; every classification in
`Get-SuiteState` is anchored to the start of a line; and a colourised cargo
diagnostic begins `ESC[1m ESC[91m error[E0308]`, not `error[`. So SS001's
precondition looked at a fixture that had broken exactly as it was built to
break and called it ungenuine. Measured both ways on identical source: with
`CARGO_TERM_COLOR=never` the pattern matches and cargo exits 101; with `always`
the pattern does not match and cargo still exits 101.

**What changed, and why it is not a weakening.** The library assumed an
uncoloured transcript. Rather than relax the patterns to tolerate escape
sequences -- which would have widened what counts as an error line -- the
assumption is now made true: `Remove-AnsiSequences` strips CSI and two-character
escape sequences, and `Get-SuiteState` applies it to its input before matching
anything. That is the one place a suite's outcome is decided, so there is no
second path left uncovered. Blocked, Failed, NotExecuted and Unreadable remain
exactly as distinct as before; no pattern, threshold or precedence rule was
altered; neither failing test was deleted or marked ignored. The suite reports
20 passed / 0 failed under **both** `CARGO_TERM_COLOR=always` and `=never`.

**A trap worth recording.** The first attempt wrote the escape as `` `e ``,
which Windows PowerShell 5.1 does not interpret as an escape at all -- it yields
the literal letter "e". The function stripped nothing, and the suite still
reported 18/2. It now uses `[char]27`.

---

## 5. `harness/tests/suite-state.tests.ps1` — the fixture asserts its own precondition

* origin  `7045e6863a4ab8570cba85c3d2502bd76ad4482a782778275dc757a045527e8c`
* now     `f8e44ada3d791dc628c3333827d2bbb805a0f119a2cf362b4ae3638d8dc91967`
* commit  cycle 28, "Fix the four defects the first CI run found"

**Why.** The same run, the same cause. SS001 builds a real broken crate, runs
cargo against it and then checks that the transcript it captured actually
contains a compiler error before relying on it. Under colour that check read the
raw bytes and saw no `error[` at a line start. The fixture now passes its
captured text through the same `Remove-AnsiSequences` the library uses, so the
precondition tests what it means to test. The library is dot-sourced above the
fixture, so the helper is in scope. No assertion was relaxed and no test was
removed.