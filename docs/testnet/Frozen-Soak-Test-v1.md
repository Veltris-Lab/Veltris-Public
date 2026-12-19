# Veltris Frozen Runtime — Soak & Fault-Injection Report v1 (Phase 99d3)

**Status: testing and hardening only.** No new user-facing features, no wallet,
no transactions, no block-body, no public testnet. This report validates that
the frozen runtime ([`frozen_runtime`](../../src/frozen_runtime.rs)) and TCP
transport ([`frozen_net`](../../src/frozen_net.rs)) remain correct under extended
operation and repeated fault injection.

## 1. What was exercised

The soak engine ([`src/frozen_soak.rs`](../../src/frozen_soak.rs), driver bin
`frozen-soak`) runs a fleet of frozen nodes — one continuous **miner** plus
followers — through many rounds of *real* operation:

- the miner builds each block with the frozen **ASERT/MTP** rules and accepts it
  **only** through `FrozenChain::append_at` (no alternate acceptance path), then
  persists through `frozen_store`;
- followers **serve and synchronize over real loopback TCP** using the P99d2
  transport (`FrozenServer` + `connect_and_sync`), and persist;
- every round asserts **convergence** (each follower identical to the miner),
  **determinism**, and **monotone chain-work growth**.

Cheap VeltrisHash parameters (64 KiB / 256 iters) make mining fast so thousands of
blocks and hundreds of faults accumulate quickly; the exercised code paths (ASERT,
MTP, chain work, `append_at`, `frozen_store` replay, `frozen_net` serve/sync) are
**identical** to the shipped 16 MiB frozen testnet — only the hash cost differs.
Real **separate-OS-process** kill/restart/convergence is additionally covered by
[`tests/frozen_net_multiprocess.rs`](../../tests/frozen_net_multiprocess.rs).

## 2. Environment & hardware

| | |
|---|---|
| OS | Windows 11 Pro 10.0.26200 |
| CPU | 13th Gen Intel Core i5-13400F (10C / 16T) |
| Toolchain | rustc 1.97.0 / cargo 1.97.0, `--release` |
| Transport | loopback TCP (127.0.0.1), real `TcpListener`/`TcpStream` |
| Persistence | real `.vfcs` store files (atomic temp+fsync+rename) |

## 3. Duration

- **In-session sample:** `frozen-soak --secs 75` → **200 rounds, 400 blocks,
  200 faults, 91 s wall**. Plus the routine test-battery soak (`frozen_soak`
  module tests: 24-round full soak + 12-round determinism + targeted fault tests)
  on every `cargo test`.
- **Full 24 h run is the operator's:** `frozen-soak --secs 86400` runs the same
  engine continuously. A true 24 h accumulation was **not** performed in-session
  (time-bounded); the harness is provided so it can be. This mirrors the earlier
  legacy-stack soak posture (accumulate the full duration on dedicated hardware).

## 4. Fault schedule

Each round, after mining + follower sync + convergence check, one fault is
injected on a deterministic rotation (`round % 6`):

| # | Fault | Verified outcome |
|---|---|---|
| 0 | **Disconnect** — sync to a closed port | typed transport error; follower unchanged; re-syncs cleanly |
| 1 | **Restart from store** — reload a follower | identical tip/work after reload (replay determinism) |
| 2 | **Network stress** — malformed + oversized + duplicate frames | server survives; a normal sync still completes |
| 3 | **verify-store** — reload + revalidate miner from disk | height/tip identical to live |
| 4 | **Kill during synchronization** — peer drops mid-session | transport error; follower unchanged; recovers against miner |
| 5 | **Kill during mining** — die before append/persist, restart | in-flight block not persisted (no partial write); resumes at last committed height |

The real-process test (`kill_and_restart_server_reconverges`) additionally kills a
serving node process and restarts it from its persisted store; the peer reconnects
and re-converges.

## 5. Metrics (in-session `--secs 75` sample)

| Metric | Value |
|---|---|
| rounds | 200 |
| blocks mined & persisted | 400 |
| faults injected | 200 |
| follower syncs (all OK) | 400 |
| network-stress survivals | 32 |
| restarts from store | 36 |
| verify-store runs | 32 |
| avg sync latency | ~19.9 ms |
| avg reconnect/restart | ~5.8 ms |
| avg verify-store | ~5.5 ms |
| avg persistence | ~3.5 ms |
| final height | 100 (per fleet) |
| **converged** | **true** |
| readiness gate | **PASS** |

### Resource audit (sampled every ~7 s during the run)

| Resource | Observed | Trend |
|---|---|---|
| threads | 4–7 | flat (bounded; server accept threads joined on shutdown) |
| handles | ~104–105 | flat (no leak) |
| memory (working set) | ~6.0–6.4 MB | flat (no leak) |
| temp files | store `.vfcs` + `.tmp` only; cleaned each run | bounded |

Repeated `FrozenServer` bind/shutdown across hundreds of rounds did **not** grow
threads, handles, or memory — confirming the P99d2 shutdown-join design leaks no
accept threads and the socket/store churn leaks no handles.

## 6. Findings

**No verified defect was discovered.** Every mined header passed
`FrozenChain::append_at`; every follower converged to the miner's exact tip and
cumulative work every round; two independent soaks reached byte-identical final
tips (determinism); the store reloaded to the identical state after every restart;
and the server survived all malformed/oversized/duplicate frame injections with
typed failures and no panic, deadlock, or corruption. Resources stayed bounded.

## 7. Limitations

- **In-session duration is bounded** (~91 s / 200 rounds sampled); the full 24 h
  soak is left to the operator via `frozen-soak --secs 86400`.
- **Fast synthetic PoW** (cheap params) is used to accumulate volume; the real
  16 MiB testnet mines the *same* code paths at ~minutes/block (see the
  `#[ignore]`d mined multi-process test).
- **In-process fleet over loopback** for the fast engine; genuine separate-OS-
  process kill/restart is covered by the multi-process tests, not the fast engine.
- Server serves a **fixed snapshot** per session (P99d2 limitation); no reorg; no
  TLS/peer-auth beyond the identity handshake. These are out of scope for 99d3.

## 8. How to run

```bash
# Fixed number of rounds:
frozen-soak --rounds 200 --nodes 3 --blocks-per-round 2

# Continuous for a duration (e.g. 24 h); Ctrl-C stops after the current chunk:
frozen-soak --secs 86400 --nodes 3
```

Exit code `0` and `readiness gate: PASS` indicate a clean soak; any invariant
violation aborts with a typed `SoakError` and a non-zero exit.
