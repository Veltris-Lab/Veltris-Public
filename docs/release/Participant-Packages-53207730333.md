# The participant packages of run 53207730333 — preserved record

The two bundles themselves are GitHub Actions artifacts and **expire
2027-04-01**. The binaries are not committed here; what is preserved is
everything needed to identify them, plus the manifests they shipped, verbatim.

**These remain evaluation artifacts.** They are not an accepted public release
and must not be published as one.

---

## Identity

| | Linux | Windows |
|---|---|---|
| bundle | `veltris-testnet-0.1.37-linux-x86_64.tar.gz` | `veltris-testnet-windows-x86_64.zip` |
| size | 5,431,893 bytes | 4,396,209 bytes |
| sha256 | `4c2ea937b79e0a8da06a52ffce30784db2731d8a8515a31063acb99f37603e8f` | `90599a9dc8c8a4e52ca12294f74424fbd8411930c3a81deb6ad601714735ff45` |
| files in the bundle | 51 | 58 |
| executables | 4 | 4 |
| shipped documents | 20 | 20 |
| authentication | `SHA256SUMS.txt.UNSIGNED` | `SHA256SUMS.txt.UNSIGNED` |

**Source commit: `b63f143`**, on branch `correction/sd644-own-cost-2026-12-31`.
Workflow `testnet release bundles`, run `53207730333`, both platform jobs green.

**A correction to figures recorded earlier.** An earlier note carried
`70da96cc…` / 5,429,515 bytes for Linux and `72ff7748…` / 4,384,502 bytes for
Windows. Those are the digests and sizes of the **GitHub artifact containers**,
not of the release bundles inside them. The bundle digests are the ones in the
table, and they are what a downloader hashes. Publishing the container digest in
a release note would have produced a mismatch on every correct download — which,
as [Release-Authentication.md](Release-Authentication.md) §7 puts it, looks like
tampering.

Each bundle digest was recomputed on 2027-01-02 and equals the value in the
bundle's own `SHA256SUMS.txt`, byte for byte.

## Installation evidence

Both archives were unpacked and **every file checked against the bundle's own
manifest**:

| | files checked | mismatches | missing |
|---|---|---|---|
| Linux | 51 | 0 | 0 |
| Windows | 58 | 0 | 0 |

Both ship all four executables — `veltris`, `veltris-node`, `veltris-faucet`,
`veltris-ops`. The Windows bundle shipping only three, recorded earlier in this
project as a defect, **is fixed in this run**, confirmed by listing the files
rather than by assuming the fix held.

The manifests are preserved verbatim:

- [`evidence/participant-packages-53207730333/BUNDLE-MANIFEST-linux-x86_64.txt`](evidence/participant-packages-53207730333/BUNDLE-MANIFEST-linux-x86_64.txt)
- [`evidence/participant-packages-53207730333/BUNDLE-MANIFEST-windows-x86_64.txt`](evidence/participant-packages-53207730333/BUNDLE-MANIFEST-windows-x86_64.txt)
- the two `UNSIGNED-NOTICE-*.txt` beside them

## Two defects this preservation found

Neither was visible from the job logs. Both were found by hashing the bytes.

### 1. The Windows manifest had one CRLF line out of fifty-eight

`BUNDLE-MANIFEST-windows-x86_64.txt` as shipped contains exactly **one**
carriage return, on its **last** line — the entry for
`SHA256SUMS.txt.UNSIGNED`. The other fifty-seven lines end LF.

`scripts/package-testnet.ps1` writes the manifest body through
`[IO.File]::WriteAllText` with explicit LFs, then appended this one line with
`Add-Content`, which on Windows PowerShell 5.1 writes the **platform** newline.

Consequence: `sha256sum -c SHA256SUMS.txt` on Linux, WSL or Git Bash — the
command [Verifying-Downloads.md](Verifying-Downloads.md) tells a participant to
run — parses the filename as `SHA256SUMS.txt.UNSIGNED\r`, finds no such file,
and reports a **FAILED** check on a bundle that is completely intact.

It is the worst line in the file for this to happen on, because the protection in
§2 of that document rests on exactly this entry.

**Fixed** in `package-testnet.ps1`: the line is now appended with
`AppendAllText` and an explicit LF.

**Verified by rebuilding the bundle**, 2027-01-02, not by reading the change:

| | shipped | after the fix |
|---|---|---|
| manifest size | 5,738 bytes | **5,737** — exactly the one CR gone |
| carriage returns | **1** | **0** |
| lines | 58 | 58 |
| last entry | `59c13b3d…  SHA256SUMS.txt.UNSIGNED` | the same digest |
| `sha256sum -c --quiet` under bash | would fail that line | **exit 0, every line** |

The UNSIGNED entry's digest is unchanged, which is the point: the only thing that
differed was how the line ended.

### 2. The manifest beside each archive covered its own UNSIGNED notice on neither platform

The published claim is: *"The `UNSIGNED` notice is itself listed in
`SHA256SUMS.txt`, so deleting it to make a bundle look signed leaves the manifest
failing its own check."*

Measured: the outer `SHA256SUMS.txt` is **109 bytes on Linux and 101 on
Windows** — one line each, covering only the archive. The notice beside it was
covered by nothing. Delete it and every check a downloader was told to run still
passes.

**Fixed** in `scripts/package-testnet.sh` and in the Windows packaging step of
`.github/workflows/testnet-release.yml`: each now appends the notice's digest and
then verifies the manifest before publishing. On the Linux side the append is
conditional on nothing being signed, because `sign-release.sh` removes the notice
on success — a manifest that listed it would name a deleted file and fail its own
check on a **signed** release, turning a fix for unsigned bundles into a defect in
signed ones.

[Verifying-Downloads.md](Verifying-Downloads.md) now records that the protection
is true from 2027-01-02 onward and was not true before, rather than leaving a
claim a reader could check and find false.

**How far this one is verified, stated exactly.** The Windows half runs in this
repository's own workflow step and was checked with `bash -n` on the step body
and `js-yaml` on the file; the Linux half was checked with `bash -n` on
`package-testnet.sh`. **Neither has been executed yet** — they need a packaging
run, and the next hosted `testnet release bundles` run is what exercises them.
Until that run, defect 2 is **fixed in source and not yet demonstrated**, and it
should not be reported otherwise. Defect 1, by contrast, was rebuilt and measured
above.

## One asymmetry left open, deliberately

The Windows bundle carries `SHA256SUMS.txt.UNSIGNED` **inside** it; the Linux
bundle does not. So a participant who unpacks the Linux archive and reads its
`SHA256SUMS.txt` sees a bare manifest with no caveat — the same situation the
Windows packager was changed to avoid, now reversed.

This is **not fixed here**, and it is named rather than left silent. Fixing it
means writing the notice into the bundle before the bundle's manifest is built,
which is a reordering of the Linux packager rather than an added line, and it
should be done with its own verification rather than folded into a commit about
something else. The outer notice — the one a downloader sees before unpacking
anything — is present and now covered on both platforms.

## What this record does not establish

- That the bundles are authenticated. They are not; both carry the UNSIGNED
  notice, and [Release-Authentication.md](Release-Authentication.md) says what
  remains.
- That the software works on a participant's machine. Every file matching its
  manifest says the bundle arrived whole, not that it runs.
- That the network is reachable. It is not yet; these bundles install a node
  that has nowhere to connect until a bootstrap address is published.
