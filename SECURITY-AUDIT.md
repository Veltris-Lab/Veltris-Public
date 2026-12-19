# Veltris — Security Audit

> **Current-consensus note (added later):** this audit reviewed a build with the
> 42,000,000 VLTR supply cap, and its references to "the 42M cap" describe that
> build. The later 40M exact-emission consensus change set the cap to 40,000,000
> VLTR (4,000,000,000,000,000 Stardust) and ends the block subsidy after height
> 940,000. The overflow reasoning below still holds: 4.0e15 ≪ `u64::MAX`.

**Build audited:** `private-beta-rc1-candidate` @ commit `5f3f4638` · version `0.1.37`
**Date:** 2026-07-14
**Auditor stance:** first look, read-only.

> **Provenance note (added later):** the project does **not** count this
> review as an independent external security audit, and nobody should present it
> as one. No auditor or organisation is named, and the review's own conclusion
> (below) says "no independent third-party audit has yet occurred". This line
> previously read "independent external review"; it was corrected because it
> contradicted that conclusion and [SECURITY.md](SECURITY.md).

> **Fuzzing scope note (added later):** this review covered the earlier
> prototype stack (the modules listed under **Method**). Its references to
> fuzzing — "fuzz targets (`fuzz`)", `p2p_message`, "fuzzed via the `fuzz`
> targets" — mean the fourteen prototype-era targets, the set Mainnet-Criteria
> M-20 names. They do not cover the shipped `veltris-node` stack: its VFP1,
> VBP1 and VTP1 wire decoders, economic transaction and block-body decoding,
> wallet store, `send/` files, `node.toml` and seed entries. Fuzz targets for
> those were added separately, in commit `e034002`, and have had only short
> runs. Neither set has had the published ≥1 CPU-week run M-20 requires, and
> M-20 is not met. See [docs/Fuzzing.md](docs/Fuzzing.md).

**Method:** manual source review of the consensus-critical library modules
(`chain.rs`, `types.rs`, `storage_v2.rs`, `wallet.rs`, `mempool.rs`, `p2p.rs`,
`network.rs`, `veltrishash.rs`, `rpc.rs`), dependency inspection (`Cargo.toml` /
`Cargo.lock`), and corroboration against the in-repo adversarial harness
(`attack-sim`), fuzz targets (`fuzz`), and property tests. **No source code was
modified.** No external tooling (e.g. `cargo audit`) was executed in this pass.

> **Scope note:** this is a focused review of the security-critical surface plus
> corroboration from existing test evidence — not an exhaustive line-by-line
> audit of all ~32k lines. Confidence is stated at the end.

## Severity legend
Critical · High · Medium · Low · Informational

## Findings at a glance
| ID | Severity | Area | Title |
|----|----------|------|-------|
| M-1 | Medium | Networking | Unbounded inbound P2P connections (thread/resource exhaustion) — ✅ **FIXED** (inbound total + per-IP caps) |
| M-2 | Medium | Consensus | No block-timestamp validation (bounded difficulty time-warp) |
| L-1 | Low | RPC | RPC/Explorer have no authentication (localhost-only by design) |
| L-2 | Low | Wallet/Consensus | Transaction signatures lack a network/chain-id domain separator |
| L-3 | Low | Mining/Infra | Faucet is rate-limited but has no CAPTCHA |
| I-1 | Informational | Consensus | One unchecked balance addition (safe under the supply-cap invariant) |
| I-2 | Informational | Rust safety | `now_unix_seconds().expect()` panics on a pre-1970 clock |
| I-3 | Informational | Rust safety | High `.unwrap()` count (concentrated in bins/tests) |
| I-4 | Informational | Supply chain | Builds are not bit-for-bit reproducible (MSVC) |
| I-5 | Informational | Mining | GPU results are trust-but-verify (by design) |

**No Critical or High findings.**

---

## 1. Consensus

Reviewed: `Chain::validate_next_block`, `Block::validate_with_pow`,
`Chain::next_difficulty` / `adjust_difficulty`, `Chain::reorg_to` (fork choice),
`apply_block` / `apply_blocks`, supply/reward math.

Strengths:
- Block validation enforces height, prev-hash linkage, the exact scheduled
  difficulty, PoW (`hash_meets_difficulty`), stored-hash == recomputed
  `pow_hash` (so any tx tampering breaks the Merkle-root-committed PoW), no
  duplicate tx ids, the 42,000,000 VLTR supply cap via `checked_add`, and
  per-sender nonce + balance checks.
- Coinbase must be first, pay **exactly** `reward + fees` (`checked_add`), carry
  `fee = 0` and `nonce = height`; extra coinbases are rejected.
- Fork choice is by **cumulative work** (`block_work = 16^difficulty` summed),
  not height; reorg candidates undergo full contextual re-validation before
  replacing the tip; equal-work does not trigger a reorg. Duplicate/side-chain
  blocks and replays are exercised by `attack-sim` (0 accepted-invalid across
  seeds) and the property tests (`reorg == full rebuild`).
- Genesis is empty (no premine), pinned per network by full equality in
  `Chain::load`.

### M-2 — No block-timestamp validation
- **Severity:** Medium (Low for the isolated private beta; Medium→High for a public network)
- **Location:** `src/types.rs` (`Block::validate_with_pow`), `src/chain.rs` (`next_difficulty`)
- **Description:** A block's `timestamp` is not bounded — there is no
  "not-too-far-in-future" cap and no median-time-past / monotonicity rule. The
  retarget computes `span = tip.timestamp - window_start.timestamp` (via
  `saturating_sub`) and feeds it to `adjust_difficulty`.
- **Potential impact:** A miner that controls a retarget window can bias the
  timestamp span to nudge difficulty (a classic "time-warp"). Impact is
  **bounded**: `adjust_difficulty` moves difficulty by at most ±1 step per
  window and clamps to `[MIN_DIFFICULTY, MAX_DIFFICULTY]`, and timestamps cannot
  forge coins, PoW, or signatures. It can modestly speed/slow issuance timing,
  not break the supply cap.
- **Recommended mitigation:** Before a public testnet, add a future-drift bound
  (reject `timestamp > now + N` seconds) and a median-of-last-k monotonicity
  rule. This is a **consensus rule change** and must be a coordinated upgrade,
  not a beta hotfix. Acceptable to defer for the isolated private beta.

*(Otherwise: no findings.)*

---

## 2. Storage

Reviewed: `storage_v2.rs` append log, framing/CRC, recovery, rollback, migration,
atomicity, fsync ordering; `chain.rs` v1 persistence + rebuild-on-load.

Strengths:
- Records are framed with `RECORD_MAGIC` + length + **two CRC-32C checksums**
  (payload CRC and whole-record CRC); a torn or corrupt tail is detected and the
  log truncates to the last valid record (`Corrupt` on bad magic/len/CRC).
- **Durable ordering is correct:** `blocks.dat` is appended and `sync_all()`
  (fsync / `FlushFileBuffers`) **before** any metadata pointer is advanced;
  metadata and index are written temp → `sync_all()` → atomic `rename`.
- Missing/corrupt metadata and index rebuild from the validated block log; cold
  load runs full consensus re-validation; a single-writer directory lock
  prevents two writers. Rollback writes its marker first.
- v1 never trusts `index.json` — it always rebuilds from the validated chain.
- Fault-injection suite + the 12.74 h chaotic soak (292 fault injections, 34
  forced kills, 53 migrations / 52 rollbacks) showed 0 corruption / data loss.

**No findings.** (Durability model is sound; corruption is *detected*, and the
worst case on power loss is loss of an un-fsynced trailing record, never a
corrupt chain.)

---

## 3. Wallet

Reviewed: `wallet.rs` key generation, storage, signing, verification;
`types.rs` nonce/replay/balance.

Strengths:
- Keys are Ed25519 (`ed25519-dalek` 2.x) generated from **`OsRng`** (OS CSPRNG) —
  correct randomness source. `zeroize` is in the tree for key-material hygiene.
- Signing/verification use the vetted `ed25519-dalek` API. `Tx::verify` checks:
  signature present + well-formed, valid public key, signature over the exact
  signable bytes, `from == SHA-256(public_key)` (binds the address to the key),
  positive amount, valid `to` format.
- Nonces are per-account and strictly sequential (enforced in
  `validate_next_block` and the mempool) → replay protection within a network.
- Balance math uses `checked_add` / `total_cost() -> Option` (overflow-safe);
  the wallet file is size-capped (`MAX_WALLET_FILE_BYTES`) on load.

### L-2 — Transaction signatures lack a network/chain-id domain separator
- **Severity:** Low
- **Location:** `src/types.rs` (`Tx::signable_bytes` = `from|to|amount|fee|nonce|timestamp`)
- **Description:** The signed payload does not include a network/chain identifier.
  Cross-network replay protection therefore relies on divergent account
  nonce/balance state and chain isolation rather than on a domain separator in
  the signature itself.
- **Potential impact:** Low. Networks are isolated (distinct genesis/magic) and
  a replayed tx needs the same sender to have the identical nonce **and**
  sufficient balance on the other network — practically self-preventing. Still,
  explicit domain separation is defense-in-depth. Cross-network injection is
  tested and rejected by `attack-sim`.
- **Recommended mitigation:** Consider binding the network/chain-id into the tx
  signable bytes at the next coordinated consensus upgrade (not a beta change).

*(Otherwise: no findings — key generation, storage, signing, verification, nonce
handling, and balance correctness are sound.)*

---

## 4. Networking

Reviewed: `p2p.rs` framing, handshake/identity, misbehavior scoring/bans, read
caps, timeouts, the accept loop.

Strengths:
- Newline-delimited JSON with a hard **64 MiB per-message cap**
  (`MAX_MESSAGE_BYTES` + `read_line_capped`) — closes the earlier unbounded-line
  DoS. Read/write **timeouts** bound slow connections.
- Peer misbehavior scoring + temporary bans; network-identity handshake;
  inventory-based gossip with a loop-guard (`SeenInventory`). Malformed/oversized
  packets are scored and dropped; covered by `attack-sim` (p2p scenario) and
  fuzz (`p2p_message`).

### M-1 — Unbounded inbound P2P connections — ✅ FIXED
- **Severity:** Medium (High for a public, internet-exposed network)
- **Status:** **FIXED** (post-audit hardening). Was: the listener spawned one OS
  thread per inbound connection with no cap on the concurrent connection count
  (per-connection memory and lifetime were bounded, but the count was not),
  allowing a connection-exhaustion DoS.
- **Location:** `src/p2p.rs` — server accept loop.
- **Fix:** The accept loop now consults a `ConnTracker` **before** committing any
  resources. Two bounds are enforced:
  - a **total inbound cap** (`max_inbound`, default **128**), and
  - a **per-IP inbound cap** (`max_inbound_per_ip`, default **8**), so a single
    host cannot consume the whole allowance (IPv4 and IPv4-mapped IPv6 are
    normalized to the same host).

  A connection over either cap is **closed immediately without spawning a worker
  thread**; hitting a cap is *not* misbehavior and does not ban the peer. Slots
  are released by an RAII `InboundGuard` on every exit path — normal close,
  rejected handshake, malformed message, timeout, **or a panic while serving** —
  so a slot can never leak. Outbound dials are accounted separately (counted, not
  capped) via an `OutboundGuard`.
- **Configuration:** `max_inbound_connections` / `max_inbound_connections_per_ip`
  in `veltris.toml`, or `--max-inbound` / `--max-inbound-per-ip` on the CLI.
  Values are validated at startup (both nonzero; per-IP ≤ total) with a clear
  error.
- **Observability:** `/health` reports a `connections` object and `/metrics`
  exports `veltris_p2p_inbound_connections`, `..._peak`, `..._inbound_rejected_total`,
  `..._outbound_connections`, `..._inbound_distinct_ips`, `..._inbound_max_per_ip`,
  and the configured caps — aggregates only, never a peer address.
- **Validation:** 11 library regression tests (total cap, per-IP cap, RAII
  release on disconnect / failed handshake / mass shutdown, flood never exceeds
  the cap, recovery after a slot frees, IPv4/IPv6 normalization, live-listener
  end-to-end) plus a dedicated `attack-sim --scenario connections` battery
  (connection flood, slow-handshake/slow-loris flood, connect/disconnect churn,
  single-IP saturation) — all green, node stays responsive and recovers.
- **Residual note:** Bounds the connection *count*; it does not add per-IP rate
  limiting of connection *attempts* (repeated connect/close churn), which the
  accept-and-close path already handles cheaply. A front-of-node firewall /
  rate-limiter is still recommended for public, internet-exposed deployment.

*(Otherwise: peer validation, handshake, malformed-packet handling, and sync
abuse resistance — sync requests carry bounded `limit` fields — reviewed with no
further findings.)*

---

## 5. Mining

Reviewed: `miner.rs` (CPU), `gpu_miner.rs` (CUDA), `pool.rs`, `veltrishash.rs`,
template/share/submission validation.

Strengths:
- Miners are **untrusted external clients**: the node fully re-validates every
  submitted block (`/mining/submit` → `validate_next_block`), so a malicious
  miner cannot inject an invalid block. Stale/duplicate submissions are rejected.
- GPU results are re-verified on the CPU against the reference hasher before
  submission, and again by the node; `--verify-gpu` checks frozen vectors
  bit-for-bit. Difficulty is enforced by the node, not the miner.
- Pool shares are validated; a share meeting network difficulty is forwarded and
  re-validated by the node. `gpu-miner` refuses SHA-256 templates (VeltrisHash
  only), preventing accidental cross-algorithm mining.

### L-3 — Faucet has no CAPTCHA
- **Severity:** Low
- **Location:** `src/faucet.rs`
- **Description:** The faucet enforces per-address and per-IP cooldowns plus a
  daily budget, but no CAPTCHA/proof-of-work challenge. Binds `127.0.0.1` by
  default; network exposure is the operator's choice.
- **Potential impact:** Low for an invite-only beta (test coins have no value).
  If exposed publicly, distributed clients could drain the daily budget.
- **Recommended mitigation:** Acceptable for the private beta; add an abuse
  challenge before any public faucet.

*(Otherwise: no findings — template validation, share verification, invalid-submission
rejection, and difficulty enforcement are node-authoritative.)*

### I-5 — GPU results are trust-but-verify (by design)
Informational: the GPU path is trusted only through CPU re-verification + node
re-validation. This is the correct design and not a weakness; noted for
completeness.

---

## 6. RPC

Reviewed every handler surface in `rpc.rs` (health/ready/hashrate/balance/
network/blocks/mining template+submit, POST /tx, /wallet/send) and `explorer.rs`.

Strengths:
- Binds **`127.0.0.1`** explicitly (not `0.0.0.0`). Request bodies are capped at
  **16 MiB** (`read_body_capped`). Expensive queries are bounded; explorer output
  is HTML-escaped (tested). No private key is ever returned; logs are redacted.

### L-1 — RPC/Explorer have no authentication
- **Severity:** Low (Informational under the intended deployment)
- **Location:** `src/rpc.rs` (module doc: "Local-dev only: binds 127.0.0.1, no auth"), `src/explorer.rs`
- **Description:** The RPC exposes fund-spending endpoints (`/wallet/send`,
  `/tx`) with no authentication, relying entirely on the localhost bind.
- **Potential impact:** If an operator re-binds the RPC to a public interface (or
  a hostile process shares the host), unauthenticated callers could spend the
  node's wallet or submit load. On a single-user localhost node the risk is nil.
- **Recommended mitigation:** Keep the RPC on localhost; document prominently
  that it must never be exposed. Add token auth + a "read-only vs wallet" split
  before any multi-user/hosted scenario. (Faucet/pool are the intended
  network-facing surfaces and carry body caps + rate limits.)
- **Later status (2026-10-02):** this finding describes the legacy prototype's
  RPC and explorer, and it still holds there: their `/wallet/send` is
  unauthenticated, and no authentication was added. The shipped economic stack
  (`veltris-node`) does not expose that interface: it serves no network
  wallet-spending endpoint, its HTTP operator surface is read-only, and spending
  goes through a local request queue protected by filesystem permissions.
  Mainnet-Criteria M-14 is recorded as met for the shipped stack under an owner
  scope decision; the legacy endpoint does not satisfy it.

**Denial of service / malformed / resource exhaustion:** body cap + localhost
bind + bounded queries mitigate these; malformed bodies return 400. No further
findings.

---

## 7. Cryptography

Reviewed: hashing (SHA-256 via `sha2`, BLAKE3 for VeltrisHash scratchpad, CRC-32C
for storage integrity), Ed25519 signatures, randomness, key handling,
serialization, and comparison patterns.

- **Hashing:** SHA-256 for tx/block ids and PoW preimage (commits the tx Merkle
  root); BLAKE3 (`pure` feature) for the memory-hard scratchpad; CRC-32C for
  non-security storage framing. Appropriate choices.
- **Signatures:** Ed25519 (`ed25519-dalek` 2.2.0) — verification is
  constant-time within the library.
- **Randomness:** the only security-relevant RNG is `OsRng` for key generation.
  All other "randomness" (soak/net-sim SplitMix, VeltrisHash BLAKE3-XOF
  scratchpad) is deterministic and non-security by design.
- **Timing attacks:** no secret-dependent branching found. Hash/PoW/address
  comparisons operate on **public** values (block hashes, PoW prefixes,
  addresses), where non-constant-time equality is not a leak. Secret-dependent
  operations go through `ed25519-dalek` (constant-time). `curve25519-dalek` is
  `4.1.3`, which includes the RUSTSEC-2024-0344 timing fix.
- **Serialization:** `serde` / `serde_json` with size caps on all external
  inputs (P2P 64 MiB, HTTP 16 MiB, wallet 64 KiB); fuzzed via the `fuzz` targets
  (the prototype stack's; see the fuzzing scope note at the top).

**No findings.**

---

## 8. Rust Safety

Reviewed: `unsafe`, panic paths, `unwrap`/`expect`, integer overflow, allocation
growth, recursion, concurrency.

- **`unsafe` (17 sites):** all in expected low-level locations — the `bench`
  counting allocator, the `gpu_miner` CUDA FFI, and `veltrishash` AES-NI
  intrinsics (with a safe software fallback). No `unsafe` in consensus, storage,
  wallet, networking, or RPC logic. Reviewed as correctly scoped.
- **Integer overflow:** value/supply/fee/reward math uses `checked_add` /
  `checked_mul` / `try_fold` / `saturating_*`; `as` casts are on bounded values.
  See I-1 for the one exception.
- **Concurrency:** shared state uses `Arc<Mutex<…>>`; lock scopes are short and
  released before I/O in the paths reviewed; no lock-ordering cycles observed in
  the consensus/RPC paths. The single-writer directory lock prevents two writers.
- **Allocation growth:** bounded by the input size caps above; the mempool is
  capped (10k txs / 100 per address) with fee-eviction.

### I-1 — One unchecked balance addition
- **Severity:** Informational
- **Location:** `src/chain.rs` (`validate_next_block`, credit `to_bal + tx.amount`)
- **Description:** The recipient credit uses a plain `+` rather than
  `checked_add`. It is **safe today**: total issued supply can never exceed
  4.2e15 Stardust (the 42M cap, enforced immediately above), which is far below
  `u64::MAX` (~1.8e19), so no single balance can overflow.
- **Recommended mitigation:** Use `checked_add` for defense-in-depth so the
  invariant is enforced locally rather than implicitly. (Release builds wrap;
  the supply cap makes the input unreachable.)

### I-2 — `now_unix_seconds().expect(...)`
- **Severity:** Informational
- **Location:** `src/types.rs` (`now_unix_seconds`)
- **Description:** Panics only if the system clock is set before 1970-01-01 —
  effectively unreachable on a real host. Not attacker-controllable.

### I-3 — High `.unwrap()` count
- **Severity:** Informational
- **Description:** ~1192 `.unwrap()` across the tree, but heavily concentrated in
  binaries and tests (e.g. `soak.rs`, `p2p.rs` tests, `rpc.rs` handlers over
  values just constructed). The consensus-critical library unwraps reviewed are
  infallible-by-construction (fixed-size slice `try_into`, freshly serialized
  JSON). A panic in a **node request handler** would abort that connection's
  thread, not corrupt the chain.
- **Recommended mitigation:** Add a `clippy::unwrap_used` lint gate on the
  library crate and convert any remaining request-path unwraps to graceful
  errors; wire `cargo audit` / `cargo deny` into CI as a standing control.

*(Otherwise: no findings — no recursion-on-attacker-input, no deadlock or race
observed in the reviewed paths; the 12.74 h soak showed 0 crashes.)*

---

## 9. Economic Review

- **Inflation:** issuance is bounded by `checked_add` against the 42M cap in
  `validate_next_block`; coinbase must pay **exactly** `block_reward(height) +
  fees` (fees recycled, not minted). No inflation path found.
- **Double spend:** prevented by per-account sequential nonces + balance checks
  (block and mempool), and by work-based fork choice with full reorg
  re-validation. `attack-sim` exercises overspend, nonce reuse, conflicting
  spends, and tx resurrection with 0 accepted-invalid.
- **Fee/reward exploits:** fee < min-relay rejected; coinbase fee must be 0;
  reward is a pure function of height. No exploit found.
- **Chain-split / selfish mining / eclipse:** standard PoW considerations apply.
  Selfish-mining and eclipse resistance depend on peer diversity and connection
  policy — see M-1 (connection cap) and the reliance on seed diversity. No
  protocol-level incentive bug found; these are operational/topology risks for a
  public network.
- **Timestamp manipulation:** see M-2 (bounded).

*(No new economic findings beyond M-2 and the topology notes above.)*

---

## 10. Dependency Review

Direct deps (11): `base64 0.22.1`, `blake3 1.8.5` (`pure`), `ctrlc 3.5.2`,
`ed25519-dalek 2.2.0`, `hex 0.4`, `rand_core 0.6.4` (+`getrandom 0.2.17`),
`serde 1.0.228`, `serde_json 1.0.150`, `sha2 0.10.9`, `tiny_http 0.12.0`,
`toml 0.8`. Total resolved crates: 74. `zeroize 1.9.0` present.

- **Known-CVE posture (good):** `ed25519-dalek 2.2.0` is post-2.0, so **not**
  affected by RUSTSEC-2022-0093 (the <2.0 double-public-key signing oracle);
  `curve25519-dalek 4.1.3` includes the RUSTSEC-2024-0344 timing fix. No known
  unpatched advisory identified in the crypto set at review time.
- **Abandoned/unnecessary:** none evident. The set is minimal, mainstream, and
  purpose-fit; `tiny_http` is the only network server dependency and is bounded
  by the body cap.
- **Supply-chain surface:** small (74 crates), no heavyweight/proc-macro-network
  dependencies beyond the norm.
- **Recommended mitigation:** run `cargo audit` (and ideally `cargo deny`) in CI
  on every build so advisories are caught continuously — this pass did not
  execute it. Pin/commit `Cargo.lock` (already tracked).

**No findings** (with the standing recommendation to automate `cargo audit`).

---

## Overall security assessment

### **Ready for private beta.**

No Critical or High findings. The consensus, storage, wallet, and cryptography
subsystems are sound: value/supply math is overflow-checked, blocks and their
transactions are Merkle-root-committed into the PoW, storage is crash-safe with
correct fsync ordering, keys use an OS CSPRNG, and the dependency set is current
and free of the well-known Ed25519/Curve25519 advisories. These conclusions are
corroborated by the in-repo adversarial harness (0 accepted-invalid), fuzzing,
property tests, and a 12.74 h chaotic soak with 0 corruption.

Of the two Medium items, **M-1 (unbounded inbound P2P connections) is now
FIXED** — the accept loop enforces a total and per-IP inbound connection cap
with RAII slot accounting, closing excess connections without spawning workers
(defaults 128 total / 8 per IP; configurable and validated at startup; covered
by regression tests and a dedicated attack-sim connection battery). **M-2 (no
block-timestamp bounds)** remains and, being a bounded difficulty time-warp with
no ability to forge coins/PoW/signatures, is acceptable for an **isolated,
invite-only, firewalled private beta** but **must be addressed before a public
testnet** as a coordinated consensus upgrade. A front-of-node firewall /
connection rate-limiter is still recommended for any public, internet-exposed
deployment (M-1 bounds the connection count, not the attempt rate). The Low and
Informational items are documentation/defense-in-depth improvements.

### Confidence level: **Moderate-to-High.**

High confidence in the consensus/storage/wallet/crypto conclusions, which were
reviewed directly and are backed by substantial existing test evidence.
Confidence is tempered to "moderate-to-high" overall because this was a focused
review of the critical surface (not an exhaustive line-by-line audit of all
~32k lines), no external static-analysis/`cargo audit` tooling was run in this
pass, and no independent third-party audit has yet occurred — which remains a
recommended gate before any public/mainnet exposure.
