# Private Beta — Coordinator Guide

> **Legacy — not the public mining release.** This page belongs to the earlier prototype stack or the
> closed private beta (`node`, `miner`, `pool`, `gpu-miner`, `wallet_gen`,
> the `devnet`, `beta` and SHA-256 `testnet` networks). Its instructions do
> not run or mine on the Veltris public testnet. To mine VLTR, follow
> [Mine VLTR](testnet/Mine-VLTR.md).

For the person running the invitation-only Veltris beta: standing up seeds,
inviting 5–20 trusted testers, monitoring the network, handling incidents, and
resetting cleanly. Pairs with [Private-Beta.md](Private-Beta.md) (overview),
[Beta-Seed-Deployment.md](Beta-Seed-Deployment.md),
[Private-Beta-Security.md](Private-Beta-Security.md), and
[Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md).

---

## 1. Prerequisites

- Three beta seed nodes deployed and reachable
  ([Beta-Seed-Deployment.md](Beta-Seed-Deployment.md)).
- A private distribution channel (for binaries, seed list, bug reports).
- The beta package built with `cargo run --release --bin package -- --beta`
  and its `SHA256SUMS.txt` recorded.
- GitHub repository kept **private** for the whole beta.

## 2. Invitation workflow (5–20 testers)

1. **Select** trusted testers with a mix of hardware (multiple GPU models,
   multiple CPUs) and at least one independent pool operator.
2. **Assign an invitation label** per tester (e.g. `beta-tester-07`) — a
   coordination handle only. It grants **no** consensus privilege, **no**
   special key, and **no** mining advantage; it is purely for tracking who has
   the current seed list and which version they run.
3. **Distribute binaries** out of band (private link / direct transfer). Never
   post them publicly.
4. **Distribute the seed list and expected genesis hash** separately from the
   binaries (see [Private-Beta-Security.md](Private-Beta-Security.md)).
5. **Collect acknowledgment** that beta coins are test-only and will not become
   mainnet balances (template in §7).
6. **Onboard** each tester with [Private-Beta-Tester-Guide.md](Private-Beta-Tester-Guide.md).

No shared wallet keys are ever distributed — every tester and every seed
generates its own wallet locally.

## 3. Monitoring

Use the coordinator monitor across your seeds (open SSH tunnels first, since RPC
is localhost-bound):

```powershell
pwsh deploy/beta-coordinator.ps1 -Rpcs "127.0.0.1:8945,127.0.0.1:8955,127.0.0.1:8965"
```

It reports reachable nodes, beta height, chain work, peers, mempool, recent
block rate, estimated hashrate, readiness, and **version** + **storage-format**
distribution — all non-sensitive. It prints no wallet data and no raw IPs. Add
`-Json` for machine-readable output to log aggregate history. What may and may
not be collected: [Beta-Telemetry-Privacy.md](Beta-Telemetry-Privacy.md).

## 4. Running the exercises

Drive the structured schedule in [Beta-Exercise-Plan.md](Beta-Exercise-Plan.md)
(install → mining → transfers → mempool → outages → storage v2 → partitions →
upgrade → reset). Track findings against
[Beta-Triage-Policy.md](Beta-Triage-Policy.md) and the beta issue templates.

## 5. Incident response

- **Leaked package or seed list:** binaries carry no secrets and no privileged
  keys, so a leak does not threaten mainnet fairness. Response: rotate the seed
  endpoints (below) and, if warranted, roll a fresh beta genesis via a full
  reset (§6). See [Private-Beta-Security.md](Private-Beta-Security.md).
- **Misbehaving peer:** the node's peer-scoring bans abusive peers
  automatically; confirm via `node status` (`banned` count).
- **Seed down:** the service restarts it; the mesh keeps running on the other
  seeds regardless.

## 6. Version upgrades

1. Build and checksum the new beta package.
2. Announce the new `version`+`git_commit` and its checksums to testers via the
   private channel.
3. Testers verify checksums, stop cleanly, replace binaries, restart. The
   coordinator monitor's **version distribution** shows rollout progress.
4. If the upgrade changes the beta genesis or network identity, treat it as a
   **beta reset** (§6 of [Private-Beta.md](Private-Beta.md)) — data dirs must be
   recreated.

## 7. Access control & revocation (operational only)

Access is controlled by **out-of-band seed distribution**, not by any protocol
key. There is no consensus backdoor and nothing to revoke in-protocol.

- **Revoke a tester:** remove them from the private channel and **rotate seed
  endpoints** (stand up seeds on new host:port, distribute the new list to
  remaining testers, retire the old endpoints). The revoked tester's node can no
  longer find peers. Beta coins have no value, so nothing is clawed back.
- **Rotate for hygiene:** same procedure on a schedule if desired.

### Tester acknowledgment template

```
I understand that Veltris beta coins are TEST-ONLY, exist only on the private
beta network, and will NOT become public-testnet or mainnet balances. I control
my own wallet and will not share my private key. Invitation label: <label>.
```

## 8. Beta reset

End the beta and prepare for a fresh public network with `deploy/beta-reset.ps1`
(archives chain data, preserves logs without secrets, verifies cross-network
rejection). It does **not** generate a mainnet genesis. See
[Private-Beta.md](Private-Beta.md) §7 and
[Genesis-Ceremony-Template.md](Genesis-Ceremony-Template.md) (a future-launch
template only).
