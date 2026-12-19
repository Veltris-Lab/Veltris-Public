# Veltris Frozen-Consensus Public Testnet — Readiness — v1

**Status: readiness document (Phase 95).** Prepares a **public testnet that runs
the frozen VeltrisHash consensus** (Phases 86B–94), fully isolated from mainnet,
with its **own independent genesis**. This document chooses no timestamp, searches
no nonce, and computes no genesis hash for any network.

> **Two different "testnets".** The current live node still runs a **legacy
> SHA-256** testnet (`network.rs::pow_algorithm` → SHA-256 for testnet; genesis
> recorded in [`Testnet-Genesis.md`](../Testnet-Genesis.md), hash `0007b6aa…`).
> The **frozen VeltrisHash testnet** described here is a **fresh, separate chain**
> that supersedes it at launch. It **must not** reuse the legacy SHA-256 testnet
> genesis, blocks, balances, or state.

---

## 1. Objective and scope

Provide the configuration, tooling references, tests, and operational procedures
to launch a public testnet that:

- uses its own network magic (`VLTT 0x564C5454`);
- uses its own genesis timestamp, nonce, and genesis hash (produced by the
  testnet genesis ceremony — [`Testnet-Genesis-Ceremony-v1.md`](Testnet-Genesis-Ceremony-v1.md));
- **never shares history with mainnet** (or with devnet/beta).

Consensus is **identical to mainnet** except for the frozen network-specific
parameter — the magic. No frozen consensus rule changes, and **no consensus code
change is required**: `block_validation::header_pow_hash` and
`ConsensusParams::for_network` are already magic-parameterized.

---

## 2. Testnet parameters

| Parameter | Testnet | Mainnet | Source |
|---|---|---|---|
| Network name / `chain_id` | `testnet` / `veltris-testnet` | `mainnet` / `veltris-mainnet` | `network.rs` |
| Network magic | **`0x564C5454`** ("VLTT") | `0x564C544D` ("VLTM") | `network.rs`, Genesis-Definition §11.1 |
| Magic LE preimage prefix | `54 54 4C 56` | `4D 54 4C 56` | Genesis-Definition §11.1 |
| Default P2P port | **9433** | 9533 | `network.rs` |
| Default RPC port | **8745** | 8845 | `network.rs` |
| Default explorer port | **8750** | 8850 | `network.rs` |
| Header schema | 92 bytes, fixed | *(identical)* | Genesis-Definition §3–§4 |
| nBits / target / POW_LIMIT | `0x1F080000` / `2^243` / `2^243` | *(identical)* | Genesis-Definition §8 |
| MIN_TARGET | `2^16` | *(identical)* | spec §5 |
| ASERT (spacing / half-life) | 150 s / 3600 s | *(identical)* | spec §10 |
| MTP window / max drift | 11 / 1800 s | *(identical)* | spec §3/§4 |
| PoW / params | VeltrisHash, 16 MiB, `2^19` | *(identical)* | Genesis-Definition §7 |
| PoW preimage | `BLAKE3(LE32(magic) ‖ header)` | *(identical form)* | Genesis-Definition §7 |
| Genesis timestamp / nonce / hash | **own, unset** (testnet ceremony) | own, unset (mainnet ceremony) | §9/§10 |

**Everything except the magic (and the independently-chosen launch
timestamp/nonce) is byte-for-byte identical to mainnet.** The magic is the single
frozen discriminator; it changes the PoW-preimage domain separator, hence every
block identity, hence the whole chain.

---

## 3. Isolation architecture — how testnet never shares history with mainnet

Isolation is enforced at four layers; the frozen consensus layer is the root.

1. **Frozen consensus (identity).** The magic is the first 4 bytes of every PoW
   preimage (`seed = BLAKE3(LE32(magic) ‖ header)`). The same header bytes hash to
   **different** identities under `VLTT` vs `VLTM`, so a testnet block can never
   equal a mainnet block, and neither genesis hash can collide (probability
   `2^-256`). *(Test: `testnet_and_mainnet_identities_differ_for_the_same_header`,
   `cross_network_block_is_rejected_by_magic` in `tests/testnet_isolation.rs`.)*
2. **P2P handshake.** Peers exchange a network identity (`chain_id`, magic,
   genesis hash); a mismatch is `Misbehavior::BadIdentity` and the peer is
   rejected/scored (`p2p.rs`; tests `mismatched_networks_reject_sync`,
   `tests/cross_network.rs`).
3. **Storage.** A data directory records its network; loading it as a different
   network is `StorageError::WrongNetwork` (`storage_v2.rs`; test
   `wrong_network_rejected`). Separate data directories per network prevent
   cross-contamination.
4. **Operational.** Separate ports, seed lists, and data directories (below) keep
   testnet and mainnet processes from ever addressing each other.

Result: **mainnet cannot connect to testnet, testnet cannot connect to mainnet,
wrong-network blocks are rejected, wrong-genesis is rejected**, and each network
has its own chain database and (if applicable) wallet directory.

---

## 4. Separate data directories, ports, and wallets

- **Data directory:** use a network-scoped directory (e.g. a `testnet/` subtree),
  distinct from mainnet, so chain databases never mix. The storage layer refuses
  to load another network's directory.
- **Ports:** testnet defaults `9433/8745/8750` (P2P/RPC/explorer) — non-overlapping
  with mainnet `9533/8845/8850`, so both can run on one host.
- **Wallets:** keep testnet wallet files under the testnet data directory (or a
  clearly `-testnet` suffixed path). Testnet coins have **no value** and must
  never be confused with mainnet.
- **Seeds / peer discovery:** a **separate testnet seed list** (its own hostnames
  on port `9433`); testnet nodes discover only testnet peers. See
  [`Testnet-Bootstrap-Guide-v1.md`](Testnet-Bootstrap-Guide-v1.md).

---

## 5. Genesis artifacts (own genesis, not generated here)

The testnet has its **own** genesis, produced by the same frozen ceremony as
mainnet but with the **testnet magic** and an **independent** testnet timestamp
and nonce ([`Testnet-Genesis-Ceremony-v1.md`](Testnet-Genesis-Ceremony-v1.md)).
The published artifacts (produced at testnet launch, not now) are:

```
docs/testnet/
    testnet-genesis-search-record.json   (own timestamp/nonce/hash; VLTT magic)
    testnet-genesis-header.hex
    testnet-genesis-hash.txt
```

None of these exist yet. The testnet genesis **MUST NOT** reuse the mainnet
genesis or the legacy SHA-256 testnet genesis.

---

## 6. Verification (Phase 95)

- **Mainnet remains frozen:** `tests/consensus_freeze.rs` passes unchanged (8/8).
- **Testnet is isolated:** `tests/testnet_isolation.rs` (5 tests) proves distinct
  magics, distinct identities, identical-except-magic consensus params,
  cross-network block rejection, and no legacy-genesis reuse.
- **No balances/state migrate:** mainnet and testnet start empty (no premine, no
  genesis output); no path moves balances/work/state between networks.
- **No consensus code change required:** confirmed — `header_pow_hash` and
  `for_network` already parameterize the magic; the frozen `src/` consensus
  modules are untouched by this phase.

---

## 7. Operational checklist (frozen testnet launch)

- [ ] Testnet magic confirmed `0x564C5454`; ports `9433/8745/8750`.
- [ ] Testnet data directory separate from mainnet; storage refuses cross-load.
- [ ] Testnet seed list prepared (own hostnames, port `9433`).
- [ ] Testnet genesis ceremony run per `Testnet-Genesis-Ceremony-v1.md` (own
      timestamp/nonce/hash); artifacts published.
- [ ] Legacy SHA-256 testnet genesis **not** reused; no state migrated.
- [ ] Cross-network isolation tests pass (`consensus_freeze`, `testnet_isolation`,
      `cross_network`).
- [ ] Operator and bootstrap guides distributed
      ([`Testnet-Operator-Guide-v1.md`](Testnet-Operator-Guide-v1.md),
      [`Testnet-Bootstrap-Guide-v1.md`](Testnet-Bootstrap-Guide-v1.md)).
- [ ] Mainnet freeze untouched; mainnet genesis **not** generated or announced.

---

## 8. Boundaries (do not cross in this phase)

- No testnet genesis generated (no testnet timestamp/nonce/hash chosen).
- No mainnet genesis generated or announced.
- No frozen consensus rule changed.
- Wiring the frozen consensus into the live node (so a real frozen testnet can
  run) is a later, explicit phase; today the node still runs legacy SHA-256.
