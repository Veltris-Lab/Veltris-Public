# Testing

How to run every test and simulation harness. CI runs the same (see
[../.github/workflows/ci.yml](../.github/workflows/ci.yml)).

## Unit, property & integration tests
```bash
cargo test                 # library + bin unit tests + tests/ integration
```
Includes property tests (`tests/properties.rs`) and the Storage v2
fault-injection suite (`tests/fault_injection.rs`, 18 scenarios).

## Formatting & type check
```bash
cargo fmt --all --check
cargo check --all-targets
```

## Simulation & security harnesses (release binaries)
```bash
cargo build --release

target/release/attack-sim                    # adversarial: expect 0 accepted-invalid, 0 crashes
target/release/fuzz-smoke                     # deterministic fuzz smoke: expect 0 failures
target/release/net-sim --scenario full-suite  # multi-node resilience: expect all [PASS]
target/release/stress --rpc 127.0.0.1:9800 --tx-count 2000   # load generator
target/release/bench                          # micro-benchmarks
```

## Long-running soak (not for CI)
```bash
target/release/soak --ci                      # short profile
# storage v2 certification soak (long): target/release/soak --phase58 --resume
```

## Fuzzing (deep)
See [Fuzzing](Fuzzing.md) for `cargo-fuzz` targets and corpus. The quick smoke
above is CI-friendly; deep fuzzing runs longer.

## GPU / CUDA verification
GitHub-hosted runners have **no GPU**, so CUDA validation is **manual or
self-hosted**:
```bash
gpu-miner --verify-gpu     # backend reproduces VeltrisHash bit-for-bit
gpu-miner --benchmark
```
Document self-hosted GPU results in the PR; do not claim CI validated the GPU.

