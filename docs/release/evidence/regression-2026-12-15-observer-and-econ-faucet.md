# The regression of record for the observer and economic-faucet corrections

Candidate: commit `9d4bba5`.

## Both halves: exit 0

```
lib   exit=0
tests exit=0
```

Taken from the process, not inferred from the result lines and not from the task
notification.

### Library half

```
test result: ok. 2127 passed; 0 failed; 4 ignored; 0 measured; 0 filtered out; finished in 1253.15s
```

Zero `FAILED` lines and zero `error` lines in the log.
**2,127 = the preserved 2,099 plus exactly the 19 observer and 9 faucet-transport
tests.**

### Integration half

* **92 targets `ok`; 0 `FAILED`; 0 error lines.**
* **2,600 assertions passed** (was 2,572 — the same +28).
* **18 ignored.**
* **27 targets reported 0 tests**, unchanged and decomposing as before: 11 binary
  targets with no `#[test]`, 11 `#![cfg(cuda)]`, and the **5 `#![cfg(unix)]`**
  verification targets.

## Previously passing tests still present

| suite | before | after |
|---|---|---|
| library gate | 2,099 | **2,127** (+19 observer, +9 faucet transport) |
| integration assertions | 2,572 | **2,600** (+28) |
| `econ_rpc` | 113 | **113** |
| `econ_faucet` | 39 | **48** (+9) |
| `win_sign_ipc` | 30 | **30** |
| `http_util` | 7 | **7** |
| observer tests in `econ_node/tests.rs` | 7 | **7** |

Nothing was removed or renamed; every delta is an addition.
