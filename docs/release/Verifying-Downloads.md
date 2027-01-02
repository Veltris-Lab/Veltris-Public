# Verifying a Veltris download

Every release archive is published with a `.sha256` file, and every unpacked
bundle contains `SHA256SUMS.txt` listing a SHA-256 checksum for each file in it.
Checking them proves the files are byte-for-byte what was published — not that
the publisher is who they claim to be (see *What this does not prove*).

## 1. Check the archive

**Windows (PowerShell):**

```powershell
(Get-FileHash .\veltris-testnet-windows-x86_64.zip -Algorithm SHA256).Hash.ToLower()
Get-Content .\veltris-testnet-windows-x86_64.zip.sha256
```

The 64-character value printed by the first command must equal the first word of
the second. `certutil -hashfile veltris-testnet-windows-x86_64.zip SHA256` gives
the same value if you prefer `cmd.exe`.

**Linux:**

```bash
sha256sum -c veltris-testnet-linux-x86_64.tar.gz.sha256
```

It must print `OK`.

**Check it against `SHA256SUMS.txt`, not only the `.sha256` file.** Both carry the
same checksum for the archive, but `SHA256SUMS.txt` is the file a signature
covers (step 2), so it is the one whose checksum can be traced to the publisher.
A `.sha256` beside a download can be replaced by whoever replaced the download.

```bash
# Linux, next to the archive
sha256sum -c SHA256SUMS.txt
```

```powershell
# Windows, next to the archive
Get-Content SHA256SUMS.txt | ForEach-Object {
    $hash, $name = $_ -split '\s+', 2
    $name = $name.Trim().TrimStart('*')
    $have = (Get-FileHash -LiteralPath $name -Algorithm SHA256).Hash.ToLower()
    if ($have -eq $hash) { "OK       $name" } else { "MISMATCH $name" }
}
```

It must print `OK` for **every** line and `MISMATCH` for none.

> **The earlier version of this snippet was wrong, and wrong in the worst way.**
> It read `$want, $file = (Get-Content SHA256SUMS.txt) -split '\s+', 2`, which
> assumed the manifest had exactly one line. From 2027-01-02 it has two — the
> archive and the `UNSIGNED` notice — so `-split` flattened both lines into one
> array, `$file` became three elements, `Get-FileHash` threw on the element that
> was a hash rather than a filename, **and the comparison still printed `OK`**. A
> verification step that shows a red error and the word OK is worse than one that
> simply fails. Measured and replaced 2027-01-02.
>
> Two details the replacement handles and the old one did not: the manifest may
> carry a `*` before the filename (`sha256sum`'s binary-mode marker, which the
> Windows manifest has and the Linux one does not — `sha256sum -c` ignores the
> difference, `Get-FileHash` does not), and `-LiteralPath` stops that `*` being
> read as a wildcard.

## 2. Check the signature on the manifest, if there is one

This is the only step that says anything about *who* published the archive, and
it is the reason step 1 checks `SHA256SUMS.txt` rather than the `.sha256` file
alone. Which case you are in is visible beside the manifest:

| beside `SHA256SUMS.txt` | what it means |
|---|---|
| `SHA256SUMS.txt.minisig` and no `UNSIGNED` | authenticated: run the command below |
| `SHA256SUMS.txt.UNSIGNED` | unsigned, and saying so in as many words |
| neither | **treat it as unsigned** |

```bash
minisign -V -P <the published public key> -m SHA256SUMS.txt
```

It must print `Signature and comment signature verified`. The public key is
given inline in the release notes, not downloaded beside the archive: a key
fetched from where the archive was fetched is no better than the archive.

The `UNSIGNED` notice is itself listed in `SHA256SUMS.txt`, so deleting it to
make a bundle look signed leaves the manifest failing its own check in step 1.

> **True from 2027-01-02 onward, and not before.** Measured in the shipped
> artifacts of run `53207730333`, the manifest beside each archive held exactly
> one line — the archive — on **both** platforms, so the notice next to it was
> covered by nothing and could be deleted without any check failing. Both
> packagers now add the notice's own digest and verify the manifest before the
> bundle is published. A bundle built before that date does not have this
> protection, whatever this page said at the time.

**Veltris releases are not yet signed with a production key.** Published bundles
carry the `UNSIGNED` notice today; see
[Release-Authentication.md](Release-Authentication.md). Until that changes, step
1 shows only that the files are what was published, and trust rests on the
repository itself.

## 3. Check the unpacked files

After unpacking, every file can be checked against `SHA256SUMS.txt`:

```bash
# Linux, inside the unpacked folder
sha256sum -c SHA256SUMS.txt
```

```powershell
# Windows, inside the unpacked folder
Get-Content SHA256SUMS.txt | ForEach-Object {
    $hash, $file = $_ -split '\s+', 2
    if ((Get-FileHash $file -Algorithm SHA256).Hash.ToLower() -ne $hash) { "MISMATCH $file" }
}
```

Linux must print `OK` for every line; the Windows command prints nothing when
everything matches.

**This step cannot detect a file that was added.** Both commands walk the
manifest, so they check every file the manifest names and say nothing about a
file it does not. That is why step 1 matters: the archive's own checksum covers
everything inside it, so an added file changes the archive and is caught there.
Check the archive, not only the unpacked files.

## 4. Check the version

```bash
./veltris-node version
```

prints the version, the network it joins by default, and that network's genesis
hash. These must match the release notes.

## What this does not prove

- **Who published it, when the bundle is unsigned.** A checksum published next
  to the file only shows the file was not damaged or swapped *after*
  publication. Whoever can replace the download can replace the checksum file
  next to it. Step 2 is what closes that gap, and it can only close it for a
  bundle that carries a signature — which published releases do not yet. Until
  they do, trust rests on the repository itself. See
  [Release-Authentication.md](Release-Authentication.md).
- **That the binary matches the source.** For that, build it yourself: the
  builds are reproducible, so `scripts/build-release.ps1` or
  `scripts/build-release.sh` on the same commit and toolchain produces the same
  SHA-256 as the published binaries. See
  [Reproducible-Builds.md](Reproducible-Builds.md).
