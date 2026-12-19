# Veltris Public Mining Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Veltris uses **VeltrisHash v1**, a memory-hard, integer-only proof-of-work
(8/16/32 MiB scratchpad). Blocks commit a Merkle root of their transactions.
This guide covers CPU, GPU, and pool mining against a testnet node.

## Prerequisites

A running, synced node you can reach on its RPC port (see
[Public-Testnet-Operator-Guide.md](Public-Testnet-Operator-Guide.md)). Mining
pays the coinbase to the node's wallet (in-node mining) or to the miner's target.

## Option A — In-node mining

```bash
node --network testnet --data ./data --wallet ./wallet.json \
     --rpc-port 9800 --mine-interval 5
```
The node mines a block roughly every `--mine-interval` seconds (subject to
difficulty) and pays itself the coinbase.

## Option B — External CPU miner

```bash
miner --rpc 127.0.0.1:9800 --threads 4 --poll-interval 1
```
- `--threads` worker threads.
- `--poll-interval` seconds between template refreshes.

The miner fetches `GET /mining/template`, grinds nonces, and submits via
`POST /mining/submit`.

## Option C — GPU miner (CUDA)

```bash
gpu-miner --rpc 127.0.0.1:9800
gpu-miner --verify-gpu          # verify the backend reproduces VeltrisHash bit-for-bit
gpu-miner --benchmark           # hashrate benchmark
```
- The GPU miner CPU-re-verifies every candidate before submitting, so it never
  submits a wrong digest.
- The template poll is rate-limited (≤1 request/second) so a fast GPU does not
  flood the node with connections; a newly mined network block is still adopted
  within one second.
- Optional: `--device <i>`, `--batch-size <n>`, `--contexts <n>`,
  `--pool <host:port>` to mine against a pool.

## Option D — Pool

Run a pool that hands out lower-difficulty share templates and forwards
network-valid shares to the node:
```bash
pool --rpc 127.0.0.1:9800 --port 8600 --share-difficulty 4
```
Miners point at the pool:
```bash
gpu-miner --pool 127.0.0.1:8600
```
Pool endpoints: `GET /pool/template`, `POST /pool/submit_share`,
`GET /pool/stats`.

## Verifying correctness

Every miner path validates against the node's consensus rules; invalid or stale
submissions are rejected with a clear reason from `POST /mining/submit`. The
GPU backend is proven bit-exact against frozen VeltrisHash vectors via
`gpu-miner --verify-gpu`.

## Difficulty & rewards (unchanged, consensus)

- Difficulty retargets on the network's schedule (see `GET /health` fields
  `genesis_difficulty`, `target_block_time_secs`, `difficulty_window`).
- Block reward starts at 100 VLTR and halves every 210,000 blocks. The last
  subsidy is at height 940,000 (6.25 VLTR); later blocks earn transaction fees
  only. Issuance never exceeds the 40,000,000 VLTR cap. Query current state at
  `GET /supply` and `GET /network`.

## Estimating hashrate

`GET /hashrate?window=<secs>` returns an estimated network hashrate;
`GET /network` includes `estimated_hashrate_hps`.
