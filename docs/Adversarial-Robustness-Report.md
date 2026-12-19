# Adversarial Robustness Report (Phase 78)

An attempt to make Veltris fail under malformed input, hostile peers, corrupted
state, interrupted operation, and resource pressure — and what that attempt found.

**No production code was changed in this phase.** No defect was found that met the
bar for a fix (objectively reproduced + narrowly scoped + non-consensus). The
deliverables are 9 new regression tests and 5 documents.

Companions: [Adversarial-Threat-Model.md](Adversarial-Threat-Model.md) ·
[Panic-Crash-Audit.md](Panic-Crash-Audit.md) ·
[Resource-Exhaustion-Audit.md](Resource-Exhaustion-Audit.md) ·
[Fuzzing-Plan.md](Fuzzing-Plan.md)

---

## Executive summary

I tried to crash the node and could not, in the surfaces reachable by untrusted
input. The three findings are all about **coverage and bounds**, not about broken
behavior:

1. **The existing fuzz corpus never ran under `cargo test`.** 14 fuzz targets
   existed but only executed via the separate `fuzz-smoke` binary — so a newly
   introduced panic on hostile input could pass a normal test run. **Fixed by
   testing, not by code:** the corpus now runs in the suite.
2. **The production panic surface is almost entirely lock poisoning.** Of ~121
   production `unwrap()`s, ~114 are `.lock().unwrap()`. The rest are
   invariant-guarded slice accesses I verified by reading the guards. **No
   unguarded unwrap on attacker-controlled data was found.**
3. **The dominant unbounded resource risk is the Phase 77 block-size gap (R-1),**
   which is a consensus decision and is **deliberately left unresolved here**.

A property worth stating plainly, because it is the thing most likely to be wrong
in a young chain and was not: **a rejected operation does not mutate state.** This
now has explicit tests for blocks, transactions, and forged signatures.

**No stop condition was triggered.** No chain-state or replay divergence, no
accepted malformed block or transaction, no silently-ignored corruption, no
loss-of-funds path, no secret disclosure, and no remotely triggerable panic in a
default configuration.

## Scope

- **In scope:** hostile network/RPC/explorer/faucet input, corrupted and truncated
  storage, interrupted operations, wallet robustness, resource exhaustion, panic
  paths.
- **Out of scope (by instruction):** choosing a block-size rule; any consensus,
  protocol, format, or architecture change.
- **Not attempted:** live multi-process fault injection (kill during append at the
  OS level), disk-full simulation, and read-only-FS behavior beyond what the
  existing fault-injection suite covers. These are recorded as gaps, not claimed.

## Methodology

1. Inventoried the **existing** adversarial infrastructure first, to avoid
   re-reporting covered ground: 14 fuzz targets, `fuzz-smoke`, `attack-sim`
   (7 scenarios), `tests/fault_injection.rs`, and 17 storage + 55 p2p unit tests.
2. Audited the panic surface with production/test separation (counts exclude
   `#[cfg(test)]` modules) and **read** every non-lock unwrap to classify it.
3. Wrote tests only where a genuine gap existed.
4. Documented what could not be tested rather than inventing coverage.

## Attack surfaces tested

| Surface | How | Result |
|---|---|---|
| All 14 parsers (tx, block, p2p, rpc, explorer, wallet, chain, index, pool, template, PoW, merkle) | Seed corpus + deterministic seeded mutations, ×2 for determinism | **No panics** |
| Curated hostile payloads | Path traversal (POSIX + Windows), script injection, SQL-ish, NUL/control bytes, invalid UTF-8, unbalanced JSON, negative/huge numerics, empty | **No panics** |
| Block validation | 5 distinct invalid blocks (wrong height, wrong prev-hash, overspend, over-paying coinbase, tampered hash) | Rejected; **state unchanged** |
| Transaction admission | Overspend, nonce gap, zero amount, forged signature, post-signing tamper | Rejected; **mempool + nonce unchanged** |
| Signature forgery | Attacker signs a transfer "from" a victim | Rejected; **no funds moved** |
| Storage torn tail | Garbage appended after valid records, loaded 3× | Recovered to the same tip every time |
| Corrupt chain file | Overwritten with invalid JSON, loaded 3× | **Failed explicitly** every time — never a silent empty chain |
| Wallet loader | 10 malformed variants (empty, non-JSON, wrong types, truncated, bad hex, short key, unknown fields, null, array) | Rejected, no panic, **no key echo in errors** |
| Wallet rendering | Debug/address/pubkey/pk_b64 | **Never contains the private key** |

## Test inventory (9 added)

`tests/adversarial_robustness.rs` — deterministic, isolated, no ports, no network,
no child processes, parallel-safe.

| Test | Protects |
|---|---|
| `hostile_input_never_panics_any_parser` | All 14 fuzz targets, now under `cargo test` |
| `explicitly_hostile_payloads_are_handled_safely` | Curated hostile payloads incl. invalid UTF-8 |
| `rejected_blocks_do_not_mutate_chain_state` | State invariance on block rejection |
| `rejected_transactions_do_not_mutate_mempool_state` | Mempool/nonce invariance on tx rejection |
| `forged_signature_cannot_move_funds` | Signature forgery cannot alter balances |
| `repeated_recovery_from_a_torn_store_is_deterministic` | Repeatable recovery from a damaged store |
| `corrupt_chain_file_fails_explicitly_and_repeatably` | Corruption fails loudly, never silently |
| `malformed_wallet_files_are_rejected_without_panic_or_leak` | Wallet loader robustness + no secret echo |
| `wallet_never_exposes_private_key_in_output` | No secret material in renderings |

## Defects found

### AR-1 — Fuzz corpus was not executed by `cargo test` (Medium)

- **Description:** `src/fuzz.rs` defines 14 targets, but they run only through the
  standalone `fuzz-smoke` binary. `cargo test` never invoked them, so a panic
  introduced on a hostile-input path would not fail the normal test run.
- **Evidence:** `fuzz-smoke` is a `[[bin]]`; no test target referenced
  `veltris::fuzz` before this phase.
- **Reproduction:** `cargo test` previously exercised 0 fuzz targets.
- **Impact:** a robustness regression could reach a release without detection.
  No actual panic exists today — this is a detection gap, not a live defect.
- **Likelihood:** Medium over time.
- **Module:** testing infrastructure.
- **Test added:** `hostile_input_never_panics_any_parser`.
- **Fix status:** **Fixed by adding coverage** (no production change).
- **Changes consensus?** No. **Blocks:** nothing.

### AR-2 — Unbounded block size / signature amplification (Medium — deferred)

- **Description:** no consensus limit on block size or transaction count; the only
  ceilings are incidental (`MAX_MESSAGE_BYTES` 64 MiB, `MAX_RECORD_BYTES` 32 MiB).
  A large valid block forces mass signature verification on every node, and a
  block in the ~32–64 MiB window is storable by a v1 node but not by a v2 node.
- **Evidence:** Phase 77 finding F-1; `types.rs::validate_with_pow` and
  `chain.rs::validate_next_block` contain no size/count check.
- **Reproduction:** not test-reproduced — a multi-MiB block test would be slow and
  would bake in a limit that does not exist.
- **Impact:** DoS amplification; potential v1/v2 node-class partition.
- **Likelihood:** Low today (needs a miner), higher on a public network.
- **Module:** consensus + storage interaction.
- **Test added:** none (deliberately — see above).
- **Fix status:** **Deferred by instruction.** Interim non-consensus mitigation
  (align `MAX_RECORD_BYTES` with `MAX_MESSAGE_BYTES`) is documented but **not
  applied**, since even that changes storage behavior and deserves approval.
- **Changes consensus?** A real fix: **yes**. **Blocks:** recommended before
  public testnet; **required** before mainnet.

### AR-3 — Fatal persistence path is untested (Low)

- **Description:** `chain.rs:696` deliberately calls `process::exit(70)` when a
  durable write fails, printing `FATAL:` rather than continuing on non-durable
  state. This path has no automated test.
- **Evidence:** read at `src/chain.rs:688–700`.
- **Impact:** none to correctness — the behavior is intentional and correct. The
  gap is that a regression here (e.g. someone converting it to silent recovery)
  would not be caught.
- **Likelihood:** Low.
- **Test added:** none — would need process-level filesystem fault injection
  (child process + a full disk or revoked permissions), which exceeds this phase's
  "no large testing framework" constraint.
- **Fix status:** **Documented gap.** Explicitly *not* "fixed", because converting
  a loud failure into silent recovery is forbidden by this phase's own rules.
- **Changes consensus?** No. **Blocks:** nothing.

## Fixes made

**None to production code.** AR-1 was addressed purely by adding test coverage.
No defect met the phase's five-part fix bar (reproduced + narrow + non-consensus +
test-first + does not hide corruption).

## Fixes deferred

| ID | Why deferred |
|---|---|
| AR-2 | Requires a consensus decision (Phase 77 F-1); explicitly out of scope |
| AR-3 | Would require a process-level fault-injection harness |
| R-2 (connection rate limiting) | Non-consensus but a behavior change; firewall guidance suffices for the private beta |
| R-7 (peer-list cap) | Not a practical exhaustion path at beta scale |

## Consensus-sensitive findings

Only **AR-2**. It is the same underlying gap as Phase 77 F-1 and is **not resolved
here**. Nothing else in this phase touches consensus, and no test asserts a
consensus rule that Phase 77 did not already pin.

## Crash and panic findings

See [Panic-Crash-Audit.md](Panic-Crash-Audit.md). Summary: ~114 of ~121 production
unwraps are lock poisoning (intentional — a poisoned lock means an invariant is
already broken); the remainder are invariant-guarded and verified unreachable.
`wallet.rs`, `network.rs`, and `metrics.rs` contain **zero** unwrap/expect. No
`unreachable!()`, no input-influenced recursion, no allocation sized from an
untrusted length, and no UTF-8 assumption on untrusted bytes.

## Corruption and recovery findings

All corruption paths behave as designed: torn tails trim, interior corruption is
**fatal rather than silent**, indexes and metadata rebuild from `blocks.dat`, and a
corrupt chain file fails explicitly. Newly asserted: **recovery is repeatable** —
loading the same damaged store three times yields identical results, and a
corrupt file fails identically every time.

## Resource-exhaustion findings

See [Resource-Exhaustion-Audit.md](Resource-Exhaustion-Audit.md). Eleven paths
reviewed; eight are capped (mempool, orphans, logs, retries, messages, records,
connections, served batches). Unbounded: **R-1 block size** and **R-4 signature
amplification** (both awaiting the F-1 decision), **R-2 connection rate** (firewall
today), and **R-7 peer-list growth** (not practically exploitable at beta scale).

## Residual risks

1. **AR-2 / R-1** — unbounded block size and the v1/v2 storage-cap mismatch.
2. **R-2** — connection *rate* is unbounded; only concurrency is capped.
3. **M-2** — no timestamp bounds; miner-influenced difficulty retarget.
4. **L-3** — faucet CAPTCHA abstracted but not wired.
5. **L-1** — RPC/explorer unauthenticated (safe on localhost; operator risk if exposed).
6. **AR-3** — fatal persistence path untested.
7. Live multi-process fault injection (kill-during-append, disk-full) remains
   untested at the OS level.

## Blockers

**Private beta:** none. The isolated, invitation-only beta is adequately protected
by the caps and validation verified here.

**Public testnet:**
- **AR-2 / R-1** — decide the block-size rule (or explicitly accept unbounded
  blocks and at minimum align the storage/transport caps).
- **R-2** — front-of-node rate limiting for public seeds.
- **L-3** — wire a CAPTCHA before running a public faucet.

**Mainnet:** all of the above, plus **M-2** (timestamp bounds) and an independent
external security review.

## Prioritized recommendations

1. **Resolve Phase 77 F-1 / AR-2** through governance — highest value, unblocks
   R-1 and R-4 together.
2. **Run `cargo-fuzz` continuously** on the existing 14 targets on a host machine.
   No code change needed; highest bug-finding value per unit of effort.
3. **Add front-of-node connection rate limiting** for public seed operators (R-2).
4. **Wire a CAPTCHA provider** before any public faucet (L-3).
5. **Build a small process-level fault-injection harness** to cover AR-3 and
   kill-during-append at the OS level.
6. **Grow the fuzz seed corpus** from sanitized beta traffic.

## Verdict

The node resisted every hostile input I could reach it with, failed corruption
loudly rather than silently, and — importantly — **never mutated state on a
rejected operation**. The meaningful gaps are a detection gap (now closed) and a
consensus decision that is deliberately left to governance.
