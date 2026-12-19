# Adversarial Threat Model

Failure and attack sources against a Veltris node, what safe behavior looks like,
what protects it today, and what risk remains. Produced in Phase 78.

Companions: [Panic-Crash-Audit.md](Panic-Crash-Audit.md) ·
[Resource-Exhaustion-Audit.md](Resource-Exhaustion-Audit.md) ·
[Fuzzing-Plan.md](Fuzzing-Plan.md) ·
[Adversarial-Robustness-Report.md](Adversarial-Robustness-Report.md)

**Trust boundary.** Everything arriving over the network — P2P messages, RPC
bodies, explorer paths, faucet requests — is **untrusted**. On-disk state is
**semi-trusted**: it may be corrupt or truncated, but it is not assumed hostile.
Local config and CLI flags are **operator-trusted** (validated, not attacker-controlled).

Coverage key: **T** = automated test · **F** = fuzz target · **A** = attack-sim
scenario · **—** = none.

---

## Network-facing threats

| Threat | Source | Reachable surface | Expected safe behavior | Current protection | Coverage | Residual risk |
|---|---|---|---|---|---|---|
| Hostile unauthenticated peer | Remote | P2P listener | Serve or reject; never crash or corrupt | Full validation of every message; misbehavior scoring + temporary bans | T (`server_survives_garbage_and_keeps_serving`), A (p2p), F (`p2p_message`) | Low |
| Malformed block sender | Remote | `Message::Block` | Reject, score the peer | Full `validate_with_pow` + chain checks before any state change | T, F (`block_json`, `block_validate`), **T (new)** rejected-block state invariance | Low |
| Malformed transaction sender | Remote | `Message::Tx`, RPC | Reject, score, no mempool mutation | Signature + nonce + balance checks | T, F (`tx_json`, `tx_verify`), **T (new)** rejected-tx state invariance | Low |
| Oversized message | Remote | P2P line reader | Refuse before allocating | `MAX_MESSAGE_BYTES` (64 MiB) length-capped reader | T (`read_line_capped_rejects_oversized_line`) | Low |
| Repeated invalid-message spam | Remote | P2P | Score → ban | Misbehavior points + temporary ban | T (`repeated_invalid_tx_bans_the_peer`), A | Low |
| Peer flooding / connection churn | Remote | Accept loop | Bound concurrent connections | Inbound caps 128 total / 8 per IP, RAII release (M-1 fixed) | T (`total_inbound_cap_is_enforced`, `per_ip_cap_is_enforced_independently`), A (connections) | **Medium** — caps bound *count*, not *rate*; front-of-node firewall recommended |
| Slowloris / slow sender | Remote | P2P socket | Time out and release the slot | 5 s read/write `IO_TIMEOUT`; slot released by guard | A (connections) | Low–Medium (not directly unit-tested) |
| Duplicate peer connections | Remote | Peer book | Dedup, no unbounded growth | `PeerBook::add` rejects duplicates; seeds deduped | T | Low |
| Malformed peer address | Remote/config | Peer book, config | Reject with a clear error | `valid_peer_addr` is the single validator; config validated pre-startup (P73) | T (`malformed_seed_and_peer_addresses_are_rejected_up_front`) | Low |
| Request amplification | Remote | `GetBlocks`/`GetHeaders` | Bound the response | `limit.min(MAX_SERVED_BATCH)` | T | Low |
| Network partition | Environment | P2P | Survive; reconverge by work | Cumulative-work fork choice; seeds retried with backoff | A/net-sim (partition-heal) | Low |
| Chain reorganization | Remote miner | Fork choice | Deterministic, index-consistent | Strictly-greater work to reorg; indexes rebuilt; mempool restored | T (`reorg_updates_indexes`, `balances_correct_after_reorg`) | Low |
| Invalid peer chain | Remote | Sync | Reject, do not adopt | Every block re-validated on receipt | T, A | Low |
| Self-connection | Local | Accept loop | Ignore own address | Announcement rejects own address | T (`invalid_announcement_rejected`) | Low |
| Clock skew | Environment/miner | Difficulty retarget | Bounded influence | **No timestamp rule (M-2 / F-2)**; retarget clamped ±1 per window, `[1,12]` | — | **Medium** — documented, hard fork to fix |

## RPC / explorer / faucet threats

| Threat | Source | Surface | Expected safe behavior | Current protection | Coverage | Residual risk |
|---|---|---|---|---|---|---|
| Malicious RPC client | Local/proxied | RPC HTTP | Bounded error, no state change | Body size limit; strict JSON parsing; validation before mutation | T (rpc tests), F (`rpc_route`), A (rpc) | Low (localhost by default) |
| Unknown route / method | Remote | RPC, explorer | 404/405, bounded | Explicit route match with a default arm | T, F | Low |
| Malformed/truncated JSON body | Remote | RPC | Reject, no mutation | `serde_json` returns `Err`; no partial application | T, F, **T (new)** hostile payload sweep | Low |
| Path traversal / script injection | Remote | Explorer paths | Treat as data; escape on output | Exact-match routing; `escape_html` applied and **rendered escaped** (verified P76) | F (`explorer_decode`), **T (new)** hostile payloads | Low |
| Wallet endpoint exposure | Remote if misconfigured | `POST /wallet/send`, `/wallet` page | Never public | Binds `127.0.0.1`; documented as local-only | — (operational) | **Medium if exposed** — operator responsibility (L-1) |
| Faucet abuse / cooldown bypass | Remote | `POST /request` | Refuse with a reason | Per-address + per-IP cooldowns, max payout, daily UTC budget, rejection counters | T (faucet tests) | Medium — CAPTCHA abstracted but **not wired** (L-3) |
| Faucet budget boundary | Remote | `/request` | Refuse at exhaustion | Daily budget with UTC rollover | T | Low |
| Admin status leakage | Remote | `GET /status` | Aggregates only | Returns counts/limits; **no addresses or IPs** | T | Low |
| Metrics leakage | Remote | `/metrics` | No identifying data | Aggregates only; no addresses or peer IPs | T | Low |

## Storage / process threats

| Threat | Source | Surface | Expected safe behavior | Current protection | Coverage | Residual risk |
|---|---|---|---|---|---|---|
| Corrupted local storage | Disk/attacker with FS access | Store load | Fail loudly, never serve bad data | CRC on payload + record; framed-hash vs block-hash cross-check | T (`corrupt_interior_checksum_fails_clearly`), F (`chain_json`, `index_recovery`), **T (new)** explicit-failure repeatability | Low |
| Truncated files (header/payload/CRC) | Interrupted write | Store load | Trim torn tail; fatal on interior damage | Torn-tail trim; interior corruption is fatal | T (`torn_tail_truncated_on_open`, `interior_truncated_header_is_fatal_not_silent`), fault-injection suite | Low |
| Invalid/oversized declared length | Corrupt file | Record parser | Reject before allocating | `payload_len > MAX_RECORD_BYTES` checked pre-allocation | T (`oversized_length_rejected`) | Low |
| Garbage appended after valid records | Interrupted write | Store load | Recover to last valid record, deterministically | Non-magic tail recovery | T (`non_magic_tail_garbage_is_recovered`), **T (new)** repeated-recovery determinism | Low |
| Corrupt index, valid data | Crash | Index load | Rebuild from `blocks.dat` | Index/metadata rebuildable | T (`missing_index_is_rebuilt`, `deleted_metadata_does_not_destroy_or_mislead`) | Low |
| Abrupt termination mid-append | Kill | Store | No data loss before the last commit | Durable append + commit ordering | T (`kill_after_block_write_before_tip_commit`) | Low |
| Disk full / write failure | Environment | Persist | **Halt rather than continue on non-durable state** | Deliberate `process::exit(70)` with a FATAL message | — (not unit-tested) | Medium — intentional; see Panic audit |
| Read-only FS / permission denied | Environment | Data dir | Clear error, no corruption | Errors surfaced; fault-injection covers read-only | T (fault-injection) | Low |
| Two nodes, one data directory | Operator error | Data dir | Second refuses to start | Single-writer `DirLock` | T (`single_writer_lock_excludes_second_holder`) | Low |
| Stale lock after crash | Crash | Data dir | Recoverable, not a permanent wedge | **The lock is the open descriptor**, released by the OS however the process dies (Phase 127 M3R). The lock *file* is permanent and its existence gates nothing | T (`a_lock_file_left_by_a_pre_m3r_release_does_not_block_acquisition`, `a_forcibly_terminated_owner_leaves_no_permanent_blockage`) | Low |
| Data dir moved between machines | Operator | Store | Loads if same network | Portable; genesis/network pinned on load | T (cross-network rejection) | Low |
| Version upgrade then rollback | Operator | Store | Same-format rollback is safe | Documented; storage format gate on mismatch | T (`v1_v2_format_mismatch_fails_clearly`) | Low |
| Repeated restart loop | Environment | Startup | Deterministic outcome each time | Full re-validation on load | **T (new)** repeated recovery determinism | Low |
| Port already in use | Environment | Startup | Clear pre-startup error | Port collision + in-use checks before binding | T (node config tests) | Low |

## Wallet threats

| Threat | Source | Surface | Expected safe behavior | Current protection | Coverage | Residual risk |
|---|---|---|---|---|---|---|
| Missing wallet file | Operator | Wallet load | Clear error | `Err`, no panic | **T (new)** | Low |
| Empty / truncated / malformed wallet | Corruption | Wallet load | Reject without panic or leak | Strict deserialize + size limit | T (`malformed_inputs_are_rejected`, `oversized_wallet_file_is_rejected`), F (`wallet_json`), **T (new)** no-leak assertion | Low |
| Invalid public/private key, mismatched pair | Corruption/attacker | Wallet load, tx verify | Signature fails; no funds move | Ed25519 verification against the signed bytes | T, **T (new)** `forged_signature_cannot_move_funds` | Low |
| Secret material in logs/errors | Any | Logs, errors, Debug | Never printed | Logger redaction; launcher prints address only (verified RC3) | T (`debug_output_never_leaks_private_key`), **T (new)** | Low |
| Wallet password | — | — | **N/A** — wallets are not password-encrypted; the file *is* the key | File-based; documented backup guidance | — | **Accepted** — documented in Backup-Recovery |
| Failed send mutates state | Remote/local | RPC send, mempool | No nonce advance, no balance change | Validation precedes mutation | **T (new)** `rejected_transactions_do_not_mutate_mempool_state` | Low |

## Configuration threats

| Threat | Source | Surface | Expected safe behavior | Current protection | Coverage | Residual risk |
|---|---|---|---|---|---|---|
| Invalid configuration | Operator | Startup | Refuse with an actionable error | Pre-startup validation: ports, caps, mempool bounds, log level, storage format, addresses | T (node config tests) | Low |
| Secret in config file | Operator | Config | Impossible by design | Unknown TOML keys rejected; wallet referenced by path only | T | Low |
| Duplicate peers/seeds | Operator | Bootstrap | Dedup silently | `dedup_seeds` + peer-book dedup | T | Low |

## Highest residual risks

1. **Unbounded block size (Phase 77 F-1)** — no consensus limit; interacts with the
   32 MiB storage cap. **Not resolved in this phase by instruction.** See
   [Resource-Exhaustion-Audit.md](Resource-Exhaustion-Audit.md).
2. **Connection *rate*** is unbounded (only concurrent count is capped).
3. **No timestamp rule (M-2)** — miner-influenced difficulty retarget.
4. **Faucet CAPTCHA not wired** — abuse resistance depends on cooldowns alone.
5. **RPC/explorer are unauthenticated** — safe on localhost, operator risk if exposed.
