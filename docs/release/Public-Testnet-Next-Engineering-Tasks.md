# Public testnet — next engineering tasks (seed deployment, M-23 DNS seeds)

**Status: plan, 2026-10-14.** Nothing here changes network identity, publishes a
seed address or lifts the launch lock. Items marked **protected** wait for the
owner's explicit approval.

State of the tree: the approved configuration patch (16 MiB / 2^19 PoW, ports
29444 / 29445 / 29446) is applied, uncommitted; seeds and genesis are unset and
`profile.rs` refuses `veltris-public-testnet-1` unconditionally.

## A. Seed deployment

| # | Task | Needs | Output |
|---|---|---|---|
| A1 | **Commit the working tree** in reviewed commits (formatting, CUDA/GPU, readiness fixes, config patch, release tooling, docs). Include `.gitattributes` and `git add --chmod=+x scripts/package-testnet.sh`. | owner approval to commit | CI green on Linux and Windows |
| A2 | **Linux bundle from CI**: run `testnet-release.yml` on the committed tree; download the Linux artifact; check `SHA256SUMS.txt`. Linux bundles must come from the CI runner (none can be built here). | A1 | reviewed `veltris-testnet-linux-x86_64.tar.gz` |
| A3 | **First-host validation** on seed host 1 ([Seed-Host-Checklist.md](Seed-Host-Checklist.md) §3, checks 1–5): `install-node.sh --network/--config`, `firewall-node.sh --network` preview/apply/audit, the systemd unit, `verify-deployment.sh`. Expected behaviour while locked: `init`/`start` refuse the network with the launch-lock message — the installer must report that cleanly, not leave a half-initialised directory. | a seed host (owner) | a pass/fail log per check; fixes made here before hosts 2–3 |
| A4 | **Installer behaviour under the lock.** Decide whether the installer should stage files and stop with a clear "network not yet launched" message, or refuse up front. Today it is untested on Linux either way. Add a dry-run test (`bash -n` + a container run in CI) so A3 is not the first execution. | — | script change + CI step |
| A5 | **Hosts 2 and 3**: repeat A3 with `seed-2.toml` / `seed-3.toml`, with `peers` set to the real addresses of the other two. | A3 | checks 1–5 pass on all three |
| A6 | **Launch commit** — **protected**: genesis timestamp/nonce/hash from the ceremony, the three seed IPv4s in `public_testnet.rs`, removal of the unconditional refusal in `profile.rs::unavailable_reason`, lock tests inverted (`public_testnet_is_registered_but_cannot_initialize` and siblings become "initialises with the published values"), seed TOMLs updated, L5 lowercase-hex fix if approved. | ceremony, A5, owner approval | one reviewed commit; second builder reproduces the release |
| A7 | **Post-launch checks 6–8** (mesh, 24 h at tip, reboot) on the real genesis. | A6 | seeds listed |

Gaps found earlier that affect seeds and are worth closing before A6:

- **No explicit wrong-network handshake.** A node pointed at the wrong network's
  port fails later and less clearly than it should. Add a network-id check to
  the first frame and a test for it (non-consensus, protocol-level).
- **The legacy soak harness ignores unreachable nodes**; fix before relying on
  it for the 24 h seed soak.
- **Faucet is hard-wired to the private testnet**; decide whether the public
  testnet gets one.

## B. M-23 — DNS-seed compatibility

M-23 requires "DNS seeds live". The node accepts **IP addresses only**, by design:
`NodeConfig::check_addresses` (`src/econ_node/config.rs`) validates by parse so
configuration can be checked offline, and `Node::peers_for`
(`src/econ_node/mod.rs`) parses each entry as a `SocketAddr`. Three options:

| Option | Change | Keeps offline config validation | Risk |
|---|---|---|---|
| **B-1 (recommended)** Separate `dns_seeds` | A new profile field `dns_seeds: Option<&[&str]>` (hostnames, no port). At `start`, each is resolved once with a bounded timeout (resolver on a worker thread, e.g. 5 s), the addresses are merged after the compiled IP seeds and before `peers`, deduplicated and capped (e.g. 16 per name). Failure to resolve is a warning, never an error. `node.toml` stays IP-only. | yes | small: resolution is additive; IP seeds remain the fallback; no protocol change |
| B-2 Hostnames anywhere | Allow hostnames in `seeds`/`peers` | no — `check` would need DNS | larger: every config path changes; policy reversal |
| B-3 Amend M-23 | Replace "DNS seeds" with "≥3 IP seeds, rotated by release" | n/a | no code; weaker operational story; needs the owner's decision |

**Recommended sequence for B-1** (non-consensus, can be done before launch, ships
with `dns_seeds: None` for every network so behaviour is unchanged):

1. `NetworkProfile::dns_seeds` field, `None` everywhere; profile-validation test
   that names are syntactically valid hostnames (no ports, no IP literals).
2. `resolve_dns_seeds(names, port, timeout)` behind a small trait so tests use a
   fake resolver: success, timeout, NXDOMAIN, duplicate with an IP seed, IPv6
   result filtered or bracketed consistently with `has_port`.
3. Merge point: `NodeConfig::all_peers` stays pure; a new `Node` step
   produces the dial list = `peers_for(transport)` + resolved names, so
   `check` and existing tests stay offline.
4. Observability: log which seeds came from DNS; count in `observe`.
5. Docs: Static-Bootstrap-Policy §"Addresses, not hostnames" amended to
   "configuration is IP-only; the compiled DNS seeds are resolved at start".
6. **Protected**, later: choosing the domain, running the DNS seed servers, and
   setting `dns_seeds` for a network.

Estimate: B-1 steps 1–5 ≈ 1–2 days including tests. The 30-day ≥ 99% availability
clock of M-23 can then run on the public testnet if mainnet-grade seed hosts are
provisioned early.

## Decisions requested

1. Approval to commit (A1), and in how many commits.
2. Installer behaviour while locked (A4).
3. M-23: B-1, B-2 or B-3.
4. Launch commit contents (A6) — at the ceremony.
