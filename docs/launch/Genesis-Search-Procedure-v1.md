# Veltris Genesis Search Procedure — v1

**Status: interface design (Phase 94). No search is implemented or run here.**
This document specifies the genesis nonce-search command and the algorithm that
proves the **smallest valid nonce**, consistent with the frozen policy of
[`Genesis-Definition-v1.md`](../consensus/Genesis-Definition-v1.md) §10.

The command below is **designed, not implemented**. It is defined so its
behaviour can be reviewed and reproduced; building it is a later step that must
match this interface exactly.

---

## 1. Command: `veltris-genesis-search`

A standalone, offline command. It performs **only** the deterministic PoW search;
it has no network, wallet, pool, or chain-database dependency.

### 1.1 Inputs

| Input | Required | Default | Meaning |
|---|---|---|---|
| `--network <name>` | yes | — | `mainnet` (or a test network). Selects the magic. |
| `--timestamp <u64>` | yes | — | The frozen, publicly-announced `GENESIS_TIMESTAMP` (Unix UTC seconds). |
| `--start-nonce <u64>` | no | `0` | First nonce to try (canonical ceremony uses `0`). |
| `--end-nonce <u64>` | no | `u64::MAX` | Exclusive upper bound (for bounded/audited ranges). |
| `--workers <n>` | no | `1` | Number of parallel workers (must not affect the result). |
| `--output <path>` | yes | — | Path to write the machine-readable search record (JSON). |

No other input affects the result. There is **no** hidden config file, **no**
environment-variable tuning of consensus values, and **no** resume file that
silently changes the start point (a resume, if offered, is explicit via
`--start-nonce` and every completed range is recorded — §4).

### 1.2 Behaviour (required)

- **Mainnet requires the frozen mainnet magic** `0x564C544D`. The command MUST
  refuse to produce a *mainnet* record under any other magic; mainnet identity is
  available only through the frozen mainnet parameters (mirrors
  `ConsensusParams::mainnet`).
- **Default start nonce is `0`.**
- **Nonce progression is deterministic:** the global order is `0, 1, 2, …`; the
  accepted nonce is a pure function of `(network, timestamp)` and the frozen
  header fields.
- **Parallel workers preserve smallest-valid-nonce semantics** (§4): the reported
  nonce is the lowest valid nonce, independent of `--workers`.
- **No random nonce assignment.** Work is partitioned by deterministic ordered
  chunks, never by random draw.
- **No automatic timestamp mutation.** The timestamp is fixed input; the command
  never increments or re-chooses it. Nonce exhaustion is an explicit failure, not
  a timestamp roll.
- **No hidden resume point.** Any resume is an explicit `--start-nonce`, and the
  record lists every completed range so coverage from `0` is auditable.
- **No network access, no wallet access, no mining-pool logic, no chain-database
  dependency.** The command is pure CPU/GPU computation over the header bytes.

### 1.3 Outputs (required, into the JSON record)

The command writes the
[`genesis-search-record` schema](genesis-search-record-template.json), populating:

- `source_commit_hash` — the tagged source commit the binary was built from.
- `network_magic_u32_hex` / `network_magic_le_prefix_hex`.
- `genesis_timestamp`.
- `searched_nonce_range` — the `[start, end)` actually covered (see §4).
- `genesis_nonce` — the **first valid** (= smallest valid) nonce.
- `canonical_header_hex` — the 92-byte serialized header.
- `blake3_seed_hex` — `BLAKE3(magic_le ‖ header)`.
- `veltrishash_digest_hex` — `H` (internal byte order).
- `digest_be256_u256_hex` — `be256(H)`.
- `decoded_target_hex` — `2^243` (`0008…`).
- `proof_digest_le_or_eq_target` — the boolean `be256(H) <= 2^243`, with the
  compared values.
- `elapsed_seconds`, `worker_count`.
- `no_smaller_nonce_confirmed` — set true only when every nonce in `[start, found)`
  was checked and rejected (§4).

The record is the machine-readable ceremony artifact; it is completed only during
the launch phase, never now.

---

## 2. Determinism guarantees

- **CPU/GPU/backends agree bit-for-bit.** VeltrisHash is integer-only; the AES-NI
  backend is proven identical to the portable software round
  (`Consensus-Freeze-Report.md`). So the accepted nonce does not depend on
  hardware, worker count, or build target.
- **The header is the only variable.** Only `nonce` changes between attempts;
  `height/prev_hash/merkle_root/nbits` are frozen constants and `timestamp` is
  fixed input. Two runs with the same `(network, timestamp)` yield the same
  canonical nonce and the same `H`.

---

## 3. What the command must NOT do

No premine, no coinbase construction, no output creation, no wallet key access,
no P2P, no RPC, no chain state, no reading of devnet/beta data, no writing to any
node data directory, and no mutation of the timestamp. It reads its inputs, hashes
headers, and writes one JSON record.

---

## 4. Parallel-search correctness — smallest valid nonce

The canonical nonce is the **smallest** `nonce ≥ start` with
`be256(VeltrisHash(header(nonce))) <= 2^243`. Parallelism must not let a larger
valid nonce "win" a race. The algorithm:

### 4.1 Ordered fixed-size chunks with a completion barrier

1. **Partition** the nonce space into ordered, fixed-size chunks of `C` nonces:
   chunk `i` covers `[start + i·C, start + (i+1)·C)`. `C` is fixed and recorded
   (e.g. `C = 2^20`).
2. **Dispatch** chunks to workers. Workers may process chunks out of order and in
   parallel, but each worker scans **within** its chunk in strictly increasing
   nonce order and records the **lowest** valid nonce it finds in that chunk (if
   any), then reports the chunk complete.
3. **Do not finalize** a candidate nonce until **every lower chunk is complete**.
   Maintain a monotonic "fully-scanned watermark": the largest `W` such that all
   chunks covering `[start, W)` have reported complete with no gaps. A valid nonce
   `v` may be declared canonical only once `W > v` — i.e. every nonce below `v`
   has been scanned and rejected.
4. **Select the lowest.** Among all valid nonces reported by completed chunks at
   or below the finalization point, the canonical nonce is the minimum. Because
   step 3 forbids finalizing before all lower nonces are scanned, no smaller valid
   nonce can exist unseen.
5. **Record every completed range.** The record lists the covered chunks so that
   coverage of `[start, canonical_nonce]` with no gaps is independently auditable
   (`no_smaller_nonce_confirmed = true`).
6. **Deterministic interruption/resume.** On interruption, persist the set of
   completed chunks. Resuming re-dispatches only not-yet-completed chunks; the
   watermark and the "lowest valid" selection are recomputed from the recorded
   completed set, so the result is identical to an uninterrupted run and is
   auditable.

### 4.2 Why this is correct

Let `v` be the value the algorithm outputs. By step 3, `v` is finalized only after
every nonce in `[start, v)` has been scanned (watermark `W > v`). By step 2, each
chunk reports its lowest valid nonce, and by step 4 the global minimum is chosen.
Therefore no nonce smaller than `v` is valid — `v` is the smallest valid nonce,
independent of worker count, chunk dispatch order, or hardware. Determinism of
`VeltrisHash` (integer-only, backend-identical) makes each per-nonce validity a
fixed boolean, so the whole search is a pure function of `(network, timestamp,
start)`.

### 4.3 Expected cost

At target `2^243` out of `2^256`, the acceptance probability per nonce is
`2^243 / 2^256 = 2^-13`, so the expected number of hashes to the first valid nonce
is `≈ 2^13 = 8192`. The search is short; the discipline above exists for
**auditable correctness**, not for performance.
