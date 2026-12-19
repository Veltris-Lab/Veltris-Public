# Veltris — Tester FAQ

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

Quick answers for private-beta testers. For the full walkthrough see
[Private-Beta-Tester-Guide.md](Private-Beta-Tester-Guide.md) and the tester
checklist in ../PRIVATE-BETA-READINESS.md (a private development record, not part of the public source).

> Reminder: this is a **private, invite-only beta** on an **isolated** network.
> Beta coins have **no value**. Never share your `beta-wallet.json` or private key.

---

### How do I mine?

CPU: run the external miner against your local node's RPC.

```
.\node.exe --config veltris.toml            # connected to the beta network
.\miner.exe --rpc 127.0.0.1:8945 --threads <N>
```

Your node serves the mining template; the miner grinds VeltrisHash and submits
blocks. Confirm accepted blocks and check your balance via
`GET /balance/<address>`. (Seeds do **not** auto-mine — that is expected.)

### How do I use my GPU?

NVIDIA/CUDA only. First prove correctness, then mine:

```
.\gpu-miner.exe --verify-gpu          # MUST print "CUDA GPU ..." and "all vectors match"
.\gpu-miner.exe --rpc 127.0.0.1:8945
```

If you have no CUDA GPU, `gpu-miner` falls back to CPU — note that on the
GPU-Validation-Form and just use `miner.exe`. Please submit the form either way
so we can track GPU compatibility.

### How do I join a pool?

Point a miner at a running pool instead of the node:

```
.\pool.exe --rpc 127.0.0.1:8945 --port <p>   # run by you or the coordinator
.\miner.exe --pool 127.0.0.1:<p>             # or: gpu-miner.exe --pool 127.0.0.1:<p>
```

The pool accepts shares at a lower difficulty than the network and forwards
network-valid blocks to the node. Check `GET /pool/stats`.

### Where are wallets stored?

In the file named by your config's `wallet_path` (default `beta-wallet.json`),
in the folder you run from. It holds your private key — **back it up privately
and never share it or commit it**. Generate one with `.\wallet_gen.exe`.

### How do I report bugs?

Use `BUG-REPORT-TEMPLATE.md` or the **Beta report** GitHub issue form. Include
your OS/GPU, the build commit, exact steps, and the relevant logs (logs are
auto-redacted of secrets). **Never** attach your wallet file, private key, or
IP address. Severity and response times: [BUG-TRIAGE.md](BUG-TRIAGE.md).

### How do I recover a node?

Just start it again pointing at the **same** `--data` directory:

```
.\node.exe --config veltris.toml
```

It reloads the chain, rejoins peers, and reports `GET /ready` = 200 when synced.
No special recovery step is needed — recovery is automatic on startup.

### What happens if my node crashes?

Nothing is lost. The chain store is crash-safe: v1 revalidates the chain on
load, and v2 does a clean append-log resume. On restart the node returns to its
last committed height. **For a crash bug, please copy the data dir + logs
*before* restarting** and file a report so we can diagnose it.

### Can beta coins be used later?

**No.** Beta coins are test-only and have no value. The beta network is isolated
and its data is discarded. Per the [Fair-Launch-Policy](Fair-Launch-Policy.md),
**mainnet launches from a fresh genesis with no premine** — there is no
conversion, airdrop, or redemption of beta (or testnet) coins. Do not treat beta
balances as an asset.

### Why is this private?

To validate the software with a small, trusted group before any public exposure.
A private beta lets us find and fix consensus/stability issues, keep the network
controlled and resettable, and avoid unvetted early software being run widely
while there are **no value or security guarantees yet**. It is invite-only by
design; please don't redistribute the binaries or seed list.
