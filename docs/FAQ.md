# FAQ

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

**Is Veltris live? Does VLTR have value?**
No. Veltris is an **experimental public testnet**. Testnet VLTR has **no monetary
value**, and **mainnet is not launched** (no announced date).

**Has it been audited?**
No independent external security audit has occurred. Do not represent it as audited.

**What proof-of-work does it use?**
Devnet and beta run **VeltrisHash v1** (memory-hard). Testnet runs the legacy
**SHA-256** hash. Mainnet (not launched) uses **VeltrisHash** with a 16 MiB
scratchpad and 2^19 iterations — decided (G-01) and frozen in the mainnet
consensus definition. Check a live node: `GET /health.pow_algorithm`.

**What are the units?**
1 VLTR = 100,000,000 Stardust. Max supply 40,000,000 VLTR, no premine. The block
subsidy ends after height 940,000; later blocks earn transaction fees only.

**Which platforms are supported?**
This FAQ describes the prototype stack (`node`, `miner`, `veltris` launcher).
The current node, `veltris-node`, is validated on Windows 11 and Debian 13 — see
the [README](../README.md#current-status). The prototype's Docker files have not
been validated. CUDA GPU mining needs an NVIDIA GPU + toolkit, and works only
with the prototype `node`.

**Is Storage v2 the default?**
Yes - **Storage v2 is now the default** for the prototype `node`. Existing v1
data directories must be migrated or opened explicitly with
`--storage-format v1`. Its 72-hour certification soak passed on 2026-09-22
([report](release/Storage-v2-72h-Certification-2026-09-22.md)). See
[Storage-v2](Storage-v2.md).

**Can I expose the RPC to the internet?**
Not directly — it is unauthenticated and local-bound, and `POST /wallet/send`
spends the node wallet. Put a TLS reverse proxy in front of read-only endpoints
only. See [Security-Model](Security-Model.md).

**My node has no peers / won't sync.**
Check `GET /bootstrap` for seed contact results and your firewall/seed addresses.
See [Troubleshooting](Troubleshooting.md).

**How do I verify a download?**
Compare each binary's SHA-256 to `SHA256SUMS.txt` — see
[Release-Verification](Release-Verification.md).

**How do I contribute?**
See [../CONTRIBUTING.md](../CONTRIBUTING.md) and [Getting-Started](Getting-Started.md).
