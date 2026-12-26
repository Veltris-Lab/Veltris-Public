# Core Code Audit

A deep review of the Veltris core subsystems, conducted as an adversarial
engineering exercise: **assume every subsystem may contain hidden defects, then
try to prove correctness or find where it fails.** No features were added and no
consensus, protocol, storage, wallet, or networking behavior was changed.

**Build audited:** `v0.1.37-beta-rc3` line (post-RC3 `main`).
**Companion documents:** [../SECURITY-AUDIT.md](../SECURITY-AUDIT.md) (security
findings M-1/M-2 etc.) and [Known-Issues.md](Known-Issues.md). This audit does not
restate those; it extends them and carries their open items into the risk matrix.

---

## Executive summary

The core is in **good structural shape**. The highest-risk areas — consensus
validation, storage framing, and untrusted-input parsing — are defensively written
and were the focus of this review. I found **no new Critical or High defects**.

What I positively verified (details per module below):

- **Determinism holds in consensus paths.** Every consensus-affecting computation
  iterates ordered `Vec`s; `HashMap`s appear only as lookup tables, never as the
  iteration source for a consensus value. The storage index rebuild explicitly
  sorts by offset. This is the classic blockchain footgun and it is avoided.
- **Storage record parsing is bounds-safe.** `parse_record` length-checks before
  every fixed-offset index, caps `payload_len` against `MAX_RECORD_BYTES` *before*
  allocating, verifies payload and record CRCs before deserializing, and
  cross-checks the framed hash against the decoded block's hash.
- **Untrusted network input is bounded.** P2P messages are read through a
  length-capped line reader (`MAX_MESSAGE_BYTES`); inbound connections are capped
  in total and per-IP with RAII accounting (audit finding M-1, fixed).
- **The explorer escapes untrusted path input.** `/address/<x>` and `/tx/<x>`
  route their parameters through `escape_html` and render the escaped value.
- **Lock ordering is consistent.** RPC handlers acquire chain → mempool → peers in
  the documented order; no inversion was found in the reviewed paths.

**New findings: 4 (all Low or Future).** The most interesting is a deliberate but
previously undocumented consensus rule (**A-1**) where block *validation* is
stricter than block *application*, guarded only by a code comment that claimed the
opposite. That comment has been corrected — the only code change in this phase,
and it is comment-only.

**Honest limitation:** this is a targeted, evidence-driven review, not a proof.
Absence of findings in a module is **not** proof of correctness — it means the
patterns I probed for were not present. Depth varied by module (table below).
The dominant open risk remains the pre-existing **M-2 (no block-timestamp
bounds)**, not anything found here.

## Method and coverage depth

I audited by reading the hot paths and probing for specific defect classes:
nondeterministic iteration, unchecked integer arithmetic, allocation driven by
untrusted lengths, unguarded indexing/slicing, panics on untrusted input, lock
inversion, and unescaped output.

| Depth | Modules |
|---|---|
| **Deep** (read hot paths line by line) | blockchain/chain, consensus & validation, storage (`storage_v2`), explorer output encoding, P2P input bounds & connection limits, RPC lock ordering |
| **Moderate** (targeted pattern review) | mempool, types/serialization, wallet, cryptography surface, configuration, CLI, logging, metrics, peer manager |
| **Lighter** (interface + docs review) | mining/miner, faucet, launcher, pool, GPU miner (hardware-dependent), database/index layer |
| **Excluded** (test harnesses, not production) | `net_sim`, `soak`, `attack_sim`, `stress`, `bench`, `fuzz_smoke`, `package` |

---

## Per-module findings

### blockchain / chain (`src/chain.rs`)
**Responsible for:** chain state, block validation, fork choice/reorg, O(1)
indexes (balances, nonces, tx/address), persistence.
**Invariants:** supply never exceeds `MAX_SUPPLY_STARDUST`; no duplicate tx ids in
a block; nonces strictly sequential per sender; no overspend; tip = highest
cumulative work.
**Trusted:** its own persisted store (re-validated on load). **Untrusted:** blocks
and transactions from peers/RPC.
**Verdict:** validation is ordered, deterministic, and checks supply/duplicates/
nonce/balance before any mutation. Overlay-based validation touches only the
addresses a block moves. **Findings: A-1, A-2, A-3(pre-existing).**

### consensus & validation
**Invariants:** identical accept/reject decision on every node for the same block.
**Verdict:** deterministic — no `HashMap` iteration feeds a consensus decision;
work sums use `u128`; supply uses `checked_add`. The accept/reject rule set is
stable across nodes because it is pure over the block plus indexed state.
**Finding: A-1** (validate is intentionally stricter than apply; now documented).

### mining (`src/miner.rs`, miner CLI, pool, GPU)
**Responsible for:** template building and nonce grinding. Holds no consensus
authority — submitted blocks are fully re-validated by the chain.
**Verdict:** no defect found. GPU results are trust-but-verify by design
(`--verify-gpu` reproduces the CPU reference bit-for-bit; a miscompute is caught
before submission). Template selection ordering does not affect consensus, since
miners are free to choose transactions.

### mempool (`src/mempool.rs`)
**Responsible for:** pending txs, anti-spam policy (count caps, per-address caps,
min relay fee, fee eviction), nonce ordering.
**Untrusted:** every transaction.
**Verdict:** bounded by explicit caps, so untrusted input cannot drive unbounded
growth. Backing store is a `HashMap`, but block selection sorts before choosing,
so selection is not exposed to raw map order. Mempool contents are node-local and
never consensus-critical. No defect found.

### wallet (`src/wallet.rs`) & cryptography
**Responsible for:** Ed25519 keys, addresses, signing, wallet file I/O.
**Verdict:** no defect found in the reviewed surface. Signature verification is
delegated to `ed25519-dalek`. Wallet files are read with a size limit. Private
keys are redacted by the logger and are never printed by the launcher (verified
live during RC3 validation). **Carried forward:** pre-existing **L-2** — signatures
lack a chain-id/network domain separator, so a signed tx is theoretically
replayable across networks; mitigated in practice by distinct genesis/network
magic and cross-network rejection tests. Fixing it is a **consensus change** and is
deferred.

### storage / database (`src/storage_v2.rs`, chain persistence)
**Responsible for:** durable append-only block store, index/metadata, crash
recovery, migration/rollback, single-writer lock.
**Untrusted:** the on-disk bytes (may be corrupt, truncated, or hostile).
**Verdict:** the strongest module reviewed. Bounds are checked before every
fixed-offset read; `payload_len` is capped before allocation; both payload and
record CRCs are verified before `serde_json` ever sees the bytes; the framed hash
must equal the decoded block's hash. Torn tails are trimmed, interior corruption
fails loudly rather than serving bad data, and index/metadata rebuild from
`blocks.dat`. Index rebuild sorts by offset (deterministic). No defect found.

### networking / P2P (`src/p2p.rs`)
**Responsible for:** framing, header-first sync, inventory gossip, peer scoring
and bans, inbound connection limits.
**Untrusted:** everything on the wire.
**Verdict:** message reads are length-capped (`MAX_MESSAGE_BYTES`), so a hostile
peer cannot force unbounded allocation with an endless line. Inbound connections
are capped in total and per-IP with RAII release on every exit path including
panic (**M-1, fixed**). Malformed messages are scored, not fatal. No new defect
found. **Residual (documented in SECURITY-AUDIT):** caps bound connection *count*,
not connection *rate* — a front-of-node firewall is recommended for public
exposure.

### peer manager (`PeerBook`)
**Verdict:** addresses are validated by a single canonical checker
(`valid_peer_addr`), duplicates are rejected at insert, and the node reuses that
same checker for up-front config validation — so a config check can never reject an
address the peer book would accept. No defect found.

### RPC (`src/rpc.rs`)
**Untrusted:** all HTTP bodies and paths (bound to `127.0.0.1` by default).
**Verdict:** request bodies are size-limited; lock order chain → mempool → peers is
respected consistently in the reviewed handlers, so the documented ordering
protects against deadlock. **Carried forward:** pre-existing **L-1** — RPC and
explorer have **no authentication**; this is by design for a localhost binding and
is the operator's responsibility if exposed. `POST /wallet/send` must never be
public.

### explorer (`src/explorer.rs`)
**Untrusted:** URL path segments.
**Verdict:** `/address/<x>` and `/tx/<x>` escape their parameters and render the
**escaped** value (verified at the render site, not just the call site) — no
reflected-XSS found in the reviewed routes. Unknown routes return a static error
page. Note the `/wallet` page performs unauthenticated spending and is explicitly
local-dev only; a public explorer deployment must not expose it (already called out
in [Testnet-Operations.md](Testnet-Operations.md)).

### faucet (`src/faucet.rs`)
**Verdict:** serve mode enforces per-address and per-IP cooldowns, a maximum
payout, and a daily UTC-rollover budget; rejections are counted. It spends only via
the funding node's RPC and never handles keys directly. **Carried forward:**
pre-existing **L-3** — CAPTCHA is abstracted but not wired (disabled by default).
No new defect found.

### launcher (`src/launcher.rs`)

> **THIS SECTION IS STALE AND IS NOT CURRENT COVERAGE.** It reviews the launcher
> as it was before `bd614ca` (2026-12-26), which re-pointed it from the retired
> prototype stack at the shipping economic node and wallet. The code it
> describes — spawning `node` and polling RPC — no longer exists. The launcher
> now drives `veltris-node` with `node.toml` and an encrypted `wallet.vwlt`, and
> it has 20 of its own tests. **It has not been audited since.** Do not cite this
> verdict as review coverage of the shipping launcher; it is kept because
> deleting a past finding's record would lose the history, not because it still
> holds.

**Verdict (as of RC3, on code since replaced):** a usability wrapper with no
protocol logic; it spawns `node` and polls RPC. Verified during RC3 that it
prints the wallet **address only** and never the private key, in console or log.
Panics are suppressed to a friendly one-line error unless `VELTRIS_DEBUG` is
set. No defect found.

**What has changed and would need reviewing.** The launcher no longer polls RPC:
it reads the node's own `/status` observe endpoint over HTTP/1.1 and judges six
distinct liveness outcomes, so that a port held by another service can never be
reported as Veltris connectivity (`8056f1e`). It renders peers, sync, mempool
and mining only for a node that answered on the configured genesis. It still
handles no private keys: the binary contains no `--passphrase`,
`passphrase-fd` or `VELTRIS_PASSPHRASE`, and passphrase prompting belongs to
`veltris-node`, whose stderr the launcher inherits. The address-only property
above was re-checked by hand on 2026-12-26 and still holds. None of that is a
substitute for an audit pass.

### configuration (`src/node.rs` resolve/validate)
**Verdict:** config is validated **before** startup — port collisions and in-use
ports, mempool bounds, connection-cap sanity (including per-IP ≤ total), mine
interval, log level, storage format, and (since Phase 73) malformed seed/peer
addresses reported together with an actionable message. Unknown TOML keys are
rejected, so a private key cannot hide in the config. No defect found.

### logging (`src/logging.rs`)
**Verdict:** four levels, errors/warnings to stderr, size-capped file with one
rotation, and **automatic redaction** of `private_key`/`pk_b64`/`secret`/`private
key` values — with tests asserting the key is gone and the address preserved.
Timestamps are readable UTC (Phase 73). No defect found. Redaction is
pattern-based, so a *novel* secret-bearing field name would not be masked — noted
as accepted (**C-2**).

### metrics (`src/metrics.rs`)
**Verdict:** observational only; counters/gauges contain no addresses or peer
identities. Counter reset on restart is standard Prometheus semantics. **Gap:** no
orphan/reorg metric (**A-3**), and thin unit coverage (**A-4**).

### CLI (all binaries)
**Verdict:** help text is complete with examples for the launcher; the node prints
usage on a parse error and a clean `error: …` with no backtrace. **Carried
forward:** pre-existing **LOW-2/LOW-3** — `--help`/`-h` is not universally handled
as a help flag and individual binaries lack `--version`.

---

## Findings detail

### A-1 — Validation is stricter than application for coinbase outputs (Low)

**Description.** `Chain::validate_next_block` builds its balance/nonce overlay from
`block.txs.iter().filter(|tx| !tx.is_coinbase())`, so a coinbase credit is absent
from the overlay. `IndexState::apply_block` credits **every** tx recipient,
including the coinbase. Net effect: a coinbase output is **not spendable by a later
transaction in the same block** — such a block is rejected as an overspend. The
adjacent comment previously claimed the overlay checks were "identical to applying
the block onto a clone of the maps," which is **not** true in this case.

**Impact.** No state corruption and no consensus divergence today: validation runs
before application, is the stricter of the two, and is identical on every node, so
all nodes reject such a block. The real risk is **to future maintainers** — acting
on the inaccurate comment by including the coinbase in the overlay would make
previously invalid blocks valid, i.e. a silent hard fork.

**Likelihood.** Low today (requires a block spending its own coinbase); the
maintainer-error path is the realistic risk.

**Suggested fix.** **Documentation only.** The comment has been corrected in this
phase to state the rule explicitly and warn that changing it is a hard-forking
consensus change. Consider also stating the rule in `Consensus.md`.
**Does the fix change consensus?** **No** — comment-only, zero behavior change.
*Changing the code to match the old comment WOULD be a consensus change and must
not be done outside the governance process.*

### A-2 — Invariant-dependent panics in `IndexState::apply_block` (Low)

**Description.** `apply_block` uses `.expect("validated chain has no overflow")` and
`.expect("validated chain never overspends")`. These are correctness assertions that
hold only because validation always precedes application (and the store is
re-validated on load).

**Impact.** If any future path ever applies an unvalidated block, the node panics
instead of returning an error. Today no such path exists, so this is a latent
robustness concern, not a live bug. A panic here is arguably *preferable* to
silently corrupting balances.

**Likelihood.** Very low.

**Suggested fix.** Leave as-is (documented). If ever changed, convert to a returned
error rather than removing the check — never allow silent wrap/underflow.
**Consensus change?** No.

### A-3 — No orphan/reorg observability (Future)

**Description.** There is no metric or counter for orphaned blocks or reorg
depth/frequency. Operators must infer them indirectly from
`veltris_blocks_rejected_total` and cross-node height/chain-work comparison.

**Impact.** Reduced ability to detect a fork/reorg anomaly early on a live network.
No correctness impact.

**Likelihood.** N/A (observability gap).

**Suggested fix.** Add a non-consensus counter for reorgs (depth + count) and
orphan/side-block admissions, exposed via `/metrics`. Purely additive.
**Consensus change?** No.

### A-4 — Test-suite flakiness and thin coverage in a few modules (Low)

**Description.** Two distinct issues observed first-hand:
1. **Port-contention flakiness.** Integration tests that spawn real nodes
   (`net-sim` paths) fail intermittently when other node processes occupy the same
   devnet ports. Observed twice during this work; each time an isolated re-run
   passed (11/11) and a clean full run was 400/0. Related to the documented
   **LOW-1**.
2. **Thin unit coverage** in `metrics.rs` (2 tests), `fuzz.rs` (2), `bootstrap.rs`
   (4) relative to their role.

**Impact.** CI noise and reduced confidence in a failing signal; a genuine
regression could be dismissed as "the flaky one."

**Suggested fix.** Allocate per-test unique ports (or a port broker) for
node-spawning tests so they cannot collide; document `--test-threads=1` as the
supported local invocation until then. Add unit tests for metric rendering and
bootstrap backoff/dedup edges. **Consensus change?** No.

---

## Risk matrix

| ID | Finding | Severity | Likelihood | Impact | Consensus fix? | Status |
|---|---|---|---|---|---|---|
| **M-2** | No block-timestamp bounds (pre-existing) | **Medium** | Low–Med | Bounded difficulty time-warp; cannot forge coins/PoW/signatures | **Yes** | Open — deferred to a coordinated upgrade |
| **MED-1** | Storage v2 certification soak | Medium | — | v2 is now the default; required 72h certification soak passed in Round 2 (72.05 h) | No | **Resolved** |
| **MED-2** | RPC handle/socket churn under sustained polling | Medium | Med | Resource growth under heavy miner polling | No | Mitigated (throttle + worker pool) |
| **A-1** | Validate stricter than apply (coinbase) | **Low** | Low | Maintainer hazard → silent hard fork if "fixed" | No (docs) | **Fixed (comment)** |
| **A-2** | Invariant-dependent panics in `apply_block` | Low | Very low | Panic instead of error on an impossible path | No | Accepted |
| **L-1** | RPC/explorer unauthenticated | Low | Med if exposed | Operator responsibility; localhost by default | No | Accepted by design |
| **L-2** | Signatures lack chain-id domain separator | Low | Low | Theoretical cross-network replay | **Yes** | Deferred |
| **L-3** | Faucet CAPTCHA not wired | Low | Med | Faucet abuse | No | Open (pre-launch item) |
| **A-4** | Test flakiness / thin coverage | Low | Med | CI noise, masked regressions | No | Open |
| **A-3** | No orphan/reorg metric | Future | — | Observability gap | No | Open |
| **I-1** | Unchecked balance additions | Informational | Very low | Bounded by supply cap (4.2e15 ≪ u64::MAX) | No | Accepted |

No **Critical** or **High** findings were identified in this audit.

## Testing review

- **Distribution:** 400 tests across 21 suites. Well covered: `p2p` (55), `types`
  (38), `chain` (33), `rpc` (30), `explorer` (18), `storage_v2` (17), `mempool` (15),
  `veltrishash` (14, incl. frozen vectors). Plus integration suites
  (`properties.rs` 8, `cross_network.rs` 5, `fault_injection.rs`).
- **Flaky:** node-spawning integration tests under port contention (**A-4**); the
  documented **LOW-1** parallel race. Both are environmental, not logic defects —
  but they are real and should be engineered away rather than tolerated.
- **Untested / thin paths:** metric text rendering, bootstrap backoff/jitter edge
  cases, launcher failure branches, faucet budget rollover boundaries.
- **Missing edge cases worth adding (all non-consensus):** a block that attempts to
  spend its own coinbase (locks in the **A-1** rule as a regression test — high
  value, since it pins a consensus rule that is currently only enforced implicitly);
  config validation for IPv6 seeds; storage `parse_record` at exact boundary lengths.
- **Duplicate tests:** none materially wasteful found; overlap between
  `properties.rs` and per-module unit tests is intentional (property vs example).
- **False assumptions:** the `apply_block` `.expect` messages encode an assumption
  ("validated chain never overspends") that is true only by call-order convention,
  not by type. Documented as **A-2**.

## Technical debt

1. **Implicit consensus rules.** A-1 shows a consensus-relevant rule enforced by
   code structure and (until now) an inaccurate comment. Consensus rules should be
   stated in `Consensus.md` and pinned by tests.
2. **Panic-as-invariant.** Widespread `.unwrap()/.expect()` on lock acquisition and
   internal invariants. Acceptable in a single-process node (a poisoned lock is
   unrecoverable anyway) but it means a bug surfaces as a crash.
3. **Test isolation.** Integration tests share fixed ports; needs a port broker.
4. **Observability gaps.** No reorg/orphan metrics; RSS only on Linux.
5. **Single-platform validation.** Only Windows x86_64 is maintainer-validated.

## Recommended fixes (prioritized, all non-consensus)

1. **Add a regression test** asserting a block spending its own coinbase is
   rejected — pins the A-1 rule so it cannot be changed accidentally. *(highest
   value-to-risk ratio in this list)*
2. **Fix test port isolation** (A-4) so failures are trustworthy.
3. **Add reorg/orphan metrics** (A-3).
4. **State the coinbase rule in `Consensus.md`** alongside the corrected comment.
5. **Wire a CAPTCHA provider** before any public faucet (L-3).
6. Backfill unit tests for metrics/bootstrap (A-4).

None of the above changes consensus, PoW, wallet, storage, serialization, RPC
compatibility, or the networking protocol.

## Items intentionally accepted

- **C-1 — Apply is more permissive than validate (A-1).** Accepted as-is; the
  asymmetry is safe because validate always runs first and is stricter. Changing it
  is a hard fork.
- **C-2 — Pattern-based log redaction.** Masks known secret field names; a novel
  field name would not be masked. Accepted — the code never logs raw wallet
  structures, and RC3 verified zero key leakage.
- **C-3 — Unauthenticated RPC/explorer on localhost (L-1).** By design; exposure is
  an operator decision requiring a TLS reverse proxy with auth.
- **C-4 — Panic on poisoned mutex.** A poisoned lock means an earlier panic already
  broke an invariant; failing fast is the correct behavior for a node.
- **C-5 — Unchecked balance additions (I-1).** Provably bounded by the supply cap.
- **C-6 — GPU trust-but-verify.** A GPU miscompute cannot produce an accepted
  invalid block; the node re-validates every submission.
- **C-7 — M-2 timestamp bounds.** Accepted **for an isolated private beta only**;
  must be resolved via the governance process before any public/mainnet launch.

---

## Conclusion

No new Critical or High defects were found. The subsystems most likely to harbor
catastrophic bugs — consensus validation, storage framing, and untrusted-input
parsing — are written defensively and held up under targeted probing. The single
most valuable outcome of this audit is **A-1**: an implicit consensus rule that was
documented incorrectly in-code and is now stated explicitly, plus a recommended
regression test to pin it.

The gating risk for going beyond a private beta is unchanged and is **not** from
this audit: **M-2 (block-timestamp bounds)** and single-platform validation. The
72-hour Storage v2 certification soak has passed.

**This audit reduces uncertainty; it does not establish correctness.** Independent
external review remains an open roadmap item and should not be substituted by this
document.
