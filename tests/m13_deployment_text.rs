//! M-13 facts that live in shipped text rather than code: the units' wallet
//! credential directive, the §9.4 rollback warning, and the wallet status
//! document. Read from the repository; nothing is executed or installed.

use std::path::Path;

fn read(rel: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        // A Windows checkout has CRLF line endings; the checks are written in LF.
        .replace("\r\n", "\n")
}

/// The directive lines of a unit, comments dropped.
fn directives(unit: &str) -> Vec<String> {
    unit.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with(';'))
        .map(str::to_string)
        .collect()
}

#[test]
fn both_units_import_the_wallet_credential_and_nothing_else_changes_the_secret_path() {
    for unit in [
        "deploy/testnet/linux/veltris-node.service",
        "deploy/testnet/linux/veltris-faucet.service",
    ] {
        let d = directives(&read(unit));
        assert!(
            d.iter()
                .any(|l| l == "ImportCredential=veltris-wallet-passphrase"),
            "{unit}: the credential directive"
        );
        for l in &d {
            assert!(!l.starts_with("LoadCredentialEncrypted="), "{unit}: {l}");
            assert!(!l.starts_with("DeviceAllow="), "{unit}: {l}");
            assert!(!l.starts_with("SetCredential"), "{unit}: {l}");
            if l.starts_with("Environment") {
                let lower = l.to_lowercase();
                assert!(
                    !lower.contains("passphrase") && !lower.contains("secret"),
                    "{unit}: a secret in the environment: {l}"
                );
            }
            if l.starts_with("ExecStart") {
                assert!(!l.contains("--passphrase "), "{unit}: {l}");
            }
        }
    }
}

#[test]
fn the_rollback_text_points_to_wallet_decrypt_and_promises_no_automatic_decrypt() {
    for (file, text) in [
        (
            "upgrade-node.sh",
            read("deploy/testnet/linux/upgrade-node.sh"),
        ),
        (
            "Deployment-Guide.md",
            read("docs/testnet/Deployment-Guide.md"),
        ),
    ] {
        assert!(text.contains("wallet decrypt"), "{file}");
        assert!(text.contains("encryption = \"none\""), "{file}");
        assert!(
            text.contains("Encrypted"),
            "{file}: the old binary's refusal"
        );
        assert!(text.contains("without writing"), "{file}");
        assert!(text.contains("keep the newer binary"), "{file}");
        // "…never decrypts…" (the script) or "Neither … ever decrypts…" (the
        // guide): either way, no automatic decrypt is claimed.
        assert!(
            text.contains("never decrypts") || text.contains("ever decrypts"),
            "{file}: no automatic decrypt is claimed"
        );
    }
}

#[test]
fn the_wallet_status_document_no_longer_says_encryption_is_deferred() {
    let s = read("docs/wallet/Wallet-Core-Implementation-Status.md");
    for stale in [
        "Encryption is deferred",
        "encryption at rest is deferred",
        "No encryption at rest",
        "an encryption flag when that lands",
    ] {
        assert!(!s.contains(stale), "stale: {stale}");
    }
    assert!(s.contains("wallet encrypt") && s.contains("wallet decrypt"));
    assert!(s.contains("not\n  yet met") || s.contains("not yet met"));
}
