# Resource-Exhaustion Audit

Every untrusted-input path that can consume memory, CPU, disk, or connections,
with its existing cap and worst-case behavior. Produced in Phase 78.

> **The Phase 77 block-size ambiguity is not resolved here.** Choosing a block-size
> rule is a consensus decision and is explicitly out of scope for this phase.

Companions: [Adversarial-Threat-Model.md](Adversarial-Threat-Model.md) ·
[Consensus-Lockdown-Report.md](Consensus-Lockdown-Report.md)

---

## Existing caps

| Limit | Value | Source | Guards |
|---|---|---|---|
| `MAX_MESSAGE_BYTES` | 64 MiB | `p2p.rs` | One P2P line |
| `MAX_SERVED_BATCH` | bounded | `p2p.rs` | Blocks/headers per request |
| `MAX_RECORD_BYTES` | 32 MiB | `storage_v2.rs` | One stored record |
| `DEFAULT_MAX_INBOUND` | 128 | `p2p.rs` | Concurrent inbound connections |
| `DEFAULT_MAX_INBOUND_PER_IP` | 8 | `p2p.rs` | Per-IP connections |
| `DEFAULT_MAX_MEMPOOL_TXS` | 10,000 | `mempool.rs` | Mempool entries |
| `DEFAULT_MAX_MEMPOOL_PER_ADDRESS` | 100 | `mempool.rs` | Per-sender mempool entries |
| `DEFAULT_MIN_RELAY_FEE` | 100 Stardust | `mempool.rs` | Relay spam cost |
| `ORPHAN_POOL_LIMIT` | 256 | `chain.rs` | Retained orphan blocks |
| HTTP body limit | bounded | `rpc.rs` | RPC request size |
| Wallet file limit | bounded | `wallet.rs` | Wallet read size |
| Log file cap | 10 MiB + 1 rotation | `logging.rs` | Disk from logging |
| `IO_TIMEOUT` | 5 s | `p2p.rs` | Slow/stalled sockets |

## Risks

### R-1 — Unbounded block size (consensus gap)

- **Triggering input:** a mined block containing arbitrarily many transactions.
- **Resource:** memory + CPU (deserialize, verify every signature), then disk.
- **Existing cap:** **none at consensus level.** `DEFAULT_MAX_BLOCK_TXS` (1,000) is
  a *miner template* limit only. Effective ceilings are incidental:
  `MAX_MESSAGE_BYTES` (64 MiB) on the wire and `MAX_RECORD_BYTES` (32 MiB) in
  storage v2.
- **Worst case:** a block in the ~32–64 MiB window is consensus-valid and
  relayable, storable by a **v1** node but **not persistable by a v2** node —
  which then hits the fatal persistence path. Signature verification over a huge
  tx set is also a CPU amplifier: one block, many verifications, for every node.
- **Test coverage:** none directly (a multi-MiB block test would be slow and would
  bake in a limit that does not exist).
- **Recommended mitigation:** **Requires a governance decision (Phase 77 F-1).**
  Interim, *non-consensus*: align `MAX_RECORD_BYTES` with `MAX_MESSAGE_BYTES` so
  v1 and v2 nodes behave identically. That removes the divergence but **not** the
  amplification.
- **Changes consensus?** Adding a block limit: **Yes.** Aligning caps: **No.**

### R-2 — Connection rate (as opposed to count)

- **Triggering input:** rapid connect/disconnect churn from many IPs.
- **Resource:** accept-loop CPU, thread churn, ephemeral sockets.
- **Existing cap:** concurrent **count** (128 / 8 per IP) with RAII release — but
  **no rate limit**.
- **Worst case:** sustained churn burns CPU and socket handles without ever
  exceeding the concurrent cap.
- **Test coverage:** caps are tested (`total_inbound_cap_is_enforced`,
  `per_ip_cap_is_enforced_independently`); rate is exercised by attack-sim churn
  scenarios but not bounded.
- **Recommended mitigation:** front-of-node firewall / rate limiter for public
  exposure (already the documented guidance). Optionally an in-process accept
  rate limiter — non-consensus.
- **Changes consensus?** No.

### R-3 — Mempool growth

- **Triggering input:** flood of valid, low-fee transactions.
- **Resource:** memory.
- **Existing cap:** 10,000 total, 100 per address, minimum relay fee, plus
  fee-based eviction.
- **Worst case:** bounded memory; attacker pays fees to displace others.
- **Test coverage:** mempool policy tests (caps, eviction, per-address).
- **Mitigation:** adequate. Operators may lower caps.
- **Changes consensus?** No — mempool policy is node-local.

### R-4 — Signature-verification amplification

- **Triggering input:** a block or batch packed with signature-bearing txs.
- **Resource:** CPU (Ed25519 verify per tx).
- **Existing cap:** indirectly via message/record size; **not** by tx count.
- **Worst case:** tied to R-1 — one large block forces many verifications on every
  node.
- **Test coverage:** none specific.
- **Mitigation:** follows R-1's resolution.
- **Changes consensus?** Same as R-1.

### R-5 — Repeated PoW verification

- **Triggering input:** a stream of invalid blocks.
- **Resource:** CPU — one PoW hash per block. On VeltrisHash networks each check is
  **memory-hard** (64 KiB scratchpad on beta), so it is deliberately more expensive
  than SHA-256.
- **Existing cap:** misbehavior scoring bans a peer sending invalid blocks;
  connection caps bound concurrency.
- **Worst case:** bounded per peer by the ban threshold; aggregate cost scales with
  distinct peers.
- **Test coverage:** `misbehavior_points_accumulate_and_ban`, attack-sim.
- **Mitigation:** adequate for a private beta; revisit for public exposure.
- **Changes consensus?** No.

### R-6 — Orphan pool growth

- **Triggering input:** blocks whose parents never arrive.
- **Resource:** memory.
- **Existing cap:** `ORPHAN_POOL_LIMIT` = 256.
- **Worst case:** bounded.
- **Test coverage:** `orphan_block_accepted_when_parent_arrives`.
- **Mitigation:** adequate.

### R-7 — Peer-list growth

- **Triggering input:** peers announcing many addresses.
- **Resource:** memory + `peers.json` disk.
- **Existing cap:** duplicate rejection and address validation; **no hard cap** on
  total known peers.
- **Worst case:** slow growth of a small JSON file; not a practical exhaustion path
  at beta scale.
- **Test coverage:** dedup/validation tested; growth bound untested.
- **Recommended mitigation:** consider a peer-book cap for public networks —
  non-consensus.

### R-8 — Disk growth from the chain

- **Triggering input:** normal operation; amplified by R-1.
- **Resource:** disk.
- **Existing cap:** none (a blockchain grows by design). v1 rewrites `chain.json`
  per block (O(n) write amplification); v2 appends.
- **Worst case:** v1 write amplification becomes the bottleneck on a long chain —
  a known reason to move to v2.
- **Test coverage:** storage perf harness.
- **Mitigation:** operational (monitor `veltris_storage_bytes`); prefer v2 once
  certified.

### R-9 — Logging volume

- **Triggering input:** high message/rejection rates.
- **Resource:** disk.
- **Existing cap:** 10 MiB with a single rotation to `<file>.1`.
- **Worst case:** bounded to ~20 MiB per node.
- **Test coverage:** `log_file_is_written_and_capped`.
- **Mitigation:** adequate.

### R-10 — Retry storms / bootstrap

- **Triggering input:** all seeds unreachable.
- **Resource:** CPU/network from reconnect attempts.
- **Existing cap:** exponential backoff **with jitter**; seed failures never block
  startup.
- **Worst case:** bounded, de-synchronized retries.
- **Test coverage:** bootstrap backoff/jitter/dedup tests.
- **Mitigation:** adequate.

### R-11 — RPC request volume

- **Triggering input:** aggressive polling (e.g. external miners).
- **Resource:** sockets/handles (CLOSE_WAIT churn), CPU.
- **Existing cap:** RPC worker pool; GPU miner throttles template polling
  (MED-2 mitigation).
- **Worst case:** handle growth under sustained external polling — the known MED-2
  issue.
- **Test coverage:** covered indirectly by soak runs.
- **Mitigation:** reverse proxy with keep-alive; reduce miner poll frequency.

## Summary

| ID | Risk | Bounded today? | Mitigation changes consensus? | Priority |
|---|---|---|---|---|
| R-1 | Unbounded block size | **No** (incidental only) | **Yes** for a real fix | **Highest — governance decision** |
| R-4 | Signature amplification | No (follows R-1) | Yes (with R-1) | High |
| R-2 | Connection rate | No | No | Medium (firewall today) |
| R-11 | RPC polling churn | Partially | No | Medium (known MED-2) |
| R-7 | Peer-list growth | Partially | No | Low |
| R-3, R-5, R-6, R-9, R-10 | Mempool, PoW, orphans, logs, retries | **Yes** | No | Low |
| R-8 | Chain disk growth | By design | No | Operational |

**The dominant unbounded risk is R-1/R-4**, and both wait on the same Phase 77
governance decision. Everything else is either capped or has a documented
non-consensus mitigation.
