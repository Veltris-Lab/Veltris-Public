# Veltris Private Beta — Coordinator & Operator Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

This guide covers running the invitation-only Veltris mining beta on the
isolated **`beta`** network: how testers are invited and verified, what to test,
what to observe, how to handle leaks, how to reset for a fresh public network,
and how to write the final report.

For the **tester-facing quickstart**, see `PRIVATE-BETA-INSTRUCTIONS.md`
(shipped in the beta package). For fairness guarantees, see
`Fair-Launch-Policy.md`.

---

## 1. The beta network

Beta is a full peer of devnet/testnet/mainnet in the code but is **completely
isolated** from them:

| Parameter | Beta value |
|---|---|
| Name / chain id | `beta` / `veltris-beta` |
| Network magic | `0x564C5442` ("VLTB") |
| Genesis timestamp | `1760000000` (distinct genesis hash) |
| P2P / RPC / explorer port | `9633` / `8945` / `8950` |
| PoW | VeltrisHash, 64 KiB scratchpad, 32 iterations |
| Genesis difficulty / block time / retarget | `2` / `30s` / `20 blocks` |
| Data directory | isolated (`beta-data` by convention) |

Isolation is enforced in `src/network.rs`; cross-network load rejection is
proven by `tests/cross_network.rs`. Beta blocks and balances can never load as
public testnet or mainnet data.

> **Beta coins are test-only** and never become mainnet balances. See
> `Fair-Launch-Policy.md`.

---

## 2. Building the beta package

From the repo root, with release binaries already built:

```powershell
cargo build --release
cargo run --release --bin package -- --beta
```

This writes `dist-beta/<version>/windows-x86_64/` containing:

- Windows binaries: `node`, `miner`, `gpu-miner`, `pool`, `faucet`,
  `wallet_gen`, `devnet`, `stress`, `net-sim`, `veltrishash`
- `SHA256SUMS.txt` — checksum for every binary
- `manifest.json` — version, commit, protocol version, **`private_beta: true`**,
  and the **beta** network defaults (incl. genesis hash)
- `beta.example.toml`, `BETA-SEEDS.example.toml`, `PRIVATE-BETA-INSTRUCTIONS.md`,
  `BUG-REPORT-TEMPLATE.md`, and the `docs/` set

The packager **never** copies wallets, private keys, or node data. Verify with
the checksum step in §4.

The coordinator fills in the real private seed endpoints in a local
`BETA-SEEDS.toml` (git-ignored) before distributing — the committed file is only
an example with placeholders.

---

## 3. Invitation process

1. **Invite.** The coordinator selects trusted testers (see §8 for target
   count/mix) and sends each an invitation through a private channel.
2. **Distribute binaries.** Testers receive the `dist-beta` bundle out of band
   (private release link or direct transfer). Binaries are **not** posted
   publicly and the GitHub repository stays **private**.
3. **Share seeds out of band.** Send the private seed list (host:port) and the
   expected `manifest.json` → `networks.beta.genesis_hash` separately from the
   binaries. Testers paste seeds into their `veltris.toml`.
4. **Verify checksums.** Every tester runs the checksum verification (§4) and
   confirms the beta genesis hash before running anything.
5. **Generate own wallet.** Every tester runs `wallet_gen` locally and controls
   their own keys. **No private keys are ever distributed**, and testers must
   never run a wallet file sent by anyone else.
6. **Submit bug reports.** Testers use `BUG-REPORT-TEMPLATE.md` and send reports
   through the private beta channel — never with wallet files or keys attached.

### Handling compromised invites or leaked binaries

- **Leaked binaries.** Beta binaries contain **no secrets and no privileged
  keys** (see `Fair-Launch-Policy.md`), so a leak does not endanger mainnet
  fairness. The response is to (a) note the leak, (b) rotate the private seed
  endpoints so the leaked config can no longer connect, and (c) if needed, roll
  the beta genesis for a fresh beta (see §7 — a beta reset, not a mainnet
  launch).
- **Compromised invite / tester.** Remove the tester from the private channel
  and rotate seeds (below). Beta coins have no value, so there is nothing to
  claw back.

### Access rotation

Because seeds are shared out of band, access is controlled by the seed
endpoints. To rotate:

1. Stand up new seed nodes on new host:port endpoints (beta P2P default 9633).
2. Distribute the new `BETA-SEEDS.toml` to current testers only.
3. Retire the old seed endpoints. Nodes with the old list can no longer find
   peers. (Optionally combine with a full beta reset in §7 for a clean slate.)

---

## 4. Verifying a download (tester step)

```powershell
cd <beta-package-folder>
Get-Content SHA256SUMS.txt | ForEach-Object {
  $p = $_ -split '\s+'
  if ($p.Count -ge 2) {
    $have = (Get-FileHash $p[1] -Algorithm SHA256).Hash.ToLower()
    if ($have -ne $p[0].ToLower()) { Write-Host "MISMATCH $($p[1])" } else { Write-Host "ok $($p[1])" }
  }
}
```

Then confirm `manifest.json` shows `"private_beta": true`,
`networks.beta.chain_id = "veltris-beta"`, and the beta `genesis_hash` matches
the value from the invitation. On any mismatch, **stop** and report.

---

## 5. Beta mining exercises

Work through these during the beta and record results in the final report (§9):

- [ ] **Solo CPU mining** — `miner --rpc 127.0.0.1:8945 --threads N`
- [ ] **Solo GPU mining** — `gpu-miner --rpc 127.0.0.1:8945` (NVIDIA + CUDA)
- [ ] **Private mining pool** — operator runs `pool --rpc <node> --port <p>`;
  miners point at it (`miner --rpc <pool>` / `gpu-miner --pool <pool>`)
- [ ] **Wallet-to-wallet transfers** — `tx <addr> <amount> <fee>` from the node
  console; confirm balances update on both sides
- [ ] **Mempool propagation** — submit a tx on one node, confirm it appears in
  another node's mempool before it is mined
- [ ] **Node restarts** — stop and restart nodes; confirm they resume from disk
  with the same tip
- [ ] **Chain sync** — bring a fresh node online against a populated seed;
  confirm it syncs to the tip
- [ ] **Reorgs** — create a competing branch (e.g. two miners partitioned then
  rejoined); confirm the heavier chain wins and balances reconcile
- [ ] **Seed outages** — take a seed offline; confirm nodes keep running and
  recover when it returns
- [ ] **Corrupted indexes** — delete/`index.json` (v1) or `blocks.idx` (v2) on a
  stopped node; confirm it rebuilds from the block data on restart
- [ ] **Storage v2 migration and recovery** — `node migrate-storage --data <dir>`
  (dry-run then apply); restart on `--storage-format v2`; confirm recovery after
  a simulated crash (see `docs/Storage-v2.md`)
- [ ] **Miners joining and leaving** — churn CPU/GPU miners; confirm difficulty
  retargets and the network stays live

A single machine can rehearse most of these locally with the `devnet` launcher
or `net-sim`; the beta validates them with **real external hardware and
operators** across the internet.

---

## 6. Beta observability

Collect **only non-sensitive operational metrics.** Each node exposes a
Prometheus `/metrics` endpoint (see `docs/Metrics-Reference.md`) and RPC status.

**Collect:**

- node count, miner count
- hashrate estimate (network and per-miner, from RPC/`/metrics`)
- blocks mined; orphan / reorg rate
- transaction count
- sync failures
- crash reports (stack/log excerpts, no secrets)
- GPU types **where voluntarily reported**

**Never collect:**

- private keys or wallet seed material
- wallet files
- precise personal identity
- anything a tester did not volunteer

Aggregation is by opt-in reporting through the private channel plus the metrics
each operator chooses to share. Do not centralize wallet data.

---

## 7. Beta reset tooling (safe operator procedure)

Use this to end a beta cleanly and prepare for a fresh public network. **This
procedure never generates a public mainnet genesis** — mainnet genesis is
created only at the separately-announced launch.

`deploy/beta-reset.ps1` automates the archive + verification steps below.

1. **Stop the beta network.** Stop all beta `node`, `miner`, `gpu-miner`,
   `pool`, and `faucet` processes on every operator's machine.
2. **Archive beta chain data.** Move each `beta-data/` directory into a
   timestamped `beta-archive/<date>/` folder. This preserves the chain for
   analysis without leaving it live.
3. **Preserve reports and logs — without wallet secrets.** Copy logs, crash
   reports, and metrics snapshots into the archive. **Do not** copy any
   `*wallet*.json`, `*.key`, or seed material. The reset script explicitly
   excludes these patterns.
4. **Create a fresh public-network genesis _(when launch is authorized)_.** The
   public network launches from a brand-new genesis. This step is **not** run
   during the beta or by this tooling — it happens at the announced launch with
   its own reviewed parameters. Until then, no mainnet genesis exists (the node
   still refuses to launch mainnet).
5. **Prove beta balances are not imported.** The public network starts from an
   empty, no-premine genesis (`Fair-Launch-Policy.md`); there is no code path
   that reads beta balances into another network. Confirm by inspecting the
   fresh network's genesis (no transactions) and total supply (zero at height 0).
6. **Verify cross-network rejection.** Run
   `cargo test --test cross_network` — it proves beta data cannot load as
   devnet/testnet/mainnet and that every network pair has a distinct genesis.
   The reset script runs this as its final gate.

---

## 8. Recommended beta shape

- **Duration:** 3–14 days.
- **Testers:** 5–20 trusted participants.
- **Hardware mix:** multiple GPU models and multiple CPU types.
- **At least one independent pool operator** (not the coordinator) running a
  `pool` others mine against.

---

## 9. Final beta report template

Fill this in at the end of the beta (omit personal info and wallet addresses
unless the participant consents):

```
# Veltris Private Beta Report — <dates>

## Participation
- Testers invited / active:
- Nodes observed (peak / typical):
- Miners observed (CPU / GPU / pool):
- Independent pool operators:
- Hardware mix (GPU models, CPU types):

## Results
- Blocks mined:
- Transfers completed:
- Peak network hashrate estimate:
- Orphan / reorg rate:

## Stability
- Crashes (count + summaries):
- Consensus failures (any divergence / stuck tips):
- Storage failures (v1 and v2; corruption/recovery outcomes):
- Sync failures:

## Findings
- Security findings:
- Hardware compatibility findings (GPU/driver/CUDA):
- Usability findings:

## Fixes required before public release
- [ ] ...

## Go / No-Go for public testnet → mainnet track
- Recommendation:
```

Do not publish personal information or wallet addresses without consent.
