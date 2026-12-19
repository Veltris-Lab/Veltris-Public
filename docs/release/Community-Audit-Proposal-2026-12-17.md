# A community-audited mainnet — formal proposal

Prepared 2026-12-17 at the project owner's request, to evaluate a mainnet
security strategy that does not require paying a commercial audit firm.

**Nothing in this document changes anything.** M-11, M-22 and every other launch
criterion stand exactly as written. No source is published, no genesis altered,
no testnet restarted, no mining activated, no mainnet launched. This is a
proposal to be accepted, rejected or amended by the owner.

**Two things this document refuses to do**, because the owner's instruction
named them and because they are the two ways this strategy fails:

* It does not remove or weaken a security gate, silently or otherwise.
* **It does not claim that publishing source code is an audit.** Publishing is a
  precondition for a community audit. It is not the audit, and a repository with
  stars and no written review satisfies nothing.

---

## 0. The short answer, before the detail

| question | answer |
|---|---|
| Can source be published safely? | **Yes — but not this repository.** A screened snapshot published as a *fresh* repository with no prior history. §1 |
| Can volunteers review the ten areas? | **Seven of ten, from source alone.** Three need hardware or specialist economics and are the project's own problem either way. §2 |
| Can reviewer independence be established? | **Yes, and more cheaply than for a firm** — there is no premine, so no reviewer can hold a pre-genesis stake. §3 |
| Can vulnerabilities be triaged privately? | **Yes, and it is the same channel M-16 already requires.** Publishing the repository is what unblocks it. §4 |
| Can a community report satisfy M-11 **unamended**? | **On its text, yes.** M-11 says "a third party", not "a firm" and not "paid". But the evidence burden is **higher**, not lower. §6 |
| Is an amendment needed? | **Not as the first move.** A standalone amendment proposal exists, is not recommended, and is not adopted. §7 |
| Does M-22 depend on the audit decision? | **No. It never did.** The 90-day clock and ten operators are independent of funding and should start now. §8 |

---

## 1. Publishing the source safely

### 1.1 The finding that decides this: publish a snapshot, not this repository

**This repository cannot be published as it stands, and screening the files
does not fix it.** Three measured facts:

1. **306 of 393 commits carry a personal e-mail address** as the author
   identity; the remaining 87 carry a project address. This document reproduces
   neither: an earlier draft quoted the project one and **the identity screen
   flagged it**, which is precisely the point being made. Commit metadata is not
   file content, so no content screen touches it.
2. **The hostname of the development machine is in the live tree at `HEAD`**, in
   `docs/release/mainnet-readiness/05-Local-Verification-Order.md` and
   `src/win_sign_ipc_tests.rs`. It entered in `c985bf0` (2026-12-15) and is in
   every commit since. The *sanitized package* replaces those two lines; the
   *repository* does not.
3. **The privacy screens have only ever run on trees, never on history.** Every
   frozen review package from cycles 10 to 27 was screened by nothing at all —
   the review freezer invokes neither screen — and the rescan plan for them is
   written, read-only and **not yet executed**
   ([`Historical-Privacy-Rescan-Plan.md`](Historical-Privacy-Rescan-Plan.md)).

Rewriting history would fix (1) and (2) and is **forbidden by the owner's
standing instruction**, besides changing every commit id and invalidating every
provenance record that names one.

**So: publish a screened snapshot as a new repository with a single initial
commit under the project identity.** This is not a workaround — it is what the
snapshot tooling already assumes. The manifest's own human checklist says *"the
first public commit uses the project identity and a +0000 date"* and *"build,
docs check and privacy-safe release build run from the new repository's own
checkout (its commit hash differs from this one)"*.

### 1.2 What the screening already does, and what it misses

The sanitized package
(`0b8c3415562e9939774a20d689802b3a539ad01d990e20139761695242880e85`,
1,054 files) is the worked example. Against it:

| check | result |
|---|---|
| forbidden file names (wallet, key, node data, logs, build output) | PASS |
| executables (ELF, PE, Mach-O) | PASS |
| private-key contents | PASS, 2 reviewed exceptions in 1 file |
| identity scan | PASS, 1,054 clean, 5 reviewed exceptions in 4 files |
| repository placeholders | **FAIL — 6 files name `https://github.com/Veltris-Lab/Veltris-Public`** |

Independent sweeps of that tree: **zero** occurrences of the hostname, **zero**
files naming the account as a `Users/` or `home/` path component, and the only
two `-----BEGIN` strings are the private-key detector's own test vectors.

**Three things publication still requires, none of them hard:**

* **Resolve the placeholder FAIL.** It is deliberate — no `--repo-url` was
  passed because no public repository exists. Publishing supplies the URL and
  the check turns PASS. This is the one blocking item.
* **Two residues the screen cannot see.** Two lines still read `<host>\User`:
  `src/win_sign_ipc_tests.rs:899` and
  `docs/release/mainnet-readiness/05-Local-Verification-Order.md:50`. The
  machine is gone; the account label is not. Decide whether to leave them.
* **Run the historical rescan first, read-only.** If a previously approved
  snapshot discloses something, it is better to know before inviting the world
  to read the repository.

### 1.3 Infrastructure identifiers — what is actually in there

Swept, not assumed:

* **No routable IP addresses.** Nine IPv4 literals survive filtering and every
  one is an obvious fixture (`1.2.3.4`, `9.9.9.9`, and `999.1.1.1`, which is not
  a valid address at all).
* **Five `.onion` names.** Two are synthetic. One, `g4ndd…`, is the project's
  **advertised** onion service and appears only in the two onion-identity
  documents — an advertised address is public by design, but the service is
  unreachable and its secret unrecovered, so decide whether to publish it as
  dead, retire it, or annotate it.
* One, `pg6mm…`, appears in seven source files and **all of them are inside
  `#[cfg(test)]` or `#[cfg(all(test, feature = "experimental-ap1"))]`
  modules** — it is a fixture, chosen because `Endpoint::parse` verifies the v3
  checksum and an invented name would make every test pass for the wrong
  reason. **Whose onion is it?** The comment says it was taken from the approved
  source rather than invented. Before publication, confirm it is the project's
  own or replace it with a self-generated name whose key the project holds.
  Publishing a third party's hidden-service address in a test fixture is a small
  thing that is entirely avoidable.

### 1.4 What stays out

The seven private operational records already excluded stay excluded —
point-in-time accounts of runs on the project's own machines and of the closed
private beta. They are listed in the manifest, so a reader can see that
something was removed and why. **Exclusion is visible; silent removal is not.**

Never published: the Git bundle (author e-mail addresses), the byte-faithful
frozen candidate (names the development machine in eight files), wallet files,
node data, and the onion secret.

---

## 2. How volunteers would review the ten areas

### 2.1 What a volunteer can do from source alone — seven of ten

| # | area | reviewable from source? |
|---|---|---|
| 1 | Consensus and block validation | **Yes.** Twelve change-controlled modules, a published spec and errata to read them against |
| 2 | Emission, difficulty and mining | **Yes for correctness** — terminal emission is an arithmetic claim anyone can check. **Economics needs a specialist** |
| 3 | Cryptography and wallet security | **Yes.** ed25519 usage, Argon2/XChaCha20-Poly1305, RNG sources, key lifetime |
| 4 | Transaction signing, replay, recovery | **Yes.** Sighash, chain-id binding, mempool admission |
| 5 | Persistent storage and durability | **Logic yes, durability no.** Torn writes need a sacrificial host |
| 6 | P2P and network isolation | **Yes.** Three wire modules, static bootstrap, Tor-only mode |
| 7 | RPC authentication and HTTP transport | **Yes**, and the `tiny_http` defects are already measured and documented |
| 8 | Windows signing isolation and IPC | **No.** Needs a Windows host with admin and two local accounts |
| 9 | Reproducible builds and provenance | **Yes.** Pinned toolchain, committed lockfile, a comparator that ships |
| 10 | Known unverified requirements | **Yes** — it is a written register |

### 2.2 What the project must supply for any of it to happen

* **A reproducible build.** Rust 1.97.0 pinned, `Cargo.lock` committed, so a
  reviewer's build matches. Already true.
* **The specification and its errata**, so implementation is read against stated
  intent rather than guessed at.
* **The known-issues register, unedited**, so nobody spends a weekend
  rediscovering what the project already published against itself. This is the
  single highest-value thing a volunteer programme can offer: *we have already
  told you where the bodies are; go find the ones we missed.*
* **A live testnet to attack.** Reading code finds different bugs than running
  it. This is an argument for restarting the testnet (§8) on its own merits.
* **Per-area review briefs** — one page each, naming the files, the threat the
  area is supposed to resist, and what would count as a finding. A volunteer
  with four hours and no brief reads `main.rs` and leaves.

### 2.3 The three the project cannot delegate

Areas 8 and 5's durability half, plus area 2's economics, will not be covered by
volunteers. They need, respectively: a Windows host with administrator rights and
two disposable accounts; roughly 11 GB of sacrificial storage with host I/O
caching disabled; and someone who models miner incentives for a living.

**The first two are already on the project's own list as A1 and A4** — local
technical work, no outside party required, blocked on elevation and disk space.
They are not audit-funding problems and never were. **Doing them is the price of
the community route**, because there is no firm to hand them to.

---

## 3. Independence, qualifications, conflicts and scope

### 3.1 Independence is easier here than for a firm — because of the fair launch

The Fair-Launch Policy commits to **no premine, no founder allocation, no hidden
allocation**, and a genesis block containing no transactions. **So no reviewer
can hold a pre-genesis stake, because nobody can.** The usual
blockchain-audit conflict — the auditor holds the token — cannot arise before
launch.

**But that same policy forecloses paying reviewers in coin.** An allocation to
fund a bounty would have to be *separately and publicly adopted* and would be a
change affecting fairness. **A bounty must therefore be paid in money or not at
all.** This is the clearest cost consequence of the fair-launch commitment and it
should be understood before anyone promises a reward.

### 3.2 The independence rules to adopt

1. **No reviewer reviews their own code.** Anyone who contributed to an area is
   ineligible to be its reviewer of record. They may comment; they cannot attest.
2. **Named accountability.** A reviewer of record is a real identity or a stable
   pseudonymous identity with a verifiable history and a signing key. Anonymous
   findings are welcome and triaged; **an anonymous reviewer cannot be the
   reviewer of record for an area**, because M-11 needs an attributable "a third
   party has audited".
3. **Written conflict-of-interest disclosure**, before review begins, covering:
   employment or contracting by the project or a competitor; any allocation,
   grant or expected payment; **intent to mine at launch**, which is the real
   post-genesis conflict — a reviewer who finds a consensus weakness and plans to
   mine has an incentive not to report it; and any prior involvement in the code.
4. **No gatekeeping by credential.** Qualification is demonstrated by the review:
   reproduction steps, a failing test, a concrete attack. A CV is not evidence
   and a famous name is not either.
5. **Scope documented per area, in advance**, and the reviewer states what they
   did **not** look at. An audit's value is in its stated limits. "I read the
   difficulty adjustment and did not look at storage" is more useful than a
   general assurance.

### 3.3 Qualification, concretely

Admit a reviewer of record for an area when they have produced, on the public
testnet or against the published source, **one reproducible finding or one
substantive written analysis of that area with a committed test**. This is the
same bar the project applies to itself and it costs nothing to administer.

---

## 4. Private triage before coordinated publication

### 4.1 The channel already exists on paper, and publishing unblocks it

`SECURITY.md` states it plainly: the repository is **private**, there is **no
public confidential reporting channel yet**, and the intended channel is
**GitHub private vulnerability reporting on the public repository once it
exists**. So the community strategy does not need a new mechanism. **It needs the
repository that the planned mechanism was always going to live on.**

This is also **M-16** — "a security contact is published and monitored; a report
has been received and processed end-to-end at least once (a drill counts)".
Publishing the source advances M-16 as a side effect.

### 4.2 The triage process to adopt

1. **One intake**: GitHub private vulnerability reporting, plus a published
   address for reporters who will not use GitHub. Both monitored by a named
   person with a stated response target.
2. **Acknowledge within a stated window**, publicly committed. A channel nobody
   answers is worse than none, because it looks like one.
3. **Severity rated against a methodology adopted *before* the first report.**
   Whoever will write the fix does not rate the finding. This is the single most
   gameable point in the whole process: M-11 turns on "all Critical and High",
   so the severity rating *is* the gate, and a project that rates its own
   findings controls its own gate.
4. **Embargo by default** until a fix ships, with a stated maximum — the reporter
   may publish after it expires whatever the project's state. An open-ended
   embargo is how community goodwill dies.
5. **Each finding gets a regression test committed with the fix**, referenced by
   finding id. The project already works this way; M-12's record names a commit
   per finding.
6. **Run the drill.** Submit a synthetic report through the real channel and
   process it end to end. That closes M-16 and proves the pipeline before a real
   one arrives.

---

## 5. Publishing the report and proving the fixes

### 5.1 What gets published

One consolidated **community audit report**, not a pile of issues:

* every finding, with severity against the stated methodology, reproduction, and
  the reviewer of record who found it;
* **per area, who reviewed it, what they covered, and what they did not**;
* findings the project disputes, with both positions stated;
* the commit that fixes each Critical and High, and the test that proves it;
* **a re-test attestation by someone who did not write the fix**, naming what
  they re-ran;
* the direct statement M-30 requires: whether **any key can mint, freeze, censor
  or upgrade**.

### 5.2 Demonstrating the fixes — the easy half

Regression evidence is the part this project is already good at. M-12's existing
record names a commit per finding (C-1 in `0988bde`, C-2 in `37d4cfb`, H-1
through H-7 each with its own). The same shape, with public finding ids and
public tests, satisfies "fixed and regression-tested" with no new machinery.

**The honest caveat:** the project has repeatedly had tests that passed while
the thing they claimed to check was not running — the provenance suite's eight
strongest controls do not run at all on the current host, and a sanitizer broke
a security assertion that only failed because it was executed rather than read.
**A community process must therefore require that a re-test be *run and shown*,
not asserted.** That is a standard this project has learned the hard way and
should impose on itself in public.

---

## 6. Can this satisfy M-11 without amendment?

### 6.1 The text

> A third party has audited consensus, storage, cryptography and networking; the
> report is published; all Critical and High findings are fixed and
> regression-tested

**It says "a third party". It does not say a firm, a company, a commercial
auditor, or a paid engagement.** Nothing in M-11 requires money to change hands.

For the record: the project's own `Launch-Critical-Split-2026-12-15.md` row B1
describes M-11 as *"a third-party firm engaged **and paid**"*. **That phrasing is
the project's gloss, not the criterion**, and it is exactly the drift this
proposal has to catch. The criterion is the criterion.

### 6.2 So the answer is yes — with four conditions that make it harder, not easier

A volunteer audit satisfies M-11 **unamended** when all four of these hold:

1. **Coverage of the four named areas is attributable.** M-11 says *a* third
   party. The reading that does not weaken it: each of consensus, storage,
   cryptography and networking has **at least one named, independent reviewer of
   record who attests to what they covered**, and the result is published as one
   consolidated report. A crowd is not a person, and an aggregate of shallow
   reads is not an audit of an area.
2. **Severity is rated by someone who is not fixing it**, against a methodology
   adopted in advance (§4.2.3).
3. **Every Critical and High is fixed with a committed test, and the re-test is
   run and shown** by someone other than the author of the fix (§5.2).
4. **The published report states its limits** — what was not reviewed, and by
   whom nothing was reviewed.

Note what this does **not** cover. M-11 names four areas; the RFP scopes **ten**.
Areas 8 (Windows IPC) and 9 (provenance) are outside M-11's four and may be
reviewed or not without affecting it — but **M-30 is delegated to M-11 by name**,
so the privileged-key statement must come from the audit regardless.

### 6.3 Evidence that would be necessary

* The adopted severity methodology, published before the first report.
* Per-area: reviewer of record, conflict disclosure, scope statement, dates.
* The consolidated report, published by the project, in full.
* Per Critical/High: finding id → fix commit → test → independent re-test record.
* The M-30 statement, attributable to named reviewers.
* The M-16 channel live, with at least one report processed end to end.
* A reproducible build any reader can repeat.

### 6.4 Where it is genuinely weaker than a firm, stated plainly

* **No obligation to finish.** A firm under contract delivers or breaches.
  Volunteers stop when life intervenes, and **coverage can silently end
  halfway** — which looks identical to coverage that completed, unless scope
  statements are mandatory.
* **No liability and no reputational stake** behind a negative finding.
* **The hard, unglamorous areas go unreviewed.** Nobody volunteers to disable
  host I/O caching and pull the plug 200 times.
* **Adverse selection on attention**: consensus gets ten readers, the storage
  layer gets none.

---

## 7. If an amendment is wanted anyway

It is not recommended and it is not adopted. A standalone proposal exists so the
option is documented honestly rather than taken by drift:
[`M-11-Amendment-Proposal-2026-12-17.md`](M-11-Amendment-Proposal-2026-12-17.md).
It describes the amendment, what it would cost in assurance, and why §6's
unamended route is preferable.

---

## 8. The testnet and M-22, independently of the audit decision

**M-22 has never depended on the audit, and the project's own analysis already
says so**: `Launch-Critical-Split-2026-12-15.md` puts B4 (M-22) *in parallel*
with B1 (M-11) on the critical path.

M-22: **≥90 consecutive days with ≥10 independent operators, surviving at least
one reorg, one upgrade and one seed outage.** Current state: **0 days, 0
independent operators, none of the three survival events.** The clock reads zero
and cannot be compressed, which makes it the **longest pole** — longer than any
audit, volunteer or paid.

What that implies, bluntly: **every day the testnet stays down is a day M-22
cannot start**, whatever happens with the audit. The decisions are the owner's,
and they are:

1. **Restart the public testnet** — not authorized here, and the precondition for
   everything else in this section.
2. **Recruit ten independent operators.** Ten other people, running their own
   nodes, for three months. This is the real work and it is not technical.
3. **Independent seeds (M-23).** `DEFAULT_SEEDS` is empty and that emptiness is
   the whole bootstrap guarantee; at least three geographically distinct seeds on
   independent infrastructure.
4. **Exercise the three survival events deliberately** — a reorg, a rolling
   upgrade, a seed outage. Waiting for them to happen is not a plan, and M-04 and
   M-05 need a real fork and a rolling upgrade on testnet anyway, so the work
   is shared.
5. **Note the irony and use it**: a running testnet with ten operators is also
   the best recruiting ground for volunteer reviewers, and the only place area
   5's and area 6's bugs will actually show.

A community audit and M-22 are therefore **mutually reinforcing**, and M-22
should start first because it is the one that cannot be hurried.

---

## 9. The three strategies compared

| | **Volunteer community audit** | **Sponsored professional audit** | **Explicitly unaudited mainnet** |
|---|---|---|---|
| **Cost** | No fee. Real cost in owner time: briefs, triage, co-ordination, and the A1/A4 work nobody else will do | Substantial. Quotes not yet obtained; the inquiry to three firms is drafted and unsent | None |
| **Satisfies M-11?** | **Yes, if §6's four conditions hold** | **Yes**, by the route the criterion was written for | **No.** M-11, M-12 and M-30 stay open |
| **Time to a report** | Unbounded. No contract, no delivery date | Weeks to months after engagement, with a committed date | n/a |
| **Coverage certainty** | **Weak.** Attention goes where it is interesting; silence is indistinguishable from completion without mandatory scope statements | **Strong.** A scope is contracted and a firm reports against it | None |
| **The three hard areas** | Project must do them itself | Can be contracted — and the drafted inquiry asks each firm explicitly whether it takes them | Not done |
| **Accountability for a wrong "clean"** | Reputational only | Contractual and professional | None |
| **Transparency** | **Highest.** Public by construction, including findings the project dislikes | High, if publication is a term — it is, in the drafted RFP | n/a |
| **Community ownership** | **Highest, and this is the point.** Reviewers become stakeholders | Low. Assurance is bought, not shared | Low |
| **Honest framing at launch** | "Independently reviewed by named volunteers; here is the report and what it did not cover" | "Audited by *firm*; here is the report" | **"Unaudited. Here is everything we know is wrong."** |
| **Main failure mode** | **Coverage theatre** — a stack of shallow reviews that tick a box nobody attacked | Cost, and a scope narrowed to fit a budget | Users lose funds to a defect a review would have found |

### 9.1 On the third option

An explicitly unaudited mainnet is **not dishonest if it is explicit**, and it is
not available here: M-11, M-12 and M-30 are mandatory criteria and the build
refuses `--network mainnet`. Choosing it means amending three gates and saying so
on the front page of the project. It is listed because the owner asked for the
comparison, not because it is a candidate.

### 9.2 A hybrid worth considering

The strategies are not exclusive. The cheapest route that keeps assurance:

* **Volunteer review for the seven areas volunteers can cover**, under §§2–5.
* **The project does A1 and A4 itself** — they are blocked on elevation and
  about 11 GB of disk, not on money.
* **One narrow paid engagement, if anything is paid**, scoped to what volunteers
  demonstrably did not cover after a stated period — most likely the PoW and
  emission economics. A scoped review of one area costs a fraction of ten.
* **A funded bug bounty only if it can be paid in money.** The Fair-Launch Policy
  forecloses paying it in coin without a separately and publicly adopted
  allocation (§3.1).

This keeps "no mandatory commercial audit expense" true while refusing to
pretend that nobody needs to look at the parts nobody wants to look at.

---

## 10. What the owner would need to decide

Nothing below is done or authorized.

1. Approve publishing a **screened snapshot as a new repository** — not this one.
2. Authorize running the **historical privacy rescan**, read-only, first.
3. Resolve the **`--repo-url` placeholder** by naming the public repository.
4. Decide the two `<host>\User` residues and the **fixture onion's provenance**.
5. Adopt the **severity methodology** and the **independence rules** (§§3–4).
6. Name the person who **monitors the reporting channel** and run the M-16 drill.
7. Decide whether anything is **paid at all**, and if so what (§9.2).
8. Decide **when the testnet restarts** — the gate on M-22, independent of all of
   the above.
