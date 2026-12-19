# Genesis ceremony

**Phase 127, milestone 2. Procedure only — this document does not mint the
public testnet genesis, and executing it against the real network is Phase 127
M8.**

This is written for an operator with **no prior knowledge of this project beyond
this document.** Every value that must be recorded is named, every command is
written out in full, and nothing is left to be derived "obviously". Where a step
could be done two ways, the document picks one, because a ceremony that depends
on the operator's judgement is not reproducible.

It is optimised for **reproducibility, not convenience.** Several steps are
slower than they need to be so that a third party can check them afterwards.

> **Amended 2026-10-05 (public mining release, C-2).** The public testnet is
> `veltris-public-testnet-1` (`src/econ_node/public_testnet.rs`): its genesis
> mints **nothing** — no premine, no faucet allocation, no creator allocation —
> so this ceremony generates **no key** and has no custody step (the original
> §5.5 faucet-secret step no longer applies). Its genesis is ground and checked
> with `veltris-ops genesis-grind` and `veltris-ops genesis-verify`, which use
> the profile's own genesis construction, target and VeltrisHash parameters,
> not `genesis-search` (which grinds the legacy profile's values). **Running
> these commands during development is not the ceremony and does not authorize
> pinning a genesis.** Values below are placeholders: `<TIMESTAMP>`, `<NONCE>`,
> `<GENESIS_HASH>`.

---

## 1. What this ceremony produces

| artifact | what it is |
|---|---|
| the genesis timestamp | `<TIMESTAMP>`: the announced start of mining |
| the genesis nonce | `<NONCE>`: the smallest nonce whose header digest meets the genesis target |
| the genesis hash | `<GENESIS_HASH>`: the resulting block identity, which every node checks at startup |
| the ceremony transcript | an append-only record of every input, command, and output |
| the grind output | `veltris-ops genesis-grind`'s printed result, kept verbatim in the transcript |

There is no genesis allocation and no secret: everything is public and is
published with the release.

---

## 2. Preconditions

Each is verifiable, and the ceremony **does not begin** until all hold. A
precondition that "will be true by then" is not met.

| | precondition | how it is checked |
|---|---|---|
| **C-1** | Every I-C parameter in [Network-Identity.md](Network-Identity.md) §2 has its final public-testnet value, agreed and written down | the parameter table has no unresolved row |
| **C-2** | A supported command grinds and verifies the public testnet genesis with the shipping profile's magic, target and PoW parameters | **Met (2026-10-05):** `veltris-ops genesis-grind` and `veltris-ops genesis-verify` (§5.7, §7). They accept only `veltris-public-testnet-1`, use its profile's own genesis construction, and refuse any network whose genesis is pinned, frozen, or carries an allocation |
| **C-3** | The release candidate is frozen except for the genesis profile module (§4) | the freeze commit is tagged and its hash recorded |
| **C-4** | The ceremony host's clock is correct to within a minute | verified before step 5 and recorded |
| **C-5** | *(no longer applies: the public testnet genesis has no allocation and the ceremony creates no secret)* | — |
| **C-6** | Two people are present: the operator and a witness | recorded in the transcript |

C-2 was the precondition that blocked a real ceremony; it is met by the
commands above. The danger it guarded against is unchanged: grinding with the
wrong parameters produces a record that looks entirely correct and describes a
different network — which is why the commands take no magic, target or PoW
parameter at all, only the network's name.

---

## 3. Roles

| role | does |
|---|---|
| **operator** | executes every step and reads each one aloud before executing it |
| **witness** | confirms the command matches the document, and countersigns the transcript. The witness does not touch the keyboard |

The witness exists because the failure this ceremony is most exposed to is not a
malicious operator but a tired one running the right command against the wrong
parameter.

---

## 4. The freeze boundary, and the circularity it resolves

The genesis values are compile-time constants in the economic profile. That
creates an ordering problem the contract's wording alone does not settle:

> M8 requires the release candidate to be frozen **before** the genesis is
> generated. But the genesis values must be **compiled into** the binary. So the
> artifact that was frozen cannot be the artifact that ships.

**Resolution: the genesis profile module is the designated fill-in.**

1. Everything except the profile's genesis constants is frozen at C-3 and tagged.
2. The ceremony produces values for exactly those constants.
3. One commit sets them. It touches **that module and nothing else.**
4. The final release is built from that commit.

This keeps the guarantee M8 was reaching for, and makes it checkable rather than
asserted. An independent verifier can confirm all three of:

- the diff between the freeze tag and the release commit touches only the
  genesis constants — nothing else changed under cover of the ceremony;
- those constants equal the values in the published transcript;
- rebuilding from the release commit reproduces the published artifact hashes.

**Anything else that needs changing after C-3 voids the freeze.** The fix is to
re-freeze and re-tag, not to widen the boundary "just this once" — a boundary
that moves under pressure is not a boundary.

---

## 5. Procedure

Read each step aloud. Record its output in the transcript before starting the
next one. Do not batch steps.

**5.1 — Open the transcript.** Record: UTC date and time, operator name, witness
name, host identity, the freeze tag from C-3, and the output of `git rev-parse
HEAD`.

**5.2 — Record the inputs.** Copy every I-C value from
[Network-Identity.md](Network-Identity.md) §2 into the transcript **by hand**,
one line each, and have the witness read each one back against the source. This
is deliberately tedious. It is the only step that catches a wrong magic before
it is ground into a chain.

**5.3 — Verify the toolchain.** Record the compiler version and confirm it
matches the pinned toolchain. A ceremony run on an unpinned toolchain cannot be
reproduced.

**5.4 — No key.** Record that this ceremony generates no key: the public
testnet genesis allocates nothing (`veltris-node` and `genesis-verify` both
refuse a ceremony genesis that would).

**5.5 — Confirm the build.** Record `veltris-ops version` and the SHA-256 of the
`veltris-ops` binary used, built from the freeze tag (C-3) by
`scripts/build-release.sh`.

**5.6 — Fix the genesis timestamp.** `<TIMESTAMP>` is the **announced start of
mining**, in Unix seconds; record it with its UTC form. ASERT measures the
schedule from it, so a timestamp before the real start makes the first blocks
easier, and one long before it pins the target near the limit. Nodes accept a
block stamped at most 30 minutes ahead of their clock, so nobody can mine block
1 more than about 30 minutes before `<TIMESTAMP>`: announce the time and publish
the release before it.

**5.7 — Grind the nonce.**

<!-- label: command -->
```bash
veltris-ops genesis-grind --network veltris-public-testnet-1 --timestamp <TIMESTAMP>
```

It searches nonces from 0 upwards on one core with the network's own genesis
target (`2^248` under a `2^250` limit) and VeltrisHash parameters (16 MiB /
524,288 iterations, mainnet's), prints progress to stderr every 100,000 nonces,
and accepts its result only after the same check `genesis-verify` runs has
passed. Expect about 256 hashes on average — seconds to a few minutes on one
core — from a wide distribution: twice the average is ordinary. There is no resume: an interrupted
grind is simply run again, and because the result is the smallest valid nonce,
a rerun gives the same answer. Record the exact command line, the exit code
(0), and the elapsed time.

The output, recorded verbatim:

<!-- label: output -->
```
Veltris public genesis — grind result (verified)
network      veltris-public-testnet-1
magic        0x564C5443
timestamp    <TIMESTAMP> (<UTC FORM>)
nbits        0x...
target       2^248
pow limit    2^250
veltrishash  16777216 bytes / 524288 iterations
allocation   none: no premine, no faucet, no creator allocation
nonce        <NONCE>
hash         <GENESIS_HASH>
header       <SERIALIZED GENESIS HEADER, HEX>
```

**5.8 — Verify before anything is changed.** On the ceremony host, and by the
witness on another machine if available:

<!-- label: command -->
```bash
veltris-ops genesis-verify --network veltris-public-testnet-1 --timestamp <TIMESTAMP> --nonce <NONCE> --hash <GENESIS_HASH> --first
```

It must print `VALID` and `first nonce  yes`, and exit 0. Record both outputs.

**5.9 — Set the constants.** One commit, touching only the genesis profile
module (§4), `src/econ_node/public_testnet.rs`: `GENESIS_TIMESTAMP`,
`GENESIS_NONCE` and `GENESIS_HASH_HEX` from the verified output. The seed list
(`DEFAULT_SEEDS`) is pinned in the same launch-configuration freeze, from the
independent operators' real addresses — never placeholders. Record the commit
hash.

**5.10 — Prove the constants are self-consistent.** Build the release from that
commit, run `veltris-node genesis --network veltris-public-testnet-1` (it
rebuilds the genesis through the profile and refuses one that does not meet its
target or its published hash), and start a node on a throwaway data directory.
Record the printed hash, which must be `<GENESIS_HASH>`.

**5.11 — Close the transcript.** Operator and witness both sign. Record the
transcript's own hash.

---

## 6. Transcript format

Plain text, append-only, one fact per line, written as the ceremony proceeds
rather than reconstructed afterwards. Required sections, in order:

```
HEADER      utc time, operator, witness, host, freeze tag, source commit
INPUTS      every I-C parameter, one per line, as read back at step 5.2
TOOLCHAIN   compiler version, pinned version, match yes/no
ISOLATION   how offline status was confirmed
BUILD       veltris-ops version and binary SHA-256 (no key is generated)
TIMESTAMP   <TIMESTAMP>, and its human-readable UTC form
SEARCH      full genesis-grind command line, exit code, elapsed seconds
OUTPUTS     the genesis-grind output verbatim: nonce, hash, magic, nbits, target
VERIFY      the genesis-verify --first outputs (operator, witness)
COMMIT      the constants commit hash, and the files it touched
STARTUP     node started yes/no, genesis hash reported
SIGNATURES  operator, witness
```

The transcript is published. It contains no secret, and every line in it is
something a third party can check.

---

## 7. Verification

### 7.1 By the ceremony operator, before publishing

Run `genesis-verify --first` (§5.8), and if possible `genesis-grind` again on
another machine. The nonce and hash must be identical: the result is a property
of the parameters, not of the machine that produced it.

### 7.2 By a third party

**Two different things are called "independent", and this document keeps them
apart** — conflating them would overstate what a ceremony has proven.

| | **independent re-derivation** | **independent implementation** |
|---|---|---|
| software | **the same** implementation | a **different** implementation |
| inputs | identical | identical |
| what varies | execution parameters — worker count, chunk size, host | the code itself |
| what it establishes | **deterministic behaviour**: the result is a property of the inputs, not of the run | **implementation agreement**: the specification, not one program, defines the result |
| status | what §7.1 and this section describe, and what M2 validated | **reserved for M8 and beyond**; not attempted here |

The record schema carries an `independent_result_digest_hex` field, empty in
every run to date. It is reserved for the **second** category only. M2 does not
populate it, and nothing in this document should be read as a claim of
cross-implementation agreement.

The documented verification method is therefore **independent re-derivation by a
third party**: a different person, on different hardware, running the same
published implementation:

<!-- label: command -->
```bash
veltris-ops genesis-verify --network veltris-public-testnet-1 --timestamp <TIMESTAMP> --nonce <NONCE> --hash <GENESIS_HASH> --first
```

It checks the values through the same profile code `veltris-node` runs, rejects
a wrong nonce, timestamp or hash, a header above the target, and any other
network, and with `--first` re-derives that no smaller nonce works. It is the
same implementation, so it establishes determinism, not implementation
agreement.

A third party, given the published transcript, must be able to:

1. read every I-C input from the transcript;
2. re-run the search with those inputs, at any worker count;
3. obtain **the same nonce and the same genesis hash**;
4. build from the published release commit and reproduce the artifact hashes;
5. confirm the diff from the freeze tag touches only the genesis constants;
6. start a node and see it report the published genesis hash.

Steps 1–3 are the ceremony. Steps 4–6 are what connect the ceremony to the
software people actually run — a correct genesis inside an unverified binary
proves nothing about the binary.

**A ceremony whose transcript does not support all six steps is not finished**,
whatever it produced.

---

## 8. Dry runs

M2 requires at least two dry runs on a throwaway network, with a final run
executed by following this document literally. Determinism verdicts are recorded
in the milestone report, so this document stays a procedure rather than becoming
a logbook; the timing observations are in §10 because an operator needs them
while reading §5.7, not afterwards.

The dry runs exercise §5.7, §5.8, and §7.1 — the mechanical core. They **do not**
exercise §5.5 key generation, custody handoff, or the §4 freeze boundary, and
since C-2 they can exercise the public testnet's real parameters with
`genesis-grind` — a development run, never the ceremony. What a
dry run establishes is that the search is deterministic, that the transcript
captures what §6 requires, and that re-derivation at a different worker count
reproduces the result exactly.

---

## 9. What voids a ceremony

Any of these means starting again from §5.1, with a new transcript. There is no
partial redo, because a transcript with a gap in it is not evidence.

- an input recorded at 5.2 turns out not to match the agreed parameter table;
- the toolchain did not match at 5.3;
- `genesis-grind` was run with any network or timestamp other than the ones
  recorded, or its result was accepted without the §5.8 `genesis-verify`;
- the constants commit at 5.9 touched a file outside the genesis profile module;
- the node at 5.10 did not start, or reported a different genesis hash;
- re-derivation at 7.1 produced a different nonce, or `genesis-verify` did not
  print `VALID` with `first nonce  yes`.

**The genesis is one-way.** Everything above is cheap before the network exists
and impossible afterwards, which is the entire reason this document is longer
than it feels like it should be.

---

## 10. Observed during validation

**Informative only. Nothing in this section is an acceptance criterion.**

Measurements from the M2 dry runs, on one Windows machine with 16 logical cores.
They are recorded so an operator knows what "normal" can look like, not so they
can predict their own ceremony.

These runs used the legacy `genesis-search` tool on legacy profiles, before C-2
was met; `genesis-grind` is single-threaded, prints progress, and grinds the
public testnet's much lighter VeltrisHash parameters.

| run | network | workers | nonces scanned | elapsed | rate |
|---|---|---|---|---|---|
| dry run 1 | devnet | 16 | 16,943 | 1602.07 s | 10.6/s |
| re-derivation 1 | devnet | 4 | 16,943 | 1163.98 s | 14.6/s |
| dry run 2 | beta | 16 | 10,325 | 2365.40 s | 4.4/s |
| re-derivation 2 | beta | 3 | 10,325 | 1431.07 s | 7.2/s |
| literal run (§5) | devnet | 16 | 8,652 | 1671.06 s | 5.2/s |

Resolved proof-of-work parameters for these runs: **16 MiB scratchpad, 524,288
iterations**. That cost per hash is why the searches take as long as they do.

An earlier attempt at **one worker ran for over ten minutes without completing**
and was abandoned. Recorded as an observed example of prolonged silent execution
on limited parallelism — not a benchmark, and not an expectation.

### What these numbers do and do not support

Three statements, and only these three:

1. **Measured throughput varied substantially under nominally identical
   configuration.** Between the two 16-worker runs it differed by more than 2×.
   In both pairs the run with *fewer* workers finished sooner.
2. **Every consensus-relevant identity field reproduced exactly.** Across both
   pairs, 28 identity fields matched; only `elapsed_seconds` and `worker_count`
   differed, and those are execution metadata by definition.
3. **Therefore elapsed time and throughput are observational characteristics of
   the execution environment, not properties of the ceremony.**

No cause is assigned to the variation. Runtime depends on the execution
environment and system conditions, and attributing it to any single factor would
be speculation this evidence does not support.

The operator consequence is the one stated in §5.7: **there is nothing to watch,
so watch nothing.** The process being alive is the evidence.

### Progress-file behaviour

Two claims, from two different kinds of evidence, kept apart deliberately.

**Established by source inspection.** In `genesis_search_cli.rs` the search runs
to completion, elapsed time is computed, and only then is the accumulated chunk
map serialised. `--progress` therefore cannot report during execution, and
together with `--resume` it forms an interrupt-recovery mechanism.

**Established by literal execution.** During the §5 run an external observer
sampled the output directory every 5 seconds:

| observation | result |
|---|---|
| progress file during execution | **never present** across ~21 minutes of sampling |
| first appearance | at 1671 s, against `elapsed_seconds` of 1671.06 — i.e. at completion |
| content changes after creation | **0** |
| records written | **1**, for `chunk_index` 0 |
| record describes | a **partially scanned** chunk: `scanned` 8652 of a nominal `range_end_exclusive` 1048576 |

The last row settled a question source inspection had left open. A search that
terminates before its first chunk completes does **not** produce an empty file;
it produces one record covering the chunk in which the nonce was found, trimmed
to the finalised prefix.

**Traceability.** The original draft of §5.7 inferred live-progress semantics
from the `--progress` option name and instructed operators to treat the file as
a liveness signal. M2.3 demonstrated that this inference was incorrect. The
procedure was revised to match the implementation.

### Harness note

Separate from tool behaviour, and recorded so it is not mistaken for one: the
validation harness invoked the binary with `2>&1` under PowerShell 5.1, which
wraps native stderr in a `NativeCommandError` object. This affected only the
**captured console presentation**. Exit status and every generated artifact were
unaffected, and all six evidence sources agreed. It is a harness-quality issue,
not an implementation issue.

---

## 11. Related

- [Network-Identity.md](Network-Identity.md) — the parameters this ceremony consumes, and the tooling gap C-2 recorded
- [Custody.md](Custody.md) — custody rules (the public testnet genesis creates no secret)
- [Release-Authentication.md](Release-Authentication.md) — how the resulting artifacts are authenticated
- [Phase-127-Plan.md](Phase-127-Plan.md) — M8, which executes this
