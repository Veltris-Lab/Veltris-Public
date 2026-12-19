# Architecture Decision Records

Why Veltris is built the way it is. Each record states the decision, what else was
considered, why this option won, what was accepted as a cost, and what would
justify revisiting it.

These describe **decisions already made and in force**. Open decisions live in
[Protocol-Governance.md](Protocol-Governance.md).

---

## ADR-01 — Proof of work

**Decision.** Nakamoto proof of work. Difficulty is expressed as a count of
required **leading zero hex digits**; block work is `16^difficulty`; chains are
compared by cumulative work. VeltrisHash v1 (memory-hard) runs on devnet and beta;
testnet runs SHA-256. Mainnet PoW is VeltrisHash ([G-01](G-01-PoW-Decision.md)) on
the frozen economic consensus path; the legacy SHA-256 mainnet configuration is
retired and fails closed.

**Alternatives considered.** Proof of stake; hybrid PoW/PoS; delegated consensus.

**Reason selected.** PoW is the only mechanism that allows a genuinely fair launch
with **no premine and no privileged keys** — the project's founding constraint. It
needs no initial token distribution and no trusted validator set.

**Tradeoffs accepted.** Energy cost; low-hashpower vulnerability early in a chain's
life; slower finality than BFT-style consensus.

**Reconsideration triggers.** Sustained inability to attract hashpower; a
successful deep reorg on a live network; an energy-policy constraint that makes PoW
untenable. G-01 has since been decided: Mainnet uses VeltrisHash under the frozen economic consensus profile; this ADR does not reopen that decision.

## ADR-02 — Chain selection rule

**Decision.** Highest **cumulative work** wins. A reorg requires **strictly
greater** work, so equal-work ties keep the incumbent (first-seen) tip.

**Alternatives considered.** Longest-chain-by-height; GHOST/uncle-aware selection;
checkpoint-assisted selection.

**Reason selected.** Cumulative work is the only rule that is correct when
difficulty varies — height alone can be gamed with low-difficulty blocks. Requiring
*strictly* greater work avoids pointless tip-flapping between equal branches.

**Tradeoffs accepted.** Tie outcomes are node-local (nodes may have seen different
blocks first) — standard for PoW and self-resolving on the next block. No maximum
reorg depth and no finality guarantee.

**Reconsideration triggers.** Evidence of deep reorgs on a live network; a decision
to introduce checkpoints or finality (G-06).

## ADR-03 — Storage architecture

**Decision.** Two formats behind a gate. **v1 (`chain.json`)** — a full JSON
rewrite per block — is the **default**. **v2 (`blocks.dat`)** — append-only,
CRC-protected records with rebuildable index/metadata and a single-writer
directory lock — is **opt-in**. Migration and rollback are supported by
`migrate-storage`. The full chain is re-validated on every load.

**Alternatives considered.** An embedded key-value store (RocksDB/sled/LMDB); a
SQL database; keeping only v1.

**Reason selected.** v1 was the simplest thing that worked and is trivially
inspectable. v2 was added when profiling (P53/P54) showed v1's O(n)-per-block
rewrite would not scale, and was designed in-tree to avoid a heavyweight
dependency in a project with only ~10 direct deps. Storage v2 is now the default;
v1 remains available for legacy compatibility and rollback while v2 completes its required certification soak.

**Tradeoffs accepted.** Two code paths to maintain and test; v1 does not scale;
JSON storage is space-inefficient; O(height) startup revalidation.

**Reconsideration triggers.** v2 certification completing (G-12); startup revalidation becoming operationally painful; a need for random
historical access that an append-only log serves poorly.

## ADR-04 — Serialization

**Decision.** JSON via `serde` for storage, RPC and P2P. Crucially, **consensus
hashing does not use JSON**: `Block::compute_hash` and `Tx::signable_bytes` build a
manual pipe-delimited canonical string over an explicit field list.

**Alternatives considered.** A custom binary format; protobuf/CBOR/bincode.

**Reason selected.** JSON is human-inspectable (a real operational benefit while
debugging a young chain) and needs no schema tooling. Separating the **hash
preimage** from the **wire/disk encoding** means serialization details — field
order, unknown fields, library version, platform — **cannot** affect consensus.
Phase 77 verified this property holds.

**Tradeoffs accepted.** Larger payloads and slower parsing than a binary format
(measured: ~538 µs to parse a block, ~245 µs to serialize); unknown fields are
silently ignored on deserialize (Phase 77 F-3, accepted because hashing ignores
them anyway).

**Reconsideration triggers.** Bandwidth or parse cost becoming a bottleneck at
scale. Any change here is a protocol/storage change and must not touch the hash
preimage.

## ADR-05 — Wallet format

**Decision.** A single JSON file holding an Ed25519 keypair
(`private_key`/`public_key`/`pk_b64`/`address`). The address is the hex SHA-256 of
the public key. **No password encryption.** Reads are size-capped at 64 KiB.

**Alternatives considered.** Password-encrypted keystores (scrypt/argon2); BIP39
mnemonics + HD derivation; OS keychain integration.

**Reason selected.** Simplicity and transparency for a testing-stage coin, and it
keeps the wallet independent of any key-derivation standard. Ed25519 gives small,
fast, misuse-resistant signatures.

**Tradeoffs accepted.** **The file *is* the key** — no passphrase, no recovery
phrase, no derivation. Losing it loses the funds. This is documented prominently
in [Backup-Recovery.md](Backup-Recovery.md) and the new-user guide. Secrets are
kept out of logs by logger redaction (verified: the launcher never prints a key).

**Reconsideration triggers.** Mainnet with real value — passphrase encryption and
mnemonic backup become close to mandatory for consumer use. Note that changing the
format is a **wallet-format change** and needs an explicit migration path.

## ADR-06 — Transaction model

**Decision.** **Account/balance model** with a per-sender monotonic nonce, not
UTXO. Balances and nonces live in an O(1) in-memory index rebuilt from the chain.

**Alternatives considered.** UTXO (Bitcoin-style); account model with an explicit
state root.

**Reason selected.** Far simpler to implement correctly and to reason about;
replay protection is a single nonce comparison; balance lookup is O(1). For a
project prioritizing auditable correctness over feature surface, this removes a
large class of bugs.

**Tradeoffs accepted.** No native parallel-validation story (UTXO parallelizes
better); no built-in privacy from address-per-output; "duplicate inputs" and
UTXO-specific attacks are **not applicable** but neither are UTXO's benefits.
In-block transaction **ordering is significant** (a later tx can spend what an
earlier one paid) — locked by Phase 77 tests.

**Reconsideration triggers.** A need for parallel transaction validation at scale;
a privacy requirement.

## ADR-07 — Networking model

**Decision.** Plain TCP with **newline-delimited JSON** messages, thread-per-
connection, header-first sync, inventory-based gossip, peer scoring with temporary
bans, and bounded inbound connections (128 total / 8 per IP).

**Alternatives considered.** An async runtime (tokio); a binary framed protocol;
libp2p; encrypted/authenticated transport (Noise/TLS).

**Reason selected.** Thread-per-connection with hard connection caps is simple and
easy to audit; the audit found the panic surface is essentially lock-poisoning
only. Avoiding an async runtime avoided a large dependency and a class of
blocking-in-async bugs. Newline-JSON matches ADR-04's inspectability goal.

**Tradeoffs accepted.** Threads don't scale to tens of thousands of peers (the
128-connection cap makes this moot at current scale); **no transport encryption or
peer authentication** — traffic is observable and peers are unauthenticated (all
messages are independently validated, so this affects privacy, not correctness).
Strict protocol-version equality, which prevented rolling upgrades, was replaced
by supported-range negotiation in protocol v2 (G-16); a rolling upgrade has not
yet been rehearsed on testnet.

**Reconsideration triggers.** Needing far more concurrent peers; a requirement for
private or authenticated peer links; a protocol change that cannot be expressed by
widening the supported protocol range (G-16).

## ADR-08 — RPC model

**Decision.** A local HTTP/JSON API bound to `127.0.0.1`, **no authentication**,
with `/health`, `/ready`, `/metrics` (Prometheus), balance/tx/mining endpoints and
a spending endpoint (`POST /wallet/send`). Bodies are size-capped at 16 MiB.

**Alternatives considered.** JSON-RPC 2.0; gRPC; a Unix-socket control channel;
token authentication from the start.

**Reason selected.** Plain HTTP/JSON is usable from `curl`, PowerShell, and any
language with zero client tooling — which matters a great deal for the
"independent tester can do this from the docs" goal. Localhost binding makes the
default safe without credential management.

**Tradeoffs accepted.** A misconfiguration exposes a **spending** endpoint (L-1);
no per-endpoint authorization; not a standard RPC dialect, so generic tooling
doesn't apply.

**Reconsideration triggers.** Mainnet (add opt-in auth for spending endpoints,
D-09); a public read-only API offering; exchange/integration demand for JSON-RPC.

## ADR-09 — Explorer model

**Decision.** A **read-only HTML explorer served by the node itself** on a separate
port, rendering blocks, transactions, addresses, mempool and peers, plus a
local-only `/wallet` page with a send form.

**Alternatives considered.** A separate explorer service with its own database; no
built-in explorer; a JS single-page app against the RPC.

**Reason selected.** Zero extra infrastructure — every operator gets an explorer
for free, which is a large usability win for a testing network. Server-rendered
HTML avoids a build toolchain and keeps output escaping in one place (verified: the
escaped value is what is rendered).

**Tradeoffs accepted.** Shows only **that node's** view; no historical analytics or
cross-chain search; not built for public traffic (a public instance needs a caching
read-only reverse proxy); the `/wallet` page must never be exposed.

**Reconsideration triggers.** A public explorer with real traffic; demand for
richer search/analytics.

## ADR-10 — Mining model

**Decision.** Miners are **external processes** that pull a template over RPC
(`GET /mining/template`), grind nonces, and submit blocks (`POST /mining/submit`).
The node **re-validates every submission**. CPU (`miner`) and CUDA (`gpu-miner`)
miners ship, plus a share-based `pool`. GPU output is trust-but-verify:
`--verify-gpu` proves bit-exact parity with the CPU reference.

**Alternatives considered.** In-node mining only; Stratum; a mandatory pool
protocol.

**Reason selected.** Decoupling mining from the node lets miners be replaced,
optimized, or run on other hardware without touching consensus code. Because the
node re-validates everything, **a malicious or buggy miner cannot damage the
chain** — it can only waste its own effort.

**Tradeoffs accepted.** RPC polling has a cost (drove the MED-2 handle-churn issue
and the GPU-miner poll throttle); not Stratum-compatible, so third-party pool
software won't work out of the box.

**Reconsideration triggers.** Third-party pool operators wanting Stratum;
polling overhead at larger scale (push/long-poll templates).

## ADR-11 — Emission schedule

**Decision.** 100 VLTR initial block reward, halving every 210,000 blocks, integer
right-shift per era. Genesis mints nothing. Fees are paid to the miner **in
addition** to the subsidy (recycled, not new issuance).

**Alternatives considered.** Continuous/tail emission; a different halving
interval; fee burning.

**Reason selected.** A Bitcoin-shaped schedule is well understood, predictable, and
easy to verify; combined with no premine it makes the fair-launch claim concrete.

**Tradeoffs accepted.** Long-run security depends on fees once the subsidy decays —
the standard unsolved PoW question. Integer truncation means terminal emission
lands **slightly below** the cap (see ADR-12).

**Reconsideration triggers.** Evidence that fee revenue alone cannot secure the
chain (would require a tail-emission hard fork — a major governance event).

## ADR-12 — Total supply

**Decision.** `MAX_SUPPLY_VLTR` = 40,000,000 VLTR (`MAX_SUPPLY_STARDUST` =
4,000,000,000,000,000 Stardust), enforced as a **ceiling** via `checked_add` in
validation **and reached exactly** by the schedule: 100 VLTR halving every 210,000
blocks for heights 1..=940,000 (`FINAL_SUBSIDY_HEIGHT`), then a subsidy of 0.
Height 940,000 pays 6.25 VLTR; every halving up to it is an exact shift, so there
is no truncation residue and no partial final subsidy. Genesis mints nothing, and
miners still earn transaction fees after the subsidy ends.

*History:* this supersedes the earlier 42,000,000 VLTR decision, under which the
uncut halving schedule stopped 2,310,000 Stardust (~0.0231 VLTR) below the cap.

**Alternatives considered.** A round 21M/100M supply; the earlier 42M ceiling with
an uncut halving schedule that never reached the cap exactly.

**Reason selected.** 40M with 8 decimals gives ample divisibility, and ending the
subsidy at a whole block makes total issuance an exact, checkable number. The cap
is still enforced as a **ceiling** — "supply never exceeds the cap" is what
validation enforces and what tests assert.

**Tradeoffs accepted.** The subsidy ends at height 940,000, partway through era 4,
instead of tapering through further halvings. The exact total is **locked by tests**
(`total_emission_equals_the_supply_cap_exactly`) so the cut-off cannot drift.

**Reconsideration triggers.** None. Changing supply would be the most contentious
possible fork.

## ADR-13 — Fee model

**Decision.** A **flat, sender-declared fee** (any value, including zero, is
consensus-valid). Fees go to the miner via the coinbase. A **minimum relay fee** is
enforced by the **mempool only** — it is node policy, not consensus. Mempool
eviction is fee-ranked with per-address caps.

**Alternatives considered.** Fee-per-byte pricing; a consensus minimum fee; EIP-1559
style base-fee burning.

**Reason selected.** Keeps consensus minimal (fewer rules = fewer ways to fork) and
puts spam control where it belongs — in local relay policy that any operator can
tune without a fork.

**Tradeoffs accepted.** No fee market signal; a zero-fee transaction is valid in a
block even though nodes won't relay it; fee-per-byte would price large transactions
more fairly. This interacts with the open block-size question (G-02): without a
size limit *or* size-based pricing, nothing prices block space.

**Reconsideration triggers.** Real block-space contention; adoption of a
block-size limit (G-02), which would make a fee market meaningful.

---

## Cross-cutting principles

Two commitments recur across these records and are worth stating explicitly, since
they explain several otherwise-surprising choices:

1. **Keep consensus small.** Fewer consensus rules mean fewer forks and a smaller
   surface to get wrong. This is why fee policy, block-tx-count, and relay rules
   live *outside* consensus — and it is also the honest reason the block-size
   question (G-02) went unanswered for so long.
2. **Prefer dependency-free, inspectable implementations.** ~10 direct
   dependencies, an in-tree fuzz harness, hand-rolled storage, and JSON everywhere.
   This costs performance and some ergonomics, and buys auditability and
   reproducibility — the right trade for a chain whose main claim is correctness.
