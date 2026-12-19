# Mining

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

> **Prototype stack only.** Everything on this page drives the legacy `node`
> binary's HTTP mining API (`/mining/template`, `/mining/submit`, `/pool/*`).
> The current node, `veltris-node`, does not serve that API: it mines on the CPU
> with `veltris-node start --mine`, and **no external CPU, GPU, or pool miner
> works with it yet.** See the [README](../README.md#mining).

Overview of mining Veltris (VeltrisHash v1). Detailed guides:

- [Public-Mining-Guide.md](Public-Mining-Guide.md) — canonical CPU/GPU/pool guide.
- [Mining-Testnet.md](Mining-Testnet.md) — testnet mining specifics.
- [GPU-Miner.md](GPU-Miner.md) — CUDA build, verify, benchmark.
- [Pool.md](Pool.md) — run and mine against a pool.

```bash
# in-node mining
node ... --mine-interval 5
# external CPU miner
miner --rpc 127.0.0.1:9800 --threads 4 --poll-interval 1
# GPU miner (CUDA)
gpu-miner --rpc 127.0.0.1:9800
```
Difficulty, rewards, and the supply cap are consensus rules — see [Consensus.md](Consensus.md).
