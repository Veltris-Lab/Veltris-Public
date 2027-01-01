# M-14 acceptance evidence, 2027-01-01

What this records: which items of
[`M-14-Completion-Scope-2026-12-31.md`](M-14-Completion-Scope-2026-12-31.md) §4
have been obtained, which have not, and what the obtained ones do and do not
establish. It is a record of evidence. **It authorizes nothing**, and §5 of the
scope document still applies: merging does not enable spending, and M-14 is
satisfied when participants can spend *and* that has been accepted.

## The run

Workflow `m14-participant-signing.yml`, run
[53148742929](https://github.com/Veltris-Lab/Veltris-Public/actions/runs/53148742929),
at `ec4a1dd`, branch `m14/participant-spending-2027-01-01`. Five jobs, all
`success`:

| job | platform |
| --- | --- |
| Linux — boundary, attribution, configuration | `ubuntu-latest` |
| Windows — the named pipe and the shared decision | `windows-latest` |
| Negative control — the same suite must FAIL with the gate flipped | `ubuntu-latest` |
| End to end with the gate flipped, on a disposable network | `ubuntu-latest` |
| Accounting | `ubuntu-latest` |

## Scope §4, item by item

| item | status | what establishes it |
| --- | --- | --- |
| 1. The cycle 18/19 prerequisites, met and cited by name | **NOT COMPLETE** | see below |
| 2. Focused hosted controls on both Windows and Linux | obtained | SB001–SB011, SA001–SA010, ST801–ST810, CF001–CF013, on both platforms |
| 3. A negative control that must fail differently | obtained | the negative-control job: the suite run against a scratch build with the gate flipped fails, and SA005 is among the failures |
| 4. The existing 30 `win_sign_ipc` tests still green, reused not replaced | obtained | 32 passed on `windows-latest` — the 30, plus W5001 and W5002 |
| 5. One transfer admitted end to end and the byte-identical request from a second account refused, in one run and one log | obtained | the end-to-end job, with `veltris-b` provisioned on the runner |
| 6. The refusal text and `SIGNING-TRUST.md` updated in the same change | obtained | `docs/SIGNING-TRUST.md` and the refusals in `config.rs` and `send.rs` |

### Why item 1 is not complete

`CYCLE-18-SIGNING-TRUST.md` §2/§5 and `CYCLE-19-SIGNING-TRUST.md` §4 list the
external prerequisites. They were read before this was written, as the scope
document requires. Against them:

1. **A second principal.** Met on hosted Linux: the end-to-end job provisions
   `veltris-b` and the kernel names it over `SO_PEERCRED`. **Not met on
   Windows**: every `win_sign_ipc` test still runs as one account, so the
   pipe's DACL denying a genuinely different non-privileged principal remains
   unmeasured. `win_sign_ipc`'s own closing note says so and still does.
2. **A host on which the inverted queue-attribution refusal can be exercised.**
   Addressed by WITHDRAWAL rather than by a fixture: under
   `authenticated-boundary` a request found in the queue is refused outright,
   because a directory's permissions say which account may write there and say
   nothing about which process did. That removes the need for the fixture; it
   does not produce one.
3. **The confirmation surface.** A terminal surface exists and is covered
   (CF001–CF013, and the end-to-end prompt). It is the `/dev/tty` form, not the
   separate window station/desktop that the cycle-19 document calls the strong
   form on Windows. That form does not exist here.
4. **Independent review of whatever is built for 1–3.** **Not met.** This is
   M-11. Automated tests and AI-assisted review are not an independent human
   review, and nothing in this record should be read as one.

## What the green run does not establish

- `PARTICIPANT_SIGNING_ACCEPTED` is `false` at `ec4a1dd` and participants still
  cannot spend. The end-to-end transfer is measured with the constant flipped in
  a throwaway checkout, which is the evidence item 5 asks for and is not a
  release.
- No person at a real terminal has ever used the confirmation. The end-to-end
  operator is a scripted one that reads the code off the prompt it was shown.
- The setting is still not offered on Windows. The two bounded-I/O limits are
  closed (W5001, W5002), and what is missing is the wiring: nothing routes a
  send request through that pipe.
- A green Windows job **in this focused workflow** does not by itself mean ST805
  and ST810 ran. Where the runner's account belongs to Administrators, a file it
  creates is owned by `BUILTIN\Administrators` and the wallet-privacy control
  refuses to keep it, so every test calling `Node::init` is blocked there. The
  Windows job says which of the two happened.

  That limitation belongs to this workflow and not to the repository. `ci.yml`'s
  Windows job solves it properly: it creates an isolated account in `Users` and
  nothing else, gives it a TEMP whose inheritance is broken and whose owner is
  that account — which is the condition the wallet control actually checks —
  and runs every test binary as it. ST805 and ST810 ran and passed there in CI
  run 53150432140, among 2164 passing tests of the library binary. So the
  Windows evidence for those two exists; it comes from the full acceptance run,
  not from this focused one, and this file does not claim otherwise.

## What these controls found

Recorded because a control that never fails is not evidence that anything works.
Four defects, all in code written for this scope, each found by a run and not by
reading:

1. A refusal from the boundary was reported as `SendQueueUnreadable` — "the send
   queue could not be listed… journal recovery stays pending". The queue was
   intact. Now `SendBoundaryRefused`, and the end-to-end control asserts a
   refusal is reported as one.
2. The listener would authorize the node's own account, which `win_sign_ipc` has
   refused on Windows since cycle 28. A process on that account can read the
   confirmation code off the node's terminal and answer its own request. Now
   refused at bind (SB011).
3. The entry point reached `handle_request` without the recovery precondition
   the round loop enforces, so a request could have been signed in exactly the
   state where the round loop refuses to sign anything.
4. The queue handle was opened on the data directory instead of the send
   directory, so reading back the request that had just been written failed and
   the transfer returned `Handled::Dropped` with no answer written — a confirmed
   transfer that silently did nothing.
