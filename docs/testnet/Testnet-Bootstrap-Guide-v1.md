# Veltris Frozen Testnet — Bootstrap Guide — v1

**Status: readiness document (Phase 95).** Seeds, peer discovery, and first-sync
for the frozen VeltrisHash public testnet. Shared seed-operations detail is in
[`Seed-Operator-Handbook.md`](../Seed-Operator-Handbook.md) and
[`Beta-Seed-Deployment.md`](../Beta-Seed-Deployment.md); this guide covers the
**VLTT / frozen-consensus** specifics.

---

## 1. Separate seed list

The testnet has its **own** seed list — hostnames that serve testnet peers on
**port `9433`** only. Testnet seeds must never advertise or accept mainnet peers,
and mainnet seeds must never advertise testnet peers. The node's built-in testnet
seed defaults are placeholders (e.g. `seed1.veltris.example:9433`) and are
replaced with the real published testnet seeds at launch.

Example (published at launch, not final here):

```
testnet seeds:
    seedN.testnet.veltris.example:9433
    ...
```

## 2. Peer discovery isolation

- Peers gossip addresses **within** the testnet only. The network-identity
  handshake (magic `0x564C5454`, `chain_id = veltris-testnet`, testnet genesis
  hash) is checked before a peer is trusted; a non-testnet peer is rejected
  (`BadIdentity`) and cannot inject addresses.
- Because the magic domain-separates identities, a mainnet block/inv offered to a
  testnet node is not a valid testnet object and is rejected at validation.

## 3. First sync (new node)

1. Start with `--network testnet`, the testnet data directory, and the published
   testnet seeds.
2. The node handshakes with a seed, verifies matching network identity, and
   header-syncs from the testnet genesis.
3. Confirm the local genesis hash equals the **published testnet genesis** before
   trusting the chain.

## 4. Running a testnet seed

- Bring up on port `9433` with a dedicated testnet data directory.
- Serve only testnet peers; publish the seed hostname on the testnet seed list.
- Monitor with the standard seed tooling ([`Monitoring.md`](../Monitoring.md));
  keep the seed's genesis hash equal to the published testnet genesis.

## 5. Isolation invariants (must hold)

- Testnet seeds ↔ testnet peers only; mainnet seeds ↔ mainnet peers only.
- No cross-network address gossip crosses the magic boundary.
- No testnet node ever adopts a mainnet (or devnet/beta, or legacy SHA-256)
  genesis; a mismatch stops interoperation.
- Resetting the testnet re-seeds from the new testnet genesis; old peers with the
  old genesis are simply rejected by identity mismatch.
