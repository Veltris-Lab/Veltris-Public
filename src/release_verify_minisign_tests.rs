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

/// A THIRD disposable key and a REAL `.tar.gz`, for the end-to-end procedure.
/// The archive is built the same way `scripts/package-testnet.sh` builds one --
/// `tar --format=gnu --sort=name --mtime=@0` then `gzip -n` -- so the bytes
/// being authenticated are the shape a release actually ships. Its secret key
/// was destroyed after signing as well.
const E2E_PUBLIC_KEY: &str =
    include_str!("../tests/fixtures/release-verify/e2e/release-public-key.txt");
const E2E_SIGNATURE: &str =
    include_str!("../tests/fixtures/release-verify/e2e/SHA256SUMS.txt.minisig");
const E2E_OUTER_MANIFEST: &[u8] =
    include_bytes!("../tests/fixtures/release-verify/e2e/SHA256SUMS.txt");
const E2E_INNER_MANIFEST: &[u8] =
    include_bytes!("../tests/fixtures/release-verify/e2e/SHA256SUMS.inner");
const E2E_ARCHIVE: &[u8] = include_bytes!(
    "../tests/fixtures/release-verify/e2e/veltris-testnet-fixture-linux-x86_64.tar.gz"
);
const E2E_ARCHIVE_NAME: &str = "veltris-testnet-fixture-linux-x86_64.tar.gz";

/// Rebuild a signature with the first characters of its base64 line replaced.
///
/// POSITIONAL, NOT A LITERAL MATCH, and the first version of these tests got
/// that wrong. They corrupted the signature with `replacen("RUR", …)`, which
/// works only for keys whose id happens to encode that way: the e2e fixture's
/// line begins `RUQ`, so the replacement matched nothing, the string was left
/// untouched, and the assertion that it must be refused failed. Both prefixes
/// are prehashed Ed25519 -- the third base64 character carries part of the key
/// id, not the algorithm -- so a literal prefix was never the right handle.
fn with_sig_line_prefix(sig: &str, prefix: &str) -> String {
    let mut lines: Vec<String> = sig.lines().map(str::to_string).collect();
    assert!(lines.len() >= 2, "a signature has a base64 line to mutate");
    let rest: String = lines[1].chars().skip(prefix.chars().count()).collect();
    lines[1] = format!("{prefix}{rest}");
    lines.join("\n")
}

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
    let corrupt = with_sig_line_prefix(SIGNATURE, "!!!");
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

// =====================================================================
// THE INTENDED END-TO-END RELEASE-VERIFICATION PROCEDURE.
//
// RV001-RV009 check the module against real minisign output a piece at a time.
// These check the PROCEDURE a downloader is meant to follow, in order, against
// a real .tar.gz: trusted key, manifest signature, archive against the
// authenticated manifest, extracted files against the inner checksums, and a
// refusal at each step where one belongs.
//
// Step 4 needs real extraction, so it lives in rv011, which the focused job
// runs after `tar -xzf`. Everything that does not need extraction is here, so
// most of the procedure is checked on any host with no external tool at all.
// =====================================================================

/// RV010 — steps 1, 2, 3 and every refusal, on a real archive.
#[test]
fn rv010_the_release_verification_procedure_end_to_end() {
    // STEP 1 — SELECT THE TRUSTED PUBLIC KEY. A release ships beside a key;
    // the key a verifier trusts has to come from somewhere else, and in this
    // build it comes from the caller. Nothing is embedded.
    let key = TrustedKey::parse(E2E_PUBLIC_KEY).expect("the release public key parses");

    // STEP 2 — VERIFY THE MANIFEST'S SIGNATURE.
    let sig = ReleaseSignature::parse(E2E_SIGNATURE).expect("the detached signature parses");
    assert_eq!(
        sig.key_id(),
        key.key_id(),
        "the signature names the key being trusted, so step 3 is not about some other key"
    );
    let verified = verify_manifest(&key, &sig, E2E_OUTER_MANIFEST)
        .expect("a genuine signature over the real outer manifest must verify");
    assert_eq!(
        verified.ordinal(),
        Some(ReleaseOrdinal(7)),
        "the release ordinal is read from the comment minisign SIGNED"
    );

    // STEP 3 — VERIFY THE ARCHIVE AGAINST THE AUTHENTICATED MANIFEST. The
    // compressed bytes, exactly as downloaded, before anything is unpacked --
    // which is the only order that is safe, because unpacking an unverified
    // archive is itself an action.
    verified
        .check_artifact(E2E_ARCHIVE_NAME, E2E_ARCHIVE)
        .expect("the archive matches the digest the signed manifest gives for it");
    assert_eq!(
        verified.manifest().len(),
        1,
        "the outer manifest names exactly the archive"
    );

    // --- REFUSAL: THE WRONG SIGNER. Genuine signature, untrusted key.
    let other = TrustedKey::parse(OTHER_PUBLIC_KEY).unwrap();
    assert_ne!(other.key_id(), key.key_id());
    match verify_manifest(&other, &sig, E2E_OUTER_MANIFEST).unwrap_err() {
        VerifyError::WrongKey { .. } => {}
        e => {
            panic!("a signature from a key the verifier does not trust must be WrongKey, not {e:?}")
        }
    }

    // --- REFUSAL: CHANGED ARCHIVE CONTENTS. One bit of the compressed bytes.
    let mut tampered = E2E_ARCHIVE.to_vec();
    tampered[E2E_ARCHIVE.len() / 2] ^= 0x01;
    assert!(
        matches!(
            verified.check_artifact(E2E_ARCHIVE_NAME, &tampered),
            Err(VerifyError::DigestMismatch { .. })
        ),
        "a changed archive is a DIGEST MISMATCH, not a signature error: the download was \
         corrupted or substituted, and saying `signature invalid` would send the user looking \
         in the wrong place"
    );

    // --- REFUSAL: AN ARCHIVE THE MANIFEST DOES NOT NAME. Signing a manifest
    // authenticates what it lists and nothing else, so an extra file shipped
    // beside a genuine release is refused rather than ignored.
    assert!(
        matches!(
            verified.check_artifact("veltris-node-extra.tar.gz", E2E_ARCHIVE),
            Err(VerifyError::NotInManifest { .. })
        ),
        "a file absent from the signed manifest is unauthenticated and must be refused by name"
    );

    // --- REFUSAL: MISSING, MALFORMED AND UNSUPPORTED AUTHENTICATION MATERIAL.
    assert!(
        ReleaseSignature::parse("").is_err(),
        "missing: no signature at all is refused, not treated as nothing-to-check"
    );
    assert!(
        ReleaseSignature::parse(&E2E_SIGNATURE.lines().take(2).collect::<Vec<_>>().join("\n"))
            .is_err(),
        "malformed: a signature with no trusted comment and no global signature is refused \
         rather than verified for its content half alone"
    );
    assert!(
        ReleaseSignature::parse(&with_sig_line_prefix(E2E_SIGNATURE, "!!!")).is_err(),
        "malformed: undecodable base64 is refused, never padded or skipped"
    );
    assert!(
        TrustedKey::parse("untrusted comment: a comment and no key").is_err(),
        "missing: a key file with no key is refused"
    );
    // Unsupported algorithm: `RWR`/`RUR` is Ed25519. minisign 2.0 makes an
    // SLH-DSA key by default, and signing with one is precisely how this
    // project once published a signature no documented command could check.
    let unsupported = with_sig_line_prefix(E2E_SIGNATURE, "SUQ");
    assert!(
        ReleaseSignature::parse(&unsupported)
            .map(|s| verify_manifest(&key, &s, E2E_OUTER_MANIFEST).is_err())
            .unwrap_or(true),
        "unsupported: a signature whose algorithm is not Ed25519 must not verify"
    );

    // --- REFUSAL: ALTERED AUTHENTICATED METADATA. The trusted comment carries
    // the release ordinal, so an editable one would make rollback protection
    // decorative. It is covered by the global signature.
    let relabelled = E2E_SIGNATURE.replace("veltris-release 7", "veltris-release 9999");
    assert_ne!(relabelled, E2E_SIGNATURE, "the comment was found to edit");
    assert_eq!(
        verify_manifest(
            &key,
            &ReleaseSignature::parse(&relabelled).expect("still parses"),
            E2E_OUTER_MANIFEST,
        )
        .unwrap_err(),
        VerifyError::TrustedCommentSignatureInvalid,
        "altered release metadata is refused by the GLOBAL signature, and refused by its own \
         variant so the report can say the content was genuine and its description was not"
    );

    // --- REFUSAL: A GENUINE BUT OLDER RELEASE.
    assert!(
        matches!(
            verify_release_artifact(
                &key,
                E2E_SIGNATURE,
                E2E_OUTER_MANIFEST,
                E2E_ARCHIVE_NAME,
                E2E_ARCHIVE,
                Some(ReleaseOrdinal(9)),
                true,
            ),
            Err(VerifyError::Rollback {
                accepted: 9,
                offered: 7
            })
        ),
        "an attacker who cannot forge a signature can still serve a real release from before a \
         fix, so a lower ordinal is refused"
    );
    // CONTROL: the same call against an older accepted ordinal succeeds, so the
    // refusal above is the ordinal and not a blanket failure of the full path.
    verify_release_artifact(
        &key,
        E2E_SIGNATURE,
        E2E_OUTER_MANIFEST,
        E2E_ARCHIVE_NAME,
        E2E_ARCHIVE,
        Some(ReleaseOrdinal(3)),
        true,
    )
    .expect("the whole procedure in one call, for a newer release");

    // The inner manifest parses and names both payload files. Checking the
    // EXTRACTED bytes against it is rv011, which needs a real tar.
    let inner = crate::release_verify::Manifest::parse(
        &String::from_utf8(E2E_INNER_MANIFEST.to_vec()).unwrap(),
    )
    .expect("the inner checksum file is a coreutils manifest");
    assert_eq!(
        inner.len(),
        2,
        "the inner manifest names both payload files"
    );
    assert!(inner.digest("veltris-node").is_some());
    assert!(inner.digest("START-HERE.md").is_some());
}

/// RV011 — STEP 4, the extracted files against the inner checksums.
///
/// `#[ignore]`d because it needs an unpacked archive on disk, which this crate
/// has no dependency to produce: there is no tar or gzip crate in Cargo.toml
/// and adding one to authenticate a release would be a dependency decision, not
/// a test. The focused job runs `tar -xzf` into `target/rv-extract` and then
/// runs this with `--ignored`.
///
/// THE ARCHIVE MUST BE AUTHENTICATED BEFORE IT IS UNPACKED, and the job does it
/// in that order: rv010 verifies the compressed bytes, then extraction happens.
/// Unpacking first and checking afterwards would have already run the risk.
#[test]
#[ignore]
fn rv011_extracted_files_match_the_inner_checksums() {
    let dir = std::path::Path::new("target/rv-extract");
    assert!(
        dir.is_dir(),
        "target/rv-extract does not exist. This test is driven by the focused job, which \
         extracts the archive there AFTER rv010 has authenticated it. Run it by hand with: \
         mkdir -p target/rv-extract && tar -xzf \
         tests/fixtures/release-verify/e2e/{E2E_ARCHIVE_NAME} -C target/rv-extract"
    );

    let inner = crate::release_verify::Manifest::parse(
        &String::from_utf8(E2E_INNER_MANIFEST.to_vec()).unwrap(),
    )
    .expect("the inner checksum file parses");

    // Every name the inner manifest lists must be present and must match. A
    // missing file is as much a failure as a changed one.
    let mut checked = 0usize;
    for name in inner.names() {
        let path = dir.join(name);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!("{name} is named in the inner manifest but could not be read from {path:?}: {e}")
        });
        let want = inner.digest(name).expect("just listed");
        let got: [u8; 32] = {
            use sha2::{Digest, Sha256};
            Sha256::digest(&bytes).into()
        };
        assert_eq!(
            got, want,
            "{name}: the extracted file does not match the digest the inner manifest gives"
        );
        checked += 1;
    }
    assert_eq!(
        checked, 2,
        "both payload files were checked; a manifest that silently listed none would otherwise \
         pass this test with nothing verified"
    );

    // The inner manifest does not list itself, so its own authenticity comes
    // from the archive digest in the SIGNED outer manifest and from nowhere
    // else. Said out loud because it is the easy thing to get wrong: checking
    // files against a checksum file that shipped with them proves only that
    // they arrived together.
    assert!(
        inner.digest("SHA256SUMS.inner").is_none(),
        "the inner manifest must not claim to authenticate itself"
    );
}
