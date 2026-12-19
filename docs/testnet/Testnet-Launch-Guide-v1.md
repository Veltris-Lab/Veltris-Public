# Veltris Frozen Testnet — Launch Guide — v1

**Status: readiness document (Phase 95).** How the frozen VeltrisHash public
testnet is launched and joined once its genesis exists
([`Testnet-Genesis-Ceremony-v1.md`](Testnet-Genesis-Ceremony-v1.md)). No launch is
performed here.

Prerequisites and parameters are in
[`Frozen-Testnet-Readiness-v1.md`](Frozen-Testnet-Readiness-v1.md). Operational
mechanics shared with all networks are in the existing
[`Run-a-Testnet-Node.md`](../Run-a-Testnet-Node.md) /
[`Public-Testnet-Operator-Guide.md`](../Public-Testnet-Operator-Guide.md); this
guide only calls out the **frozen-consensus / VLTT** specifics.

---

## 1. Sequence (coordinator)

1. **Complete readiness.** Every box in `Frozen-Testnet-Readiness-v1.md` §7 is
   satisfied; `consensus_freeze`, `testnet_isolation`, and `cross_network` tests
   pass on a clean release build.
2. **Run the testnet genesis ceremony.** Produce the testnet genesis
   (`--network testnet`, VLTT magic, own timestamp, smallest valid nonce) and
   publish the artifacts. **Do not reuse** the legacy SHA-256 testnet genesis.
3. **Publish the genesis hash and header hex.** Every node must independently
   compute the identical genesis before interoperating.
4. **Start the seed nodes.** Bring up the testnet seeds on port `9433` with the
   testnet data directory (see [`Testnet-Bootstrap-Guide-v1.md`](Testnet-Bootstrap-Guide-v1.md)).
5. **Publish the seed list** and the join instructions (below).
6. **Announce.** Publish the parameters, genesis, and seeds on the testnet
   channels. Testnet coins have **no value** — state this prominently.

## 2. Join instructions (participant)

1. Build the published, tagged source (clean build).
2. Start a node with `--network testnet`, a **testnet-only data directory**, and
   the published testnet seeds. Default ports: P2P `9433`, RPC `8745`, explorer
   `8750`.
3. **Verify your genesis matches** the published testnet genesis hash (e.g. via
   the node's health/identity endpoint). If it does not match, you are on a
   different build or network and **must not** interoperate.
4. Sync from the seeds; confirm the network identity handshake succeeds (a
   mainnet or other-network peer will be rejected as `BadIdentity`).

## 3. Frozen-consensus specifics

- The testnet validates with the **identical frozen consensus** as mainnet
  (92-byte header, nBits `0x1F080000` → target `2^243`, ASERT 150/3600,
  `be256(H) <= target`), differing only in the **VLTT** magic.
- Mining uses VeltrisHash (16 MiB, `2^19`); CPU and GPU produce bit-identical
  digests. A block mined for mainnet is **not** valid on testnet (different magic
  → different identity), and vice versa.

## 4. Re-launch / reset

Testnet may be reset (fresh genesis, new timestamp) when needed — testnet coins
carry no value. A reset **always** uses a new public timestamp and a from-zero
smallest-valid-nonce search; it never reuses a prior testnet genesis silently and
never touches mainnet.

## 5. Boundaries

No mainnet launch, no mainnet genesis, no state migration from any other network,
and no change to any frozen consensus rule.
