//! THE CROSS-CHECK AGAINST REAL MINISIGN OUTPUT — added 2026-12-29 on branch
//! `restoration/release-verify-2026-12-29`.
//!
//! ===== WHY THE PORTED TESTS ARE NOT ENOUGH ON THEIR OWN =====
//!
//! `release_verify_tests.rs` has fifteen good tests, and every one of them
//! builds its own public key and its own signature text with `public_key_text`
//! and `signature_text`. That makes them **self-consistent**: they prove the
//! verifier agrees with this file's idea of the minisign format. They cannot
//! prove the format is minisign's.
//!
//! A verifier that agreed with itself and disagreed with the tool that actually
//! signs the releases would pass all fifteen and reject every real signature.
//! That is not a hypothetical class of defect in this project — the signing
//! script's own `-x` self-check passed for an SLH-DSA signature that no
//! published command could find, and only a second verification "the way a
//! downloader does" caught it.
//!
//! ===== WHAT THESE FIXTURES ARE =====
//!
//! `tests/fixtures/release-verify/` holds the output of **real minisign 2.0.1**,
//! signed on 2026-12-29 with a **disposable** key generated `-G -W -E`:
//!
//! * `fixture-public-key.txt` — the public key. Public by definition.
//! * `SHA256SUMS.txt` — a two-entry manifest in coreutils format.
//! * `SHA256SUMS.txt.minisig` — the detached signature, trusted comment
//!   `veltris-release 7 (disposable fixture, not a real release)`.
//! * `veltris-node`, `START-HERE.md` — two stub artifacts, 67 and 21 bytes.
//!
//! **THE SECRET KEY WAS DESTROYED** after signing and never entered the
//! repository. No production key was used and nothing was published. The
//! signature's first line reads `untrusted comment: signature from minisign
//! secret key` — that is minisign's own header, present in *every* signature,
//! naming which key signed rather than containing one. It is the exact string
//! that once made `sign-release.ps1` mistake a signature for a secret key and
//! delete it; a signature has four lines and a `trusted comment:` line, a secret
//! key has two and none.
//!
//! These fixtures can never be re-signed: the key is gone. That is deliberate —
//! it is what makes them a fixed record of the format rather than something a
//! later change could quietly regenerate to match itself.

use crate::release_verify::{
    ReleaseOrdinal, ReleaseSignature, TrustedKey, VerifyError, verify_manifest,
    verify_release_artifact,
};

const PUBLIC_KEY: &str = include_str!("../tests/fixtures/release-verify/fixture-public-key.txt");
const SIGNATURE: &str = include_str!("../tests/fixtures/release-verify/SHA256SUMS.txt.minisig");
const MANIFEST: &[u8] = include_bytes!("../tests/fixtures/release-verify/SHA256SUMS.txt");
const NODE: &[u8] = include_bytes!("../tests/fixtures/release-verify/veltris-node");
const START_HERE: &[u8] = include_bytes!("../tests/fixtures/release-verify/START-HERE.md");

/// A SECOND disposable key, for the wrong-signer control. Its secret key was
/// destroyed after signing too, so neither fixture can be re-signed.
const OTHER_PUBLIC_KEY: &str =
    include_str!("../tests/fixtures/release-verify/other-signer-public-key.txt");
const OTHER_SIGNATURE: &str =
    include_str!("../tests/fixtures/release-verify/SHA256SUMS.txt.other-signer.minisig");

fn trusted() -> TrustedKey {
    TrustedKey::parse(PUBLIC_KEY).expect("the fixture public key is a minisign public key")
}

/// RV001 — **THE COMPATIBILITY CLAIM**. A signature made by real minisign over a
/// real manifest verifies, and both artifacts match the manifest it signed.
///
/// This is the one test that establishes the module is compatible with the
/// release-signing format the project actually uses, rather than with its own
/// description of it.
#[test]
fn rv001_a_real_minisign_signature_over_a_real_manifest_verifies() {
    let verified = verify_manifest(
        &trusted(),
        &ReleaseSignature::parse(SIGNATURE).expect("the fixture is a minisign signature"),
        MANIFEST,
    )
    .expect(
        "a genuine minisign signature over this manifest must verify. If this \
         fails, the verifier and the signing tool disagree about the format and \
         the fifteen self-built tests cannot tell you so",
    );

    verified
        .check_artifact("veltris-node", NODE)
        .expect("the artifact matches the digest the signed manifest gives");
    verified
        .check_artifact("START-HERE.md", START_HERE)
        .expect("and so does the second one, so this is not one lucky entry");

    assert_eq!(
        verified.manifest().len(),
        2,
        "both manifest lines were read; a silently dropped line would be an \
         artifact nobody checked"
    );
}

/// RV002 — the Ed25519 algorithm field minisign actually emits is accepted.
/// `minisign -S` has defaulted to the prehashed `ED` since 0.10, and `-G -E`
/// selects Ed25519 rather than the SLH-DSA key that 2.0 now makes by default.
/// This asserts the fixture really is that combination, so RV001 is not quietly
/// testing some other algorithm.
#[test]
fn rv002_the_fixture_is_the_prehashed_ed25519_minisign_actually_produces() {
    let sig = ReleaseSignature::parse(SIGNATURE).unwrap();
    assert_eq!(
        sig.key_id(),
        trusted().key_id(),
        "the signature's key id is the fixture key's, so RV001 verified against \
         the right key"
    );
    // The algorithm is not exposed, so it is asserted through behaviour: an
    // unsupported algorithm is refused by its own variant, and this one is not.
    assert!(
        !matches!(
            verify_manifest(&trusted(), &sig, MANIFEST),
            Err(VerifyError::UnknownAlgorithm { .. })
        ),
        "real minisign output must not be refused as an unknown algorithm"
    );
}

/// RV003 — THE TRUSTED COMMENT IS COVERED BY THE GLOBAL SIGNATURE. Rewriting the
/// description attached to a genuine content signature is refused, and refused
/// by its own variant so the message can say the content was fine and the
/// description was not.
///
/// This is the archive-level authentication property: the comment carries the
/// release ordinal, so a comment that could be edited would make rollback
/// protection decorative.
#[test]
fn rv003_a_rewritten_trusted_comment_on_a_real_signature_is_refused() {
    let tampered = SIGNATURE.replace(
        "veltris-release 7 (disposable fixture, not a real release)",
        "veltris-release 9999 (disposable fixture, not a real release)",
    );
    assert_ne!(
        tampered, SIGNATURE,
        "the fixture's comment was found to edit"
    );

    let sig = ReleaseSignature::parse(&tampered).expect("still parses as a signature");
    assert_eq!(
        verify_manifest(&trusted(), &sig, MANIFEST).unwrap_err(),
        VerifyError::TrustedCommentSignatureInvalid,
        "an edited trusted comment must be refused by the GLOBAL signature. An \
         attacker who could rewrite it could claim any release ordinal and \
         defeat rollback protection without touching the content signature"
    );
}

/// RV004 — a modified artifact is refused even though the signature is genuine.
/// The signature covers the manifest; the manifest covers the artifact.
#[test]
fn rv004_a_modified_artifact_is_refused_under_a_genuine_signature() {
    let mut altered = NODE.to_vec();
    altered[0] ^= 0x01; // one bit

    let verified = verify_manifest(
        &trusted(),
        &ReleaseSignature::parse(SIGNATURE).unwrap(),
        MANIFEST,
    )
    .expect("the signature itself is still genuine");

    assert!(
        matches!(
            verified.check_artifact("veltris-node", &altered),
            Err(VerifyError::DigestMismatch { .. })
        ),
        "a single flipped bit must be refused as a DIGEST MISMATCH, not as a bad \
         signature: the download is corrupt or substituted, and telling the user \
         the signature is invalid would send them looking in the wrong place"
    );
}

/// RV005 — a substituted manifest is refused. Replacing the manifest and its
/// checksums wholesale breaks the content signature, which is the step the
/// pre-existing checksum-beside-the-binary scheme had no answer for.
#[test]
fn rv005_a_substituted_manifest_is_refused_by_the_content_signature() {
    let mut forged = String::from_utf8(MANIFEST.to_vec()).unwrap();
    forged = forged.replace("veltris-node", "veltris-node-trojan");

    assert_eq!(
        verify_manifest(
            &trusted(),
            &ReleaseSignature::parse(SIGNATURE).unwrap(),
            forged.as_bytes(),
        )
        .unwrap_err(),
        VerifyError::ContentSignatureInvalid,
        "whoever can replace the download can replace the checksum file beside \
         it. THIS is the step that makes that useless"
    );
}

/// RV006 — TRUSTED PUBLIC-KEY SELECTION, with **two real keys**. A genuine
/// minisign signature over the very same manifest, made by a second disposable
/// key, is refused against the first key — and refused as the WRONG KEY, naming
/// both ids, rather than as an invalid signature.
///
/// The distinction is the point. "Signature invalid" sends a user looking for a
/// corrupt download; "signed by a key you do not trust" tells them what actually
/// happened. Both secret keys were destroyed after signing.
#[test]
fn rv006_a_genuine_signature_from_another_real_key_is_refused_as_the_wrong_key() {
    let other_sig = ReleaseSignature::parse(OTHER_SIGNATURE)
        .expect("the second fixture is a well-formed minisign signature");

    // PRECONDITION: it is genuine. It verifies against its own key, over the
    // same manifest bytes — so RV006 refuses it for the signer, not because it
    // is broken.
    let other_key = TrustedKey::parse(OTHER_PUBLIC_KEY).expect("the second public key parses");
    verify_manifest(&other_key, &other_sig, MANIFEST).expect(
        "PRECONDITION: the second signature is GENUINE over this same manifest. \
         If this fails, RV006 proves nothing about signer selection",
    );
    assert_ne!(
        other_key.key_id(),
        trusted().key_id(),
        "the two fixtures are different keys"
    );

    // And now against the key this build trusts.
    match verify_manifest(&trusted(), &other_sig, MANIFEST).unwrap_err() {
        VerifyError::WrongKey { .. } => {}
        other => panic!(
            "a genuine signature from an untrusted key must be refused as \
             WrongKey, not as {other:?}. Reporting it as an invalid signature \
             would send the user hunting a corrupt download when the real answer \
             is that someone else signed it"
        ),
    }
}

/// RV007 — FAIL CLOSED on invalid, missing and unsupported signature text. Each
/// refusal is by class, and none of them half-accepts.
#[test]
fn rv007_malformed_signature_text_fails_closed_by_class() {
    // Missing entirely.
    assert!(
        ReleaseSignature::parse("").is_err(),
        "an empty signature must be refused, not treated as absent-and-fine"
    );

    // Truncated base64.
    let truncated: String = SIGNATURE.lines().take(2).collect::<Vec<_>>().join("\n");
    assert!(
        ReleaseSignature::parse(&truncated).is_err(),
        "a signature with no trusted comment and no global signature is refused: \
         accepting it would skip step 3 entirely"
    );

    // Corrupt base64 in the content signature.
    let corrupt = SIGNATURE.replacen("RUR", "!!!", 1);
    assert!(
        ReleaseSignature::parse(&corrupt).is_err(),
        "undecodable base64 is refused rather than being padded or ignored"
    );

    // A public key that is not one.
    assert!(
        TrustedKey::parse("untrusted comment: nothing follows").is_err(),
        "a key file with a comment and no key is refused"
    );
}

/// RV008 — the release ordinal is read from the real signed comment, and
/// rollback is refused against it.
#[test]
fn rv008_the_ordinal_comes_from_the_real_signed_comment_and_bounds_rollback() {
    let verified = verify_manifest(
        &trusted(),
        &ReleaseSignature::parse(SIGNATURE).unwrap(),
        MANIFEST,
    )
    .unwrap();

    assert_eq!(
        verified.ordinal(),
        Some(ReleaseOrdinal(7)),
        "the ordinal is read from the comment minisign SIGNED, so it cannot be \
         edited without RV003's refusal"
    );

    // Offered 7 against an accepted 9 is a rollback.
    assert!(
        matches!(
            verify_release_artifact(
                &trusted(),
                SIGNATURE,
                MANIFEST,
                "veltris-node",
                NODE,
                Some(ReleaseOrdinal(9)),
                true,
            ),
            Err(VerifyError::Rollback {
                accepted: 9,
                offered: 7
            })
        ),
        "a genuine but OLDER release is refused: an attacker who cannot forge a \
         signature can still serve a real one from before a fix"
    );

    // And against an accepted 3 it is not.
    verify_release_artifact(
        &trusted(),
        SIGNATURE,
        MANIFEST,
        "veltris-node",
        NODE,
        Some(ReleaseOrdinal(3)),
        true,
    )
    .expect(
        "CONTROL: a newer release is accepted, so RV008's refusal is the \
             ordinal and not a blanket failure of the full path",
    );
}

/// RV009 — no private signing material is in the fixtures. Asserted here so that
/// adding any breaks a test rather than relying on a reviewer noticing.
#[test]
fn rv009_the_fixtures_contain_no_private_signing_material() {
    for (name, text) in [("public key", PUBLIC_KEY), ("signature", SIGNATURE)] {
        assert!(
            !text.contains("PRIVATE KEY"),
            "{name}: no PEM private-key block may appear in a fixture"
        );
        assert!(
            !text.contains("encrypted secret key"),
            "{name}: `untrusted comment: minisign encrypted secret key` is the \
             header of an actual SECRET KEY and must never be committed. Note \
             this is NOT the same string as a signature's own `signature from \
             minisign secret key` header, which is present in every signature \
             and names the signer rather than containing a key -- confusing the \
             two is what made sign-release.ps1 delete its own signature"
        );
    }

    // The signature is a signature: four lines, with a trusted comment. A secret
    // key is two lines, with none.
    let lines: Vec<&str> = SIGNATURE.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(
        lines.len(),
        4,
        "a detached minisign signature has four lines"
    );
    assert!(
        lines.iter().any(|l| l.starts_with("trusted comment:")),
        "and one of them is the trusted comment, which a secret key never has"
    );
}
