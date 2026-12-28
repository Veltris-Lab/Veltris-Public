//! Release signature verification — **VQAD Priority 3**.
//!
//! How a stranger establishes that the Veltris executable they downloaded is
//! the one that was published, without trusting a checksum file published
//! beside it.
//!
//! ===== WHY A CHECKSUM BESIDE A BINARY AUTHENTICATES NOTHING =====
//!
//! Before this module, `docs/release/Verifying-Downloads.md` asked a verifier to
//! hash the download and compare it against `SHA256SUMS.txt` from the same
//! place. Whoever can replace the download can replace that file next to it, so
//! the check proves the file arrived intact from wherever it came and nothing at
//! all about where it came from. `docs/release/Release-Authentication.md` §1
//! names that as the real threat and §3 selected the answer — a SHA-256 manifest
//! plus one minisign detached signature over the manifest, with the public key
//! published inline. The signing scripts were written. **The verifier was not**:
//! there is no signature-verification code anywhere in the tree, so a user had
//! to install minisign to perform tier 2 at all, and most will not.
//!
//! This module is that verifier, built from primitives the project already
//! depends on — `ed25519-dalek`, `blake2`, `sha2`, `base64` — so it adds no
//! cryptographic dependency and nothing unaudited enters the tree. It reads the
//! same `.minisig` and public-key strings the reference implementation produces,
//! so a release signed with minisign verifies here and vice versa.
//!
//! ===== STATUS =====
//!
//! Isolated development. **No production release signing or signing-key
//! activation is authorized, and none is performed or implied here.** This code
//! verifies; it cannot sign, and deliberately contains no signing function at
//! all. No release key exists yet (`docs/release/Custody.md` §2), so nothing in
//! the tree carries a trusted key: [`TrustedKey`] is how a key becomes trusted
//! when one is made, and the constant that would hold the real key is absent
//! rather than stubbed, so no build can accidentally trust a placeholder.
//!
//! ===== WHAT IS VERIFIED, IN ORDER, AND WHY EACH STEP IS THERE =====
//!
//! 1. **The key the signature claims matches the key the verifier trusts.**
//!    Compared on the 8-byte key id *and* then on the signature itself, so a
//!    colliding or absent id cannot select a different key.
//! 2. **The signature over the manifest.** Ed25519 over either the manifest
//!    bytes (`Ed`) or their BLAKE2b-512 digest (`ED`, minisign's prehashed
//!    mode). Both are accepted because minisign writes `ED` by default since
//!    0.10 and older signatures are `Ed`.
//! 3. **The global signature over `signature ‖ trusted_comment`.** This is the
//!    step a naive verifier skips, and skipping it is a real hole: the trusted
//!    comment is where minisign records the file name and timestamp, so a
//!    verifier that checks only step 2 will happily report "signature valid"
//!    for a manifest whose accompanying description was rewritten by whoever
//!    served it. Both signatures must pass; neither alone is acceptance.
//! 4. **The artifact's own digest against the manifest.** Only now, once the
//!    manifest is known to be the publisher's, does comparing a file against it
//!    mean anything.
//! 5. **Rollback**, if the caller supplies the highest release it has already
//!    accepted. See [`ReleaseOrdinal`].
//!
//! Each step is a separate error, so a failure says which property did not hold
//! rather than "verification failed".
//!
//! ===== HOW IT FAILS =====
//!
//! Closed, and with nothing partial. Every entry point returns a `Result` and
//! there is no "verified with warnings" state — the OpenPGP experience that
//! `Release-Authentication.md` §2C rejected, where success prints a warning and a
//! stranger cannot tell one from the other, is the thing this must not
//! reproduce. [`Verified`] cannot be constructed except by a function that
//! completed every check for it, so a caller cannot hold one without the
//! property it names having been established.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use blake2::Blake2b512;
use ed25519_dalek::{Signature as Ed25519Signature, VerifyingKey};
use sha2::Sha256;
use std::collections::BTreeMap;

/// Minisign's "Ed": the signature is over the file's bytes.
const ALG_LEGACY: [u8; 2] = *b"Ed";
/// Minisign's "ED": the signature is over BLAKE2b-512 of the file's bytes.
/// Default since minisign 0.10 and what a release signed today will carry.
const ALG_PREHASHED: [u8; 2] = *b"ED";

/// The prefix a Veltris release's trusted comment must carry for an ordinal to
/// be read from it. Proposed, not deployed: no release has been signed.
pub const ORDINAL_PREFIX: &str = "veltris-release ";

/// Why verification did not succeed. One variant per property, so a caller can
/// say which one failed rather than only that something did.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum VerifyError {
    /// The public key or signature was not in the expected textual shape.
    Malformed { what: &'static str, detail: String },
    /// A base64 field did not decode.
    BadBase64 { what: &'static str },
    /// A decoded field was the wrong length for what it claims to be.
    BadLength {
        what: &'static str,
        expected: usize,
        got: usize,
    },
    /// The signature algorithm is neither `Ed` nor `ED`.
    UnknownAlgorithm { got: [u8; 2] },
    /// The signature was made by a different key than the one trusted here.
    WrongKey {
        trusted: [u8; 8],
        signature: [u8; 8],
    },
    /// The 32 bytes are not a valid Ed25519 public key.
    BadPublicKey,
    /// Step 2: the signature over the content does not verify.
    ContentSignatureInvalid,
    /// Step 3: the global signature over `signature ‖ trusted_comment` does not
    /// verify. The content signature may well have been genuine; the
    /// description attached to it was not.
    TrustedCommentSignatureInvalid,
    /// A manifest line could not be read as `<64 hex> <sp><sp|*><name>`.
    BadManifestLine { line: usize },
    /// The manifest named the same artifact twice, with different digests.
    ManifestConflict { name: String },
    /// Step 4: the artifact is not named in the manifest at all.
    NotInManifest { name: String },
    /// Step 4: the artifact's digest is not the digest the manifest gives.
    DigestMismatch {
        name: String,
        expected: [u8; 32],
        got: [u8; 32],
    },
    /// Step 5: this release is older than one already accepted.
    Rollback { accepted: u64, offered: u64 },
    /// Step 5 was asked for and the trusted comment carries no ordinal.
    NoOrdinal { trusted_comment: String },
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::Malformed { what, detail } => {
                write!(f, "the {what} is not in the expected form: {detail}")
            }
            VerifyError::BadBase64 { what } => write!(f, "the {what} is not valid base64"),
            VerifyError::BadLength {
                what,
                expected,
                got,
            } => write!(f, "the {what} is {got} bytes, expected {expected}"),
            VerifyError::UnknownAlgorithm { got } => write!(
                f,
                "unknown signature algorithm {:?}; this verifier accepts only Ed25519 \
                 (\"Ed\") and prehashed Ed25519 (\"ED\")",
                String::from_utf8_lossy(got)
            ),
            VerifyError::WrongKey { trusted, signature } => write!(
                f,
                "this release was signed by key {} and the key trusted here is {}. \
                 It is not a corrupt download: it was signed by someone else, or by a \
                 key this build does not trust",
                hex::encode(signature),
                hex::encode(trusted)
            ),
            VerifyError::BadPublicKey => write!(f, "the public key is not a valid Ed25519 point"),
            VerifyError::ContentSignatureInvalid => write!(
                f,
                "the signature over the release manifest is not valid for the trusted \
                 key. Do not use this download"
            ),
            VerifyError::TrustedCommentSignatureInvalid => write!(
                f,
                "the signature over the manifest verified, but the signature over its \
                 trusted comment did not, so the description attached to this release \
                 was not written by the signer. Do not use this download"
            ),
            VerifyError::BadManifestLine { line } => {
                write!(f, "manifest line {line} is not a checksum entry")
            }
            VerifyError::ManifestConflict { name } => write!(
                f,
                "the manifest gives two different digests for {name}, so it cannot say \
                 which is right"
            ),
            VerifyError::NotInManifest { name } => write!(
                f,
                "{name} is not named in the authenticated manifest, so nothing here \
                 says what it should contain"
            ),
            VerifyError::DigestMismatch {
                name,
                expected,
                got,
            } => write!(
                f,
                "{name} hashes to {} and the authenticated manifest says {}. \
                 Do not use this download",
                hex::encode(got),
                hex::encode(expected)
            ),
            VerifyError::Rollback { accepted, offered } => write!(
                f,
                "this release is numbered {offered} and release {accepted} has already \
                 been accepted here. A correctly signed older release is how a \
                 downgrade is delivered"
            ),
            VerifyError::NoOrdinal { trusted_comment } => write!(
                f,
                "rollback protection was requested but the signed trusted comment \
                 carries no \"{ORDINAL_PREFIX}<n>\": {trusted_comment:?}"
            ),
        }
    }
}

impl std::error::Error for VerifyError {}

/// A release signing key this build is willing to trust.
///
/// Holding one of these is the whole trust decision, which is why it is a
/// distinct type and why there is no constant in this module carrying a real
/// key: none exists yet. When one is made, the inline base64 string from the
/// release notes is parsed with [`TrustedKey::parse`], and **that string is the
/// trust root** — not a keyserver, not a certificate, not a fetch that could be
/// substituted.
#[derive(Clone, Debug)]
pub struct TrustedKey {
    key_id: [u8; 8],
    key: VerifyingKey,
}

impl TrustedKey {
    /// Parse a minisign public key, either the bare base64 string or the
    /// two-line file with its `untrusted comment:` header.
    ///
    /// The comment is **ignored, not displayed as if it meant something**: it is
    /// unsigned by construction, so a verifier that echoed it would be putting
    /// attacker-controlled text where a user looks for reassurance.
    pub fn parse(text: &str) -> Result<TrustedKey, VerifyError> {
        let b64 = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
            .ok_or_else(|| VerifyError::Malformed {
                what: "public key",
                detail: "no base64 line".into(),
            })?;
        let raw = BASE64.decode(b64).map_err(|_| VerifyError::BadBase64 {
            what: "public key",
        })?;
        if raw.len() != 42 {
            return Err(VerifyError::BadLength {
                what: "public key",
                expected: 42,
                got: raw.len(),
            });
        }
        let algorithm = [raw[0], raw[1]];
        if algorithm != ALG_LEGACY && algorithm != ALG_PREHASHED {
            return Err(VerifyError::UnknownAlgorithm { got: algorithm });
        }
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&raw[2..10]);
        let mut key_bytes = [0u8; 32];
        key_bytes.copy_from_slice(&raw[10..42]);
        let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| VerifyError::BadPublicKey)?;
        Ok(TrustedKey { key_id, key })
    }

    /// The 8-byte key id, for telling the operator which key this build trusts.
    pub fn key_id(&self) -> [u8; 8] {
        self.key_id
    }
}

/// A parsed `.minisig`.
#[derive(Clone, Debug)]
pub struct ReleaseSignature {
    algorithm: [u8; 2],
    key_id: [u8; 8],
    signature: [u8; 64],
    trusted_comment: String,
    global_signature: [u8; 64],
}

impl ReleaseSignature {
    /// Parse the four-line minisign detached signature:
    ///
    /// ```text
    /// untrusted comment: <ignored>
    /// <base64: 2-byte algorithm ‖ 8-byte key id ‖ 64-byte signature>
    /// trusted comment: <signed by the global signature>
    /// <base64: 64-byte global signature>
    /// ```
    pub fn parse(text: &str) -> Result<ReleaseSignature, VerifyError> {
        let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
        // Locate the trusted comment first: everything else is positioned
        // relative to it, and a file without one cannot be verified at all
        // because there would be nothing for the global signature to cover.
        let tc_index = lines
            .iter()
            .position(|l| l.starts_with("trusted comment:"))
            .ok_or_else(|| VerifyError::Malformed {
                what: "signature",
                detail: "no trusted comment line".into(),
            })?;
        if tc_index == 0 || tc_index + 1 >= lines.len() {
            return Err(VerifyError::Malformed {
                what: "signature",
                detail: "the trusted comment is not between a signature and a global signature"
                    .into(),
            });
        }
        let trusted_comment = lines[tc_index]
            .trim_start_matches("trusted comment:")
            .trim_start()
            .to_string();

        let raw = BASE64
            .decode(lines[tc_index - 1].trim())
            .map_err(|_| VerifyError::BadBase64 { what: "signature" })?;
        if raw.len() != 74 {
            return Err(VerifyError::BadLength {
                what: "signature",
                expected: 74,
                got: raw.len(),
            });
        }
        let algorithm = [raw[0], raw[1]];
        if algorithm != ALG_LEGACY && algorithm != ALG_PREHASHED {
            return Err(VerifyError::UnknownAlgorithm { got: algorithm });
        }
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&raw[2..10]);
        let mut signature = [0u8; 64];
        signature.copy_from_slice(&raw[10..74]);

        let graw = BASE64
            .decode(lines[tc_index + 1].trim())
            .map_err(|_| VerifyError::BadBase64 {
                what: "global signature",
            })?;
        if graw.len() != 64 {
            return Err(VerifyError::BadLength {
                what: "global signature",
                expected: 64,
                got: graw.len(),
            });
        }
        let mut global_signature = [0u8; 64];
        global_signature.copy_from_slice(&graw);

        Ok(ReleaseSignature {
            algorithm,
            key_id,
            signature,
            trusted_comment,
            global_signature,
        })
    }

    /// The signed description of this release. Safe to show **only after**
    /// [`verify_manifest`] has returned, and not before: until the global
    /// signature is checked this string is attacker-controlled.
    pub fn trusted_comment(&self) -> &str {
        &self.trusted_comment
    }

    /// Which key made this signature.
    pub fn key_id(&self) -> [u8; 8] {
        self.key_id
    }
}

/// Proof that a manifest was signed by the trusted key, and that the
/// description attached to it was signed by the same key.
///
/// **Cannot be constructed outside this module.** Every field is private and
/// there is no public constructor, so a caller cannot produce one without
/// [`verify_manifest`] having completed every check. A boolean could have been
/// forged by any code path that forgot a step.
#[derive(Clone, Debug)]
pub struct Verified {
    manifest: Manifest,
    trusted_comment: String,
}

impl Verified {
    /// The authenticated manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The release description, now that it is known to be the signer's.
    pub fn trusted_comment(&self) -> &str {
        &self.trusted_comment
    }

    /// The release ordinal from the trusted comment, if it carries one.
    pub fn ordinal(&self) -> Option<ReleaseOrdinal> {
        ReleaseOrdinal::from_trusted_comment(&self.trusted_comment)
    }

    /// Step 4: check one artifact's bytes against the authenticated manifest.
    ///
    /// Takes the bytes rather than a path so there is no window between hashing
    /// a file and using it, and no second read that could see something else.
    pub fn check_artifact(&self, name: &str, bytes: &[u8]) -> Result<(), VerifyError> {
        let expected = self
            .manifest
            .digest(name)
            .ok_or_else(|| VerifyError::NotInManifest { name: name.into() })?;
        let got: [u8; 32] = <Sha256 as sha2::Digest>::digest(bytes).into();
        // Constant time is not required here — both values are public, and the
        // comparison protects integrity rather than a secret — but the error
        // carries both so an operator can see what differed.
        if got != expected {
            return Err(VerifyError::DigestMismatch {
                name: name.into(),
                expected,
                got,
            });
        }
        Ok(())
    }
}

/// A `SHA256SUMS.txt`-style manifest: a digest and a name per line.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Manifest {
    entries: BTreeMap<String, [u8; 32]>,
}

impl Manifest {
    /// Parse the coreutils format: 64 hex characters, whitespace, an optional
    /// `*` binary marker, then the name. Blank lines and `#` comments are
    /// skipped; anything else is an error rather than being ignored, because a
    /// line this parser silently dropped would be an artifact nobody checked.
    pub fn parse(text: &str) -> Result<Manifest, VerifyError> {
        let mut entries: BTreeMap<String, [u8; 32]> = BTreeMap::new();
        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (digest_hex, rest) = line
                .split_once(char::is_whitespace)
                .ok_or(VerifyError::BadManifestLine { line: i + 1 })?;
            if digest_hex.len() != 64 {
                return Err(VerifyError::BadManifestLine { line: i + 1 });
            }
            let bytes =
                hex::decode(digest_hex).map_err(|_| VerifyError::BadManifestLine { line: i + 1 })?;
            let mut digest = [0u8; 32];
            digest.copy_from_slice(&bytes);
            let name = rest.trim_start().trim_start_matches('*').to_string();
            if name.is_empty() {
                return Err(VerifyError::BadManifestLine { line: i + 1 });
            }
            match entries.insert(name.clone(), digest) {
                Some(previous) if previous != digest => {
                    return Err(VerifyError::ManifestConflict { name });
                }
                _ => {}
            }
        }
        Ok(Manifest { entries })
    }

    /// The digest the manifest gives for `name`.
    pub fn digest(&self, name: &str) -> Option<[u8; 32]> {
        self.entries.get(name).copied()
    }

    /// Every artifact the manifest names.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    /// How many artifacts are named.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the manifest names nothing.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A release's position in the published sequence, read from the signed
/// trusted comment.
///
/// ===== ROLLBACK PROTECTION, AND WHAT IT CAN AND CANNOT DO =====
///
/// A correctly signed **older** release is a legitimate file, so no signature
/// check can reject it: that is how a downgrade attack is delivered. Refusing it
/// needs memory of what has already been accepted, which is local state, not
/// cryptography.
///
/// The convention is deliberately minimal and is **proposed, not deployed** —
/// no release has been signed: the trusted comment must contain
/// `veltris-release <n>` with `n` strictly increasing per published release.
/// It lives in the *trusted* comment because that is the only part of a
/// `.minisig` covered by a signature; a version number in the untrusted comment
/// or in a file name would be free for anyone to edit.
///
/// What it does **not** do: it cannot help a first-time verifier, who has
/// nothing to compare against and must trust what they are given; it cannot
/// detect a rollback to a release the verifier never saw; and it is only as good
/// as the record the caller keeps, which an attacker with write access to that
/// record can reset. It raises a silent downgrade from free to visible.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ReleaseOrdinal(pub u64);

impl ReleaseOrdinal {
    /// Read the ordinal from a signed trusted comment, if present.
    pub fn from_trusted_comment(comment: &str) -> Option<ReleaseOrdinal> {
        let at = comment.find(ORDINAL_PREFIX)?;
        let tail = &comment[at + ORDINAL_PREFIX.len()..];
        let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            return None;
        }
        digits.parse().ok().map(ReleaseOrdinal)
    }
}

/// Refuse a release that is not newer than the highest already accepted.
///
/// `accepted` is `None` for a verifier that has accepted none, which is
/// permitted and is the honest first-run state: there is nothing to compare
/// against.
pub fn check_not_rollback(
    accepted: Option<ReleaseOrdinal>,
    offered: ReleaseOrdinal,
) -> Result<(), VerifyError> {
    match accepted {
        Some(a) if offered <= a => Err(VerifyError::Rollback {
            accepted: a.0,
            offered: offered.0,
        }),
        _ => Ok(()),
    }
}

/// ===== THE ENTRY POINT: steps 1, 2 and 3 =====
///
/// Verify `signature` over `manifest_bytes` under `key`, and return the
/// authenticated manifest. Every check must pass; there is no partial success.
pub fn verify_manifest(
    key: &TrustedKey,
    signature: &ReleaseSignature,
    manifest_bytes: &[u8],
) -> Result<Verified, VerifyError> {
    // -- step 1: the key -----------------------------------------------------
    //
    // The id is an 8-byte hint, not an authenticator, so this is a fast refusal
    // with a clear message and NOT the thing that binds the signature to the
    // key — step 2 is. Checking it first means a release signed by a key the
    // user does not trust says exactly that, instead of "signature invalid",
    // which would send them looking for a corrupt download.
    if signature.key_id != key.key_id {
        return Err(VerifyError::WrongKey {
            trusted: key.key_id,
            signature: signature.key_id,
        });
    }

    // -- step 2: the signature over the manifest -----------------------------
    let message: Vec<u8> = if signature.algorithm == ALG_PREHASHED {
        <Blake2b512 as blake2::Digest>::digest(manifest_bytes).to_vec()
    } else {
        manifest_bytes.to_vec()
    };
    let sig = Ed25519Signature::from_bytes(&signature.signature);
    key.key
        .verify_strict(&message, &sig)
        .map_err(|_| VerifyError::ContentSignatureInvalid)?;

    // -- step 3: the signature over signature ‖ trusted_comment --------------
    //
    // THE STEP A NAIVE VERIFIER SKIPS. Without it, the trusted comment — where
    // minisign records the file name and the timestamp — is unauthenticated,
    // and a verifier would report a valid signature for a manifest whose
    // description had been rewritten by whoever served it. The release ordinal
    // this module reads for rollback protection lives in that comment, so
    // skipping this step would also make downgrade protection forgeable.
    let mut global_message = Vec::with_capacity(64 + signature.trusted_comment.len());
    global_message.extend_from_slice(&signature.signature);
    global_message.extend_from_slice(signature.trusted_comment.as_bytes());
    let global_sig = Ed25519Signature::from_bytes(&signature.global_signature);
    key.key
        .verify_strict(&global_message, &global_sig)
        .map_err(|_| VerifyError::TrustedCommentSignatureInvalid)?;

    // Only now is the manifest's text worth parsing.
    let text = std::str::from_utf8(manifest_bytes).map_err(|e| VerifyError::Malformed {
        what: "manifest",
        detail: format!("it is not UTF-8: {e}"),
    })?;
    let manifest = Manifest::parse(text)?;

    Ok(Verified {
        manifest,
        trusted_comment: signature.trusted_comment.clone(),
    })
}

/// Verify a release end to end: the manifest's signature, then one named
/// artifact's digest, then rollback if an ordinal is required.
///
/// The convenience form, so a caller cannot perform steps 1–3 and then forget
/// step 4 — which would leave them holding a [`Verified`] they never used and a
/// binary nobody checked.
pub fn verify_release_artifact(
    key: &TrustedKey,
    signature_text: &str,
    manifest_bytes: &[u8],
    artifact_name: &str,
    artifact_bytes: &[u8],
    accepted: Option<ReleaseOrdinal>,
    require_ordinal: bool,
) -> Result<Verified, VerifyError> {
    let signature = ReleaseSignature::parse(signature_text)?;
    let verified = verify_manifest(key, &signature, manifest_bytes)?;
    verified.check_artifact(artifact_name, artifact_bytes)?;
    match verified.ordinal() {
        Some(o) => check_not_rollback(accepted, o)?,
        None if require_ordinal => {
            return Err(VerifyError::NoOrdinal {
                trusted_comment: verified.trusted_comment.clone(),
            });
        }
        None => {}
    }
    Ok(verified)
}
