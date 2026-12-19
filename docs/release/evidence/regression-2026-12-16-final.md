# The final regression of record — all HTTP hardening complete

Candidate: commit `b5b8c60`.

## Both halves: exit 0

```
lib   exit=0
tests exit=0
```

Exit statuses taken from the process itself, not inferred from the result lines and
not from a task notification.

### Library

```
test result: ok. 2128 passed; 0 failed; 4 ignored; 0 measured; 0 filtered out; finished in 1182.14s
```

Zero `FAILED` lines and zero `error` lines.

### Integration

* **92 targets `ok`; 0 `FAILED`; 0 error lines.**
* **2,613 assertions passed.**
* **18 ignored.**
* **27 targets reported 0 tests** — unchanged throughout, and decomposing exactly:
  11 binary targets with no `#[test]`, 11 `#![cfg(cuda)]`, and the
  **5 `#![cfg(unix)]`** verification targets.

## The gate across the whole cycle — every step an addition

| point | library | integration assertions |
|---|---|---|
| the recorded baseline | 2,068 | — |
| + 26 `econ_rpc` transport | 2,094 | — |
| + 5 `Sid::from_sid_string` | 2,099 | 2,572 |
| + 19 observer, + 9 economic faucet | 2,127 | 2,600 |
| + 12 legacy faucet (bin target) | 2,127 | 2,612 |
| + 1 `econ_rpc` rate-limit socket test | **2,128** | **2,613** |

**2,068 is a strict subset of 2,128.** No test was removed or renamed at any point.

## Focused suites on this exact source

| suite | result |
|---|---|
| `econ_rpc` | **114 / 114** |
| `econ_faucet` | **48 / 48** (all 39 pre-existing) |
| `econ_node::observe` | **19 / 19** |
| legacy `faucet` bin | **25 / 25** (all 13 pre-existing) |
| `win_sign_ipc` | **30 / 30** |
| `http_util` | **7 / 7** |

## Other acceptance checks

* `cargo fmt --all --check` — **clean**.
* The twelve protected consensus modules — **unchanged since the reviewed H-3
  exception** (`58353ac`, 2026-10-02), which remains the only commit touching them.
* **No new listener**: each rewired service has exactly one `TcpListener::bind`,
  replacing one `tiny_http::Server::http` one-for-one.
* **No signing path**: zero signing call sites in `observe.rs`,
  `econ_faucet/server.rs` and `faucet.rs`; the transport's only occurrence of
  "sign" is the word in a comment about decimal parsing.
