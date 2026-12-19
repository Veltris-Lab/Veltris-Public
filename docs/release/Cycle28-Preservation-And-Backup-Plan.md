# Cycle 28 — preservation and backup plan

Written 2026-12-17, after the sanitized audit package was accepted. It records
what has been preserved, what was verified rather than assumed, and the one
thing that is still missing — which only the owner can supply.

Nothing here pushes, publishes, signs or alters Git history.

---

## 1. What exists, and how each was verified

| object | where | verified by |
|---|---|---|
| **Git bundle**, all refs | `veltris-launch-backup/2026-12-17-cycle28-preservation/veltris-cycle28-2026-12-17.bundle` | restored into a bare clone; **every ref matches the live repository object-id for object-id**, **394 commits, all 27 refs**, 23 branches and 4 tags; commit identities and author dates preserved; `git bundle verify` reports a complete history |
| **Frozen audit candidate**, archived whole | same folder, `veltris-audit-candidate-frozen-219610b.zip` | extracted again; **all 2,143 files identical in content and path**; the source directory's content digest is unchanged by the archiving |
| **Sanitized audit package** | `2026-12-16-audit-sanitized/veltris-audit-sanitized-f85c92c.zip` | extracted again; all 1,055 files identical; `unzip -t` clean |
| **Manifest** | inside the package and beside it | SHA-256 recorded; all 1,054 packaged digests re-derived independently |
| **Sidecar** | `2026-12-16-audit-sanitized/AUDIT-SANITIZED.txt` | written only after the frozen candidate's content digest matched its pre-work baseline; the writer refuses to emit on a mismatch |
| **14 untracked approved files** | `…/2026-12-17-cycle28-preservation/untracked-approved/` | copied with a digest listing; a Git bundle cannot carry untracked files |
| **Three superseded builds** | `2026-12-16-audit-sanitized/snapshot-superseded-*/` | kept with their build logs, their failing verification evidence and a `WHY-SUPERSEDED.txt` each; content digests recorded |

Exact digests are in
`veltris-launch-backup/2026-12-17-cycle28-preservation/PRESERVATION-MANIFEST.txt`.

**A note on how the bundle was checked.** A bundle that `git bundle verify`
accepts has a complete history *for the refs it names*. That is not the same as
"nothing was lost", so the check performed here was a restore: clone from the
bundle, list every ref in both repositories, and compare. They matched exactly,
except that a bare clone does not recreate `refs/remotes/*` names — the three
remote tip objects were then confirmed present in the bundle individually. A
backup you have not restored from is a hypothesis.

---

## 2. What is still missing, and why it is the owner's action

**Every copy is on one physical disk on one machine.** The repository, the
frozen candidate, the sanitized package and the preservation set are all on
`C:`, which is **97% full with roughly 30 GB free**. There is no off-machine
copy and no second volume. Three folders on one disk are one copy.

This is the largest remaining risk to the completed work, and it is larger than
anything in the audit package: a disk failure loses 65 commits that exist
nowhere else.

It is not an action to automate, because **where an unpublished codebase goes is
a disclosure decision**. Uploading it to a cloud service publishes it to that
service. The options, in the order of least disclosure:

1. **Removable media, offline.** Two USB drives or an external disk, one kept
   elsewhere. Copy the four objects, then *verify by restoring* — clone from the
   bundle on the target medium and compare refs, extract one archive and compare
   digests. A copy that has not been read back is not a backup.
2. **A private, access-controlled repository**, pushed as a mirror, with the
   understanding that the hosting provider then holds the source. This is a
   publication decision even when the repository is private.
3. **Encrypted archive to cloud storage**, encrypted *before* it leaves the
   machine, with the passphrase held separately from the storage account.

**Do not** put the Git bundle anywhere an auditor or third party can read it:
it carries commit author email addresses. The two source packages do not.

### The encrypted off-machine procedure — verified on this host

**Removable media, encrypted file by file, no third-party service.** Chosen
because it discloses the source to nobody, needs no account, and was tested
end to end on this machine rather than written from memory.

`gpg` is already installed here — **GnuPG 2.5.24 (Gpg4win), on the PowerShell
`PATH`**. A 1 MB sample was encrypted with `--symmetric --cipher-algo AES256`,
deleted, decrypted and re-hashed: `AES256.CFB`, exit 0 both ways, **SHA-256
identical before and after**. A wrong passphrase fails with
`decryption failed: Bad session key`. The same was confirmed with Git Bash's
GnuPG 2.4.9.

**One passphrase, no keyring, no key to lose** — symmetric encryption is the
right shape here: there is no recipient, only a future self.

#### The checklist

- [ ] Attach removable media with **≥ 25 GB free**, NTFS or exFAT. The whole set
      is about 21 MB before encryption, so any drive will do; the margin is for
      future cycles.
- [ ] **Choose a passphrase and write it down on paper, away from the drive.**
      If it is lost the backup is lost, and no digest in this document helps.
      Never pass it on a command line — `gpg` prompts, and Gpg4win's pinentry
      opens a dialog.
- [ ] Encrypt each of these, one file at a time:
      `veltris-cycle28-2026-12-17.bundle`,
      `veltris-audit-candidate-frozen-219610b.zip`,
      `veltris-audit-sanitized-f85c92c.zip`.
- [ ] Copy the **plaintext** paperwork alongside, unencrypted, because it
      contains no source and is what you read to verify the rest:
      `PRESERVATION-MANIFEST.txt`, `AUDIT-SANITIZED.txt`,
      `PUBLIC-SNAPSHOT-MANIFEST.txt`, `09-Auditor-Handoff.md`, this plan, and
      the `untracked-approved/` folder with its `.sha256` listing.
- [ ] **Verify by restoring, on the medium, not on this machine.** Decrypt each
      `.gpg` to a scratch folder, re-compute its SHA-256, and compare against
      `PRESERVATION-MANIFEST.txt` — the plaintext digests there are the
      originals and must still match. Then `git clone` the decrypted bundle and
      confirm `release-candidate/cycle28` resolves to
      the commit that `PRESERVATION-MANIFEST.txt` records as its captured HEAD,
      with the tree digest recorded beside it. **The bundle is named by date,
      not by commit**, so it can be refreshed without renaming; the manifest is
      the record of which commit a given refresh captured.
- [ ] Delete the decrypted scratch copies from the medium.
- [ ] Store the drive in a different physical location. A second drive in the
      same drawer is one copy.
- [ ] Note the date. Repeat whenever a cycle is accepted.

**Encrypting does not change the hashes of record.** Every digest in
`PRESERVATION-MANIFEST.txt` is of the **plaintext** object; `.gpg` files have
their own digests and are not interchangeable with them. Verify by decrypting,
never by hashing the ciphertext.

**Not authorized, and not to be done without separate approval:** uploading the
bundle or any private source to cloud storage, a hosting provider, or any other
third-party service — even a private repository. The provider then holds the
source, and that is a disclosure decision.

---

## 3. What this plan deliberately does not do

* It does not push to any repository, public or private.
* It does not alter Git history, rewrite commits, or move tags.
* It does not delete or reclassify any superseded build or historical snapshot.
* It does not treat a second folder on the same disk as a backup.
