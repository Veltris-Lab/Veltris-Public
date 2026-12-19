# Veltris Frozen Testnet — Operator Guide — v1

**Status: readiness document (Phase 95).** Running a node (or seed) on the frozen
VeltrisHash public testnet. Shared node operations are documented in
[`Public-Testnet-Operator-Guide.md`](../Public-Testnet-Operator-Guide.md) and
[`Run-a-Testnet-Node.md`](../Run-a-Testnet-Node.md); this guide covers the
**VLTT / frozen-consensus** specifics and the isolation an operator must preserve.

---

## 1. Configuration

| Setting | Value | Note |
|---|---|---|
| `--network` | `testnet` | selects VLTT magic + testnet defaults |
| Network magic | `0x564C5454` | never share a data dir/magic with mainnet |
| Data directory | testnet-scoped (separate from mainnet) | storage refuses cross-network load |
| P2P / RPC / explorer ports | `9433` / `8745` / `8750` | non-overlapping with mainnet |
| Seeds | testnet seed list only | port `9433` |
| Genesis | published testnet genesis (VLTT) | must match on every node |

Run a testnet node and a mainnet node on the same host safely: the ports, magic,
and data directories are all distinct.

## 2. Health and identity

- The node exposes its network identity (`chain_id = veltris-testnet`, magic,
  genesis hash). Confirm the genesis hash equals the **published testnet genesis**.
- A peer that presents a different magic / chain_id / genesis hash fails the
  handshake (`Misbehavior::BadIdentity`) and is rejected/scored — this is how a
  mainnet or devnet/beta peer is kept off the testnet.

## 3. What an operator must NOT do

- **Do not** point a testnet node at mainnet seeds, or a mainnet node at testnet
  seeds.
- **Do not** load a mainnet (or devnet/beta) data directory as testnet — the
  storage layer will refuse it (`WrongNetwork`); do not attempt to bypass it.
- **Do not** reuse the legacy SHA-256 testnet genesis or import legacy
  balances/state.
- **Do not** treat testnet coins as having value.

## 4. Mining

- Mine with VeltrisHash (16 MiB, `2^19`); CPU or GPU. Backends produce
  bit-identical digests, so shares/blocks are portable across hardware but **not**
  across networks (a testnet block is invalid on mainnet by magic).
- Difficulty retargets by the frozen ASERT (150 s spacing, 3600 s half-life) from
  the testnet genesis anchor; the same math as mainnet.

## 5. Faucet / coins

Testnet coins are valueless test tokens. Use the standard faucet operations
([`Faucet-Design.md`](../Faucet-Design.md)) scoped to the testnet; never bridge
testnet balances to any other network.

## 6. Backups and reset

Back up the testnet data directory like any node
([`Backup-Recovery.md`](../Backup-Recovery.md)). On a coordinated testnet reset,
wipe the testnet data directory and re-sync from the new testnet genesis; never
migrate old testnet (or legacy SHA-256) state forward.
