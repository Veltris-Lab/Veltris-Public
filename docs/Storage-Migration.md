# Storage Migration (v1 ⇄ v2)

Convert a data directory between Storage v1 (`chain.json`) and Storage v2
(`blocks.dat`) with validate-before-commit safety.

```bash
node migrate-storage --data ./data                 # v1 -> v2 (keeps chain.json.bak)
node migrate-storage --data ./data --dry-run       # validate only, write nothing
node migrate-storage --rollback --data ./data      # v2 -> v1 (restores chain.json)
```
Migration fully re-validates the source chain, builds the target in a temp dir,
re-verifies tip/height/supply/balances/nonces/tx-locations, and activates
atomically. Wallets are never touched.

- **Authoritative plan:** [Storage-Migration-Plan.md](Storage-Migration-Plan.md)
- **See also:** [Storage-v1.md](Storage-v1.md) · [Storage-v2.md](Storage-v2.md)
