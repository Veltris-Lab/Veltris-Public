# Proposal: bring the Windows regression harness into the repository

> **Superseded 2026-12-14. This proposal was approved with restrictions and
> executed; the import is commits `fc98c15` and `277591e`.** Read
> `harness/README.md` for what is actually in the tree. Three of this
> document's claims did not survive execution:
>
> * the host-path row in §2 reports **0 files**; with the escaping corrected it
>   is **one**, `build-provenance.test.mjs`, which hardcodes two `%TEMP%` paths;
> * §3's first control proposes extending `scripts/check-artifact-privacy.ps1`,
>   which reads **binary artefacts** with `ReadAllBytes` and is the wrong shape
>   for scanning source. §3's second control, a Rust guard test, is what was
>   built;
> * the inventory in §1 is incomplete by three libraries the runner dot-sources
>   and cannot start without, one of them the fail-closed classification itself.
>
> The proposed `harness/suites/` layout was also wrong: the Node suites resolve
> `dirname(HERE)` as their root, so the directory is `harness/tests/`.

**Status: a proposal. Nothing is imported by this document, and no release is
published or implied by it.** Written 2026-12-12 under the Cycle 28 operator
decision.

---

## 0. Why this is blocking something

Four of the authorized Cycle 28 blockers cannot be closed on
`release-candidate/cycle28` at all, because the code they concern is not in the
repository:

* build provenance and stale-executable protection — the `nlb-current.json`
  pointer defect lives in `node-lifecycle.tests.ps1`;
* the regression runner's own correctness — `Invoke-VeltrisRegression.ps1`;
* Windows wallet, Tor-safety and distribution acceptance — `wallet-*.tests.ps1`,
  `tor-safety.tests.ps1`, `distribution.tests.ps1`;
* anything that would make a Windows acceptance run reproducible by someone
  other than the person holding this laptop.

Git tracks 27 `.ps1` files. None of them is any of the above. So every Windows
acceptance claim this project has made rests on files that exist only inside
review snapshots under `veltris-launch-backup`, which are read-only by design
and are not what a release is built from. That is the gap, and it is a
provenance gap rather than a convenience one.

---

## 1. What to import

From `codex-rereview-2026-12-11-CYCLE27`:

| source | contents | size |
|---|---|---|
| `tests/` | 22 `.ps1` suites, 10 `.mjs` suites | 1.1 MB, 32 files |
| `Invoke-VeltrisRegression.ps1` | the runner, 1,402 lines | |
| `Invoke-VeltrisBootstrapDiagnostic.ps1`, `Invoke-VeltrisMiningAcceptance.ps1`, `Invoke-VeltrisTorSafetyCheck.ps1`, `Invoke-VeltrisWalletMigration.ps1` | the four task-specific runners | |

**Destination: a new top-level `harness/`,** not the existing `tests/`. Cargo
treats every `tests/*.rs` as its own integration target and ignores other
extensions, so `.ps1` there would be harmless but misleading: `tests/` would
then hold two unrelated suites run by two different tools. Proposed layout:

```
harness/
  Invoke-VeltrisRegression.ps1
  Invoke-Veltris{BootstrapDiagnostic,MiningAcceptance,TorSafetyCheck,WalletMigration}.ps1
  suites/            the 22 .ps1 and 10 .mjs suites
  README.md          what each runner needs and what it does NOT establish
```

### What NOT to import, explicitly

| left out | why | scale |
|---|---|---|
| `evidence/` | run output, not source. It is the record of past runs and belongs in the snapshots that already hold it | 2,584 files |
| `client-source-candidate/` | the Rust source, already reconciled into `src/` as of `dd2d0d8`. Importing it again would create a second copy of the thing the repository is | 185 `.rs` |
| `vendor/snapshot-package-v6.3/` | an upstream import, and the source of a past provenance error (see the signed-binary correction) | |
| `rust-oracle/`, `integrated-candidate/`, `snap-candidate/`, `launcher-candidate/`, `tw-veltris/` | separate deliverables with their own review history. Each is its own decision, not a side effect of this one | |
| anything under `veltris-launch-backup/` outside the two rows above | the frozen snapshots must stay frozen | |

---

## 2. The import is clean, and that was checked rather than assumed

Measured across the 32 harness files before proposing anything:

| check | result |
|---|---|
| private key material (`BEGIN ... PRIVATE KEY`) | **0 files** |
| hardcoded passphrases (`passphrase = "..."`) | **0 files** |
| host-specific absolute paths (an absolute home directory) | **0 files** |
| references to `veltris-launch-backup` | **0 files** |
| absolute paths in `Invoke-VeltrisRegression.ps1` | **0** — it is parameterized on `$Root = $PSScriptRoot` |
| `.onion` addresses | **1 distinct, and it is a synthetic fixture** whose own text contains `example`. No live service identity |
| the public-testnet genesis hash `005f52bb…` | 4 files. **Public**: it was published in the 2026-11-04 reveal, so it is a fixture value, not a secret |

So the harness is already portable and already free of the three things the
decision warns about. This is the argument for importing it as-is rather than
rewriting it.

---

## 3. What keeps it clean afterwards

A one-time check is not a control. Two cheap ones, both reusing what exists:

1. **`scripts/check-artifact-privacy.ps1` / `.sh` already exist** and already
   exist to answer this class of question. Extend their scope to `harness/`.
   This is the smaller change and it puts the check where the project already
   looks for it.
2. **A test, so it runs without anybody remembering to.** The same shape as
   `tests/release_excludes_experimental.rs`: assert that no file under
   `harness/` contains key material, a passphrase assignment, an absolute
   `C:\Users` path, or a `.onion` address that is not the `example` fixture —
   each assertion carrying a negative control proving the detector fires.

---

## 4. What importing does NOT establish

Stated because the decision asks for it, and because this project has twice
recorded a green harness as evidence of something it did not test:

* **It does not make any past acceptance run reproducible.** The runs under
  `evidence/` were produced by these files on this host; importing the files
  does not re-establish their results, and the results are not being imported.
* **It does not satisfy M-22.** Multiple VMs on this one computer are not
  independent operators, and nothing here changes that.
* **It does not close the stale-executable defect.** It makes that defect
  *addressable on the branch*, which is the point; the fix is separate work.
* **It does not make the harness correct.** Cycle 19 voided a whole 43-suite
  run through a `CARGO_TARGET_DIR` leak in this harness, and Cycle 16 found a
  defect in verification code that had been passing while wrong. The harness
  needs the same review as any other source once it is in the tree — arguably
  more, because a defect in it produces false assurance rather than a failure.
* **It does not authorize a release.** The harness existing outside Git is not
  a reason to publish anything, and neither is its being inside Git.

---

## 5. Prerequisites and open questions for the operator

* The harness needs `cargo`, `node` and `npm` (11, 8 and 1 invocations
  respectively in the runner). `node`/`npm` are a new repository-level
  dependency for the Rust project and would need declaring.
* Windows-only. On Linux CI these suites would be skipped, which must be
  reported as skipped rather than passed — the same accounting problem as the
  `#![cfg(cuda)]` targets.
* **Licence and authorship headers** are not present in these files. Worth
  deciding before they become repository source.
* Whether the four task-specific runners come too, or only
  `Invoke-VeltrisRegression.ps1`. Recommendation: all five, because three of
  the blockers are in the task-specific ones.

---

## 6. Related

* `docs/release/Mainnet-Ceremony-Authorization-Boundary.md` — the other Cycle 28
  boundary document.
* `scripts/check-artifact-privacy.ps1` — the existing privacy check to extend.
* `tests/release_excludes_experimental.rs` — the shape the new guard would take.
