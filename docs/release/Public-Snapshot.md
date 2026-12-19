# Public source snapshot

**Phase 127, publication preparation.** How the public repository is created
from the private development repository without publishing the private history,
and how to check what is about to be published.

**Status: prepared, not executed.** No public repository exists. Nothing in this
document has been run against a real public repository; the script has been run
only as a dry run into a scratch directory.

---

## 1. Why a snapshot, not a push

The private repository's history cannot be published as it is:

- **Commit and tag metadata carries personal identity.** Author, committer and
  tagger names and e-mail addresses are part of every commit and annotated tag,
  and cannot be removed without rewriting history.
- **Timestamps carry a UTC offset,** which narrows down where and when someone
  works.
- **Rewriting the private history is ruled out.** It is the project's archive.

So the public repository starts from a **snapshot**: the tracked files of one
approved commit, with no `.git` directory, committed afresh under the project's
pseudonymous identity. The private repository stays private and unchanged.

Three consequences follow, and each is handled below:

1. **Commit hashes cited in documents** (evidence records, phase reports) refer
   to the private history and will not resolve publicly. The documentation
   index says so; the hashes stay, because they are the private archive's index
   of evidence.
2. **Binaries and bundles built from the public repository differ from those
   built from the private commit.** The commit feeds the build
   ([Reproducible-Builds](Reproducible-Builds.md) §5), and a bundle's manifest
   and archive timestamps record it too. Public releases are built and packaged
   from a checkout of the public repository (§3 step 7).
3. **The public repository's own metadata must be pseudonymous from its first
   commit** — identity, e-mail and time zone (§3 step 6).

---

## 2. What is published

| | |
|---|---|
| **In** | every file tracked at the approved commit: source, `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `build.rs`, tests, fuzz corpus, scripts, `deploy/`, documentation, `LICENSE`, `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `.github/` |
| **Out, by construction** | `.git` and all history, tags and branches; anything untracked or ignored: `target/`, build artifacts, node data directories, wallets, keys, logs, local configuration, evidence directories |
| **Out, by decision** | whatever [`scripts/public-snapshot.exclude`](../../scripts/public-snapshot.exclude) lists: since 2026-10-05, seven private operational records (local validation runs, the first checklist run, prototype-era status reports, the closed private beta's readiness and tracking). References to them elsewhere are plain text marked as private development records; the release bundle refuses a link to any of them |
| **Changed** | the placeholder repository URL — `OWNER/REPO` after `https://github.com/` — becomes the real one (`--repo-url`), in the files that carry it |

**One placeholder, managed in one place.** The public repository's URL is not
known until it exists, and none is invented. Every file that must name it uses
exactly one token: `https://github.com/` followed by `OWNER/REPO` (written apart
here so that this page is not itself substituted). It appears in the
issue-template links, the service units' `Documentation=`, the changelog, a
legacy clone command, and the release packager, which rewrites links to
unbundled source files to that repository. `public-snapshot.sh --repo-url`
substitutes it everywhere in one step and fails the snapshot while any is left,
so a snapshot cannot be published half-substituted. Placeholders of the form
`<owner>/<repo>` below are
instructions for the reader, not text the substitution touches.

**Private history.** The snapshot has no history. Historical records cite
commits and tags (`aeb6204`, `v0.1.37-beta-rc1`, …) from the private
development history; [the README](../../README.md#documentation) and the
[documentation index](../README.md) say so, and nothing in the build or release
tooling needs them: builds identify their source by fingerprint
(`scripts/source-identity.sh`), and packaging, the deployment validator and the
privacy check run without git.

`git archive` is what makes the "by construction" row true: it reads the commit
object, not the working directory, so nothing lying around in the checkout can
be swept in.

---

## 3. Procedure

Numbered, and executable without another document. Steps 5, 6, 8 and 9 are the
project owner's; the others can be run by anyone with the private repository.

1. **Choose the commit.** An approved commit on the private `main`, with
   `scripts/verify-docs.sh` passing and the test suite green at that commit.
   Record its full hash as `C`.

2. **Prepare an identity file** outside every repository — for example
   `~/veltris-identity.txt`, mode `600`. One string per line: every name,
   handle, e-mail address, place or organisation that must never appear in the
   public tree. The scan already knows this machine's user, host and home
   directory and every author and committer in the private history; the file is
   for what it cannot know. Never commit it, and never paste it anywhere.

3. **Make the snapshot:**

   ```bash
   scripts/public-snapshot.sh --commit C --out ~/veltris-public-snapshot \
       --repo-url https://github.com/<owner>/<repo> \
       --identity-file ~/veltris-identity.txt
   ```

   The output directory must be outside the checkout and empty. The script
   writes `tree/` and `PUBLIC-SNAPSHOT-MANIFEST.txt`, and exits 0 only if every
   check passed. It takes about two minutes.

4. **Review the manifest.** Every line under `CHECKS` must read `PASS`. Read the
   `EXCLUDED`, `SUBSTITUTED` and `REVIEWED EXCEPTIONS` sections and the
   top-level listing. Any `FINDINGS` section is a stop: fix the cause in the
   private repository, commit, and start again from step 1 — never edit the
   snapshot tree by hand, because then it is no longer the approved commit.
   Keep the manifest privately; it names the private commit.

5. **Create the public repository** under the project's pseudonymous GitHub
   organisation, **empty** (no README, licence or `.gitignore` from GitHub). On
   the account that will push: *Settings → Emails → Keep my email addresses
   private* and *Block command line pushes that expose my email*. Note its
   `noreply` address.

6. **Make the first commit, pseudonymously and in UTC:**

   ```bash
   cd ~/veltris-public-snapshot/tree
   git init -b main
   git config user.name  "Veltris"
   git config user.email "<the noreply address from step 5>"
   git add -A
   TZ=UTC git commit -m "Veltris public source, version 0.1.37"
   git log --format=fuller
   ```

   The log must show only the project name, the `noreply` address, and `+0000`
   dates. Use `TZ=UTC` for every later public commit too. Do **not** reuse the
   private repository's configured e-mail address; the public identity is the
   `noreply` address.

7. **Build and check from the new repository,** not from the private one:

   ```bash
   ./scripts/build-release.sh --identity-file ~/veltris-identity.txt
   ./scripts/verify-docs.sh
   cargo test --locked
   ```

   `--identity-file` matters more here than anywhere else: in the new
   repository the only commit author is the pseudonym, so the privacy check no
   longer learns the private authors' names from `git log`.

8. **Push `main` only:**

   ```bash
   git remote add origin https://github.com/<owner>/<repo>.git
   git push origin main
   ```

   Never `--all`, `--tags` or `--mirror`, and never add the public repository as
   a remote of the private one — one mistaken push from there publishes the
   history this procedure exists to keep private.

9. **Open the reporting channel.** In the public repository's security
   settings, enable *Private vulnerability reporting* (GitHub's menu names
   change; the setting's name does not). From a second account,
   submit a test report and acknowledge it (Phase 127 M7.5, gate L-13). Then
   update the status table in `SECURITY.md` in the private repository, and
   carry it to the public one with the next snapshot or as a commit made under
   step 6's rules.

---

## 4. The human checklist

The manifest ends with the items no script can check:

| item | what it means |
|---|---|
| every CHECKS line is PASS | step 4 |
| the source commit is the approved one | compare with `C` from step 1 |
| top-level listing reviewed | nothing private-development-only, nothing unexpected |
| `SECURITY.md` status matches reality | before step 9 it must say "Now: private"; afterwards it must name the working channel |
| first public commit is pseudonymous, `+0000` | step 6 |
| no private tag, branch or remote pushed | step 8 |
| build and checks run from the new checkout | step 7 |

---

## 5. Later snapshots

Until development moves to the public repository, each further publication
repeats steps 1–4 for a new approved commit, then replaces the public
repository's files with the new tree in one commit made under step 6's rules:

```bash
git clone https://github.com/<owner>/<repo>.git veltris-public
rsync -a --delete --exclude .git ~/veltris-public-snapshot-2/tree/ veltris-public/
cd veltris-public
git add -A
TZ=UTC git commit -m "Veltris public source, version <version>"
```

Whether development later moves to the public repository, with the private one
kept as an archive, is the project owner's decision; nothing here assumes
either.

---

## 6. What this does not check

- **Meaning.** The scan finds strings it is told about; it cannot recognise a
  name, a place or a habit nobody listed. Step 2's file and step 4's reading
  are the defence.
- **Encoded content.** Text is searched byte for byte, and with NUL bytes
  removed for UTF-16. Compressed or encoded data (for example compressed PNG
  text chunks) is not decoded. The tracked images carried no text chunks when
  this was written.
- **The GitHub account and organisation** — profile, avatar, linked accounts,
  other repositories. Those are set by hand.
- **Network metadata.** Pushing reveals the pushing address to GitHub, not to
  the public.

---

## 7. Related

- [`scripts/public-snapshot.sh`](../../scripts/public-snapshot.sh) — the script
- [`scripts/public-snapshot.exclude`](../../scripts/public-snapshot.exclude),
  [`scripts/public-snapshot.reviewed`](../../scripts/public-snapshot.reviewed) —
  its two policy files, read from the commit being snapshotted
- [Reproducible-Builds.md](Reproducible-Builds.md) §3.2 — the privacy check it
  reuses
- [../../SECURITY.md](../../SECURITY.md) — the reporting channel step 9 opens
- [Phase-127-Plan.md](Phase-127-Plan.md) — M7, gate L-13, external resources 5
  and 6
