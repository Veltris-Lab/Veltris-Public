# Veltris Genesis Definition — v1 (PRE-LAUNCH FROZEN)

**Status: PRE-LAUNCH FROZEN.** Ratified Phase 91A.2 (design/documentation phase).
Every genesis **construction rule** below is frozen. Only four values are
**intentionally left as launch-time blanks**, to be filled by the frozen
procedure of §9–§10 at public launch:

- `GENESIS_TIMESTAMP`
- `GENESIS_NONCE`
- the resulting serialized 92-byte genesis-header hex
- the resulting canonical genesis hash

**Change-control rule (normative):** Filling those four blanks *by the frozen
procedure* is **not** a specification change and requires no new version. Changing
**any other field or rule** in this document — header layout, serialization,
merkle rule, prev-hash/merkle constants, PoW preimage, target constants, or
network magic — **requires a new consensus-spec version**. This document does not
yet claim a canonical genesis hash; none exists until the launch procedure runs.

No production Rust code was changed to produce or ratify this document. No
timestamp was chosen, no nonce searched, and no genesis hash computed.

Scope of authority: `Veltris-Consensus-Spec-v1.1` governs where it already
decides; this document freezes the genesis values that spec §15/§19 explicitly
deferred. The Phase 91A.2 contradiction audit (§0) confirms no frozen consensus
rule is contradicted.

---

## 0. Contradiction audit (Phase 91A.2, Part A)

Cross-checked against `Veltris-Consensus-Spec-v1.1` (§1, §3–§6, §15, §17, §19),
`Genesis-Consensus-Freeze.md`, `G-01-PoW-Decision.md`, `VeltrisHash-v1.md`, and
the current `types.rs`/`network.rs`. **No contradiction with a frozen consensus
rule was found that would require changing an earlier frozen decision.** Three
items resolve explicitly-deferred or non-consensus material and are recorded here
rather than resolved silently:

| # | Item | Prior state | This document | Classification |
|---|---|---|---|---|
| A1 | Genesis `prev_hash` | spec §15: sentinel `"GENESIS"`, byte encoding **deferred to §19** ("serialization not yet fixed") | `32 × 0x00` (§6) | **Resolution of a deferred item**, not a contradiction — the byte encoding was never frozen. The sentinel concept (a genesis marker distinct from any real digest) is preserved. |
| A2 | VeltrisHash seed derivation | `VeltrisHash-v1.md` §4.5 two-stage key/seed over a field subset (omits `nBits`) — an **explicitly NON-CONSENSUS reference** | header-only `seed = BLAKE3(magic ‖ header)` (§7) | **Supersedes a non-consensus reference.** `VeltrisHash-v1.md` §4.5 and its §8 reference vectors remain stale and MUST be reconciled + re-frozen in a later phase (not editable here). Flagged as an open reconciliation item; not a frozen-rule contradiction. |
| A3 | Genesis `merkle_root` | current code `merkle_root_of([])` = `SHA256("")` = `e3b0c442…` (a routine output) | literal `32 × 0x00` frozen constant (§5) | **Implementation note for Phase 91B:** genesis MUST use the literal constant, not the empty-tree routine. The empty-tree routine is not a frozen consensus rule, so no contradiction. |

All other checked values agree exactly: header fields (spec §1), no version field
(spec §1 has none), `nbits=0x1F080000`→`2^243` (G-01, spec §15, Phase 87 tests),
`POW_LIMIT=2^243`, `MIN_TARGET=2^16`, `TARGET_SPACING=150`, `HALF_LIFE=3600`,
MTP `N=11`, `MAX_DRIFT=1800`, no premine/no transactions, mainnet PoW =
VeltrisHash. Because A1–A3 change no frozen decision, ratification proceeds.

---

## 1. Scope

This document defines, for **mainnet only**:

- the exact canonical block-header schema and its byte serialization;
- the merkle-root construction, including the empty-transaction case;
- the genesis previous-hash rule;
- the VeltrisHash proof-of-work preimage over a header;
- the digest→U256 interpretation and its link to the §7 comparison;
- the frozen genesis target constants;
- the objective policy for selecting the (still unchosen) launch timestamp;
- the deterministic nonce-search procedure (designed, **not executed**);
- the mainnet network constants, separated from consensus-critical fields.

Out of scope here (unchanged from spec §19): transaction format, txid, coinbase
rules, subsidy, signatures, P2P framing, storage/reorg. Where genesis has no
transactions, the transaction format does not affect genesis.

---

## 2. Inventory of existing definitions (Part A)

Legend for **Normative status**: **FROZEN** = fixed by spec v1.1 or a binding
decision record; **DEVNET** = current running behavior, not mainnet-normative;
**LEGACY** = SHA-256-era behavior to be replaced; **UNDECIDED** = not fixed
anywhere.

### 2.1 Consensus rules and constants

| Field / rule | Existing value / behavior | Source | Normative status | OK for mainnet? | Conflict |
|---|---|---|---|---|---|
| `MIN_TARGET` | `2^16` (nBits `0x03010000`) | `compact_target.rs:32` | FROZEN (spec §5, E-1) | Yes | — |
| Genesis `nbits` | `0x1F080000` | spec §15; Freeze doc | FROZEN (86A/G-01) | Yes | Not in code as a const |
| Genesis target / `POW_LIMIT` | `2^243` = `decode(0x1F080000)` | spec §15 | FROZEN | Yes | Not a named const in code |
| `TARGET_SPACING` | `150 s` | `asert.rs:75` | FROZEN (84B) | Yes | — |
| `HALF_LIFE` | `3600 s` | `asert.rs:77` | FROZEN (84B) | Yes | — |
| MTP span `N` | `11` | `types.rs:93` (`MEDIAN_TIME_SPAN`) | FROZEN (spec §3) | Yes | — |
| `MAX_DRIFT` | `1800 s` | `types.rs:97` (`MAX_FUTURE_DRIFT_SECS`) | FROZEN (spec §4) | Yes | — |
| Genesis `height` | `0` | spec §1/§15 | FROZEN | Yes | — |
| Transactions / premine | none / none | spec §15 | FROZEN | Yes | — |
| Mainnet PoW algorithm | **SHA-256** | `network.rs:233` | LEGACY | **No** | **Conflicts G-01 (VeltrisHash)** |
| Mainnet genesis PoW difficulty | `GENESIS_DIFFICULTY = 3` (leading zero hex digits) | `types.rs:41`, `network.rs:243` | LEGACY | **No** | **Conflicts nBits/target model (spec §5–§7)** |
| Mainnet genesis timestamp | `1_750_000_000` (placeholder) | `network.rs:179` | DEVNET placeholder | **No** | **Conflicts spec §15 "UNDECIDED / chosen at launch"** |
| Genesis nonce | (search result; not fixed) | — | UNDECIDED | — | Never specified |

### 2.2 Existing header, hash, merkle, preimage (byte-level)

| Item | Existing behavior | Source | Status |
|---|---|---|---|
| `Block` fields | `height:u64`, `prev_hash:String`, `timestamp:u64`, `nonce:u64`, `difficulty:u32`, `txs`, `hash:String` | `types.rs:578` | LEGACY (String-based) |
| `Header` fields | `height`, `previous_hash:String`, `hash:String`, `timestamp`, `difficulty:u32`, `nonce`, `tx_root:String` | `types.rs:559` | LEGACY; **no version field** |
| Legacy block hash | `SHA256("height\|prev_hash\|timestamp\|nonce\|difficulty\|merkle_root")` (pipe-delimited ASCII) | `types.rs:688` | LEGACY — non-canonical, delimiter-ambiguous |
| Legacy PoW check | `hash_meets_difficulty` = N leading zero **hex digits** | `types.rs:76` | LEGACY — not `be256(H) <= target` |
| Merkle parent | `SHA256(hex(left) ‖ hex(right))` (hashes hex **strings**) | `types.rs:469` | LEGACY — string-based, no domain sep |
| Merkle empty | `SHA256("")` = `e3b0c442…` | `types.rs:477` | LEGACY — not an all-zero constant |
| Merkle odd | duplicate last (Bitcoin-style) | `types.rs:486` | Keep (with hardening note) |
| VeltrisHash preimage | `key = BLAKE3(magic_LE4 ‖ height_LE8 ‖ prev_hash32 ‖ merkle_root32)`; `seed = BLAKE3(key ‖ ts_LE8 ‖ nonce_LE8)` | `veltrishash.rs:149–160` | FROZEN function, **but omits nBits** |
| VeltrisHash params (mainnet) | 16 MiB, `2^19` iterations (`recommended()`) | `veltrishash.rs:38,44,92` | FROZEN params; not wired to mainnet (mainnet=SHA-256) |
| Digest | 32 bytes; finalize `BLAKE3(acc ‖ BLAKE3(pad))` | `veltrishash.rs` | FROZEN |
| Digest→target comparison | Phase 88 `be256(H) <= target` (big-endian) | `pow_compare.rs` | FROZEN (spec §7) — **not** used by legacy check |

### 2.3 Four-way separation

1. **Frozen mainnet consensus rules:** MIN_TARGET, POW_LIMIT=2^243, genesis
   nBits=0x1F080000, TARGET_SPACING=150, HALF_LIFE=3600, N=11, MAX_DRIFT=1800,
   height 0, no premine, VeltrisHash as the PoW algorithm, §7 `be256(H)<=target`,
   §8 chain work, §10 ASERT.
2. **Current devnet/testnet behavior:** per-network magic/timestamp/ports;
   VeltrisHash on devnet/beta (reduced params); `difficulty:u32` leading-zero
   model.
3. **Legacy SHA-256 behavior:** mainnet+testnet map to `PowAlgorithm::Sha256`;
   pipe-delimited string block hash; string-hex merkle; leading-zero PoW check.
4. **Undecided launch parameters:** genesis timestamp, genesis nonce, and — the
   root cause — the *canonical byte serialization*, *PoW preimage over a header*,
   *merkle byte rule*, and *prev-hash byte rule* that turn the frozen fields into
   a single verifiable genesis hash.

---

## 3. Final header schema (Part B)

**FROZEN: a fixed-length 92-byte canonical header, no version field.**

Ratified (Part B). The following are frozen: **no version field; no
variable-length fields; no `serde`/`bincode`/JSON/native-struct serialization; no
omitted fields; no alternate serialization; no display-order byte reversal; all
integers little-endian; hashes serialized as their raw internal 32-byte values.**

**Why no version field:** the header is a *fixed* consensus artifact; there is no
in-band feature to negotiate at genesis. Forks are governed out-of-band by the
activation framework (G-14, keyed on `(network, rule, height)`), not by a header
version word; the existing header and the VeltrisHash preimage carry no version;
and a version field would add 4 bytes with no consumer and a second value to
re-vector. Omitting it removes an attack/ambiguity surface at zero cost.

**Why `height` stays in the header:** it lets §17.1 (`height == parent+1`) be
checked from the header alone, binds a block cryptographically to its chain
position (a block mined for height *h* cannot be replayed at height *h′*), and
matches both the current block model and the existing VeltrisHash preimage, which
already commits height. Removing it would save 8 bytes but weaken position-binding
and diverge from frozen structure — rejected.

Domain separation across networks is provided by `network_magic` inside the PoW
preimage (§7), not a header field.

| # | Field | Meaning | Width | Signed | Byte order | Bytes | Fixed? | In PoW preimage? | Genesis value |
|---|---|---|---|---|---|---|---|---|---|
| 1 | `height` | chain position | u64 | unsigned | little-endian | 8 | fixed | yes | `0` |
| 2 | `prev_hash` | parent identity (= parent VeltrisHash digest) | 32 bytes | — | internal order | 32 | fixed | yes | 32×`0x00` (§7 here) |
| 3 | `merkle_root` | commitment to transactions | 32 bytes | — | internal order | 32 | fixed | yes | 32×`0x00` (§5 here) |
| 4 | `timestamp` | Unix seconds, UTC, no leap seconds | u64 | unsigned | little-endian | 8 | fixed | yes | **UNDECIDED** (launch) |
| 5 | `nbits` | compact target (§5) | u32 | unsigned | little-endian | 4 | fixed | yes | `0x1F080000` |
| 6 | `nonce` | PoW search counter | u64 | unsigned | little-endian | 8 | fixed | yes | **UNDECIDED** (search) |

- **No `version`, no in-header `network_magic`, no algorithm id.** `network_magic`
  enters only the PoW preimage as a domain separator (§6), keeping the stored
  header purely the six consensus-identity fields.
- **`height` in the header:** retained (matches the existing model and the
  VeltrisHash preimage, which already commits height). See §14 for the trade-off.
- Total serialized length: **92 bytes.**

This is intentionally not Bitcoin's 80-byte header: Veltris commits `height`
(8B) and a 32-byte internal-order `prev_hash`/`merkle_root`, uses a `u64` nonce
(8B, not 4B), and omits a version word.

---

## 4. Canonical serialization (Part C)

### 4.1 Rules

- Every integer is **little-endian, fixed width** (matching the frozen
  VeltrisHash field encoding, `veltrishash.rs:149–160`).
- Hashes (`prev_hash`, `merkle_root`) are serialized in **internal (consensus)
  byte order** — the raw 32 bytes, *not* reversed. Display/logging may render
  big-endian hex per §7, but the serialized and hashed bytes are internal order.
- `nonce` width: **8 bytes** (u64). `timestamp` width: **8 bytes** (u64).
  `nbits` width: **4 bytes** (u32). `height` width: **8 bytes** (u64).
- Field order is exactly the table in §3 (height, prev_hash, merkle_root,
  timestamp, nbits, nonce).
- **Total header length is exactly 92 bytes.** A serialized header of any other
  length, or with any trailing bytes, is **non-canonical and MUST be rejected**.
  There are no variable-length fields, so there is exactly one valid encoding of
  a given header — alternate encodings cannot exist.
- Consensus bytes are defined by **this fixed layout only**. No `serde`,
  `bincode`, or JSON representation defines consensus bytes.

### 4.2 Field-offset table

| Offset | Length | Field | Encoding |
|---|---|---|---|
| 0 | 8 | `height` | u64 LE |
| 8 | 32 | `prev_hash` | 32 bytes, internal order |
| 40 | 32 | `merkle_root` | 32 bytes, internal order |
| 72 | 8 | `timestamp` | u64 LE |
| 80 | 4 | `nbits` | u32 LE |
| 84 | 8 | `nonce` | u64 LE |
| **92** | — | (end) | total length |

### 4.3 Symbolic example

```
header_bytes =
    LE64(height)      ‖   // 8
    prev_hash[0..32]  ‖   // 32, internal order
    merkle_root[0..32]‖   // 32, internal order
    LE64(timestamp)   ‖   // 8
    LE32(nbits)       ‖   // 4
    LE64(nonce)           // 8   -> 92 bytes
```

### 4.4 Concrete example (PLACEHOLDER timestamp and nonce)

Genesis with `height=0`, `prev_hash=0`, `merkle_root=0`, `nbits=0x1F080000`, and
**placeholder** `timestamp=0`, `nonce=0` (these two are *not* the launch values;
they exist only to make the byte layout unambiguous):

```
offset 0   height       : 00 00 00 00 00 00 00 00
offset 8   prev_hash    : 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
                          00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
offset 40  merkle_root  : 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
                          00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
offset 72  timestamp*   : 00 00 00 00 00 00 00 00      (* PLACEHOLDER = 0)
offset 80  nbits        : 00 00 08 1F                  (0x1F080000 little-endian)
offset 84  nonce*       : 00 00 00 00 00 00 00 00      (* PLACEHOLDER = 0)
```

Full 92-byte hex (placeholders starred above; `nbits` bytes `00 00 08 1f`):

```
0000000000000000
0000000000000000000000000000000000000000000000000000000000000000
0000000000000000000000000000000000000000000000000000000000000000
0000000000000000
0000081f
0000000000000000
```

This proves the format is complete and unambiguous. The digest of this
placeholder header is **not** computed here (no mining; timestamp/nonce unfrozen).

---

## 5. Transactions and merkle root (Part D)

**FROZEN: Option A — empty transaction list with the empty-merkle constant of 32
zero bytes.** `GENESIS_MERKLE_ROOT` is a **literal frozen constant**, not the
output of any empty-tree routine (see §0/A3): a conforming implementation MUST use
`0x00 * 32` directly and MUST NOT call a general `merkle_root_of([])`.

```
GENESIS_MERKLE_ROOT = 0x00 * 32
```

Justification: genesis carries no transactions (spec §15, no premine). An
all-zero root is the unambiguous "no transactions" sentinel, needs no txid or
transaction-format definition (both §19-out-of-scope), and cannot encode any
balance. It preserves: no premine, no privileged balance, no spendable output,
and deterministic reconstruction (the value is a constant).

Rejected alternatives:
- **B (nonspendable genesis message tx):** would require freezing the
  transaction format, txid, and coinbase rules — all out of scope — merely to
  carry a message. A message can instead live *outside* the header (§9). Adds
  attack surface (a "zero-issuance" tx still needs validation rules) for no
  consensus benefit.
- Current `SHA256("")` empty root: implementation-defined-looking and tied to the
  legacy string merkle; an explicit constant is clearer and self-documenting.

### 5.1 General merkle algorithm (NON-genesis blocks) — NOT FROZEN

**Status: NOT FROZEN — out of scope of this phase (Part D).** Genesis
reconstruction is **complete without it**, because the genesis root is the literal
frozen constant `32 × 0x00` (§5), independent of any tree routine. The general
non-genesis merkle construction remains undecided and is entangled with the
out-of-scope transaction format/txid (spec §19); it is **not** ratified here, and
nothing below freezes a general SHA-256 merkle algorithm. The sketch is retained
only as design context and **requires separate ratification** with the
transaction-format spec (leaves are txids):

- **Leaf:** the 32-byte `txid` (defined by the tx-format spec; out of scope here).
- **Internal node:** `SHA256(left32 ‖ right32)` over **raw 32-byte** values
  (not hex strings — this changes the legacy string merkle; see §12).
- **Odd level:** duplicate the last node (Bitcoin-style), **with the documented
  caveat** that the duplicate-last rule permits the CVE-2012-2459 style
  duplicate-subtree ambiguity; block validity elsewhere must reject duplicate
  txids. A future hardening option is a 1-byte domain tag on internal nodes.
- **Empty list:** `32 × 0x00` (the frozen `GENESIS_MERKLE_ROOT`).
- **Byte order:** internal order throughout.
- **Domain separation:** none in v1 beyond the leaf being a txid; a leaf/internal
  tag is an open hardening decision (§14).

Because genesis has zero transactions, only the empty-list rule is
consensus-relevant for Phase 91B.

---

## 6. Genesis previous hash (Part E)

**FROZEN: `prev_hash = 32 × 0x00`.**

```
GENESIS_PREV_HASH_BYTES = 0x00 * 32
```

Justification (not "because Bitcoin does it"): the block model and the frozen
VeltrisHash preimage both require `prev_hash` to be exactly **32 bytes**
(`veltrishash.rs:66`, `key_buf[12..44]`). The current textual sentinel
`"GENESIS"` is 7 ASCII bytes and does not fit the 32-byte field without an ad-hoc
padding or hashing rule — itself an unspecified encoding. An all-zero 32-byte
value is the natural "no parent exists" sentinel, is unambiguous, is trivially
canonical, and collides with no real block hash (a real VeltrisHash digest is
all-zero only with probability `2^-256`). It also makes genesis self-evident in
the serialized bytes. This **replaces** the `"GENESIS"` string (migration item,
§12).

---

## 7. VeltrisHash preimage and hash (Part F)

**Revised by Phase 91A.1 to a header-only preimage.** The block identity hash
`H` is the **VeltrisHash digest of the canonical header**, using the existing
VeltrisHash function (`veltrishash.rs::veltris_hash`) with mainnet parameters
**16 MiB, `2^19` iterations**. The memory-hard core (seed → scratchpad → RMW
dependency chain → finalize) is **unchanged**; only the *seed derivation* — how
header bytes map to the 32-byte seed — is specified here.

### 7.0 Why header-only, and why nBits needs no separate injection

`nBits` **MUST** be committed by the proof of work — not to stop a post-hoc
difficulty edit (§17.6 already forces `nbits == encode(asert(...))` before the
PoW check, at validation step 6), but because in this design the **block
identity equals the PoW digest** `H` (§7.2): `H` is simultaneously the value
§17.7 hashes the header to and the value §17.8 tests against the target. For that
identity to bind every header field, `H`'s preimage must include every header
field — `nBits` included. If `nBits` were outside the preimage, two headers
differing only in `nBits` would share an identity, breaking §17.7.

The current VeltrisHash seed derivation (VeltrisHash-v1.md §4.5) hashes a
*subset* of fields — `{magic, height, prev_hash, merkle_root}` into a key, then
`{timestamp, nonce}` into the seed — and **omits `nBits`**. Rather than patch
that construction by injecting `nBits` as a special extra field, the canonical
serialized header (§4) already contains `nBits` at offset 80. **Hashing the whole
header commits `nBits` for free.** A separate/explicit `nBits` mixing step
(recommended in the pre-91A.1 draft) is therefore **redundant** and is dropped.

### 7.1 Canonical preimage (exact bytes)

```
seed = BLAKE3(
      LE32(network_magic)     ‖   // 4   domain separator (NOT a header field)
      serialized_header[0..92]    // 92  the canonical header of §4 (contains nBits)
)                                       // BLAKE3 -> 32-byte seed   (96 bytes in)

scratchpad, RMW dependency chain, and finalize:
      unchanged from veltrishash.rs (16 MiB pad, 2^19 iterations,
      finalize = BLAKE3(acc ‖ BLAKE3(pad)))  ->  digest H : [u8; 32]
```

Equivalently, spelled out field-by-field (identical bytes, since the header is
the fixed layout of §4):

```
seed = BLAKE3( LE32(magic) ‖ LE64(height) ‖ prev_hash[32] ‖ merkle_root[32]
             ‖ LE64(timestamp) ‖ LE32(nbits) ‖ LE64(nonce) )
```

- **One canonical byte string drives everything.** The same 92-byte header (§4)
  is the block's serialization, its identity preimage, and (prefixed with the
  4-byte magic) the PoW seed. There is no second field list to keep in sync, and
  no field can be silently omitted — the whole header is hashed.
- **Two-stage key/seed collapsed to one BLAKE3.** The prior `per_block_key`/`seed`
  split provided no security or mining benefit (the 16 MiB scratchpad, not the
  ~96-byte BLAKE3, dominates every nonce attempt by ~5 orders of magnitude);
  BLAKE3 of the concatenation is as collision-resistant as the nested form and
  has no length-extension weakness. The domain-separation intent of §4.5
  (magic + tip-binding fields + tx commitment) is fully preserved because all of
  those fields are in the header + magic.
- **Domain separator:** `network_magic` (mainnet `0x564C544D` = "VLTM"), LE, as
  the first 4 bytes — the existing convention. Cross-network separation without
  placing magic in the stored header.
- **No hidden state, no platform-native serialization, no serde.** Every input
  byte is either a canonical header field (§4) or the frozen 4-byte magic.
- **Number of rounds / parameters:** 16 MiB scratchpad, `2^19` iterations
  (mainnet `recommended()`), fixed.

### 7.2 Digest interpretation and link to §7

- Output byte order: the 32-byte digest is consumed **big-endian** as a `U256`,
  i.e. `be256(H)` with `H[0]` most significant — exactly Phase 88
  (`pow_compare::digest_to_u256`).
- Validity: `be256(H) <= decode(nbits)` (§7), using Phase 87 `decode` and Phase
  88 comparison. For genesis, `decode(0x1F080000) = 2^243`, so a valid genesis
  digest satisfies `be256(H) <= 2^243`.
- The block's canonical **identity** = `H` (the digest). Children set
  `prev_hash = H` (internal order). Display uses big-endian hex (§7).

This makes the block hash, the header hash (§17.7), and the PoW hash (§17.8) the
**same** value — one VeltrisHash evaluation, consistent with the frozen §7
comparison.

---

## 8. Mainnet genesis target constants (Part G)

Frozen (verified against the Phase 87 implementation — see `compact_target.rs`
tests at lines 208/345/374 and `tests/compact_target_reference.rs:163`):

```
GENESIS_NBITS = 0x1F080000
decode(0x1F080000) = m << (8*(e-3)),  e=0x1F=31, m=0x080000=2^19
                   = 2^19 << (8*28) = 2^19 << 224 = 2^243
POW_LIMIT   = 2^243        (= genesis target, spec §15)
MIN_TARGET  = 2^16         (spec §5, E-1)
```

- Canonical: mantissa `m = 2^19 ∈ [2^16, 2^24)`, exponent `31 ≥ 3` → passes §13.
  `encode_compact_target(2^243) = 0x1F080000` (Phase 87 roundtrip, injective).
- **Genesis target and POW_LIMIT are permanently identical by definition**
  (spec §15: "POW_LIMIT is defined to equal the genesis target: no block may ever
  be easier than genesis"). They are the same constant; POW_LIMIT is *not* an
  independent parameter. Any future genesis-target change would change POW_LIMIT
  identically — but genesis is immutable once launched, so this is fixed forever.

---

## 9. Timestamp-selection policy (Part H)

**The timestamp is not chosen here.** Objective rule for choosing it later, such
that it cannot be quietly backdated or privately pre-mined:

1. `genesis_timestamp` MUST be the Unix time (UTC seconds) of an **announced,
   public launch instant**, published before the fact.
2. It MUST be **no earlier** than the publication timestamp of the final tagged
   source release that fixes this genesis definition (so no one can claim a
   genesis older than the code that defines it).
3. It MUST be **no later** than the public start of genesis mining.
4. It MUST be **frozen and published before any nonce search begins** (§10) — the
   search runs against a fixed, public timestamp, so no private search can have
   preceded the public timestamp.
5. It SHOULD be accompanied by a **human-readable public launch message** (e.g.
   a headline of the day), committed **outside the hashed header** (see below),
   so the timestamp's "no earlier than" property is publicly auditable.

**Message placement recommendation:** carry the launch message as an
**out-of-header public artifact** (release notes / the search record of §10),
*not* as an in-header field and *not* as a genesis transaction. Reasons: it keeps
the header fixed-length and free of variable data; it avoids requiring the
(out-of-scope) transaction format; and the message's audit value comes from being
public and timestamped, which the search record provides. (If an *in-chain*
commitment is later desired, the decision matrix §14 lists the nonspendable-tx
alternative and its cost.)

This rule makes backdating detectable: the genesis timestamp cannot predate the
public release, and the nonce search is public and post-timestamp.

---

## 10. Nonce-search procedure (Part I) — designed, NOT executed

**No search is run in this phase.** The launch timestamp is not yet frozen, so no
private search may begin (§9.4).

Design:

- **Nonce width:** `u64` (matches the header and preimage).
- **Timestamp during search:** **fixed** at the frozen launch timestamp; the
  timestamp MUST NOT be incremented during the search (that would let a searcher
  quietly move the timestamp, defeating §9). Only the nonce varies.
- **Starting nonce:** `0`.
- **Increment order:** strictly increasing by 1 (`0, 1, 2, …`), globally.
- **Thread / GPU partitioning:** deterministic disjoint striding — thread/lane
  `k` of `M` tries nonces `≡ k (mod M)`; the **accepted** nonce is the **smallest**
  `nonce` for which `be256(VeltrisHash(header_with_nonce)) <= 2^243`, regardless
  of which lane found it. CPU and GPU MUST agree bit-for-bit on
  `VeltrisHash` (the existing implementation guarantees this), so the smallest
  valid nonce is independent of hardware and thread count.
- **Nonce exhaustion:** if `u64` is exhausted without a hit (astronomically
  unlikely at target `2^243`, expected work ≈ `2^13` hashes), the procedure
  FAILS and MUST NOT silently roll the timestamp; a new launch timestamp would be
  chosen publicly per §9 and the search restarted. (Documented for completeness;
  not expected to occur.)
- **Deterministic reproducibility:** given the frozen header fields (including
  the fixed timestamp), the accepted nonce is a pure function of the header and
  is reproducible by anyone.

**Required search record (to be produced in the launch phase, not now):**

- exact source commit hash defining this genesis;
- complete header fields (height, prev_hash, merkle_root, timestamp, nbits, nonce);
- serialized 92-byte header hex;
- timestamp (and its public justification per §9);
- nonce;
- `nbits` and decoded target `2^243`;
- VeltrisHash digest `H` (hex, big-endian display);
- `be256(H)` as a U256;
- explicit proof that `be256(H) <= 2^243`.

---

## 11. Mainnet network constants (Part J)

Separated from consensus-critical genesis fields. Values below are the current
code values; classification indicates where each belongs.

| Constant | Current value | Classification | In hashed header? |
|---|---|---|---|
| Network id (`chain_id`) | `"veltris-mainnet"` | wire-protocol | no |
| Network magic | `0x564C544D` ("VLTM") | wire-protocol **and** consensus (PoW domain sep) | **only in PoW preimage** |
| Default P2P port | `9533` | wire-protocol | no |
| Default RPC port | `8845` | wallet/UI + ops | no |
| Default explorer port | `8850` | wallet/UI | no |
| Coin name | `"Veltris"` | wallet/UI | no |
| Ticker | `"VLTR"` | wallet/UI | no |
| Protocol version | (handshake exists; negotiation policy OPEN, G-16) | wire-protocol | no |
| User-agent string | (not consensus) | wallet/UI | no |
| Address prefixes | (tied to signature/address scheme; OPEN) | wallet/UI | no |

**Only `network_magic`** touches the hashed genesis — and deliberately, as the
PoW domain separator (§7). No other networking constant is in the header.

### 11.1 Mainnet network magic — exact bytes (FROZEN, Part F)

```
MAINNET_MAGIC (u32) = 0x564C544D          // ASCII "VLTM" read big-endian
serialized little-endian (LE32)           = 4D 54 4C 56
```

The PoW preimage (§7) begins with exactly these four bytes: `4D 54 4C 56`, then
the 92-byte header. Verified against `network.rs::network_magic` and confirmed
distinct from every other network (no collision):

| Network | magic (u32) | ASCII | LE prefix bytes |
|---|---|---|---|
| Devnet | `0x564C5444` | "VLTD" | `44 54 4C 56` |
| Beta | `0x564C5442` | "VLTB" | `42 54 4C 56` |
| Testnet | `0x564C5454` | "VLTT" | `54 54 4C 56` |
| **Mainnet** | **`0x564C544D`** | **"VLTM"** | **`4D 54 4C 56`** |

All four `u32` values and all four LE prefixes are distinct, so a header valid on
one network produces a different seed (hence a different digest and identity) on
another — cross-network replay/precompute is prevented. This matches the existing
network-definition decision; the mainnet magic is safely decided and is frozen.

### 11.2 Devnet / mainnet separation (FROZEN position, Part I)

- Existing SHA-256 chains are **devnet / private-beta history only**.
- Mainnet genesis starts a **new chain**; existing devnet/beta blocks are **not**
  valid mainnet ancestors.
- There is **no in-chain SHA-256→VeltrisHash activation**, **no conversion or
  migration of accumulated work**, **no shared genesis hash**, and **no
  expectation that devnet/beta wallet balances carry to mainnet**.
- **Public testnet SHOULD receive a fresh VeltrisHash genesis** under this same
  canonical serialization and PoW preimage, but with its **own** network magic
  (`0x564C5454` "VLTT", LE `54 54 4C 56`) and its own launch timestamp/nonce — so
  testnet and mainnet share the construction rules but never the genesis identity.
  This is documented, **not implemented** here.
- The SHA-256→VeltrisHash transition and any devnet/beta reset (register item
  N-6) are operational actions for Phase 91B / launch, not consensus migrations.

---

## 12. Compatibility with current code (Part K) — migration-impact table

No Rust files were edited in this phase. Phase 91B (implementation) must reconcile
the current code to the frozen definition above, which requires:

| Area | Current | Target (FROZEN here) | Change class |
|---|---|---|---|
| Mainnet PoW algorithm | `Mainnet => Sha256` (`network.rs:233`) | VeltrisHash (16 MiB, 2^19) | **Consensus-breaking**; needs activation/reset |
| Genesis difficulty model | `difficulty:u32` leading-zero count | `nbits:u32` compact target + `be256(H)<=target` | **Consensus-breaking**; header + validation rewrite |
| Block/header hash | `SHA256("h\|prev\|ts\|nonce\|diff\|root")` string | VeltrisHash over 92-byte canonical header | **Consensus-breaking** |
| `prev_hash` type | `String` (`"GENESIS"` sentinel) | 32 bytes; genesis = 32×0x00 | Type + serialization change |
| Merkle | `SHA256(hex(l)‖hex(r))` strings; empty=`SHA256("")` | raw-byte merkle; empty=32×0x00 | **Consensus-breaking** for non-empty; genesis unaffected beyond the constant |
| VeltrisHash preimage | two-stage key/seed over a field subset; omits `nbits` | header-only seed `BLAKE3(magic ‖ header)`; commits `nbits` (§7.1) | **Invalidates existing VeltrisHash reference vectors**; re-vector required |
| Header `version` | none | none (unchanged) | none |
| Nonce width | `u64` | `u64` (unchanged) | none |
| Display vs consensus hash order | hex of internal bytes | internal order hashed; big-endian hex display (§7) | Clarification; align display |
| Devnet/testnet genesis | placeholders; per-network magic/ts/ports | keep devnet/testnet as-is; only mainnet is defined here | Isolated |
| `POW_LIMIT`/`GENESIS_NBITS` consts | absent | add named consts (single canonical location) | Additive |
| Mainnet genesis timestamp | `1_750_000_000` placeholder | UNDECIDED until launch (§9) | Remove placeholder before launch |
| N-6 (devnet/beta reset) | existing chains | retarget + PoW change invalidate them; **reset, not migrate** | Operational |

These are large, consensus-breaking changes; Phase 91B must treat the mainnet
path as a fresh definition, not a migration of the SHA-256 devnet path.

---

## 13. Status of decisions

The genesis **construction** is frozen (§0, §16). The following were decisions
during design and are now **resolved/frozen**: header-only PoW preimage (§7, no
separate `nBits` injection), no version field (§3), all-zero prev-hash/merkle
constants (§5/§6), out-of-header launch message (§9/§14 D7), and the
mainnet/testnet magic separation (§11). What remains genuinely open:

**Launch-time blanks (filled by the frozen procedure, not a spec change):**

1. **Launch timestamp** — deliberately unset (§9).
2. **Genesis nonce** — depends on (1); search designed, not run (§10).
   Consequently the serialized header hex and the canonical genesis hash also
   remain unproduced until the launch procedure runs.

**Deferred to later phases (do not block genesis reconstruction):**

3. **General (non-genesis) merkle byte rule** — NOT frozen (§5.1); entangled with
   the out-of-scope txid/transaction format. Genesis (empty root) is a literal
   constant and needs no general rule.
4. **`VeltrisHash-v1.md` §4.5 reconciliation** — update its seed derivation to the
   header-only form and re-freeze its (non-consensus) §8 reference vectors.
5. **Merkle domain-separation / duplicate-txid hardening** — deferred with (3).
6. **SHA-256→VeltrisHash activation / devnet reset** — an operational action for
   Phase 91B / launch (§11.2, §12; register item N-6), not a consensus migration.

No canonical mainnet genesis hash exists until blanks 1–2 are filled by the §9/§10
procedure.

---

## 14. Decision matrix (Part M)

For each open choice: options, implications, and a recommendation. The **recommended
complete configuration** is collected in §15.

### D1 — Version field in header
- **A. No version field (recommended).** Sec: fine — forks gated by height (G-14)
  and domain-separated by magic. Compat: matches existing header/preimage (no
  change). Complexity: lowest. **Recommend A.**
- **B. Add `u32 version`.** Sec: marginal forward-compat signal. Compat: changes
  header length (→96B) and the preimage; re-vector. Complexity: higher, no
  current consumer.

### D2 — Empty merkle: constant vs commitment tx
- **A. Empty list + `32×0x00` constant (recommended).** Sec: no tx surface,
  clearly no premine. Compat: no tx-format dependency. Complexity: lowest.
  **Recommend A.**
- **B. Nonspendable genesis tx.** Sec: adds validation surface for a
  zero-issuance tx. Compat: requires freezing tx format/txid/coinbase (out of
  scope). Complexity: high.

### D3 — Genesis prev_hash
- **A. `32×0x00` (recommended).** Sec: unambiguous no-parent sentinel; `2^-256`
  collision. Compat: fits the 32-byte preimage field cleanly. **Recommend A.**
- **B. Hash of `"GENESIS"` / other sentinel.** Sec: equivalent. Compat: needs an
  extra ad-hoc encoding rule; no benefit. Complexity: higher.

### D4 — Nonce width
- **A. `u64` (recommended).** Matches header/preimage; ample search space; CPU/GPU
  parity already assumes u64. **Recommend A.**
- **B. `u32`.** Would need timestamp-rolling on exhaustion, which conflicts with
  §9's fixed-timestamp rule. Rejected.

### D5 — Height in header
- **A. Include `height` (recommended).** Matches existing model + preimage; makes
  §17.1 self-checkable from the header; binds a block to its position. **Recommend A.**
- **B. Omit height (derive from position).** Smaller header; but diverges from the
  existing preimage and current code, and removes a self-contained height
  commitment. Rejected for continuity.

### D6 — Network/domain separation in VeltrisHash
- **A. `network_magic` as PoW-preimage domain separator only (recommended).**
  Cross-network replay protection without polluting the stored header. Matches
  existing VeltrisHash. **Recommend A.**
- **B. Put magic in the serialized header.** Redundant (derivable from network);
  enlarges header. Rejected.

### D7 — Genesis message commitment
- **A. Out-of-header public message in the launch/search record (recommended).**
  Audit value from public timestamping; no header/tx-format impact. **Recommend A.**
- **B. In-chain nonspendable commitment.** Requires tx format; adds surface.
  Available later if desired; not needed for launch integrity.

### D8 — nBits commitment mechanism (resolved by Phase 91A.1)
- **A. Header-only preimage: `seed = BLAKE3(magic ‖ canonical_header)` (recommended).**
  `nBits` is committed because it is header offset 80 — no separate injection.
  Sec: identical to B (commits every header field + magic). Compat: one canonical
  serialization for storage, identity, and PoW. Complexity: lowest — no second
  field list. Test vectors: re-frozen (unavoidable, see D8 note). **Recommend A.**
- **B. Explicit injection: add `LE32(nbits)` to the `per_block_key` of the §4.5
  two-stage schedule.** Sec: identical to A. Compat/complexity: keeps a
  field-subset enumeration separate from the header serialization (two things to
  keep in sync). Test vectors: also re-frozen. No measurable benefit over A.
- **Note:** both A and B change the current seed derivation, so the existing
  (non-consensus) VeltrisHash reference vectors are re-frozen either way; that
  cost is a consequence of committing `nBits` at all, not of choosing A vs B. The
  memory-hard core is untouched in both.

**User-judgment items that genuinely remain:** effectively only the *approval*
of D1/D2/D3/D8 defaults, and the eventual **launch timestamp**. The `nBits`
commitment mechanism is now resolved (D8-A, header-only). Everything else has a
low-risk recommended default above.

---

## 15. Recommended complete configuration

```
Header (92 bytes, LE integers, internal-order hashes, no version):
  height:u64=0 | prev_hash:32B=0x00*32 | merkle_root:32B=0x00*32
  | timestamp:u64=<LAUNCH, §9> | nbits:u32=0x1F080000 | nonce:u64=<SEARCH, §10>

Constants:
  GENESIS_NBITS       = 0x1F080000
  GENESIS_TARGET      = POW_LIMIT = 2^243      (permanently identical)
  MIN_TARGET          = 2^16
  GENESIS_PREV_HASH   = 0x00 * 32
  GENESIS_MERKLE_ROOT = 0x00 * 32              (empty tx list)
  TARGET_SPACING = 150 s ; HALF_LIFE = 3600 s ; N = 11 ; MAX_DRIFT = 1800 s
  Mainnet PoW = VeltrisHash, 16 MiB scratchpad, 2^19 iterations
  Mainnet magic = 0x564C544D ("VLTM")  (PoW domain separator only)

PoW (header-only preimage, §7; nBits committed via the header, no injection):
  seed = BLAKE3( LE32(magic) ‖ canonical_header[0..92] )   // header contains nBits
  H    = VeltrisHash(seed-derived pad, 16MiB, 2^19)        : [u8;32]
  valid iff  be256(H) <= 2^243                (Phase 87 decode + Phase 88 compare)

Block identity = H ; children set prev_hash = H (internal order); display big-endian hex.

UNSET until launch: timestamp (§9), nonce (§10), and therefore the canonical
genesis hash.
```

---

## 16. Ratification checklist

**Construction rules — RATIFIED (Phase 91A.2):**

- [x] Header schema (§3) and 92-byte serialization (§4) — frozen.
- [x] `GENESIS_PREV_HASH = 0x00*32` (§6) and `GENESIS_MERKLE_ROOT = 0x00*32` (§5) —
      frozen literal constants.
- [x] Header-only PoW preimage `seed = BLAKE3(magic ‖ header)` (§7, D8-A) —
      frozen; `nBits` committed via the header, no separate injection.
- [x] Mainnet PoW = VeltrisHash (16 MiB, 2^19) and digest interpretation (§7) —
      frozen; `be256(H) <= 2^243`.
- [x] Genesis fixed fields (§8): height 0, `nbits 0x1F080000`, target/POW_LIMIT
      `2^243`, MIN_TARGET `2^16`, no txs/coinbase/premine — frozen.
- [x] General (non-genesis) merkle rule — **explicitly deferred** (§5.1); genesis
      is complete regardless because its root is a literal constant.
- [x] Mainnet network magic bytes `4D 54 4C 56` (§11.1) — frozen, collision-free.
- [x] Devnet/mainnet separation position (§11.2) — frozen; fresh mainnet chain,
      no migration; testnet gets its own fresh VeltrisHash genesis.
- [x] Timestamp-selection policy (§9) and nonce-search procedure (§10) — frozen
      *procedure* (the values they produce are the launch blanks below).
- [x] Contradiction audit (§0) — no frozen consensus rule contradicted.

**Launch-time blanks — intentionally OPEN (filled by the frozen procedure, not a
spec change):**

- [ ] `GENESIS_TIMESTAMP` — publicly selected and published per §9.
- [ ] `GENESIS_NONCE` — smallest valid nonce from the §10 search (starts after the
      timestamp is public).
- [ ] Serialized 92-byte genesis-header hex — produced once the two above are set.
- [ ] Canonical genesis hash `H` — produced by the search; verified `be256(H) <=
      2^243`, independently re-derived, and cross-language reproduced; recorded in
      the §H search record.

**Follow-up reconciliation (later phase, not this document):**

- [ ] Update `VeltrisHash-v1.md` §4.5 to the header-only seed derivation and
      re-freeze its §8 reference vectors (§0/A2).

The construction is frozen. Only the four launch blanks remain, and filling them
by the frozen procedure is not a specification change.
