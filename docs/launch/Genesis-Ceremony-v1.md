# Veltris Genesis Ceremony — v1

**Status: readiness document (Phase 94). No launch value is chosen here.** This
is the master procedure for performing a **transparent, reproducible, public**
Veltris mainnet genesis, using the frozen rules of
[`Genesis-Definition-v1.md`](../consensus/Genesis-Definition-v1.md) and the
[`Consensus-Freeze-Report.md`](../consensus/Consensus-Freeze-Report.md).

This document chooses **no** timestamp, searches **no** nonce, and computes **no**
genesis hash. It defines *how* those will be produced in public.

Companion documents:

- [`Genesis-Search-Procedure-v1.md`](Genesis-Search-Procedure-v1.md) — the search
  tool interface and the parallel-search correctness algorithm.
- [`Genesis-Verification-Guide-v1.md`](Genesis-Verification-Guide-v1.md) — how two
  independent verifiers reconstruct the result.
- [`Genesis-Readiness-Checklist-v1.md`](Genesis-Readiness-Checklist-v1.md) — the
  launch-authorization checklist.
- [`genesis-search-record-template.json`](genesis-search-record-template.json) —
  the machine-readable record template (byte-identical mirror of the canonical
  [`docs/consensus/genesis-search-record-template.json`](../consensus/genesis-search-record-template.json)).

---

## 0. Frozen state confirmed (Phase 94 re-verification)

Re-verified against `Genesis-Definition-v1.md`, `genesis-search-record-template.json`,
`Consensus-Freeze-Report.md`, `Veltris-Consensus-Spec-v1.1`, and
`src/genesis.rs` / `src/header.rs` / `src/veltrishash.rs` / `src/block_validation.rs`:

| Invariant | Value | Status |
|---|---|---|
| Genesis header length | **92 bytes**, fixed, no version field | frozen |
| Mainnet magic | `0x564C544D` | frozen |
| Mainnet magic LE bytes (preimage prefix) | `4D 54 4C 56` | frozen |
| Height | `0` | frozen |
| Previous hash | `32 × 0x00` | frozen |
| Merkle root | **literal** `32 × 0x00` (not an empty-tree routine) | frozen |
| nBits | `0x1F080000` | frozen |
| Decoded target | `2^243` (`0008…` big-endian) | frozen |
| Coinbase / premine / genesis output | **none / none / none** | frozen |
| `GENESIS_TIMESTAMP` | **unset** (`Placeholder::Unset`) | launch blank |
| `GENESIS_NONCE` | **unset** (`Placeholder::Unset`) | launch blank |
| Canonical genesis hash | **does not exist** | not yet produced |

No contradiction was found. The consensus engine is frozen (Phase 93); only the
three launch values (`GENESIS_TIMESTAMP`, `GENESIS_NONCE`, `GENESIS_HASH`) remain.

---

## 1. The block being produced

A single 92-byte header (layout: `Genesis-Definition-v1.md` §4):

```
height=0 | prev_hash=0x00*32 | merkle_root=0x00*32
        | timestamp=<LAUNCH> | nbits=0x1F080000 | nonce=<SEARCH>
```

Identity/PoW: `seed = BLAKE3(LE32(0x564C544D) ‖ header[0..92])`, then
`H = VeltrisHash(seed, 16 MiB, 2^19 iterations)`. Valid iff `be256(H) <= 2^243`
(Genesis-Definition §7; production `block_validation::header_pow_hash` +
`pow_compare`). The block identity **is** `H`.

---

## 2. The public ceremony — exact steps

Each step is public and produces a published artifact. Steps 1–7 happen **before**
any nonce is tried; steps 8–16 are the search and its verification.

1. **Freeze and identify the exact source commit.** Choose the final commit that
   contains the frozen consensus engine (Phase 93 lineage) and these launch
   documents. The working tree MUST be clean; the commit is immutable.
2. **Publish the source commit hash.** Publish the full 40-hex Git commit id on
   every announcement channel. All later artifacts reference this commit.
3. **Publish the genesis definition document hash.** Publish
   `sha256(docs/consensus/Genesis-Definition-v1.md)`.
4. **Publish the search-record template hash.** Publish
   `sha256(docs/launch/genesis-search-record-template.json)` (identical to the
   canonical `docs/consensus/` copy).
5. **Publish the VeltrisHash implementation/vector evidence.** Publish
   `sha256(src/veltrishash.rs)`, the frozen VeltrisHash test-vector output
   (`veltrishash --test-vectors`), and confirmation that the portable and AES-NI
   backends agree bit-for-bit (`aes_ni_matches_software`,
   `software_and_hardware_paths_agree_on_every_vector`).
6. **Announce the exact genesis timestamp publicly.** Publish
   `GENESIS_TIMESTAMP` (Unix UTC seconds) per the frozen policy
   (`Genesis-Definition-v1.md` §9): it MUST be no earlier than the publication
   time of the tagged source in step 2, no later than the public start of mining,
   and accompanied by a human-readable launch message (carried **out-of-header**,
   in this ceremony record — never in the header, never as a transaction).
7. **Confirm the timestamp cannot change during the search.** The announced
   timestamp is fixed input to every hash. It MUST NOT be re-chosen, incremented,
   or "rolled" for any reason once step 6 is public. If a search ever exhausts the
   nonce space (astronomically improbable at target `2^243`, expected work `≈2^13`
   hashes), the ceremony FAILS and restarts from step 6 with a **new public**
   timestamp — never a silent change.
8. **Start nonce search at 0.** The search begins at `nonce = 0`.
9. **Increment nonce by exactly 1.** The global nonce sequence is `0, 1, 2, …`
   with no gaps and no random jumps (parallelism preserves this ordering — see
   `Genesis-Search-Procedure-v1.md` §4).
10. **Stop at the first valid nonce.** A nonce is valid iff
    `be256(VeltrisHash(header_with_that_nonce)) <= 2^243`.
11. **Define the canonical nonce as the smallest valid nonce.** If more than one
    valid nonce exists in a searched range, the **lowest** is canonical; no later
    valid nonce may be chosen.
12. **Record the resulting digest/hash.** Record `H`, `be256(H)`, the serialized
    92-byte header hex, the BLAKE3 seed, and the explicit `be256(H) <= 2^243`
    proof into the search record.
13. **Reconstruct the result independently.** At least two verifiers (production
    Rust + an independent reference; `Genesis-Verification-Guide-v1.md`)
    reconstruct the header bytes, the seed, and — for the canonical nonce — the
    digest, and confirm validity. Their digests MUST match byte-for-byte.
14. **Publish the completed search record.** Fill
    `genesis-search-record-mainnet.json` from the template and publish it with the
    header hex, hash, and the command transcript.
15. **Tag the resulting source state.** Create an annotated, signed Git tag at the
    step-1 commit (e.g. `mainnet-genesis-v1`) and publish the tag.
16. **Verify multiple clean builds reproduce the same header and hash.** At least
    two independent clean builds (different machines/OS/CPU where possible) MUST
    reproduce the identical 92-byte header and identical `H`.

### Explicitly prohibited

- **Private pre-searching** — no nonce may be tried before step 6 is public.
- **Timestamp changes during a search** — the timestamp is fixed once announced.
- **Skipped nonce ranges** — every nonce from 0 up to the canonical nonce is
  covered; gaps are not permitted.
- **Random nonce starting points** — the search starts at 0 and increments by 1.
- **Choosing a later valid nonce** — the smallest valid nonce is canonical.
- **Silent source changes** — the source is the published, tagged commit; no
  uncommitted edits, no post-hoc changes.
- **Hidden optimized code** — every optimization (e.g. AES-NI, GPU) MUST produce
  bit-identical digests to the portable reference, proven publicly.
- **Unpublished search parameters** — network, magic, timestamp, start/end nonce,
  worker count, and toolchain are all recorded and published.
- **Reuse of devnet/beta genesis data** — mainnet is a fresh chain; no devnet/beta
  block, hash, balance, work, or state may seed or migrate into mainnet
  (`Genesis-Definition-v1.md` §11.2).

---

## 3. Publication package

Published **before** the search (step 6):

```
docs/launch/
    Genesis-Ceremony-v1.md            (this document)
    Genesis-Search-Procedure-v1.md
    Genesis-Verification-Guide-v1.md
    genesis-search-record-template.json
```

Published **after** the search (steps 14–16):

```
docs/launch/
    genesis-search-record-mainnet.json   (template, fully populated)
    genesis-header-mainnet.hex           (the 92-byte header, hex)
    genesis-hash-mainnet.txt             (canonical H, big-endian hex)
    genesis-transcript-mainnet.txt       (exact command transcript + environment)
```

The four "after" files do **not** exist yet and MUST NOT be created before the
public search completes.

---

## 4. Live-node boundary (do not cross before genesis is fixed)

- **Frozen mainnet consensus is not yet wired into the live node.** The live node
  still runs the legacy SHA-256 path; `block_validation` is a library that is not
  invoked by the node (`Consensus-Freeze-Report.md` §"Future non-consensus work").
- **No mainnet node may launch before the canonical genesis is fixed** by this
  ceremony.
- **No legacy SHA-256 genesis may be reused** as the mainnet genesis. Existing
  SHA-256 devnet/beta genesis blocks are unrelated history.
- **No balances, work, or state migrate into mainnet.** Mainnet starts empty (no
  premine, no coinbase at genesis).
- **Wiring the canonical genesis into the node is a later, explicit phase** — not
  part of this ceremony and not part of Phase 94.

---

## 5. Roles

- **Ceremony coordinator** — executes the public steps, publishes artifacts.
- **Independent verifier(s)** — reconstruct the result per
  `Genesis-Verification-Guide-v1.md`; at least one MUST be operationally
  independent of the coordinator.
- **Witnesses** — record the public timestamp announcement and the transcript.

No single party's private computation is authoritative: the result stands only
once it is independently reproduced from the published commit and timestamp.
