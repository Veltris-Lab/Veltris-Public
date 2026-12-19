# Reproducible builds

**Phase 125; privacy-safe builds added in Phase 127.** How to build Veltris so
that two people building the same commit get the same bytes, and so that the
bytes say nothing about who built them or where — what that proves, and what it
does not.

---

## 1. Why this matters

A published checksum is only worth something if somebody else can produce the
same one. If the build is not reproducible, a checksum proves that *this*
binary is the one that was uploaded — not that it is the one the source
produces. Reproducibility is what turns "trust the release" into "check the
release".

---

## 2. The toolchain

Pinned in [`rust-toolchain.toml`](../../rust-toolchain.toml) at the repository
root, so `rustup` installs the right compiler on the first `cargo` command:

| | |
|---|---|
| channel | `1.97.0` |
| components | `rustfmt`, `clippy` |
| profile | `minimal` |

Verified on:

| | |
|---|---|
| `rustc` | 1.97.0 (2d8144b78 2026-07-07) |
| `cargo` | 1.97.0 (c980f4866 2026-06-30) |
| host | Windows 11 Pro 10.0.26200, x86_64-pc-windows-msvc (§4.1) |
| host | Debian 13, x86_64-unknown-linux-gnu (§4.2) |

Dependencies are pinned by `Cargo.lock`, which is committed. Build from a clean
checkout and cargo resolves to exactly the versions in that file; do not run
`cargo update` as part of a release build.

---

## 3. The build

| platform | command | writes |
|---|---|---|
| Windows | `./scripts/build-release.ps1` | `target/release/*.exe`, `target/release/SHA256SUMS.txt` |
| Linux | `./scripts/build-release.sh` | `target/release/veltris-*`, `target/release/SHA256SUMS.txt` |

Both build the same three binaries of the node stack — `veltris-node`,
`veltris-ops`, `veltris-faucet` — and nothing from the legacy stack. Both print
the compiler that actually ran, set the flags below, build, write
`SHA256SUMS.txt` (UTF-8, LF, `sha256sum -c` format), and then run the artifact
privacy check (§3.2) on the result. A build that fails the check fails.

Options: `-OutDir` / `--out-dir DIR` writes the checksums (and, on Linux, a
copy of the binaries) somewhere other than `target/release`;
`-IdentityFile` / `--identity-file FILE` gives the privacy check extra strings
to refuse (§3.2). Neither script needs administrator rights, and neither
touches anything outside the checkout's `target/` directory and the output
directory.

### 3.1 The flags, and why each is needed

| flag | platform | what it fixes |
|---|---|---|
| `--remap-path-prefix=<checkout>=/veltris` | both | rustc embeds absolute source paths (panic messages, debug info). Without this, the same commit built in two directories produces two different binaries, and each names the directory. |
| `--remap-path-prefix=<CARGO_HOME>=/cargo` | both | every dependency's source lives under `CARGO_HOME` — by default `~/.cargo` or `%USERPROFILE%\.cargo`, inside the builder's home directory. Without this, the binary names the builder's account. |
| `--remap-path-prefix=<RUSTUP_HOME>=/rustup` | both | the same, for the toolchain directory, in case any of its paths are embedded. |
| `-Clink-arg=/Brepro` | Windows | the MSVC linker stamps a timestamp into the PE header. Without this, two builds at different times differ. |

The paths are resolved first (symlinks followed), because rustc matches the
prefix of the path it was actually given. The virtual targets are fixed strings,
identical on every machine. None of the flags changes what the program does;
they remove inputs that are not the source code. The build log prints the flags
with the real paths replaced by `<checkout>`, `<cargo home>` and
`<rustup home>`, because build logs get pasted into issues. Cargo's own
progress lines (`Compiling veltris v… (<checkout>)`) still show the checkout
path, so a raw build log from a personal machine is not for publishing; the
artifacts are what the privacy check covers.

### 3.2 The artifact privacy check

```bash
./scripts/check-artifact-privacy.sh target/release/veltris-node
```

(`./scripts/check-artifact-privacy.ps1` on Windows.) It searches the actual
artifact bytes — as-is, and with NUL bytes removed so UTF-16 strings are found
too — for:

| category | what it looks for |
|---|---|
| `home` | this account's home or profile directory |
| `checkout` | this repository's absolute path |
| `cargo-home`, `rustup-home` | `CARGO_HOME`, `RUSTUP_HOME` |
| `username` | the account name as `/home/<name>/`, `\Users\<name>\`, `<name>@`, and bare when it is 5 characters or longer (a short name such as `dev` would otherwise match ordinary text) |
| `hostname` | the machine name as `@<host>`, and bare when 5 characters or longer; never `localhost` |
| `identity` | full names (`First Last`) and e-mail addresses of this repository's commit authors, plus each line of `--identity-file` and of `VELTRIS_PRIVACY_IDENTITY`. Keep an identity file outside the repository |
| `any-home` | any `/home/<name>/`, `/Users/<name>/` or `<drive>:\Users\<name>\` path, in any of the separator spellings below, whoever's it is — a CI runner's path is not personal, but finding one means remapping did not happen |

It reports categories and counts, never the matched values, unless run with
`--show` (`-Show`) — a CI log must not publish what the check exists to keep
private. Exit status 0 means clean, 1 means something was found, 2 a usage or
I/O error. Strings that are not about the builder — `/rustc/<hash>/…` standard
library paths, `/cargo/registry/…` after remapping, protocol strings,
documentation examples such as `/home/<user>` — do not match.


#### Separator spellings

A Windows path is not written only one way, and a check that knows one spelling
is a check that can be walked past. At each separator position, every path
needle and the `any-home` pattern accept all four:

| spelling | where it comes from |
|---|---|
| `\` | a compiled binary, a shell transcript |
| `\\` | a JSON, JavaScript, C or Rust string literal |
| `/` | Windows accepts it everywhere |
| `\/` | JSON permits an escaped solidus |

This was a real blind spot, not a hypothetical one. Until 2026-12-16 both
implementations required exactly one separator after the drive letter, so a
path spelled `C:\\Users\\…` — the only spelling a `.mjs`, `.json` or `.rs`
fixture can use — passed. The proof was not a passing scan: it was that three
such paths in `harness/tests/build-provenance.test.mjs` were **absent from the
findings of a scan that was failing on other files**. The POSIX branches
(`/home/<name>/`, `/Users/<name>/`) are matched case-sensitively on purpose:
those filesystems are, and a URL path such as `/users/alice/` is not a home
directory.

#### Reviewed exceptions

A test that proves a sanitizer strips host paths has to contain one, and a test
that proves the private-key detector fires has to contain its armour. Both
screens take `--exceptions scripts/privacy-exceptions.tsv`
(`-Exceptions` on PowerShell), whose entries are deliberately awkward:

- an entry exempts **one line of one file in one category** — never a
  directory, a file extension or a whole file;
- the key is the SHA-256 of the matched line, so the exemption dies the moment
  the line changes;
- an entry that matches nothing is reported as `STALE`, so the list cannot
  outlive the code it was written for;
- a reason is required: an entry without one is a usage error, not a pass.

Check any entry yourself, without trusting either screen:

```bash
sed -n '<line>p' <path> | tr -d '\r\n' | sha256sum
```

`--show` prints, for each finding, the category, the line number and that
line's digest — which is what writing an exception deliberately requires. It
prints no matched value.

#### The controls

```bash
./scripts/privacy-scanner-controls.sh
```

Builds synthetic fixtures under `.privacy-controls.tmp/`, runs **both**
implementations over each, and requires that they agree. Eight positive
controls cover every separator spelling; six negative controls cover
documentation placeholders, prose containing the word "users", bare `/home`,
an ordinary Windows system path, a URL and a drive-less path. Then it proves
the exception mechanism is narrow: a host path added to an exempted file on
another line is still detected, real key material added to an exempted file is
still detected, and a stale entry is still reported. A failed control means a
screen is not doing what its output claims.
---

### 3.3 The bundle

`scripts/package-testnet.sh` (Linux) and `scripts/package-testnet.ps1`
(Windows) package the built binaries with the operator documents, the
deployment files, a template generated by the bundled node, `SHA256SUMS.txt`
and `manifest.json`. Neither builds. `build-release.sh` records the commit it
built in `target/release/BUILD-COMMIT.txt`. The Linux packaging script refuses
binaries that do not match `target/release/SHA256SUMS.txt`, or that were built
at any commit other than HEAD (the commit changes the bytes, §5), runs the
privacy check over every
file in the bundle, and writes a `.tar.gz` that is reproducible for the same
inputs. Entries are sorted, every timestamp is the commit's time, owner and
group are 0 with no names, modes are fixed (0755 for executables, 0644 for
everything else), and gzip stores no name or time.

Measured 2026-09-28 on one Debian 13 machine: two runs into different
directories, one under `umask 077`, gave byte-identical archives. That is the
whole claim. A bundle packaged elsewhere will match only if the binaries and
documents match, and the archive tools behave the same.

## 4. What was measured

### 4.1 Windows (Phase 125)

Same commit, same machine, same toolchain, two different source directories —
`C:\Users\<user>\Veltris` and `C:\Users\<user>\AppData\Local\Temp\vltr_repro`
(account name withheld):

| build | `veltris-node.exe` | `veltris-ops.exe` |
|---|---|---|
| without the flags, path A | `9b1b333a…1251` | `a7a04101…aa3a` |
| without the flags, path B | `4f6c297a…e1e7` | `d8edbbeb…34c8` |
| **with the flags, path A** | **`9b41f5db…daa3`** | **`f77684fe…22f8`** |
| **with the flags, path B** | **`9b41f5db…daa3`** | **`f77684fe…22f8`** |

Without the flags the two paths disagree on both binaries. With them they are
byte-identical. This measurement predates the `CARGO_HOME`/`RUSTUP_HOME` remaps
and the privacy check. Both builds above used the same account, so they could
not have shown the `CARGO_HOME` leak.

The updated Windows script was then run at commit `4566304` on Windows, as
reported by the project owner (the raw log is not in the repository): both
scripts parse; `build-release.ps1` exits 0 and builds all three binaries; the
privacy check passes all three; `SHA256SUMS.txt` has no byte-order mark and no
CR bytes, and each of its three hashes verifies independently; a deliberately
contaminated artifact is rejected with exit status 1; and each binary answers
`--help`, `veltris-node` reporting `0.1.37`. A second Windows build at another
path, to repeat the byte-identity comparison with the new flags, has **not** been
recorded.

### 4.2 Linux (Phase 127)

Commit `f4ae77a`, Debian 13, rustc 1.97.0, one account:

| build | privacy check | `veltris-node` | `veltris-ops` | `veltris-faucet` |
|---|---|---|---|---|
| a release built by plain `cargo build --release` | **fails**: home, cargo-home, username and any-home paths — 44 absolute `CARGO_HOME` registry paths | — | — | — |
| `build-release.sh`, the working checkout | **clean** | `4b854ffa…1939` | `3b1fc041…aa76` | `a7bc50dc…7880` |
| `build-release.sh`, a fresh clone at another path | **clean** | `4b854ffa…1939` | `3b1fc041…aa76` | `a7bc50dc…7880` |

The remapped builds are byte-identical across checkout paths, and their
dependency paths read `/cargo/registry/…` where the plain build had the account's
home directory.

---

## 5. What this does not prove

Be precise about the boundary; a reproducibility claim that overreaches is worse
than none.

1. **One machine per OS, one account.** Each measurement above ran on a single
   host with a single account. **Reproduction across accounts, machines and
   distributions has not been demonstrated.** The remaps are designed to make a
   different account or `CARGO_HOME` irrelevant; that is the claim to test, not
   a result.
2. **Windows and Linux builds differ.** They are different binaries; each is
   compared only with another build for the same platform.
3. **The linker is not pinned.** `rust-toolchain.toml` pins rustc; the MSVC
   linker comes from the installed Build Tools, and the Linux linker and C
   runtime from the distribution. Different versions may produce different
   bytes.
4. **What the binaries still say about the build environment.** Not personal,
   but not controlled either:
   - on Linux, the system C toolchain's version string (for example
     `GCC: (Debian 14.2.0-19) 14.2.0`) — it names the distribution release;
   - the standard library's `/rustc/<commit>/` paths — they name the compiler
     version, which is pinned anyway;
   - the **git commit**. `build.rs` exports it as `VELTRIS_GIT_COMMIT`, and the
     library compiles it in. The string does not survive into the three
     release binaries (a search on 2026-09-28 found none), **but it still
     changes their bytes**: LLVM names internal symbols with a hash of module
     contents, and the string is part of those contents until linking drops
     it. Measured 2026-09-28: identical `src/` at `f4ae77a` and at `129fcb7`
     gives different hashes, while `129fcb7` built at two different paths
     gives identical hashes (the first release-checklist run report,
     `docs/release/Release-Checklist-Run-2026-09-28.md`, a private development
     record). Outside a git checkout the
     value is `unknown`, which is different again. **Compare like with like**:
     two builds of the public source snapshot (both `unknown`), or two git
     checkouts of the same commit. A release built from the public snapshot is
     reproduced from the same snapshot; `BUILD-COMMIT.txt` records the source
     fingerprint (`scripts/source-identity.sh`) either way;
   - the Cargo registry directory name under `/cargo/registry/src/`, which is
     derived from the registry source and the cargo version.
5. **Only three binaries.** The other targets in `Cargo.toml` are not part of
   the release, the reproducibility claim, or the privacy check.
6. **Not a supply-chain guarantee.** Reproducibility says the source produces
   the binary. It says nothing about whether a dependency is trustworthy.
   `Cargo.lock` pins versions, not intent.
7. **The privacy check finds what it is told about.** It knows this machine's
   paths and names, the commit authors, and whatever an identity file adds. It
   cannot know a name nobody gave it.

---

## 6. Verifying a release yourself

```bash
git clone <repository> veltris-verify
cd veltris-verify
git checkout <the tag or commit the release names>
./scripts/build-release.sh           # Windows: ./scripts/build-release.ps1
```

Compare your `target/release/SHA256SUMS.txt` with the one in the release bundle.
If they match, the published binary is what that commit builds. If they do not,
check first that your `rustc --version` matches the one recorded in the bundle's
`manifest.json`, and that you built on the same platform — a compiler, linker or
C-runtime difference is the most likely explanation, and it is not by itself
evidence of anything worse. A result either way is worth reporting: every
independent match strengthens §5.1, and every mismatch with a known cause is
documented there.

To check a binary you received rather than built, run the privacy check on it:
it is equally useful on anyone's artifact.

---

## 7. Related

- [`scripts/build-release.ps1`](../../scripts/build-release.ps1),
  [`scripts/build-release.sh`](../../scripts/build-release.sh) — the builds
- [`scripts/check-artifact-privacy.sh`](../../scripts/check-artifact-privacy.sh),
  [`scripts/check-artifact-privacy.ps1`](../../scripts/check-artifact-privacy.ps1) — the privacy check
- [`scripts/package-testnet.ps1`](../../scripts/package-testnet.ps1),
  [`scripts/package-testnet.sh`](../../scripts/package-testnet.sh) — the bundles
  (§3.3)
- [Node-Operator-Guide.md](../testnet/Node-Operator-Guide.md) — running what you built
