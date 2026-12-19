# Architecture

Veltris is a single Rust workspace: one **library crate** (`veltris`) plus **16
binaries**. The library holds all consensus, storage, and networking logic; every
binary is a thin front-end over it. This keeps a single source of truth for the
rules and lets tools (node, miners, simulators) share exactly the same code paths.

## Component overview

```mermaid
graph TD
  subgraph User-facing
    LAUNCHER["veltris (launcher)<br/>start / status / doctor"]
    WALLETGEN["wallet_gen"]
    MINER["miner (CPU)"]
    GPU["gpu-miner (CUDA)"]
    POOL["pool"]
    FAUCET["faucet"]
  end

  subgraph Node process
    RPC["RPC / metrics<br/>(HTTP, 127.0.0.1)"]
    EXPLORER["Explorer<br/>(HTML)"]
    CHAIN["Chain<br/>validation · fork choice"]
    MEMPOOL["Mempool"]
    MINELOGIC["Miner (templates)"]
    P2P["P2P<br/>peers · sync · gossip"]
    STORAGE["Storage v1 / v2"]
  end

  LAUNCHER -->|spawns + polls| RPC
  WALLETGEN -->|writes wallet.json| MINER
  MINER -->|template / submit| RPC
  GPU -->|template / submit| RPC
  POOL -->|shares -> blocks| RPC
  FAUCET -->|send tx| RPC

  RPC --> CHAIN
  RPC --> MEMPOOL
  EXPLORER --> CHAIN
  MINELOGIC --> CHAIN
  MINELOGIC --> MEMPOOL
  CHAIN --> STORAGE
  CHAIN <-->|blocks / headers / inv| P2P
  MEMPOOL <-->|tx gossip| P2P
  P2P <-->|TCP| PEERS["Other nodes"]
```

## Library modules (`src/lib.rs` and submodules)

| Module | Responsibility |
|---|---|
| `types` | Block, Tx, hashing, Merkle, amounts (Stardust), block work/reward |
| `veltrishash` | VeltrisHash v1 reference implementation + test vectors |
| `network` | Network identity (chain id, magic, genesis), PoW params per network |
| `chain` | Chain state, validation, fork choice/reorg, indexes, persistence (v1/v2) |
| `storage_v2` | Append-only crash-safe store (blocks.dat/idx, metadata, DirLock) |
| `mempool` | Pending transactions, anti-spam policy, nonce/fee handling |
| `miner` | Block template building + mining helpers |
| `p2p` | Peer book, message framing, header-first sync, inventory gossip, bans, **inbound connection limits** |
| `rpc` | Local HTTP JSON API + `/health`, `/ready`, `/metrics` |
| `explorer` | HTML block explorer server |
| `metrics` | Prometheus counters + text renderer |
| `bootstrap` | Seed backoff/jitter/dedup + bootstrap diagnostics |
| `wallet` | Ed25519 keys, addresses, signing, wallet files |
| `logging` | Structured logging with levels + file output |
| `fuzz` | Fuzz entry points (shared by cargo-fuzz + `fuzz-smoke`) |

## Binaries (`src/*.rs` via `[[bin]]`)

`veltris` (launcher), `node`, `wallet_gen`, `devnet`, `faucet`, `miner`, `pool`,
`veltrishash`, `stress`, `gpu-miner`, `net-sim`, `package`, `attack-sim`,
`fuzz-smoke`, `bench`, `soak`. CUDA sources for the GPU miner live in `cuda/`.

## How the pieces interact

### Launcher

`veltris` (the launcher) is a **usability layer** — it does not implement any
protocol logic. It creates a home folder, generates a wallet (via the same
`wallet` code as `wallet_gen`), writes a config, and **spawns the `node` binary**
as a child process. It then polls the node's `/health` and `/metrics` over RPC to
render a live status screen, runs environment checks (`veltris doctor`), and
prints recovery guidance if the child exits. It never prints private keys — only
the wallet address. Experienced operators can bypass it and run `node`/`miner`
directly.

```mermaid
sequenceDiagram
  participant U as User
  participant L as veltris (launcher)
  participant N as node (child process)
  U->>L: veltris start --mine cpu
  L->>L: ensure home, wallet.json, config (first run)
  L->>N: spawn node (--network, --data, --wallet, ports)
  L->>N: spawn miner (optional)
  loop status screen
    L->>N: GET /health, /metrics (RPC)
    N-->>L: height, peers, sync, balance, hashrate
  end
  Note over L,N: if node exits unexpectedly,<br/>launcher prints recovery guidance
```

### Node internals

Inside a running `node`, the **RPC** server is the front door for local tools; the
**explorer** serves read-only HTML. Both read from the **chain**. The **mempool**
holds pending transactions under an anti-spam policy. The **P2P** layer connects
to peers, performs header-first sync, and propagates blocks/txs via inventory
gossip. The **chain** is the authority: it validates blocks, chooses the
best chain by cumulative work (handling reorgs), maintains O(1) indexes, and
persists through **Storage v1 or v2**.

### Wallet & mining

`wallet_gen` (and the launcher) create an Ed25519 wallet file. Miners
(`miner` CPU, `gpu-miner` CUDA) and the `pool` never hold consensus state — they
fetch a block template from a node's RPC, grind nonces against VeltrisHash (or
SHA-256 on testnet), and submit found blocks back over RPC.

```mermaid
sequenceDiagram
  participant M as miner / gpu-miner
  participant R as node RPC
  participant C as chain
  participant P as p2p
  M->>R: GET /mining/template
  R->>C: build template (tip + mempool txs)
  C-->>R: template
  R-->>M: template
  M->>M: grind nonces (VeltrisHash / SHA-256)
  M->>R: POST /mining/submit (block)
  R->>C: submit_block -> validate
  alt extends tip
    C->>C: append + persist (Storage v1/v2)
    C->>P: announce via inventory gossip
  else invalid / stale
    C-->>R: reject
  end
```

### Data flow of a mined block (summary)

1. `miner`/`gpu-miner` fetch a template (`GET /mining/template`) and grind nonces.
2. A found block is submitted (`POST /mining/submit`); `chain::submit_block`
   validates it and, if it extends the tip, appends and persists it.
3. The block is announced to peers via inventory gossip (`p2p`).
4. Peers fetch and validate it; the network converges by cumulative-work fork
   choice.

## Persistence

The active chain is durable via **Storage v2** (`blocks.dat`, default, append-only + crash-safe) or legacy
**Storage v1** (`chain.json`, explicitly selectable for compatibility/migration). Both re-validate the
full chain on load. A single-writer **DirLock** prevents two nodes from opening
the same data directory. See [Storage-v1](Storage-v1.md) / [Storage-v2](Storage-v2.md).

## Networking & connection limits

The P2P accept loop bounds inbound connections: a total cap and a per-IP cap
(defaults **128** and **8**), tracked with RAII guards so a slot is always
released on normal exit, error, or panic. Outbound dials are accounted
separately. Aggregates are exposed via `/health` and `/metrics`
(`veltris_p2p_*`). This closes audit finding **M-1** — see
[../SECURITY-AUDIT.md](../SECURITY-AUDIT.md) and [Metrics-Reference](Metrics-Reference.md).

## Lock ordering

RPC handlers take locks in a fixed order: **chain → mempool → peers**. Network
I/O is performed with those locks released, to avoid holding a lock across a
socket operation.

## Networks

Veltris ships four network profiles — `devnet`, `beta`, `testnet`, and `mainnet`
(not launched) — each with its own chain id, network magic, genesis, ports, and
PoW parameters. See [Networks](Networks.md).

---

See [Consensus](Consensus.md) for the rules, [VeltrisHash](VeltrisHash.md) for the
proof-of-work, and [Testing](Testing.md) for the verification harnesses.
