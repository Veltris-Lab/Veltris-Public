//! Wallet: Ed25519 key generation, JSON persistence, signing.
//!
//! - Keys: Ed25519 (32-byte private key, 32-byte public key, 64-byte signature).
//! - Address: hex-encoded SHA-256 of the raw public key bytes (64 hex chars).
//! - On-disk format: JSON with `private_key` (hex), `public_key` (hex),
//!   `pk_b64` (base64 public key), and `address`.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::Path;

/// Length in bytes of an Ed25519 private key.
pub const PRIVATE_KEY_LENGTH: usize = 32;

/// Length in bytes of an Ed25519 public key.
pub const PUBLIC_KEY_LENGTH: usize = 32;

/// Length in characters of a Veltris address (hex-encoded SHA-256).
pub const ADDRESS_LENGTH: usize = 64;

/// Maximum accepted wallet-file size, in bytes. A wallet JSON is a few hundred
/// bytes; 64 KiB is a generous ceiling that prevents a corrupt or hostile file
/// from being read unboundedly into memory.
pub const MAX_WALLET_FILE_BYTES: u64 = 64 * 1024;

/// Errors produced by wallet operations.
#[derive(Debug)]
pub enum WalletError {
    /// The private key is not 32 bytes of valid hex.
    InvalidPrivateKey,
    /// The public key bytes are malformed or not a valid curve point.
    InvalidPublicKey,
    /// The wallet file's fields are inconsistent with its private key.
    CorruptWalletFile,
    /// Reading or writing the wallet file failed.
    Io(std::io::Error),
    /// The wallet file is not valid JSON.
    Json(serde_json::Error),
}

impl fmt::Display for WalletError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WalletError::InvalidPrivateKey => write!(f, "invalid private key"),
            WalletError::InvalidPublicKey => write!(f, "invalid public key"),
            WalletError::CorruptWalletFile => {
                write!(f, "wallet file fields do not match its private key")
            }
            WalletError::Io(err) => write!(f, "wallet file I/O error: {err}"),
            WalletError::Json(err) => write!(f, "wallet file JSON error: {err}"),
        }
    }
}

impl std::error::Error for WalletError {}

impl From<std::io::Error> for WalletError {
    fn from(err: std::io::Error) -> Self {
        WalletError::Io(err)
    }
}

impl From<serde_json::Error> for WalletError {
    fn from(err: serde_json::Error) -> Self {
        WalletError::Json(err)
    }
}

/// Serializable wallet file contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalletJson {
    /// Hex-encoded Ed25519 private key (64 hex chars). Controls the funds.
    pub private_key: String,
    /// Hex-encoded Ed25519 public key (64 hex chars).
    pub public_key: String,
    /// Base64-encoded public key (compact form for sharing / RPC).
    pub pk_b64: String,
    /// Hex-encoded SHA-256 of the public key bytes.
    pub address: String,
}

/// A Veltris wallet: an Ed25519 keypair with a SHA-256-derived address.
pub struct Wallet {
    signing_key: SigningKey,
}

impl fmt::Debug for Wallet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print the private key.
        f.debug_struct("Wallet")
            .field("address", &self.address())
            .finish_non_exhaustive()
    }
}

impl Wallet {
    /// Generate a new wallet from the operating system's secure RNG.
    pub fn generate() -> Self {
        Wallet {
            signing_key: SigningKey::generate(&mut OsRng),
        }
    }

    /// Restore a wallet from a 64-character hex-encoded private key.
    pub fn from_private_hex(private_hex: &str) -> Result<Self, WalletError> {
        let bytes = hex::decode(private_hex.trim()).map_err(|_| WalletError::InvalidPrivateKey)?;
        let bytes: [u8; PRIVATE_KEY_LENGTH] = bytes
            .try_into()
            .map_err(|_| WalletError::InvalidPrivateKey)?;
        Ok(Wallet {
            signing_key: SigningKey::from_bytes(&bytes),
        })
    }

    /// Hex-encoded private key. Anyone holding this string controls the wallet.
    pub fn private_key_hex(&self) -> String {
        hex::encode(self.signing_key.to_bytes())
    }

    /// The wallet's public key.
    pub fn public_key(&self) -> VerifyingKey {
        self.signing_key.verifying_key()
    }

    /// Hex-encoded public key.
    pub fn public_key_hex(&self) -> String {
        hex::encode(self.public_key().to_bytes())
    }

    /// Base64-encoded public key.
    pub fn pk_b64(&self) -> String {
        BASE64.encode(self.public_key().to_bytes())
    }

    /// The wallet's address: hex-encoded SHA-256 of the public key bytes.
    pub fn address(&self) -> String {
        address_from_public_key(&self.public_key())
    }

    /// Sign an arbitrary message (later phases sign transaction bytes).
    pub fn sign(&self, message: &[u8]) -> Signature {
        self.signing_key.sign(message)
    }

    /// The wallet's serializable JSON representation.
    pub fn to_json(&self) -> WalletJson {
        WalletJson {
            private_key: self.private_key_hex(),
            public_key: self.public_key_hex(),
            pk_b64: self.pk_b64(),
            address: self.address(),
        }
    }

    /// Write the wallet to `path` as pretty-printed JSON.
    pub fn save_to_file(&self, path: &Path) -> Result<(), WalletError> {
        let json = serde_json::to_string_pretty(&self.to_json())?;
        std::fs::write(path, json + "\n")?;
        Ok(())
    }

    /// Load a wallet from a JSON file written by [`Wallet::save_to_file`].
    ///
    /// The keypair is rebuilt from `private_key`; the file's other fields are
    /// checked against it so a tampered or hand-edited file is rejected.
    pub fn load_from_file(path: &Path) -> Result<Self, WalletError> {
        use std::io::Read;
        // Read at most MAX_WALLET_FILE_BYTES (+1 to detect an over-limit file) so
        // a corrupt or hostile wallet file cannot be slurped unboundedly.
        let mut buf = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_WALLET_FILE_BYTES + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_WALLET_FILE_BYTES {
            return Err(WalletError::CorruptWalletFile);
        }
        let contents = String::from_utf8(buf).map_err(|_| WalletError::CorruptWalletFile)?;
        let json: WalletJson = serde_json::from_str(&contents)?;
        let wallet = Wallet::from_private_hex(&json.private_key)?;
        if wallet.to_json() != json {
            return Err(WalletError::CorruptWalletFile);
        }
        Ok(wallet)
    }
}

/// Derive the address for a public key: hex(SHA-256(public key bytes)).
pub fn address_from_public_key(public_key: &VerifyingKey) -> String {
    hex::encode(Sha256::digest(public_key.to_bytes()))
}

/// True if `address` is a well-formed Veltris address (64 lowercase hex chars).
pub fn is_valid_address(address: &str) -> bool {
    address.len() == ADDRESS_LENGTH
        && address
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// Parse a public key from its 32 raw bytes.
pub fn public_key_from_bytes(bytes: &[u8]) -> Result<VerifyingKey, WalletError> {
    let bytes: [u8; PUBLIC_KEY_LENGTH] = bytes
        .try_into()
        .map_err(|_| WalletError::InvalidPublicKey)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| WalletError::InvalidPublicKey)
}

/// Parse a public key from its base64 form (`pk_b64`).
pub fn public_key_from_b64(pk_b64: &str) -> Result<VerifyingKey, WalletError> {
    let bytes = BASE64
        .decode(pk_b64.trim())
        .map_err(|_| WalletError::InvalidPublicKey)?;
    public_key_from_bytes(&bytes)
}

/// Verify that `signature` over `message` was produced by `public_key`.
pub fn verify_signature(public_key: &VerifyingKey, message: &[u8], signature: &Signature) -> bool {
    public_key.verify(message, signature).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Regression (Phase 52): an oversized wallet file is refused, not slurped.
    #[test]
    fn oversized_wallet_file_is_rejected() {
        let dir = std::env::temp_dir().join(format!("vltr_wallet_big_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let p = dir.join("huge.json");
        // A valid-looking JSON padded past the cap with whitespace.
        let mut blob = String::from("{\"private_key\":\"");
        blob.push_str(&"0".repeat((MAX_WALLET_FILE_BYTES as usize) + 1024));
        blob.push_str("\"}");
        std::fs::write(&p, blob).unwrap();
        assert!(matches!(
            Wallet::load_from_file(&p),
            Err(WalletError::CorruptWalletFile)
        ));
        // A normal wallet still round-trips.
        let w = Wallet::generate();
        let good = dir.join("ok.json");
        w.save_to_file(&good).unwrap();
        assert_eq!(
            Wallet::load_from_file(&good).unwrap().address(),
            w.address()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn address_is_sha256_of_public_key() {
        let wallet = Wallet::generate();
        let address = wallet.address();
        assert_eq!(address.len(), ADDRESS_LENGTH);
        assert!(is_valid_address(&address));
        assert_eq!(
            address,
            hex::encode(Sha256::digest(wallet.public_key().to_bytes()))
        );
    }

    #[test]
    fn json_contains_all_required_fields_consistently() {
        let wallet = Wallet::generate();
        let json = wallet.to_json();
        assert_eq!(json.private_key.len(), 2 * PRIVATE_KEY_LENGTH);
        assert_eq!(json.public_key.len(), 2 * PUBLIC_KEY_LENGTH);
        assert_eq!(json.address, wallet.address());
        assert_eq!(
            BASE64.decode(&json.pk_b64).unwrap(),
            wallet.public_key().to_bytes()
        );
    }

    #[test]
    fn save_and_load_roundtrip_restores_same_wallet() {
        let wallet = Wallet::generate();
        let path = std::env::temp_dir().join(format!("vltr_test_{}.json", wallet.address()));
        wallet.save_to_file(&path).unwrap();
        let restored = Wallet::load_from_file(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(wallet.to_json(), restored.to_json());
    }

    #[test]
    fn private_hex_roundtrip_restores_same_wallet() {
        let wallet = Wallet::generate();
        let restored = Wallet::from_private_hex(&wallet.private_key_hex()).unwrap();
        assert_eq!(wallet.address(), restored.address());
    }

    #[test]
    fn sign_and_verify_roundtrip() {
        let wallet = Wallet::generate();
        let message = b"veltris phase 2";
        let signature = wallet.sign(message);
        assert!(verify_signature(&wallet.public_key(), message, &signature));
        assert!(!verify_signature(
            &wallet.public_key(),
            b"tampered",
            &signature
        ));
        let other = Wallet::generate();
        assert!(!verify_signature(&other.public_key(), message, &signature));
    }

    #[test]
    fn pk_b64_parses_back_to_same_public_key() {
        let wallet = Wallet::generate();
        let parsed = public_key_from_b64(&wallet.pk_b64()).unwrap();
        assert_eq!(parsed, wallet.public_key());
    }

    #[test]
    fn malformed_inputs_are_rejected() {
        assert!(Wallet::from_private_hex("not hex").is_err());
        assert!(Wallet::from_private_hex("abcd").is_err()); // too short
        assert!(!is_valid_address(""));
        assert!(!is_valid_address("XYZ"));
        assert!(public_key_from_b64("!!!").is_err());
    }

    #[test]
    fn debug_output_never_leaks_private_key() {
        let wallet = Wallet::generate();
        let debug = format!("{wallet:?}");
        assert!(!debug.contains(&wallet.private_key_hex()));
    }
}
