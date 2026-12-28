//! Tests for [`crate::release_verify`] — VQAD Priority 3.
//!
//! The fixtures build a minisign key pair and a `.minisig` **from the format
//! itself**, with `ed25519_dalek` directly, rather than calling anything in the
//! module under test. That matters twice over: the module deliberately contains
//! no signing function, and a test that signed with the same code it verifies
//! would pass even if both sides agreed on the wrong format.

use super::release_verify::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use blake2::Blake2b512;
use ed25519_dalek::{Signer as _, SigningKey};
use sha2::Sha256;

const KEY_ID: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];

fn signer(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

/// The two-line minisign public-key file for `sk` under `key_id`.
fn public_key_text(sk: &SigningKey, key_id: [u8; 8], algorithm: &[u8; 2]) -> String {
    let mut raw = Vec::with_capacity(42);
    raw.extend_from_slice(algorithm);
    raw.extend_from_slice(&key_id);
    raw.extend_from_slice(sk.verifying_key().as_bytes());
    format!(
        "untrusted comment: minisign public key\n{}\n",
        BASE64.encode(&raw)
    )
}

/// A complete `.minisig` over `content`, in minisign's own layout.
fn signature_text(
    sk: &SigningKey,
    key_id: [u8; 8],
    algorithm: &[u8; 2],
    content: &[u8],
    trusted_comment: &str,
) -> String {
    let message: Vec<u8> = if algorithm == b"ED" {
        <Blake2b512 as blake2::Digest>::digest(content).to_vec()
    } else {
        content.to_vec()
    };
    let sig = sk.sign(&message).to_bytes();

    let mut raw = Vec::with_capacity(74);
    raw.extend_from_slice(algorithm);
    raw.extend_from_slice(&key_id);
    raw.extend_from_slice(&sig);

    // The global signature covers the signature bytes followed by the trusted
    // comment, which is what binds the description to the release.
    let mut global_message = Vec::new();
    global_message.extend_from_slice(&sig);
    global_message.extend_from_slice(trusted_comment.as_bytes());
    let global = sk.sign(&global_message).to_bytes();

    format!(
        "untrusted comment: signature from minisign secret key\n{}\ntrusted comment: {}\n{}\n",
        BASE64.encode(&raw),
        trusted_comment,
        BASE64.encode(global)
    )
}

fn manifest_for(entries: &[(&str, &[u8])]) -> String {
    let mut out = String::new();
    for (name, bytes) in entries {
        let d: [u8; 32] = <Sha256 as sha2::Digest>::digest(bytes).into();
        out.push_str(&format!("{}  {}\n", hex::encode(d), name));
    }
    out
}

const ARTIFACT: &[u8] = b"\x7fELF pretend this is veltris-node";
const TC: &str = "timestamp:1766000000\tfile:SHA256SUMS.txt\tveltris-release 7";

/// key, signature text, manifest bytes — the happy path, prehashed (`ED`),
/// which is what minisign writes today.
fn release(seed: u8) -> (TrustedKey, String, Vec<u8>) {
    let sk = signer(seed);
    let manifest = manifest_for(&[("veltris-node", ARTIFACT)]);
    let sig = signature_text(&sk, KEY_ID, b"ED", manifest.as_bytes(), TC);
    let key = TrustedKey::parse(&public_key_text(&sk, KEY_ID, b"Ed")).unwrap();
    (key, sig, manifest.into_bytes())
}

#[test]
fn vqad_a_genuine_release_verifies_and_the_artifact_matches() {
    let (key, sig, manifest) = release(1);
    let verified = verify_release_artifact(
        &key,
        &sig,
        &manifest,
        "veltris-node",
        ARTIFACT,
        None,
        true,
    )
    .unwrap();
    assert_eq!(verified.trusted_comment(), TC);
    assert_eq!(verified.ordinal(), Some(ReleaseOrdinal(7)));
    assert_eq!(verified.manifest().len(), 1);
}

#[test]
fn vqad_the_legacy_non_prehashed_algorithm_also_verifies() {
    // minisign wrote `Ed` before 0.10; a release signed then must still verify.
    let sk = signer(2);
    let manifest = manifest_for(&[("veltris-node", ARTIFACT)]);
    let sig = signature_text(&sk, KEY_ID, b"Ed", manifest.as_bytes(), TC);
    let key = TrustedKey::parse(&public_key_text(&sk, KEY_ID, b"Ed")).unwrap();
    let parsed = ReleaseSignature::parse(&sig).unwrap();
    verify_manifest(&key, &parsed, manifest.as_bytes()).unwrap();
}

#[test]
fn vqad_a_tampered_artifact_is_refused_even_though_the_signature_is_genuine() {
    // The whole point of the manifest: the signature is untouched and still the
    // publisher's, and the binary is not the published one.
    let (key, sig, manifest) = release(3);
    let mut tampered = ARTIFACT.to_vec();
    tampered.push(0x90);
    let err = verify_release_artifact(
        &key,
        &sig,
        &manifest,
        "veltris-node",
        &tampered,
        None,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::DigestMismatch { .. }));
    assert!(format!("{err}").contains("Do not use this download"));
}

#[test]
fn vqad_a_substituted_manifest_and_checksum_is_refused() {
    // The threat the whole scheme exists for: whoever can replace the download
    // can replace the checksum file beside it. A re-hashed manifest for a
    // tampered binary carries no valid signature.
    let (key, sig, _genuine) = release(4);
    let mut tampered = ARTIFACT.to_vec();
    tampered.push(0x90);
    let forged_manifest = manifest_for(&[("veltris-node", &tampered)]);
    let err = verify_release_artifact(
        &key,
        &sig,
        forged_manifest.as_bytes(),
        "veltris-node",
        &tampered,
        None,
        false,
    )
    .unwrap_err();
    assert_eq!(err, VerifyError::ContentSignatureInvalid);
}

#[test]
fn vqad_a_rewritten_trusted_comment_is_refused_by_the_global_signature() {
    // THE STEP A NAIVE VERIFIER SKIPS. The manifest signature below is
    // genuine and untouched; only the signed description was edited. A verifier
    // that checked the content signature alone would report success.
    let (key, sig, manifest) = release(5);
    let rewritten = sig.replace(
        "trusted comment: timestamp:1766000000",
        "trusted comment: timestamp:1799999999",
    );
    assert_ne!(rewritten, sig, "the fixture did not edit the comment");

    let parsed = ReleaseSignature::parse(&rewritten).unwrap();
    let err = verify_manifest(&key, &parsed, &manifest).unwrap_err();
    assert_eq!(err, VerifyError::TrustedCommentSignatureInvalid);
    assert!(format!("{err}").contains("was not written by the signer"));
}

#[test]
fn vqad_an_edited_release_ordinal_cannot_defeat_rollback_protection() {
    // The ordinal lives in the trusted comment precisely so that editing it
    // breaks a signature. Raising 7 to 9 to get past a rollback check fails.
    let (key, sig, manifest) = release(6);
    let raised = sig.replace("veltris-release 7", "veltris-release 9");
    let parsed = ReleaseSignature::parse(&raised).unwrap();
    assert_eq!(
        verify_manifest(&key, &parsed, &manifest).unwrap_err(),
        VerifyError::TrustedCommentSignatureInvalid
    );
}

#[test]
fn vqad_a_signature_from_another_key_says_so_rather_than_invalid() {
    // A user whose build trusts a different key must not be sent looking for a
    // corrupt download.
    let other = signer(200);
    let manifest = manifest_for(&[("veltris-node", ARTIFACT)]);
    let sig = signature_text(&other, [0xAA; 8], b"ED", manifest.as_bytes(), TC);
    let key = TrustedKey::parse(&public_key_text(&signer(7), KEY_ID, b"Ed")).unwrap();
    let parsed = ReleaseSignature::parse(&sig).unwrap();
    let err = verify_manifest(&key, &parsed, manifest.as_bytes()).unwrap_err();
    assert!(matches!(err, VerifyError::WrongKey { .. }));
    assert!(format!("{err}").contains("signed by someone else"));
}

#[test]
fn vqad_a_matching_key_id_over_a_different_key_still_fails_on_the_signature() {
    // The key id is an 8-byte hint and not an authenticator. A forger who
    // copies the real id gets past step 1 and no further.
    let other = signer(201);
    let manifest = manifest_for(&[("veltris-node", ARTIFACT)]);
    let sig = signature_text(&other, KEY_ID, b"ED", manifest.as_bytes(), TC);
    let key = TrustedKey::parse(&public_key_text(&signer(8), KEY_ID, b"Ed")).unwrap();
    let parsed = ReleaseSignature::parse(&sig).unwrap();
    assert_eq!(
        verify_manifest(&key, &parsed, manifest.as_bytes()).unwrap_err(),
        VerifyError::ContentSignatureInvalid
    );
}

#[test]
fn vqad_an_artifact_absent_from_the_manifest_is_not_silently_accepted() {
    let (key, sig, manifest) = release(9);
    let err =
        verify_release_artifact(&key, &sig, &manifest, "veltris-ops", ARTIFACT, None, false)
            .unwrap_err();
    assert!(matches!(err, VerifyError::NotInManifest { .. }));
}

#[test]
fn vqad_rollback_is_refused_and_a_newer_release_is_not() {
    assert_eq!(
        check_not_rollback(Some(ReleaseOrdinal(9)), ReleaseOrdinal(7)).unwrap_err(),
        VerifyError::Rollback {
            accepted: 9,
            offered: 7
        }
    );
    // The same ordinal is also a refusal: a re-signed release at the same number
    // is not a newer one.
    assert!(check_not_rollback(Some(ReleaseOrdinal(7)), ReleaseOrdinal(7)).is_err());
    assert!(check_not_rollback(Some(ReleaseOrdinal(7)), ReleaseOrdinal(8)).is_ok());
    // A first-time verifier has nothing to compare against, and that is allowed.
    assert!(check_not_rollback(None, ReleaseOrdinal(1)).is_ok());
}

#[test]
fn vqad_rollback_through_the_full_path_uses_the_signed_ordinal() {
    let (key, sig, manifest) = release(10);
    // The release is numbered 7 and 7 has been accepted already.
    let err = verify_release_artifact(
        &key,
        &sig,
        &manifest,
        "veltris-node",
        ARTIFACT,
        Some(ReleaseOrdinal(7)),
        true,
    )
    .unwrap_err();
    assert!(matches!(err, VerifyError::Rollback { .. }));
    // And it is accepted by a verifier that has only seen 6.
    verify_release_artifact(
        &key,
        &sig,
        &manifest,
        "veltris-node",
        ARTIFACT,
        Some(ReleaseOrdinal(6)),
        true,
    )
    .unwrap();
}

#[test]
fn vqad_a_release_without_an_ordinal_is_refused_only_when_one_is_required() {
    let sk = signer(11);
    let manifest = manifest_for(&[("veltris-node", ARTIFACT)]);
    let sig = signature_text(&sk, KEY_ID, b"ED", manifest.as_bytes(), "no ordinal here");
    let key = TrustedKey::parse(&public_key_text(&sk, KEY_ID, b"Ed")).unwrap();
    assert!(matches!(
        verify_release_artifact(
            &key,
            &sig,
            manifest.as_bytes(),
            "veltris-node",
            ARTIFACT,
            None,
            true
        )
        .unwrap_err(),
        VerifyError::NoOrdinal { .. }
    ));
    // Not required: it verifies, and simply offers no downgrade protection.
    let v = verify_release_artifact(
        &key,
        &sig,
        manifest.as_bytes(),
        "veltris-node",
        ARTIFACT,
        None,
        false,
    )
    .unwrap();
    assert_eq!(v.ordinal(), None);
}

#[test]
fn vqad_malformed_inputs_are_refused_by_class_and_never_half_accepted() {
    assert!(matches!(
        TrustedKey::parse("untrusted comment: only a comment\n").unwrap_err(),
        VerifyError::Malformed { .. }
    ));
    assert!(matches!(
        TrustedKey::parse("not base64 at all !!!").unwrap_err(),
        VerifyError::BadBase64 { .. }
    ));
    assert!(matches!(
        TrustedKey::parse(&format!("{}\n", BASE64.encode([0u8; 20]))).unwrap_err(),
        VerifyError::BadLength { .. }
    ));
    // A 42-byte key with an algorithm this verifier does not implement.
    let mut raw = vec![b'X', b'Y'];
    raw.extend_from_slice(&[0u8; 40]);
    assert!(matches!(
        TrustedKey::parse(&format!("{}\n", BASE64.encode(&raw))).unwrap_err(),
        VerifyError::UnknownAlgorithm { .. }
    ));
    // A signature file with no trusted comment cannot be verified at all,
    // because there would be nothing for the global signature to cover.
    let (_k, sig, _m) = release(12);
    let stripped: String = sig
        .lines()
        .filter(|l| !l.starts_with("trusted comment:"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert!(matches!(
        ReleaseSignature::parse(&stripped).unwrap_err(),
        VerifyError::Malformed { .. }
    ));
}

#[test]
fn vqad_a_manifest_line_is_never_silently_dropped() {
    // A dropped line is an artifact nobody checked, so anything that is not a
    // blank line or a comment must be an error.
    assert!(matches!(
        Manifest::parse("this is not a checksum line\n").unwrap_err(),
        VerifyError::BadManifestLine { line: 1 }
    ));
    assert!(matches!(
        Manifest::parse(&format!("{}  \n", "ab".repeat(32))).unwrap_err(),
        VerifyError::BadManifestLine { line: 1 }
    ));
    // Two digests for one name: the manifest cannot say which is right.
    let a = hex::encode([1u8; 32]);
    let b = hex::encode([2u8; 32]);
    assert!(matches!(
        Manifest::parse(&format!("{a}  veltris-node\n{b}  veltris-node\n")).unwrap_err(),
        VerifyError::ManifestConflict { .. }
    ));
    // The same digest twice is not a conflict.
    assert_eq!(
        Manifest::parse(&format!("{a}  veltris-node\n{a}  veltris-node\n"))
            .unwrap()
            .len(),
        1
    );
    // Comments, blank lines and the coreutils binary marker are handled.
    let m = Manifest::parse(&format!("# a comment\n\n{a} *veltris-node\n")).unwrap();
    assert_eq!(m.digest("veltris-node"), Some([1u8; 32]));
    assert_eq!(m.names().collect::<Vec<_>>(), vec!["veltris-node"]);
}

#[test]
fn vqad_the_ordinal_is_read_from_anywhere_in_the_signed_comment() {
    assert_eq!(
        ReleaseOrdinal::from_trusted_comment("file:x\tveltris-release 42\tmore"),
        Some(ReleaseOrdinal(42))
    );
    assert_eq!(
        ReleaseOrdinal::from_trusted_comment("veltris-release 0"),
        Some(ReleaseOrdinal(0))
    );
    assert_eq!(ReleaseOrdinal::from_trusted_comment("veltris-release "), None);
    assert_eq!(
        ReleaseOrdinal::from_trusted_comment("veltris-release abc"),
        None
    );
    assert_eq!(ReleaseOrdinal::from_trusted_comment("nothing"), None);
}
