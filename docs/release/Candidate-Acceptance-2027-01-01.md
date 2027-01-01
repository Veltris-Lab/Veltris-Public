# Candidate acceptance, 2027-01-01

Branch `correction/sd644-own-cost-2026-12-31`. Two full hosted acceptance runs
of `ci.yml`: [53150432140](https://github.com/Veltris-Lab/Veltris-Public/actions/runs/53150432140)
at `09df4f2`, then [53169506342](https://github.com/Veltris-Lab/Veltris-Public/actions/runs/53169506342)
at `d2e5643` after its findings were corrected.

## Verdict: NOT ACCEPTED

12 of 13 jobs `success`. One job failed, on one test.

| | run 53150432140 (`09df4f2`) | run 53169506342 (`d2e5643`) |
| --- | --- | --- |
| build & test (windows-latest) | FAILED — 2 tests | **success** — whole suite, isolated non-elevated account |
| build & test (ubuntu-latest) | FAILED — 2 faults | FAILED — **1 test**, 94 of 95 binaries green, lib 2054 passed / 0 failed |
| the other 11 jobs | success | success |

The remaining failure is not a new finding and is not treated as one:

```
a_running_node_answers_send_with_the_right_exit_codes_and_relays_it
tests/econ_node_send.rs:567
A never became ready: error: not-synchronized: no peer has answered within 300s
```

This is the **open transaction-relay intermittent**. It stays OPEN. It is not
reclassified, the deadline is not raised, no negative control is removed, and no
rerun is dispatched to see whether it passes next time — a subsequent pass would
not resolve it and would not be offered as though it had.

What its SD650 ledger establishes this time, which earlier runs could not say:

- `last_peer_answered_secs` was **null throughout** — no peer ever answered A, so
  the open question is what B did, not whether A asked.
- `peers_configured`: A = 1, B = 0. A was wired to B; the fixture's wiring is not
  the gap.
- Both processes stayed **running**, and all six listeners were up on both nodes.
  So this is not a crash, and `connections = 0` is not a liveness signal — the
  ledger says so itself.
- `header_pulls_answered = 0` and `relay_sessions_completed = 0` on both sides.

That is a narrower statement of the same open finding, not a closure.

## What the first run found, and what fixing it cost

Four defects, all genuine, none of them in the participant-spending work:

1. **The mining round's deadline terminated nothing.** `next_slice` ended in an
   unconditional `.max(1)`, so once the time left reached zero every slice was
   one hash and only `max_hashes` could stop the round. A stop request waited
   behind the whole round. `cf152_p7` measured 4.229932 s against a 2 s budget,
   38 nonces at ~111.3 ms, of which 20 were ground after the deadline had
   passed. Now only an elapsed deadline returns zero; a round with time left but
   less than one hash's worth still takes its hash. Same nonces, same order,
   same target — no threshold moved, and in release on the public testnet the
   round is 31 hashes at 48.9 ms and never reaches the branch. See
   [`M-20-Fuzz-Week-Evidence-2027-01-01.md`](M-20-Fuzz-Week-Evidence-2027-01-01.md)
   for what the fuzz week did and did not cover.
2. **`sq811` asserted a precondition it never established.** It required the
   answer under test to be the oldest entry but did not back-date it, so on a
   fast host the subject and the first filler shared a timestamp and the tie
   broke on the id. Of the three places in the file that build this precondition
   inline, it was the only one missing the step. Both of its assertions and the
   security assertion below them are untouched.
3. **The fuzz harness's scratch directory collided across threads.** The
   previous commit's disk-exhaustion fix dropped a counter from the path and
   argued it was safe because each tag is used "once per execution". That is
   true per thread, and a process id is not a thread: `cargo test` runs test
   functions in parallel, two of them drive every fuzz target, and one thread
   deleted the directory the other was mining into. Keyed by thread now, with
   the disk bound kept.
4. **A doctest that was never meant to be one.** The same note wrote an error
   message as a four-space indented block, which rustdoc compiles as Rust.

## What is still blocked, and by whom

- **Participant bundles cannot be built in hosted CI.** The `testnet release
  bundles` workflow is `disabled_manually`; enabling it is the owner's action.
  No replacement workflow has been written to achieve the same thing by another
  route.
- **The authenticated bootstrap configuration** depends on M-26 production
  signing, which is not authorized. The bundle ships `SHA256SUMS.txt.UNSIGNED`.
- `mainnet_launchable` stays `false`. `PARTICIPANT_SIGNING_ACCEPTED` stays
  `false`. S-35, S-38, S-46, S-48, G-14, M-26 and this relay finding stay OPEN.
  The tally is unchanged at 9 satisfied / 22 outstanding / 31 criteria.
