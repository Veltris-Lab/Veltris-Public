# Networks

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Veltris defines four networks. Select one with `--network <name>`.

| | devnet | beta | testnet | mainnet |
|---|---|---|---|---|
| chain id | `veltris-devnet` | `veltris-beta` | `veltris-testnet` | `veltris-mainnet` |
| network magic | `0x564C5444` | `0x564C5442` | `0x564C5454` | `0x564C544D` |
| PoW algorithm | **VeltrisHash v1** (reduced) | **VeltrisHash v1** (beta params) | **SHA-256** (legacy) | **VeltrisHash** (16 MiB / 2^19), frozen economic path |
| default P2P port | 9333 | 9633 | 9433 | 9533 |
| default RPC port | 8645 | 8945 | 8745 | 8845 |
| default explorer port | 8650 | 8950 | 8750 | 8850 |
| purpose | fast local dev | **private invite-only mining beta** | public testing | **NOT launched** |

- Testnet genesis hash:
  `0007b6aa3ef570a50f6058ebb987d8e2faa487192e5e5f37f171723980f043ce`
- **`beta`** is a private, invitation-only mining rehearsal isolated from every
  other network. Beta coins are test-only and never become mainnet balances.
  See [Private-Beta.md](Private-Beta.md) and
  [Fair-Launch-Policy.md](Fair-Launch-Policy.md). Cross-network isolation is
  proven by `tests/cross_network.rs`.
- **Mainnet is not launched** and has no announced date. Its parameters exist in
  code but the network is not operated. See [../ROADMAP.md](../ROADMAP.md).
  Mainnet consensus is the frozen economic path: **VeltrisHash** with a 16 MiB
  scratchpad and 2^19 iterations, genesis `nBits = 0x1F080000` (target 2^243),
  decided by G-01. The legacy `Network::Mainnet` PoW selection in this node fails
  closed and is not the mainnet path.
- Ports above are the defaults; override with `--port`, `--rpc-port`,
  `--explorer-port`. (Examples elsewhere in the docs pass explicit ports.)
- A node binds RPC/explorer to `127.0.0.1`. See [Security-Model](Security-Model.md).

Live parameters for a running node: `GET /health` reports `network`, `chain_id`,
`network_magic`, `genesis_hash`, `protocol_version`, `pow_algorithm`, `pow_params`,
`genesis_difficulty`, `target_block_time_secs`, and `difficulty_window`.
