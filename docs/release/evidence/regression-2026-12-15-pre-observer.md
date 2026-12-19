# The regression of record, captured before any observer change

The tree it ran against: commit `66c893b` lineage, with **no source file modified
between the launch of this run and the writing of this record** — only
documentation was added.

## Both halves: exit 0

```
lib   exit=0
tests exit=0
```

Exit statuses taken from the process, not inferred from the result lines.

### Library half

```
test result: ok. 2099 passed; 0 failed; 4 ignored; 0 measured; 0 filtered out; finished in 1229.33s
```

Zero `FAILED` lines, zero `error` lines. **2,099 = the preserved 2,094 plus
exactly the 5 `Sid::from_sid_string` tests.**

### Integration half

* **92 targets reported `ok`; 0 reported `FAILED`; 0 error lines.**
* **2,572 assertions passed** across the integration targets.
* **18 ignored** in total.
* **27 targets reported 0 tests.**

## The 27 zero-test targets, reported separately as required

They decompose exactly, which matters more than the count:

| group | count | detail |
|---|---|---|
| binary targets with no `#[test]` | 11 | `attack_sim`, `bench`, `frozen_soak`, `fuzz_smoke`, `genesis_search`, `storage_cert`, `veltris_faucet`, `veltris_node`, `veltris_ops`, `veltrishash`, `wallet_gen` — expected and benign |
| `#![cfg(cuda)]` | 11 | the `economic_gpu_*` targets; compile to nothing without CUDA |
| `#![cfg(unix)]` | **5** | **these ARE the five Unix-only verification targets** |

### The five Unix-only targets, named

Until now I have referred to these only as "the five Unix-only targets". They are,
each gated by a file-level `#![cfg(unix)]`:

1. `tests/econ_node_send_encrypted.rs`
2. `tests/multihost_remote_control.rs`
3. `tests/wallet_decrypt_cli.rs`
4. `tests/wallet_migrate_cli.rs`
5. `tests/wallet_pty_cli.rs`

On Windows they are **not skipped tests**. They are targets containing **no tests
at all**, because the file-level gate removes the contents before compilation. That
is why they never appear as failures and never as skips — and why a Windows run
cannot tell you anything about them in either direction. That gap is precisely what
the Linux run is for.

## Why this file exists

The directive required this run's actual exit status to be obtained and preserved
*before* source or harness files changed. The above is that record.
