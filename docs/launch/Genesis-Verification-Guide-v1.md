# Veltris Genesis Verification Guide — v1

**Status: readiness document (Phase 94).** How **any** party independently
reconstructs and verifies the mainnet genesis result once the public ceremony
([`Genesis-Ceremony-v1.md`](Genesis-Ceremony-v1.md)) has produced a
`GENESIS_TIMESTAMP` and `GENESIS_NONCE`. Nothing is reconstructed here — no launch
value exists yet.

The result is authoritative **only** because it is reproducible from the published
commit and timestamp by verifiers who did not run the search.

---

## 1. Two independent verifiers

### Verifier A — production Rust implementation

Rebuild the tagged source (`Genesis-Ceremony-v1.md` step 15) and recompute:

```
header  = CanonicalHeader { height:0, prev_hash:[0;32], merkle_root:[0;32],
                            timestamp:GENESIS_TIMESTAMP, nbits:0x1F080000,
                            nonce:GENESIS_NONCE }
serialized = header.serialize()                         // 92 bytes
H       = block_validation::header_pow_hash(0x564C544D, &serialized,
                                            &VeltrisHashParams::recommended())
valid   = pow_compare::hash_meets_target(&H, decode_compact_target(0x1F080000, 2^243))
```

(Equivalently `genesis::build_launch_genesis(GENESIS_TIMESTAMP, GENESIS_NONCE)`,
whose `serialized`, `digest`, `digest_be256`, `target`, and `valid` fields must
equal the published record.) Verifier A confirms:

- the serialized header equals `genesis-header-mainnet.hex`;
- `H` equals `genesis-hash-mainnet.txt`;
- `be256(H) <= 2^243`;
- the canonical nonce is the smallest valid nonce (re-scan `[0, GENESIS_NONCE]`).

### Verifier B — independent reconstruction

Verifier B MUST NOT reuse the production serializer or BLAKE3-input construction.
It independently:

1. **Serializes** the 92-byte header from the field/offset table
   (`Genesis-Definition-v1.md` §4.2) with a hand-written little-endian writer
   (the technique of `tests/header_validation_reference.rs` /
   `tests/genesis_framework_reference.rs`).
2. **Constructs the BLAKE3 input** independently as `LE32(0x564C544D) ‖ header`
   (4 + 92 = 96 bytes) and computes the 32-byte seed with an independent BLAKE3
   (a different BLAKE3 library/language, e.g. a Python/Go/JS implementation).
3. **Interprets** the digest big-endian and compares `be256(H) <= 2^243` with an
   independent big-integer (base-256 byte array), not the production `U256`.

**Production `VeltrisHash` may be reused for the memory-hard core only if clearly
disclosed** in the verification report: reimplementing the 16 MiB memory-hard hash
independently is out of scope, so Verifier B is an independent check of the
**serialization, seed construction, digest interpretation, and target
comparison**, not a cryptographically independent hash. This limitation MUST be
stated explicitly; Verifier B must never be described as a fully independent
VeltrisHash. (An independent VeltrisHash reimplementation, if later produced, is
the strongest form and should be added as Verifier C.)

Verifiers A and B MUST agree byte-for-byte on the serialized header, the seed, and
the digest `H`.

---

## 2. Environment and build recording

Each verifier records, in the transcript (`genesis-transcript-mainnet.txt`):

- **Clean build:** built from a fresh checkout of the tagged commit with no local
  modifications (`git status` clean; `git rev-parse HEAD` = published commit).
- **Toolchain:** `rustc --version --verbose` and `cargo --version` (exact
  versions and commit hashes).
- **Operating system:** OS name/version/architecture.
- **CPU features:** whether AES-NI (`aes`/`sse2`) was used, captured from the
  runtime feature detection.
- **Portable-vs-AES equivalence:** run the VeltrisHash backend-equivalence checks
  (`aes_ni_matches_software`, `software_and_hardware_paths_agree_on_every_vector`)
  and record that both backends produce the identical digest, so the AES-NI
  optimization did not change the result.
- **Artifact hashes:** `sha256` of the built `veltris-genesis-search` binary (if
  used), `src/veltrishash.rs`, `Genesis-Definition-v1.md`, and the search-record
  template.
- **Exact command transcript:** every command run, verbatim, with output.

---

## 3. Final record validation

The published `genesis-search-record-mainnet.json` MUST:

- validate against the frozen `genesis-search-record` schema (all previously-null
  launch fields now populated; frozen fields unchanged from the template);
- carry the same `source_commit_hash` that both verifiers built from;
- contain `canonical_header_hex`, `blake3_seed_hex`, `veltrishash_digest_hex`,
  `digest_be256_u256_hex`, `decoded_target_hex = 0008…`, and
  `proof_digest_le_or_eq_target = true`;
- set `no_smaller_nonce_confirmed = true` with the covered `[0, GENESIS_NONCE]`
  ranges;
- have `cpu_result_digest_hex == independent_result_digest_hex == veltrishash_digest_hex`.

A verification passes only when at least two verifiers, on at least two clean
builds (different machines/OS/CPU where possible), reproduce the identical header
and identical `H`, and every field of the record matches.

---

## 4. What a verifier must reject

- Any header length other than 92 bytes, or any trailing byte.
- Any non-zero `prev_hash` or `merkle_root`, any `nbits ≠ 0x1F080000`, any
  `height ≠ 0`.
- A digest with `be256(H) > 2^243`.
- A nonce that is not the smallest valid nonce (a smaller valid nonce would make
  the published one non-canonical).
- Any magic other than `0x564C544D` for mainnet, or any reuse of a devnet/beta
  genesis hash.
- A record whose `source_commit_hash` does not match the tagged, published commit,
  or a build with a dirty working tree.
