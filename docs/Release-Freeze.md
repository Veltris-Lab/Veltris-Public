# Release Freeze — Private Beta RC1 (`v0.1.37-beta-rc1`)

As of Phase 64, Veltris enters a **protocol freeze** for the first long-running
private beta release candidate. This is a **stabilization** milestone: the
externally observable protocol and on-disk formats are frozen; only fixes and
non-protocol tooling/docs change from here.

## Frozen surfaces

The following are **frozen** — no changes without a documented correctness bug:

| Surface | Frozen definition |
|---|---|
| Consensus | block/tx validation rules, difficulty retarget, supply schedule, 42M cap *(superseded later by the 40M exact-emission consensus change: 40,000,000 VLTR cap, subsidy ends after height 940,000)* |
| PoW | SHA-256 (testnet/mainnet) and VeltrisHash v1 params per network (`src/network.rs`, `src/veltrishash.rs`) |
| Wallet serialization | `wallet.json` fields (address, public_key, private key encoding) |
| Storage v2 format | `blocks.dat` framing/CRC, `blocks.idx`, `metadata.json` (`STORAGE_FORMAT_VERSION`) |
| RPC | endpoint paths + request/response JSON shapes |
| P2P | wire messages, `PROTOCOL_VERSION`, `NetworkIdentity` handshake |
| Explorer | HTTP routes + page/data contracts |
| Pool protocol | `/pool/template`, `/pool/submit_share`, `/pool/stats` |
| Miner protocol | `/mining/template`, `/mining/submit`; CPU + GPU submission path |
| Network identities | devnet/beta/testnet/mainnet magic, chain id, genesis, ports |

## Permitted changes during the freeze

Only these are allowed:

- **correctness fixes** (with a regression test)
- **crash fixes**
- **race-condition fixes**
- **documentation**
- **packaging**
- **diagnostics** (read-only observability that doesn't change protocol)
- **testing**
- **operational tooling** (scripts, coordinator/monitoring, deploy assets)

Any change that would alter a frozen surface's on-the-wire or on-disk contract
requires an explicit un-freeze decision, a version/format bump, and a migration
path — it is **out of scope** for the RC.

## Enforcement

- CI already gates format, secret hygiene, build, and the full test suite.
- Cross-network isolation is locked by `tests/cross_network.rs`.
- Determinism (VeltrisHash vectors, seeded sims, property tests) is verified
  every battery run.
- The frozen version for this candidate is `0.1.37` (tag `v0.1.37-beta-rc1`).

## Not in scope (unchanged by this phase)

- Mainnet stays **disabled** (the node refuses to launch it).
- The GitHub repository stays **private**.
- No public announcement.
- No new consensus/wallet/RPC/storage features.
