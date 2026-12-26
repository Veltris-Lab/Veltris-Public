# Release checklist — `veltris-node` stack

**Phase 127, milestone 7 deliverable.** The procedure for cutting a release of
the current node stack — `veltris-node`, `veltris-ops`, `veltris-faucet` — from
one commit to a published, authenticated, independently reproduced release.
Every step names its command and its pass rule, so a release does not depend on
anyone's memory.

It supersedes [../Release-Process.md](../Release-Process.md) for this stack.
That page describes the prototype stack's `package` binary and layout.

**M7.6 requires this checklist to be executed end to end at least once before it
is relied upon.** Each execution is recorded as a dated run report beside this
file. The first is Release-Checklist-Run-2026-09-28.md (a private development record, not part of the public source).

---

## 0. How to use it

Fix the release commit `C` first and run every section against it, in order,
from a clean checkout. Record each item in a run report with its command, its
result and one of these states:

| state | meaning |
|---|---|
| **PASS** | executed here, against `C`, and the pass rule held |
| **FAIL** | executed, and the pass rule did not hold. The release stops until it is fixed and the section re-run |
| **PENDING EXTERNAL RESOURCE** | cannot be executed until something outside this machine exists: a key, a publication surface, a third party, another machine. Not a failure of local engineering, and **not a pass** |
| **KNOWN UNVALIDATED** | the thing ships, or is referenced, without the evidence the plan requires. It is disclosed as such and never described as known-good |
| **N/A** | does not apply to this release, with the reason written down |
| **NOT EXECUTED** | a local step that was not run, with the reason, for example release notes when no release is being cut |

A release may be **published** only when no item is FAIL, PENDING or NOT EXECUTED.
Items that stay KNOWN UNVALIDATED are disclosed in the release notes (item D6).

Commands assume a Linux checkout at `C`, with `rustup` on `PATH` so that the
toolchain pinned in `rust-toolchain.toml` is used. Scratch output goes to a
directory **outside** the checkout, written `$OUT` below. `$OUT`, and the clean
checkout if it lives there, needs **at least 8 GB free on a disk-backed
filesystem**: B1 and B2 together write several GB of build output, and a RAM-backed
`/tmp` (tmpfs) can fill up, killing the linker partway through (RC-2 in the
first run report). Nothing in this
checklist installs a service or touches an existing node's data directory. The
installed-service path was validated separately (M3B), on a host prepared for it.

---

## A. Source and baseline

| id | item | command | pass rule |
|---|---|---|---|
| A1 | release commit fixed | `git rev-parse HEAD` | equals `C`, recorded in full |
| A2 | clean tree on the expected branch | `git status --porcelain`; `git branch --show-current` | empty; `main` (or the named release branch) |
| A3 | protected components unchanged (L-16) | the `git diff --stat 3bba3eb..HEAD -- …` command in [Phase-127-Plan.md](Phase-127-Plan.md) §6, and, if it prints anything, the two reviewed-exception commands beside it | **empty output**, or the only difference is the reviewed H-3 exception: the `git log` command prints exactly `58353ac90bf86421f4d145a6068756bb40aba542` and the `git diff --stat` from that commit prints nothing (§6). Any other difference is a **FAIL** until it has its own recorded disposition |
| A4 | version and network identity | `sed -n 's/^version = //p' Cargo.toml`; after B1, `veltris-node genesis` | version as intended for the release; network and genesis hash equal the ones the shipped operator documents publish ([Node-Operator-Guide.md](../testnet/Node-Operator-Guide.md), [Testnet-Release-Notes.md](Testnet-Release-Notes.md)). For the public testnet, the values fixed under [Network-Identity.md](Network-Identity.md) |
| A5 | changes since the previous release reviewed | `git diff --stat <previous release commit>..C -- src Cargo.toml Cargo.lock build.rs` | every change is known and intended; any consensus, transaction-format, P2P or VeltrisHash change went through [GOVERNANCE.md](../../GOVERNANCE.md). **N/A** for the first release, which has no predecessor |
| A6 | deployment files unchanged since their validation, or the change is behaviour-neutral | `git log --oneline <validation commit>..C -- deploy/testnet/linux` | no change, or each change read and shown to leave behaviour unchanged; otherwise the M3B scenarios concerned are re-run |

## B. Build

| id | item | command | pass rule |
|---|---|---|---|
| B1 | formatting and tests | `cargo fmt --all --check`; `cargo test --locked -- --test-threads=1` | both exit 0, with the **complete** suite run: every target, no filter, nothing skipped. See the note below the table |
| B2 | privacy-safe release build | `./scripts/build-release.sh` | exit 0: builds, writes `SHA256SUMS.txt` and `BUILD-COMMIT.txt` (the commit built, which must be `C` on a clean tree), and its privacy check passes ([Reproducible-Builds.md](Reproducible-Builds.md) §3) |
| B3 | only the node stack | `cat target/release/SHA256SUMS.txt` | exactly `veltris-node`, `veltris-ops`, `veltris-faucet` |
| B4 | checksums verify | `(cd target/release && sha256sum -c SHA256SUMS.txt)` | every line `OK` |
| B5 | artifact privacy | part of B2; re-run with `--identity-file <file outside the repository>` | `privacy scan passed`. The identity file lists **personal** identifiers only — names, e-mail addresses, handles, places — that the scan cannot know (see [Public-Snapshot.md](Public-Snapshot.md) §3 step 2). **Never** put the project's own name or its pseudonymous identity in it: every document names the project, so every file would fail (RC-3 in the first run report) |

**B1 runs the tests one at a time.** `--test-threads=1` is the project's
controlled, reproducible release-validation configuration. It matters most on a
virtualized or scheduling-constrained host. With the default parallelism, many
networking tests run side by side, and their test-only timeouts (2–5 s) can then
expire because the host did not schedule a thread, not because the code under
test misbehaved. On the first run's host, a virtual machine with 4 vCPUs, the
guest was measured paused for up to 12 s at a time under parallel load (RC-4 in
the first run report). The flag changes only how many tests run at once:

- it does **not** skip tests, and the whole suite must still exit 0;
- it does **not** retry a failed test;
- it does **not** loosen any assertion;
- it does **not** change any test timeout or any production timeout;
- it does **not** change production behaviour;
- concurrency **inside** each networking and concurrency test (per-connection
  server threads, connection caps, floods, shutdown draining) is still exercised.

A parallel run is still a useful development check, but it is not the B1 result.

## C. Package

| id | item | command | pass rule |
|---|---|---|---|
| C1 | Linux bundle | `./scripts/package-testnet.sh --out-dir $OUT/a --identity-file <file>` | exit 0. The script itself fails on binaries not matching B's checksums or built at a commit other than `C`, operator-path dead links, a template the bundled node refuses, and any privacy finding in the files or the archive |
| C2 | bundle contents | list the bundle | exactly: the 3 binaries, the document list of `scripts/package-testnet.ps1` (paths preserved), LICENSE, SECURITY.md, `deploy/testnet/` without `windows/`, `node.toml.template`, `SHA256SUMS.txt`, `manifest.json`. No wallet, key, node data, log, `.git` or temporary file |
| C3 | template | `node.toml.template` in the bundle | `data_dir = "veltris-testnet"`, `payout_address = ""`; accepted by the bundled `veltris-node check` (C1 enforces it) |
| C4 | bundle checksums | `(cd <bundle> && sha256sum -c SHA256SUMS.txt)` | every line `OK` |
| C5 | manifest | `jq . manifest.json` | parses; `commit` = `C`; `tree_clean` = `true`; each binary hash and `sha256sums_sha256` equal the files; `files` equals the line count of `SHA256SUMS.txt` |
| C6 | deterministic archive | C1 again with `--out-dir $OUT/b`, under a different `umask` | the two `.tar.gz` files are byte-identical (`cmp`) |
| C7 | archive privacy and content | decompress; search it for personal names, e-mail addresses, the builder's user, host and home paths, `.git`, wallet or key files, private-key text; list owners | nothing found; owners `0/0` only |
| C8 | Windows bundle | `./scripts/package-testnet.ps1` on Windows | see section I. Not part of a Linux-only release |

## D. Documentation

| id | item | command | pass rule |
|---|---|---|---|
| D1 | documentation agrees with the binaries | `./scripts/verify-docs.sh` | `RESULT: PASS` |
| D2 | operator path closed | part of C1 | zero fatal dead links |
| D3 | release verification instructions | follow [../Release-Verification.md](../Release-Verification.md) §1–§4 literally on the C1 archive | every command works as written |
| D4 | independent-operator instructions | [Public-Testnet-Guide.md](../testnet/Public-Testnet-Guide.md), [Node-Operator-Guide.md](../testnet/Node-Operator-Guide.md), [Deployment-Guide.md](../testnet/Deployment-Guide.md) ship in the bundle | present in C2. **Whether they suffice is measured only by M7.1 and M7.2** (section J) |
| D5 | platform and limitation disclosures | [README](../../README.md), [KNOWN-LIMITATIONS.md](../../KNOWN-LIMITATIONS.md) | they name the validated platforms and say that everything else, including Windows runtime behaviour after M3R (section I), is untested |
| D6 | release notes and upgrade notes for this release | written for the release, from `.github/RELEASE_TEMPLATE/` | they state the version, commit, archive hash, what changed, every KNOWN UNVALIDATED item, and the rollback hazards of section K |

## E. Standalone smoke test

Unpack the C1 archive in a directory outside the checkout and run with a minimal
environment — no source tree, no Rust toolchain:

```bash
env -i HOME="$OUT/home" PATH=/usr/bin:/bin bash
```

| id | item | command, from inside the unpacked bundle | pass rule |
|---|---|---|---|
| E1 | archive checksum | `sha256sum -c <archive>.sha256` (beside the archive) | `OK` |
| E2 | bundle checksums | `sha256sum -c SHA256SUMS.txt` | every line `OK` |
| E3 | version | `./veltris-node version` | the release version, network and genesis hash of A4 |
| E4 | help | `./veltris-node --help`; `./veltris-ops --version`; `./veltris-faucet --version` | exit 0 |
| E5 | initialise scratch storage | `./veltris-node init --dir ../scratch-node --wallet-encryption none` | exit 0 |
| E6 | configuration check | `./veltris-node check --dir ../scratch-node`, then again with the shipped template copied in as `node.toml` | `node.toml is valid` both times |

`start` is not part of this smoke test. Running a node is covered by M3B on a
validation host and, for a release, by M7.1 with a third party.

## F. Authentication (M2, L-11)

The selected method ([Release-Authentication.md](Release-Authentication.md) §3):
**a SHA-256 manifest of every artifact, plus one minisign-style detached
signature over the manifest**, with the public key published inline. It is
implemented with **minisign**. Placeholders in angle brackets stand for what F2
produces; nothing here names a real key.

| id | item | pass rule |
|---|---|---|
| F1 | tier 1: integrity | the archive `.sha256` and the bundle's `SHA256SUMS.txt` verify (E1, E2). **This is not authentication** |
| F2 | signing key exists, under the custody of [Custody.md](Custody.md) §2 | external resource 4. The key is generated and held by the project owner, **never by the release process on the owner's behalf**: `minisign -G -E -p <public key file> -s <secret key file on the signing media>`, which asks for the password itself. **`-E` is required**: minisign 2.0 defaults to an SLH-DSA key whose signature no minisign 0.x can read and which the published verify command does not find (Release-Authentication.md §7 has the measurements); the signing scripts refuse such a signature rather than publish it. Keep minisign's default key comments, which name no one. Recorded: `minisign -v`, the UTC date, the key ID and the public key; never the secret, its password, or where they are kept |
| F3 | manifest signed | a detached signature over the release manifest, made offline with the F2 key, under the same custody rules as F2 ([Custody.md](Custody.md) §2). Run it through the wrapper, which refuses first and signs second: `scripts/sign-release.ps1 -Dir <bundle> -SecretKey <key on the signing media> -PublicKey <public key>` on Windows, `scripts/sign-release.sh --dir <bundle> --secret-key <...> --public-key <...>` on Linux. Both check the manifest against its files, sign to a temporary file, verify the signature before accepting it, remove `SHA256SUMS.txt.UNSIGNED` only then, and withdraw the signature if any private-key material is found beside the release. Underneath it is `minisign -S -s <secret key> -m SHA256SUMS.txt -t "<project and version only>"`, writing `SHA256SUMS.txt.minisig`. **minisign asks for the key password itself; no script here reads the key or the password, and none generates a key** |
| F4 | tier 2: signature verifies on a machine holding no project artifacts | exit 0 with the published public key, given inline: `minisign -V -P <published public key> -m SHA256SUMS.txt`, then `sha256sum -c SHA256SUMS.txt` |

## G. Publication

| id | item | pass rule |
|---|---|---|
| G1 | public source snapshot | [Public-Snapshot.md](Public-Snapshot.md) §3 steps 1–4 pass for `C`: every CHECKS line PASS |
| G2 | public repository exists and carries `C`'s tree | Public-Snapshot §3 steps 5–8, by the project owner (external resource 6) |
| G3 | release built and packaged from the public checkout | B and C re-run in the public repository (Public-Snapshot §1, consequence 2); the manifest names the public commit |
| G4 | artifacts published with checksums and signature | archive, `.sha256`, signed manifest, public key, release notes (L-11) |
| G5 | seed list published and authenticated, if the release depends on one | [Static-Bootstrap-Policy.md](../testnet/Static-Bootstrap-Policy.md) §1.4 conditions 1–5 (M1.5, L-4) |
| G6 | retrieval from a clean environment | a machine with no prior contact downloads G4 and passes E and F4 (M7.3) |

## H. Security disclosure (L-13, M7.5)

| id | item | pass rule |
|---|---|---|
| H1 | policy present | [SECURITY.md](../../SECURITY.md) ships in the bundle and states the channel's real status |
| H2 | channel live | GitHub private vulnerability reporting enabled on the public repository (Public-Snapshot §3 step 9). No e-mail address or domain is used |
| H3 | test report | a test report from a second account reaches the channel and is acknowledged within the stated expectation (M7.5), and SECURITY.md's status table is updated |

## I. Windows

[Phase-127-Plan.md](Phase-127-Plan.md) §12, "M3R.9 acceptance with rationale",
requires **a Windows runtime battery before any release that ships Windows
binaries or Windows operator tooling**: Lock-Remediation-Plan §9.5, `verify-docs`
under Windows PowerShell 5.1 and pwsh 7, and `upgrade-node.ps1 -Rollback`
across M3R, plus the Windows halves of M3R.3 and M3R.4.

| id | item | state until the battery runs |
|---|---|---|
| I1 | Windows lock and termination behaviour after M3R | **KNOWN UNVALIDATED** |
| I2 | Windows bundle (`package-testnet.ps1`) and `deploy/testnet/windows/` | **KNOWN UNVALIDATED**. Excluded from any release until I1 passes |

A Windows release build that passes its privacy check (build-release.ps1) is
build evidence, not runtime evidence. It does not change I1.

## J. Independent M7 evidence

| metric | requirement | how it is met |
|---|---|---|
| M7.1 | an independent third party downloads, verifies, installs, joins, synchronises and transacts: 6/6 | a recorded run by a party outside the project (L-12) |
| M7.2 | questions in the final run the documents do not answer: 0 | only the **final** M7.1 run counts; earlier runs feed the documents |
| M7.3 | checksums and authentication verify on ≥2 machines other than the build machine | G6 on two machines that are genuinely separate, not VMs on the build machine |
| M7.4 | an independent build reproduces the artifact hash; a mismatch is a release blocker until investigated and documented | somebody else runs B2 at `C` and compares `SHA256SUMS.txt` ([Reproducible-Builds.md](Reproducible-Builds.md) §6) |
| M7.5 | test security report acknowledged | H3 |
| M7.6 | this checklist executed end to end at least once before it is relied upon | a run report in which every section was executed |
| M7.7 | private assistance during the recorded run: 0 | recorded in the M7.1 report |

Virtual machines, containers, processes or ports on the build machine are never
counted as independent parties or machines.

## K. Rollback hazards

A release's upgrade notes (D6) must carry these, unchanged from
[Phase-127-Plan.md](Phase-127-Plan.md) §9:

| id | hazard | what the operator must do |
|---|---|---|
| K1 | `NodeConfig` is `deny_unknown_fields`: an older binary refuses a `node.toml` written by a newer one | restore `node.toml` **together with** the binary |
| K2 | across M3R, lock artifacts are permanent after M3R, and a pre-M3R binary treats their presence as contention (it reports a wallet error) | remove the lock artifacts when rolling back across M3R |
| K3 | ordering | **stop, confirm stopped, remove lock artifacts, restore the binary and its `node.toml` together, start.** Lock artifacts are removed only after the supervisor reports the unit inactive and no process holds the directory |

`deploy/testnet/linux/upgrade-node.sh` implements K1–K3. It was exercised on
Linux in M3B (M3.3: two upgrades, two rollbacks, one across the
`deny_unknown_fields` hazard). The Windows equivalent is item I1. The live drill
before launch is M8.6.

---

## Related

- [Phase-127-Plan.md](Phase-127-Plan.md) — M7, L-11, L-12, L-13, L-16, §9, §12
- [Release-Authentication.md](Release-Authentication.md) · [Custody.md](Custody.md) · [Reproducible-Builds.md](Reproducible-Builds.md) · [Public-Snapshot.md](Public-Snapshot.md)
- [../Release-Verification.md](../Release-Verification.md) — what a downloader does
