# Troubleshooting

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

A practical, symptom-first guide for running Veltris. Start here; for the deep
node/storage-recovery reference see
**[Node-Troubleshooting.md](Node-Troubleshooting.md)**, and for beginners the
**[New-User-Guide.md](New-User-Guide.md)**.

## First: run the diagnostics

```bash
veltris doctor                              # environment checks (PASS / WARN / FAIL)
veltris status                              # sync / height / peers / balance / hashrate
node status --rpc 127.0.0.1:8945            # same, via the node binary
curl -s http://127.0.0.1:8945/health        # build_version, git_commit, network, height
curl -s http://127.0.0.1:8945/bootstrap     # seed contact results
curl -s http://127.0.0.1:8945/metrics       # Prometheus metrics
```

> Ports above are the **beta** defaults (p2p 9633 / rpc 8945 / explorer 8950).
> Devnet uses 9333 / 8645 / 8650. Substitute your own if you changed them.

If a command fails, re-run with more detail: `--log-level debug`, or set
`VELTRIS_DEBUG=1` to see internal detail (normally hidden — see
[Error messages](#error-messages--debug-mode)).

---

## Startup failures

| Symptom | Cause | Fix |
|---|---|---|
| `port conflict: rpc and explorer are both set to <p>` | Two services share a port | Give each of `--port` / `--rpc-port` / `--explorer-port` a distinct value |
| `<svc> port <p> is already in use` | Another process (or a previous node) holds the port | Stop it, wait a second on Windows, or pick a free port |
| `data directory is locked` / `another node is using <dir>` | A second node on the same data dir (single-writer lock) | Run **one** node per data directory; stop the other |
| `this data directory uses storage v2; start with --storage-format v2` | A v2 store was opened while explicitly forcing v1 mode | Remove the v1 override or use `--storage-format v2` |
| `this data directory uses storage v1; run migrate-storage` | A legacy v1 store was opened while v2 is selected/default | Run `node migrate-storage --data <dir>`, or explicitly use `--storage-format v1` |
| `mainnet is not launchable in this build` | `--network mainnet` | Mainnet does not exist yet — use `devnet` / `beta` / `testnet` |
| Immediate exit right after a restart on the same port | Windows releases a listening port ~1s late | Wait a second and retry (Known-Issues LOW-4) |

## Configuration issues

Config is validated **before** the node starts, with a clear message. Common ones:

| Message | Meaning / fix |
|---|---|
| `malformed address(es) in configuration:` | A seed/peer isn't `host:port`. Fix the listed entries; IPv6 must be bracketed: `[2001:db8::1]:9633` |
| `max mempool txs must be at least 1` | `max_mempool_txs` / `--max-mempool-txs` is 0 |
| `max inbound connections must be at least 1` | `--max-inbound` is 0 |
| `max inbound connections per IP must be at least 1` | `--max-inbound-per-ip` is 0 |
| per-IP cap above the total inbound cap is rejected | Set `--max-inbound-per-ip` ≤ `--max-inbound` |
| `mine interval must be at least 1 second` | `--mine-interval` / `mine_interval` is 0 |
| `unknown log level '<x>'` | Use `error` \| `warn` \| `info` \| `debug` |
| `invalid config <path>: ...` | TOML syntax error — the message points at the line |

Duplicate seeds/peers are harmless: they are **de-duplicated automatically** (and
against `peers.json`), so you don't need to worry about listing one twice.

## Wallet issues

- **Lost or forgotten wallet:** there is **no recovery** — a wallet file *is* the
  key. Back up `wallet.json` (and `veltris start`'s `<home>/wallet.json`) somewhere
  private. Never share, commit, or paste it.
- **`failed to read wallet` / `invalid wallet`:** the path is wrong or the file is
  corrupt. Point `--wallet` at the right file, or generate a new one with
  `wallet_gen --out wallet.json` (a new wallet = a new address, starting at 0).
- **Balance looks wrong:** confirmed vs pending vs projected differ — run `bal`
  in the node console, or `veltris status`. Pending (unconfirmed) transactions are
  not spendable until mined.
- **The launcher never prints your private key** — only your address. If you see a
  key in any log, that's a bug: report it privately (see [SECURITY.md](../SECURITY.md)).

## Sync issues (no peers / stuck height)

- Check `GET /bootstrap`: compare `seeds_attempted` vs `seeds_reachable`. If seeds
  are unreachable, verify the addresses and that the seed's **P2P** port is open.
- Seeds are retried with backoff + jitter and **never block startup** — a node can
  come up peerless and connect later.
- Confirm you passed `--seeds` (or `--boot`) and that your firewall allows the P2P
  port **outbound** (and **inbound** if you want others to connect to you).
- IPv6 seeds must be bracketed: `[2001:db8::1]:9633`.
- Wrong network? A node only peers with the **same** network — check `/health`
  `network` and `chain_id` match your peers (a beta node cannot sync from testnet).
- For the full storage/recovery detail, see
  [Node-Troubleshooting.md](Node-Troubleshooting.md).

## Mining issues

- **Nothing is mined:** confirm the node is synced and reachable, then start a
  miner: `veltris start --mine cpu`, or `miner --rpc 127.0.0.1:8945 --threads 4`.
- **Hashrate shows 0 / `—`:** the miner isn't running or can't reach the node's
  RPC. Check the `--rpc` host:port and that the node is up (`veltris status`).
- **Blocks rejected as stale/invalid:** normal under competition — another miner
  found the height first, or the template went stale. The miner refetches and
  continues.
- **What's a realistic rate?** See [Benchmarks.md](Benchmarks.md); hashrate depends
  heavily on the network's scratchpad size and your hardware.

## GPU issues (CUDA)

- **First, verify correctness:** `gpu-miner --verify-gpu` must reproduce the CPU
  reference **bit-for-bit** before you mine. If it fails, do not mine — see
  [GPU-Miner-Build.md](GPU-Miner-Build.md).
- **`no CUDA device` / falls back to CPU:** the build had no `nvcc`, or no NVIDIA
  GPU/driver is present. Install the CUDA toolkit and rebuild, or mine on CPU.
- **`would exceed ~85% of free VRAM` / refuses to launch:** lower `--contexts`, or
  the scratchpad is too large for your card. The miner refuses unsafe launches on
  purpose.
- **Bad/unstable overclock:** a GPU miscompute is caught (`--verify-gpu` and a
  per-block recheck) so it never submits a wrong block; back off your OC.
- Measure with `gpu-miner --benchmark`. See [Benchmarks.md](Benchmarks.md) and
  [GPU-Miner-Build.md](GPU-Miner-Build.md).

## Network / connectivity issues

- **Others can't reach you:** open the **P2P** port inbound in your firewall/router
  and announce a reachable `host:port`. RPC/explorer bind `127.0.0.1` by default and
  are **not** meant to be public.
- **High socket/handle count under heavy mining:** sustained aggressive RPC polling
  can raise CLOSE_WAIT churn. The GPU miner throttles template polling and the RPC
  server uses a worker pool; if growth persists, reduce miner poll frequency or put
  a keep-alive reverse proxy in front of the RPC port. See
  [Node-Troubleshooting.md](Node-Troubleshooting.md).
- **Never expose `POST /wallet/send`** or an unauthenticated RPC to the internet.

## `veltris doctor` warnings

`doctor` reports **PASS / WARN / FAIL**. A **WARN** is advisory — the node can
still run. Typical warnings and what they mean:

| Check | WARN means | Action |
|---|---|---|
| GPU | No CUDA GPU/toolkit detected | Fine for CPU mining; install CUDA to GPU-mine |
| Disk | Low free space | Free space before a long mining session |
| Ports | A default port looks busy | Choose free ports, or stop the other process |
| Time | System clock skew | Sync your clock (NTP) — large skew can affect peering |
| Network | No seeds reachable yet | Check seeds/firewall (see Sync issues) |

A **FAIL** blocks correct operation (e.g. no writable data directory, wallet
unreadable) — fix it before starting.

## Error messages & debug mode

- User-facing errors are one line and say **what** failed and **how** to fix it.
- **Rust backtraces are hidden** by default. To see internal detail when
  reporting a hard-to-reproduce bug, set `VELTRIS_DEBUG=1` (launcher) or
  `RUST_BACKTRACE=1` (any binary), and raise `--log-level debug`.

## Logs

- `--log-level error|warn|info|debug`, `--log-file <path>`. File lines carry a
  readable UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
- Private keys are **redacted** from every log line automatically.
- The log file is size-capped with one rotation to `<file>.1`; for long-running
  services use `logrotate` (Linux) or a scheduled trim (Windows) — see
  [Node-Troubleshooting.md](Node-Troubleshooting.md).

## Getting help / reporting a bug

Include: OS + version, node `build_version` and `git_commit` (from `/health`),
`--network`, storage format, the exact command line, and the relevant log lines.
**Never include `wallet.json` or a private key.** Use the bug-report template in
the release package, and see [FAQ.md](FAQ.md) and [SECURITY.md](../SECURITY.md).
