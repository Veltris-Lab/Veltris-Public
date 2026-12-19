//! Transaction authorization: the canonical sighash and Ed25519 ownership
//! verification (Economic-Consensus-v1 §3, §4.4, and §7.2 steps E5.4/E5.5).
//!
//! **Phase 104 scope.** This module proves *ownership* of every spent UTXO. It
//! consumes the Phase-102 canonical transaction types ([`crate::block_body`])
//! **without changing their serialization** and provides:
//!
//! - the frozen sighash preimage (`Veltris/sighash/1`, §4.4) with its three
//!   sub-digests (`prevouts`/`sequences`/`outputs`);
//! - `pubkey_hash` = `BLAKE3("Veltris/pkh/1" ‖ pubkey)` (E5.4);
//! - strict Ed25519 verification (`verify_strict`, §3) with canonical public-key
//!   and signature checks;
//! - a per-input authorization function returning a **typed** [`AuthError`].
//!
//! It performs **no** state transition — [`crate::utxo::apply_block_authorized`]
//! calls into here inside its per-input step. Economic rules (coinbase reward
//! ceiling §6, issuance cap §8, coinbase maturity §E5.3) remain later phases.

use ed25519_dalek::{Signature, VerifyingKey};

use crate::block_body::{OUTPUT_TYPE_P2PKH_ED25519, Transaction};

// Domain-separation tags (spec §2). Hashed as `TAG ‖ payload`.
const TAG_SIGHASH: &[u8] = b"Veltris/sighash/1";
const TAG_PREVOUTS: &[u8] = b"Veltris/prevouts/1";
const TAG_SEQUENCES: &[u8] = b"Veltris/sequences/1";
const TAG_OUTPUTS: &[u8] = b"Veltris/outputs/1";
const TAG_PKH: &[u8] = b"Veltris/pkh/1";

/// The Ed25519 group order ℓ = 2²⁵² + 27742317777372353535851937790883648493,
/// little-endian (RFC 8032 §5.1). A canonical signature's scalar `S` satisfies
/// `0 ≤ S < ℓ`. [`VerifyingKey::verify_strict`] already enforces this; this
/// constant is used **only to classify** a non-canonical `S` as
/// [`AuthError::MalformedSignature`] rather than a generic verification failure.
///
/// It can never reject a *valid* signature — a real `S` is always `< ℓ` (asserted
/// by [`tests::real_signatures_are_never_flagged_malformed`]) — and even if this
/// constant were wrong, `verify_strict` remains the sole authority over
/// accept/reject, so consensus validity does not depend on it.
const ED25519_ORDER_LE: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0x4d, 0x14,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// A typed authorization failure (spec §3, §4.4, E5.4/E5.5). Every distinct
/// reason has its own variant — authorization failures are **never** collapsed
/// into a generic validation error.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AuthError {
    /// The spent coin's `output_type` is not one this version knows how to
    /// authorize (only P2PKH-Ed25519 exists in v1; §3, §4.1). No sighash/spend
    /// rule is defined for it, so the spend cannot be authorized.
    UnsupportedSighash { output_type: u8 },
    /// `BLAKE3("Veltris/pkh/1" ‖ pubkey)` ≠ the spent coin's `pkh` — the revealed
    /// key does not own the coin (E5.4).
    PubkeyHashMismatch,
    /// The revealed 32-byte public key is not a canonical Ed25519 point (§3).
    MalformedPublicKey,
    /// The signature's `S` scalar is non-canonical (`S ≥ ℓ`) (§3, RFC 8032).
    MalformedSignature,
    /// `verify_strict` rejected the signature: wrong signature, wrong key, or a
    /// non-canonical `R`/small-order point (§3, E5.5).
    SignatureVerificationFailed,
    /// An input reached authorization that cannot carry a signature (a coinbase
    /// input) or an out-of-range input index — a safety sentinel, never a normal
    /// spend path.
    AuthorizationIncomplete,
}

impl core::fmt::Display for AuthError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            AuthError::UnsupportedSighash { output_type } => {
                write!(f, "unsupported spent output_type {output_type}")
            }
            AuthError::PubkeyHashMismatch => write!(f, "pubkey hash does not match the spent pkh"),
            AuthError::MalformedPublicKey => write!(f, "malformed Ed25519 public key"),
            AuthError::MalformedSignature => write!(f, "malformed (non-canonical S) signature"),
            AuthError::SignatureVerificationFailed => write!(f, "signature verification failed"),
            AuthError::AuthorizationIncomplete => write!(f, "input not authorizable"),
        }
    }
}

impl std::error::Error for AuthError {}

// ---------------------------------------------------------------------------
// Public-key hash & canonical-S check
// ---------------------------------------------------------------------------

/// The consensus public-key hash (spec §3): `BLAKE3("Veltris/pkh/1" ‖ pubkey32)`.
/// Outputs lock to this; a spender reveals the preimage `pubkey` at spend time.
pub fn pubkey_hash(pubkey: &[u8; 32]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(TAG_PKH);
    h.update(pubkey);
    *h.finalize().as_bytes()
}

/// Whether the signature's `S` scalar (bytes `32..64`, little-endian) is
/// canonical, i.e. `S < ℓ` (spec §3). Compares MSB-first against
/// [`ED25519_ORDER_LE`]; `S == ℓ` is non-canonical.
fn signature_s_is_canonical(sig: &[u8; 64]) -> bool {
    for i in (0..32).rev() {
        let a = sig[32 + i];
        let b = ED25519_ORDER_LE[i];
        if a < b {
            return true;
        }
        if a > b {
            return false;
        }
    }
    // Exactly equal to ℓ ⇒ non-canonical.
    false
}

// ---------------------------------------------------------------------------
// Sighash (spec §4.4, single type: ALL)
// ---------------------------------------------------------------------------

/// The three transaction-wide sighash sub-digests (spec §4.4). Identical for
/// every input of a transaction, so they are computed once and reused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TxSighashCache {
    /// `BLAKE3("Veltris/prevouts/1" ‖ for-all-inputs(prev_txid ‖ prev_index))`.
    pub hash_prevouts: [u8; 32],
    /// `BLAKE3("Veltris/sequences/1" ‖ for-all-inputs(sequence u32 LE))`.
    pub hash_sequences: [u8; 32],
    /// `BLAKE3("Veltris/outputs/1" ‖ for-all-outputs(Output 41 bytes))`.
    pub hash_outputs: [u8; 32],
}

impl TxSighashCache {
    /// Compute the per-transaction sighash sub-digests (spec §4.4). The output
    /// preimage is the canonical 41-byte output encoding (`amount ‖ output_type ‖
    /// pkh`) — identical to [`crate::block_body`] serialization; this module never
    /// re-defines the byte format.
    pub fn new(tx: &Transaction) -> TxSighashCache {
        let mut hp = blake3::Hasher::new();
        hp.update(TAG_PREVOUTS);
        for inp in &tx.inputs {
            hp.update(&inp.prev_txid);
            hp.update(&inp.prev_index.to_le_bytes());
        }
        let mut hs = blake3::Hasher::new();
        hs.update(TAG_SEQUENCES);
        for inp in &tx.inputs {
            hs.update(&inp.sequence.to_le_bytes());
        }
        let mut ho = blake3::Hasher::new();
        ho.update(TAG_OUTPUTS);
        for out in &tx.outputs {
            ho.update(&out.amount.to_le_bytes());
            ho.update(&[out.output_type]);
            ho.update(&out.pkh);
        }
        TxSighashCache {
            hash_prevouts: *hp.finalize().as_bytes(),
            hash_sequences: *hs.finalize().as_bytes(),
            hash_outputs: *ho.finalize().as_bytes(),
        }
    }
}

/// The sighash for input `input_index` (spec §4.4): `BLAKE3("Veltris/sighash/1" ‖
/// P)`, where `P` binds the `chain_id`, the transaction version, **all** inputs
/// and outputs (via `cache`), this input's outpoint/sequence, the **spent value**
/// (`spent_amount`/`spent_output_type`/`spent_pkh`), and the locktime.
///
/// # Panics
/// Never on out-of-range `input_index`; callers pass a valid index (checked by
/// [`verify_input_authorization`]). This function indexes `tx.inputs`.
pub fn sighash(
    tx: &Transaction,
    cache: &TxSighashCache,
    input_index: usize,
    spent_amount: u64,
    spent_output_type: u8,
    spent_pkh: &[u8; 32],
    chain_id: u32,
) -> [u8; 32] {
    let inp = &tx.inputs[input_index];
    let mut h = blake3::Hasher::new();
    h.update(TAG_SIGHASH);
    h.update(&chain_id.to_le_bytes()); // REPLAY PROTECTION across networks
    h.update(&tx.version.to_le_bytes());
    h.update(&cache.hash_prevouts);
    h.update(&cache.hash_sequences);
    h.update(&cache.hash_outputs);
    h.update(&(input_index as u32).to_le_bytes());
    h.update(&inp.prev_txid);
    h.update(&inp.prev_index.to_le_bytes());
    h.update(&inp.sequence.to_le_bytes());
    h.update(&spent_amount.to_le_bytes()); // binds value (prevents value-confusion)
    h.update(&[spent_output_type]);
    h.update(spent_pkh);
    h.update(&tx.locktime.to_le_bytes());
    *h.finalize().as_bytes()
}

// ---------------------------------------------------------------------------
// Per-input authorization (spec E5.4/E5.5)
// ---------------------------------------------------------------------------

/// Authorize a single non-coinbase input against the coin it spends (spec §3,
/// §4.4, E5.4/E5.5). In order:
///
/// 1. the input index is in range (else [`AuthError::AuthorizationIncomplete`]);
/// 2. the spent coin's `output_type` is P2PKH-Ed25519 (else
///    [`AuthError::UnsupportedSighash`]);
/// 3. **ownership (E5.4):** `pubkey_hash(input.pubkey) == spent_pkh` (else
///    [`AuthError::PubkeyHashMismatch`]);
/// 4. the revealed pubkey is a canonical Ed25519 point (else
///    [`AuthError::MalformedPublicKey`]);
/// 5. the signature scalar `S` is canonical (else
///    [`AuthError::MalformedSignature`]);
/// 6. **authenticity (E5.5):** `verify_strict(sighash, sig, pubkey)` passes (else
///    [`AuthError::SignatureVerificationFailed`]).
///
/// Pure and side-effect free — the caller performs the state mutation only after
/// this returns `Ok`.
pub fn verify_input_authorization(
    tx: &Transaction,
    cache: &TxSighashCache,
    input_index: usize,
    spent_amount: u64,
    spent_output_type: u8,
    spent_pkh: &[u8; 32],
    chain_id: u32,
) -> Result<(), AuthError> {
    if input_index >= tx.inputs.len() {
        return Err(AuthError::AuthorizationIncomplete);
    }
    let inp = &tx.inputs[input_index];
    // A coinbase input carries no signature and is never authorized here.
    if inp.prev_txid == [0u8; 32] && inp.prev_index == crate::block_body::COINBASE_PREV_INDEX {
        return Err(AuthError::AuthorizationIncomplete);
    }
    // Only P2PKH-Ed25519 outputs are spendable in v1 (§3, §4.1).
    if spent_output_type != OUTPUT_TYPE_P2PKH_ED25519 {
        return Err(AuthError::UnsupportedSighash {
            output_type: spent_output_type,
        });
    }
    // E5.4 ownership: the revealed pubkey must hash to the locked pkh.
    if &pubkey_hash(&inp.pubkey) != spent_pkh {
        return Err(AuthError::PubkeyHashMismatch);
    }
    // Parse the pubkey as a canonical Ed25519 point (§3).
    let vk = VerifyingKey::from_bytes(&inp.pubkey).map_err(|_| AuthError::MalformedPublicKey)?;
    // Classify a non-canonical S distinctly (§3); verify_strict would also reject.
    if !signature_s_is_canonical(&inp.signature) {
        return Err(AuthError::MalformedSignature);
    }
    let sig = Signature::from_bytes(&inp.signature);
    // E5.5 authenticity: strict verification over this input's sighash.
    let msg = sighash(
        tx,
        cache,
        input_index,
        spent_amount,
        spent_output_type,
        spent_pkh,
        chain_id,
    );
    vk.verify_strict(&msg, &sig)
        .map_err(|_| AuthError::SignatureVerificationFailed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_body::{SEQUENCE_FINAL, TX_VERSION, TxInput, TxOutput};
    use ed25519_dalek::{Signer, SigningKey};

    const CHAIN_ID: u32 = 0x564C_5454; // frozen testnet magic

    fn hx(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn out(amount: u64, pkh: [u8; 32]) -> TxOutput {
        TxOutput {
            amount,
            output_type: 0,
            pkh,
        }
    }

    /// A one-input transaction spending `(prev, index)` with `pubkey`/`sequence`,
    /// paying `outs`; signature left blank (filled by [`sign_input`]).
    fn tx_1in(
        prev: [u8; 32],
        index: u32,
        pubkey: [u8; 32],
        sequence: u32,
        locktime: u64,
        outs: Vec<TxOutput>,
    ) -> Transaction {
        Transaction {
            version: TX_VERSION,
            inputs: vec![TxInput {
                prev_txid: prev,
                prev_index: index,
                pubkey,
                signature: [0u8; 64],
                sequence,
            }],
            outputs: outs,
            locktime,
        }
    }

    /// Sign input `i` of `tx` with `sk` over the spent coin's fields, storing the
    /// signature into the transaction.
    fn sign_input(
        tx: &mut Transaction,
        i: usize,
        sk: &SigningKey,
        spent_amount: u64,
        spent_pkh: &[u8; 32],
        chain_id: u32,
    ) {
        let cache = TxSighashCache::new(tx);
        let msg = sighash(tx, &cache, i, spent_amount, 0, spent_pkh, chain_id);
        let sig = sk.sign(&msg);
        tx.inputs[i].signature = sig.to_bytes();
    }

    fn verify(
        tx: &Transaction,
        i: usize,
        spent_amount: u64,
        spent_pkh: &[u8; 32],
        chain_id: u32,
    ) -> Result<(), AuthError> {
        let cache = TxSighashCache::new(tx);
        verify_input_authorization(tx, &cache, i, spent_amount, 0, spent_pkh, chain_id)
    }

    // ---- positive ----

    #[test]
    fn valid_single_input_spend_authorizes() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        assert_eq!(verify(&tx, 0, 1000, &pkh, CHAIN_ID), Ok(()));
    }

    #[test]
    fn valid_multi_input_spend_authorizes_each_input() {
        let sk0 = key(7);
        let sk1 = key(9);
        let pk0 = sk0.verifying_key().to_bytes();
        let pk1 = sk1.verifying_key().to_bytes();
        let pkh0 = pubkey_hash(&pk0);
        let pkh1 = pubkey_hash(&pk1);
        let mut tx = Transaction {
            version: TX_VERSION,
            inputs: vec![
                TxInput {
                    prev_txid: [1; 32],
                    prev_index: 0,
                    pubkey: pk0,
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
                TxInput {
                    prev_txid: [2; 32],
                    prev_index: 1,
                    pubkey: pk1,
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
            ],
            outputs: vec![out(600, [0x55; 32]), out(450, [0x66; 32])],
            locktime: 0,
        };
        sign_input(&mut tx, 0, &sk0, 700, &pkh0, CHAIN_ID);
        sign_input(&mut tx, 1, &sk1, 400, &pkh1, CHAIN_ID);
        assert_eq!(verify(&tx, 0, 700, &pkh0, CHAIN_ID), Ok(()));
        assert_eq!(verify(&tx, 1, 400, &pkh1, CHAIN_ID), Ok(()));
    }

    #[test]
    fn repeated_verification_is_deterministic() {
        let sk = key(3);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0xAB; 32],
            2,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(5, [0x11; 32])],
        );
        sign_input(&mut tx, 0, &sk, 10, &pkh, CHAIN_ID);
        assert_eq!(verify(&tx, 0, 10, &pkh, CHAIN_ID), Ok(()));
        assert_eq!(verify(&tx, 0, 10, &pkh, CHAIN_ID), Ok(()));
    }

    #[test]
    fn sighash_is_deterministic() {
        let sk = key(1);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        let cache = TxSighashCache::new(&tx);
        let a = sighash(&tx, &cache, 0, 1000, 0, &pkh, CHAIN_ID);
        let b = sighash(&tx, &cache, 0, 1000, 0, &pkh, CHAIN_ID);
        assert_eq!(a, b);
    }

    // ---- negative ----

    #[test]
    fn pubkey_hash_mismatch_when_wrong_key_revealed() {
        let sk = key(7); // owns the coin
        let other = key(8); // revealed instead
        let pkh = pubkey_hash(&sk.verifying_key().to_bytes());
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            other.verifying_key().to_bytes(),
            SEQUENCE_FINAL,
            0,
            vec![out(1, [0x55; 32])],
        );
        // Sign with the revealed (wrong) key so only the pkh check should fire.
        sign_input(&mut tx, 0, &other, 1000, &pkh, CHAIN_ID);
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::PubkeyHashMismatch)
        );
    }

    #[test]
    fn signature_by_wrong_key_fails_verification() {
        let sk = key(7);
        let wrong = key(8);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(1, [0x55; 32])],
        );
        // Reveal the correct key (pkh matches) but sign with a different key.
        sign_input(&mut tx, 0, &wrong, 1000, &pkh, CHAIN_ID);
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_output_breaks_signature() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        tx.outputs[0].amount = 901; // tamper after signing
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_spent_amount_breaks_signature() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        // Verify claiming a different spent value than was signed (value binding).
        assert_eq!(
            verify(&tx, 0, 999, &pkh, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_locktime_breaks_signature() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in([0x22; 32], 0, pk, 0, 0, vec![out(900, [0x55; 32])]);
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        tx.locktime = 5;
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_input_order_breaks_signature() {
        let sk0 = key(7);
        let sk1 = key(9);
        let pk0 = sk0.verifying_key().to_bytes();
        let pk1 = sk1.verifying_key().to_bytes();
        let pkh0 = pubkey_hash(&pk0);
        let pkh1 = pubkey_hash(&pk1);
        let mut tx = Transaction {
            version: TX_VERSION,
            inputs: vec![
                TxInput {
                    prev_txid: [1; 32],
                    prev_index: 0,
                    pubkey: pk0,
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
                TxInput {
                    prev_txid: [2; 32],
                    prev_index: 1,
                    pubkey: pk1,
                    signature: [0u8; 64],
                    sequence: SEQUENCE_FINAL,
                },
            ],
            outputs: vec![out(1000, [0x55; 32])],
            locktime: 0,
        };
        sign_input(&mut tx, 0, &sk0, 700, &pkh0, CHAIN_ID);
        sign_input(&mut tx, 1, &sk1, 400, &pkh1, CHAIN_ID);
        tx.inputs.swap(0, 1); // reorder after signing
        // Input 0 is now pk1's input with pk1's signature, but hashPrevouts and the
        // per-input index changed ⇒ verification fails.
        assert_eq!(
            verify(&tx, 0, 400, &pkh1, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_output_order_breaks_signature() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(600, [0x55; 32]), out(300, [0x66; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        tx.outputs.swap(0, 1);
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_chain_id_breaks_signature() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        // Same bytes, different network ⇒ replay rejected.
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, 0xDEAD_BEEF),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn modified_version_breaks_signature() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        tx.version = 2;
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::SignatureVerificationFailed)
        );
    }

    #[test]
    fn malformed_public_key_is_rejected() {
        // A 32-byte string that is not a valid Ed25519 point (Y = 2 has no matching
        // x on the curve). Lock the coin to its hash so the pkh check passes and the
        // point-decode failure is what fires.
        let mut bad_pubkey = [0u8; 32];
        bad_pubkey[0] = 0x02;
        assert!(
            VerifyingKey::from_bytes(&bad_pubkey).is_err(),
            "0x02,0.. must be a non-decodable point"
        );
        let pkh = pubkey_hash(&bad_pubkey);
        let tx = tx_1in(
            [0x22; 32],
            0,
            bad_pubkey,
            SEQUENCE_FINAL,
            0,
            vec![out(1, [0x55; 32])],
        );
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::MalformedPublicKey)
        );
    }

    #[test]
    fn malformed_signature_non_canonical_s_is_rejected() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(1, [0x55; 32])],
        );
        // Valid pubkey (pkh matches) but S = 0xFF..FF ≫ ℓ ⇒ non-canonical.
        tx.inputs[0].signature = [0xFFu8; 64];
        assert_eq!(
            verify(&tx, 0, 1000, &pkh, CHAIN_ID),
            Err(AuthError::MalformedSignature)
        );
    }

    #[test]
    fn unsupported_output_type_is_rejected() {
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(1, [0x55; 32])],
        );
        sign_input(&mut tx, 0, &sk, 1000, &pkh, CHAIN_ID);
        let cache = TxSighashCache::new(&tx);
        // Spent coin claims an unknown output_type.
        assert_eq!(
            verify_input_authorization(&tx, &cache, 0, 1000, 9, &pkh, CHAIN_ID),
            Err(AuthError::UnsupportedSighash { output_type: 9 })
        );
    }

    #[test]
    fn coinbase_input_is_not_authorizable() {
        let cb = Transaction::new_coinbase(1, [0u8; 24], vec![out(10, [0x11; 32])]);
        let cache = TxSighashCache::new(&cb);
        assert_eq!(
            verify_input_authorization(&cb, &cache, 0, 0, 0, &[0u8; 32], CHAIN_ID),
            Err(AuthError::AuthorizationIncomplete)
        );
    }

    #[test]
    fn out_of_range_input_index_is_incomplete() {
        let tx = tx_1in(
            [0x22; 32],
            0,
            [0x33; 32],
            SEQUENCE_FINAL,
            0,
            vec![out(1, [0x55; 32])],
        );
        let cache = TxSighashCache::new(&tx);
        assert_eq!(
            verify_input_authorization(&tx, &cache, 5, 1000, 0, &[0x33; 32], CHAIN_ID),
            Err(AuthError::AuthorizationIncomplete)
        );
    }

    // ---- S-canonicity classifier safety ----

    #[test]
    fn real_signatures_are_never_flagged_malformed() {
        // A valid Ed25519 S is always < ℓ, so the classifier must accept every
        // genuine signature. This guards the hand-written ℓ constant against a
        // false-positive that could reject valid signatures.
        for seed in 0u8..64 {
            let sk = key(seed);
            let msg = [seed; 32];
            let sig = sk.sign(&msg);
            assert!(
                signature_s_is_canonical(&sig.to_bytes()),
                "seed {seed}: real signature flagged non-canonical"
            );
        }
    }

    #[test]
    fn order_boundary_is_non_canonical() {
        // S == ℓ and S == ℓ+.. are non-canonical; S == ℓ-1 is canonical.
        let mut at_order = [0u8; 64];
        at_order[32..].copy_from_slice(&ED25519_ORDER_LE);
        assert!(!signature_s_is_canonical(&at_order));

        let mut below = [0u8; 64];
        let mut ord = ED25519_ORDER_LE;
        ord[0] -= 1; // ℓ - 1 (lowest byte is 0xed, safe to decrement)
        below[32..].copy_from_slice(&ord);
        assert!(signature_s_is_canonical(&below));
    }

    // ---- golden vectors (lock the sighash/pubkey/signature format forever) ----

    #[test]
    fn golden_authorization_vectors() {
        // Fixture: key seed = 7; coin (1000 Stardust, pkh = BLAKE3-pkh(pubkey));
        // tx spends (0x22×32, 0) paying 900 to pkh 0x55×32; chain_id = testnet.
        // Ed25519 signing is deterministic (RFC 8032), so the signature is stable.
        let sk = key(7);
        let pk = sk.verifying_key().to_bytes();
        let pkh = pubkey_hash(&pk);
        assert_eq!(
            hx(&pk),
            "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c"
        );
        assert_eq!(
            hx(&pkh),
            "53d50a25d075df6f825ac44fca1877c5117d44bda11f7cd5427137461e6c00d2"
        );
        let mut tx = tx_1in(
            [0x22; 32],
            0,
            pk,
            SEQUENCE_FINAL,
            0,
            vec![out(900, [0x55; 32])],
        );
        let cache = TxSighashCache::new(&tx);
        let sh = sighash(&tx, &cache, 0, 1000, 0, &pkh, CHAIN_ID);
        assert_eq!(
            hx(&sh),
            "210c5bb718a4a6718000dd444bf5ffdb6437d8deb31be04b39ad388fb2e8a61d"
        );
        let sig = sk.sign(&sh);
        tx.inputs[0].signature = sig.to_bytes();
        assert_eq!(
            hx(&tx.inputs[0].signature),
            "29401945accef83351cfca55fd54824807b086ebd3dbb294d2cd20d4e0876abb\
             72331c687eccba433475c00cd07a92be3639d4fb6e37719380e69f570d568101"
        );
        assert_eq!(verify(&tx, 0, 1000, &pkh, CHAIN_ID), Ok(()));
    }
}
