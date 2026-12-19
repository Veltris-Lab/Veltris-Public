# End-to-End Validation Checklist

Every step an independent tester follows to validate the private-beta build, from
download to exit. Follow in order; tick each box. Pair with
[Independent-Test-Plan.md](Independent-Test-Plan.md), record numbers in
[Beta-Metrics.md](Beta-Metrics.md), and classify any problem via
[BUG-TRIAGE.md](BUG-TRIAGE.md).

> **Beta network, no value.** Commands assume the `veltris` launcher and the beta
> network (default ports **P2P 9633 / RPC 8945 / Explorer 8950**). Windows
> PowerShell is shown; on Linux use `sha256sum` and drop `.exe`.

The flow:

```
Download → Verify checksums → Extract → Doctor → Generate wallet → Connect →
Sync → Mine → Second wallet → Send coins → Verify balances → Restart →
Verify persistence → Exit
```

---

## 1. Download

- [ ] Obtain the private-beta package for **`v0.1.37-beta-rc3`** from your
      invitation: the ZIP, `SHA256SUMS.txt`, `manifest.json`, and guides.
- [ ] Do not redistribute the package, seeds, or invitation.

## 2. Verify checksums

```powershell
CertUtil -hashfile veltris-v0.1.37-beta-rc3-windows-x86_64.zip SHA256
# compare against the .zip.sha256 sidecar, then after extracting:
Get-Content SHA256SUMS.txt        # one line per binary
```
- [ ] The ZIP hash matches its `.sha256` sidecar.
- [ ] `manifest.json` shows `version: v0.1.37-beta-rc3`, `launcher_included: true`,
      `shipped_binary_count: 11`, `mainnet_launchable: false`.
- [ ] **Stop if any checksum fails** — do not run unverified binaries.

## 3. Extract the package

- [ ] Unzip to a working folder (e.g. `C:\veltris-beta\`).
- [ ] Confirm the binaries are present, including **`veltris.exe`** and `node.exe`.
- [ ] After extracting, verify each binary against `SHA256SUMS.txt`.

## 4. Run doctor

```powershell
.\veltris.exe doctor
```
- [ ] Output shows **PASS / WARN / FAIL** for config, ports, GPU, wallet, storage,
      network, permissions, disk, and clock.
- [ ] **No FAIL.** WARNs (e.g. "no CUDA GPU") are acceptable. Fix any FAIL before
      continuing (see [Troubleshooting.md](Troubleshooting.md#veltris-doctor-warnings)).

## 5. Generate a wallet (first start)

```powershell
.\veltris.exe start --network beta --home beta-data
```
On the first run this creates the home folder, writes `beta-data\veltris.toml`,
creates `beta-data\wallet.json`, and prints your **address**.

- [ ] A wallet address is shown.
- [ ] **Your private key is never printed** — only the address. (If you see a key,
      that's a Critical bug — report privately.)
- [ ] **Back up `beta-data\wallet.json`** now, privately ([Backup-Recovery.md](Backup-Recovery.md)).

> If `veltris start --network beta` doesn't already know the beta seeds, add the
> seed addresses from `PRIVATE-BETA-INSTRUCTIONS.md` to `beta-data\veltris.toml`
> under `seeds = [ ... ]` and start again.

## 6. Connect

- [ ] The status screen shows **Peers ≥ 1** within a minute or two.
- [ ] Check seed contact if needed: `curl http://127.0.0.1:8945/bootstrap`
      (`seeds_attempted` vs `seeds_reachable`).
- [ ] Confirm the network:
      `curl http://127.0.0.1:8945/health` → `network: beta`, `chain_id: veltris-beta`.

## 7. Sync

- [ ] The status screen **Sync** goes from `syncing…` to **`synced ✓`**.
- [ ] `Height` matches a peer's (compare `/health.height` with another tester, or
      the beta explorer if available). Record the sync time for
      [Beta-Metrics.md](Beta-Metrics.md).

## 8. Mine

```powershell
# stop the node (Ctrl+C), then start it mining:
.\veltris.exe start --network beta --home beta-data --mine cpu
```
- [ ] Status shows **Mining cpu** and a nonzero **Hashrate**.
- [ ] After one or more blocks, the **Wallet balance increases** by the block
      reward. Record time-to-first-block.

## 9. Create a second wallet

```powershell
.\wallet_gen.exe --out wallet2.json      # a new, separate wallet + address
```
- [ ] `wallet2.json` is created and its **address** is shown.
- [ ] Note the address — you'll send to it next. (Back it up too if you keep it.)

## 10. Send coins

With the mining node running (it holds your funded wallet), open its console or
use RPC to send to wallet2's address. From the node console (`node.exe` interactive
`tx` command) or the wallet send API:

```powershell
# Example via RPC (amounts in VLTR, decimals allowed):
curl -X POST http://127.0.0.1:8945/wallet/send `
  -H "Content-Type: application/json" `
  -d '{"to":"<WALLET2_ADDRESS>","amount_vltr":"1.0","fee_vltr":"0.001"}'
```
- [ ] The send is accepted (a txid is returned); the tx appears in **Mempool**.
- [ ] It **confirms** in the next mined block (Mempool returns to 0).

## 11. Verify balances

- [ ] **Sender** balance dropped by `amount + fee`.
- [ ] **Receiver** (wallet2) balance rose by `amount`:
      `curl http://127.0.0.1:8945/balance/<WALLET2_ADDRESS>`.
- [ ] Totals reconcile (no coins created or destroyed beyond the block reward + fee
      accounting). Record transaction-confirmation time.

## 12. Restart

- [ ] Stop the node cleanly (**Ctrl+C**) — it prints a clean shutdown, no crash.
- [ ] Start it again: `.\veltris.exe start --network beta --home beta-data`.
- [ ] Record restart time (stop → `synced ✓`).

## 13. Verify persistence (recovery)

- [ ] After restart, **Height** resumes from the last saved block (no resync from
      zero) and **balances are unchanged**.
- [ ] Recovery check: stop the node, start again — index/metadata rebuild silently
      if needed; no data loss. (For a deliberate crash test, kill the process and
      restart — the store is crash-safe.)
- [ ] Optional: restore `wallet.json` from your backup on a second copy and confirm
      the same balance appears once synced.

## 14. Exit

- [ ] Stop the node (Ctrl+C). Confirm the process exits cleanly and no leftover
      processes remain.
- [ ] The home folder (`beta-data\`) still contains your wallet, config, chain data,
      and `logs\node.log`.

---

## Result

- [ ] **PASS** — every box above completed **from the docs alone**.
- [ ] **PASS with notes** — completed, but some steps needed guessing/extra info
      (list them — each is a documentation finding).
- [ ] **FAIL** — a step could not be completed. Classify it via
      [BUG-TRIAGE.md](BUG-TRIAGE.md) and file a report (never include keys).

Fill in [Tester-Feedback.md](Tester-Feedback.md) and hand your
[Beta-Metrics.md](Beta-Metrics.md) numbers back to the coordinator.
