# The public-repository candidate

**Status: BUILT, FAILING, NOT PUBLISHED.** Prepared 2026-12-17, built 2026-12-18.
**The candidate FAILS its identity scan on six files (§4.1) and is not
publishable as it stands.** **No repository has been
created, no commit made under a public identity, nothing pushed, and nothing
published.** Four blockers remain: the six failing files (§4.1), the repository
URL and commit identity (§6.1), the false public-status text (§6.2), and the
historical rescan (§6.3).

---

## 1. What this is, and how it relates to the accepted audit package

The accepted sanitized audit package is the **audit artefact** and is unchanged:

| | |
|---|---|
| Archive | `veltris-audit-sanitized-f85c92c.zip` |
| SHA-256 | `0b8c3415562e9939774a20d689802b3a539ad01d990e20139761695242880e85` |
| Source commit | `f85c92c` |

**The public candidate is not byte-identical to it, and must not be presented as
if it were.** The instruction establishing this work requires two things the
accepted package does not do — remove the remaining genuine host identifiers, and
settle the onion test fixture — so the candidate is built from a **later commit**
that carries those corrections and nothing else of substance.

| | accepted audit package | public candidate |
|---|---|---|
| Purpose | the artefact an auditor verifies | the tree that becomes the public repository |
| Source commit | `f85c92c` | `067b955` |
| Host identifiers | two lines still read `<host>\User`, and 8 files were rewritten at export | **the hostname is gone at source; 6 files still carry host paths and the scan FAILS on them** (§4.1) |
| Onion test fixture | a real v3 address of unestablished ownership | **synthetic, un-ownable** |
| Repository URL placeholders | present (deliberate `FAIL`) | **resolved** |

Both are preserved. Neither replaces the other. An auditor reading the package and
a reader of the public repository are looking at trees that differ by the changes
in §3, which are listed here so the difference is never a surprise.

---

## 2. Git history is not published, and not rewritten

**Neither the history nor any author identity from it leaves this machine.**

* **306 of 393 commits carry a personal e-mail address** as the author identity;
  the remaining 87 carry a project address. Commit metadata is not file content,
  so no content screen reaches it.
* **Rewriting history is forbidden** by standing instruction, and would change
  every commit id and invalidate every provenance record that names one.
* The candidate is therefore an **exported tree**, produced by
  `scripts/public-snapshot.sh` from one commit. The builder exports a tree with
  `git archive`; it never copies `.git`, a ref, a reflog or an author record.

**The public repository gets one new initial commit.** The identity for that
commit is an owner decision (§6.1) — this document does not invent one, and the
commit has not been made.

---

## 3. What the candidate changes against the audited source

Three corrections, all in the private repository first so they are tested, then
carried into the candidate. **No security assertion was weakened to obtain any of
them**; one was strengthened.

### 3.1 The onion test fixture — answered

**The question was whether `pg6mm…onion` belongs to the project or a third
party. It cannot be shown to belong to the project.**

| evidence | finding |
|---|---|
| Project onion-identity documents | **None mentions it.** The only address the project documents as its own is the advertised bootstrap, `g4nddfct…` |
| Hidden-service key material | **None exists for it** anywhere in the backups |
| First appearance | Present in the project's own `anonymous_admission` module as far back as the 2026-10-29 recovered repository and the 0.1.38 peer-discovery review series |
| The source comment | Said it was *"a real v3 onion … taken from the approved source rather than invented here"* — an origin that does not establish ownership |

So it is a **real, checksum-valid v3 address that the project cannot show is its
own**, in 7 source files, and publishing it would publish somebody's
hidden-service address in a test fixture. It is replaced.

**The replacement is derived, not invented.** `Endpoint::parse` verifies the v3
checksum — which is why a hand-typed name was refused and why a real one was
reached for in the first place — but it checks **only** the checksum, not that
the 32 bytes are a valid ed25519 point. So a fixture can be computed:

```
addr = base32( pubkey || sha3_256(".onion checksum" || pubkey || 0x03)[..2] || 0x03 )
```

With `pubkey` = 32 bytes of `0xAA`, that gives
`vkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvkvjdoyd.onion` — checksum
valid, so every test still exercises the real parse path, and **no hidden service
can ever exist at it**, because all-`0xAA` is not a point on the curve. The
codebase already contains the all-zero-key equivalent
(`aaaa…m2dqd.onion`), independently re-derived by the same formula during this
work, so this is the tree's own existing convention rather than a new one.

### 3.2 A test that had been passing for the wrong reason

Replacing the fixture made one test fail, and the failure was worth more than the
fixture change.

`phase2_v3_checksum_version_ports_and_direct_preserved` built its "corrupted"
address with `HOST.replacen('p', "q", 1)` — it corrupted the address by **naming a
letter**. The new fixture contains no `p`, so the replacement was a no-op, the
"corrupted" address was the valid one, and the assertion that it must fail to
parse failed.

**That is a latent defect, not a consequence of the change.** Any future fixture
without a `p` would have silently turned that case into a tautology. It now
flips the first character **by index**, derives the substitute from what is
actually there, and asserts that the corruption changed something:

```rust
let mut bad = HOST.to_string();
let other = if HOST.as_bytes()[0] == b'a' { "b" } else { "a" };
bad.replace_range(0..1, other);
assert_ne!(bad, HOST, "the corruption step did nothing");
```

### 3.3 The two remaining host identifiers

| file | before | after | does it weaken a test? |
|---|---|---|---|
| `src/win_sign_ipc_tests.rs:899` | the development machine and account, in a list of SID strings that **must be refused** | `"EXAMPLE-HOST\\exampleuser"` | **No.** The list already contains bare `"User"`, `"BUILTIN\\Administrators"` and `"Everyone"`; the value only has to look like an account name, and the assertion is unchanged |
| `docs/release/mainnet-readiness/05-Local-Verification-Order.md:50` | names the session's host and account | "running as a non-elevated local account" | Not a test; the statement it makes is unchanged |

**The hostname is now absent from the entire working tree** — not replaced at
export time, absent at source.

---

## 4. Verification of the candidate

Built 2026-12-18 from `067b9554e24b6c11f8fe7595d2ebf01e4e0618b2`, with
`--repo-url https://github.com/Veltris-Lab/Veltris-Public` — **provisional and not
approved for publication** (§6.1).

| | |
|---|---|
| Location | `veltris-launch-backup/2026-12-18-public-candidate/snapshot/`, under the operator home |
| Files / bytes | **1,063 / 17,411,018** (1,070 exported, 7 excluded) |
| Tree digest | `e2dc5996330742b4e3aa08c76c8745a195db1017bf308398f37882f998e1048d` |
| Manifest SHA-256 | `158c7d07047ec9bd771221c83e032d9c4348ecf6ff7b25bb1cfce69ffa15d965` |
| Sanitized | **no — byte-faithful to the commit.** Unlike the audit package, nothing is rewritten at export |
| **Builder exit** | **1** |

```
PASS  forbidden-files   no wallet, key, node-data, log or build-output file names
PASS  executables       no ELF, PE or Mach-O files
PASS  private-keys      no private-key contents; 2 reviewed exception(s) in 1 file
PASS  placeholders      none left (substituted with the provisional URL)
FAIL  identity-scan     6 file(s) name this machine, its user, or a commit author
```

### 4.1 The candidate FAILS, and that is the result

**It is not publishable as it stands and is not presented as if it were.** The
placeholder check now passes, which is what resolving the URL was for; the
identity scan fails on **six files that carry genuine host paths at source**:

| file | categories |
|---|---|
| `docs/release/Harness-Dependency-Inventory-2026-12-15.md` | home |
| `docs/release/Harness-Import-Proposal.md` | home |
| `docs/release/Onion-Identity-Recovery-2026-12-15.md` | any-home, checkout, home, username |
| `docs/release/Two-Account-IPC-Setup-2026-12-15.md` | any-home, checkout, home, username |
| `harness/tests/build-provenance.test.mjs` | any-home, checkout, home, username |
| `tests/harness_guard.rs` | any-home, home, username |

**Why the audit package passed and this does not.** The sanitized package ran a
`--sanitize` hook that rewrote 13 lines in 8 files **at export**. A public
repository must not be built that way: a tree rewritten at export is not
reproducible from any commit, which is the opposite of what a public repository
is for. So these six must be **fixed at source** — four are host paths in prose
and two are test code where the fix must not weaken the test.

That work is not done, and until it is, this candidate's verdict stands as
**FAIL**.

### 4.2 No archive was produced

The builder does not archive, and **a failing tree was not packaged**. There is
therefore no candidate ZIP digest to report. One will be produced when the
verdict is PASS, by the entry-by-entry `ZipArchive` recipe — **never
`Compress-Archive`**, which writes backslash path separators that `unzip`
refuses (proven again by this rescan: every one of the 16 historical cycle
archives is unreadable to `unzip` for exactly that reason).

---

## 5. Identity, infrastructure and credential sweep

Independent of the screens, over the candidate tree:

| check | result |
|---|---|
| Machine hostname | **0 occurrences.** Absent at source, not replaced at export |
| Private-key contents | **PASS**, 2 reviewed exceptions in 1 file, both the detector's own synthetic vectors |
| Executables | **PASS** — no ELF, PE or Mach-O |
| Forbidden names | **PASS** — no wallet, key, node-data, log or build-output names |
| Author identities | **Structurally impossible.** The builder exports with `git archive`; no `.git`, ref, reflog or author record is copied |
| Repository placeholders | **PASS**, substituted in 8 files |
| Reviewed exceptions | 7, all digest-keyed, all resolving — the one line that moved (`transport.rs` 150 → 161) still matches, because the key is the line's SHA-256 and not its number |
| Scanner self-test | **59 controls passed, 0 failed** |
| Account name as a path component | **present in 6 files** — this is the FAIL above |

---

## 6. Remaining blockers

Three, and the first is the only one that needs a decision rather than work.

### 6.1 BLOCKING — the public repository's URL and identity

The builder resolves `https://github.com/Veltris-Lab/Veltris-Public` from `--repo-url`. **No
public repository URL has been approved.** The only real GitHub URL anywhere in
the tree is the **private** remote, and making that repository public would
publish the history this plan exists to avoid publishing — so the public
repository must be a different one.

The candidate below was built with a **provisional** URL so that the placeholder
check could run and pass. Rebuilding with a different URL is deterministic and
takes minutes, and changes only the files that carry the URL.

The same decision carries the **commit identity** for the single initial commit:
a name and an address under which the public history begins. The project address
that appears in 87 private commits is one option and is not assumed here; no
contact detail has been invented.

### 6.2 BLOCKING — the public status text is wrong in the tree

The repository's own status claims are inaccurate in the same way the public
issue being corrected is:

| where | says | actually |
|---|---|---|
| `README.md:10` | badge: *"public testnet: not launched yet"* | launched 2026-11-04 |
| `README.md:18` | *"is being prepared"* | ran, mined one block, stopped 2026-12-05 |
| `README.md:81` | *"Pre-release, preparing the public testnet launch"* | as above |
| `CONTRIBUTING.md:3` | *"no mainnet and no public testnet yet"* | no mainnet is right; the rest is not |

These lines are **in the candidate tree**. Publishing it before they are
corrected would publish a false status at the same moment the project publishes a
correction to a false status elsewhere. The corrected wording belongs with the
founder-mining disclosure and the status correction, which are drafted and
awaiting approval —
[`Testnet-Recovery-Readiness-2026-12-17.md`](Testnet-Recovery-Readiness-2026-12-17.md) §6.

**This document does not change them.** Public status statements were reserved for
the owner's approval.

### 6.3 Not blocking, but do it first — the historical privacy rescan

[`Historical-Privacy-Rescan-Plan.md`](Historical-Privacy-Rescan-Plan.md) is
written, read-only and **not executed**. The privacy screens have only ever run
on trees; **every frozen review package from cycles 10 to 27 was screened by
nothing at all**, because the review freezer invokes neither screen. If one of
those discloses something, it is better known before the world is invited to read
the project.

---

## 7. What is preserved, unchanged

| | |
|---|---|
| Accepted audit package | `0b8c3415562e9939774a20d689802b3a539ad01d990e20139761695242880e85` — untouched |
| Frozen audit candidate | `veltris-launch-backup/2026-12-16-audit-candidate/` — 2,143 files, 0 writable, content digest `5b9168bf…` |
| Git bundle, all refs | `veltris-cycle28-2026-12-17.bundle` — verified by restoring and matching all 27 refs object-id for object-id |
| Superseded builds | preserved separately, each with its own content digest |

**The one copy problem is unchanged.** All of it is on one volume, 97% full. See
[`Cycle28-Preservation-And-Backup-Plan.md`](Cycle28-Preservation-And-Backup-Plan.md).
