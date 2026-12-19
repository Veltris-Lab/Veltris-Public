# Deterministic JSON-RPC & Node API — Phase 116

The first public node interface for Veltris, in [`src/econ_rpc/`](../../src/econ_rpc):
[`errors.rs`](../../src/econ_rpc/errors.rs) (stable wire codes and error mapping),
[`types.rs`](../../src/econ_rpc/types.rs) (JSON-RPC 2.0 envelope and parameters),
[`methods.rs`](../../src/econ_rpc/methods.rs) (the method table and handlers), and
[`server.rs`](../../src/econ_rpc/server.rs) (HTTP transport and worker pool).

**RPC is a wrapper and nothing more.** No consensus rule, wallet rule, template
rule, or validation lives here. It is named `econ_rpc` because
[`src/rpc.rs`](../../src/rpc.rs) is the **legacy** account/nonce HTTP API of the
incompatible legacy stack, which this phase does not touch.

## Architecture

```text
HTTP (tiny_http, N workers)
        │  bounded body read (rpc::read_body_capped — reused, not duplicated)
        ▼
handle_body → parse_incoming ─┬─ ParseError        → -32700
                              ├─ InvalidRequest    → -32600
                              ├─ Single(request)   → dispatch
                              └─ Batch([…])        → dispatch each, in order
        ▼
methods::dispatch → lock the node → methods::call → one existing API
        ▼
EconomicChain · Mempool · Wallet · BlockTemplateBuilder
```

Every state-changing path goes through code that already existed:

| RPC method | what it actually calls |
|---|---|
| `sendtoaddress` | `Wallet::create_transaction` → `Wallet::submit` → `Mempool::admit` |
| `sendrawtransaction` | `Wallet::submit` → `Mempool::admit` |
| `signrawtransaction` | `Wallet::authorize` (a plan rebuilt from the wallet's own coins) |
| `getnewaddress` / `importprivkey` / `importpubkey` / `importaddress` | `Wallet` key APIs + `Wallet::save` |
| `rescanblockchain` | `Wallet::rescan` + `Wallet::sync_mempool` |
| `getblocktemplate` | `BlockTemplateBuilder::build` (Phase 114) |
| `submitblock` | `EconomicChain::connect_block`, then `block_template::resync_mempool` + `Wallet::connect_block` |

## RPC framework

JSON-RPC 2.0, hand-rolled over `serde_json` — no new dependency.

- **Single requests**, **batches** (executed in order, each with its own response
  object), and **notifications** (a request with no `id`: executed, and **nothing**
  returned, not even on error — §4.1). A batch of only notifications produces no
  body at all, and gets HTTP `204 No Content`.
- **Ids** may be a string, a number, or null, and are echoed byte-for-byte. An
  unusable id type is an invalid request reported with a null id.
- **Parameters** are accepted **positionally or by name** — `["height"]` and
  `{"height": …}` produce identical results — through typed accessors that return
  `-32602` rather than panicking. Hex parameters are length-bounded before decoding.
- **Never panics on malformed JSON.** Invalid JSON is `-32700`; valid JSON that is
  not a request object (a bare number, a string, an empty batch) is `-32600`; a
  garbage element inside a batch is answered individually while its siblings still
  run. A test drives seven malformed bodies, including a truncated object and a
  BOM-prefixed one.

## Exposed methods (36)

**Chain (read):** `getblockcount` · `getbestblockhash` · `getblockhash` ·
`getblock` · `getheader` · `getdifficulty` · `getchaininfo` · `gettxout` ·
`getrawtransaction`

**Network / mempool / mining (read):** `getpeerinfo` · `getnetworkinfo` ·
`getmempoolinfo` · `getmininginfo` · `getminingstatus`

**Wallet (read):** `getwalletinfo` · `getbalance` · `listunspent` ·
`listtransactions` · `validateaddress` · `decodeaddress`

**Wallet (write):** `getnewaddress` · `importprivkey` · `importpubkey` ·
`importaddress` · `sendtoaddress` · `createrawtransaction` · `signrawtransaction` ·
`sendrawtransaction` · `rescanblockchain`

**Mining:** `getblocktemplate` · `submitblock`

**Node:** `stop` · `ping` · `uptime` · `version` · `help`

`help` renders the same table the dispatcher uses, and a test asserts the two agree
exactly — an advertised method that does not dispatch fails the build.

Notes on two of them:

- `getpeerinfo` reports the peers this node is **configured** to use. The frozen
  networking stack is pull-based with a caller-supplied peer list (there is no
  gossip peer book), so that is what can honestly be reported.
- `getdifficulty` returns `nBits`, the decoded `target`, the pow limit, and a
  `difficulty` ratio. The ratio is a **display** value; consensus compares the
  digest against `target` and nothing else.

## Internal APIs reused

`EconomicChain::{economic_tip, header_tip, status, frozen_chain, header_by_hash,
body_by_hash, block_status, utxo_set, connect_block, persisted_body_count,
network_magic, verify_replay}` · `Mempool::{stats, get, pending_relay,
confirmed_height, admit (via the wallet)}` · `Wallet::{balance, confirmed_coins,
pending_spends, history, is_mature, owns, keyring, policy, parse_address,
new_address, import_private_key, import_watch_only_pubkey, import_watch_only,
create_transaction, authorize, submit, rescan, connect_block,
sync_from_chain_state, sync_mempool, save}` · `BlockTemplateBuilder::build` +
`BlockTemplate::{is_stale, header_with_nonce}` + `block_template::resync_mempool` ·
`Address` · `block_body::Transaction` (serialize/deserialize/`txid`/`wtxid`) ·
`rpc::read_body_capped` (the pure legacy body-size guard).

## Thread model

`tiny_http` with a worker pool (default 4). Workers accept and respond
concurrently, so a slow client never stops another connection from being served
*and closed*. All shared state lives behind **one** `Arc<Mutex<RpcNode>>` which a
handler holds for the whole call, so **no interleaving of concurrent requests can
leave the wallet, mempool, or chain inconsistent** — mutation is serialized even
though I/O is not. A poisoned lock (a previous handler panicked) becomes
`NODE_UNAVAILABLE` rather than a propagated panic.

Shutdown is explicit: `stop` sets the node's flag, and `RpcServer::shutdown` sets
its own, then wakes **every** worker before joining. `unblock()` alone is not
sufficient — it is not guaranteed to release more than one worker parked in
`recv`, and a worker left parked would hang the join forever — so each worker is
also poked with one trivial connection that its post-`recv` shutdown check
discards. (This was a real hang found and fixed during the phase.)

## Error model

Standard JSON-RPC codes: `-32700` parse · `-32600` invalid request · `-32601`
method not found · `-32602` invalid params · `-32603` internal.

Stable application codes: `-1` not found · `-2` node unavailable · `-5` invalid
address · `-6` wrong network · `-7` insufficient funds · `-8` immature funds ·
`-9` fee too low · `-10` dust output · `-13` wallet locked · `-14` wallet error ·
`-25` invalid transaction · `-26` mempool rejected · `-27` invalid block · `-28`
stale template · `-29` template error · `-30` chain error · `-32` rescan
unavailable. A regression test pins them.

**Nothing internal leaks.** Messages are built from a fixed vocabulary plus values
that are already public (heights, amounts, hashes, method names). No message
embeds a `Debug` rendering of an internal error, because those can carry
filesystem paths (`WalletStoreError::Io`, `ChainIntegrationError::Storage`); each
such class is reduced to a stable phrase. A test drives eight failing and two
succeeding methods and asserts that neither the private key nor the node's own
directory path — nor `wallet.vwlt`, `econ-state.dat`, `.vfcs`, `\Temp\`, `/tmp/` —
appears anywhere in the responses.

## Determinism

A given request against a given state produces byte-identical JSON: `serde_json`'s
default map is ordered, so object keys are emitted sorted; collections are ordered
by a stable key (`listunspent` by outpoint, `listtransactions` by height then
txid); and the only clock-dependent values are the ones that must be (`uptime`,
and a template's `curtime`, which may be **passed in** so a caller can reproduce a
template exactly). Tests assert repeated calls are byte-identical, including
`getblocktemplate` for a fixed clock.

## Tests (41)

**Protocol** — single request and id echoing (number, string, null, negative);
notifications silent even when they fail; batches in order skipping notifications;
all-notification batches empty; seven malformed bodies → `-32700`; ill-formed
requests → `-32600` with the id preserved; garbage batch elements answered
individually; named ≡ positional parameters.

**Methods** — the table and dispatcher agree (and `help` matches, no duplicates);
every read method's shape; address validation and decoding, including a foreign
network and a single-character typo; key creation and all three import forms;
`sendtoaddress` end-to-end through mempool and confirmation; raw
create → sign → send round trip; template retrieval and block submission; rescan;
**restart** (a second node context over the same directories sees the same chain,
the persisted key, and the same balance).

**Negative** — unknown method; ten invalid-parameter cases; five not-found cases;
wallet locked (reads still work); insufficient vs. immature funds; dust output and
fee below policy; an undecodable transaction and one refused by the *mempool*;
signing an input the wallet does not own; an invalid block and a **stale template**
distinguished, with the chain left unmoved; the no-leak test above.

**HTTP & concurrency** — single, batch, notification (`204`), and malformed
requests over a real socket; **6 concurrent readers × 10 requests** all succeeding;
**4 concurrent writers × 3 `getnewaddress`** producing distinct keys with every one
present afterwards; `stop`.

**Regression** — the RPC never bypasses mempool admission; RPC results equal the
underlying APIs; an RPC template equals a builder template field for field; read
methods mutate nothing (tip, UTXO commitment, mempool stats, balance, key count);
consensus and wire-code constants unchanged; a submitted block goes through the
normal connect path (replay still verifies, body persisted).

## Battery

`cargo fmt --all --check` clean · `cargo check --all-targets` (no new warnings) ·
`cargo test` / `cargo test --release` green (the unrelated legacy `stress` flake, if
it fires, passes on isolated retry) · `cargo build --release` clean ·
`git diff --check` clean.

## Known limitations

- **No authentication, no TLS, no rate limiting.** Bind to loopback only. Exposing
  this to a network would expose the wallet; that hardening is deliberately not in
  this phase.
- **One global lock**: a long call (a rescan on a large chain) blocks other
  requests. Correct, not maximally concurrent.
- **`getpeerinfo` reports configured peers**, not live connections — the frozen
  networking stack has no peer book to report.
- **No long-polling `getblocktemplate`**, no `mode=proposal`, no `submitheader`.
- **No pagination** on `listunspent`/`listtransactions` beyond a `count` cap.
- **HTTP only** (no WebSocket, no ZMQ notifications).
- **`createrawtransaction` needs a public key** for an input the wallet does not
  own, since a spend must reveal one and the chain stores only the `pkh`.

## Remaining work (deferred, not begun)

Explorer, mining pools, GUI, mobile wallet, the public economic testnet, and
mainnet launch. Mainnet placeholders remain `Unset`.
