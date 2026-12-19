# Veltris Economic Consensus — v1 (DESIGN FREEZE, Phase 101)

## Consensus Amendment — Exact 40,000,000 VLTR Emission

**Status: in force. Supersedes part of this frozen v1 specification.** Adopted
after the Phase 101 design freeze. The original v1 text below is kept intact as
historical material.

**This amendment supersedes only:**

1. the maximum supply;
2. the terminal subsidy / emission behavior;
3. any statement that the halving series runs until `era >= 64`;
4. any statement that scheduled subsidy totals or approaches 42,000,000 VLTR.

In the original text below, that covers these passages, which are now
**historical and no longer authoritative**:

- the **Units & supply** section of §0 (the `42_000_000` VLTR hard cap and the
  `Σ2^-e` derivation that "the schedule *is* the cap");
- the `MAX_SUPPLY_STARDUST` row of the §1 constants table (`4_200_000_000_000_000`);
- the `era ≥ 64` subsidy formula in §6.1;
- the "inflation beyond 42M" row of the §14 threat table;
- the "42M-cap schedule" sentence of the §15 architecture overview.

**Amended authoritative rules:**

| Rule | Value |
|---|---|
| `MAX_SUPPLY_VLTR` | `40_000_000` |
| `MAX_SUPPLY_STARDUST` | `4_000_000_000_000_000` |
| Stardust divisibility | unchanged: 1 VLTR = `100_000_000` Stardust |
| Genesis (height 0) subsidy | `0` (no premine) |
| Initial subsidy | `100` VLTR (`10_000_000_000` Stardust) |
| Halving interval | `210_000` blocks |
| `FINAL_SUBSIDY_HEIGHT` | `940_000` |
| Subsidy at height 940,000 | `6.25` VLTR (`625_000_000` Stardust) |
| Subsidy at height 940,001 and every later height | `0` |
| Scheduled subsidy, heights 1..=940,000 | exactly `40_000_000` VLTR (`4_000_000_000_000_000` Stardust) |

Subsidy rule: `block_subsidy(0) = 0`; for `1 ≤ h ≤ FINAL_SUBSIDY_HEIGHT`,
`block_subsidy(h) = INITIAL_SUBSIDY_STARDUST >> ((h − 1) / HALVING_INTERVAL_BLOCKS)`;
for every `h > FINAL_SUBSIDY_HEIGHT`, `block_subsidy(h) = 0`. Every halving up to
era 4 is an exact shift, so **no partial final subsidy exists** and there is no
truncation residue.

**Transaction fees may continue after the subsidy ends.** The coinbase reward rule
`Σcoinbase ≤ block_subsidy(h) + total_fees` (§6.1) and the issuance and supply-cap
rules (§8, §13) are unchanged, so after height 940,000 a coinbase may claim fees
only.

**All other v1 rules remain unchanged** unless superseded elsewhere.

## Consensus Amendment — Empty Coinbase When Nothing Can Be Claimed

**Status: in force. Supersedes part of this frozen v1 specification.** Adopted
before mainnet genesis. Without it, no valid block could exist after height
940,000 when a block carries no fees: the subsidy is `0` there, every coinbase
needed an output, every output must be at least `MIN_OUTPUT_STARDUST` (`1`), and
the reward rule allows at most `0`.

**The rule.** The coinbase may have **no outputs** (`output_count == 0`) if and
only if `block_subsidy(h) + total_fees == 0`. That happens only for
`h > FINAL_SUBSIDY_HEIGHT` (940,000) in a block with no fees. Such a coinbase
claims nothing: `Σcoinbase = 0`, net issuance is `0`, and cumulative issuance is
unchanged. Whenever `block_subsidy(h) + total_fees > 0`, the coinbase must have at
least one output, exactly as before; claiming less than the ceiling is still
allowed and still forgoes the remainder.

**Unchanged.** Every output that exists must be `≥ MIN_OUTPUT_STARDUST` and
`≤ MAX_SUPPLY_STARDUST`: a zero-value output is invalid, coinbase or not. Every
other transaction must have at least one output. The serialization is unchanged
-- an output count of `0` was always encodable and is now readable only as the
first transaction of a block body, in coinbase form. The subsidy schedule,
`FINAL_SUBSIDY_HEIGHT`, the reward rule (§6.1), fee accounting and the 40,000,000
VLTR maximum supply (§8, §13) are unchanged; this rule can only add blocks that
mint nothing.

**This amendment supersedes only** the `output_count (>= 1)` field rule of §4.1
and the matching `output_count == 0` decoding refusal, for the coinbase in the
case above.

---

**Status: specification only — no implementation exists yet.** This document is
the canonical, frozen design of the economic (value-moving) consensus layer that
sits **on top of** the already-frozen VeltrisHash header chain
(`docs/consensus/Genesis-Definition-v1.md`, `src/header.rs`, `src/block_validation.rs`,
`src/asert.rs`, `src/chain_work.rs`, `src/frozen_chain.rs`). Future code MUST
implement these rules exactly. It intentionally changes **nothing** about the
frozen header, PoW, difficulty, or genesis.

An independent engineer should be able to implement the entire economic layer from
this document without asking design questions. Every rule below states *why it
exists*; rules exist only because consensus requires them.

---

## 0. What is inherited from the frozen header layer (unchanged)

| Property | Value | Source |
|---|---|---|
| Header | fixed **92 bytes**, no version field | `src/header.rs` |
| Header fields | `height u64`, `prev_hash[32]`, **`merkle_root[32]`**, `timestamp u64`, `nbits u32`, `nonce u64` (all LE; hashes internal order) | `src/header.rs` |
| PoW | `seed = BLAKE3(LE32(magic) ‖ header92)`, `H = VeltrisHash(seed, 16 MiB, 2^19)`, valid iff `be256(H) ≤ target` | frozen |
| Difficulty | ASERT, `TARGET_SPACING = 150 s`, `HALF_LIFE = 3600 s`, `MIN_TARGET = 2^16` | `src/asert.rs` |
| Timestamp | R1 `ts > MTP(11)`, R2 `ts ≤ now + 1800 s` (deferral) | `src/types.rs` |
| Fork choice | greatest cumulative PoW work | `src/chain_work.rs` |
| Testnet magic / genesis | `0x564C5454` / `0006e0b3…d67fcd` (height 0, `merkle_root = 0`) | Phase 98 |

**The economic layer only assigns meaning to `merkle_root` and adds a block
body.** For a block at height `h ≥ 1`, `merkle_root` MUST equal the transaction
commitment defined in §5. The genesis (height 0) stays **body-less**
(`merkle_root = 0`) and mints nothing — preserving *no premine*.

### Units & supply (inherited, unchanged)

- 1 VLTR = `100_000_000` **Stardust** (`STARDUST_PER_VLTR`).
- Hard cap = `42_000_000` VLTR = `4_200_000_000_000_000` Stardust (`MAX_SUPPLY_STARDUST`). *Superseded: the cap is 40,000,000 VLTR — see the Consensus Amendment at the top.*
- Initial subsidy = `100` VLTR = `10_000_000_000` Stardust; halving every
  `210_000` blocks. `210_000 × 10_000_000_000 × Σ2^-e (e≥0) = 4.2×10¹⁵` Stardust
  exactly — the schedule *is* the cap.

## 1. Frozen economic constants

| Constant | Value | Meaning |
|---|---|---|
| `TX_VERSION` | `1` | only accepted transaction version |
| `COINBASE_MATURITY` | `100` | blocks before a coinbase output is spendable |
| `MAX_BLOCK_BODY_BYTES` | `1_000_000` | max serialized body size (DoS/propagation bound) |
| `MIN_OUTPUT_STARDUST` | `1` | consensus dust floor: outputs must be `≥ 1` (no zero-value outputs) |
| `HALVING_INTERVAL_BLOCKS` | `210_000` | subsidy halving period |
| `INITIAL_SUBSIDY_STARDUST` | `10_000_000_000` | era-0 block subsidy |
| `MAX_SUPPLY_STARDUST` | `4_200_000_000_000_000` | hard supply cap — *superseded: `4_000_000_000_000_000` (40,000,000 VLTR), see the Consensus Amendment* |
| `COINBASE_PREV_INDEX` | `0xFFFF_FFFF` | sentinel prevout index of the coinbase input |
| `SEQUENCE_FINAL` | `0xFFFF_FFFF` | sequence value meaning "final" (locktime ignored) |
| chain id | network magic (`0x564C5454` frozen testnet) | replay separation |

`MAX_REORG_DEPTH` = `1000` is a **node retention** parameter (not a consensus
finality rule): nodes MUST keep undo data + bodies for at least this many blocks
below the tip; a deeper reorg requires re-sync. See §12.

## 2. Consensus serialization & hashing (global rules)

- **Fixed-width, little-endian, exactly one valid encoding.** All integers are
  little-endian; all counts are `u32`; all amounts are `u64` Stardust; all hashes
  and public keys are fixed **32 bytes**; all signatures are fixed **64 bytes**.
  **There are no variable-length fields and no varints** — mirroring the frozen
  header's "one canonical encoding" philosophy. Any structure whose bytes are not
  the unique canonical encoding (wrong length, unknown version, trailing bytes) is
  **rejected** (fail closed).
- **Hash = BLAKE3-256, domain-separated.** Every consensus hash is
  `BLAKE3(TAG ‖ data)` truncated to nothing (BLAKE3 native 32-byte output), where
  `TAG` is one of the ASCII domain strings below. Reusing BLAKE3 keeps one hash
  family across PoW, storage, and economics; domain tags make cross-context
  collisions impossible.

| Purpose | TAG (ASCII, no NUL) |
|---|---|
| txid | `Veltris/txid/1` |
| wtxid | `Veltris/wtxid/1` |
| pubkey hash | `Veltris/pkh/1` |
| Merkle leaf | `Veltris/merkle-leaf/1` |
| Merkle node | `Veltris/merkle-node/1` |
| sighash | `Veltris/sighash/1` |
| prevouts digest | `Veltris/prevouts/1` |
| sequences digest | `Veltris/sequences/1` |
| outputs digest | `Veltris/outputs/1` |

All byte strings are hashed as `TAG_bytes ‖ payload`.

## 3. Signature & address model

- **Signature algorithm: Ed25519** (`ed25519-dalek` v2, already vendored).
  Public key = 32-byte compressed Edwards point; signature = 64 bytes.
  Verification MUST be **strict** (`verify_strict`): reject non-canonical `S`,
  non-canonical point encodings, and small-order keys/points. Strict verification
  makes signatures **non-malleable** (no second valid signature for a
  message/key), which — together with §4.3 — removes transaction malleability.
  *Why Ed25519:* deterministic, fast (~70k verify/s/core), small, no ECDSA `S`
  malleability, no secp256k1 dependency, already in the tree.
- **Public-key hash (pkh):** `pkh = BLAKE3("Veltris/pkh/1" ‖ pubkey32)` → 32 bytes.
  Outputs lock to a `pkh`; the spender reveals the pubkey at spend time.
- **Scriptless P2PKH (see §9 for why no VM):** an output is spendable iff the
  spending input supplies a `pubkey` with `BLAKE3("Veltris/pkh/1" ‖ pubkey) == pkh`
  **and** a valid Ed25519 signature over the input's sighash (§4.4).
- **Address encoding (wallet-layer only; consensus never parses addresses):**
  **Bech32m** (BIP-350) with:
  - HRP = `vltr` (future mainnet), `tvltr` (frozen testnet);
  - `witness_version`-style version = **0** (the P2PKH-Ed25519 output type);
  - program = the 32-byte `pkh`, `convertbits(8→5)`.
  Bech32m gives a strong checksum, case-insensitivity, and no ambiguous
  characters. Consensus stores `(output_type u8, pkh[32])`; the address string is a
  reversible human encoding of `(version, pkh)`.

## 4. Transaction format

### 4.1 Canonical serialization (v1)

```text
offset  size  field
0       4     version        u32 LE  (== TX_VERSION == 1)
4       4     input_count    u32 LE  (>= 1)
        --- input_count × Input (136 bytes each) ---
        4     output_count   u32 LE  (>= 1)
        --- output_count × Output (41 bytes each) ---
        8     locktime       u64 LE  (absolute block height; see §4.5)
```

**Input (136 bytes):**
```text
0    32  prev_txid   32 bytes (internal order)      [coinbase: 32 zero bytes]
32   4   prev_index  u32 LE                          [coinbase: 0xFFFFFFFF]
36   32  pubkey      32 bytes Ed25519 public key     [coinbase: coinbase_data, see §6]
68   64  signature   64 bytes Ed25519 signature      [coinbase: 64 zero bytes]
132  4   sequence    u32 LE                          [coinbase: 0xFFFFFFFF]
```

**Output (41 bytes):**
```text
0    8   amount       u64 LE Stardust   (>= MIN_OUTPUT_STARDUST, <= MAX_SUPPLY_STARDUST)
8    1   output_type  u8                (0 = P2PKH-Ed25519; unknown => reject)
9    32  pkh          32 bytes          (BLAKE3 pubkey hash)
```

A transaction has exactly one canonical encoding. Decoders MUST reject any input
that is not exactly the implied length, has `version != 1`, `input_count == 0`,
`output_count == 0`, an unknown `output_type`, or trailing bytes.

### 4.2 Versioning policy

`version` MUST be `1`. New transaction shapes or new `output_type` values are a
**coordinated consensus upgrade** (a future spec version + activation height);
until then, unknown versions/types are rejected (fail closed). There is no
implicit forward compatibility.

### 4.3 Transaction identifiers (malleability solution)

Two ids, both `BLAKE3`-tagged:

- **`txid = BLAKE3("Veltris/txid/1" ‖ id_serialization)`** where
  `id_serialization` is the §4.1 serialization **with every input `signature`
  field replaced by 64 zero bytes**. `txid` is therefore independent of
  signatures. **UTXO references (`prev_txid`) use `txid`.** Because signatures are
  excluded, no third party can change a transaction's `txid` (segwit-style
  malleability fix), and this holds regardless of any signature-scheme quirk.
- **`wtxid = BLAKE3("Veltris/wtxid/1" ‖ full_serialization)`** over the complete
  §4.1 bytes (real signatures). **The block commits `wtxid`s (§5)**, so the exact
  signatures are part of block identity and the block is immutable once mined.

There is no separate witness serialization or weight discount; "witness" here just
means "the signature bytes are excluded from `txid`."

### 4.4 Sighash (single type: ALL)

Each non-coinbase input `i` signs `sighash_i = BLAKE3("Veltris/sighash/1" ‖ P)`
where `P` is:

```text
chain_id            u32 LE   (network magic — REPLAY PROTECTION across networks)
version             u32 LE
hashPrevouts        32       BLAKE3("Veltris/prevouts/1"  ‖ for-all-inputs(prev_txid‖prev_index))
hashSequences       32       BLAKE3("Veltris/sequences/1" ‖ for-all-inputs(sequence u32 LE))
hashOutputs         32       BLAKE3("Veltris/outputs/1"   ‖ for-all-outputs(Output 41 bytes))
input_index         u32 LE
this_prev_txid      32
this_prev_index     u32 LE
this_sequence       u32 LE
spent_amount        u64 LE   (amount of the UTXO being spent — binds value)
spent_output_type   u8
spent_pkh           32       (pkh of the UTXO being spent)
locktime            u64 LE
```

This is a BIP-143-style commitment to **all inputs, all outputs, this input, and
the spent value**, plus the **chain id**. Consequences: outputs/fees cannot be
altered without invalidating signatures; a signature cannot be replayed on another
input, another transaction, or another network; the spent amount is bound
(prevents value-confusion). Only `SIGHASH_ALL` exists — no flag matrix (fewer
footguns, one code path).

### 4.5 Locktime & sequence

- `locktime` is an **absolute block height** (never a timestamp — avoids
  dependence on the loosely-bounded header timestamp, keeping validation
  deterministic). A transaction is includable only in a block of `height ≥
  locktime`. `locktime == 0` means "no lock."
- A transaction with `locktime > 0` is only enforced if **at least one** input has
  `sequence != SEQUENCE_FINAL`; if every input is `SEQUENCE_FINAL`, `locktime` is
  ignored (matches Bitcoin's finality convention).
- `sequence` is committed by the sighash and **reserved**. Relative locktime
  (BIP-68-style, height-based) is **explicitly deferred** to a future version; in
  v1 `sequence` has no other consensus meaning. *Why include it now:* it is
  committed by signatures, so adding relative-locktime semantics later requires no
  new field.

## 5. Merkle tree & the header commitment

Leaves are the block's transactions' **`wtxid`s**, in block order (coinbase
first). Domain-separated, CVE-2012-2459-safe:

```text
leaf(i)  = BLAKE3("Veltris/merkle-leaf/1" ‖ wtxid_i)
node(l,r)= BLAKE3("Veltris/merkle-node/1" ‖ l ‖ r)
```

Tree build: start with the list of leaves. While the level has `> 1` element,
combine adjacent pairs with `node(l,r)`; if the level has an **odd** count, the
last element is **promoted unchanged** to the next level (it is **not**
duplicated). Leaf/node domain separation plus the mandatory duplicate-`wtxid`
rejection (§7 E3) make the classic "duplicate last hash" reorg/malleation attack
(CVE-2012-2459) impossible. A single-transaction block's root is
`leaf(coinbase_wtxid)`.

`merkle_root(body)` = the root above. **Consensus rule:** for a block at height
`h ≥ 1`, `header.merkle_root` MUST equal `merkle_root(body)`. Genesis (h=0) has no
body and `merkle_root == 0`.

```mermaid
graph TD
  H["Header (92B): merkle_root ──▶ commits body"] --> R["Merkle root (wtxids)"]
  R --> N1["node"]:::n
  N1 --> L0["leaf(coinbase wtxid)"]:::l
  N1 --> L1["leaf(tx1 wtxid)"]:::l
  classDef n fill:#334,stroke:#88a,color:#fff
  classDef l fill:#243,stroke:#6a6,color:#fff
```

## 6. Block body

```text
0   4   tx_count   u32 LE (>= 1 for h>=1)
    --- tx_count × Transaction (§4.1, full serialization incl. signatures) ---
```

- The **serialized body size MUST be ≤ `MAX_BLOCK_BODY_BYTES`**.
- `tx[0]` MUST be the **coinbase**; no other transaction may be a coinbase.
- Transactions after the coinbase appear in a **topological** order: any
  transaction that spends an output created earlier **in the same block** MUST
  appear after the creating transaction. The order is otherwise the miner's choice
  and is fixed by the Merkle root.
- **Empty block behavior:** a height `≥ 1` block is never truly empty — it always
  contains the coinbase (`tx_count ≥ 1`). The genesis (h=0) alone has no body.
- The body is transmitted separately from the header (the frozen P2P is
  header-first; a body/`getdata` message is a later implementation phase). Its
  integrity is verified by recomputing `merkle_root` and comparing to the header.

### 6.1 Coinbase transaction

- Exactly one input, with `prev_txid = 0³²`, `prev_index = COINBASE_PREV_INDEX`,
  `signature = 0⁶⁴`, `sequence = SEQUENCE_FINAL`.
- The 32-byte `pubkey` field is repurposed as **`coinbase_data`**: bytes `0..8`
  MUST equal the block **height as `u64` LE** (BIP-34-style height binding); bytes
  `8..32` are free (extranonce / miner tag). Height binding guarantees each
  height's coinbase has a distinct `txid`, so duplicate-coinbase (BIP-30) is
  impossible.
- Outputs are ordinary P2PKH outputs paying the miner.
- **Reward rule:** `Σ(coinbase output amounts) ≤ block_subsidy(height) +
  total_fees`, where `total_fees = Σ over non-coinbase txs (Σinputs − Σoutputs)`.
  A coinbase claiming **more** than `subsidy + fees` makes the block **invalid**
  (fail closed). Claiming **less** permanently forgoes the remainder (it is never
  minted) — this can only *reduce* supply below the cap.
- **Subsidy:** `block_subsidy(0) = 0`; for `h ≥ 1`, `era = (h − 1) /
  HALVING_INTERVAL_BLOCKS`; `block_subsidy(h) = 0` if `era ≥ 64` else
  `INITIAL_SUBSIDY_STARDUST >> era`. (Identical to `types::block_reward_stardust`.)
  *Amended later:* `block_subsidy(h)` is also `0` for every `h > FINAL_SUBSIDY_HEIGHT`
  (940,000) — see the Consensus Amendment at the top of this document.
- **Maturity:** a coinbase output created at height `h` is spendable only in blocks
  of `height ≥ h + COINBASE_MATURITY` (100). *Why:* a coinbase in a later-orphaned
  block must not have already been spent into the surviving chain.

## 7. UTXO model & block validation

### 7.1 UTXO set

The **UTXO set** is the authoritative economic state: a map
`outpoint → coin`.

```text
outpoint = (txid[32], index u32)
coin     = { amount u64, output_type u8, pkh[32], height_created u64, is_coinbase bool }
```

- **Creation:** each output `j` of an accepted transaction `tx` creates
  `(txid(tx), j) → coin`.
- **Spending:** an input consuming `(prev_txid, prev_index)` **removes** that
  entry.
- **Persistence / minimal trusted state:** the set is fully reconstructible by
  replaying every block body from genesis through §7.3 — nothing about it is
  trusted that cannot be recomputed (same philosophy as the frozen store). On-disk
  layout is implementation-defined; the *logical contents* and any hashing of them
  are fixed here.
- **Pruning:** spent entries are removed. A node MAY prune block bodies older than
  `MAX_REORG_DEPTH` once buried, but MUST retain the UTXO set and enough recent
  bodies + undo data to reorg within that window (§12).
- **Lookup / duplicate detection:** `outpoint` is unique by construction (unique
  `txid` × index). Duplicate `txid` creation is impossible (coinbase: height-bound;
  non-coinbase: a duplicate `txid` needs identical inputs, which are already spent).

### 7.2 Economic block-validation pipeline (in order; fail closed on the first violation)

Runs **after** the frozen §17 header validation has accepted the header (PoW,
ASERT, MTP, linkage, cumulative work). Let `h = header.height (≥ 1)` and `S` be the
UTXO set at the parent.

- **E1** Body decodes canonically; `size ≤ MAX_BLOCK_BODY_BYTES`; `tx_count ≥ 1`.
- **E2** `tx[0]` is a valid coinbase (§6.1), incl. `coinbase_data[0..8] == h`; no
  other transaction is a coinbase.
- **E3** Every transaction decodes canonically (§4.1). No two transactions share a
  `txid` or a `wtxid`.
- **E4** Recompute `merkle_root` (§5) over the `wtxid`s; it MUST equal
  `header.merkle_root`.
- **E5** For each **non-coinbase** transaction, in block order, against `S`
  as modified by earlier transactions in this block:
  1. every input's `outpoint` exists in `S` and is unspent;
  2. no `outpoint` is spent twice within the block;
  3. if the spent coin `is_coinbase`, then `h ≥ coin.height_created +
     COINBASE_MATURITY`;
  4. `BLAKE3("Veltris/pkh/1" ‖ input.pubkey) == coin.pkh`;
  5. `Ed25519.verify_strict(sighash_i, input.signature, input.pubkey)` passes
     (§4.4);
  6. locktime satisfied (§4.5): if `locktime > 0` and any input non-final, require
     `h ≥ locktime`;
  7. each output `amount ∈ [MIN_OUTPUT_STARDUST, MAX_SUPPLY_STARDUST]` and
     `output_type` known;
  8. `Σinputs ≥ Σoutputs` (no value creation); `fee = Σinputs − Σoutputs`;
  9. apply: remove consumed coins, add created coins (`is_coinbase = false`,
     `height_created = h`).
- **E6** `total_fees = Σ fee`. Validate the coinbase reward (§6.1):
  `Σ(coinbase outputs) ≤ block_subsidy(h) + total_fees`. Apply coinbase outputs as
  coins (`is_coinbase = true`, `height_created = h`).
- **E7** **All** amount arithmetic uses **checked** addition; any overflow ⇒
  invalid. All coin amounts `≤ MAX_SUPPLY_STARDUST`.
- **E8** Maintain cumulative issuance `I += Σ(coinbase outputs actually created)`;
  invariant `I ≤ MAX_SUPPLY_STARDUST` (guaranteed by the schedule and E6, plus a
  hard check).

A block failing any step is rejected in full; `S` is left at the parent
(atomic apply). Validation is a pure function of `(parent UTXO set, block bytes)`.

```mermaid
graph LR
  P["parent UTXO set S"] --> V{"E1..E8"}
  B["block body"] --> V
  V -->|all pass| S2["child UTXO set S'"]
  V -->|any fail| X["reject; keep S"]
```

### 7.3 Replay determinism

Re-executing E1–E8 over the same block sequence from genesis always yields the
**identical** UTXO set, `txid`s, `wtxid`s, Merkle roots, cumulative issuance, and
tip. There is no clock, randomness, or map-iteration dependence in validation (the
UTXO set is addressed by `outpoint`; block order is fixed by the Merkle root).

## 8. Fees & dust

- **Fee** = `Σinputs − Σoutputs` per non-coinbase transaction; MUST be `≥ 0`. Fees
  are collected only by the coinbase (E6). Issuance counts subsidy only, never
  fees (fees recirculate existing coins).
- **Consensus dust** = `MIN_OUTPUT_STARDUST = 1`: zero-value outputs are forbidden
  (they would bloat the UTXO set at no cost). Economic-dust filtering (outputs too
  small to be worth spending) is **relay policy**, not consensus, so the threshold
  is not frozen into consensus where it could never be changed.
- **No minimum-fee consensus rule.** A zero-fee transaction is consensus-valid;
  relay/mempool policy MAY require a minimum fee. Fees are a market, not a rule.

## 9. Script model — intentionally omitted

Veltris v1 has **no scripting virtual machine**. Outputs use one fixed locking
form (P2PKH-Ed25519, §3). *Rationale:*

- **Attack surface & determinism:** a script VM is historically the largest
  consensus-bug and DoS surface (quadratic sighashing, resource exhaustion,
  non-determinism across implementations). A fixed form gives **O(1)** validation
  per input and one trivially-deterministic code path.
- **"Every rule exists because consensus requires it":** a spendable chain needs
  authentication of spends, not a general computer.

**Trade-off:** no multisig, hash-locks, timelock-scripts, or covenants in v1.
These are added by a **future versioned upgrade** (new `output_type` values and/or
a constrained, non-Turing-complete predicate language) at an activation height,
without invalidating v1 coins. Alternatives considered: a full Bitcoin-style Script
(rejected: complexity/DoS), Miniscript-only (rejected: still needs the VM),
account/nonce model à la Ethereum (rejected: departs from UTXO determinism and the
project's PoW/UTXO goals).

## 10. Double-spend, replay, orphans

- **Double-spend:** an `outpoint` exists once and is removed when spent (E5.1); a
  block spending the same `outpoint` twice is invalid (E5.2); two chains spending
  it are resolved by fork choice (§12).
- **Replay protection:** cross-network via `chain_id` in the sighash (§4.4);
  intra-chain because a spent `outpoint` is gone (a signed spend cannot be
  re-applied) and `txid`s are unique (§7.1).
- **Orphans:** a block whose parent is unknown is **retained in a bounded pool**
  and **never applied** to state until it connects to the active chain; if evicted
  it is simply re-requested later. (Pool sizing is an implementation/P2P concern;
  consensus only requires that unconnected blocks never mutate state.)

## 11. Block weight / size rules

- One rule: **serialized body ≤ `MAX_BLOCK_BODY_BYTES` (1 MB)**. There is no
  witness discount (no segwit weighting) because signatures are not discounted.
- The size cap subsumes a sigop limit: each input is ≥ 136 bytes, so a 1 MB block
  holds `< 7’353` inputs ⇒ `< 7’353` Ed25519 verifications per ~150 s — trivial.
  No separate sigop counter is required.

## 12. Chain reorganization

- **Fork choice:** the active chain is the **valid** chain (every block passes §17
  + E1–E8) with the **greatest cumulative PoW work** (`chain_work`), ties broken by
  first-seen. Remote claimed work is never trusted; work is recomputed locally
  (inherited from the frozen layer).
- **Reorg = disconnect then connect.** To switch from tip `A` to a higher-work
  valid tip `B`: find the common ancestor; **disconnect** `A`'s blocks back to it
  in reverse order; then **connect** `B`'s blocks forward, each fully re-validated
  by E1–E8. If any `B` block is invalid, **abort and keep `A`** (fail closed).
- **UTXO rewind (undo data).** Disconnecting a block reverses E5/E6 using per-block
  **undo data**: (a) remove the coins the block created; (b) restore the coins the
  block consumed (with their original `amount/output_type/pkh/height_created/is_coinbase`).
  Undo data is derivable by re-execution but stored per block for efficient rewind.
  Logical semantics are fixed here; storage layout is implementation-defined.
- **Coinbase maturity (100) protects reorgs:** a coinbase cannot be spent within
  100 blocks, so a reorg shallower than maturity can never orphan a block whose
  coinbase was already spent on the surviving side.
- **Maximum reorg:** consensus imposes **no** finality depth (finality is
  subjective). Operationally, nodes retain undo data + bodies for
  `MAX_REORG_DEPTH = 1000`; a deeper reorg requires re-sync from an archival peer.
  This is a resource policy, not a consensus rule, so honest nodes always converge
  on the highest-work valid chain.

```mermaid
graph TD
  G["genesis (h0, no body)"] --> A1 --> A2 --> A3["tip A (work=WA)"]
  A1 --> B2 --> B3 --> B4["tip B (work=WB > WA)"]
  A3 -. "disconnect A3,A2 (rewind UTXO)" .-> A1
  A1 == "connect B2..B4 (validate E1..E8)" ==> B4
```

## 13. Consensus invariants (MUST always hold)

1. **Money conservation:** for every block, `Σ(coinbase outputs) ≤
   block_subsidy(h) + total_fees`; for every non-coinbase tx, `Σinputs ≥ Σoutputs`.
2. **Supply cap:** cumulative issuance `≤ MAX_SUPPLY_STARDUST`, ever.
3. **No premine:** genesis mints nothing; issuance begins at the height-1 coinbase.
4. **UTXO uniqueness:** every `outpoint` is created at most once and spent at most
   once; no duplicate `txid`/`wtxid` within a block.
5. **Header commitment:** `header.merkle_root == merkle_root(body)` for `h ≥ 1`.
6. **Coinbase maturity:** no coinbase output is spent before `+100` blocks.
7. **Deterministic validation & replay:** identical block sequence ⇒ identical
   UTXO set, `txid`s, `wtxid`s, Merkle roots, issuance, and tip.
8. **Authenticated spends:** every non-coinbase input carries a strict-valid
   Ed25519 signature over its correct sighash by the key hashing to the spent
   `pkh`.
9. **No overflow / bounded amounts:** all amounts in `[1, MAX_SUPPLY_STARDUST]`;
   all sums checked; overflow ⇒ reject.
10. **Fail closed:** unknown version/`output_type`, non-canonical encoding,
    body/root mismatch, or any unmet precondition ⇒ reject.

## 14. Security review

| Rule | Why it exists | Attack prevented | Implementation risk | Testing requirement |
|---|---|---|---|---|
| Fixed LE encoding, one form | determinism | encoding-malleability, consensus splits | off-by-one field offsets | round-trip + reject non-canonical/trailing/short vectors |
| `txid` excludes signatures | stable refs | third-party tx malleability breaking child txs | forgetting to zero sigs in id-serialization | assert `txid` invariant under sig change; child-spend across malleated parent |
| `wtxid` in Merkle | block immutability | swapping signatures post-mine | leaf/node tag mixups | root recompute; tamper-a-sig ⇒ root changes |
| Ed25519 `verify_strict` | authenticate spends, non-malleable sigs | forgery, `S`/cofactor malleability | using non-strict verify | reject non-canonical S, small-order keys, wrong-key sigs |
| Sighash ALL + spent value | commit whole tx + value + input | fee/output tampering, value confusion | wrong preimage field order | golden sighash vectors; per-field mutation ⇒ invalid |
| `chain_id` in sighash | network separation | cross-network replay | using wrong magic | same tx invalid under a different magic |
| Merkle domain sep + no-dup + promote-odd | tree integrity | CVE-2012-2459 duplicate-tx reorg/malleation | duplicating odd node | duplicate-tx block rejected; odd/even trees |
| UTXO single-spend + undo | value integrity | double-spend, reorg corruption | rewind ordering bugs | apply/rewind/reapply ⇒ identical set; double-spend rejected |
| Coinbase height-bind (BIP34) | unique coinbase `txid` | duplicate coinbase (BIP30) | not enforcing bytes `0..8` | wrong-height coinbase rejected |
| Coinbase maturity 100 | reorg safety | spending a soon-orphaned reward | off-by-one at boundary | spend at `h+99` invalid, `h+100` valid |
| Reward ≤ subsidy+fees | conservation | inflation via coinbase | fee summation overflow | over-claim rejected; exact-claim accepted; overflow rejected |
| Subsidy schedule/cap | fixed emission | inflation beyond 42M | halving/era off-by-one | reward at era boundaries; cap-exhaustion ⇒ 0 (*cap amended to 40M; see the Consensus Amendment*) |
| No script VM | minimal surface | script-DoS, quadratic hashing, non-determinism | scope creep | fuzz decoder; ensure no interpreter path exists |
| Body size cap | DoS bound | oversized-block resource exhaustion | counting witness vs id bytes | max-size accept, +1 reject |
| Dust `≥ 1` | UTXO-set hygiene | zero-value output spam | confusing with relay dust | zero-value output rejected |
| Checked arithmetic | safety | overflow-driven value creation | native `+` slipping in | overflow vectors near `u64::MAX`/cap |
| Fail-closed defaults | safety | ambiguous acceptance | permissive fallbacks | every enum/length boundary rejects |

Testing overall MUST include: canonical-encoding round-trips and adversarial
malformed vectors; golden `txid`/`wtxid`/Merkle/sighash vectors; a UTXO
apply/rewind/reapply determinism property; independent-implementation
cross-checks of every hash; and a replay-determinism harness (re-execute a chain,
identical state) analogous to the existing frozen `frozen_store` replay and
`frozen_soak` engine.

## 15. Report — architecture, rationale, alternatives, trade-offs, open questions

### Architecture overview
A **UTXO** value layer with a **scriptless P2PKH-Ed25519** locking rule sits atop
the unchanged frozen VeltrisHash header chain. The header's `merkle_root` becomes
a BLAKE3, domain-separated commitment to the block body's transaction `wtxid`s.
Emission follows the pre-existing 100-VLTR / 210k-halving / 42M-cap schedule. *Superseded: emission now completes exactly 40,000,000 VLTR at height 940,000 — see the Consensus Amendment.*
Everything is fixed-width, one-canonical-encoding, BLAKE3-hashed, and validated as
a pure function `(parent UTXO set, block) → child UTXO set`, mirroring the frozen
layer's "recompute, never trust" and "fail closed" ethos.

### Rationale for major decisions
- **UTXO over accounts:** deterministic, parallel-verifiable, matches PoW norms and
  the project's replay-determinism goal; no global nonce state.
- **Ed25519, strict:** vendored, fast, deterministic, non-malleable; avoids a
  secp256k1 dependency and ECDSA `S` handling.
- **BLAKE3 everywhere, tagged:** one hash family with the frozen PoW/storage;
  domain tags remove cross-context collisions; no SHA-256 length-extension traps.
- **Scriptless:** smallest possible consensus surface for a spendable chain.
- **Segwit-style `txid`:** kills transaction malleability structurally, independent
  of the signature scheme.
- **BIP143 sighash + chain_id:** binds value and network; single ALL type.
- **Fixed-width, no varints:** exactly one encoding, trivially deterministic,
  consistent with the 92-byte header.

### Alternatives considered / rejected
Account model (determinism/goal mismatch); secp256k1/ECDSA (dependency, `S`
malleability); double-SHA256 (slower, length-extension folklore); CompactSize
varints (multiple-encoding risk); full Script VM or Miniscript (DoS/complexity);
consensus min-fee and high consensus dust (freezes economics that belong in
policy); timestamp-based locktime (non-determinism).

### Trade-offs
No multisig/timelock-scripts/covenants in v1 (added later via versioned output
types); 32-byte `pkh` and 136-byte inputs are larger than a 20-byte/compact design
(chosen for uniformity and full 256-bit domains); 1 MB blocks cap throughput
(ample at 150 s spacing; revisitable via a future upgrade); no consensus finality
depth (objective fork choice; operational `MAX_REORG_DEPTH` retention instead).

### Unresolved / operational (for the implementation phase, not consensus gaps)
1. **Activation:** the header-only P99 frozen-testnet mined `merkle_root = 0`
   blocks (a transport rehearsal, not value history). Economics require bodies at
   `h ≥ 1`. **Recommendation:** launch economics on a **fresh economic testnet**
   (same bodyless genesis identity is fine) rather than activating at a height on
   the header-only chain. Final choice is operational.
2. **On-disk UTXO/undo layout and a body/`getdata` P2P message** are implementation
   design (a later phase); their *logical* contents/serialization are fixed here.
3. **Mainnet parameters** (HRP `vltr`, mainnet magic/genesis) remain **Unset** and
   out of scope — no mainnet genesis is created in this phase.
4. **Future upgrades** (relative locktime via `sequence`; richer `output_type`s)
   are anticipated by the format but deliberately unspecified in v1.

These are deployment decisions; the **consensus rules above are complete and
frozen** — an engineer can implement the full economic layer from this document.
