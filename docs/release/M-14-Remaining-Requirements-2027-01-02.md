# M-14 — what is actually left before participant spending is enabled

This answers one question and no other: **which independent review and which
authorizations remain before participant spending may be turned on.** It
proposes nothing, asks for no new development, and does not reopen the scope.
The implementation and its evidence stay exactly where they are.

The short answer is **four requirements, none of them code**: one independent
review, and three decisions that are the owner's. There is also one technical
measurement still outstanding, which is mine and which does not unblock
anything — it is at the end, named honestly rather than counted as a blocker.

---

## 0. The state of the thing being gated

| | |
| --- | --- |
| branch | `m14/participant-spending-2027-01-01`, isolated, not merged into any candidate |
| `PARTICIPANT_SIGNING_ACCEPTED` | **`false`**, `src/econ_node/send_attribution.rs:66` |
| is that defended? | yes — `send_attribution.rs:540` asserts the shipping value *is* `false`, so flipping it fails a test rather than passing quietly |
| what the constant does | `signing_trust()` forces `Disabled` while it is false, and `SigningPolicy::from_config` refuses an enabling configuration outright (`send_boundary.rs:653`) |
| focused acceptance | run 53148742929 at `ec4a1dd`, five of five jobs |
| evidence record | [M-14-Acceptance-Evidence-2027-01-01.md](M-14-Acceptance-Evidence-2027-01-01.md) |

So "enabling participant spending" is a source change plus a merge plus a
deliberate test edit. It cannot happen by drift.

---

## 1. The independent review requirement — exactly one, and it is M-11

Cycle 18's signing-trust review, §5 item 4, states it:

> **Independent review before it ships.** Whatever is built for 1–3 is a new
> authorization scheme and the directive requires it be reviewed, not merely
> tested here.

That is the whole of the review requirement, and it is **M-11**: independent
human security review. Nothing about it has been satisfied.

What specifically remains unverified without it:

- **The authorization scheme itself.** Who may ask the node to sign, how the
  node decides, and what the refusal paths are. This is new design, not a
  variation on something already reviewed.
- **The confirmation protocol.** That a code shown on the node's own terminal
  and typed back establishes that a person approved *this* transfer and not
  another one.
- **The boundary's failure modes.** The tests exercise the refusals that were
  thought of. A reviewer's job is the ones that were not.
- **The threat model as a whole**, across the key store, the IPC surface and
  the confirmation surface together, rather than each in isolation.

**What does not satisfy it, stated plainly:** the focused acceptance run, the
fuzzing, this document, any review I perform, and any further testing on this
computer. AI-assisted review is not an independent human audit, and the hosted
runners are not independent reviewers. The volunteer security-review invitation
and its reporting channel stay open; nobody has taken it up.

---

## 2. The authorization requirements — three, all the owner's

These are Cycle 18 §5 items 1–3, which open with "These need the operator; more
code here cannot reach them."

### A1 — Whether Model 1 ships before mainnet

> **Whether Model 1 ships before mainnet** — Cycle 17's recommendation is that
> it must, because "the wallet is as safe as the participant's Windows account"
> is not an acceptable statement for a 40,000,000 VLTR supply. The cost is an
> account, a service install, ACL setup at install time, and a confirmation step
> in the daily flow.

Undecided. It determines whether what exists is the final architecture or an
interim one, so it comes first: deciding it after a review would waste the
review. The measurement behind the recommendation is
`fs_atomic_win_tests::w137` — a same-account process opened the node with
`PROCESS_ALL_ACCESS` and only System pid 4 was refused. **A same-account process
is not a security boundary.**

### A2 — Whether the terminal confirmation surface is sufficient

> **The confirmation surface** (§2.3) — the strong form is a separate window
> station/desktop and needs design and usability work.

What exists is the `/dev/tty` form: the code is shown on the node's own
terminal, and a process on the same account could read that terminal, which is
why `Boundary::bind` refuses an allow-list naming the node's own account
(SB011). Whether the terminal form is accepted for participant spending, or the
strong form is required, is a decision — and if the strong form is required, it
is design work that does not exist yet.

### A3 — The explicit authorization to enable it

Separate from A1 and A2, and separate from the review. Standing instructions are
to maintain `PARTICIPANT_SIGNING_ACCEPTED = false`, not to enable participant
signing until the integration is explicitly authorized *and accepted*, and not
to merge the isolated branch into the distribution candidate automatically. None
of that has changed, and nothing in this document changes it.

**Order.** A1, then the review, then A2 if the review does not reopen it, then
A3. The review must come after A1 because A1 can change what there is to review.

---

## 3. What is NOT outstanding

A list of blockers is only useful if it is not padded.

- **Cycle 18 §5 item 2 — "a host with a second account on which the inverted
  queue rule can be developed and its refusal path exercised".** Withdrawn by
  design, not met by a fixture: under `authenticated-boundary` a request found
  in the queue is refused outright, because directory permissions establish
  which account may write there and nothing establishes which process did. There
  is no inverted rule left to exercise. Recorded here so it is not re-counted.
- **The second principal on Linux.** Met — `veltris-b`, named over
  `SO_PEERCRED`, on hosted Linux.
- **Items 2–6 of the completion scope.** Obtained; see the evidence record.

---

## 4. The one technical item still open, which is mine

`src/win_sign_ipc_tests.rs` says so in its own header:

> It does not prove that the kernel denies a different non-privileged account at
> the pipe's DACL, because no second account exists here to be denied. That is
> an open requirement, not a passing test.

The tests that exist compare principals and watch a real connection be refused,
and one of them asserts the two principals are genuinely different SIDs — but
every process in them runs as the same account, so the kernel's own denial at
the DACL is reasoned about rather than observed.

**"No second account exists here" is true of this computer and false of hosted
Windows CI.** `ci.yml` creates `vxtest`, `focused.yml` creates `vxpack`, and
`testnet-release.yml` now creates `vxrel` — genuinely different non-privileged
local accounts, each started with `Start-Process -Credential`. The measurement is
therefore reachable on free hosted infrastructure; it has simply not been done.

The Linux end-to-end control shows the pattern it would follow
(`tests.rs:27698`): `#[ignore]` by default, naming the second account in
`VELTRIS_SB_SECOND_ACCOUNT`, and **failing rather than skipping** when the
preconditions are absent, because a skip looks exactly like a pass. That control
is `#[cfg(unix)]`; the Windows equivalent does not exist.

**It is not a blocker, and I am not presenting it as one.** Closing it would move
a reasoned claim to a measured one, which is worth doing. It would not move
M-14, because §1 gates M-14 regardless of how many more controls pass here. It
is listed because it is the last item on this page that is mine rather than
somebody else's, and leaving it unnamed would misrepresent the remainder as
entirely external.

---

## 5. Related

- [M-14-Completion-Scope-2026-12-31.md](M-14-Completion-Scope-2026-12-31.md) — the bounded scope
- [M-14-Acceptance-Evidence-2027-01-01.md](M-14-Acceptance-Evidence-2027-01-01.md) — what was obtained, and the one item that was not
