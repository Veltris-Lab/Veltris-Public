# Signature Authorization Implementation Status — Phase 104

Implements the **cryptographic authorization** portion of
[`Economic-Consensus-v1.md`](Economic-Consensus-v1.md) — the canonical sighash
(§4.4), Ed25519 ownership verification (§3), and the per-input authorization rules
E5.4/E5.5 of §7.2 — in [`src/authorization.rs`](../../src/authorization.rs), wired
into the Phase-103 UTXO state transition via a new
[`crate::utxo::apply_block_authorized`](../../src/utxo.rs).

It **does not** change header serialization, block-body serialization, `txid`,
`wtxid`, the Merkle rules, or the UTXO state semantics. A block accepted here now
carries every **non-economic** consensus rule; the coinbase reward ceiling (§6),
issuance cap (§8), coinbase maturity spending (E5.3), and header↔body Merkle check
(E4) remain later phases.

## Implemented rules

| Rule | Spec | Where |
|---|---|---|
| Public-key hash `BLAKE3("Veltris/pkh/1" ‖ pubkey)` | §3, E5.4 | `authorization::pubkey_hash` |
| Sighash sub-digests `prevouts`/`sequences`/`outputs` | §4.4 | `authorization::TxSighashCache` |
| Canonical sighash preimage (`Veltris/sighash/1`) | §4.4 | `authorization::sighash` |
| Chain-id (network magic) binding — replay protection | §4.4, §10 | `authorization::sighash` |
| Ed25519 **strict** verification | §3, E5.5 | `authorization::verify_input_authorization` |
| Canonical public-key parse (reject bad points) | §3 | `VerifyingKey::from_bytes` |
| Canonical signature `S` (reject `S ≥ ℓ`) | §3 | `authorization::signature_s_is_canonical` |
| Per-input authorization, typed errors | §7.2 E5.4/E5.5 | `authorization::AuthError` |
| Integration into the atomic state transition | §7.2 | `utxo::apply_block_authorized` |

### Sighash design (§4.4)

`sighash_i = BLAKE3("Veltris/sighash/1" ‖ P)`, where `P` is the fixed-width,
little-endian preimage:

```
chain_id            u32 LE   (network magic — REPLAY PROTECTION)
version             u32 LE
hashPrevouts        32       BLAKE3("Veltris/prevouts/1"  ‖ ∀inputs(prev_txid ‖ prev_index))
hashSequences       32       BLAKE3("Veltris/sequences/1" ‖ ∀inputs(sequence u32 LE))
hashOutputs         32       BLAKE3("Veltris/outputs/1"   ‖ ∀outputs(amount u64 ‖ output_type u8 ‖ pkh 32))
input_index         u32 LE
this_prev_txid      32
this_prev_index     u32 LE
this_sequence       u32 LE
spent_amount        u64 LE   (binds the value of the coin being spent)
spent_output_type   u8
spent_pkh           32
locktime            u64 LE
```

This is a BIP-143-style commitment to **all** inputs, **all** outputs, **this**
input, and the **spent value**, plus the **chain id**. Consequences (each has a
negative test): outputs/fees cannot be altered without invalidating the signature;
a signature cannot be replayed on another input, another transaction, or another
network; the spent amount is bound (no value-confusion). Only `SIGHASH_ALL` exists
— one code path, no flag matrix. The three sub-digests are computed **once per
transaction** ([`TxSighashCache`]) and reused across its inputs. The 41-byte output
preimage is byte-identical to [`crate::block_body`] serialization; this module
never re-defines the byte format.

## Authorization flow (per non-coinbase input)

`verify_input_authorization(tx, cache, input_index, spent_amount,
spent_output_type, spent_pkh, chain_id)`:

1. `input_index` in range, and the input is **not** a coinbase input (else
   [`AuthError::AuthorizationIncomplete`] — a safety sentinel, never a normal
   path);
2. the spent coin's `output_type` is P2PKH-Ed25519 (else
   [`AuthError::UnsupportedSighash`]);
3. **ownership (E5.4):** `BLAKE3("Veltris/pkh/1" ‖ input.pubkey) == spent_pkh`
   (else [`AuthError::PubkeyHashMismatch`]);
4. the revealed pubkey is a canonical Ed25519 point (else
   [`AuthError::MalformedPublicKey`]);
5. the signature scalar `S` is canonical, `S < ℓ` (else
   [`AuthError::MalformedSignature`]);
6. **authenticity (E5.5):** `verify_strict(sighash_i, signature, pubkey)` passes
   (else [`AuthError::SignatureVerificationFailed`]).

## Validation order (block level)

`apply_block_authorized` runs the **identical** Phase-103 pipeline with the
authorization step inserted after successful UTXO resolution, matching the phase
brief's suggested order:

1. structural / coinbase placement (E2);
2. per transaction: transaction-local duplicate-input; **locktime** (E5.6, §4.5);
3. per input: **UTXO lookup** (E5.1/E5.2, forward-reference/topological); then
   **ownership + signature** (E5.4/E5.5) **before** any state mutation; then spend;
4. **amount calculations** (E5.7 range, E5.8 `Σin ≥ Σout`, fee) with checked
   arithmetic;
5. output creation (E5.9), overwrite/duplicate-outpoint prevention;
6. build undo, return the outcome.

Because a valid block must satisfy **every** rule, the exact reporting order does
not change the accept/reject decision; it only determines which error is surfaced
first for a multiply-invalid transaction. For a block whose signatures are all
valid, `apply_block_authorized` returns a `child`/`undo`/`total_fees`
**byte-identical** to `apply_block`'s (a dedicated test asserts this) — the state
transition is unchanged; only the accept/reject gate is stricter. The result
reports [`ValidationLevel::FullTransactionAuthorization`] and
`unverified_inputs == 0`.

## Error model (typed, no panics, never collapsed)

- **State** failures (the Phase-103 set) stay [`UtxoError`], surfaced as
  `BlockAuthError::State`.
- **Authorization** failures are a distinct [`AuthError`] carried in
  `BlockAuthError::Authorization { tx_index, input_index, source }` — never
  collapsed into a generic validation error, and always attributed to the exact
  transaction/input.

`AuthError` variants: `UnsupportedSighash`, `PubkeyHashMismatch`,
`MalformedPublicKey`, `MalformedSignature`, `SignatureVerificationFailed`,
`AuthorizationIncomplete`.

### Note on `MalformedSignature` vs `SignatureVerificationFailed`

The signature field is fixed at 64 bytes, and the vendored `ed25519-dalek` v2
`Signature::from_bytes(&[u8;64])` is **infallible** (it stores `R‖S` verbatim);
non-canonical encodings are rejected inside `verify_strict`. To provide the
distinct **malformed-signature** classification the brief asks for — without ever
endangering consensus — this implementation adds an explicit **canonical-`S`
check** (`S < ℓ`, RFC 8032) that runs *before* `verify_strict`:

- a non-canonical `S` (`S ≥ ℓ`) is classified as `MalformedSignature`;
- a structurally-canonical but wrong signature (or non-canonical `R`, small-order
  point) is classified as `SignatureVerificationFailed` by `verify_strict`.

`verify_strict` remains the **sole authority** over accept/reject — it also rejects
`S ≥ ℓ`. The `S`-check only *labels* such a reject; a wrong `ℓ` constant could at
most mis-label, never accept a bad signature. A valid Ed25519 `S` is always `< ℓ`,
so the check can never reject a genuine signature (guarded by
`real_signatures_are_never_flagged_malformed`, which signs 64 messages and asserts
none are flagged, and `order_boundary_is_non_canonical`).

## Tests

**`src/authorization.rs` (21 tests):** positive (single/multi-input authorize,
deterministic sighash, repeated verification); negative (wrong key → pkh mismatch,
signature by wrong key, modified output/spent-amount/locktime/input-order/
output-order/chain-id/version, malformed public key, non-canonical-`S`
signature, unsupported output type, coinbase input, out-of-range index);
`S`-classifier safety (real signatures never flagged, order-boundary
non-canonical); and locked golden vectors.

**`src/utxo.rs` (9 new authorized-path tests, 32 total):** valid authorized block
accepts **and matches the unsigned transition** byte-for-byte; multi-input
authorized spend; authorized apply→disconnect identity; authorized replay
determinism; **bad signature rejected atomically** (parent unchanged);
pubkey-hash mismatch classified (not collapsed); wrong chain-id rejected as replay;
a state error stays a `State` error (authorization does not mask economic rules);
and the regression `signatures_do_not_change_txid_but_change_wtxid`.

## Golden vectors (locked in `src/authorization.rs`)

Fixture: signing key seed = `7`; spend of `(0x22×32, 0)` worth `1000` Stardust
paying `900` to `pkh = 0x55×32`; `chain_id = 0x564C5454` (frozen testnet). Ed25519
signing is deterministic (RFC 8032), so the signature is stable.

| Value | Hex |
|---|---|
| public key | `ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c` |
| pubkey hash | `53d50a25d075df6f825ac44fca1877c5117d44bda11f7cd5427137461e6c00d2` |
| sighash (input 0) | `210c5bb718a4a6718000dd444bf5ffdb6437d8deb31be04b39ad388fb2e8a61d` |
| signature | `29401945accef83351cfca55fd54824807b086ebd3dbb294d2cd20d4e0876abb`<br>`72331c687eccba433475c00cd07a92be3639d4fb6e37719380e69f570d568101` |

## Explicitly deferred (NOT validated here)

- **Coinbase reward ceiling** `Σcoinbase ≤ subsidy + fees` (E6) and the **issuance
  cap** (E8) — need the subsidy schedule wiring; a later phase.
- **Coinbase maturity spending** (E5.3) — the `is_coinbase`/`height_created`
  metadata is stored (Phase 103); the spend-time `h ≥ height_created + 100` check is
  a later phase.
- **Header↔body Merkle check** (E4) — belongs to the block-connection layer.
- **Persistence, chain-reorg integration, mempool, wallet, RPC, body networking,
  and the public economic testnet.**
