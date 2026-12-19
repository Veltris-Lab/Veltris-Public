# Genesis Ceremony Template (FUTURE public network)

> **This is a template only.** It does **not** generate a mainnet genesis and
> does **not** announce a launch date. No mainnet exists in this build (the node
> refuses to launch mainnet). Fill in the placeholders only when a public launch
> is separately authorized and reviewed. See
> [Fair-Launch-Policy.md](Fair-Launch-Policy.md).

Purpose: make a future public-network launch reproducible, transparent, and
fair — everyone gets the same binaries, rules, and genesis at the same time,
with **no premine and no privileged key**.

---

## 1. Launch coordinates (placeholders)

| Field | Value |
|---|---|
| UTC launch time | `<YYYY-MM-DDTHH:MM:SSZ>` (announced in advance) |
| Source commit | `<git full SHA>` |
| Release tag | `<vX.Y.Z>` |
| Target network | `<mainnet | public-testnet>` |
| Supported platforms | `<windows-x86_64, …>` |

## 2. Binary checksums (placeholders)

```
<sha256>  node.exe
<sha256>  miner.exe
<sha256>  gpu-miner.exe
<sha256>  pool.exe
<sha256>  wallet_gen.exe
...
```
(Reproduce from the tagged source per [Release-Verification.md](Release-Verification.md).)

## 3. Network identity (placeholders)

| Field | Value |
|---|---|
| Chain ID | `<veltris-…>` |
| Network magic | `<0x________>` |
| Genesis timestamp (UTC epoch) | `<________>` |
| **Genesis hash** | `<________>` (computed from the parameters below; publish before launch) |
| Default P2P / RPC / explorer ports | `<____ / ____ / ____>` |

## 4. Consensus parameters (placeholders)

| Field | Value |
|---|---|
| PoW algorithm | `<sha256 | veltrishash>` |
| VeltrisHash scratchpad bytes | `<________>` (if applicable) |
| VeltrisHash iterations | `<________>` (if applicable) |
| Initial (genesis) difficulty | `<________>` |
| Target block time (s) | `<________>` |
| Difficulty retarget window | `<________>` |
| Max supply (VLTR) | `40000000` |
| Final subsidy height | `940000` (later heights earn no subsidy) |
| Stardust per VLTR | `100000000` |
| Premine | **none** |
| Founder allocation | **none** unless separately + publicly disclosed here before launch |

## 5. Seed nodes (placeholders)

```
<seed-1-host:port>
<seed-2-host:port>
<seed-3-host:port>
```
On distinct hosts/providers; P2P public, RPC/explorer localhost.

## 6. Public announcement (placeholder)

- Channels: `<…>`
- Announcement content: launch UTC time, tag, commit, checksums, chain ID,
  network magic, genesis hash, ports, PoW parameters, seed list, fair-launch
  statement.
- Timing: published **before** the launch time so all miners start together.

## 7. Fair-launch statement (include verbatim)

> The public network launches from a fresh genesis with no premine, no founder
> allocation (unless disclosed above), and no privileged mining key. No prior
> chain — including any private beta — is imported; beta balances do not carry
> over. Everyone receives the same binaries and mining rules at launch.

## 8. Sign-off checklist (placeholders)

- [ ] Source commit tagged and archived
- [ ] Binaries reproduced and checksums match across ≥2 independent builders
- [ ] Genesis parameters reviewed; genesis hash computed and published
- [ ] Genesis block confirmed to contain **no transactions** (no premine)
- [ ] Total supply at height 0 confirmed **zero**
- [ ] Seed nodes deployed, reachable, time-synced (NTP)
- [ ] Cross-network isolation verified (`cargo test --test cross_network`)
- [ ] Full validation battery green ([Testing.md](Testing.md))
- [ ] Fair-launch statement published
- [ ] Launch time announced in advance
- [ ] Two-person sign-off: `<name>` / `<name>`

---

_Do not fill this in for a live launch without an explicit, separately-authorized
decision to launch. This build does not launch mainnet._
