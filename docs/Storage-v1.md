# Storage v1 (legacy)

Storage v1 is the **legacy compatibility** on-disk format. It stores the active chain as a
single pretty-printed JSON file, `chain.json`, alongside a rebuildable
`index.json`.

- **Authoritative file:** `chain.json` (the full active chain).
- **Rebuildable cache:** `index.json` (O(1) query indexes) - reconstructed on load
  if missing/corrupt.
- **Write model:** the whole `chain.json` is rewritten on each accepted block
  (O(n) per write). Storage v2 is the default append-only format for new nodes.
- **Recovery:** the chain is fully re-validated on load; a missing/corrupt index
  is rebuilt.
- **Compatibility:** v1 remains explicitly selectable with `--storage-format v1`
  for legacy data directories, migration, and rollback.

To convert to/from v2, see [Storage-Migration](Storage-Migration.md).

> Storage v2 is now the default. Its required 72-hour certification soak passed
> in Round 2 after 72.05 hours, so G-12 / M-18 are complete. See the
> [certification report](release/Storage-v2-72h-Certification-2026-09-22.md).
