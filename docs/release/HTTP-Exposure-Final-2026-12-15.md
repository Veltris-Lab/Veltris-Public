# Final HTTP exposure review, on the final source

Re-checked on commit `be3d43b`. Supersedes the reachability framing in
`HTTP-Exposure-Matrix-2026-12-15.md`, which overstated the observer's exposure.

## Every HTTP listener in the tree, after the corrections

| service | transport | bind | enabled in approved config | reachable by an untrusted network client |
|---|---|---|---|---|
| node observer | **bounded** | `127.0.0.1` in code **and in every approved config** | **yes — all three public seeds and community nodes** | **no** |
| economic faucet | **bounded** | `127.0.0.1` default, settable, warns when wider | when the subcommand is run | only if an operator departs from the default |
| legacy faucet | **bounded** | `127.0.0.1:8790` default, settable, **now warns when wider** | when the subcommand is run | only if an operator departs from the default |
| explorer | tiny_http | literal `("127.0.0.1", port)` | `explorer_enabled = true` on seeds | **no — no configuration path exists** |
| pool | tiny_http | literal `("127.0.0.1", port)` | not in any node config | **no** |
| legacy RPC | tiny_http | literal `("127.0.0.1", port)` | not in any node config | **no** |
| GPU miner | **none** | — | — | — |

**Three `tiny_http` reading paths remain in the tree — explorer, pool and legacy
RPC — and all three are literal-loopback with no configuration path to any other
address.**

## A correction to my own earlier claim

I argued the observer was the right first target because *"remote scraping is the
entire point of a metrics endpoint,"* implying operators would expose it. **The
approved configuration does the opposite, explicitly.** `deploy/public-testnet/seed-1.toml`
enables it and then binds loopback with the comment: *"Loopback, deliberately, even
though the node itself is public: the operator surface is scraped through a tunnel
or a private interface, never from the same audience that reaches the p2p ports."*

`docs/Mainnet-Criteria.md:204` makes the same claim — the operator surface *"is off
by default and bound to loopback when on"* — and on this source that claim is
accurate in both halves.

So **the observer's defect was never reachable from an untrusted network in the
approved deployment.** It was reachable by a local process on a seed, or by an
operator departing from the approved config. The defect was real and is fixed; its
*reachability* was narrower than I said, and the earlier document is wrong on that
point.

**The observer's default is unchanged: `observe_enabled: false` in code
(`config.rs:434`), and the approved configs that enable it are untouched.**

## The remaining local attack surface, not dismissed

Loopback is not a security boundary against a local process. Who reaches it:

* any process running as any local account on the host, unless a firewall or
  namespace restricts loopback, which none of the shipped configs do;
* on a seed, that means the node's own account, the operator's account, and
  anything that has achieved local execution by any means.

What such a process can do to the three remaining `tiny_http` services:

| | effect | measured |
|---|---|---|
| oversized declared `Content-Length` | the serving loop parks for ever; for a single-loop service that is total denial | **yes** — `"<NO RESPONSE AT ALL>" in 4.0 s`, recovering only on disconnect |
| many stalled `Content-Length: 1024` | one new thread per connection, unbounded, **not reclaimed on disconnect** | **yes** — 9 → 13 → 21 → 37 → 69 threads at 0/8/16/32/64 connections, 70 held after disconnect |
| rejected request with an unread body | `EqualReader::drop` allocates the declared remainder | read from `equal_reader.rs:70` |

### Is that acceptable under the approved release criteria?

**For explorer, pool and legacy RPC: yes, and the reason is narrow.** None of them
holds a wallet reference, none signs anything, and none can be bound off loopback.
An attacker who can run code locally on a seed already has the node's data
directory within reach, and `Mainnet-Criteria.md:208-212` places the real boundary
at the OS — `send/` at 0700, request files 0600, the data directory owned by the
node's account. Denying a local explorer is strictly less than what local execution
already grants. **It is accepted as residual, not as absent.**

**Two qualifications I will not round off.** The thread growth is *not* reclaimed
when the attacker disconnects, so a local process can inflict a cost that outlives
it and that only a restart clears — on a seed, a restart is an availability event.
And `explorer_enabled = true` ships on all three public seeds, so of the three this
is the one actually running in production.

**Recommendation, not performed:** move explorer, pool and legacy RPC onto the same
bounded transport in a later cycle. It is not in this directive's scope — the
directive confined the correction to *network-exposable* services — and all three
are loopback-only by construction, so the work is hardening, not blocker closure.

## What changed in this cycle's scope

| requirement | observer | econ faucet | legacy faucet |
|---|---|---|---|
| bounded header and body sizes | yes (`max_body: 0`) | yes | yes |
| absolute read deadlines | yes | yes | yes |
| no allocation from `Content-Length` alone | yes | yes | yes |
| no unbounded cleanup read on rejection | yes | yes | yes |
| bounded connections / worker occupancy | by the worker count; permit redundant | yes | **structurally 1; permit redundant** |
| early rate-limit rejection before body reads | n/a (no body ever read) | yes | **per-IP only; per-address is in the body** |
| safe shutdown, malformed requests | yes | yes | yes |

**No external-facing service still has the vulnerable transport behaviour.** The
three that retain it cannot be bound off loopback.

---

# Correction, same day: I was wrong about which explorer ships

Three findings, each read from the source rather than inferred from a name.

## 1. `explorer_enabled` does not start an HTTP server

`econ_node/mod.rs:862` — `if config.services.explorer_enabled { Some(open_index(...)) }`.
It opens an **index** (`src/econ_explorer/`: `address_index`, `block_index`,
`tx_index`, `utxo_index`, `stats`, `store`). **`src/econ_explorer/` contains no HTTP
server of any kind — no `Server::http`, no `TcpListener::bind`.**

So my statement that *"`explorer_enabled = true` ships on all three public seeds, so
of the three this is the one actually running in production"* is **wrong twice**:
that setting starts no listener, and it refers to a different module from
`src/explorer.rs` entirely. I matched on a name.

## 2. The three remaining `tiny_http` servers belong to the legacy stack, and no
service file starts them

| server | reached from | production path | started by any deploy unit |
|---|---|---|---|
| `explorer.rs::start_explorer_server` | `src/node.rs:1166` | yes — inside `fn run()` of the **legacy `node` binary** | **no** |
| `rpc.rs::start_rpc_server` | `src/node.rs:1155` | yes — same `fn run()` | **no** |
| `pool.rs::serve` | `src/pool.rs:477` | yes — the **`pool` binary** | **no** |

`rpc.rs::start_rpc_server` has five other callers — in `faucet.rs`, `gpu_miner.rs`,
`miner_cli.rs`, `pool.rs` and `stress.rs` — and **every one is inside `mod tests`**,
verified individually.

The deploy units run `veltris-node` and `veltris-faucet`
(`deploy/testnet/linux/*.service`), both economic-stack binaries. `package.rs:31`
ships `node`, `pool` and `faucet`, so the legacy binaries are **distributed**; they
are not **deployed**.

## 3. `econ_pool` was never `tiny_http` either

`econ_pool/server.rs:312` binds a raw `TcpListener` with `set_nonblocking(true)` and
a `SharedHardening`. It already owns its socket and speaks a non-HTTP protocol.

## What this changes

**It narrows the residual surface rather than widening it.** The corrected position:

* No deployed service starts any `tiny_http` listener. Every listener a deploy unit
  does start — the observer and the economic faucet — is on the bounded transport.
* The three remaining `tiny_http` servers are reachable only by **running a legacy
  binary that ships in the distribution but that no service file invokes**, and even
  then only from loopback.
* The earlier table's "enabled in approved config: `explorer_enabled = true` on
  seeds" row is void. It should read **"not started by any deploy unit"**.

**What does not change:** the defects in those three are real, loopback is still not
a boundary against a local process, and the thread growth still outlives the
attacker. An operator who runs the legacy `node` or `pool` binary by hand gets all
of it. That is a smaller population than "every public seed", which is what I
previously implied.
