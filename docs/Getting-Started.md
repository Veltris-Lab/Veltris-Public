# Getting Started (Contributors)

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

A new contributor should be able to go from zero to a running local network by
following this page top to bottom. Commands are marked **[bash]** (Linux/macOS)
or **[PowerShell]** (Windows). On Windows, binaries end in `.exe`.

## 1. Clone the repository

```bash
git clone https://github.com/Veltris-Lab/Veltris-Public.git veltris
cd veltris
```

## 2. Install prerequisites

- **Rust** (stable, edition 2024): install via <https://rustup.rs>.
- **Optional CUDA toolkit** (`nvcc`) for GPU mining. Without it, `gpu-miner`
  builds a CPU fallback and everything else is unaffected.
- Platform build notes: [Build-Windows.md](Build-Windows.md) ·
  [Build-Linux.md](Build-Linux.md).

Verify Rust:
```bash
rustc --version && cargo --version
```

## 3. Build a release binary

**[bash]**
```bash
cargo build --release            # or: VELTRIS_DISABLE_CUDA=1 cargo build --release
```
**[PowerShell]**
```powershell
$env:VELTRIS_DISABLE_CUDA = "1"   # skip CUDA if you don't have it
cargo build --release
```
Binaries land in `target/release/`.

## 4. Run the test suite

```bash
cargo test
```

## 5. Launch a local devnet

The `devnet` binary spins up a local multi-node network on your machine:
```bash
target/release/devnet
```
```powershell
target\release\devnet.exe
```

## 6. Generate wallets

```bash
target/release/wallet_gen --out wallet-a.json
target/release/wallet_gen --out wallet-b.json
```
> Back up wallet files; they hold private keys. Never commit them (they are
> gitignored).

## 7. Mine a block

Start a mining node, or attach a CPU miner to a running node:
```bash
# in-node mining (devnet)
target/release/node --network devnet --data ./data --wallet ./wallet-a.json \
  --port 9700 --rpc-port 9800 --explorer-port 9801 --mine-interval 2
# ...or an external CPU miner against a running node:
target/release/miner --rpc 127.0.0.1:9800 --threads 4 --poll-interval 1
```
Watch height climb:
```bash
target/release/node status --rpc 127.0.0.1:9800
curl -s http://127.0.0.1:9800/blocks/recent?limit=5
```

## 8. Run the explorer

Open the explorer served by your node:
```
http://127.0.0.1:9801
```
Machine-readable dashboard data: `GET /network`, `/blocks/recent`, `/history/*`,
`/mempool/stats`, `/hashrate`, `/metrics`.

## 9. Run the load generator (stress)

```bash
target/release/stress --rpc 127.0.0.1:9800 --tx-count 2000 --wallet-count 60 --concurrency 8
```

## 10. Run the adversarial harness (attack-sim)

```bash
target/release/attack-sim              # or: --scenario all
```
Expect `ACCEPTED-INVALID: 0` and `crashes: 0`.

## 11. Run the fuzz smoke

```bash
target/release/fuzz-smoke              # deterministic smoke over all 23 targets
target/release/fuzz-smoke --target m20 # only the 14 targets M-20 names
```
Expect `failures: 0`.

## 12. Run the network simulation (net-sim)

```bash
target/release/net-sim --scenario full-suite
```
Expect all scenarios `[PASS]` and `RESULT: PASS`.

## 13. Verify the CUDA GPU backend (when available)

Only on a machine with an NVIDIA GPU + CUDA toolkit:
```bash
target/release/gpu-miner --verify-gpu     # must reproduce VeltrisHash bit-for-bit
target/release/gpu-miner --benchmark
```
On CI without a GPU this is skipped — see [Testing.md](Testing.md).

---

Next: [Architecture.md](Architecture.md) · [Testing.md](Testing.md) ·
[../CONTRIBUTING.md](../CONTRIBUTING.md).
