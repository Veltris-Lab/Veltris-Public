# Independent Test Plan

A plan for an **independent tester** — someone unfamiliar with Veltris — to
install and exercise the software using **only the official documentation**, and
report whether it works. It validates the private-beta build end to end.

> This is a **validation** exercise, not development. Beta VLTR has **no value**.
> Mainnet is not launched. Never reuse a beta wallet or key anywhere of value.

---

## Purpose

Confirm that, with no help from the maintainers, a new user can:

1. Install the software (download + verify + extract).
2. Start a node and **connect to the beta network**.
3. **Synchronize** to the chain tip.
4. **Create a wallet** and **mine**.
5. **Send a transaction** between two wallets and **verify balances**.
6. **Restart** the node and confirm data **persists** (recovery works).

The detailed step list is in [E2E-Validation.md](E2E-Validation.md). Findings feed
[Tester-Feedback.md](Tester-Feedback.md), metrics feed [Beta-Metrics.md](Beta-Metrics.md),
and bugs are classified per [BUG-TRIAGE.md](BUG-TRIAGE.md).

## Requirements

- The **private-beta release package** for `v0.1.37-beta-rc3` (invitation-only):
  the Windows ZIP, `SHA256SUMS.txt`, `manifest.json`, and the included guides.
- The **beta seed addresses** from your invitation / `PRIVATE-BETA-INSTRUCTIONS.md`
  (the beta network is private and not publicly discoverable).
- A checksum tool (`CertUtil` on Windows, or `sha256sum`).
- Only these docs: [New-User-Guide.md](New-User-Guide.md),
  [E2E-Validation.md](E2E-Validation.md), [Troubleshooting.md](Troubleshooting.md),
  [Backup-Recovery.md](Backup-Recovery.md), [Benchmarks.md](Benchmarks.md), and the
  package's `PRIVATE-BETA-INSTRUCTIONS.md`.

No source build is required — the tester uses the shipped binaries.

## Supported OS

- **Windows x86_64** — validated; the private-beta package ships Windows binaries.
- Linux/macOS: build files exist but are **not maintainer-validated**; out of scope
  for this test plan (a tester may build from source but it is not the supported
  path here).

## Minimum hardware

| | Minimum | Comfortable |
|---|---|---|
| CPU | any 64-bit CPU (integer-only PoW) | modern multi-core |
| RAM | a few hundred MB free | 4 GB+ |
| Disk | room for the chain + logs (SSD preferred) | SSD with headroom |
| GPU | none (CPU mining works) | NVIDIA CUDA GPU (optional) |
| Network | outbound to seeds; inbound P2P optional | stable connection |

Details and expected rates: [Benchmarks.md](Benchmarks.md).

## Expected completion time

| Segment | Rough time |
|---|---|
| Download + verify + extract | 5–10 min |
| `veltris doctor` + first `veltris start` | 2–5 min |
| Connect + sync to tip | seconds to a few minutes (chain-size dependent) |
| Mine a first block (CPU, beta params) | seconds to minutes (luck/difficulty) |
| Second wallet + send + confirm | 2–5 min |
| Restart + verify persistence | 2–3 min |
| **Total** | **~30–45 min** of active time |

## Success criteria

The test **passes** if the tester, using only the docs, can:

- [ ] Verify checksums (all match `SHA256SUMS.txt`; `manifest.json` shows
      `v0.1.37-beta-rc3`, `mainnet_launchable: false`).
- [ ] Run `veltris doctor` with no **FAIL** (WARNs are acceptable).
- [ ] Start a node on `--network beta` and reach **`synced ✓`** with **≥1 peer**.
- [ ] See a wallet address created; **never** see a private key printed.
- [ ] Mine at least one block and see the **wallet balance increase**.
- [ ] Create a second wallet, **send coins** to it, and see the amount **confirm**
      in a mined block (sender down, receiver up, by amount + fee).
- [ ] **Restart** the node and confirm height/balance **persist** (no resync from
      zero, no data loss).
- [ ] Confirm `/health` `network`=`beta`, `chain_id`=`veltris-beta`.

Any step that cannot be completed **from the docs alone** is a finding — even if a
maintainer could do it — because the goal is doc-sufficiency.

## Failure reporting

- Classify each issue by severity/type per [BUG-TRIAGE.md](BUG-TRIAGE.md).
- File via `BUG-REPORT-TEMPLATE.md` (in the package) or the **Beta report** GitHub
  issue form. Include: OS, `build_version`+`git_commit` (from `/health` or
  `veltris version`), network, the exact command, and the relevant log lines from
  `veltris-data/logs/node.log`.
- **Never** include a `wallet.json`, private key, seed address list, or IP.
- For a suspected **security** issue, use the private process in
  [../SECURITY.md](../SECURITY.md) — do not open a public issue.
- Capture timing/resource numbers on the way through for
  [Beta-Metrics.md](Beta-Metrics.md), and answer [Tester-Feedback.md](Tester-Feedback.md).
