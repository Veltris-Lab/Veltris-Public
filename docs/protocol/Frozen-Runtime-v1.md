# Veltris Frozen-Testnet Runtime — v1 (Phase 99d1)

**Status: local runtime only.** A standalone executable that boots the frozen
VeltrisHash **testnet** from the published Phase 98 genesis, persists it, and mines
valid frozen-consensus headers locally. **No peer sockets, no wallet, no
transactions, no mempool, no RPC, no explorer.** It does not replace or modify the
legacy node.

Implementation: `src/frozen_runtime.rs` (runtime) and `src/frozen_node_cli.rs`
(binary `veltris-frozen-node`).

---

## 1. Executable and CLI

```text
veltris-frozen-node init         --network frozen-testnet --data-dir <dir>
veltris-frozen-node status       --network frozen-testnet --data-dir <dir>
veltris-frozen-node mine         --network frozen-testnet --data-dir <dir> --blocks <n>
veltris-frozen-node verify-store --network frozen-testnet --data-dir <dir>
```

- `init` — open or create the store; print the genesis and height.
- `status` — print network, genesis, height, tip, cumulative chain work, block
  count, and store path (deterministic fields).
- `mine --blocks <n>` — mine a **bounded** number of headers (required; there is no
  indefinite-mining default). Prints height/nonce/timestamp/nBits/hashes/hash/work
  per block plus elapsed time and hashrate.
- `verify-store` — reload and re-validate the whole store from disk.

## 2. Frozen-testnet-only restriction

`--network` accepts **only** `frozen-testnet`. `mainnet`/`frozen-mainnet`
(unavailable while its genesis is `Unset`), `testnet`/`legacy-testnet`, `devnet`,
`beta`, and unknown names are rejected with a typed `NetworkSelectError`.

## 3. Data-directory separation

The store lives in a network-specific subdirectory that cannot collide with any
legacy data directory:

```text
<data-dir>/frozen-testnet/chain.vfcs     (the FrozenStore image)
<data-dir>/frozen-testnet/.frozen-lock   (single-writer lock)
```

The runtime reads and writes only `chain.vfcs`; it never reads or migrates legacy
formats (`blocks.dat`, `metadata.json`, …).

## 4. Genesis verification (fail-closed)

At startup the runtime constructs the immutable Phase 98 genesis from **typed
constants** (never a mutable documentation file) and verifies, before any I/O:

| Field | Required value |
|---|---|
| network magic | `0x564C5454` |
| header length | 92 |
| height / prev / merkle | 0 / zero / zero |
| timestamp | `1784822388` |
| nBits | `0x1F080000` |
| nonce | `1614` |
| computed genesis hash | `0006e0b3f2785a88fe88e5275573628821dbcbbfe434b961a0706fba11d67fcd` |

Any disagreement fails closed (`GenesisVerifyError`). Tests assert the typed
constants match the committed Phase 98 artifacts.

## 5. Startup and cold-load validation

- **No store:** create a genesis-only `FrozenChain` and immediately persist it.
- **Existing store:** load through `frozen_store::load_for`, which **re-validates
  every stored header** through the frozen §17 pipeline and rejects a
  wrong-network store; a legacy/garbage file is rejected by magic/CRC. A stale
  `*.tmp` is never read.
- **Never migrate** legacy state automatically.

## 6. Mining flow

For each block: parent = current tip; height = parent+1; `prev_hash` = tip hash;
`merkle_root` = zero (header-only phase); timestamp per §7; nBits derived from the
frozen ASERT; nonce from 0 over the canonical, magic-prefixed 92-byte header; PoW
compared with the frozen big-endian rule. **Every candidate is accepted only
through `FrozenChain::append_at`** — a digest found by the search loop is never
accepted on its own; append re-hashes and re-validates PoW/ASERT/MTP/ancestry and
recomputes chain work.

## 7. Timestamp policy

```text
candidate_timestamp = max(current_unix_time, parent_timestamp + 1, median_time_past + 1)
```

The captured `current_unix_time` is used both to build the timestamp and to enforce
the frozen future-time rule via `append_at(header, Some(now))`. Timestamps are
never rolled backwards to make PoW easier. A candidate is constructed fresh per
block with a captured `now`; because this is a single-writer local runtime, the tip
cannot change concurrently, so a candidate never becomes stale mid-search.

## 8. Interruption semantics

Ctrl-C sets a stop flag checked **between nonces**. If interrupted during a search,
no partial header is written, the store is left at the last accepted image, and the
run reports `interrupted`. In-flight work is discarded, never half-committed.

## 9. Persistence semantics

After `append_at` accepts a header, the **entire** chain is saved atomically
through `frozen_store::save` (temp + fsync + rename). A block is reported as mined
**only after** persistence succeeds; a persistence failure returns
`RuntimeError::Persist` and is never reported as a committed block.

## 10. Process locking

A single-writer lock (`.frozen-lock`) guards the data directory, using the repo's
established `storage_v2::DirLock` convention: a true OS mandatory handle lock on
Windows (`FILE_SHARE_NONE`) and a best-effort `create_new` guard elsewhere. A
second runtime on the same directory fails with `RuntimeError::Lock`.

## 11. Current boundaries

- **No peer sockets.** This runtime is local only; the frozen P2P protocol
  (`frozen_p2p`, Phase 99c) is in-process and is wired to sockets in a later phase
  (P99d2).
- **No wallet / transactions / mempool / RPC / explorer.** Header-only; a frozen
  block-body/transaction model is a later, separate design.
- **Locally mined headers are not public-testnet history.** Any header mined into a
  temporary local store is a private local artifact, distinct from the eventual
  public frozen testnet; such databases and mined values are never committed as
  network artifacts.
