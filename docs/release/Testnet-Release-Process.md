# Testnet release process

How a testnet release goes from a commit to a GitHub Release that a stranger can
download, verify and run. Every step that publishes something is done by a
person; nothing here publishes on its own.

## 1. Preconditions

- The release commit is on `main`, tagged `vX.Y.Z-testnet`, and CI is green on
  it (rustfmt, hygiene, build & test on Linux and Windows, simulations, package).
- `Cargo.toml` `version` equals the tag's version.
- For a **public**-testnet release: the launch lock is lifted in that commit,
  with the genesis, ports and seed list set — see the readiness checklist
  ([Public-Testnet-Readiness-Checklist.md](Public-Testnet-Readiness-Checklist.md)).

## 2. Build the bundles

Run the **testnet release bundles** workflow (`.github/workflows/testnet-release.yml`)
by hand on the tag. It builds on Windows and Linux with `VELTRIS_DISABLE_CUDA=1`,
runs the privacy check, assembles each bundle with `scripts/package-testnet.ps1`
/ `scripts/package-testnet.sh`, verifies `SHA256SUMS.txt` inside it, and uploads:

| Artifact | Contents |
|---|---|
| `veltris-testnet-windows-x86_64.zip` (+ `.sha256`) | `veltris-node.exe`, `veltris-ops.exe`, `veltris-faucet.exe`, docs, deploy scripts, `node.toml.template`, `SHA256SUMS.txt`, `manifest.json` |
| `veltris-testnet-linux-x86_64.tar.gz` (+ `.sha256`) | the same, Linux binaries |

Locally, the same bundles come from:

```bash
./scripts/build-release.sh && ./scripts/package-testnet.sh          # Linux
```
```powershell
.\scripts\build-release.ps1; .\scripts\package-testnet.ps1          # Windows
```

## 3. Check before publishing

1. Download both artifacts and run [Verifying-Downloads.md](Verifying-Downloads.md)
   on them yourself.
2. `manifest.json`: `commit` is the tag's commit, **`tree_clean` is `true`**,
   `network` is the network the release is for.
3. `veltris-node version` prints the expected version, network and genesis hash.
4. A second person rebuilds the tag with `scripts/build-release.*` and gets the
   same binary SHA-256 (Reproducible-Builds.md). Record both builders.
5. Follow [Public-Testnet-Quickstart.md](Public-Testnet-Quickstart.md) from a
   clean machine with the downloaded archive, end to end, and confirm the node
   syncs from the seeds.

## 4. Publish

1. Create a **draft** GitHub Release on the tag, using
   `.github/RELEASE_TEMPLATE/release-notes.md` and the release notes for the
   version.
2. Attach the four files from step 2. Paste each `.sha256` value into the notes.
3. Have the second person read the draft, then publish.
4. Announce with: the version, the network id, the genesis hash, the seed
   addresses and ports, and a link to the quick start.

## 5. After publishing

- Watch the seeds and the issue tracker for the first 48 hours.
- A broken release is never replaced in place: publish a new version and mark
  the old one as superseded in its notes.
