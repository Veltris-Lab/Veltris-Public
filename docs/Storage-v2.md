# Storage v2 (append-only, default)

Storage v2 is the **default** on-disk format for new nodes. It is an append-only
block store using `blocks.dat` (authoritative), `blocks.idx` (rebuildable
locators), and `metadata.json` (atomic tip commit). It provides O(1) block
append, crash-safe recovery (torn-tail trimming, clear-fail on interior
corruption), fork-choice authority over `blocks.dat`, and a single-writer lock.

- **Authoritative design:** [Storage-v2-Design.md](Storage-v2-Design.md)
- **Migrate/rollback:** [Storage-Migration.md](Storage-Migration.md)
- **Legacy compatibility:** [Storage-v1.md](Storage-v1.md)

Existing v1 data directories are not silently reinterpreted as v2. Operators
must migrate them with `node migrate-storage` or explicitly select
`--storage-format v1`.

> Storage v2 is now the default, and the >=100k-block v1-to-v2 migration and
> rollback certification has passed. The required 72-hour certification soak
> passed in Round 2 after 72.05 hours, so G-12 / M-18 are complete. See the
> [certification report](release/Storage-v2-72h-Certification-2026-09-22.md).
