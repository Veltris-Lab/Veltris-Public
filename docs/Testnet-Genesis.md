# Veltris (VLTR) — Testnet Genesis

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

This document **records** the existing, deterministic Veltris testnet genesis.
The genesis block is **not** regenerated for launch — every operator's node
computes the identical block from the constants baked into the binary. If two
nodes disagree on the genesis hash below, they are running different builds or a
different network and **must not** interoperate.

Verify your own node matches:

```
GET /health   ->   "genesis_hash": "0007b6aa3ef570a50f6058ebb987d8e2faa487192e5e5f37f171723980f043ce"
```

---

## Network identity

| Field | Value |
|---|---|
| Coin / ticker | Veltris / VLTR |
| Network identifier (`chain_id`) | `veltris-testnet` |
| Network name | `testnet` |
| Network magic | `0x564C5454` (`1447842900`, ASCII "VLTT") |
| Protocol version | `1` |

> **Note (D-16 protocol cutover).** Current post-D-16 software speaks live
> legacy-P2P protocol v2 with supported range `2..=2` and does not peer with the
> recorded v1 deployment. Those builds therefore need a coordinated testnet
> protocol cutover before they can replace it. The cutover changes only the P2P
> handshake: the testnet genesis hash and genesis block recorded here are
> unchanged.

## Genesis block

| Field | Value |
|---|---|
| **Genesis hash** | `0007b6aa3ef570a50f6058ebb987d8e2faa487192e5e5f37f171723980f043ce` |
| Genesis timestamp | `1740000000` (2025-02-19 17:20:00 UTC) |
| Height | `0` |
| Transactions | none (**no premine**) |
| Previous hash | all-zero (genesis has no parent) |

The genesis hash begins with `0007…`, satisfying the genesis difficulty of 3
leading zero hex digits under the network's proof-of-work.

## Proof-of-work

| Field | Value |
|---|---|
| Testnet PoW algorithm | **SHA-256** (double-SHA-256 block hash) |
| Genesis / initial difficulty | `3` leading zero hex digits |
| Target block time | `150` seconds |
| Difficulty retarget window | every `100` blocks |

> Testnet mines **SHA-256**. The memory-hard **VeltrisHash** algorithm currently
> runs on **devnet** only (with reduced parameters) and is not yet a testnet
> consensus rule. Switching testnet to VeltrisHash later is a deliberate,
> announced consensus change — not part of this launch.

### VeltrisHash reference parameters (devnet PoW / future testnet)

Documented here for completeness; **not** in force on testnet.

| Field | Value |
|---|---|
| Scratchpad (min / default / high) | 8 MiB / 16 MiB / 32 MiB |
| Default iterations | `524288` (`1 << 19`) |
| Access granularity | `64` bytes |
| Devnet parameters (in use on devnet) | 8 KiB scratchpad, 16 iterations |

## Supply

| Field | Value |
|---|---|
| Denomination | 1 VLTR = 100,000,000 Stardust |
| **Total supply at genesis** | **0 VLTR** (no premine, no genesis allocation) |
| Initial block reward | 100 VLTR per block |
| Maximum supply (hard cap) | 40,000,000 VLTR |
| Last subsidy height | 940,000 (6.25 VLTR); later blocks earn fees only |

All coins enter circulation through mining. There is no founder allocation,
pre-sale, or genesis balance of any kind.

---

## Genesis launch checklist

- [ ] All operators run the **same release** (verify `manifest.json` `version`
      and `SHA256SUMS.txt`; see [Release-Verification.md](Release-Verification.md)).
- [ ] Independent nodes report the **identical** `genesis_hash`
      (`0007b6aa…f043ce`) from `GET /health`.
- [ ] `chain_id` = `veltris-testnet`, `network_magic` = `0x564C5454`,
      `protocol_version` = `1` match across all nodes.
- [ ] At least **three** geographically separated seed nodes are online, with
      their public P2P addresses published and placed in the seed configs.
- [ ] A fresh node started with only the seeds discovers peers and syncs to the
      seed tip.
- [ ] `--network mainnet` is refused by every binary (mainnet is not launchable).
- [ ] No wallet file, private key, or secret is present in any published
      artifact.

Once every box is checked, the testnet genesis is considered live and outside
miners can be invited (see [Public-Testnet-Launch-Checklist.md](Public-Testnet-Launch-Checklist.md)).
