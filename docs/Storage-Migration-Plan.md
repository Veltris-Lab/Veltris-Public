# Veltris Storage v2 — Migration Plan

## Current status

This document originated as the **Phase 55 design specification** for the
one-time migration from v1 (`chain.json`) to the v2 append-only store specified in
[Storage-v2-Design.md](Storage-v2-Design.md). The Phase 55 design sections below
(§7, §8, §11, §12 and the Phase 55 summary) are kept unchanged as historical
design context.

As of 2026-09-22:

- Storage v2 and `node migrate-storage` (dry-run, forward migration, rollback)
  are **implemented**.
- **Storage v2 is now the default** storage format; v1 (`chain.json`) remains explicitly selectable for legacy compatibility and rollback.
- The **≥100k real-chain migration/rollback certification has passed** — see the
  certification section below.
- The **72-hour storage-v2 / multi-node certification soak passed** in Round 2 after 72.05 hours; see [the certification report](release/Storage-v2-72h-Certification-2026-09-22.md).
- **G-12 / M-18 are complete.** Storage v2 is certified and default, with the required migration/rollback and soak evidence complete.

Overriding rules: **validate-before-commit**, **atomic switch-over**, **old data
preserved as a backup**, **wallets never touched**, and **never silently
reinterpret one format as another.**

---

## 100k migration/rollback certification — 2026-09-14

### Fixture generation

Generated with the `storage-cert` binary:

```
cargo run --release --bin storage-cert -- --data .\storage-cert-100000 --blocks 100000
```

| | |
|---|---|
| Network | devnet |
| Storage source format | v1 |
| Block construction | real proof of work and normal next-block validation |
| Height | 100000 |
| Block count (including genesis) | 100001 |
| Initial fixture tip | `0096b30afe12647908b430e2c0fe90256d5cd71b525468859512e0f7e11dc50e` |
| Fixture generation + reopen elapsed | 258.5 seconds |
| `chain.json` size | 57,143,919 bytes |

The fixture was persisted once and reopened through the normal
`Chain::load_on_network`, which fully revalidated it.

### Production migration path exercised

1. `node migrate-storage --data .\storage-cert-100000 --network devnet --dry-run`
   - fully validated the v1 chain at height 100000 / 100001 blocks;
   - built a temporary v2 store with 100001 records;
   - verified tip, height, block count, supply, balances, nonces, tx locations,
     and address history;
   - the dry-run made no persistent migration changes.
2. Real v1 → v2 migration, using the same production command without
   `--dry-run`
   - passed;
   - v2 activated;
   - `chain.json.bak` preserved.
3. Production `--rollback`
   - passed;
   - restored v1 and removed the v2 files.
4. Post-rollback production dry-run
   - the restored v1 chain fully validated again at height 100000 / 100001
     blocks;
   - all migration verification fields matched.
5. Second real v1 → v2 migration
   - passed again on the same chain.

Supply observed during migration verification: `1,000,000,000,000,000 Stardust`.

### Conclusion

- The M-18 requirement that **v1 → v2 migration plus rollback be verified on a
  real chain of ≥100k blocks is now satisfied.**
- Storage v2 is the default and the required certification soak passed; **M-18 is complete.**
- **M-17's technical requirements passed:** the Round 2 certification soak ran for 72.05 hours in a single run, ended converged with zero crashes, recovery failures, or violations, and is documented in the [certification report](release/Storage-v2-72h-Certification-2026-09-22.md). M-17 remains **pending publication** of that report ([Mainnet-Criteria](Mainnet-Criteria.md), current status).

---

## 7. Migration command

Preferred: a **node subcommand** (reuses the node's exact validation code, so a
migrated store is validated identically to a live chain):

```
node migrate-storage --data <dir> [--network <net>] [--dry-run] [--rollback] [--yes]
```

(An equivalent standalone `storage-migrate` binary is acceptable if we prefer to
keep it out of the node; the subcommand is recommended to avoid duplicating
validation.)

### Forward migration steps (v1 → v2)

1. **Detect format.** If `metadata.json` (v2) already exists → refuse ("already
   migrated"). If neither `chain.json` nor v2 files exist → nothing to migrate.
   If `chain.json` exists and no v2 files → proceed.
2. **Load + fully validate** the existing chain via the current
   `Chain::load_on_network` path: parse `chain.json`, check genesis == the
   network's canonical genesis, re-run `validate_next_block` over **every** block
   (PoW, coinbase, signatures, nonces, balances, supply cap), and build the
   in-memory index. Any failure aborts with a clear error and changes nothing.
3. **Write the v2 store into a temporary directory** `<dir>/.storage-v2.tmp/`:
   append every active-chain block to `blocks.dat` in height order, build
   `blocks.idx`, derive `chainstate.dat` (height→hash, balances, nonces, tx
   locator, address history, supply), and write `metadata.json` (format version,
   network identity, tip, cumulative work, checksums). fsync each file.
4. **Verify the temporary store independently.** Re-open `.storage-v2.tmp/` with
   the v2 reader, then assert, for the whole chain:
   - every record's `block_hash` equals the recomputed block hash and both CRCs
     pass;
   - `height → active_block_hash` reproduces the same tip hash;
   - re-derived **balances, nonces, total supply, and cumulative work equal** the
     values from the validated v1 chain (step 2), byte-for-byte;
   - the v2 genesis record equals the network's canonical genesis.
   Any mismatch aborts (temp dir deleted, v1 untouched).
5. **Atomic switch-over** (only after step 4 passes):
   - rename `chain.json` → `chain.json.bak` (the backup);
   - move the v2 files from `.storage-v2.tmp/` into `<dir>/` via per-file
     `rename`, writing/committing `metadata.json` **last** so that a crash before
     `metadata.json` lands leaves the directory still readable as v1 (with
     `chain.json.bak` present) and the migration simply re-runs;
   - remove the now-empty temp dir.
   - `index.json` (v1 cache) is deleted or renamed `.bak` — it is never read by
     v2.
6. **Result:** the node now starts on v2; `chain.json.bak` remains as the backup.

### Dry-run (`--dry-run`)

Perform steps 1–4 (load, validate, build temp, verify) and then **report without
committing**: number of blocks, tip hash, total supply, `blocks.dat` size,
estimated startup speedup, and any validation issues. Delete the temp dir. The
data directory is left exactly as found. Dry-run is the recommended first step
for operators.

### Rollback (`--rollback`)

Revert a completed migration:

1. Require `chain.json.bak` to exist and to parse + validate as a full chain
   (same validation as step 2). If it is missing/invalid → refuse (nothing safe
   to roll back to).
2. Optionally cross-check that `chain.json.bak`'s tip matches the v2 tip (a
   migration should not have changed the chain); warn on divergence.
3. Restore `chain.json` from `chain.json.bak`, then remove the v2 files
   (`blocks.dat`, `blocks.idx`, `chainstate.dat`, `metadata.json`). The node then
   starts on v1 again.

Migration and rollback **only** touch chain/index/storage files. **Wallet files
are never read or written** by either path.

---

## 8. Compatibility

- **Storage format version** is recorded in `metadata.json`
  (`storage_format_version`) and additionally surfaced in `GET /health` and the
  release `manifest.json` (new `storage_format_version` field) so operators and
  tooling can see which format a node speaks.
- **New node + v2 store** (`metadata.json` present, version matches) → use v2.
- **New node + v1 store** (`chain.json` present, no `metadata.json`) → **detect
  and instruct**: print
  `this data directory uses storage v1; run 'node migrate-storage --data <dir>'`
  and refuse to start (no silent auto-migration; migration is an explicit,
  operator-initiated, backup-taking action). A future release may offer an
  opt-in `--auto-migrate` flag.
- **New node + unknown/newer `storage_format_version`** → refuse with a clear
  "unsupported storage format version N; upgrade the node" message.
- **Old node (v1-only) + v2 store** → the old node looks for `chain.json`, finds
  only `chain.json.bak` (and v2 files it cannot parse) → it fails clearly with
  "chain.json not found". To make this unambiguous, migration writes a
  `STORAGE-v2-README.txt` marker explaining the directory is v2 and which node
  version is required. **An old node never reinterprets `blocks.dat` as
  `chain.json`** (different names, different content).
- **Never silently reinterpret.** Every path checks a magic/version and fails
  loudly on mismatch: `blocks.dat` magic `VBLK` + `format_version`;
  `metadata.json` `storage_format_version`; and the network-identity record.

---

## 11. Testing plan

All tests run under `cargo test` (unit/integration) plus a scalability harness.
Each asserts a specific invariant; forced-kill and truncation tests use a child
process or direct file surgery.

| Test | Asserts |
|---|---|
| **round-trip persistence** | append N blocks → reopen → every block, balance, nonce, supply, and tip equal the in-memory chain |
| **append is O(1)** | append latency is flat from 1k → 100k blocks (no growth with height); no historical bytes rewritten (file only grows) |
| **restart** | clean shutdown + reopen reproduces identical tip/state without a full replay (fast path) |
| **forced kill during append** | kill mid-append → reopen → the last **committed** block survives; at most one trailing partial record is discarded; no earlier block lost |
| **truncated tail** | truncate `blocks.dat` inside the last record → reopen truncates to the last valid boundary and recovers |
| **corrupt checksum (tail)** | flip a byte in the last record → recovery discards it as a partial tail |
| **corrupt checksum (interior)** | flip a byte in a committed interior record → node **fails clearly**, never accepts bad state |
| **corrupt index** | garbage `blocks.idx` → rebuilt from `blocks.dat`; state identical |
| **index rebuild** | delete `chainstate.dat` → rebuilt from `blocks.dat`; balances/nonces/supply identical |
| **reorg persistence** | apply a heavier branch → restart → active chain, tip, and derived state match; abandoned side blocks still stored and queryable |
| **kill during reorg** | kill mid-reorg → restart → tip is either pre- or post-reorg (atomic), caches rebuilt if inconsistent, fork choice picks the heaviest chain |
| **migration success** | v1 → migrate → v2 tip/supply/balances byte-identical to the validated v1 chain; `chain.json.bak` preserved; wallet untouched |
| **migration dry-run** | dry-run leaves the data dir byte-identical; reports correct block count/tip/size |
| **migration rollback** | migrate → rollback → v1 restored, v2 files removed, chain identical |
| **wrong network** | point a testnet node at a devnet v2 store (or mismatched `metadata.json` identity) → refuse to start with a clear identity error |
| **million-block synthetic index scalability** | build a synthetic 1,000,000-record index; assert startup (warm caches) and hash-lookup are within target bounds and RAM stays within budget; no pathological write amplification |

Regression policy: every crash/corruption case fixed during implementation gets a
permanent test (mirroring the Phase 51/52 fuzz+regression discipline), and the
existing Phase 54 `soak` harness gains a v2 mode exercising forced kills against
the append-only store.

---

## 12. Deliverables & rollout (historical, Phase 55)

> **Historical.** This is the Phase 55 plan as written, not current status. For
> what is implemented and certified today, see **Current status** at the top.

- **This phase (55):** the two design docs — `Storage-v2-Design.md` and this
  plan. No code.
- **Implementation phase (56+):**
  1. `blocks.dat` writer/reader + record framing + CRC (behind a `storage_v2`
     module, off by default).
  2. `blocks.idx` + `chainstate.dat` builders and the fast-path loader with
     rebuild fallback.
  3. Crash-safe append + atomic metadata commit (fsync/`FlushFileBuffers`).
  4. `node migrate-storage` (dry-run, forward, rollback) with the full
     validate-before-commit flow.
  5. Compatibility gates + `storage_format_version` in `/health` and the
     manifest.
  6. The Test-plan matrix above, including the 1M-block scalability harness, run
     alongside `net-sim`, `attack-sim`, `fuzz-smoke`, and `soak`.
- Roll out on **testnet first** with v2 as the default. The required certification
  soak has passed, and G-12 / M-18 are closed.

---

## Summary for the Phase 55 report

- **Recommended architecture:** append-only `blocks.dat` (authoritative) +
  rebuildable `blocks.idx` / `chainstate.dat` + atomically-committed
  `metadata.json` tip/identity.
- **Authoritative vs rebuildable:** only `blocks.dat` is authoritative; all
  indexes, the active-chain selection, and the tip are verifiable rebuildable
  caches.
- **Crash-recovery model:** write block → idx → tip in strict fsync order;
  recover by a bounded tail scan that discards at most one trailing partial
  record; interior corruption fails clearly; atomic metadata rename for tip/reorg
  switch-over.
- **Migration strategy:** explicit `node migrate-storage`, validate-before-commit
  into a temp dir, independent re-verification, atomic switch-over, `chain.json`
  kept as `.bak`, dry-run and rollback supported, wallets never touched.
- **Unresolved risks:** index-engine choice (fixed-width+mmap vs embedded KV),
  side-block retention/pruning policy, JSON-vs-binary payload, checksum-vs-signing
  scope, and Windows rename atomicity under power loss.
- **Begin implementation in Phase 56?** Yes — the design is complete and
  low-risk (it re-uses existing block serialization and consensus validation
  verbatim), and the current O(n) model is the last structural blocker to
  large-scale operation. Implement behind a flag, migrate testnet explicitly, and
  soak before making v2 the default.
