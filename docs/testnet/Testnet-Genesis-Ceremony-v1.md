# Veltris Frozen Testnet — Genesis Ceremony — v1

**Status: readiness document (Phase 95). No testnet genesis is generated here.**
The frozen VeltrisHash public testnet has its **own** genesis, produced by the
same frozen procedure as mainnet
([`docs/launch/Genesis-Ceremony-v1.md`](../launch/Genesis-Ceremony-v1.md)) with
the **testnet magic** substituted and an **independent** testnet timestamp and
nonce. No timestamp is chosen, no nonce is searched, and no genesis hash is
computed in this phase.

---

## 1. What differs from the mainnet ceremony

Only the **network magic** and the **independently-chosen launch values**:

| Field | Testnet | Mainnet |
|---|---|---|
| Magic (PoW preimage prefix) | `0x564C5454` ("VLTT", LE `54 54 4C 56`) | `0x564C544D` ("VLTM", LE `4D 54 4C 56`) |
| Genesis timestamp | own, chosen for testnet launch | own, chosen for mainnet launch |
| Genesis nonce | own, smallest valid nonce | own, smallest valid nonce |
| Genesis hash | own VeltrisHash digest | own VeltrisHash digest |

Everything else is byte-for-byte identical to the mainnet ceremony: the 92-byte
header (`height=0 | prev=0x00*32 | merkle=0x00*32 | timestamp | nbits=0x1F080000 |
nonce`), `seed = BLAKE3(LE32(0x564C5454) ‖ header)`,
`H = VeltrisHash(seed, 16 MiB, 2^19)`, and validity `be256(H) <= 2^243`.

Because the magic differs, the testnet genesis identity can never equal the
mainnet genesis identity (proven by `tests/testnet_isolation.rs`).

---

## 2. Procedure

Follow the 16 public steps of the mainnet ceremony
([`Genesis-Ceremony-v1.md`](../launch/Genesis-Ceremony-v1.md) §2) with these
substitutions:

- Use the **testnet magic** `0x564C5454` everywhere the mainnet ceremony uses
  `0x564C544D`.
- Choose an **independent testnet timestamp** (a public, announced instant; it
  need not — and must not — equal the mainnet timestamp).
- Run the **testnet nonce search** (`veltris-genesis-search --network testnet
  --timestamp <T> --start-nonce 0`), taking the **smallest valid nonce**
  (`Genesis-Search-Procedure-v1.md` §4). Testnet may be re-launched with a fresh
  timestamp if operationally required (testnet coins have no value), but each
  launch still uses a public timestamp and a from-zero, smallest-valid-nonce
  search — never a private pre-search or a chosen-later nonce.

The **prohibitions** of the mainnet ceremony apply unchanged: no private
pre-searching, no timestamp mutation mid-search, no skipped/random nonce ranges,
no later-valid-nonce selection, no silent source changes, no hidden optimized
code, no unpublished parameters, and — critically — **no reuse of the legacy
SHA-256 testnet genesis, of devnet/beta genesis, or of the mainnet genesis**.

---

## 3. Artifacts (produced at testnet launch, not now)

```
docs/testnet/
    testnet-genesis-search-record.json   (VLTT magic; own timestamp/nonce/hash)
    testnet-genesis-header.hex
    testnet-genesis-hash.txt
    testnet-genesis-transcript.txt
```

These do **not** exist yet. Verification uses the same two-verifier procedure as
mainnet ([`Genesis-Verification-Guide-v1.md`](../launch/Genesis-Verification-Guide-v1.md))
with the testnet magic; the record must show `decoded_target_hex = 0008…`,
`proof_digest_le_or_eq_target = true`, and `no_smaller_nonce_confirmed = true`.

---

## 4. Independence guarantees

- The testnet genesis hash is distinct from mainnet's (different magic → different
  preimage → different digest).
- The testnet chain shares **no ancestor** with mainnet, devnet, or beta.
- No balances, work, or state migrate from any other network into the testnet;
  the testnet genesis has no coinbase, no premine, and no output.
- Retargeting begins at testnet height 1 from the testnet genesis anchor, using
  the identical frozen ASERT (`Genesis-Definition-v1.md` §9–§10).
