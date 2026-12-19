# Rescanning what the defective screens approved — a read-only plan

**Status: PLANNED, NOT EXECUTED.** Nothing here has been run. Nothing here
alters, deletes or reclassifies a historical artifact.

On 2026-12-16 two privacy screens were corrected
([`Reproducible-Builds.md`](Reproducible-Builds.md) §3.2,
[`audit-candidate/03-Known-Issues-Register.md`](audit-candidate/03-Known-Issues-Register.md)
§2a and §2b). Every artifact either screen approved before that date was
approved by a tool with two proven blind spots. This plan says exactly which
artifacts those are, what to run over them, and what to do with whatever it
finds.

---

## 1. What the old screens could not see

| gap | effect |
|---|---|
| **escaped separators** | A Windows host path written `C:\\Users\\…` in a JSON or JavaScript string literal, or `C:\/Users\/…`, matched nothing. Only the single-backslash and forward-slash spellings were caught |
| **POSIX-only needles** | The `home`, `checkout`, `cargo-home` and `rustup-home` needles were built from `$HOME` and `pwd` alone, which under MSYS are POSIX spellings. They matched a POSIX-spelled path fine, and could not match the Windows spelling of the same directory at all -- which is the spelling almost everything on this host actually uses |
| **base-name attribution** | `public-snapshot.sh` resolved a finding back to a file with `find -name`, so a finding in one `transport.rs` was reported against every file of that name |
| **no exception path** | The private-key screen had none, so a tree containing the detector's own test vector could not be approved however it was reviewed |

The first two are what a rescan can find. The third changes only reporting. The
fourth produced false failures, not false passes, so it cannot have hidden
anything.

## 2. Exactly which artifacts were screened, and by what

Only three producers in the tree invoke either screen. Nothing else was ever
screened at all, which §4 is about.

| producer | what it screened | artifacts on this host |
|---|---|---|
| `scripts/build-release.sh` / `.ps1` | the compiled binaries and `SHA256SUMS.txt` | 9 artifact sets under `dist/`, `dist-beta/`, `dist-testnet/`, plus the signed release preserved in the launch backup |
| `scripts/package-testnet.sh` | every file of the bundle, the generated template and manifest, and then the decompressed archive | the testnet bundles under `dist/veltris-testnet-0.1.37*` and `dist-testnet/0.1.37` |
| `scripts/public-snapshot.sh` | every exported file | 3 snapshots, all built on 2026-12-16: the frozen audit candidate, its superseded predecessor, and one superseded sanitized build |

**The snapshots are a small problem and the binaries are the interesting one.**
All three snapshots are from the day the gap was found, and the frozen
candidate's disposition is already known file by file (register §2c). The
release binaries are the ones that were approved months ago, by a screen whose
`cargo-home`, `rustup-home`, `home` and `checkout` needles could not see a Windows-spelled path.

## 3. The procedure

Read-only throughout. No artifact is modified, moved or renamed; every
observation goes to a separate evidence directory.

```
# 1. Record what exists, before touching anything.
find <artifact-root> -type f -print0 | sort -z | xargs -0 sha256sum >BEFORE.sha256

# 2. Rescan with the corrected screens, from a copy of the scripts at a
#    named commit, not from a working tree.
git -C <checkout> archive <commit> scripts | tar -x -C <tools>
bash <tools>/scripts/check-artifact-privacy.sh \
     --exceptions <tools>/scripts/privacy-exceptions.tsv \
     --relative-to <artifact-root> <every file>      >privacy.txt
bash <tools>/scripts/check-private-keys.sh \
     --exceptions <tools>/scripts/privacy-exceptions.tsv \
     --relative-to <artifact-root> <every file>      >keys.txt

# 3. Prove the rescan changed nothing.
find <artifact-root> -type f -print0 | sort -z | xargs -0 sha256sum >AFTER.sha256
cmp BEFORE.sha256 AFTER.sha256
```

Step 3 is not ceremony. A screen that reads a file cannot change it, but a
rescan over a *frozen* package is exactly the kind of operation that must be
able to prove it was read-only, and `cmp` is cheaper than the argument.

**Order, cheapest first:** the three snapshots (minutes, and two are already
superseded), then the testnet bundles, then the release binaries. Run the
binaries last because a finding there is the one that matters and should not be
reached with a tired checklist.

**One thing to decide before starting on the binaries.** A compiled artifact
embeds paths that no sanitizer can rewrite without invalidating its signature
and its reproducibility. If the rescan finds a host path inside a *signed*
binary, the options are to republish from a remapped build, to document it, or
to withdraw the artifact — and that is a decision for the operator, not a step
in a script. Do not begin the binary pass without an answer in hand.

## 4. The larger finding this plan surfaces

**Every frozen review package from cycles 10 through 27 was never screened by
either tool.** The freezer does not invoke them. Those packages — the Codex
handoffs, the evidence sets, the cycle ZIPs under the launch backup — were
approved against manifests and digests, which prove integrity and say nothing
about disclosure.

So the honest statement is not "old snapshots were approved by a defective
screen". It is:

* **three snapshots** were approved by a defective screen, all on one day;
* **nine release artifact sets and the testnet bundles** were approved by a
  screen four of whose categories could not see a Windows-spelled path;
* **everything else that was ever frozen was never screened at all.**

The third line is the largest of the three and was not visible until the screens
were corrected and their call sites counted.

## 5. What to do with a finding

* Record it in a new section of the register, with the artifact, the file, the
  line, the category and the date the artifact was approved.
* **Do not** edit the historical artifact. Do not re-freeze it, do not re-hash
  it, do not change its manifest.
* **Do not** reclassify an artifact as "sanitized" or "clean" retroactively.
* If an artifact must be withdrawn or replaced, that is a new artifact with a
  new identity, and the old one stays exactly where it is, with the finding
  recorded against it.

## 6. Related

* [`Reproducible-Builds.md`](Reproducible-Builds.md) §3.2 — the screens, their separator spellings, their exceptions and their controls
* [`audit-candidate/03-Known-Issues-Register.md`](audit-candidate/03-Known-Issues-Register.md) §2a, §2b, §2c
* [`audit-candidate/08-Sanitization-Ledger.md`](audit-candidate/08-Sanitization-Ledger.md)
