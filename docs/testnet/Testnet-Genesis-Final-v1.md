# Veltris Frozen Testnet — Genesis Final — v1

**Status: FINAL testnet genesis (Phase 98).** This document records the canonical
genesis of the **frozen VeltrisHash public testnet**, produced by the audited
Phase 96/97 `veltris-genesis-search` utility following the frozen ceremony
(`Testnet-Genesis-Ceremony-v1.md`, `../launch/Genesis-Ceremony-v1.md`).

> **TESTNET ONLY.** This is the public rehearsal for the future mainnet ceremony.
> It **does not define, seed, or affect the mainnet genesis** in any way. The
> mainnet `GENESIS_TIMESTAMP`, `GENESIS_NONCE`, and `GENESIS_HASH` remain unset.
> No mainnet timestamp, nonce, or hash was chosen or computed here.

---

## 1. Canonical result

| Field | Value |
|---|---|
| Network | frozen VeltrisHash **testnet** (VLTT) |
| Source commit | `e4a7554f0520f0050555b4b93289ca619c831c7e` (Phase 97) |
| Genesis timestamp (Unix) | `1784822388` |
| Genesis timestamp (UTC) | `2026-07-23T15:59:48Z` |
| **Genesis nonce** | **`1614`** (smallest valid nonce) |
| Network magic | `0x564C5454` (little-endian preimage prefix `54 54 4C 56`) |
| nBits | `0x1F080000` |
| Target | `2^243` = `0008000000000000000000000000000000000000000000000000000000000000` |
| **Canonical genesis hash `H`** | **`0006e0b3f2785a88fe88e5275573628821dbcbbfe434b961a0706fba11d67fcd`** |
| BLAKE3 seed | `20d451d09e649408e25b18df4cb6595e181d5113d025fd7032fd7478b2c4cc0b` |
| PoW validity | `be256(H) <= 2^243` → **true** (`0006e0…` < `0008…`) |

The block identity **is** `H` (big-endian reading of the VeltrisHash digest).

## 2. Header layout and exact bytes

Canonical 92-byte header (`Genesis-Definition-v1 §4`; all integers little-endian):

```
offset size field         value
0      8    height        0
8      32   prev_hash     32 × 0x00
40     32   merkle_root   32 × 0x00
72     8    timestamp     1784822388  (LE: 74 3a 62 6a 00 00 00 00)
80     4    nbits         0x1F080000  (LE: 00 00 08 1f)
84     8    nonce         1614        (LE: 4e 06 00 00 00 00 00 00)
92          (total)
```

Exact header hex (`genesis-header-testnet.hex`):

```
000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000743a626a000000000000081f4e06000000000000
```

PoW preimage (`magic_le ‖ header`, 96 bytes) →
`seed = BLAKE3(preimage)` → `H = VeltrisHash(seed, 16 MiB, 2^19)`.

## 3. Search parameters and outcome

| Field | Value |
|---|---|
| Start nonce | `0` |
| Increment | `1` (no gaps, no randomization) |
| Requested end | `u64::MAX` (18446744073709551615) |
| Worker count | `16` |
| **Chunk size** | **`64`** (selected by measurement — §6) |
| Completed search range | `[0, 1615)` |
| Scanned count | `1615` |
| `no_smaller_nonce_confirmed` | **true** |
| Tool elapsed | `32.28 s` (≈43 s wall) |
| PoW params | VeltrisHash 16 MiB scratchpad, `2^19` iterations |

The canonical nonce is the **smallest** nonce with `be256(VeltrisHash(header)) <= 2^243`;
the audited gap-free search record proves every nonce in `[0, 1614)` was scanned and
rejected.

## 4. Interruption / resume history

The timestamp `1784822388` was fixed before the first search and **never changed**
across all runs (no timestamp rolling).

1. **Run 1 (foreground, chunk 2²⁰):** started from nonce 0; terminated by the
   10-minute execution limit; **no checkpoint and no result** produced.
2. **Run 2 (background, chunk 2²⁰):** started from nonce 0; **intentionally
   stopped** after discovering that `chunk_size = 2²⁰` confines the whole expected
   prefix to a single worker; **no canonical output** (`DONE_EXIT=1`, no
   record/checkpoint) — not treated as canonical.
3. **Run 3 (background, chunk 64):** the **canonical** run. A full restart from
   nonce 0 with the same timestamp and same source commit re-examines the complete
   prefix and cannot skip a lower nonce. Found nonce **1614** in 32.28 s.

## 5. Independent verification

Both verifiers agree byte-for-byte on: timestamp, nonce, 92-byte header hex,
BLAKE3 seed, VeltrisHash digest, big-endian digest value, decoded target, PoW
validity, and the completed search range. Full output is in
`genesis-transcript-testnet.txt`.

- **Verifier A — production Rust.** Reconstructs the header (production
  serializer), seed, and digest (`block_validation::header_pow_hash` = BLAKE3 +
  VeltrisHash) and target comparison from `(timestamp, nonce)` — independently of
  the search process. All checks **PASS**. It also confirms **nonce-1 (1613) is
  invalid** (`be256 = 4c97…` > target). This alone does not prove every prior
  nonce invalid; the audited gap-free search record establishes that.
- **Verifier B — independent.** A from-scratch 92-byte serializer, magic-prefix
  preimage, a from-scratch single-chunk **BLAKE3** (validated against the official
  empty and "abc" vectors **and** against production Rust on 6 deterministic
  96-byte inputs — the exact genesis-seed size), and an independent big-endian
  (`BigInt`) target comparison. All checks **PASS**.
  **Disclosure:** Verifier B reuses the production VeltrisHash digest for the
  memory-hard core; it is independent only for serialization, magic-prefix/seed
  construction, BLAKE3, and target comparison.

## 6. Chunk-size selection (measurement summary)

`chunk_size = 2²⁰` placed the entire expected prefix inside chunk 0, so a single
worker controlled finalization at ≈4.16 hashes/sec (~33 min expected) — the cause
of the two unfinished runs, **not** a geometric tail. Measured find times at the
real target (noncanonical benchmark timestamps) selected `chunk_size = 64`:

| chunk | found | elapsed (s) | found/s | max straggler tail (16·C) |
|------:|------:|------------:|--------:|--------------------------:|
| **64** | 10894 | 308.9 | **35.3** | 1024 |
| 128 | 8137 | 223.5 | 36.4 | 2048 |
| 256 | 4145 | 222.3 | 18.6 | 4096 |
| 512 | 4661 | 216.1 | 21.6 | 8192 |
| 1024 | 4313 | 380.4 | 11.3 | 16384 |

`chunk_size = 64` gives the best measured rate with the smallest straggler tail
and keeps ≥16 chunks in the prefix so all 16 workers stay busy. Smallest-valid
correctness is chunk-size-independent (Phase 97), so this is a pure parameter
choice — no consensus or tool code was changed.

## 7. Artifact hashes (SHA-256)

| File | SHA-256 |
|---|---|
| `genesis-search-record-testnet.json` | `55c1bede29427455730e88308622902bd09f348fa40480d2f1b31ea57444d59c` |
| `genesis-header-testnet.hex` | `1a2f3f7495c78ec0014c190261c231317621cb04dbd72b683830cd375f674023` |
| `genesis-hash-testnet.txt` | `7b5a25ed53209ff92ed9b9abafce541f71ba52504694eaedf9dda16ec83e7a03` |
| `genesis-transcript-testnet.txt` | `48f3b04e89f2e9308ce0ad3e43be1a8eab1d6fdfff63c3664f3fafcae6e9d8b2` |

(The hash of this document is intentionally omitted — it cannot contain its own hash.)

## 8. Scope and boundaries

- **Testnet only.** This document defines the frozen VeltrisHash testnet genesis
  and nothing else.
- **Does not define mainnet genesis.** No mainnet timestamp, nonce, or hash was
  chosen or computed; the mainnet `GenesisDescriptor` placeholders remain `Unset`.
- **No legacy reuse.** This genesis is a fresh VeltrisHash chain; it does not reuse
  the legacy SHA-256 testnet genesis or any devnet/beta/mainnet history.
- **Not wired into the live node.** Wiring the frozen consensus and this genesis
  into the running node is deliberately out of scope for this phase.
- **No consensus or tool code changed** in this phase; the only intended changes
  are the five testnet genesis artifacts in `docs/testnet/`.
