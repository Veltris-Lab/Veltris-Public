# Veltris Genesis Readiness Checklist — v1

**Status: authorization checklist (Phase 94).** Every item below MUST be true and
signed off **before** the `GENESIS_TIMESTAMP` is announced
([`Genesis-Ceremony-v1.md`](Genesis-Ceremony-v1.md) step 6). No box may be checked
in this readiness phase — checking begins at launch.

Reference lineage: the consensus freeze is Phase 93 (`Consensus-Freeze-Report.md`,
commit `82e1561`); the ceremony's authoritative source commit is the final tagged
commit that also contains these `docs/launch/` documents.

---

## A. Source and freeze

- [ ] **Phase 93 freeze commit identified** — the consensus-freeze commit
      (`82e1561`) and its lineage are recorded; the frozen engine is unchanged
      since.
- [ ] **Ceremony source commit identified** — the exact final commit for the
      ceremony is chosen and its 40-hex id recorded.
- [ ] **Repository working tree clean** — `git status` shows no changes at the
      ceremony commit.
- [ ] **No unresolved consensus item besides timestamp / nonce / hash** — the
      `consensus_freeze` test's `only_unresolved_items_are_the_three_genesis_launch_values`
      passes; `GenesisDescriptor::mainnet()` still has both placeholders unset.

## B. Engineering gates

- [ ] **All consensus tests pass** — `cargo test` and `cargo test --release`: the
      frozen-consensus lib tests, all reference suites, and `consensus_freeze`
      pass (the only permissible failures are the documented non-consensus
      environmental stress-harness flakes, which pass single-threaded).
- [ ] **Release build passes** — `cargo build --release` succeeds.
- [ ] **`cargo fmt --all --check`** and **`git diff --check`** clean.

## C. Frozen documents hashed

- [ ] **Genesis definition hashed** — `sha256(docs/consensus/Genesis-Definition-v1.md)`
      recorded and ready to publish.
- [ ] **Search-record template hashed** —
      `sha256(docs/launch/genesis-search-record-template.json)` recorded (matches
      the canonical `docs/consensus/` copy).
- [ ] **Consensus freeze report hashed** —
      `sha256(docs/consensus/Consensus-Freeze-Report.md)` recorded.
- [ ] **VeltrisHash evidence hashed** — `sha256(src/veltrishash.rs)` and the frozen
      test-vector output recorded; portable/AES-NI equivalence confirmed.

## D. Search tooling and verification

- [ ] **Search tool source reviewed** — `veltris-genesis-search` matches the
      frozen interface (`Genesis-Search-Procedure-v1.md`): offline, start-nonce 0,
      increment 1, smallest-valid-nonce, no timestamp mutation, no network/wallet/
      pool/chain-db dependency, mainnet requires magic `0x564C544D`.
- [ ] **Search command documented** — the exact command line, chunk size `C`,
      worker count, and output path are written down and will be published.
- [ ] **Independent verifier prepared** — Verifier A (production Rust) and
      Verifier B (independent serializer + independent BLAKE3 input + disclosed
      reuse of production VeltrisHash) are ready
      (`Genesis-Verification-Guide-v1.md`), on at least two clean builds /
      machines.

## E. Publication and announcement

- [ ] **Publication channels prepared** — the channels for the commit hash,
      document hashes, timestamp announcement, and post-search record are ready.
- [ ] **Timestamp announcement text prepared** — the public announcement (with the
      out-of-header human-readable launch message) is drafted, satisfying the §9
      "no earlier than the tagged release, no later than mining start" rule.
- [ ] **Before-search package staged** — `Genesis-Ceremony-v1.md`,
      `Genesis-Search-Procedure-v1.md`, `Genesis-Verification-Guide-v1.md`, and
      `genesis-search-record-template.json` are published.

## F. Integrity attestations

- [ ] **No private search performed** — no nonce has been tried before the public
      timestamp announcement; the coordinator and all parties attest to this.
- [ ] **No timestamp pre-selection leaked** — the timestamp is announced publicly,
      not privately fixed in advance of the announcement.
- [ ] **No devnet/beta reuse** — no devnet/beta genesis, hash, balance, work, or
      state is reused or migrated (`Genesis-Definition-v1.md` §11.2).
- [ ] **Live-node boundary intact** — no mainnet node is running; the frozen
      consensus is not yet wired into the live node; the legacy SHA-256 genesis is
      not reused.

---

## Sign-off

| Role | Name | Attestation | Date |
|---|---|---|---|
| Ceremony coordinator | | all items A–F verified | |
| Independent verifier | | verification readiness (D) confirmed | |
| Witness | | timestamp announcement (E) will be public | |

Only when every box is checked and every role has signed may the
`GENESIS_TIMESTAMP` be announced and the search begin. This checklist is not
satisfied in Phase 94.
