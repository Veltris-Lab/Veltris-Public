# Auditor handoff — the sanitized package

**This is the cover document for the archive an auditor receives.** It travels
*beside* the archive, not inside it, because a document cannot carry the digest
of the archive that contains it. Nothing in it is a claim an auditor must take
on trust: every number below can be re-derived from the archive with the
commands given.

Nothing has been pushed, published or signed. The archive is not attached to a
first email — see [`05-Auditor-Inquiry.md`](05-Auditor-Inquiry.md).

---

## 1. Identity

| | |
|---|---|
| archive | `veltris-audit-sanitized-f85c92c.zip` |
| **archive SHA-256** | `0b8c3415562e9939774a20d689802b3a539ad01d990e20139761695242880e85` |
| archive bytes / entries | 4,772,064 / 1,055 |
| **manifest SHA-256** | `ebcd8e8d63aa3e51369dc62d527bbe50b898292702e79e5d5391ba2cfdd9ee57` |
| tree digest | `4f421414cc09a54bd5b526edf4bee24b87464468552dcd777bafb4ff2c6c2e61` |
| files / bytes in tree | 1,054 / 17,301,122 |
| packaged commit | `f85c92c7cac95be33f5f400d33c85d7be14a5153` |
| **source commit the regression ran on** | `c94809cb865d493cff9aeb292799c0f944beaf9c` |
| toolchain | Rust `1.97.0`, pinned in `rust-toolchain.toml`, `Cargo.lock` committed |

## 2. Verification and extraction

```sh
sha256sum veltris-audit-sanitized-f85c92c.zip
#   expect 0b8c3415562e9939774a20d689802b3a539ad01d990e20139761695242880e85
unzip -t veltris-audit-sanitized-f85c92c.zip      # expect no errors
unzip  veltris-audit-sanitized-f85c92c.zip -d veltris-audit
cd veltris-audit/snapshot

sha256sum PUBLIC-SNAPSHOT-MANIFEST.txt
#   expect ebcd8e8d63aa3e51369dc62d527bbe50b898292702e79e5d5391ba2cfdd9ee57

# every packaged file, from the manifest's own LISTING section
sed -n '/^LISTING/,$p' PUBLIC-SNAPSHOT-MANIFEST.txt | tail -n +2 > /tmp/listing
( cd tree && sha256sum -c /tmp/listing )          # expect 1054 OK

# the tree digest, re-derived rather than read
( cd tree && find . -type f -print0 | sort -z | xargs -0 sha256sum -b ) |
  sed 's#^\(.\{64\}\) [* ]\./#\1\t#' | LC_ALL=C sort | sha256sum
#   expect 4f421414cc09a54bd5b526edf4bee24b87464468552dcd777bafb4ff2c6c2e61
```

The archive is spelled with forward-slash separators and carries no directory
entries, so it opens on any platform. *(An earlier build of it used
PowerShell's `Compress-Archive`, which writes backslash separators that `unzip`
refuses. If you ever receive an archive from us that `unzip` rejects, it is the
wrong one — ask for this digest.)*

## 3. Scope and the condition this engagement must satisfy

The full request for proposals is **inside the archive** at
`docs/release/audit-candidate/02-Audit-RFP-Final.md`, and the ten scope areas
are its §3. In short: consensus and block validation; emission, difficulty and
mining; cryptography and wallet security; transaction signing, replay and
recovery; persistent storage and durability; P2P and network isolation; RPC
authentication and HTTP transport; Windows signing isolation and authenticated
IPC; reproducible builds and release provenance; and our own written register of
unverified operational requirements.

M-11 is satisfied only when **all four** of these hold: an independent third
party has audited that scope; the report is published in full by us; every
Critical and High finding is fixed; and each fix is regression-tested with the
test committed. A report we hold privately does not close it.

## 4. The authoritative tested source versus this sanitized copy

Three artefacts, and the difference between them is measured, not asserted:

| | what it is |
|---|---|
| **`c94809c`** | the **accepted source**. This is what the regression ran on: **2,128 library tests passed, 0 failed, 4 ignored; 92 of 92 integration targets, 2,623 assertions, 18 ignored**; both halves exit 0 |
| **the frozen candidate** | byte-faithful to `c94809c`'s tree, built from snapshot commit `219610b`. **It names this machine in eight files**, so it goes only to a contracted auditor under the access agreement |
| **this sanitized package** | built from `f85c92c`, with 13 lines in 8 files rewritten to remove host identity |

**`c94809c` is an ancestor of `f85c92c`, and between them `src/`, `tests/`,
`harness/`, `Cargo.toml`, `Cargo.lock`, `build.rs`, `rust-toolchain.toml` and
`cuda/` differ in zero files.** The eleven intervening commits touch eleven
documents and eight release-tooling scripts, and nothing the node builds from.
Check it yourself after a `git` history is made available, or compare the
packaged trees.

**We do not claim this sanitized tree passed the complete regression.** It
inherits its code from an accepted candidate; that is provenance, not a test
result. What was actually run on *this* tree is §6.

## 5. Sanitization — the thirteen lines

Two substitutions only: this machine's hostname → `<host>`, and the account
name → `<account>` **only** where it is a path component directly after
`Users/` or `home/`. The `C:\Users\` and `/home/` prefixes are kept on purpose:
`tests/harness_guard.rs` detects a host path by exactly those prefixes, and
removing them would leave that assertion passing over a tree it could no longer
see into.

Eight of the thirteen lines are prose in five release documents. **Five are
code:**

| file | line | before → after |
|---|---|---|
| `src/win_sign_ipc_tests.rs` | 899 | `"DESKTOP-…\\User"` → `"<host>\\User"` |
| `tests/harness_guard.rs` | 454 | the account name, as the path component after `Users\`, becomes `<account>` |
| `harness/tests/build-provenance.test.mjs` | 156, 302, 304 | the same substitution |

Every one of the thirteen, with its before and after line digest, is in the
manifest's `SANITIZATION` section; the reasoning is in
`08-Sanitization-Ledger.md` inside the tree.

**Two residues you should know about.** Two lines still read `<host>\User` —
`src/win_sign_ipc_tests.rs:899` and
`docs/release/mainnet-readiness/05-Local-Verification-Order.md:50`. The machine
is gone; the account label is not. And the `C:\Users\` prefix is deliberately
retained, as above.

## 6. What was actually run on the sanitized tree

Four targets, on a fresh extraction, against a pristine export of `f85c92c`:

| target | pristine | sanitized |
|---|---|---|
| `cargo test --lib win_sign_ipc` | 30 passed / 0 failed | **30 passed / 0 failed** |
| `cargo test --test harness_guard` | 10 passed / 0 failed | **10 passed / 0 failed** |
| `node harness/tests/build-provenance.test.mjs` | 44 ids, 42 / 2 | **aborts after BP002** |
| the same, `VELTRIS_SIGNED_RELEASE` set to the signed binary | 44 ids, 42 / 2 | **44 verdicts identical, id for id** |

The abort is an early `return` at `build-provenance.test.mjs:162` when the
signed release binary is not found at its default path; 42 of the 44 ids then
never execute. The variable must be the **path** to that binary.

**The sanitizer broke a security assertion once, and we fixed the sanitizer
rather than the assertion.** Its own explanation of why the `C:\Users\` prefix
is kept wrote that prefix into `harness/CHANGES-SINCE-IMPORT.md`, which made
that file a second member of the exact set `harness_guard.rs:183` pins: the
sanitized tree gave **9 passed / 1 failed** against 10 / 0 pristine. The prose
was reworded and a post-condition added that refuses to emit a tree in which any
`harness/` file beyond the one known defect names a home directory. The
assertion itself is untouched. The failing run and its logs are preserved.

## 7. The seven reviewed privacy exceptions

Each exempts **one line of one file in one category**, keyed on the SHA-256 of
that line, so none can silently widen. Verify any of them without trusting our
screens: `sed -n '<line>p' <path> | tr -d '\r\n' | sha256sum`.

| category | check | file | line | line SHA-256 |
|---|---|---|---|---|
| username | privacy | `src/anonymous_admission/transport.rs` | 150 | `7e62bdec6c79e8f3df85bf59e5d574ab4173679e7cd18ebc4d22d079f8121b0f` |
| any-home | privacy | `src/econ_ops/tests.rs` | 134 | `6dbe988f6a269aa82ecd4d36e13aab7a32df9de92dfac6aa1a009e5096a04837` |
| any-home | privacy | `src/econ_ops/tests.rs` | 137 | `cc7d4af3b7dadde7f4335da1e2ed977274fd383900a625a9e59044cdaf482d4e` |
| any-home | privacy | `src/net_hardening/tests.rs` | 599 | `3974b4e8f7edbc99b993d62cf225e8aedba7eac1e5dce14683bf00453e750d4b` |
| any-home | privacy | `docs/release/Onion-Identity-Recovery-2026-12-15.md` | 98 | `52c772d5a7ab8eca5e9dce731f31853c223cb746a096931f12003912fee7ddfc` |
| pem | private-keys | `tests/harness_guard.rs` | 72 | `3fae9a54301ef715a25c08e7b194fd065511e882b45e09a4dc9d1aa11402d30f` |
| pem | private-keys | `tests/harness_guard.rs` | 442 | `69971bb6a67dce15756e58390332a6c302a0ebbb2c99e5ad86434097bc7e1e87` |

The two `pem` entries are the private-key detector's **own test vectors**: a
synthetic RSA private-key PEM header — the five-dash `BEGIN` line, which this
document deliberately does not reproduce, having tripped its own screen once
already — over a body of `AAAA`. They are the reason the screen can be shown to
work at all. The `username` and `any-home` entries are strings inside tests and
one recovery document that must keep their shape to keep testing what they test.

## 8. The two check results that are not PASS, and the exit code

```
FAIL  placeholders   6 file(s) name https://github.com/Veltris-Lab/Veltris-Public; pass --repo-url
```

**Deliberate.** No repository URL was supplied, because nothing is published and
there is no public repository to name. The six files are
`.github/ISSUE_TEMPLATE/config.yml`, `CHANGELOG.md`, two systemd units,
`docs/Getting-Started.md` and `scripts/package-testnet.sh`. It must be resolved
before publication; it does not affect an audit.

**The builder therefore exits 1.** Every other check is PASS. We state the exit
code rather than describing the run as clean.

## 9. Known limitations and test-coverage gaps

The full register is in the archive at `03-Known-Issues-Register.md` and we ask
you to read it before quoting. The gaps that bear on *this package*:

1. **The sanitized tree has not been through the full regression** — four
   targets only, §6.
2. **The provenance suite's strongest controls did not run, on either tree.**
   BP401–BP405 (the real comparison that establishes the signed binary from a
   rebuild) and BP411–BP413 (its negative control) are reachable only when two
   prior-cycle rebuild directories exist under `%TEMP%`; that storage has since
   been swept. With them present the suite reports **50 / 0**; without them it
   reports **44 ids, 42 / 2**, and the two failures are those availability
   checks. The 8 strongest ids are unexecuted, not passing.
3. **Windows caller-identity IPC has 30 passing tests and none crosses an
   account boundary.** A server reporting its own identity instead of the
   caller's would pass all thirty.
4. **No power-loss durability evidence exists at all**, and we reject VM
   snapshot reversion as a substitute.
5. **24 tests in five `#![cfg(unix)]` targets have never executed on any
   machine we control.**
6. **Three legacy HTTP services remain on `tiny_http`**, whose request handling
   we measured as vulnerable: a single connection declaring an oversized body
   produced total denial of service, and stalled connections grew process
   threads without bound and held them after disconnect. They bind to loopback
   and nothing starts them. Unfixed.
7. **Historical snapshots were never privacy-screened.** The review freezer
   invokes neither screen, so every frozen review package before this one was
   screened by nothing. A read-only rescan plan is in the archive at
   `docs/release/Historical-Privacy-Rescan-Plan.md`; it has not been executed.
8. **`feature-matrix` FM002 is NOT EXECUTED**, not passing: it requires a
   workflow file that does not exist.

## 10. Obtaining further evidence

One channel, and it runs through the project owner:

* **Named technical contact.** On engagement you get a person who answers "is
  this intended or a defect?" and who will say *we do not know* when that is the
  answer. Contact and PGP fingerprint are in the inquiry and the RFP.
* **What is available on request, after terms:** the frozen byte-faithful
  candidate and its manifest; both build logs, both binary sets and the
  comparator, so you can reproduce the provenance verdicts rather than accept
  ours; the preserved failing runs with their logs; and the three superseded
  builds of this package with the evidence of why each was replaced.
* **What we cannot produce** — live two-account Windows IPC verification,
  power-loss durability, and any Linux execution — is listed with the reason in
  `07-Evidence-And-Access.md`. These are the gaps we want the audit to close
  *because* we cannot.
* **Requests go to the owner, not to this document.** Anything beyond the
  archive — the frozen candidate, Git history, hosts, keys — is released by a
  decision, under the access agreement, and each release is recorded.

We will not represent any internal review as an independent audit; our own
`SECURITY-AUDIT.md` refuses that in its own text. We will not ask for
redactions beyond live key material and infrastructure addresses. We will not
launch mainnet with M-11, M-12 or M-30 open.
