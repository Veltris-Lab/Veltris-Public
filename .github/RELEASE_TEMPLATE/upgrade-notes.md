# Upgrade Notes — vX.Y.Z-testnet

## Who needs to act
- [ ] All node operators
- [ ] Miners
- [ ] Pool operators
- [ ] Faucet operators
- [ ] Wallet/exchange integrators

## Is this a coordinated (consensus) upgrade?
- [ ] **No** — non-consensus release; upgrade at your convenience.
- [ ] **Yes** — consensus/protocol change. Upgrade by <coordination point>; nodes
      on the old version may fork off. Details: <link to spec>.

## Steps
1. Stop the node gracefully.
2. Replace the binaries with the new release (verify `SHA256SUMS.txt` first).
3. Storage: no migration required unless noted. (Storage v1 remains the default;
   v2 is opt-in via `--storage-format v2`.)
4. Restart and verify: `node status --rpc 127.0.0.1:<rpc>` and `GET /ready`.

## Breaking changes
- <list any flag/endpoint/config changes, or "none">

## Rollback
- Reinstall the previous release. If you migrated storage, use
  `node migrate-storage --rollback --data <dir>` (restores `chain.json.bak`).
