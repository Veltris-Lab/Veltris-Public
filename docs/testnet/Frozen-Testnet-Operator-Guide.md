# Veltris Frozen Testnet — Operator Guide (Release Candidate)

**This is a header-only experimental network.** Read [§ Limitations](#limitations)
first. There are **no coins, balances, transactions, wallets, or rewards** — a
"mined header" is not a spendable coin. Do not use this for anything financial.

The only supported network is **`frozen-testnet`**. Mainnet is unavailable and
legacy network names are rejected.

---

## 1. Install

Obtain the candidate package, verify its checksum, and extract it (see the
Release Candidate document for the exact build/checksum commands). The package
contains one binary:

- `veltris-frozen-node` — the frozen-testnet node (init / serve / connect /
  status / verify-store / mine).
- (optional) `frozen-soak` — an operator diagnostic/soak tool.

Verify the download:

```bash
sha256sum -c SHA256SUMS.txt
```

## 2. Commands

Every command requires `--network frozen-testnet` and `--data-dir <dir>`.

```text
veltris-frozen-node init         --network frozen-testnet --data-dir <dir>
veltris-frozen-node status       --network frozen-testnet --data-dir <dir>
veltris-frozen-node verify-store --network frozen-testnet --data-dir <dir>
veltris-frozen-node serve        --network frozen-testnet --data-dir <dir> --listen <addr> [--mine <n>] [--serve-secs <n>]
veltris-frozen-node connect      --network frozen-testnet --data-dir <dir> --peer <addr>
veltris-frozen-node mine         --network frozen-testnet --data-dir <dir> --blocks <n>
veltris-frozen-node help
```

- **init** — create the store (if absent) and print the genesis and height.
- **status** — print network, genesis, height, tip, chain work, block count, and
  store path. **Read-only and lock-free** — safe to run against a live node.
- **verify-store** — reload and re-validate the whole store from disk. **Read-only
  and lock-free** — safe against a live node.
- **serve** — hold the single-writer lock and serve the current chain over TCP
  until Ctrl-C or `--serve-secs` (default 120). Optionally mine `--mine <n>`
  bounded headers first. Prints `LISTENING <addr>` and `TIP genesis=… tip=…
  height=…` (parseable). Uses a fixed chain snapshot for the session.
- **connect** — connect to `--peer <addr>`, synchronize headers, persist, and
  print `SYNC outcome=… height=… tip=… work=…`.
- **mine** — mine a **bounded** `--blocks <n>` (required; there is no
  indefinite-mining default), accepting each header through the frozen pipeline
  and persisting it.

### Address formats

`--listen` and `--peer` are `IP:PORT` socket addresses, e.g. `127.0.0.1:34500`
or `10.0.0.5:34500`. Use `127.0.0.1:0` to let the OS pick a free port (the chosen
port is printed in the `LISTENING` line). **Bind only to addresses you control**;
for a private pilot use loopback or a private-network interface.

### Data-directory rules

The store lives in a **network subdirectory** that cannot collide with a legacy
data directory:

```text
<data-dir>/frozen-testnet/chain.vfcs     the store image
<data-dir>/frozen-testnet/.frozen-lock   single-writer lock
```

One writer per data directory. `serve`, `mine`, and `connect` take the exclusive
lock; a second writer on the same directory fails with a lock error. `status` and
`verify-store` do **not** take the lock, so they work while a node is serving.

### Exit codes

| Code | Meaning |
|---|---|
| 0 | success (incl. a clean mining interruption) |
| 1 | general/internal error |
| 2 | usage error (bad/missing arguments, unsupported/legacy/mainnet network) |
| 3 | network/transport failure (connect/bind/sync transport) |
| 4 | incompatible peer / sync rejected |
| 5 | store or genesis error (corrupt/wrong-network store, lock held, bad genesis) |

## 3. Typical workflow (three operators, loopback)

See `deploy/frozen-testnet/rehearsal.sh` for a runnable script. In short:

```bash
# operator A
veltris-frozen-node init  --network frozen-testnet --data-dir ./A
veltris-frozen-node serve --network frozen-testnet --data-dir ./A --listen 127.0.0.1:34500 --serve-secs 3600 &
# operators B and C
veltris-frozen-node init    --network frozen-testnet --data-dir ./B
veltris-frozen-node connect --network frozen-testnet --data-dir ./B --peer 127.0.0.1:34500
# inspect any node any time (safe while serving):
veltris-frozen-node status       --network frozen-testnet --data-dir ./A
veltris-frozen-node verify-store --network frozen-testnet --data-dir ./A
```

## 4. Diagnostics / support bundle

`status` is the diagnostic command. To collect a support bundle, capture:

- `veltris-frozen-node --help` output (usage) and the binary version,
- `veltris-frozen-node status --network frozen-testnet --data-dir <dir>`
  (network, genesis, height, tip, chain work, store path),
- `veltris-frozen-node verify-store …` (store verification result),
- the serve process's `LISTENING`/`TIP` lines (listening address, live tip),
- the configured `--peer` addresses you used.

Logs are plain lines on stdout/stderr. They do not contain secrets (there are no
keys) or personal data. Machine-readable lines (`LISTENING`, `TIP`, `SYNC`) are a
stable operator contract; other lines are human-readable and may change.

## 5. Reset & rollback

- **Stop a node:** Ctrl-C (or end the process). Shutdown is clean; an interrupted
  mine writes no partial block.
- **Preserve logs:** redirect stdout/stderr to a file when you start a node.
- **Back up the store:** copy `<data-dir>/frozen-testnet/chain.vfcs` while the
  node is stopped (or rely on the atomic-write guarantee for a live copy).
- **Discard a non-canonical local chain / restart from genesis:** stop the node
  and delete `<data-dir>/frozen-testnet/` (or point at a fresh `--data-dir`), then
  `init` again. The store is **never** silently rewritten or migrated.
- **Replace an incompatible build:** stop the node, install the new binary, and
  run `verify-store`. If the store format is incompatible the node fails closed
  with a store error (exit 5) — start from a fresh data directory rather than
  editing the store.

## 6. Configuration

There is intentionally **no configuration file** in this release — every setting
is an explicit command-line flag, which is clearer and removes a parsing surface.
There are no secrets or private keys anywhere in the system.

## Limitations

This network is currently:

- **header-only** — no block bodies;
- **no transactions, no wallets, no balances, no coinbase, no economic rewards**;
- **no reorganization** — the accepted local chain is append-only; competing
  forks are deferred, never adopted;
- **not mainnet**, and **not backward-compatible with the legacy Veltris node**;
- **unsuitable for any financial use.** A mined header is **not** a spendable coin.

Do not describe or market this as a complete cryptocurrency network.
