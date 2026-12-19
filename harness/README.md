# The Windows regression harness

PowerShell and Node suites that exercise the built `veltris-node.exe` and the
launcher as a user meets them: process lifecycle, wallet encryption and backup,
Tor safety, distribution packaging, build provenance. They are **acceptance**
tests. The Rust unit and integration tests live in the repository's own
`tests/` and are run by `cargo test`; nothing here is run by cargo.

Imported 2026-12-14 under the Cycle 28 operator decision, from the frozen
review snapshot `codex-rereview-2026-12-11-CYCLE27`. Every file came across
byte-for-byte; `MANIFEST.sha256` records the digest each one had in that
snapshot, and `sha256sum -c harness/MANIFEST.sha256`, run from the repository
root, re-checks all 40.

## Layout

```
harness/
  Invoke-VeltrisRegression.ps1           the full acceptance run
  Invoke-VeltrisBootstrapDiagnostic.ps1  bootstrap node reachability
  Invoke-VeltrisMiningAcceptance.ps1     mining acceptance
  Invoke-VeltrisTorSafetyCheck.ps1       Tor-only egress
  Invoke-VeltrisWalletMigration.ps1      wallet format migration
  VeltrisArgv.ps1                        Win32 command-line encoder
  VeltrisSuiteState.ps1                  suite-outcome classification
  VeltrisNodeToml.ps1                    node.toml read/write
  tests/                                 22 .ps1 and 10 .mjs suites
  MANIFEST.sha256                        origin digests, all 40 files
```

Two layout facts are load-bearing and were both established by running the
harness rather than by reading it:

* **The suites are in `tests/`, not `suites/`.** All eight Node suites compute
  `const ROOT = dirname(HERE)`, and the runner addresses them as
  `tests/<name>.mjs`. Under a `suites/` directory every one of them resolves
  its root one level wrong. The files are unmodified; the directory name is
  what had to match them.
* **The three `Veltris*.ps1` libraries sit beside the runners, not in a
  subdirectory,** because `Invoke-VeltrisRegression.ps1` resolves them as
  `Join-Path $Root 'VeltrisArgv.ps1'` and dot-sources them at startup. Without
  them the runner cannot begin. They were missing from the import proposal's
  inventory; `VeltrisSuiteState.ps1` in particular is the file that implements
  the fail-closed outcome classification, so the import would have left behind
  the one protection the decision names last.

## Running it

```powershell
pwsh -File harness\Invoke-VeltrisRegression.ps1
```

Requires `cargo`, and `node`/`npm` for the ten `.mjs` suites — a dependency of
this directory only; nothing under `src/` or the repository's `tests/` needs
them. Windows only: the suites drive Windows process, ACL and path behaviour
directly. On a non-Windows runner they must be reported as **skipped**, never
as passed, and `.github/workflows/ci.yml` says so in as many words.

## What runs against this repository alone, and what does not

Measured on the reconciled tree, not assumed:

| suites | state here | why |
|---|---|---|
| `suite-state`, `argument-encoding` | **run and pass** (20 and 118 assertions) | they test harness infrastructure, which is now all in the tree |
| `node-lifecycle`, `node-lock-race`, `feature-matrix`, `wallet-backup`, `wallet-encryption`, `wallet-migration`, `wallet-toctou`, `launcher-wallet-policy` | **runnable** — they build the node from this tree | pass `-SnapshotDir` pointing at the repository root |
| the 10 `.mjs` suites | **blocked** | they build `rpcserve`, `econminer` or `mainnetgenesis` from `rust-oracle`, a separate deliverable that is deliberately not imported |
| `distribution`, `menu-e2e`, `package-identity`, `security-blockers`, `verify-codec`, `chainview`, `txview` | **blocked** | they need `launcher.ps1`, `Verify-VeltrisPackage.ps1` or the launcher libraries — the system under test, each its own decision |

Every blocked suite **fails closed**: it emits a `*000 the suite could not run`
assertion naming the missing prerequisite. It does not skip and it does not
pass. That was verified by running each one here. One caveat worth stating: a
blocked `.mjs` suite still exits **0** while reporting `failed: 1`, so a caller
that reads the exit code alone would misread it as a pass. The runner does not
— it parses the counts out of stdout through `VeltrisSuiteState.ps1`. Anything
else that invokes these suites must do the same.

So importing the harness does **not** make a full acceptance run reproducible
from this repository. It makes the harness source reviewable and version-
controlled, which is what the four blocked blockers needed, and it makes two
suites plus the eight node-dependent ones genuinely runnable here.

## What a result here does and does not mean

* **A green run is not a release.** It has never authorized publishing
  anything, and it does not now.
* **It establishes nothing about a past run.** The results under `evidence/` in
  the review snapshots were produced by these files on one machine. Importing
  the files does not re-derive those results, and the results are not here.
* **It is not independent verification.** Several VMs on one computer are not
  several operators (M-22).
* **The harness itself needs review like any other source.** Cycle 19 voided a
  whole 43-suite run through a `CARGO_TARGET_DIR` leak in this code, and
  Cycle 16 found a defect in verification code that had been passing while
  wrong. A defect here produces false assurance rather than a failure, which
  is the worse direction.

## The four protections that must not be weakened

Named because the import decision names them, and because each exists in
response to a reproduced defect rather than in anticipation of one.

| protection | where | what it caught |
|---|---|---|
| current-build identity | `tests/build-identity.mjs` `buildWithIdentity` | a failing `cargo build` leaving a STALE executable at the path, with an unmoved mtime, so the run tested the previous binary |
| executable authentication | `validateBuildPointer`, `recheckArtefact` | a pointer trusted for its recorded digest instead of re-reading the file |
| stale-pointer protection | `publishBuildPointer` / `invalidateBuildPointer`, run identity | a retained pointer from an earlier run passing a later one |
| fail-closed classification | `VeltrisSuiteState.ps1`, `Get-SuiteState` | a suite that ran zero assertions, or was blocked, counted as passed. "Zero assertions is zero evidence" |

`tests/build-identity.mjs` carries a `pointerMutations` table: seven switches
that each restore one historical fail-open consumer. `tests/build-identity.test.mjs`
arms them one at a time and asserts the check then FAILS. They are the negative
controls — a protection whose removal changes nothing was never load-bearing.
They are off in every normal run, and `tests/harness_guard.rs` in the
repository asserts that none is committed armed, that none stays armed across
an assertion, and that the table has not been deleted.

## Known defects, all open, none patched

Running the harness against this tree found drift in the harness, not in the
client. **None of it has been corrected here**: the import decision says not to
modify security assertions to make the imported harness pass, and a failing
assertion that names a real behaviour change is worth more as a finding than as
a green line.

### `node-lifecycle.tests.ps1`: 105 passed, 8 failed, 0 blocked

Run with `-SnapshotDir` pointing at this repository. It built `veltris-node`
from this tree, mined 101 blocks on a private offline network, checked
issuance and coinbase maturity, relayed a real signed 1 VLTR payment between
two nodes, confirmed it, and verified that a payment mints nothing — all
passing. The eight failures are three causes:

**Three are the test setup, not a defect.** NL004, NL005 and NL901 assert that
the directory given as `-SnapshotDir` is byte-unchanged afterwards. That holds
for a read-only review snapshot, which is what the parameter means. It cannot
hold for a live working tree, because `cargo` writes `target/` there. Point it
at a snapshot and these three pass.

**Three are the read-only `status` guard, which the harness predates.** NL722,
NL725 and NL802 read `height` or `tip` out of `veltris-node status` on a
freshly initialised or restored directory. Since Cycle 10/13 a read-only
`status` refuses to create a missing chain, so it exits with an error and the
field the suite parses is not there. The client is right and the probe is
obsolete: these three need to establish chain state some other way.

**Two are the plaintext-backup acknowledgement, added this cycle.** NL804 and
NL805 expect `wallet encrypt` to be refused for "needs a passphrase source /
none on Windows" and to say "Nothing was changed". The build refuses it
earlier, for the missing `--acknowledge-plaintext-backup`, and leads with the
plaintext-backup risk instead. The protection got stronger and the expected
text went stale — the same drift the repository's own wallet tests carried, and
the reason those were rewritten to check the protection rather than its wording.

### `build-provenance.test.mjs`

Names two absolute rebuild paths under one machine's `%TEMP%`. Absent, the
suite FAILS rather than skipping, which is the right direction — but it fails
for a reason that is not a defect in Veltris, on every machine but one.
Imported unmodified so its digest matches the snapshot.
