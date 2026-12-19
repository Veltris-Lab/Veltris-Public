# Ready-to-send auditor inquiry

**Nothing in this file has been sent.** It is a draft for the project owner to
send. Square brackets are the only placeholders; everything else is accurate as
written and needs no editing before it goes out.

Send this first, not the RFP. It is short enough to get a reply, and it states
the three things that decide whether a firm will even quote: the language, that
it is not a fork, and that it is not EVM.

---

**Subject:** Protocol audit enquiry — from-scratch Rust PoW L1, pre-mainnet,
frozen commit

Hello,

We are looking for an independent security audit of a proof-of-work Layer 1
written from scratch in Rust. Before we send you a full RFP I want to check this
is work you take, because it is not a smart-contract engagement and not an EVM
chain.

**What it is.** Veltris: 209,001 lines across 193 files, no forked codebase.
Custom proof of work (`veltrishash`), ASERT difficulty, ed25519 signatures, a
custom P2P wire protocol, and our own chain store. Fixed supply of 40,000,000,
100 initial block reward, halving every 210,000 blocks. There are no smart
contracts and no VM.

**What we want audited.** Ten areas: consensus and block validation; emission,
difficulty and mining; cryptography and wallet security; transaction signing,
replay and recovery; persistent storage and durability; P2P and network
isolation; RPC authentication and HTTP transport; Windows signing isolation and
authenticated IPC; reproducible builds and release provenance; and a written
list of our own unverified operational requirements.

**Where we are.** A single commit is frozen with a pinned toolchain (Rust
1.97.0) and a committed lockfile, so your build will match ours. A public
testnet launched and is currently down. Mainnet has not launched and our own
release criteria will not let it, because they define the audit as done only
when the report is published and every Critical and High finding is fixed *and
regression-tested*. We are not shopping for a certificate.

**Three things you should know before quoting**, because they are the parts we
could not finish ourselves and they may change your estimate:

1. Three legacy HTTP services still run on a library whose request handling we
   have measured as vulnerable — one connection declaring a gigabyte body and
   sending nothing produced total denial of service, and stalled connections
   grew process threads without bound and held them after the attacker
   disconnected. They bind to loopback and nothing starts them. We have not
   fixed them.
2. Our Windows IPC caller-identity check has thirty passing tests and **none of
   them crosses an account boundary**. A server reporting its own identity
   instead of the caller's would pass all thirty. We could not run the real test
   for environmental reasons.
3. We have **no power-loss durability evidence at all**, and we have explicitly
   rejected VM snapshot reversion as a substitute.

We publish the report in full, including findings we dislike. We will send a
written register of everything else we already know is wrong or untested, so you
do not spend budget re-deriving it.

Eight questions, and short answers are fine:

1. **Availability.** When could a first phase start, what dates would you hold,
   and how long will you hold a slot while we finish contracting?
2. **Cost and payment milestones.** Roughly what would a first phase run, in
   person-weeks or in currency; what drives it up or down on a codebase this
   size; and what milestones do you invoice against — kickoff, draft report,
   final report, re-test?
3. **Proof-of-work and custom cryptography experience.** Prior audits of
   **non-forked, from-scratch consensus**, of **proof of work rather than proof
   of stake**, and of **custom cryptographic constructions** — here a custom
   hash (`veltrishash`), ASERT difficulty, ed25519 usage, and an
   Argon2 / XChaCha20-Poly1305 wallet format. Named engagements are better than
   a capability list; public reports are better still.
4. **Rust node, P2P, wallet and storage coverage.** Are all four inside your
   practice — the node itself in Rust, the custom P2P wire protocol, wallet key
   handling at rest and in memory, and the chain store's crash consistency? If
   any is not, say which, and whether you subcontract it or decline it.
5. **Windows signing isolation.** Do you take area 8 — a named-pipe trust
   boundary whose **caller-identity check has thirty passing tests, none of
   which crosses an account boundary**? Verifying it needs a Windows host with
   administrator rights and two local accounts. Please say explicitly whether
   this is **included, excluded, or priced separately**; it is the item we would
   start with and the one we most need an outside answer on.
6. **Code access and evidence you require.** How do you want to receive the
   source — we would prefer an encrypted archive over a hosted repository, since
   nothing is published. Will you sign our NDA or require yours; who inside your
   firm sees it; do you retain a copy after the engagement, and for how long?
   And what beyond the source do you need on day one: build logs, binaries,
   hosts, a test network?
7. **Report publication and remediation re-test.** We publish the report in
   full, including findings we dislike — publication is a condition of our
   release criteria, not a courtesy. Do your standard terms permit that, and on
   what notice? What does a re-test of every Critical and High cost and how long
   does it take, and will you issue a **written statement of what you
   re-tested**? A report alone does not close our item.
8. **Completion dependencies.** What do you need **from us** for the engagement
   to finish on your estimate — a frozen commit (we have one), a reachable test
   network (ours is down), a named contact (we have one), two Windows accounts,
   a Linux host, specific documentation? Say what would stall it, so we can have
   those ready before kickoff rather than discover them mid-engagement.

**Deliverables we need**, so you can price them: a written report with each
finding's severity, reproduction and recommended fix; a re-test of every
Critical and High after we fix it, with a written statement of what you
re-tested; and permission to publish the report in full. Our own release
criteria are not met by a report alone — they require the publication and the
re-test — so an engagement that stops at a draft does not close the item for us.

If a scoping call is easier than answering in writing, we are glad to do that
instead.

[ name ]
Veltris Lab
[ email ] · PGP [ fingerprint ]

---

## Notes for the sender, not part of the message

* **Do not attach any source archive to a first email.** Send one only after the
  firm confirms interest and you have an NDA or their standard terms in hand.
  Nothing has been pushed; the candidate is unpublished.
* **There are two archives, and only one of them is safe to send at all.** The
  frozen candidate is byte-faithful to the accepted commit and names this
  machine in eight files; it goes to a *contracted* auditor, under the access
  agreement, and nowhere else. The sanitized package carries no host identity
  and is the one to send once terms are in place.
  [`08-Sanitization-Ledger.md`](08-Sanitization-Ledger.md) lists every line
  that differs between them, so nobody has to take the distinction on trust.
* **Send the same text to every firm on the shortlist.** Divergent descriptions
  are how a scope quietly gets narrower with each reply.
* **Answer question 6 before you send anything.** If a firm wants the source in
  a hosted repository rather than an encrypted archive, that is a decision
  about publishing an unpublished codebase, and it is not a decision to make in
  a reply.
* Expect a shortlist of three or four firms to produce one or two real
  proposals. Sigma Prime states it responds to scoping requests within two
  business days; the others publish no response time.
* **When the archive finally goes, send its SHA-256 in the body of the message,
  not inside the archive.** The sanitized package is
  `0b8c3415562e9939774a20d689802b3a539ad01d990e20139761695242880e85`, and
  [`09-Auditor-Handoff.md`](09-Auditor-Handoff.md) is the cover document that
  travels with it. A digest that arrives only inside the file it describes
  proves nothing.
* **Never send the Git bundle.** The offline backup
  (`veltris-cycle28-f85c92c.bundle`) carries commit author email addresses.
  Neither source package carries Git history or any author identity.
