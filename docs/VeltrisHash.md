# VeltrisHash (Proof of Work)

VeltrisHash v1 is Veltris's memory-hard, integer-only proof-of-work. A Blake3-XOF
seeds an 8/16/32 MiB scratchpad; a dependency-chained read-modify-write loop mixes
it with a software AES round and integer ALU operations; Blake3 finalizes a
32-byte digest. It is integer-only (no floating point) and deterministic across
CPU and CUDA GPU backends.

- **Authoritative specification:** [VeltrisHash-v1.md](VeltrisHash-v1.md)
- **Verify the GPU backend is bit-exact:** `gpu-miner --verify-gpu`
- **Reference tool:** `veltrishash --test-vectors | --benchmark | --verify`

VeltrisHash outputs are consensus-critical and frozen — see [Consensus](Consensus.md)
and [../GOVERNANCE.md](../GOVERNANCE.md).
