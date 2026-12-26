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

## 2. Check the unpacked files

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

## 3. Check the version

```bash
./veltris-node version
```

prints the version, the network it joins by default, and that network's genesis
hash. These must match the release notes.

## What this does not prove

- **Who published it.** A checksum published next to the file only shows the
  file was not damaged or swapped *after* publication. Whoever can replace the
  download can replace the checksum file next to it. Releases are not yet
  cryptographically signed; until they are, trust rests on the repository itself.
  Signing is tracked in `docs/release/Release-Authentication.md` in the
  repository.

  **How to tell which you have.** An unsigned bundle carries
  `SHA256SUMS.txt.UNSIGNED` beside the manifest, saying so in as many words. An
  authenticated one carries `SHA256SUMS.txt.minisig` and no `UNSIGNED` file, and
  is verified with the published key given inline:

  ```
  minisign -V -P <the published public key> -m SHA256SUMS.txt
  ```

  If a bundle has neither file, treat it as unsigned: the notice is listed in
  `SHA256SUMS.txt` itself, so removing it leaves the manifest failing its own
  check.
- **That the binary matches the source.** For that, build it yourself: the
  builds are reproducible, so `scripts/build-release.ps1` or
  `scripts/build-release.sh` on the same commit and toolchain produces the same
  SHA-256 as the published binaries. See
  [Reproducible-Builds.md](Reproducible-Builds.md).
